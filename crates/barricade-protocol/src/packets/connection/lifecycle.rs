//! Build `42.23.0` player/server lifecycle packets.

use barricade_core::OnlineId;
use bytes::Bytes;

use super::{PacketDecode, PacketEncode, frame, packet_id, read_xyz, require, write_xyz};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

/// `0x0066`, sent during admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessDeniedPacket {
    pub reason: String,
}

impl PacketDecode for AccessDeniedPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let reason = r.read_pz_string_i16()?;
        r.ensure_eof()?;
        Ok(Self { reason })
    }
}

impl AccessDeniedPacket {
    /// # Errors
    /// Returns an error if the reason exceeds the signed UTF-8 byte limit.
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_pz_string_i16(&self.reason)?;
        Ok(frame(packet_id::ACCESS_DENIED, w))
    }
}

/// `0x0073`, including the length word even for an empty reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KickedPacket {
    pub description: String,
    pub reason: String,
}

impl PacketDecode for KickedPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let description = r.read_pz_string_i16()?;
        let reason = r.read_pz_string_i16()?;
        r.ensure_eof()?;
        Ok(Self {
            description,
            reason,
        })
    }
}

impl KickedPacket {
    /// # Errors
    /// Returns an error if either string exceeds the signed UTF-8 byte limit.
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_pz_string_i16(&self.description)?;
        w.write_pz_string_i16(&self.reason)?;
        Ok(frame(packet_id::KICKED, w))
    }
}

/// `0x0074` server browser probe. Only the server writes the two counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PingProbePacket {
    Request {
        address: String,
    },
    Reply {
        address: String,
        connections: i32,
        max_players: i32,
    },
}

impl PingProbePacket {
    // Bound the address echoed to an unauthenticated peer.
    const MAX_ADDRESS: usize = 256;
    pub(crate) const MAX_REQUEST_BYTES: usize = 2 + Self::MAX_ADDRESS;

    fn validate_counts(connections: i32, max_players: i32) -> Result<(), ProtocolError> {
        // The probe itself occupies one connection, even on a full server.
        require(
            (1..=1025).contains(&connections) && (1..=1024).contains(&max_players),
            "ping counts",
        )
    }
}

impl PacketDecode for PingProbePacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let address = r.read_string_limited(Self::MAX_ADDRESS)?;
        if r.is_empty() {
            return Ok(Self::Request { address });
        }
        let connections = r.read_i32_be()?;
        let max_players = r.read_i32_be()?;
        r.ensure_eof()?;
        Self::validate_counts(connections, max_players)?;
        Ok(Self::Reply {
            address,
            connections,
            max_players,
        })
    }
}

impl PacketEncode for PingProbePacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let (Self::Request { address } | Self::Reply { address, .. }) = self;
        check_limit("ping address", address.len(), Self::MAX_ADDRESS)?;
        let mut w = PacketWriter::new();
        w.write_pz_string_i16(address)?;
        if let Self::Reply {
            connections,
            max_players,
            ..
        } = self
        {
            Self::validate_counts(*connections, *max_players)?;
            w.write_i32_be(*connections);
            w.write_i32_be(*max_players);
        }
        Ok(frame(packet_id::PING, w))
    }
}

/// `0x0004` query. Slot 4 terminates enumeration after four occupied slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadPlayerProfileRequest {
    pub slot: u8,
}

impl PacketDecode for LoadPlayerProfileRequest {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        match *payload {
            [slot @ 0..=4] => Ok(Self { slot }),
            _ => Err(ProtocolError::InvalidField("profile slot request")),
        }
    }
}

impl PacketEncode for LoadPlayerProfileRequest {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.slot <= 4, "profile slot request")?;
        let mut w = PacketWriter::with_capacity(1);
        w.write_u8(self.slot);
        Ok(frame(packet_id::LOAD_PLAYER_PROFILE, w))
    }
}

/// `0x0004` response. The blob uses the saved row's own world version.
#[derive(Debug, Clone, PartialEq)]
pub enum LoadPlayerProfileResponse {
    Missing {
        slot: u8,
    },
    Present {
        slot: u8,
        x: f32,
        y: f32,
        z: f32,
        saved_world_version: i32,
        dead: bool,
        split_username: String,
        character_blob: Bytes,
    },
}

impl LoadPlayerProfileResponse {
    // The complete frame must fit the 42.23 connection buffer.
    const MAX_BYTES: usize = 1_000_000 - 3;
}

impl PacketDecode for LoadPlayerProfileResponse {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("profile response", payload.len(), Self::MAX_BYTES)?;
        let mut r = PacketReader::new(payload);
        let exists = r.read_bool()?;
        let slot = r.read_u8()?;
        if !exists {
            require(slot <= 4, "missing profile slot")?;
            r.ensure_eof()?;
            return Ok(Self::Missing { slot });
        }
        require(slot < 4, "saved profile slot")?;
        let [x, y, z] = read_xyz(&mut r)?;
        let saved_world_version = r.read_i32_be()?;
        let dead = r.read_bool()?;
        let split_username = r.read_pz_string_i16()?;
        let blob = r.read_bytes_u32_be()?;
        r.ensure_eof()?;
        Ok(Self::Present {
            slot,
            x,
            y,
            z,
            saved_world_version,
            dead,
            split_username,
            character_blob: Bytes::copy_from_slice(blob),
        })
    }
}

impl PacketEncode for LoadPlayerProfileResponse {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        match self {
            Self::Missing { slot } => {
                require(*slot <= 4, "missing profile slot")?;
                w.write_bool(false);
                w.write_u8(*slot);
            }
            Self::Present {
                slot,
                x,
                y,
                z,
                saved_world_version,
                dead,
                split_username,
                character_blob,
            } => {
                require(*slot < 4, "saved profile slot")?;
                w.write_bool(true);
                w.write_u8(*slot);
                write_xyz(&mut w, [*x, *y, *z])?;
                w.write_i32_be(*saved_world_version);
                w.write_bool(*dead);
                w.write_pz_string_i16(split_username)?;
                check_limit(
                    "profile blob",
                    character_blob.len(),
                    Self::MAX_BYTES - w.len() - 4,
                )?;
                w.write_i32_be(
                    i32::try_from(character_blob.len())
                        .map_err(|_| ProtocolError::InvalidField("profile size"))?,
                );
                w.write_bytes(character_blob);
            }
        }
        Ok(frame(packet_id::LOAD_PLAYER_PROFILE, w))
    }
}

/// `0x0069 PlayerTimeout` (S->C, P/R/C `1/2/0`): `86 00 69 <onlineId:i16_be>` (exact 5 B framed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerTimeoutPacket {
    pub online_id: OnlineId,
}

impl PlayerTimeoutPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let online_id = OnlineId(r.read_i16_be()?);
        r.ensure_eof()?;
        require(online_id.0 >= 0, "player timeout online ID")?;
        Ok(Self { online_id })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.online_id.0 >= 0, "player timeout online ID")?;
        let mut w = PacketWriter::with_capacity(2);
        w.write_i16_be(self.online_id.0);
        Ok(frame(packet_id::PLAYER_TIMEOUT, w))
    }
}

/// `0x006C ServerQuit` (S->C, P/R/C `0/2/0`): `86 00 6c` (exact 3 B framed, empty body).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerQuitPacket;

impl ServerQuitPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        PacketReader::new(payload).ensure_eof()?;
        Ok(Self)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        Ok(frame(packet_id::SERVER_QUIT, PacketWriter::new()))
    }
}

/// `0x010F PlayerLeaveChat` (S->C, P/R/C `1/2/0`): `86 01 0f <chatId:i32_be> <chatType:i32_be>` (exact 11 B framed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerLeaveChatPacket {
    pub chat_id: i32,
    pub chat_type: i32,
}

impl PlayerLeaveChatPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let chat_id = r.read_i32_be()?;
        let chat_type = r.read_i32_be()?;
        r.ensure_eof()?;
        require(chat_id >= 0 && chat_type >= 0, "leave chat IDs")?;
        Ok(Self { chat_id, chat_type })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.chat_id >= 0 && self.chat_type >= 0, "leave chat IDs")?;
        let mut w = PacketWriter::with_capacity(8);
        w.write_i32_be(self.chat_id);
        w.write_i32_be(self.chat_type);
        Ok(frame(packet_id::PLAYER_LEAVE_CHAT, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_timeout_matches_exact_5_byte_wire_layout() {
        let pkt = PlayerTimeoutPacket {
            online_id: OnlineId(4),
        };
        let frame = pkt.encode().unwrap();
        assert_eq!(frame.id, packet_id::PLAYER_TIMEOUT);
        assert_eq!(frame.encode().as_ref(), &[0x86, 0x00, 0x69, 0x00, 0x04]);
        assert_eq!(PlayerTimeoutPacket::decode(&frame.payload).unwrap(), pkt);
        assert!(PlayerTimeoutPacket::decode(&[]).is_err());
        assert!(PlayerTimeoutPacket::decode(&[0x00]).is_err());
        assert!(PlayerTimeoutPacket::decode(&[0x00, 0x04, 0x00]).is_err());
        assert!(PlayerTimeoutPacket::decode(&(-1i16).to_be_bytes()).is_err());
        assert!(
            PlayerTimeoutPacket {
                online_id: OnlineId(-1),
            }
            .encode()
            .is_err()
        );
    }

    #[test]
    fn server_quit_matches_exact_3_byte_wire_layout() {
        let frame = ServerQuitPacket.encode().unwrap();
        assert_eq!(frame.id, packet_id::SERVER_QUIT);
        assert_eq!(frame.encode().as_ref(), &[0x86, 0x00, 0x6c]);
        assert_eq!(
            ServerQuitPacket::decode(&frame.payload).unwrap(),
            ServerQuitPacket
        );
        assert!(ServerQuitPacket::decode(&[0x00]).is_err());
    }

    #[test]
    fn player_leave_chat_matches_exact_11_byte_wire_layout() {
        let pkt = PlayerLeaveChatPacket {
            chat_id: 42,
            chat_type: 1,
        };
        let frame = pkt.encode().unwrap();
        assert_eq!(frame.id, packet_id::PLAYER_LEAVE_CHAT);
        assert_eq!(
            frame.encode().as_ref(),
            &[0x86, 0x01, 0x0f, 0x00, 0x00, 0x00, 42, 0x00, 0x00, 0x00, 1]
        );
        assert_eq!(PlayerLeaveChatPacket::decode(&frame.payload).unwrap(), pkt);
        assert!(PlayerLeaveChatPacket::decode(&frame.payload[..7]).is_err());
        assert!(PlayerLeaveChatPacket::decode(&[0; 9]).is_err());
        assert!(
            PlayerLeaveChatPacket {
                chat_id: -1,
                chat_type: 1,
            }
            .encode()
            .is_err()
        );
        assert!(
            PlayerLeaveChatPacket {
                chat_id: 1,
                chat_type: -1,
            }
            .encode()
            .is_err()
        );
    }
}
