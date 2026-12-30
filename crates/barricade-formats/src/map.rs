//! Build 42 map cell path resolvers and bounded binary header readers.

use std::path::{Path, PathBuf};

use barricade_core::{CellCoord, ChunkCoord};

use crate::binary::{format_magic, read_exact_array, read_i32_be, read_i32_le, read_u8};
use crate::error::FormatError;

/// Magic bytes for Project Zomboid Build 42 `.lotheader` files (`LOTH`).
pub const LOTHEADER_MAGIC: [u8; 4] = *b"LOTH";

/// Magic bytes for Project Zomboid Build 42 `.lotpack` files (`LOTP`).
pub const LOTPACK_MAGIC: [u8; 4] = *b"LOTP";

/// Maximum accepted tile definitions in one `.lotheader` file.
pub const MAX_LOTHEADER_TILES: usize = 65_536;

/// Maximum accepted UTF-8 byte length for a single `.lotheader` tile name line.
pub const MAX_TILE_NAME_BYTES: usize = 512;

/// Maximum accepted room entries declared by one `.lotheader` file.
pub const MAX_LOTHEADER_ROOMS: usize = 1_048_576;

/// Maximum accepted chunk dimension (width or height in squares) in a `.lotheader`.
pub const MAX_LOTHEADER_DIMENSION: i32 = 256;

/// Maximum accepted vertical level span (`max_level - min_level + 1`) in a `.lotheader`.
pub const MAX_LOTHEADER_LEVEL_SPAN: i32 = 256;

/// Fixed Build 42 `map/<x>/<y>.bin` header prefix length (`flags: u8`, `world_version: i32 BE`,
/// `total_len: i32 BE`).
pub const CHUNK_BIN_HEADER_LEN: usize = 9;

/// Maximum accepted byte length of a Build 42 `map/<x>/<y>.bin` chunk record (16 MiB).
pub const MAX_CHUNK_BIN_BYTES: usize = 16 * 1024 * 1024;

/// Lowest Build 42 world version accepted by `parse_chunk_bin_header`.
pub const MIN_CHUNK_WORLD_VERSION: i32 = 200;

/// Highest Build 42 world version accepted by `parse_chunk_bin_header`.
pub const MAX_CHUNK_WORLD_VERSION: i32 = 512;

/// Resolves the Build 42 saved chunk path `save_dir/map/<x>/<y>.bin`.
#[must_use]
pub fn save_chunk_path(save_dir: &Path, chunk: ChunkCoord) -> PathBuf {
    save_dir
        .join("map")
        .join(chunk.x.to_string())
        .join(format!("{}.bin", chunk.y))
}

/// Resolves the Build 42 cell header path `map_dir/<cx>_<cy>.lotheader`.
#[must_use]
pub fn cell_lotheader_path(map_dir: &Path, cell: CellCoord) -> PathBuf {
    map_dir.join(format!("{}_{}.lotheader", cell.x, cell.y))
}

/// Resolves the Build 42 cell lotpack path `map_dir/world_<cx>_<cy>.lotpack`.
#[must_use]
pub fn cell_lotpack_path(map_dir: &Path, cell: CellCoord) -> PathBuf {
    map_dir.join(format!("world_{}_{}.lotpack", cell.x, cell.y))
}

/// Summary metadata parsed from the header prefix of a `.lotheader` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotHeaderSummary {
    pub magic: [u8; 4],
    pub version: i32,
    pub min_level: i32,
    pub max_level: i32,
    pub width: i32,
    pub height: i32,
    pub tile_names: Vec<String>,
    pub room_count: usize,
}

/// Parses a Build 42 `.lotheader` binary header prefix with strict bounds checks.
// korsai-ignore[unwired-code]: backwards-compatible public API whose baseline group shrunk after binary reader deduplication
pub fn parse_lotheader_summary(bytes: &[u8]) -> Result<LotHeaderSummary, FormatError> {
    let mut cursor = 0usize;
    let magic = read_exact_array::<4>(bytes, &mut cursor, "lotheader magic")?;
    if magic != LOTHEADER_MAGIC {
        return Err(FormatError::InvalidMagic {
            expected: "LOTH",
            actual: format_magic(&magic),
        });
    }

    let version = read_i32_le(bytes, &mut cursor, "lotheader version")?;
    if !(0..=1).contains(&version) {
        return Err(FormatError::UnsupportedVersion {
            format: "lotheader",
            version,
        });
    }

    let tile_count_raw = read_i32_le(bytes, &mut cursor, "lotheader tile count")?;
    let tile_count = usize::try_from(tile_count_raw).map_err(|_| FormatError::LimitExceeded {
        kind: "lotheader tile count",
        len: usize::MAX,
        max: MAX_LOTHEADER_TILES,
    })?;
    if tile_count > MAX_LOTHEADER_TILES {
        return Err(FormatError::LimitExceeded {
            kind: "lotheader tile count",
            len: tile_count,
            max: MAX_LOTHEADER_TILES,
        });
    }

    // Each tile name requires at least one '\n' byte, so validate remaining bytes before allocating.
    let remaining = bytes.len().saturating_sub(cursor);
    if tile_count > remaining {
        return Err(FormatError::UnexpectedEof {
            context: "lotheader tile names",
            needed: tile_count,
            remaining,
        });
    }

    let mut tile_names = Vec::with_capacity(tile_count);
    for _ in 0..tile_count {
        tile_names.push(read_bounded_line(
            bytes,
            &mut cursor,
            MAX_TILE_NAME_BYTES,
            "lotheader tile name",
        )?);
    }

    if version == 0 {
        let _reserved = read_u8(bytes, &mut cursor, "lotheader v0 reserved byte")?;
    }

    let width = read_i32_le(bytes, &mut cursor, "lotheader chunk width")?;
    let height = read_i32_le(bytes, &mut cursor, "lotheader chunk height")?;
    if width <= 0 || width > MAX_LOTHEADER_DIMENSION {
        return Err(FormatError::LimitExceeded {
            kind: "lotheader chunk width",
            len: usize::try_from(width).unwrap_or(usize::MAX),
            max: MAX_LOTHEADER_DIMENSION as usize,
        });
    }
    if height <= 0 || height > MAX_LOTHEADER_DIMENSION {
        return Err(FormatError::LimitExceeded {
            kind: "lotheader chunk height",
            len: usize::try_from(height).unwrap_or(usize::MAX),
            max: MAX_LOTHEADER_DIMENSION as usize,
        });
    }

    let (min_level, max_level) = if version == 0 {
        (0, read_i32_le(bytes, &mut cursor, "lotheader max level")?)
    } else {
        (
            read_i32_le(bytes, &mut cursor, "lotheader min level")?,
            read_i32_le(bytes, &mut cursor, "lotheader max level")?,
        )
    };

    let level_span = max_level
        .checked_sub(min_level)
        .and_then(|delta| delta.checked_add(1));
    match level_span {
        Some(span) if (1..=MAX_LOTHEADER_LEVEL_SPAN).contains(&span) => {}
        _ => {
            return Err(FormatError::LimitExceeded {
                kind: "lotheader vertical level span",
                len: level_span
                    .and_then(|s| usize::try_from(s).ok())
                    .unwrap_or(usize::MAX),
                max: MAX_LOTHEADER_LEVEL_SPAN as usize,
            });
        }
    }

    let room_count_raw = read_i32_le(bytes, &mut cursor, "lotheader room count")?;
    let room_count = usize::try_from(room_count_raw).map_err(|_| FormatError::LimitExceeded {
        kind: "lotheader room count",
        len: usize::MAX,
        max: MAX_LOTHEADER_ROOMS,
    })?;
    if room_count > MAX_LOTHEADER_ROOMS {
        return Err(FormatError::LimitExceeded {
            kind: "lotheader room count",
            len: room_count,
            max: MAX_LOTHEADER_ROOMS,
        });
    }

    Ok(LotHeaderSummary {
        magic,
        version,
        min_level,
        max_level,
        width,
        height,
        tile_names,
        room_count,
    })
}

/// Parsed header of a Build 42 saved chunk file (`map/<x>/<y>.bin`).
///
/// Build 42 chunk files begin with a 9-byte big-endian header:
/// - byte `0`: framing flag (`0x00`)
/// - bytes `1..5`: `world_version` (`i32` BE, e.g. `253` in Build 42.22/42.23)
/// - bytes `5..9`: total byte length of the chunk file (`i32` BE, including the 9-byte header)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkBinHeader {
    pub world_version: i32,
    pub payload_len: usize,
}

/// Parses and validates a Build 42 `map/<x>/<y>.bin` chunk file header.
pub fn parse_chunk_bin_header(bytes: &[u8]) -> Result<ChunkBinHeader, FormatError> {
    if bytes.len() < CHUNK_BIN_HEADER_LEN {
        return Err(FormatError::UnexpectedEof {
            context: "chunk.bin header",
            needed: CHUNK_BIN_HEADER_LEN,
            remaining: bytes.len(),
        });
    }

    let mut cursor = 0usize;
    let flags = read_u8(bytes, &mut cursor, "chunk.bin flags")?;
    if flags != 0x00 {
        return Err(FormatError::InvalidMagic {
            expected: "0x00",
            actual: format!("0x{flags:02X}"),
        });
    }

    let world_version = read_i32_be(bytes, &mut cursor, "chunk.bin world version")?;
    if !(MIN_CHUNK_WORLD_VERSION..=MAX_CHUNK_WORLD_VERSION).contains(&world_version) {
        return Err(FormatError::UnsupportedVersion {
            format: "chunk.bin",
            version: world_version,
        });
    }

    let declared_total_raw = read_i32_be(bytes, &mut cursor, "chunk.bin declared length")?;
    let declared_total =
        usize::try_from(declared_total_raw).map_err(|_| FormatError::LimitExceeded {
            kind: "chunk.bin declared length",
            len: usize::MAX,
            max: MAX_CHUNK_BIN_BYTES,
        })?;

    if declared_total < CHUNK_BIN_HEADER_LEN {
        return Err(FormatError::UnexpectedEof {
            context: "chunk.bin declared length",
            needed: CHUNK_BIN_HEADER_LEN,
            remaining: declared_total,
        });
    }
    if declared_total > MAX_CHUNK_BIN_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "chunk.bin bytes",
            len: declared_total,
            max: MAX_CHUNK_BIN_BYTES,
        });
    }
    if bytes.len() < declared_total {
        return Err(FormatError::UnexpectedEof {
            context: "chunk.bin payload",
            needed: declared_total,
            remaining: bytes.len(),
        });
    }

    Ok(ChunkBinHeader {
        world_version,
        payload_len: declared_total - CHUNK_BIN_HEADER_LEN,
    })
}

fn read_bounded_line(
    bytes: &[u8],
    cursor: &mut usize,
    max_len: usize,
    context: &'static str,
) -> Result<String, FormatError> {
    let start = *cursor;
    let remaining = bytes.get(start..).unwrap_or(&[]);
    let scan_limit = remaining.len().min(max_len.saturating_add(2));
    let mut found_nl = None;

    for (offset, &b) in remaining
        .get(..scan_limit)
        .unwrap_or(&[])
        .iter()
        .enumerate()
    {
        if b == b'\n' {
            found_nl = Some(offset);
            break;
        }
    }

    let Some(nl_offset) = found_nl else {
        if remaining.len() > max_len {
            return Err(FormatError::LimitExceeded {
                kind: "lotheader tile name bytes",
                len: max_len.saturating_add(1),
                max: max_len,
            });
        }
        return Err(FormatError::UnexpectedEof {
            context,
            needed: 1,
            remaining: 0,
        });
    };

    let mut content_len = nl_offset;
    if content_len > 0 && remaining.get(content_len - 1) == Some(&b'\r') {
        content_len -= 1;
    }
    if content_len > max_len {
        return Err(FormatError::LimitExceeded {
            kind: "lotheader tile name bytes",
            len: content_len,
            max: max_len,
        });
    }

    let line_slice = remaining
        .get(..content_len)
        .ok_or(FormatError::UnexpectedEof {
            context,
            needed: content_len,
            remaining: remaining.len(),
        })?;
    let text = std::str::from_utf8(line_slice).map_err(|_| FormatError::InvalidUtf8 { context })?;
    *cursor = start + nl_offset + 1;
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_synthetic_lotheader_v1(
        tiles: &[&str],
        width: i32,
        height: i32,
        min_level: i32,
        max_level: i32,
        room_count: i32,
    ) -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(&LOTHEADER_MAGIC);
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.extend_from_slice(&(tiles.len() as i32).to_le_bytes());
        for tile in tiles {
            raw.extend_from_slice(tile.as_bytes());
            raw.push(b'\n');
        }
        raw.extend_from_slice(&width.to_le_bytes());
        raw.extend_from_slice(&height.to_le_bytes());
        raw.extend_from_slice(&min_level.to_le_bytes());
        raw.extend_from_slice(&max_level.to_le_bytes());
        raw.extend_from_slice(&room_count.to_le_bytes());
        raw
    }

    fn build_synthetic_chunk_bin(world_version: i32, payload: &[u8]) -> Vec<u8> {
        let total = (CHUNK_BIN_HEADER_LEN + payload.len()) as i32;
        let mut raw = Vec::with_capacity(CHUNK_BIN_HEADER_LEN + payload.len());
        raw.push(0x00);
        raw.extend_from_slice(&world_version.to_be_bytes());
        raw.extend_from_slice(&total.to_be_bytes());
        raw.extend_from_slice(payload);
        raw
    }

    #[test]
    fn resolves_b42_paths_for_positive_and_negative_coords() {
        let save = Path::new("world_save");
        assert_eq!(
            save_chunk_path(save, ChunkCoord { x: 1330, y: 1265 }),
            Path::new("world_save")
                .join("map")
                .join("1330")
                .join("1265.bin")
        );
        assert_eq!(
            save_chunk_path(save, ChunkCoord { x: -4, y: -19 }),
            Path::new("world_save")
                .join("map")
                .join("-4")
                .join("-19.bin")
        );

        let map = Path::new("Muldraugh");
        assert_eq!(
            cell_lotheader_path(map, CellCoord { x: 49, y: 6 }),
            Path::new("Muldraugh").join("49_6.lotheader")
        );
        assert_eq!(
            cell_lotheader_path(map, CellCoord { x: -2, y: -3 }),
            Path::new("Muldraugh").join("-2_-3.lotheader")
        );
        assert_eq!(
            cell_lotpack_path(map, CellCoord { x: 49, y: 6 }),
            Path::new("Muldraugh").join("world_49_6.lotpack")
        );
        assert_eq!(
            cell_lotpack_path(map, CellCoord { x: -2, y: -3 }),
            Path::new("Muldraugh").join("world_-2_-3.lotpack")
        );
    }

    #[test]
    fn parses_synthetic_lotheader_v1_and_v0() {
        let raw = build_synthetic_lotheader_v1(
            &["floors_exterior_01_0", "walls_house_01_0"],
            8,
            8,
            -32,
            31,
            42,
        );
        let parsed = parse_lotheader_summary(&raw).unwrap();
        assert_eq!(parsed.magic, LOTHEADER_MAGIC);
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.width, 8);
        assert_eq!(parsed.height, 8);
        assert_eq!(parsed.min_level, -32);
        assert_eq!(parsed.max_level, 31);
        assert_eq!(
            parsed.tile_names,
            vec!["floors_exterior_01_0", "walls_house_01_0"]
        );
        assert_eq!(parsed.room_count, 42);

        // Legacy v0 with reserved byte and implicit min_level = 0
        let mut v0 = Vec::new();
        v0.extend_from_slice(&LOTHEADER_MAGIC);
        v0.extend_from_slice(&0i32.to_le_bytes());
        v0.extend_from_slice(&1i32.to_le_bytes());
        v0.extend_from_slice(b"tile_0\r\n");
        v0.push(0u8); // v0 reserved byte
        v0.extend_from_slice(&10i32.to_le_bytes());
        v0.extend_from_slice(&10i32.to_le_bytes());
        v0.extend_from_slice(&8i32.to_le_bytes());
        v0.extend_from_slice(&5i32.to_le_bytes());
        let parsed_v0 = parse_lotheader_summary(&v0).unwrap();
        assert_eq!(parsed_v0.version, 0);
        assert_eq!(parsed_v0.min_level, 0);
        assert_eq!(parsed_v0.max_level, 8);
        assert_eq!(parsed_v0.tile_names, vec!["tile_0"]);
        assert_eq!(parsed_v0.room_count, 5);
    }

    #[test]
    fn rejects_invalid_truncated_and_unsupported_lotheader() {
        assert!(matches!(
            parse_lotheader_summary(b"LOTP\x01\0\0\0"),
            Err(FormatError::InvalidMagic {
                expected: "LOTH",
                ..
            })
        ));

        let mut future_ver = Vec::new();
        future_ver.extend_from_slice(&LOTHEADER_MAGIC);
        future_ver.extend_from_slice(&2i32.to_le_bytes());
        assert!(matches!(
            parse_lotheader_summary(&future_ver),
            Err(FormatError::UnsupportedVersion {
                format: "lotheader",
                version: 2
            })
        ));

        // Truncated before room_count
        let mut truncated = build_synthetic_lotheader_v1(&["tile_a"], 8, 8, 0, 4, 3);
        truncated.truncate(truncated.len() - 2);
        assert!(matches!(
            parse_lotheader_summary(&truncated),
            Err(FormatError::UnexpectedEof { .. })
        ));

        // Invalid UTF-8 in tile name
        let mut bad_utf8 = Vec::new();
        bad_utf8.extend_from_slice(&LOTHEADER_MAGIC);
        bad_utf8.extend_from_slice(&1i32.to_le_bytes());
        bad_utf8.extend_from_slice(&1i32.to_le_bytes());
        bad_utf8.extend_from_slice(&[0xFF, 0xFE, b'\n']);
        assert!(matches!(
            parse_lotheader_summary(&bad_utf8),
            Err(FormatError::InvalidUtf8 { .. })
        ));

        // Excessive tile count rejected before allocation
        let mut huge_tiles = Vec::new();
        huge_tiles.extend_from_slice(&LOTHEADER_MAGIC);
        huge_tiles.extend_from_slice(&1i32.to_le_bytes());
        huge_tiles.extend_from_slice(&((MAX_LOTHEADER_TILES as i32) + 1).to_le_bytes());
        assert!(matches!(
            parse_lotheader_summary(&huge_tiles),
            Err(FormatError::LimitExceeded {
                kind: "lotheader tile count",
                ..
            })
        ));
    }

    #[test]
    fn parses_and_validates_chunk_bin_header() {
        let payload = vec![0xAB; 128];
        let raw = build_synthetic_chunk_bin(253, &payload);
        let parsed = parse_chunk_bin_header(&raw).unwrap();
        assert_eq!(
            parsed,
            ChunkBinHeader {
                world_version: 253,
                payload_len: 128,
            }
        );

        // Truncated header
        assert!(matches!(
            parse_chunk_bin_header(&raw[..4]),
            Err(FormatError::UnexpectedEof {
                context: "chunk.bin header",
                ..
            })
        ));

        // Truncated payload relative to declared length
        assert!(matches!(
            parse_chunk_bin_header(&raw[..raw.len() - 10]),
            Err(FormatError::UnexpectedEof {
                context: "chunk.bin payload",
                ..
            })
        ));

        // Corrupt framing flag
        let mut bad_flag = raw.clone();
        bad_flag[0] = 0x7F;
        assert!(matches!(
            parse_chunk_bin_header(&bad_flag),
            Err(FormatError::InvalidMagic {
                expected: "0x00",
                ..
            })
        ));

        // Unsupported future version
        let future = build_synthetic_chunk_bin(999, &payload);
        assert!(matches!(
            parse_chunk_bin_header(&future),
            Err(FormatError::UnsupportedVersion {
                format: "chunk.bin",
                version: 999
            })
        ));

        // Unsupported legacy version
        let legacy = build_synthetic_chunk_bin(195, &payload);
        assert!(matches!(
            parse_chunk_bin_header(&legacy),
            Err(FormatError::UnsupportedVersion {
                format: "chunk.bin",
                version: 195
            })
        ));

        // Oversized declared length
        let mut oversized = Vec::new();
        oversized.push(0x00);
        oversized.extend_from_slice(&253i32.to_be_bytes());
        oversized.extend_from_slice(&((MAX_CHUNK_BIN_BYTES as i32) + 1).to_be_bytes());
        assert!(matches!(
            parse_chunk_bin_header(&oversized),
            Err(FormatError::LimitExceeded {
                kind: "chunk.bin bytes",
                ..
            })
        ));
    }
}
