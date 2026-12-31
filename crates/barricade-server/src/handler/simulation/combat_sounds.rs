use super::{ProtocolError, ProtocolHandler, ServerCommand, SquareCoord, WorldState, game};
use crate::world::vehicle_authority::VehicleNoise;
use barricade_protocol::packets::{CharacterId, PacketEncode, WorldSoundPacket};
use std::time::Duration;

pub(super) fn sound(
    square: SquareCoord,
    source: CharacterId,
    radius: i32,
    volume: i32,
) -> WorldSoundPacket {
    WorldSoundPacket {
        square,
        source,
        radius,
        volume,
        stress_humans: false,
        zombie_ignore_dist: 0.0,
        stress_mod: 1.0,
        source_is_zombie: false,
        repeating: false,
        stress_animals: true,
        stress_zombies: true,
    }
}

impl ProtocolHandler {
    pub(super) fn player_callout(
        &mut self,
        world: &WorldState,
        session: &mut crate::session::PeerSession,
        packet: WorldSoundPacket,
        now: u64,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let actor = session.online_id;
        let Some(pos) = world.player(actor).map(|p| p.pos) else {
            return Ok(());
        };
        let square = SquareCoord {
            x: pos.x.floor() as i32,
            y: pos.y.floor() as i32,
            z: pos.z,
        };
        // Vanilla Callout (normal / sneaking). Greater radii must come from a verified server action.
        if !matches!(packet.radius, 6 | 30)
            || packet
                != sound(
                    square,
                    CharacterId::Player(actor.0),
                    packet.radius,
                    packet.radius,
                )
            || session
                .last_world_shout_ms
                .is_some_and(|t| now.saturating_sub(t) < 1000)
        {
            return Ok(());
        }
        session.last_world_shout_ms = Some(now);
        self.world_noise(world, packet, now, out)
    }

    pub(in crate::handler) fn vehicle_noise(
        &mut self,
        world: &WorldState,
        square: SquareCoord,
        noise: VehicleNoise,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let packet = match noise {
            VehicleNoise::Horn => sound(square, CharacterId::Unknown, 150, 150),
            VehicleNoise::Siren => WorldSoundPacket {
                repeating: true,
                stress_zombies: world.siren_attracts_zombies(),
                ..sound(square, CharacterId::Unknown, 100, 60)
            },
        };
        self.world_noise(
            world,
            packet,
            self.started.elapsed().as_millis() as u64,
            out,
        )
    }

    pub(in crate::handler) fn window_noise(
        &mut self,
        world: &WorldState,
        square: SquareCoord,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        // IsoWindow.smashWindow: addSound(null, x, y, z, 10, 20, true, 4f, 15f).
        let mut packet = sound(square, CharacterId::Unknown, 10, 20);
        packet.zombie_ignore_dist = 4.0;
        packet.stress_mod = 15.0;
        packet.stress_humans = true;
        self.world_noise(
            world,
            packet,
            self.started.elapsed().as_millis() as u64,
            out,
        )
    }

    pub(super) fn world_noise(
        &mut self,
        world: &WorldState,
        sound: WorldSoundPacket,
        now: u64,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let packet = sound.encode()?;
        for peer in crate::spatial::viewers_at(world, sound.square.chunk_coord()) {
            out.push(game(peer, packet.clone()));
        }
        if let Some(zombies) = &mut self.zombies {
            zombies.hear(&sound, Duration::from_millis(now), out)?;
        }
        Ok(())
    }
}
