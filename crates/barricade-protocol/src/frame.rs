use std::fmt;

use bytes::Bytes;

use crate::{PacketReader, PacketWriter, ProtocolError};

pub const PZ_USER_PACKET_ID: u8 = 0x86;
// RakVoice uses a separate one-byte namespace outside ID_USER_PACKET_ENUM.
pub const ZNET_CLIENT_HELLO: u8 = 0x2c;
pub(crate) const ZNET_SERVER_CONFIG: u8 = 0x2d;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireEnvelope {
    ZNetControl { id: u8, payload: Bytes },
    Game(GamePacketFrame),
}

impl WireEnvelope {
    pub fn decode(raw: Bytes) -> Result<Self, ProtocolError> {
        match raw.first().copied() {
            Some(id @ (ZNET_CLIENT_HELLO | ZNET_SERVER_CONFIG)) => {
                let expected = if id == ZNET_CLIENT_HELLO { 5 } else { 33 };
                if raw.len() != expected {
                    return Err(ProtocolError::InvalidField("ZNet control length"));
                }
                Ok(Self::ZNetControl {
                    id,
                    payload: raw.slice(1..),
                })
            }
            _ => GamePacketFrame::decode(raw).map(Self::Game),
        }
    }

    pub fn encode(&self) -> Bytes {
        match self {
            Self::Game(frame) => frame.encode(),
            Self::ZNetControl { id, payload } => {
                let mut writer = PacketWriter::with_capacity(1 + payload.len());
                writer.write_u8(*id);
                writer.write_bytes(payload);
                writer.finish()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PacketId(pub u16);

impl fmt::Display for PacketId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:04X} ({})", self.0, self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamePacketFrame {
    pub id: PacketId,
    pub payload: Bytes,
}

impl GamePacketFrame {
    pub fn decode(raw: Bytes) -> Result<Self, ProtocolError> {
        let mut reader = PacketReader::new(&raw);
        let actual = reader.read_u8()?;
        if actual != PZ_USER_PACKET_ID {
            return Err(ProtocolError::InvalidEnvelopeByte {
                expected: PZ_USER_PACKET_ID,
                actual,
            });
        }
        let id = PacketId(reader.read_u16_be()?);
        Ok(Self {
            id,
            payload: raw.slice(reader.position()..),
        })
    }

    pub fn encode(&self) -> Bytes {
        let mut writer = PacketWriter::with_capacity(3 + self.payload.len());
        writer.write_u8(PZ_USER_PACKET_ID);
        writer.write_u16_be(self.id.0);
        writer.write_bytes(&self.payload);
        writer.finish()
    }

    pub fn reader(&self) -> PacketReader<'_> {
        PacketReader::new(&self.payload)
    }
}
