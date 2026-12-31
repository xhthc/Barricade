//! Stock v253 alarm trailer shared by clocks, wristwatches and saved starter clothing.
use super::require;
use crate::{PacketReader, PacketWriter, ProtocolError};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlarmClockState {
    pub hour: i32,
    pub minutes: i32,
    pub set: bool,
    pub ring_since: f32,
    pub force_dont_ring: i32,
}

impl Default for AlarmClockState {
    fn default() -> Self {
        Self {
            hour: -1,
            minutes: -1,
            set: false,
            ring_since: -1.0,
            force_dont_ring: -1,
        }
    }
}

impl AlarmClockState {
    pub(super) fn read(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let state = Self {
            hour: r.read_i32_be()?,
            minutes: r.read_i32_be()?,
            set: r.read_bool()?,
            ring_since: r.read_f32_be()?,
            force_dont_ring: r.read_i32_be()?,
        };
        require(state.ring_since.is_finite(), "alarm ring time")?;
        Ok(state)
    }

    pub(super) fn write(self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(self.ring_since.is_finite(), "alarm ring time")?;
        w.write_i32_be(self.hour);
        w.write_i32_be(self.minutes);
        w.write_bool(self.set);
        w.write_f32_be(self.ring_since);
        w.write_i32_be(self.force_dont_ring);
        Ok(())
    }
}
