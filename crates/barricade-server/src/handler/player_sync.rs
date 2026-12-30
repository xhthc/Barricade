use barricade_core::{OnlineId, PeerId};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError, WireEnvelope, packet_id};
use std::time::Instant;
use tracing::debug;

use super::{DispatchError, ProtocolHandler, ServerCommand, game, send};
use crate::session::{SessionManager, SessionState};
use crate::world::{ContainerKey, ItemId, WorldState};

impl ProtocolHandler {
    pub(crate) fn advance_stats(
        sessions: &mut SessionManager,
        now: barricade_core::ServerTick,
        tick_rate: u32,
        out: &mut Vec<ServerCommand>,
    ) {
        for player in sessions
            .iter_mut()
            .filter(|s| s.state == SessionState::InWorld)
        {
            let timer = player.character.health_from_food_timer;
            if !player.character.advance_metabolism(1.0 / tick_rate as f32) {
                continue;
            }
            let expired = timer > 0.0 && player.character.health_from_food_timer == 0.0;
            if (expired
                || player.character.hunger == 1.0 && timer == 0.0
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
        let reply = match frame.id {
            PLAYER_DATA_REQUEST => {
                let mut r = frame.reader();
                let id = OnlineId(r.read_i16_be()?);
                r.ensure_eof()?;
                let Some(other) = world.player(id) else {
                    return Ok(Vec::new());
                };
                if id == online_id
                    || !world
                        .subscribers_for_chunk(other.chunk())
                        .is_some_and(|ids| ids.contains(&online_id))
                {
                    return Ok(Vec::new());
                }
                let appearance = sessions
                    .get(other.peer_id)
                    .filter(|s| s.state == SessionState::InWorld)
                    .and_then(|s| s.appearance.as_ref())
                    .ok_or_else(invalid)?;
                ConnectedPlayerPacket::remote(id, other.pos, &other.username, appearance)?
                    .encode()?
            }
            HUMAN_VISUAL => {
                let pkt = HumanVisualPacket::decode(body)?;
                if pkt.player_id != 0 {
                    return Err(ProtocolError::InvalidField("human visual slot").into());
                }
                let relay = pkt.with_online_id(online_id).encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, relay.clone()))
                    .collect());
            }
            SYNC_CLOTHING => {
                let pkt = SyncClothingPacket::decode(body)?;
                if pkt.player_id != 0 {
                    return Err(ProtocolError::InvalidField("sync clothing slot").into());
                }
                let relay = pkt.with_online_id(online_id).encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, relay.clone()))
                    .collect());
            }
            SYNC_VISUALS => {
                let pkt = SyncVisualsPacket::decode(body)?;
                if pkt.player_id != 0 {
                    return Err(ProtocolError::InvalidField("sync visuals slot").into());
                }
                let relay = pkt.with_online_id(online_id).encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, relay.clone()))
                    .collect());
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
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, sync.clone()))
                    .collect());
            }
            STATE => {
                let pkt = StatePacket::decode(body)?;
                if pkt.char_kind != 1
                    || (pkt.char_online_id != online_id.0 && pkt.char_online_id != 0)
                {
                    return Err(ProtocolError::InvalidField("state character").into());
                }
                let relay = pkt.with_player_online_id(online_id).encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, relay.clone()))
                    .collect());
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
                }
                session.last_movement_tx = Some(Instant::now());
                session.last_movement_packet = Some(GamePacketFrame {
                    id: PLAYER_UPDATE_RELIABLE,
                    payload: relay.payload.clone(),
                });
                debug!(peer_id = peer.0, ?pos, "movement applied");
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, relay.clone()))
                    .collect());
            }
            _ => return Ok(Vec::new()),
        };
        Ok(vec![send(peer, WireEnvelope::Game(reply))])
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
                .encode_wire_item_blob(item)?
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
