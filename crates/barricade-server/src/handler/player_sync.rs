use barricade_core::{OnlineId, PeerId};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError, packet_id};
use std::time::Instant;
use tracing::debug;

use super::{DispatchError, ProtocolHandler, ServerCommand, game, player_relevant};
use crate::session::{SessionManager, SessionState};
use crate::world::{ContainerKey, ItemId, WorldState};

impl ProtocolHandler {
    pub(crate) fn relay_player(
        sessions: &SessionManager,
        world: &WorldState,
        subject: OnlineId,
        frame: GamePacketFrame,
        out: &mut Vec<ServerCommand>,
    ) {
        let Some(player) = world.player(subject) else {
            return;
        };
        let mut peers = crate::spatial::viewers_at(world, player.chunk()).filter(|&peer| {
            peer != player.peer_id
                && sessions
                    .get(peer)
                    .is_some_and(|s| s.state == SessionState::InWorld)
        });
        let Some(first) = peers.next() else { return };
        if let ServerCommand::Send(template) = game(first, frame) {
            // Each target shares the immutable encoded bytes, including the game envelope.
            out.extend(std::iter::once(first).chain(peers).map(|peer| {
                let mut packet = template.clone();
                packet.peer = peer;
                ServerCommand::Send(packet)
            }));
        }
    }

    pub(crate) fn advance_stats(
        &self,
        sessions: &mut SessionManager,
        now: barricade_core::ServerTick,
        tick_rate: u32,
        out: &mut Vec<ServerCommand>,
    ) {
        for player in sessions
            .iter_mut()
            .filter(|s| s.state == SessionState::InWorld)
        {
            let before = player.character.food_moodles();
            if !player.character.advance_metabolism_for_day(
                1.0 / tick_rate as f32,
                self.day_seconds,
                self.stats_decrease,
            ) {
                continue;
            }
            if (before != player.character.food_moodles()
                || player.character.hunger == 1.0
                || now.0.saturating_sub(player.last_stats_tick.0) >= 10 * u64::from(tick_rate))
                && let Ok(frame) = player.player_stats_packet().encode()
            {
                out.push(game(player.peer_id, frame));
                player.last_stats_tick = now;
            }
        }
    }

    pub(super) fn handle_player_sync(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        frame: GamePacketFrame,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        use packet_id::*;
        let invalid = || ProtocolError::InvalidField("player_sync");
        let session = sessions.get_mut(peer).ok_or_else(invalid)?;
        let body = &frame.payload;
        let online_id = session.online_id;
        let mut out = Vec::new();
        let relay = match frame.id {
            CHANGE_SAFETY => {
                let mut r = frame.reader();
                if r.read_i16_be()? != 0 {
                    return Err(invalid().into());
                }
                r.read_bool()?;
                r.read_bool()?;
                if !r.read_f32_be()?.is_finite() || !r.read_f32_be()?.is_finite() {
                    return Err(invalid().into());
                }
                r.ensure_eof()?;
                let now = Instant::now();
                if !self.pvp.enabled
                    || !self.pvp.safety
                    || session.safety_cooldown.is_some_and(|until| now < until)
                {
                    return Ok(out);
                }
                // SafetyPacket is a toggle request. The server owns the state and timer.
                session.safety_enabled = !session.safety_enabled;
                session.safety_cooldown = Some(now + std::time::Duration::from_secs(3));
                let mut w = barricade_protocol::PacketWriter::new();
                w.write_i16_be(online_id.0);
                w.write_bool(session.safety_enabled);
                w.write_bool(!session.safety_enabled);
                w.write_f32_be(3.0);
                w.write_f32_be(0.0);
                let sync = GamePacketFrame {
                    id: CHANGE_SAFETY,
                    payload: w.finish(),
                };
                out.push(game(peer, sync.clone()));
                sync
            }
            PLAYER_DATA_REQUEST => {
                let mut r = frame.reader();
                let id = OnlineId(r.read_i16_be()?);
                r.ensure_eof()?;
                let Some(other) = world.player(id) else {
                    return Ok(Vec::new());
                };
                if id == online_id || !player_relevant(world, online_id, id) {
                    return Ok(Vec::new());
                }
                let remote = sessions
                    .get(other.peer_id)
                    .filter(|s| s.state == SessionState::InWorld)
                    .ok_or_else(invalid)?;
                let appearance = remote.appearance.as_ref().ok_or_else(invalid)?;
                let mut player =
                    ConnectedPlayerPacket::remote(id, other.pos, &other.username, appearance)?;
                player.attachments = remote.connected_attachments(world)?;
                player.role = super::admin::wire_role(remote.account_role);
                return Ok(vec![game(peer, player.encode()?)]);
            }
            HUMAN_VISUAL => {
                let pkt = HumanVisualPacket::decode(body)?;
                if pkt.player_id != 0 {
                    return Err(ProtocolError::InvalidField("human visual slot").into());
                }
                pkt.with_online_id(online_id).encode()?
            }
            SYNC_CLOTHING => {
                let pkt = SyncClothingPacket::decode(body)?;
                self.accept_clothing(session, pkt)?
            }
            SYNC_VISUALS => {
                let pkt = SyncVisualsPacket::decode(body)?;
                if pkt.player_id != 0 {
                    return Err(ProtocolError::InvalidField("sync visuals slot").into());
                }
                pkt.with_online_id(online_id).encode()?
            }
            EQUIP => {
                let req = EquipRequest::decode(body)?;
                if req.player_id != 0 {
                    return Err(ProtocolError::InvalidField("equip slot").into());
                }
                let owner_inv = ContainerKey::PlayerInventory(online_id);
                let resolve_hand = |raw: i32| -> Result<Option<ItemId>, DispatchError> {
                    if raw == -1 {
                        return Ok(None);
                    }
                    if raw <= 0 {
                        return Err(ProtocolError::InvalidField("equip item ID").into());
                    }
                    let id = ItemId(raw as u64);
                    if world
                        .get_item(id)
                        .is_some_and(|rec| rec.location == owner_inv)
                    {
                        Ok(Some(id))
                    } else {
                        Err(ProtocolError::InvalidField("unowned equip item").into())
                    }
                };
                let primary = resolve_hand(req.primary_id)?;
                let secondary = resolve_hand(req.secondary_id)?;
                let sync = self
                    .build_equip_sync(online_id, primary, secondary, world)?
                    .encode()?;
                session.character.primary_hand = primary;
                session.character.secondary_hand = secondary;
                sync
            }
            STATE => {
                let pkt = StatePacket::decode(body)?;
                if pkt.char_kind != 1
                    || (pkt.char_online_id != online_id.0 && pkt.char_online_id != 0)
                {
                    return Err(ProtocolError::InvalidField("state character").into());
                }
                if let Some((wounds, death)) = crate::combat::accept_landing(
                    session,
                    world,
                    &self.items,
                    &pkt,
                    self.started.elapsed().as_millis() as u64,
                )
                .map_err(|_| invalid())?
                {
                    let stats = session.player_stats_packet().encode()?;
                    let mask = Treatment::Bandage { apply: false }.sync_mask()
                        | (1 << 6)
                        | (1 << 27)
                        | (1 << 40);
                    let frames = session
                        .parts
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| wounds & (1 << i) != 0)
                        .map(|(i, p)| p.sync_treatment(online_id, i as u8, mask))
                        .collect::<Result<Vec<_>, _>>()?;
                    for wound in frames {
                        out.push(game(peer, wound.clone()));
                        Self::relay_player(sessions, world, online_id, wound, &mut out);
                    }
                    self.player_damage(
                        sessions,
                        world,
                        online_id,
                        CharacterId::Unknown,
                        death,
                        &mut out,
                    )?;
                    out.push(game(peer, stats));
                }
                pkt.with_player_online_id(online_id).encode()?
            }
            PLAYER_UPDATE_RELIABLE | PLAYER_UPDATE_UNRELIABLE => {
                // Seated actors follow the accepted vehicle pose, not their independent walk packet.
                let seated_pos = world
                    .vehicle_seat(online_id)
                    .and_then(|_| world.player(online_id).map(|p| p.pos));
                let (pos, relay) = if frame.id == PLAYER_UPDATE_UNRELIABLE {
                    let mut update =
                        PlayerUpdateUnreliable::decode(body)?.with_online_id(online_id);
                    if let Some(pos) = seated_pos {
                        update.pos = pos;
                        update.prediction_type = 0;
                        update.path = None;
                    }
                    if update.disconnected {
                        return Err(invalid().into());
                    }
                    (update.pos, update.encode()?)
                } else {
                    let mut update = PlayerUpdateReliable::decode(body)?.with_online_id(online_id);
                    if let Some(pos) = seated_pos {
                        update.pos = pos;
                        update.prediction_type = 0;
                        update.path = None;
                    }
                    if update.disconnected {
                        return Err(invalid().into());
                    }
                    (update.pos, update.encode()?)
                };
                let before = world.player(online_id).ok_or_else(invalid)?.chunk();
                if !world.update_player_pos(online_id, pos) {
                    return Err(ProtocolError::InvalidField("movement").into());
                }
                if before != world.player(online_id).ok_or_else(invalid)?.chunk() {
                    world.refresh_chunk_interest(online_id);
                    if let Some(player) = world.player(online_id) {
                        self.corpse_views.retain(peer, &player.loaded_chunks);
                    }
                    out.push(game(
                        peer,
                        ServerMapPacket::for_grid(0, pos, session.chunk_grid_width)?.encode()?,
                    ));
                }
                session.last_movement_tx = Some(Instant::now());
                session.last_movement_packet = Some(GamePacketFrame {
                    id: PLAYER_UPDATE_RELIABLE,
                    payload: relay.payload.clone(),
                });
                debug!(peer_id = peer.0, ?pos, "movement applied");
                relay
            }
            _ => return Ok(Vec::new()),
        };
        Self::relay_player(sessions, world, online_id, relay, &mut out);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunks::FlatWorldChunkProvider;
    use crate::config::ServerConfig;
    use crate::rate_limit::PeerRateLimiter;
    use barricade_core::WorldPos;

    #[test]
    fn sandbox_changes_hunger_without_speeding_up_the_food_timer() {
        let advance = |day: i32, stats: i32| {
            let mut world = WorldState::default();
            let config = ServerConfig {
                sandbox: [
                    ("DayLength".into(), day.to_string()),
                    ("StatsDecrease".into(), stats.to_string()),
                ]
                .into(),
                ..Default::default()
            };
            let handler = ProtocolHandler::new(
                &config,
                Box::new(FlatWorldChunkProvider),
                WorldPos {
                    x: 0.0,
                    y: 0.0,
                    z: 0,
                },
                &mut world,
            )
            .unwrap();
            let mut sessions = SessionManager::new(1).unwrap();
            let peer = PeerId(1);
            sessions
                .admit_peer(
                    peer,
                    ([127, 0, 0, 1], 42).into(),
                    1,
                    1400,
                    world.tick(),
                    crate::tests::test_limiter(),
                )
                .unwrap();
            let s = sessions.get_mut(peer).unwrap();
            s.state = SessionState::InWorld;
            s.character.health_from_food_timer = 24.0;
            handler.advance_stats(&mut sessions, world.tick(), 1, &mut Vec::new());
            let c = &sessions.get(peer).unwrap().character;
            assert_eq!(c.health_from_food_timer, 0.0);
            c.hunger
        };
        let normal = advance(3, 3);
        assert!(normal > 0.0);
        assert_eq!(advance(3, 1), 2.0 * normal);
        assert_eq!(advance(5, 3), 0.5 * normal);
        assert!(advance(4, 5) < advance(4, 3));
    }

    #[test]
    fn movement_recenters_map_and_limits_relays_to_the_observers_grid() {
        let spawn = WorldPos {
            x: 7.5,
            y: 0.5,
            z: 0,
        };
        let mut world = WorldState::default();
        let mut sessions = SessionManager::new(3).unwrap();
        let mut handler = ProtocolHandler::new(
            &ServerConfig::default(),
            Box::new(FlatWorldChunkProvider),
            spawn,
            &mut world,
        )
        .unwrap();
        for (peer, x) in [(PeerId(1), 7.5), (PeerId(2), -40.0), (PeerId(3), -40.5)] {
            let id = sessions
                .admit_peer(
                    peer,
                    "127.0.0.1:42".parse().unwrap(),
                    peer.0,
                    1400,
                    world.tick(),
                    PeerRateLimiter::new(512, 512, 20, handler.started),
                )
                .unwrap();
            sessions.get_mut(peer).unwrap().state = SessionState::InWorld;
            assert!(world.spawn_player(id, peer, format!("p{}", peer.0), WorldPos { x, ..spawn }));
            world.refresh_chunk_interest(id);
        }
        let pos = WorldPos { x: 8.5, ..spawn };
        let movement = PlayerUpdateReliable {
            player_slot: 0,
            prediction_type: 0,
            pos,
            direction: 0.0,
            move_direction: 0.0,
            speed: 0.0,
            distance: 0,
            path: None,
            state_flags: 0,
            variables: vec![],
            disconnected: false,
            hit_vehicle_id: -1,
        }
        .encode()
        .unwrap();
        let equip = EquipRequest {
            player_id: 0,
            primary_id: -1,
            secondary_id: -1,
        }
        .encode()
        .unwrap();
        for (index, frame) in [movement.clone(), movement, equip].into_iter().enumerate() {
            let id = frame.id;
            let out = handler
                .handle_player_sync(&mut sessions, &mut world, PeerId(1), frame)
                .ok()
                .unwrap();
            assert_eq!(out.len(), if index == 0 { 2 } else { 1 });
            for command in out {
                let ServerCommand::Send(packet) = command else {
                    panic!("expected a packet")
                };
                let frame = GamePacketFrame::decode(packet.payload).unwrap();
                if packet.peer == PeerId(1) {
                    assert_eq!(frame.id, packet_id::SERVER_MAP);
                    assert_eq!(
                        ServerMapPacket::decode(&frame.payload).unwrap(),
                        ServerMapPacket::initial(0, pos)
                    );
                } else {
                    assert_eq!((packet.peer, frame.id), (PeerId(2), id));
                }
            }
        }
    }
}
