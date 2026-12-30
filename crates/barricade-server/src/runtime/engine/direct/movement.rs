use barricade_core::{ChunkCoord, OnlineId, Reliability};
use barricade_protocol::packets::PlayerUpdateUnreliable;
use barricade_protocol::{GamePacketFrame, packet_id};

use crate::handler::ServerCommand;
use crate::spatial::DENSE_CHUNK;
use crate::world::WorldState;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct MotionKey {
    pub(super) source: OnlineId,
    chunk: ChunkCoord,
    z: i8,
    direction: u32,
    move_direction: u32,
    speed: u32,
    distance: u8,
}

pub(super) struct Sample {
    frame: GamePacketFrame,
    key: MotionKey,
}

impl Sample {
    pub(super) fn for_command(&self, command: &ServerCommand) -> Option<MotionKey> {
        let ServerCommand::Send(packet) = command else {
            return None;
        };
        // Relays from spatial::relay clone the same Bytes including the envelope.
        let body = packet.payload.get(3..)?;
        (packet.reliability == Reliability::UnreliableSequenced
            && body.as_ptr() == self.frame.payload.as_ptr()
            && body.len() == self.frame.payload.len())
        .then_some(self.key)
    }
}

pub(super) fn motion_key(command: &ServerCommand, world: &WorldState) -> Option<Sample> {
    let ServerCommand::Send(packet) = command else {
        return None;
    };
    if packet.reliability != Reliability::UnreliableSequenced {
        return None;
    }
    let frame = GamePacketFrame::decode(packet.payload.clone()).ok()?;
    if frame.id != packet_id::PLAYER_UPDATE_UNRELIABLE {
        return None;
    }
    let movement = PlayerUpdateUnreliable::decode(&frame.payload).ok()?;
    if movement.prediction_type != 0
        || movement.state_flags != 0
        || !movement.variables.is_empty()
        || movement.disconnected
        || movement.hit_vehicle_id != -1
    {
        return None;
    }
    let source = OnlineId(movement.player_slot);
    let player = world.player(source)?;
    let chunk = player.chunk();
    if player.pos != movement.pos || world.residents_in(chunk) <= DENSE_CHUNK {
        return None;
    }
    Some(Sample {
        frame,
        key: MotionKey {
            source,
            chunk,
            z: movement.pos.z,
            direction: movement.direction.to_bits(),
            move_direction: movement.move_direction.to_bits(),
            speed: movement.speed.to_bits(),
            distance: movement.distance,
        },
    })
}
