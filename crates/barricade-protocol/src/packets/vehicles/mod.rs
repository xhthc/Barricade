//! Vehicle packets are separate application opcodes in Build 42.23 (no subtype byte).
use super::*;
use crate::codec::check_limit;

mod motion;
mod parts;
mod save;
mod seats;
mod update;
pub use motion::*;
pub use parts::*;
pub use save::*;
pub use seats::*;
pub use update::*;

type VResult<T> = Result<T, ProtocolError>;
const MAX_SEATS: usize = 32;
const MAX_PARTS: usize = 255; // FF is the part-list terminator.
const MAX_REQUESTS: usize = 256;
const MAX_FULL: usize = 262_144;
const LEVEL_HEIGHT: f32 = 2.44949;

// The third coordinate in vehicle packets is a physics height, not a tile level.
fn validate_position([x, y, z]: [f32; 3]) -> VResult<()> {
    let low = f32::from(MIN_Z_LEVEL) * LEVEL_HEIGHT;
    let high = (f32::from(MAX_Z_LEVEL) + 1.) * LEVEL_HEIGHT;
    require(
        x.is_finite() && y.is_finite() && (low..high).contains(&z),
        "vehicle world position",
    )
}
fn read_position(r: &mut PacketReader<'_>) -> VResult<[f32; 3]> {
    let v = floats(r)?;
    validate_position(v)?;
    Ok(v)
}
fn write_position(w: &mut PacketWriter, v: [f32; 3]) -> VResult<()> {
    validate_position(v)?;
    write_floats(w, v)
}

fn vehicle_id(v: i16) -> VResult<i16> {
    require((0..i16::MAX).contains(&v), "vehicle ID")?;
    Ok(v)
}

fn lightbar(modes: [u8; 2]) -> VResult<[u8; 2]> {
    require(modes.iter().all(|&m| m <= 3), "vehicle lightbar mode")?;
    Ok(modes)
}

fn finite(v: f32) -> VResult<f32> {
    require(v.is_finite(), "vehicle float")?;
    Ok(v)
}

fn floats<const N: usize>(r: &mut PacketReader<'_>) -> VResult<[f32; N]> {
    let mut values = [0.; N];
    for v in &mut values {
        *v = finite(r.read_f32_be()?)?;
    }
    Ok(values)
}

fn write_floats<const N: usize>(w: &mut PacketWriter, values: [f32; N]) -> VResult<()> {
    for v in values {
        w.write_f32_be(finite(v)?);
    }
    Ok(())
}

fn count16(r: &mut PacketReader<'_>, max: usize, field: &'static str) -> VResult<usize> {
    let len = usize::from(r.read_u16_be()?);
    check_limit(field, len, max.min(i16::MAX as usize))?;
    Ok(len)
}

fn put_count(w: &mut PacketWriter, n: usize, max: usize, field: &'static str) -> VResult<()> {
    check_limit(field, n, max.min(i16::MAX as usize))?;
    w.write_u16_be(n as u16);
    Ok(())
}

fn read_frame<'a>(r: &mut PacketReader<'a>) -> VResult<PacketReader<'a>> {
    let len = count16(r, i16::MAX as usize, "vehicle frame")?;
    let b = r.read_bytes_exact(len)?;
    require(r.read_u8()? == 0xff, "vehicle frame marker")?;
    Ok(PacketReader::new(b))
}

fn put_frame(w: &mut PacketWriter, b: PacketWriter) -> VResult<()> {
    put_count(w, b.len(), i16::MAX as usize, "vehicle frame")?;
    w.write_bytes(b.as_slice());
    w.write_u8(0xff);
    Ok(())
}

/// The seat array at the end of these records has no count in the stock format.
pub trait VehicleScriptDecode: Sized {
    /// Decode using the seat count of the vehicle's script.
    /// # Errors
    /// Returns an error on an invalid field, length, sentinel, or seat count.
    fn decode(payload: &[u8], seat_count: usize) -> Result<Self, ProtocolError>;
}

#[cfg(test)]
mod tests;
