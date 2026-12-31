//! Normalize authored curtain sprites to their v253 interactive IsoCurtain class.
use barricade_core::SquareCoord;
use barricade_formats::{FormatError, SynthesizedChunk, TileDefinitions};
use barricade_protocol::PacketReader;

use super::ChunkProvider;
use crate::world::{ObjectKey, barricades::native_object_record};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MapCurtain {
    pub(crate) open: bool,
    pub(crate) north: bool,
    /// N/W curtains sit on the object's square; S/E on the opposite side of the window.
    pub(crate) opposite_side: bool,
    alternate: i32,
}

fn curtain_sprite(name: &str, sprite: impl Fn(&str) -> Option<i32>) -> Option<MapCurtain> {
    if !name.starts_with("fixtures_windows_curtains_") {
        return None;
    }
    let (sheet, n) = name.rsplit_once('_')?;
    let i = n.parse::<u32>().ok()?;
    let open = i % 8 >= 4;
    let alternate = if open {
        i.checked_sub(4)?
    } else {
        i.checked_add(4)?
    };
    Some(MapCurtain {
        open,
        north: i % 4 >= 2,
        opposite_side: i % 2 == 1,
        alternate: sprite(&format!("{sheet}_{alternate}"))?,
    })
}

pub(crate) fn native_curtain(chunks: &dyn ChunkProvider, key: ObjectKey) -> Option<MapCurtain> {
    let map = chunks.map_object_at(key)?;
    if !matches!(map.class, 0 | 8) {
        return None;
    }
    curtain_sprite(&map.sprite_name, |name| chunks.house_sprite(name))
}

fn invalid() -> FormatError {
    FormatError::InvalidLayout {
        context: "native curtains",
        message: "invalid synthesized object layout".into(),
    }
}

/// The formats crate is intentionally read-only. Specialize already-synthesized static
/// curtain records here, without changing their positions or the base slot count.
pub(super) fn normalize(
    chunk: &mut SynthesizedChunk,
    defs: &TileDefinitions,
) -> Result<(), FormatError> {
    let raw = &mut chunk.raw_iso_chunk;
    let mut r = PacketReader::new(raw.get(36..).ok_or_else(invalid)?);
    let mut changes = Vec::new();
    for _ in 0..64 {
        let mask = r.read_u64_be().map_err(|_| invalid())?;
        for bit in 0..64 {
            if mask & (1u64 << bit) == 0 {
                continue;
            }
            match r.read_u8().map_err(|_| invalid())? {
                0 => (),
                5 => {
                    r.read_bytes_exact(6).map_err(|_| invalid())?;
                    if r.read_u8().map_err(|_| invalid())? & 128 != 0 {
                        r.read_u8().map_err(|_| invalid())?;
                    }
                    r.read_bytes_exact(4).map_err(|_| invalid())?;
                }
                _ => return Err(invalid()),
            }
            let header = r.read_u8().map_err(|_| invalid())?;
            if header & 0xC0 != 0 {
                return Err(invalid());
            }
            let count = match header & 15 {
                1 => 1,
                3 => 2,
                5 => 3,
                9 => r.read_u16_be().map_err(|_| invalid())?,
                _ => return Err(invalid()),
            };
            for _ in 0..count {
                let start = 36 + r.position();
                let (class, sprite, _) = native_object_record(&mut r).ok_or_else(invalid)?;
                if class != 0 {
                    continue;
                }
                if let Some(def) = defs.get_by_id(sprite)
                    && let Some(curtain) = curtain_sprite(&def.name, |s| defs.sprite_id_by_name(s))
                {
                    changes.push((start, 36 + r.position(), curtain));
                }
            }
            r.read_u8().map_err(|_| invalid())?; // visibility
        }
    }
    if changes.is_empty() {
        return Ok(());
    }
    let len = raw
        .len()
        .checked_add(changes.len().checked_mul(14).ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    if len > barricade_formats::MAX_CHUNK_BIN_BYTES {
        return Err(invalid());
    }
    for (start, end, curtain) in changes.into_iter().rev() {
        *raw.get_mut(start).ok_or_else(invalid)? = 2; // special object
        *raw.get_mut(start + 2).ok_or_else(invalid)? = 8; // IsoCurtain
        let mut tail = [0u8; 14];
        tail[0] = u8::from(curtain.open);
        tail[1] = u8::from(curtain.north);
        tail[2..6].copy_from_slice(&1000i32.to_be_bytes());
        tail[10..14].copy_from_slice(&curtain.alternate.to_be_bytes());
        raw.splice(end..end, tail);
    }
    raw.get_mut(5..9)
        .ok_or_else(invalid)?
        .copy_from_slice(&(len as i32).to_be_bytes());
    let checksum = i64::from(barricade_formats::crc32_ieee(
        raw.get(17..).ok_or_else(invalid)?,
    ));
    raw.get_mut(9..17)
        .ok_or_else(invalid)?
        .copy_from_slice(&checksum.to_be_bytes());
    chunk.checksum = checksum;
    chunk.wire_compressed = barricade_formats::encode_zlib_stored(raw);
    Ok(())
}

/// Curtain on a window's own (N/W) square or on the adjacent opposite (S/E) square.
pub(crate) fn window_curtain(
    chunks: &dyn ChunkProvider,
    width: impl Fn(SquareCoord) -> u16,
    square: SquareCoord,
    north: bool,
) -> Option<ObjectKey> {
    let opposite = if north {
        SquareCoord {
            y: square.y.checked_sub(1)?,
            ..square
        }
    } else {
        SquareCoord {
            x: square.x.checked_sub(1)?,
            ..square
        }
    };
    for (candidate, other_side) in [(square, false), (opposite, true)] {
        for index in 0..width(candidate).min(128) {
            let key = ObjectKey {
                square: candidate,
                object_index: index as u8,
            };
            if native_curtain(chunks, key)
                .is_some_and(|c| c.north == north && c.opposite_side == other_side)
            {
                return Some(key);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_core::ChunkCoord;
    use barricade_formats::{LotChunkTiles, LotHeaderFull, LotSquareTiles};

    #[test]
    fn authored_curtain_is_promoted_without_changing_map_slot_order() {
        let mut tiles = b"tdef".to_vec();
        for n in [1i32, 1] {
            tiles.extend(n.to_le_bytes());
        }
        tiles.extend(b"fixtures_windows_curtains_01\ncurtains\n");
        for n in [8i32, 3, 7, 24] {
            tiles.extend(n.to_le_bytes());
        }
        for _ in 0..24 {
            tiles.extend(0i32.to_le_bytes());
        }
        let defs = TileDefinitions::parse_tiles_bytes(&tiles).unwrap();
        let coord = ChunkCoord { x: 0, y: 0 };
        let square = SquareCoord { x: 0, y: 0, z: 0 };
        let name = "fixtures_windows_curtains_01_20";
        let header = LotHeaderFull {
            magic: *b"LOTH",
            version: 1,
            min_level: 0,
            max_level: 0,
            width: 256,
            height: 256,
            tile_names: vec![name.into()],
            rooms: vec![],
            buildings: vec![],
            zombie_intensity: vec![],
        };
        let input = LotChunkTiles {
            local_cx: 0,
            local_cy: 0,
            squares: vec![LotSquareTiles {
                local_x: 0,
                local_y: 0,
                z: 0,
                room_id: None,
                tile_indices: vec![0],
            }],
            doors: vec![],
            containers: vec![],
        };
        let mut chunk = barricade_formats::synthesize_chunk_42_23_with_tiles(
            coord,
            &header,
            &input,
            Some(&defs),
        )
        .unwrap();
        assert_eq!(chunk.square_object_counts.get(&square), Some(&1));
        assert_eq!(chunk.raw_iso_chunk[48], 0);
        let before = chunk.raw_iso_chunk.len();
        normalize(&mut chunk, &defs).unwrap();
        assert_eq!(chunk.raw_iso_chunk.len(), before + 14);
        assert_eq!(&chunk.raw_iso_chunk[46..49], &[2, 1, 8]);
        let tail = &chunk.raw_iso_chunk[54..68];
        assert_eq!(&tail[..2], &[1, 0]);
        assert_eq!(i32::from_be_bytes(tail[2..6].try_into().unwrap()), 1000);
        assert_eq!(
            i32::from_be_bytes(tail[10..14].try_into().unwrap()),
            defs.sprite_id_by_name("fixtures_windows_curtains_01_16")
                .unwrap()
        );
        let stats = barricade_formats::verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(stats.total_objects, 1);
        assert_eq!(chunk.square_object_counts.get(&square), Some(&1));
    }

    #[test]
    #[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
    fn native_muldraugh_contains_interactive_curtain_wire_record() {
        let game = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
        let provider =
            super::super::NativeMapChunkProvider::from_game_dir(&game, "Muldraugh, KY").unwrap();
        let spawn = provider.spawn(&game).unwrap();
        let center = SquareCoord {
            x: spawn.x.floor() as i32,
            y: spawn.y.floor() as i32,
            z: spawn.z,
        }
        .chunk_coord();
        for dx in -2..=2 {
            for dy in -2..=2 {
                let coord = ChunkCoord {
                    x: center.x + dx,
                    y: center.y + dy,
                };
                let chunk = provider.load_chunk(coord).unwrap();
                let mut cells: Vec<_> = chunk.square_object_counts.iter().collect();
                cells.sort_by_key(|(sq, _)| (sq.x, sq.y, sq.z));
                for (&square, &count) in cells {
                    for index in 0..count.min(128) {
                        let key = ObjectKey {
                            square,
                            object_index: index as u8,
                        };
                        if let Some(curtain) = native_curtain(&provider, key) {
                            let object = provider.map_object_at(key).unwrap();
                            let mut prefix = vec![2, 1, 8];
                            prefix.extend(object.sprite_id.to_be_bytes());
                            let raw =
                                barricade_formats::decode_zlib_stored(&chunk.wire_bytes).unwrap();
                            assert!(
                                raw.windows(prefix.len())
                                    .any(|bytes| bytes == prefix.as_slice())
                            );
                            barricade_formats::verify_iso_chunk_42_23(&raw).unwrap();
                            println!(
                                "native curtain {key:?}, sprite {} ({}), alternate={}, open={}, north={}",
                                object.sprite_name,
                                object.sprite_id,
                                curtain.alternate,
                                curtain.open,
                                curtain.north
                            );
                            return;
                        }
                    }
                }
            }
        }
        panic!("no real authored curtain around stock bedroom");
    }
}
