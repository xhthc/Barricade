use barricade_core::{OnlineId, WorldPos};

use super::spawn::{read_pos, write_pos};
use super::{frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

pub type PlayerUpdateReliable = PlayerPacket<true>;
pub type PlayerUpdateUnreliable = PlayerPacket<false>;

/// Both movement opcodes share a body; the sender must preserve the delivery mode.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerPacket<const RELIABLE: bool> {
    /// Local slot on C->S, assigned `OnlineId` on S->C.
    pub player_slot: i16,
    pub prediction_type: u8,
    pub pos: WorldPos,
    pub direction: f32,
    pub move_direction: f32,
    pub speed: f32,
    pub distance: u8,
    pub path: Option<[f32; 2]>,
    pub state_flags: u16,
    pub variables: Vec<(u8, f32)>,
    pub disconnected: bool,
    pub hit_vehicle_id: i16,
}

impl<const RELIABLE: bool> PlayerPacket<RELIABLE> {
    #[must_use]
    pub fn with_online_id(mut self, online_id: OnlineId) -> Self {
        self.player_slot = online_id.0;
        self
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (0..=1023).contains(&self.player_slot),
            "movement player reference",
        )?;
        require(
            self.prediction_type <= 2 && self.path.is_some() == (self.prediction_type == 2),
            "movement prediction",
        )?;
        require(
            self.direction.is_finite()
                && self.move_direction.is_finite()
                && self.speed.is_finite()
                && self.path.iter().flatten().all(|v| v.is_finite()),
            "movement float",
        )?;
        check_limit("movement variables", self.variables.len(), 2)?;
        for &(id, value) in &self.variables {
            require(id <= 13 && value.is_finite(), "movement variable")?;
        }
        Ok(())
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let player_slot = r.read_i16_be()?;
        let prediction_type = r.read_u8()?;
        let pos = read_pos(&mut r)?;
        let direction = r.read_f32_be()?;
        let move_direction = r.read_f32_be()?;
        let speed = r.read_f32_be()?;
        let distance = r.read_u8()?;
        let path = if prediction_type == 2 {
            Some([r.read_f32_be()?, r.read_f32_be()?])
        } else {
            None
        };
        let state_flags = r.read_u16_be()?;
        let n = usize::from(r.read_u8()?);
        require(
            n <= 2 && r.remaining() == 5 * n + 3,
            "movement variable count",
        )?;
        let mut variables = Vec::with_capacity(n);
        for _ in 0..n {
            variables.push((r.read_u8()?, r.read_f32_be()?));
        }
        let disconnected = r.read_bool()?;
        let hit_vehicle_id = r.read_i16_be()?;
        let packet = Self {
            player_slot,
            prediction_type,
            pos,
            direction,
            move_direction,
            speed,
            distance,
            path,
            state_flags,
            variables,
            disconnected,
            hit_vehicle_id,
        };
        packet.validate()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(52);
        w.write_i16_be(self.player_slot);
        w.write_u8(self.prediction_type);
        write_pos(&mut w, self.pos)?;
        w.write_f32_be(self.direction);
        w.write_f32_be(self.move_direction);
        w.write_f32_be(self.speed);
        w.write_u8(self.distance);
        if let Some([x, y]) = self.path {
            w.write_f32_be(x);
            w.write_f32_be(y);
        }
        w.write_u16_be(self.state_flags);
        w.write_u8(self.variables.len() as u8);
        for &(id, value) in &self.variables {
            w.write_u8(id);
            w.write_f32_be(value);
        }
        w.write_bool(self.disconnected);
        w.write_i16_be(self.hit_vehicle_id);
        let id = if RELIABLE {
            packet_id::PLAYER_UPDATE_RELIABLE
        } else {
            packet_id::PLAYER_UPDATE_UNRELIABLE
        };
        Ok(frame(id, w))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScoreboardUpdate {
    Request,
    /// Account, display name and ping in milliseconds (non-Steam).
    Reply(Vec<(String, String, i16)>),
}

impl ScoreboardUpdate {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.is_empty() {
            return Ok(Self::Request);
        }
        let mut r = PacketReader::new(payload);
        let n = r.read_u32_be()? as usize;
        require(n <= 1024 && n * 6 <= r.remaining(), "scoreboard count")?;
        let mut players = Vec::with_capacity(n);
        for _ in 0..n {
            players.push((
                r.read_string_limited(32)?,
                r.read_string_limited(256)?,
                r.read_i16_be()?,
            ));
        }
        r.ensure_eof()?;
        Ok(Self::Reply(players))
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        if let Self::Reply(players) = self {
            check_limit("scoreboard count", players.len(), 1024)?;
            w.write_u32_be(players.len() as u32);
            for (name, display, ping) in players {
                check_limit("account name", name.len(), 32)?;
                check_limit("display name", display.len(), 256)?;
                w.write_pz_string_i16(name)?;
                w.write_pz_string_i16(display)?;
                w.write_i16_be(*ping);
            }
        }
        Ok(frame(packet_id::SCOREBOARD_UPDATE, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_update_matches_42_byte_layout_and_rejects_bad_floors() {
        let wire = [
            0x86, 0, 13, 0, 0, 0, 0x46, 0x27, 0x1e, 0, 0x46, 0x12, 0x9e, 0, 0, 0, 0, 0, 0x3f, 0, 0,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x40, 0, 1, 0, 0x3c, 0x23, 0xd7, 0x0a, 0, 255, 255,
        ];
        let update = PlayerUpdateReliable::decode(&wire[3..]).unwrap();
        assert_eq!(
            update.pos,
            WorldPos {
                x: 10695.5,
                y: 9383.5,
                z: 0
            }
        );
        assert_eq!(update.variables, [(0, 0.01)]);
        assert_eq!(update.encode().unwrap().encode().as_ref(), wire);
        for z in [f32::NAN, f32::INFINITY, 32.0, -33.0, 0.5] {
            let mut bad = wire;
            bad[14..18].copy_from_slice(&z.to_be_bytes());
            assert!(PlayerUpdateReliable::decode(&bad[3..]).is_err());
        }
    }

    #[test]
    fn variable_update_path_replaces_only_sender() {
        for (prediction_type, path) in [(0, None), (1, None), (2, Some([17.0, -0.5]))] {
            let update = PlayerUpdateReliable {
                player_slot: 0,
                prediction_type,
                pos: WorldPos {
                    x: 4.5,
                    y: 8.5,
                    z: -1,
                },
                direction: 0.1,
                move_direction: -0.5,
                speed: 0.75,
                distance: 20,
                path,
                state_flags: 0x4100,
                variables: vec![(1, 0.8), (2, -1.0)],
                disconnected: false,
                hit_vehicle_id: -1,
            };
            let frame = update.encode().unwrap();
            assert_eq!(frame.payload.len(), if path.is_some() { 52 } else { 44 });
            assert_eq!(
                PlayerUpdateReliable::decode(&frame.payload).unwrap(),
                update
            );
            let forwarded = update.with_online_id(OnlineId(33)).encode().unwrap();
            assert_eq!(&forwarded.payload[..2], &33i16.to_be_bytes());
            assert_eq!(&forwarded.payload[2..], &frame.payload[2..]);
            for n in 0..frame.payload.len() {
                assert!(PlayerUpdateReliable::decode(&frame.payload[..n]).is_err());
            }
            let mut bad = frame.payload.to_vec();
            bad[3..7].copy_from_slice(&f32::NAN.to_be_bytes());
            assert!(PlayerUpdateReliable::decode(&bad).is_err());
            bad = frame.payload.to_vec();
            bad[frame.payload.len() - 14] = 255;
            assert!(PlayerUpdateReliable::decode(&bad).is_err());
        }
    }

    #[test]
    fn scoreboard_distinguishes_request_and_empty_reply() {
        for packet in [
            ScoreboardUpdate::Request,
            ScoreboardUpdate::Reply(vec![]),
            ScoreboardUpdate::Reply(vec![("user".into(), "Игрок".into(), 12)]),
        ] {
            let frame = packet.encode().unwrap();
            assert_eq!(ScoreboardUpdate::decode(&frame.payload).unwrap(), packet);
        }
        assert!(ScoreboardUpdate::decode(&u32::MAX.to_be_bytes()).is_err());
        assert!(ScoreboardUpdate::decode(&[0, 0, 0, 1, 1]).is_err());
    }
}
