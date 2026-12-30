use super::{ZNET_CLIENT_HELLO, require};
use crate::frame::ZNET_SERVER_CONFIG;
use crate::{PacketReader, PacketWriter, ProtocolError, WireEnvelope};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZNetClientHello;

impl ZNetClientHello {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        require(payload == [0; 4], "RakVoice hello")?;
        Ok(Self)
    }

    pub fn encode(&self) -> Result<WireEnvelope, ProtocolError> {
        Ok(WireEnvelope::ZNetControl {
            id: ZNET_CLIENT_HELLO,
            payload: (&[0; 4][..]).into(),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZNetServerConfig {
    pub enabled: i32,
    pub sample_rate: i32,
    pub period_ms: i32,
    // Keep the two unlabelled words at offsets 12 and 16 distinct.
    pub parameters: [i32; 2],
    pub min_distance: f32,
    pub max_distance: f32,
    pub voice_3d: i32,
}

impl Default for ZNetServerConfig {
    fn default() -> Self {
        Self {
            enabled: 1,
            sample_rate: 24000,
            period_ms: 20,
            parameters: [5, 8000],
            min_distance: 10.0,
            max_distance: 100.0,
            voice_3d: 1,
        }
    }
}

impl ZNetServerConfig {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            matches!(self.enabled, 0 | 1)
                && matches!(self.voice_3d, 0 | 1)
                && self.sample_rate > 0
                && self.period_ms > 0
                && self.min_distance >= 0.0
                && self.min_distance <= self.max_distance
                && self.max_distance.is_finite(),
            "RakVoice settings",
        )
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let config = Self {
            enabled: r.read_i32_be()?,
            sample_rate: r.read_i32_be()?,
            period_ms: r.read_i32_be()?,
            parameters: [r.read_i32_be()?, r.read_i32_be()?],
            min_distance: r.read_f32_be()?,
            max_distance: r.read_f32_be()?,
            voice_3d: r.read_i32_be()?,
        };
        r.ensure_eof()?;
        config.validate()?;
        Ok(config)
    }

    pub fn encode(&self) -> Result<WireEnvelope, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(32);
        for n in [
            self.enabled,
            self.sample_rate,
            self.period_ms,
            self.parameters[0],
            self.parameters[1],
        ] {
            w.write_i32_be(n);
        }
        w.write_f32_be(self.min_distance);
        w.write_f32_be(self.max_distance);
        w.write_i32_be(self.voice_3d);
        Ok(WireEnvelope::ZNetControl {
            id: ZNET_SERVER_CONFIG,
            payload: w.finish(),
        })
    }
}
