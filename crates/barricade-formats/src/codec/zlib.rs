//! Zero-dependency RFC 1950 zlib stored-block codec, Adler-32, and IEEE 802.3 CRC-32.

use crate::error::FormatError;

/// Maximum uncompressed payload bytes per DEFLATE stored (non-compressed) block (`65_535`).
pub const MAX_DEFLATE_STORED_BLOCK: usize = u16::MAX as usize;

/// Maximum uncompressed byte length accepted by `decode_zlib_stored` (16 MiB).
pub const MAX_ZLIB_DECODE_BYTES: usize = 16 * 1024 * 1024;

const ADLER32_MOD: u32 = 65_521;
const ZLIB_CMF_DEFLATE_32K: u8 = 0x78;
const ZLIB_FLG_FASTEST: u8 = 0x01;

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// Computes the standard IEEE 802.3 CRC-32 checksum matching `java.util.zip.CRC32`.
#[must_use]
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        let idx = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[idx];
    }
    !crc
}

/// Computes the RFC 1950 Adler-32 checksum.
#[must_use]
pub fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    // Process in chunks of <= 5552 bytes so intermediate sums stay within u32 before modulo.
    for chunk in data.chunks(5_552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= ADLER32_MOD;
        b %= ADLER32_MOD;
    }
    (b << 16) | a
}

/// Encodes `raw` as a valid RFC 1950 zlib stream using DEFLATE stored blocks (BTYPE = 00).
///
/// Build `42.23.0` `0x0028 SentChunk` streams are standard RFC 1950 zlib streams decoded by
/// `java.util.zip.Inflater`. Emitting stored blocks guarantees 100% compatibility for single-block
/// and multi-block (`> 65_535` bytes) payloads with zero external dependencies.
#[must_use]
pub fn encode_zlib_stored(raw: &[u8]) -> Vec<u8> {
    let block_count = if raw.is_empty() {
        1
    } else {
        raw.len().div_ceil(MAX_DEFLATE_STORED_BLOCK)
    };
    let overhead = 2usize
        .saturating_add(block_count.saturating_mul(5))
        .saturating_add(4);
    let mut out = Vec::with_capacity(raw.len().saturating_add(overhead));

    // CMF = 0x78 (DEFLATE, 32 KiB window), FLG = 0x01 (FCHECK valid: 0x7801 % 31 == 0).
    out.push(ZLIB_CMF_DEFLATE_32K);
    out.push(ZLIB_FLG_FASTEST);

    if raw.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    } else {
        let mut offset = 0usize;
        while offset < raw.len() {
            let end = offset
                .saturating_add(MAX_DEFLATE_STORED_BLOCK)
                .min(raw.len());
            let block = raw.get(offset..end).unwrap_or(&[]);
            let is_final = end == raw.len();
            let len = block.len() as u16;
            let nlen = !len;

            // BFINAL = is_final (bit 0), BTYPE = 00 (stored block).
            out.push(u8::from(is_final));
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&nlen.to_le_bytes());
            out.extend_from_slice(block);
            offset = end;
        }
    }

    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// Decodes a stored-block RFC 1950 zlib stream, validating header, block complements, and Adler-32.
pub fn decode_zlib_stored(zlib_bytes: &[u8]) -> Result<Vec<u8>, FormatError> {
    if zlib_bytes.len() < 6 {
        return Err(FormatError::UnexpectedEof {
            context: "zlib stream",
            needed: 6,
            remaining: zlib_bytes.len(),
        });
    }

    let cmf = *zlib_bytes.first().ok_or(FormatError::UnexpectedEof {
        context: "zlib cmf",
        needed: 1,
        remaining: 0,
    })?;
    let flg = *zlib_bytes.get(1).ok_or(FormatError::UnexpectedEof {
        context: "zlib flg",
        needed: 1,
        remaining: 0,
    })?;

    if (cmf & 0x0F) != 8 || (cmf >> 4) > 7 {
        return Err(FormatError::InvalidLayout {
            context: "zlib",
            message: format!("unsupported CMF byte 0x{cmf:02X}"),
        });
    }
    let header_check = (u16::from(cmf) << 8) | u16::from(flg);
    if !header_check.is_multiple_of(31) {
        return Err(FormatError::InvalidLayout {
            context: "zlib",
            message: "invalid zlib FCHECK header checksum".to_owned(),
        });
    }
    if (flg & 0x20) != 0 {
        return Err(FormatError::InvalidLayout {
            context: "zlib",
            message: "preset dictionaries are unsupported".to_owned(),
        });
    }

    let payload_end = zlib_bytes.len() - 4;
    let mut cursor = 2usize;
    let mut out = Vec::new();
    let mut saw_final = false;

    while !saw_final {
        let header_end = cursor.checked_add(5).ok_or(FormatError::UnexpectedEof {
            context: "zlib stored block header",
            needed: 5,
            remaining: payload_end.saturating_sub(cursor),
        })?;
        if header_end > payload_end {
            return Err(FormatError::UnexpectedEof {
                context: "zlib stored block header",
                needed: 5,
                remaining: payload_end.saturating_sub(cursor),
            });
        }

        let bheader = *zlib_bytes.get(cursor).ok_or(FormatError::UnexpectedEof {
            context: "zlib block header",
            needed: 1,
            remaining: 0,
        })?;
        saw_final = (bheader & 0x01) != 0;
        let btype = (bheader >> 1) & 0x03;
        if btype != 0 || (bheader >> 3) != 0 {
            return Err(FormatError::InvalidLayout {
                context: "zlib",
                message: format!("only DEFLATE stored blocks are supported (got 0x{bheader:02X})"),
            });
        }

        let len_bytes: [u8; 2] = zlib_bytes
            .get(cursor + 1..cursor + 3)
            .and_then(|s| s.try_into().ok())
            .ok_or(FormatError::UnexpectedEof {
                context: "zlib block len",
                needed: 2,
                remaining: 0,
            })?;
        let nlen_bytes: [u8; 2] = zlib_bytes
            .get(cursor + 3..cursor + 5)
            .and_then(|s| s.try_into().ok())
            .ok_or(FormatError::UnexpectedEof {
                context: "zlib block nlen",
                needed: 2,
                remaining: 0,
            })?;
        let len = u16::from_le_bytes(len_bytes);
        let nlen = u16::from_le_bytes(nlen_bytes);
        if len != !nlen {
            return Err(FormatError::InvalidLayout {
                context: "zlib",
                message: format!("stored block LEN/NLEN mismatch: {len} vs {nlen}"),
            });
        }
        cursor = header_end;

        let block_len = usize::from(len);
        let next_total = out
            .len()
            .checked_add(block_len)
            .ok_or(FormatError::LimitExceeded {
                kind: "zlib decoded bytes",
                len: usize::MAX,
                max: MAX_ZLIB_DECODE_BYTES,
            })?;
        if next_total > MAX_ZLIB_DECODE_BYTES {
            return Err(FormatError::LimitExceeded {
                kind: "zlib decoded bytes",
                len: next_total,
                max: MAX_ZLIB_DECODE_BYTES,
            });
        }

        let block_end = cursor
            .checked_add(block_len)
            .ok_or(FormatError::UnexpectedEof {
                context: "zlib stored block body",
                needed: block_len,
                remaining: payload_end.saturating_sub(cursor),
            })?;
        if block_end > payload_end {
            return Err(FormatError::UnexpectedEof {
                context: "zlib stored block body",
                needed: block_len,
                remaining: payload_end.saturating_sub(cursor),
            });
        }

        let slice = zlib_bytes
            .get(cursor..block_end)
            .ok_or(FormatError::UnexpectedEof {
                context: "zlib stored block body",
                needed: block_len,
                remaining: 0,
            })?;
        out.extend_from_slice(slice);
        cursor = block_end;
    }

    if cursor != payload_end {
        return Err(FormatError::InvalidLayout {
            context: "zlib",
            message: format!(
                "unexpected trailing bytes before Adler-32 trailer ({} extra)",
                payload_end - cursor
            ),
        });
    }

    let expected_adler_bytes: [u8; 4] = zlib_bytes
        .get(payload_end..zlib_bytes.len())
        .and_then(|s| s.try_into().ok())
        .ok_or(FormatError::UnexpectedEof {
            context: "zlib adler32",
            needed: 4,
            remaining: 0,
        })?;
    let expected_adler = u32::from_be_bytes(expected_adler_bytes);
    let actual_adler = adler32(&out);
    if expected_adler != actual_adler {
        return Err(FormatError::InvalidLayout {
            context: "zlib",
            message: format!(
                "Adler-32 mismatch: expected 0x{expected_adler:08X}, got 0x{actual_adler:08X}"
            ),
        });
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_standard_crc32_and_adler32_test_vectors() {
        assert_eq!(crc32_ieee(b""), 0x0000_0000);
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b""), 0x0000_0001);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn roundtrips_empty_single_and_multi_block_zlib_streams() {
        assert_eq!(
            encode_zlib_stored(b"hello"),
            [
                0x78, 0x01, 0x01, 0x05, 0x00, 0xFA, 0xFF, b'h', b'e', b'l', b'l', b'o', 0x06, 0x2C,
                0x02, 0x15
            ]
        );

        let sizes = [
            0usize,
            1,
            5,
            65_534,
            MAX_DEFLATE_STORED_BLOCK,
            MAX_DEFLATE_STORED_BLOCK + 1,
            MAX_DEFLATE_STORED_BLOCK * 3 + 17,
        ];
        for size in sizes {
            let input: Vec<u8> = (0..size).map(|i| ((i * 131 + 17) & 0xFF) as u8).collect();
            let encoded = encode_zlib_stored(&input);
            assert_eq!(encoded[0], 0x78);
            assert_eq!(encoded[1], 0x01);
            let decoded = decode_zlib_stored(&encoded).unwrap();
            assert_eq!(decoded, input, "mismatch for size={size}");
        }

        // Verify multi-block boundary markers explicitly.
        let boundary = encode_zlib_stored(&vec![0x2A; 65_536]);
        assert_eq!(&boundary[2..7], &[0x00, 0xFF, 0xFF, 0x00, 0x00]);
        assert_eq!(&boundary[65_542..65_547], &[0x01, 0x01, 0x00, 0xFE, 0xFF]);
    }

    #[test]
    fn rejects_corrupted_zlib_header_block_and_checksum() {
        let valid = encode_zlib_stored(b"barricade");

        let mut bad_hdr = valid.clone();
        bad_hdr[1] ^= 0x01;
        assert!(matches!(
            decode_zlib_stored(&bad_hdr),
            Err(FormatError::InvalidLayout {
                context: "zlib",
                ..
            })
        ));

        let mut bad_nlen = valid.clone();
        bad_nlen[5] ^= 0xFF;
        assert!(matches!(
            decode_zlib_stored(&bad_nlen),
            Err(FormatError::InvalidLayout {
                context: "zlib",
                ..
            })
        ));

        let mut bad_adler = valid.clone();
        let last = bad_adler.len() - 1;
        bad_adler[last] ^= 0x01;
        assert!(matches!(
            decode_zlib_stored(&bad_adler),
            Err(FormatError::InvalidLayout {
                context: "zlib",
                ..
            })
        ));

        assert!(matches!(
            decode_zlib_stored(&valid[..4]),
            Err(FormatError::UnexpectedEof { .. })
        ));
    }
}
