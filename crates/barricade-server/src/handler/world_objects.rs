use barricade_core::{OnlineId, PeerId, SquareCoord};
use barricade_protocol::packets::*;
use barricade_protocol::{PacketReader, ProtocolError};
use tracing::debug;

use super::{DispatchError, ProtocolHandler, ServerCommand, can_access, game, within_reach};
use crate::session::SessionManager;
use crate::world::{ContainerKey, ObjectKey, WorldState};

impl ProtocolHandler {
    pub(super) fn handle_client_command(
        &mut self,
        sessions: &SessionManager,
        world: &mut WorldState,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let mut r = PacketReader::new(body);
        if !matches!(r.read_i8()?, -1 | 0) {
            return Ok(Vec::new());
        }
        match r.read_bytes_u16_be()? {
            b"vehicle" => return Ok(self.handle_vehicle_command(sessions, world, actor, r)?),
            b"forageData" => {
                return Ok(self.handle_forage_command(sessions, world, actor, "forageData", r)?);
            }
            b"foraging" => {
                return Ok(self.handle_forage_command(sessions, world, actor, "foraging", r)?);
            }
            b"object" if r.read_bytes_u16_be()? == b"openCloseCurtain" => {
                return Ok(self.direct_curtain(sessions, world, actor, r)?);
            }
            b"stove" if r.read_bytes_u16_be()? == b"setOvenParamsAndToggle" => {}
            _ => return Ok(Vec::new()),
        }
        let (square, seconds_timer, max_temperature) = stove_args(r)?;
        if !can_access(world, actor, ContainerKey::GroundSquare(square))
            || !world.player(actor).is_some_and(|p| {
                p.pos.z == square.z
                    && (p.pos.x - square.x as f32).hypot(p.pos.y - square.y as f32) <= 3.0
            })
        {
            return Ok(Vec::new());
        }

        // ClientCommands.lua:1136-1145 addresses every stove on the square, by type.
        let mut out = Vec::new();
        for object_index in 0..=i8::MAX as u8 {
            let key = ObjectKey {
                square,
                object_index,
            };
            let Some(stove) = world.stove_state(key) else {
                continue;
            };
            let Ok((stove, notify)) =
                world.sync_stove(key, actor, !stove.activated, seconds_timer, max_temperature)
            else {
                continue;
            };
            let frame = SyncIsoObject::Stove {
                square,
                object_index: world.wire_object_index(square, object_index),
                activated: stove.activated,
                seconds_timer: stove.seconds_timer,
                max_temperature: stove.max_temperature,
            }
            .encode()?;
            for session in sessions
                .in_world()
                .filter(|s| notify.binary_search(&s.online_id).is_ok())
            {
                out.push(game(session.peer_id, frame.clone()));
            }
        }
        Ok(out)
    }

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
                let Some(obj_idx) = u8::try_from(object_index)
                    .ok()
                    .and_then(|index| world.base_object_index(square, index))
                else {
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
                let Some(obj_idx) = u8::try_from(object_index)
                    .ok()
                    .and_then(|index| world.base_object_index(square, index))
                else {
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
                let Some(obj_idx) = u8::try_from(object_index)
                    .ok()
                    .and_then(|index| world.base_object_index(square, index))
                else {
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
            SyncIsoObject::Curtain {
                square,
                object_index,
                open,
            } => {
                return Ok(self.sync_curtain_state(
                    sessions,
                    world,
                    actor,
                    HouseTarget {
                        square,
                        object_index,
                    },
                    open,
                )?);
            }
            SyncIsoObject::Door(_) | SyncIsoObject::Generator { .. } => return Ok(Vec::new()),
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
        &mut self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let pkt = SmashWindowPacket::decode(body)?;
        let Some(obj_idx) = u8::try_from(pkt.object_index)
            .ok()
            .and_then(|index| world.base_object_index(pkt.square, index))
        else {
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
        if !remove_glass {
            self.window_noise(world, pkt.square, &mut out)?;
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

// ISOvenUI.lua:167-169 sends exactly five TableNetworkUtils string -> double pairs.
fn stove_args(mut r: PacketReader<'_>) -> Result<(SquareCoord, i32, f32), ProtocolError> {
    let invalid = || ProtocolError::InvalidField("stove arguments");
    if !r.read_bool()? || r.read_i32_be()? != 5 {
        return Err(invalid());
    }
    let mut args = [None; 5];
    for _ in 0..5 {
        if r.read_u8()? != 0 {
            return Err(invalid());
        }
        let slot = match r.read_bytes_u16_be()? {
            b"x" => &mut args[0],
            b"y" => &mut args[1],
            b"z" => &mut args[2],
            b"timer" => &mut args[3],
            b"maxTemperature" => &mut args[4],
            _ => return Err(invalid()),
        };
        if r.read_u8()? != 1 {
            return Err(invalid());
        }
        let value = r.read_f64_be()?;
        if !value.is_finite() || slot.replace(value).is_some() {
            return Err(invalid());
        }
    }
    r.ensure_eof()?;
    let [Some(x), Some(y), Some(z), Some(timer), Some(temp)] = args else {
        return Err(invalid());
    };
    let integer = |n: f64| {
        (n == f64::from(n as i32))
            .then_some(n as i32)
            .ok_or_else(invalid)
    };
    let square = SquareCoord {
        x: integer(x)?,
        y: integer(y)?,
        z: i8::try_from(integer(z)?).map_err(|_| invalid())?,
    };
    if !SquareCoord::is_valid_z(square.z) || !(0.0..=500.0).contains(&temp) || timer < 0.0 {
        return Err(invalid());
    }
    Ok((square, integer(timer)?, temp as f32))
}
