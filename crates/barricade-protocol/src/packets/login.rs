use super::{frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

// Deliberately omit Debug: the second StringUTF contains a credential.
#[derive(PartialEq, Eq)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    pub client_version: String,
    pub auth_type: i32,
}

impl LoginRequest {
    const USER: usize = 32;
    const PASSWORD: usize = 256;
    const VERSION: usize = 32;
    pub const MAX_BYTES: usize = 10 + Self::USER + Self::PASSWORD + Self::VERSION;

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let packet = Self {
            username: r.read_string_limited(Self::USER)?,
            password: r.read_string_limited(Self::PASSWORD)?,
            client_version: r.read_string_limited(Self::VERSION)?,
            auth_type: r.read_i32_be()?,
        };
        r.ensure_eof()?;
        Ok(packet)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        for (text, max) in [
            (&self.username, Self::USER),
            (&self.password, Self::PASSWORD),
            (&self.client_version, Self::VERSION),
        ] {
            check_limit("login string", text.len(), max)?;
            w.write_pz_string_i16(text)?;
        }
        w.write_i32_be(self.auth_type);
        Ok(frame(packet_id::LOGIN, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginStage02 {
    Request,
    ConnectionImmediate,
}

impl LoginStage02 {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        match payload {
            [] => Ok(Self::Request),
            [1] => Ok(Self::ConnectionImmediate),
            _ => Err(ProtocolError::InvalidField("LoginQueueRequest")),
        }
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        if *self == Self::ConnectionImmediate {
            w.write_u8(1);
        }
        Ok(frame(packet_id::LOGIN_QUEUE_REQUEST, w))
    }
}

/// LoginQueueDone: the server acknowledges the loading duration with zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepAlivePing {
    pub loading_time_ms: i64,
}

impl KeepAlivePing {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let loading_time_ms = r.read_i64_be()?;
        r.ensure_eof()?;
        Ok(Self { loading_time_ms })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_i64_be(self.loading_time_ms);
        Ok(frame(packet_id::LOGIN_QUEUE_DONE, w))
    }
}

/// TimeSync (100), monotonic nanoseconds on each peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncClockPacket {
    pub client_ns: i64,
    pub server_ns: i64,
}

impl SyncClockPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let client_ns = r.read_i64_be()?;
        let server_ns = r.read_i64_be()?;
        r.ensure_eof()?;
        Ok(Self {
            client_ns,
            server_ns,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        w.write_i64_be(self.client_ns);
        w.write_i64_be(self.server_ns);
        Ok(frame(packet_id::TIME_SYNC, w))
    }
}

/// SyncClock (106), in-game time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GameTimePacket {
    pub fast_forward: bool,
    pub time_of_day: f32,
    pub nights_survived: i32,
}

impl GameTimePacket {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (0.0..24.0).contains(&self.time_of_day) && self.nights_survived >= 0,
            "SyncClock",
        )
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let clock = Self {
            fast_forward: r.read_bool()?,
            time_of_day: r.read_f32_be()?,
            nights_survived: r.read_i32_be()?,
        };
        r.ensure_eof()?;
        clock.validate()?;
        Ok(clock)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::new();
        w.write_bool(self.fast_forward);
        w.write_f32_be(self.time_of_day);
        w.write_i32_be(self.nights_survived);
        Ok(frame(packet_id::SYNC_CLOCK, w))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IsoRegionClientRequestFullUpdate;

impl IsoRegionClientRequestFullUpdate {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        PacketReader::new(payload).ensure_eof()?;
        Ok(Self)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        Ok(frame(
            packet_id::ISO_REGION_CLIENT_REQUEST_FULL_UPDATE,
            PacketWriter::new(),
        ))
    }
}

/// Preserve the four BE words without assigning gameplay semantics to the zero tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FishingData {
    Request,
    Reply([i32; 4]),
}

impl FishingData {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.is_empty() {
            return Ok(Self::Request);
        }
        let mut r = PacketReader::new(payload);
        let words = [
            r.read_i32_be()?,
            r.read_i32_be()?,
            r.read_i32_be()?,
            r.read_i32_be()?,
        ];
        r.ensure_eof()?;
        Ok(Self::Reply(words))
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        if let Self::Reply(words) = self {
            for word in words {
                w.write_i32_be(*word);
            }
        }
        Ok(frame(packet_id::FISHING_DATA, w))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RadioGroup {
    pub name: String,
    pub channels: Vec<(i32, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RadioServerData {
    Request,
    Reply(Vec<RadioGroup>),
}

impl RadioServerData {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.is_empty() {
            return Ok(Self::Request);
        }
        check_limit("RadioServerData", payload.len(), 65536)?;
        let mut r = PacketReader::new(payload);
        let count = r.read_u32_be()? as usize;
        check_limit("radio groups", count, 64)?;
        let mut groups = Vec::new();
        for _ in 0..count {
            let name = r.read_string_limited(256)?;
            let entries = r.read_u32_be()? as usize;
            check_limit("radio channels", entries, 1024)?;
            let mut channels = Vec::new();
            for _ in 0..entries {
                channels.push((r.read_i32_be()?, r.read_string_limited(256)?));
            }
            groups.push(RadioGroup { name, channels });
        }
        require(r.read_u8()? == 0, "radio trailer")?;
        r.ensure_eof()?;
        Ok(Self::Reply(groups))
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        if let Self::Reply(groups) = self {
            check_limit("radio groups", groups.len(), 64)?;
            w.write_u32_be(groups.len() as u32);
            for group in groups {
                check_limit("radio group name", group.name.len(), 256)?;
                w.write_pz_string_i16(&group.name)?;
                check_limit("radio channels", group.channels.len(), 1024)?;
                w.write_u32_be(group.channels.len() as u32);
                for (frequency, name) in &group.channels {
                    check_limit("channel name", name.len(), 256)?;
                    w.write_i32_be(*frequency);
                    w.write_pz_string_i16(name)?;
                    check_limit("RadioServerData", w.len(), 65535)?;
                }
            }
            w.write_u8(0);
            check_limit("RadioServerData", w.len(), 65536)?;
        }
        Ok(frame(packet_id::RADIO_SERVER_DATA, w))
    }
}
