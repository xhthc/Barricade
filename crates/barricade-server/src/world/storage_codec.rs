//! Shared bounded primitives for the world snapshot and its optional extensions.
use barricade_core::SquareCoord;
use barricade_protocol::{PacketReader, PacketWriter, ProtocolError};

pub(super) fn write_square(w: &mut PacketWriter, square: SquareCoord) {
    w.write_i32_be(square.x);
    w.write_i32_be(square.y);
    w.write_i8(square.z);
}

pub(super) fn read_square<E: From<ProtocolError>>(
    r: &mut PacketReader<'_>,
    invalid: E,
) -> Result<SquareCoord, E> {
    let square = SquareCoord {
        x: r.read_i32_be()?,
        y: r.read_i32_be()?,
        z: r.read_i8()?,
    };
    if !SquareCoord::is_valid_z(square.z) {
        return Err(invalid);
    }
    Ok(square)
}

pub(super) fn count<E: From<ProtocolError>>(
    r: &mut PacketReader<'_>,
    min: usize,
    invalid: E,
) -> Result<usize, E> {
    let len = r.read_u32_be()? as usize;
    r.check_collection_len(len)?;
    if r.remaining().checked_div(min).is_none_or(|cap| len > cap) {
        return Err(invalid);
    }
    Ok(len)
}

use super::ObjectKey;
pub(super) fn write_key(w: &mut PacketWriter, k: ObjectKey) {
    write_square(w, k.square);
    w.write_u8(k.object_index);
}
pub(super) fn read_key(r: &mut PacketReader<'_>) -> Result<ObjectKey, ProtocolError> {
    let square = read_square(r, ProtocolError::InvalidField("saved object square"))?;
    let object_index = r.read_u8()?;
    if object_index > 127 {
        return Err(ProtocolError::InvalidField("invalid saved object key"));
    }
    Ok(ObjectKey {
        square,
        object_index,
    })
}
