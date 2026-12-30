//! Shared bounded binary slice readers and magic formatters for `barricade-formats`.

use crate::error::FormatError;

pub(crate) fn read_u8(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<u8, FormatError> {
    let remaining = bytes.len().saturating_sub(*cursor);
    let byte = *bytes.get(*cursor).ok_or(FormatError::UnexpectedEof {
        context,
        needed: 1,
        remaining,
    })?;
    *cursor += 1;
    Ok(byte)
}

pub(crate) fn read_exact_array<const N: usize>(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<[u8; N], FormatError> {
    let remaining = bytes.len().saturating_sub(*cursor);
    let end = cursor.checked_add(N).ok_or(FormatError::UnexpectedEof {
        context,
        needed: N,
        remaining,
    })?;
    let slice = bytes.get(*cursor..end).ok_or(FormatError::UnexpectedEof {
        context,
        needed: N,
        remaining,
    })?;
    let arr: [u8; N] = slice.try_into().map_err(|_| FormatError::UnexpectedEof {
        context,
        needed: N,
        remaining,
    })?;
    *cursor = end;
    Ok(arr)
}

pub(crate) fn read_u16_be(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<u16, FormatError> {
    Ok(u16::from_be_bytes(read_exact_array::<2>(
        bytes, cursor, context,
    )?))
}

pub(crate) fn read_i16_be(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<i16, FormatError> {
    Ok(i16::from_be_bytes(read_exact_array::<2>(
        bytes, cursor, context,
    )?))
}

pub(crate) fn read_i32_be(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<i32, FormatError> {
    Ok(i32::from_be_bytes(read_exact_array::<4>(
        bytes, cursor, context,
    )?))
}

pub(crate) fn read_i64_be(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<i64, FormatError> {
    Ok(i64::from_be_bytes(read_exact_array::<8>(
        bytes, cursor, context,
    )?))
}

pub(crate) fn read_u64_be(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<u64, FormatError> {
    Ok(u64::from_be_bytes(read_exact_array::<8>(
        bytes, cursor, context,
    )?))
}

pub(crate) fn read_i32_le(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<i32, FormatError> {
    Ok(i32::from_le_bytes(read_exact_array::<4>(
        bytes, cursor, context,
    )?))
}

pub(crate) fn skip_exact(
    bytes: &[u8],
    cursor: &mut usize,
    len: usize,
    context: &'static str,
) -> Result<(), FormatError> {
    let remaining = bytes.len().saturating_sub(*cursor);
    if len > remaining {
        return Err(FormatError::UnexpectedEof {
            context,
            needed: len,
            remaining,
        });
    }
    *cursor = cursor.saturating_add(len);
    Ok(())
}

pub(crate) fn skip_string_utf(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<(), FormatError> {
    let len = usize::from(read_u16_be(bytes, cursor, context)?);
    let remaining = bytes.len().saturating_sub(*cursor);
    let end = cursor.checked_add(len).ok_or(FormatError::UnexpectedEof {
        context,
        needed: len,
        remaining,
    })?;
    let slice = bytes.get(*cursor..end).ok_or(FormatError::UnexpectedEof {
        context,
        needed: len,
        remaining,
    })?;
    if std::str::from_utf8(slice).is_err() {
        return Err(FormatError::InvalidUtf8 { context });
    }
    *cursor = end;
    Ok(())
}

pub(crate) fn format_magic(bytes: &[u8; 4]) -> String {
    if bytes.iter().all(|b| b.is_ascii_graphic()) {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        format!(
            "{:02X} {:02X} {:02X} {:02X}",
            bytes[0], bytes[1], bytes[2], bytes[3]
        )
    }
}
