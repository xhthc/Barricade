//! Build 42.23 WorldSoundPacket. CharacterID is a BE short followed by the type byte.
use super::{
    CharacterId, GamePacketFrame, PacketDecode, PacketEncode, PacketReader, PacketWriter,
    ProtocolError, SquareCoord, frame, packet_id, require,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldSoundPacket {
    pub square: SquareCoord,
    pub radius: i32,
    pub volume: i32,
    pub stress_humans: bool,
    pub zombie_ignore_dist: f32,
    pub stress_mod: f32,
    pub source_is_zombie: bool,
    pub repeating: bool,
    pub stress_animals: bool,
    pub stress_zombies: bool,
    pub source: CharacterId,
}

impl WorldSoundPacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            SquareCoord::is_valid_z(self.square.z)
                && (1..=1000).contains(&self.radius)
                && (0..=1000).contains(&self.volume)
                && (0.0..=self.radius as f32).contains(&self.zombie_ignore_dist)
                && (0.0..=100.0).contains(&self.stress_mod),
            "world sound fields",
        )
    }
}

impl PacketDecode for WorldSoundPacket {
    fn decode(body: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(body);
        let x = r.read_i32_be()?;
        let y = r.read_i32_be()?;
        let z = i8::try_from(r.read_i32_be()?)
            .map_err(|_| ProtocolError::InvalidField("world sound z"))?;
        let packet = Self {
            square: SquareCoord { x, y, z },
            radius: r.read_i32_be()?,
            volume: r.read_i32_be()?,
            stress_humans: r.read_bool()?,
            zombie_ignore_dist: r.read_f32_be()?,
            stress_mod: r.read_f32_be()?,
            source_is_zombie: r.read_bool()?,
            repeating: r.read_bool()?,
            stress_animals: r.read_bool()?,
            stress_zombies: r.read_bool()?,
            source: CharacterId::read(&mut r)?,
        };
        r.ensure_eof()?;
        packet.validate()?;
        Ok(packet)
    }
}

impl PacketEncode for WorldSoundPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(36);
        for n in [
            self.square.x,
            self.square.y,
            i32::from(self.square.z),
            self.radius,
            self.volume,
        ] {
            w.write_i32_be(n);
        }
        w.write_bool(self.stress_humans);
        w.write_f32_be(self.zombie_ignore_dist);
        w.write_f32_be(self.stress_mod);
        for flag in [
            self.source_is_zombie,
            self.repeating,
            self.stress_animals,
            self.stress_zombies,
        ] {
            w.write_bool(flag);
        }
        self.source.write(&mut w)?;
        Ok(frame(packet_id::WORLD_SOUND, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn world_sound_java_field_order_and_limits() {
        let fixture = [
            0, 0, 1, 2, 0, 0, 3, 4, 0, 0, 0, 0, 0, 0, 0, 30, 0, 0, 0, 30, 0, 0, 0, 0, 0, 0x3f,
            0x80, 0, 0, 0, 0, 0, 1, 0, 7, 1,
        ];
        let packet = WorldSoundPacket::decode(&fixture).unwrap();
        assert_eq!(packet.source, CharacterId::Player(7));
        assert_eq!(packet.encode().unwrap().payload.as_ref(), fixture);
        for n in 0..fixture.len() {
            assert!(WorldSoundPacket::decode(&fixture[..n]).is_err());
        }
        for (i, b) in [(12, 127), (21, 0x7f), (11, 127), (33, 127)] {
            let mut bad = fixture;
            bad[i] = b;
            assert!(WorldSoundPacket::decode(&bad).is_err());
        }
    }
}
