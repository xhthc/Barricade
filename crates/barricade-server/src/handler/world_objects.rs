use barricade_core::{OnlineId, PeerId};
use barricade_protocol::ProtocolError;
use barricade_protocol::packets::*;
use tracing::debug;

use super::{DispatchError, ProtocolHandler, ServerCommand, can_access, game, within_reach};
use crate::session::SessionManager;
use crate::world::{ContainerKey, DoorKey, DoorState, ObjectKey, WorldState};

impl ProtocolHandler {
    pub(super) fn handle_sync_iso_object(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let obj = match SyncIsoObject::decode(body) {
            Ok(obj) => obj,
            Err(ProtocolError::InvalidField("iso object class")) => {
                debug!(peer_id = peer.0, "ignoring unsupported SyncIsoObject class");
                return Ok(Vec::new());
            }
            Err(error) => return Err(error.into()),
        };

        let (frame, notify) = match obj {
            SyncIsoObject::Stove {
                square,
                object_index,
                activated,
                seconds_timer,
                max_temperature,
            } => {
                let Ok(obj_idx) = u8::try_from(object_index) else {
                    return Ok(Vec::new());
                };
                if !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return Ok(Vec::new());
                }
                let key = ObjectKey {
                    square,
                    object_index: obj_idx,
                };
                let Ok((stove, notify)) =
                    world.sync_stove(key, actor, activated, seconds_timer, max_temperature)
                else {
                    return Ok(Vec::new());
                };
                let frame = SyncIsoObject::Stove {
                    square,
                    object_index,
                    activated: stove.activated,
                    seconds_timer: stove.seconds_timer,
                    max_temperature: stove.max_temperature,
                }
                .encode()?;
                (frame, notify)
            }
            SyncIsoObject::LightSwitch {
                square,
                object_index,
                activated,
            } => {
                let Ok(obj_idx) = u8::try_from(object_index) else {
                    return Ok(Vec::new());
                };
                if !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return Ok(Vec::new());
                }
                let key = ObjectKey {
                    square,
                    object_index: obj_idx,
                };
                let Ok((ls, notify)) = world.sync_light_switch(key, actor, activated) else {
                    return Ok(Vec::new());
                };
                let frame = SyncIsoObject::LightSwitch {
                    square,
                    object_index,
                    activated: ls.activated,
                }
                .encode()?;
                (frame, notify)
            }
            SyncIsoObject::Window {
                square,
                object_index,
                open,
                destroyed,
                locked,
                glass_removed,
                ..
            } => {
                let Ok(obj_idx) = u8::try_from(object_index) else {
                    return Ok(Vec::new());
                };
                if !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return Ok(Vec::new());
                }
                let key = ObjectKey {
                    square,
                    object_index: obj_idx,
                };
                let Ok((win, notify)) =
                    world.sync_window(key, actor, open, locked, destroyed, glass_removed)
                else {
                    return Ok(Vec::new());
                };
                let frame = SyncIsoObject::Window {
                    square,
                    object_index,
                    open: win.is_open,
                    destroyed: win.destroyed,
                    locked: win.is_locked,
                    perma_locked: win.perma_locked,
                    glass_removed: win.glass_removed,
                    health: win.health,
                }
                .encode()?;
                (frame, notify)
            }
            SyncIsoObject::Door(_) => return Ok(Vec::new()),
        };

        let mut out = Vec::new();
        for s in sessions.in_world() {
            if notify.binary_search(&s.online_id).is_ok() {
                out.push(game(s.peer_id, frame.clone()));
            }
        }
        Ok(out)
    }

    pub(super) fn handle_smash_window(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let pkt = SmashWindowPacket::decode(body)?;
        let Ok(obj_idx) = u8::try_from(pkt.object_index) else {
            return Ok(Vec::new());
        };
        if !can_access(world, actor, ContainerKey::GroundSquare(pkt.square))
            || !within_reach(world, actor, ContainerKey::GroundSquare(pkt.square))
        {
            return Ok(Vec::new());
        }
        let key = ObjectKey {
            square: pkt.square,
            object_index: obj_idx,
        };
        let remove_glass = pkt.action == SMASH_WINDOW_ACTION_REMOVE_GLASS;
        let Ok((win, notify)) = world.smash_window(key, actor, remove_glass) else {
            debug!(peer_id = peer.0, ?key, remove_glass, "SmashWindow ignored");
            return Ok(Vec::new());
        };
        let win_sync = SyncIsoObject::Window {
            square: key.square,
            object_index: pkt.object_index,
            open: win.is_open,
            destroyed: win.destroyed,
            locked: win.is_locked,
            perma_locked: win.perma_locked,
            glass_removed: win.glass_removed,
            health: win.health,
        }
        .encode()?;
        let broken_glass = if remove_glass {
            None
        } else {
            Some(AddBrokenGlassPacket { square: key.square }.encode()?)
        };

        let mut out = Vec::new();
        for s in sessions.in_world() {
            if notify.binary_search(&s.online_id).is_ok() {
                out.push(game(s.peer_id, win_sync.clone()));
                if let Some(ref glass) = broken_glass {
                    out.push(game(s.peer_id, glass.clone()));
                }
            }
        }
        Ok(out)
    }

    pub(super) fn handle_add_broken_glass(
        &self,
        sessions: &SessionManager,
        world: &WorldState,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let pkt = AddBrokenGlassPacket::decode(body)?;
        if !can_access(world, actor, ContainerKey::GroundSquare(pkt.square))
            || !within_reach(world, actor, ContainerKey::GroundSquare(pkt.square))
        {
            return Ok(Vec::new());
        }
        let frame = pkt.encode()?;
        let Some(subscribers) = world.subscribers_for_chunk(pkt.square.chunk_coord()) else {
            return Ok(Vec::new());
        };
        Ok(sessions
            .in_world()
            .filter(|s| subscribers.contains(&s.online_id))
            .map(|s| game(s.peer_id, frame.clone()))
            .collect())
    }
}
pub(super) fn door_sync(
    key: DoorKey,
    door: &DoorState,
    parts: Vec<NetObjectRef>,
) -> SyncIsoObjectPacket {
    SyncIsoObjectPacket {
        square: key.square,
        object_index: door.object_index.into(),
        is_open: door.is_open,
        locked: door.is_locked,
        locked_by_key: false,
        was_trying_toggle_locked_door: false,
        was_trying_toggle_barricaded_door: false,
        health: 500,
        last_player_online_id: door.last_actor.map_or(-1, |id| id.0),
        parts,
    }
}
