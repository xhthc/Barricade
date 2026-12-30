use barricade_core::{OnlineId, PeerId};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError, packet_id};
use std::time::Instant;
use tracing::debug;

use super::{DispatchError, ProtocolHandler, ServerCommand, game};
use crate::session::{SessionManager, SessionState};
use crate::world::{ContainerKey, ItemId, WorldState};

pub(crate) fn player_relevant(world: &WorldState, viewer: OnlineId, subject: OnlineId) -> bool {
    world
        .player(subject)
        .and_then(|player| world.subscribers_for_chunk(player.chunk()))
        .is_some_and(|ids| ids.contains(&viewer))
}

impl ProtocolHandler {
    pub(crate) fn advance_stats(
        sessions: &mut SessionManager,
        now: barricade_core::ServerTick,
        tick_rate: u32,
        day_length_seconds: u32,
        out: &mut Vec<ServerCommand>,
    ) {
        for player in sessions
            .iter_mut()
            .filter(|s| s.state == SessionState::InWorld)
        {
            let before = player.character.food_moodles();
            if !player
                .character
                .advance_metabolism_for_day(1.0 / tick_rate as f32, day_length_seconds)
            {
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
                let appearance = sessions
                    .get(other.peer_id)
                    .filter(|s| s.state == SessionState::InWorld)
                    .and_then(|s| s.appearance.as_ref())
                    .ok_or_else(invalid)?;
                let player =
                    ConnectedPlayerPacket::remote(id, other.pos, &other.username, appearance)?;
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
                if pkt.player_id != 0 {
                    return Err(ProtocolError::InvalidField("sync clothing slot").into());
                }
                pkt.with_online_id(online_id).encode()?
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
                pkt.with_player_online_id(online_id).encode()?
            }
            PLAYER_UPDATE_RELIABLE | PLAYER_UPDATE_UNRELIABLE => {
                let (pos, relay) = if frame.id == PLAYER_UPDATE_UNRELIABLE {
                    let update = PlayerUpdateUnreliable::decode(body)?.with_online_id(online_id);
                    if update.disconnected {
                        return Err(invalid().into());
                    }
                    (update.pos, update.encode()?)
                } else {
                    let update = PlayerUpdateReliable::decode(body)?.with_online_id(online_id);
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
                    out.push(game(
                        peer,
                        ServerMapPacket {
                            chunk_grid_width: session.chunk_grid_width,
                            ..ServerMapPacket::initial(0, pos)
                        }
                        .encode()?,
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
        for viewer in sessions.in_world() {
            if viewer.peer_id != peer && player_relevant(world, viewer.online_id, online_id) {
                out.push(game(viewer.peer_id, relay.clone()));
            }
        }
        Ok(out)
    }
    pub(super) fn build_equip_sync(
        &self,
        online_id: OnlineId,
        primary_id: Option<ItemId>,
        secondary_id: Option<ItemId>,
        world: &WorldState,
    ) -> Result<EquipSync, ProtocolError> {
        let hand = |id: Option<ItemId>| -> Result<_, ProtocolError> {
            let Some(item) = id.and_then(|id| world.get_item(id)) else {
                return Ok(HandStatus::Empty);
            };
            Ok(self
                .items
                .encode_wire_item_blob(item, world)?
                .map_or(HandStatus::Empty, HandStatus::item))
        };
        let primary = hand(primary_id)?;
        let secondary = match (primary_id, secondary_id) {
            (Some(p), Some(s)) if p == s && !matches!(primary, HandStatus::Empty) => {
                HandStatus::SameAsPrimary
            }
            _ => hand(secondary_id)?,
        };
        Ok(EquipSync {
            online_id,
            primary,
            secondary,
        })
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
