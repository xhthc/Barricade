//! Full Build 42.23.0 `.lotheader` / `.lotpack` reader and world feature extraction.

use std::collections::BTreeMap;

use barricade_core::{CHUNK_SIZE_SQUARES, ChunkCoord, SquareCoord};

use crate::binary::{format_magic, read_exact_array, read_i32_le, read_u8};
use crate::error::FormatError;
use crate::map::{
    LOTHEADER_MAGIC, LOTPACK_MAGIC, LotHeaderSummary, MAX_LOTHEADER_DIMENSION,
    MAX_LOTHEADER_LEVEL_SPAN, MAX_LOTHEADER_ROOMS, MAX_LOTHEADER_TILES, MAX_TILE_NAME_BYTES,
};
use crate::tiles::TileDefinitions;

/// Number of chunks along each axis of a Build 42 map cell (`32`).
pub const LOTPACK_CHUNKS_PER_CELL: usize = 32;

/// Total chunks indexed inside one Build 42 `.lotpack` cell (`32 * 32 = 1024`).
pub const LOTPACK_CHUNK_COUNT: usize = LOTPACK_CHUNKS_PER_CELL * LOTPACK_CHUNKS_PER_CELL;

/// Maximum accepted buildings declared in one `.lotheader`.
pub const MAX_LOTHEADER_BUILDINGS: usize = 65_536;

/// Maximum accepted rectangles per room in a `.lotheader`.
pub const MAX_LOTHEADER_ROOM_RECTS: usize = 4_096;

/// Maximum accepted meta-object entries per room in a `.lotheader`.
pub const MAX_LOTHEADER_ROOM_METAS: usize = 4_096;

/// Maximum accepted room references per building in a `.lotheader`.
pub const MAX_LOTHEADER_BUILDING_ROOMS: usize = 4_096;

/// Maximum accepted stacked tiles on a single square in a `.lotpack` chunk.
pub const MAX_TILES_PER_SQUARE: usize = 256;

const LOTPACK_HEADER_BYTES: usize = 12;
const LOTPACK_OFFSET_ENTRY_BYTES: usize = 8;
const SQUARES_PER_LAYER: usize = (CHUNK_SIZE_SQUARES as usize) * (CHUNK_SIZE_SQUARES as usize);

/// Cell-local rectangle belonging to a `.lotheader` room definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LotRoomRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Cell-local meta object reference attached to a `.lotheader` room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LotMetaObject {
    pub meta_type: i32,
    pub x: i32,
    pub y: i32,
}

/// Room metadata parsed from a Build 42 `.lotheader`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotRoom {
    pub name: String,
    pub layer: i32,
    pub rects: Vec<LotRoomRect>,
    pub meta_objects: Vec<LotMetaObject>,
}

/// Building metadata parsed from a Build 42 `.lotheader`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotBuilding {
    pub room_ids: Vec<i32>,
}

/// Complete Build 42 `.lotheader` metadata including tile table, rooms, buildings, and
/// per-chunk zombie intensity grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotHeaderFull {
    pub magic: [u8; 4],
    pub version: i32,
    pub min_level: i32,
    pub max_level: i32,
    pub width: i32,
    pub height: i32,
    pub tile_names: Vec<String>,
    pub rooms: Vec<LotRoom>,
    pub buildings: Vec<LotBuilding>,
    pub zombie_intensity: Vec<u8>,
}

impl LotHeaderFull {
    /// Projects this full header into the lightweight `LotHeaderSummary`.
    #[must_use]
    pub fn summary(&self) -> LotHeaderSummary {
        LotHeaderSummary {
            magic: self.magic,
            version: self.version,
            min_level: self.min_level,
            max_level: self.max_level,
            width: self.width,
            height: self.height,
            tile_names: self.tile_names.clone(),
            room_count: self.rooms.len(),
        }
    }

    /// Returns the raw vanilla Build `42.23.0` zombie population intensity byte (`0..=255`) for
    /// cell-local chunk `(local_cx, local_cy)` using X-major (`local_cx * 32 + local_cy`) order.
    ///
    /// Returns `0` when coordinates are outside `0..32` or the `.lotheader` omits the 1,024-byte
    /// intensity grid.
    #[must_use]
    pub fn chunk_zombie_intensity(&self, local_cx: u8, local_cy: u8) -> u8 {
        let cx = usize::from(local_cx);
        let cy = usize::from(local_cy);
        if cx >= LOTPACK_CHUNKS_PER_CELL || cy >= LOTPACK_CHUNKS_PER_CELL {
            return 0;
        }
        let slot = cx * LOTPACK_CHUNKS_PER_CELL + cy;
        self.zombie_intensity.get(slot).copied().unwrap_or(0)
    }
}

/// Validated offset index table parsed from a Build 42 `.lotpack` (`LOTP`) cell file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotPackIndex {
    pub version: i32,
    pub chunk_count: usize,
    starts: Vec<usize>,
}

impl LotPackIndex {
    /// Parses and bounds-checks the `LOTP` header and 1024-entry `u64 LE` offset table.
    pub fn parse(lotpack_bytes: &[u8]) -> Result<Self, FormatError> {
        let mut cursor = 0usize;
        let magic = read_exact_array::<4>(lotpack_bytes, &mut cursor, "lotpack magic")?;
        if magic != LOTPACK_MAGIC {
            return Err(FormatError::InvalidMagic {
                expected: "LOTP",
                actual: format_magic(&magic),
            });
        }

        let version = read_i32_le(lotpack_bytes, &mut cursor, "lotpack version")?;
        if version != 1 {
            return Err(FormatError::UnsupportedVersion {
                format: "lotpack",
                version,
            });
        }

        let chunk_count_raw = read_i32_le(lotpack_bytes, &mut cursor, "lotpack chunk count")?;
        let chunk_count =
            usize::try_from(chunk_count_raw).map_err(|_| FormatError::InvalidLayout {
                context: "lotpack",
                message: format!("negative chunk_count {chunk_count_raw}"),
            })?;
        if chunk_count != LOTPACK_CHUNK_COUNT {
            return Err(FormatError::InvalidLayout {
                context: "lotpack",
                message: format!(
                    "expected {LOTPACK_CHUNK_COUNT} chunks per cell, got {chunk_count}"
                ),
            });
        }

        let table_bytes = chunk_count.checked_mul(LOTPACK_OFFSET_ENTRY_BYTES).ok_or(
            FormatError::LimitExceeded {
                kind: "lotpack offset table",
                len: usize::MAX,
                max: LOTPACK_CHUNK_COUNT * LOTPACK_OFFSET_ENTRY_BYTES,
            },
        )?;
        let table_end =
            LOTPACK_HEADER_BYTES
                .checked_add(table_bytes)
                .ok_or(FormatError::UnexpectedEof {
                    context: "lotpack offset table",
                    needed: table_bytes,
                    remaining: lotpack_bytes.len().saturating_sub(LOTPACK_HEADER_BYTES),
                })?;

        let table = lotpack_bytes.get(LOTPACK_HEADER_BYTES..table_end).ok_or(
            FormatError::UnexpectedEof {
                context: "lotpack offset table",
                needed: table_bytes,
                remaining: lotpack_bytes.len().saturating_sub(LOTPACK_HEADER_BYTES),
            },
        )?;

        let mut starts = Vec::with_capacity(chunk_count + 1);
        let mut previous = table_end;

        let (offset_entries, remainder) = table.as_chunks::<LOTPACK_OFFSET_ENTRY_BYTES>();
        if !remainder.is_empty() {
            return Err(FormatError::UnexpectedEof {
                context: "lotpack offset entry",
                needed: LOTPACK_OFFSET_ENTRY_BYTES,
                remaining: remainder.len(),
            });
        }
        for (slot, entry) in offset_entries.iter().enumerate() {
            let raw_offset = u64::from_le_bytes(*entry);
            let offset = usize::try_from(raw_offset).map_err(|_| FormatError::InvalidLayout {
                context: "lotpack",
                message: format!("chunk offset overflow at slot {slot}"),
            })?;
            if offset < previous || offset > lotpack_bytes.len() || !offset.is_multiple_of(4) {
                return Err(FormatError::InvalidLayout {
                    context: "lotpack",
                    message: format!(
                        "invalid chunk offset {offset} at slot {slot} (prev={previous}, file_len={})",
                        lotpack_bytes.len()
                    ),
                });
            }
            starts.push(offset);
            previous = offset;
        }
        starts.push(lotpack_bytes.len());

        Ok(Self {
            version,
            chunk_count,
            starts,
        })
    }

    /// Returns the raw RLE byte record for chunk `(local_cx, local_cy)` inside `lotpack_bytes`.
    pub fn chunk_slice<'a>(
        &self,
        lotpack_bytes: &'a [u8],
        local_cx: u8,
        local_cy: u8,
    ) -> Result<&'a [u8], FormatError> {
        let cx = usize::from(local_cx);
        let cy = usize::from(local_cy);
        if cx >= LOTPACK_CHUNKS_PER_CELL || cy >= LOTPACK_CHUNKS_PER_CELL {
            return Err(FormatError::InvalidLayout {
                context: "lotpack",
                message: format!(
                    "local chunk coords ({local_cx}, {local_cy}) outside 0..{LOTPACK_CHUNKS_PER_CELL}"
                ),
            });
        }
        let slot = cx * LOTPACK_CHUNKS_PER_CELL + cy;
        let start = *self.starts.get(slot).ok_or(FormatError::InvalidLayout {
            context: "lotpack",
            message: format!("missing start offset for slot {slot}"),
        })?;
        let end = *self
            .starts
            .get(slot + 1)
            .ok_or(FormatError::InvalidLayout {
                context: "lotpack",
                message: format!("missing end offset for slot {slot}"),
            })?;
        lotpack_bytes
            .get(start..end)
            .ok_or(FormatError::InvalidLayout {
                context: "lotpack",
                message: format!(
                    "chunk slice {start}..{end} out of bounds for buffer len {}",
                    lotpack_bytes.len()
                ),
            })
    }
}

/// Decoded tile stack on a single chunk-local square.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotSquareTiles {
    pub local_x: u8,
    pub local_y: u8,
    pub z: i8,
    pub room_id: Option<i32>,
    pub tile_indices: Vec<usize>,
}

/// Interactive door extracted from map tile stacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedDoor {
    pub square: SquareCoord,
    /// Exact 0-based index of this door inside its square's serialized `IsoGridSquare` object list.
    pub obj_index: u16,
    pub north: bool,
    pub sprite_name: String,
    /// Numeric `DoubleDoor=1..=8` segment index (`1..=4` closed, `5..=8` open), if double door.
    pub double_door_index: Option<u8>,
    /// Numeric `GarageDoor=1..=6` segment index (`1..=3` closed, `4..=6` open), if garage door.
    pub garage_door_index: Option<u8>,
}

/// Interactive window extracted from map tile stacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedWindow {
    pub square: SquareCoord,
    pub obj_index: u16,
    pub north: bool,
    pub perma_locked: bool,
    pub sprite_name: String,
}

/// Interactive stove/microwave/toaster/coffeemaker (`IsoStove`) extracted from map tile stacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedStove {
    pub square: SquareCoord,
    pub obj_index: u16,
    pub container_type: Option<String>,
    pub sprite_name: String,
}

/// Interactive light switch or lamp (`IsoLightSwitch`) extracted from map tile stacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedLightSwitch {
    pub square: SquareCoord,
    pub obj_index: u16,
    pub light_room: bool,
    pub room_id: i64,
    pub sprite_name: String,
}

/// Interactive furniture container extracted from map tile stacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedContainer {
    pub square: SquareCoord,
    /// Exact 0-based index of the owning object inside its square's serialized `IsoGridSquare` object list.
    pub obj_index: u16,
    /// Container compartment index on the owning object (`0` for primary container, `1` for secondary
    /// such as a fridge `"freezer"` when synthesized with `TileDefinitions`; matches `obj_index` in raw
    /// `.lotpack` extraction without tile definitions).
    pub index: u16,
    pub container_type: String,
    pub sprite_name: String,
}

/// Room region intersecting an 8×8 chunk, extracted for procedural loot and room queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedRoom {
    pub room_id: i32,
    pub name: String,
    pub z: i8,
    pub square_count: u16,
}

/// Decoded tile stacks and automatically extracted interactables for one 8×8 chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LotChunkTiles {
    pub local_cx: u8,
    pub local_cy: u8,
    pub squares: Vec<LotSquareTiles>,
    pub doors: Vec<ExtractedDoor>,
    pub containers: Vec<ExtractedContainer>,
}

impl LotChunkTiles {
    /// Returns `true` when chunk-local square `(lx, ly, z)` is outside any `.lotheader` room,
    /// has a resolved `solidfloor` tile, and contains no solid, wall, door, window, tree, or
    /// water obstacle in `tile_defs`.
    // korsai-ignore[unwired-code]: additive M3 public API exported for Sprint 9 zombie spawn walkability checks
    #[must_use]
    pub fn is_outdoor_walkable(
        &self,
        header: &LotHeaderFull,
        tile_defs: &TileDefinitions,
        lx: u8,
        ly: u8,
        z: i8,
    ) -> bool {
        if i32::from(lx) >= CHUNK_SIZE_SQUARES
            || i32::from(ly) >= CHUNK_SIZE_SQUARES
            || !SquareCoord::is_valid_z(z)
        {
            return false;
        }
        if room_index_for_square(header, self, lx, ly, z).is_some() {
            return false;
        }
        let Some(sq) = self
            .squares
            .iter()
            .find(|s| s.local_x == lx && s.local_y == ly && s.z == z)
        else {
            return false;
        };
        if sq.tile_indices.is_empty() {
            return false;
        }
        let mut has_solid_floor = false;
        for &tid in &sq.tile_indices {
            let Some(name) = header.tile_names.get(tid) else {
                return false;
            };
            let Some(def) = tile_defs.get_by_name(name) else {
                return false;
            };
            if def.blocks_walk {
                return false;
            }
            if def.is_solid_floor {
                has_solid_floor = true;
            }
        }
        has_solid_floor
    }
}

/// Parses a complete Build 42 `.lotheader` file including tile table, rooms, and buildings.
pub fn parse_lotheader_full(bytes: &[u8]) -> Result<LotHeaderFull, FormatError> {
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

    let tile_count = read_bounded_count(
        bytes,
        &mut cursor,
        MAX_LOTHEADER_TILES,
        "lotheader tile count",
    )?;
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

    let room_count = read_bounded_count(
        bytes,
        &mut cursor,
        MAX_LOTHEADER_ROOMS,
        "lotheader room count",
    )?;
    // Each room occupies at least 13 bytes (1B '\n' + layer + rect_count + meta_count).
    let min_room_bytes = room_count.saturating_mul(13);
    let rem_after_rooms = bytes.len().saturating_sub(cursor);
    if min_room_bytes > rem_after_rooms {
        return Err(FormatError::UnexpectedEof {
            context: "lotheader rooms",
            needed: min_room_bytes,
            remaining: rem_after_rooms,
        });
    }

    let mut rooms = Vec::with_capacity(room_count);
    for _ in 0..room_count {
        let name = read_bounded_line(
            bytes,
            &mut cursor,
            MAX_TILE_NAME_BYTES,
            "lotheader room name",
        )?;
        let layer = read_i32_le(bytes, &mut cursor, "lotheader room layer")?;
        let rect_count = read_bounded_count(
            bytes,
            &mut cursor,
            MAX_LOTHEADER_ROOM_RECTS,
            "lotheader room rect count",
        )?;
        let rect_bytes = rect_count.saturating_mul(16);
        let rem_rects = bytes.len().saturating_sub(cursor);
        if rect_bytes > rem_rects {
            return Err(FormatError::UnexpectedEof {
                context: "lotheader room rects",
                needed: rect_bytes,
                remaining: rem_rects,
            });
        }
        let mut rects = Vec::with_capacity(rect_count);
        for _ in 0..rect_count {
            let x = read_i32_le(bytes, &mut cursor, "lotheader rect x")?;
            let y = read_i32_le(bytes, &mut cursor, "lotheader rect y")?;
            let rw = read_i32_le(bytes, &mut cursor, "lotheader rect width")?;
            let rh = read_i32_le(bytes, &mut cursor, "lotheader rect height")?;
            rects.push(LotRoomRect {
                x,
                y,
                width: rw,
                height: rh,
            });
        }

        let meta_count = read_bounded_count(
            bytes,
            &mut cursor,
            MAX_LOTHEADER_ROOM_METAS,
            "lotheader room meta count",
        )?;
        let meta_bytes = meta_count.saturating_mul(12);
        let rem_metas = bytes.len().saturating_sub(cursor);
        if meta_bytes > rem_metas {
            return Err(FormatError::UnexpectedEof {
                context: "lotheader room metas",
                needed: meta_bytes,
                remaining: rem_metas,
            });
        }
        let mut meta_objects = Vec::with_capacity(meta_count);
        for _ in 0..meta_count {
            let meta_type = read_i32_le(bytes, &mut cursor, "lotheader meta type")?;
            let x = read_i32_le(bytes, &mut cursor, "lotheader meta x")?;
            let y = read_i32_le(bytes, &mut cursor, "lotheader meta y")?;
            meta_objects.push(LotMetaObject { meta_type, x, y });
        }

        rooms.push(LotRoom {
            name,
            layer,
            rects,
            meta_objects,
        });
    }

    // Parse optional buildings section and trailing 32x32 zombie intensity map when present.
    let mut buildings = Vec::new();
    let mut zombie_intensity = Vec::new();
    if cursor < bytes.len() {
        let building_count = read_bounded_count(
            bytes,
            &mut cursor,
            MAX_LOTHEADER_BUILDINGS,
            "lotheader building count",
        )?;
        let min_bldg_bytes = building_count.saturating_mul(4);
        let rem_bldg = bytes.len().saturating_sub(cursor);
        if min_bldg_bytes > rem_bldg {
            return Err(FormatError::UnexpectedEof {
                context: "lotheader buildings",
                needed: min_bldg_bytes,
                remaining: rem_bldg,
            });
        }
        buildings.reserve_exact(building_count);
        for _ in 0..building_count {
            let bldg_room_count = read_bounded_count(
                bytes,
                &mut cursor,
                MAX_LOTHEADER_BUILDING_ROOMS,
                "lotheader building room count",
            )?;
            let room_id_bytes = bldg_room_count.saturating_mul(4);
            let rem_ids = bytes.len().saturating_sub(cursor);
            if room_id_bytes > rem_ids {
                return Err(FormatError::UnexpectedEof {
                    context: "lotheader building rooms",
                    needed: room_id_bytes,
                    remaining: rem_ids,
                });
            }
            let mut room_ids = Vec::with_capacity(bldg_room_count);
            for _ in 0..bldg_room_count {
                room_ids.push(read_i32_le(
                    bytes,
                    &mut cursor,
                    "lotheader building room id",
                )?);
            }
            buildings.push(LotBuilding { room_ids });
        }

        let rem_tail = bytes.len().saturating_sub(cursor);
        if rem_tail >= LOTPACK_CHUNK_COUNT {
            let tail = bytes.get(cursor..cursor + LOTPACK_CHUNK_COUNT).ok_or(
                FormatError::UnexpectedEof {
                    context: "lotheader zombie intensity",
                    needed: LOTPACK_CHUNK_COUNT,
                    remaining: rem_tail,
                },
            )?;
            zombie_intensity = tail.to_vec();
        }
    }

    Ok(LotHeaderFull {
        magic,
        version,
        min_level,
        max_level,
        width,
        height,
        tile_names,
        rooms,
        buildings,
        zombie_intensity,
    })
}

/// Decodes one 8×8 chunk from a Build 42 `.lotpack` buffer using a parsed `.lotheader`.
///
/// Extracted `doors` and `containers` inside the returned `LotChunkTiles` carry chunk-local
/// `SquareCoord` values (`0..8, 0..8, z`); use `extract_chunk_features` or
/// `synthesize_chunk_42_23` to project them to global world coordinates.
pub fn parse_lotpack_chunk(
    lotpack_bytes: &[u8],
    header: &LotHeaderFull,
    local_cx: u8,
    local_cy: u8,
) -> Result<LotChunkTiles, FormatError> {
    let index = LotPackIndex::parse(lotpack_bytes)?;
    parse_lotpack_chunk_indexed(lotpack_bytes, &index, header, local_cx, local_cy)
}

/// Decodes one 8×8 chunk from `lotpack_bytes` using a pre-validated `LotPackIndex`.
pub fn parse_lotpack_chunk_indexed(
    lotpack_bytes: &[u8],
    index: &LotPackIndex,
    header: &LotHeaderFull,
    local_cx: u8,
    local_cy: u8,
) -> Result<LotChunkTiles, FormatError> {
    if header.width != CHUNK_SIZE_SQUARES || header.height != CHUNK_SIZE_SQUARES {
        return Err(FormatError::InvalidLayout {
            context: "lotpack",
            message: format!(
                "expected {CHUNK_SIZE_SQUARES}x{CHUNK_SIZE_SQUARES} chunk dimensions, got {}x{}",
                header.width, header.height
            ),
        });
    }

    let layers_i32 = header
        .max_level
        .checked_sub(header.min_level)
        .and_then(|d| d.checked_add(1))
        .ok_or(FormatError::InvalidLayout {
            context: "lotpack",
            message: "invalid header level span".to_owned(),
        })?;
    let layers = usize::try_from(layers_i32).map_err(|_| FormatError::InvalidLayout {
        context: "lotpack",
        message: format!("negative layer count {layers_i32}"),
    })?;
    if layers == 0 || layers > MAX_LOTHEADER_LEVEL_SPAN as usize {
        return Err(FormatError::LimitExceeded {
            kind: "lotpack vertical layers",
            len: layers,
            max: MAX_LOTHEADER_LEVEL_SPAN as usize,
        });
    }
    let max_squares = layers
        .checked_mul(SQUARES_PER_LAYER)
        .ok_or(FormatError::LimitExceeded {
            kind: "lotpack chunk squares",
            len: usize::MAX,
            max: (MAX_LOTHEADER_LEVEL_SPAN as usize) * SQUARES_PER_LAYER,
        })?;

    let record = index.chunk_slice(lotpack_bytes, local_cx, local_cy)?;
    let mut cursor = 0usize;
    let mut square_idx = 0usize;
    let mut squares = Vec::new();
    let mut doors = Vec::new();
    let mut containers = Vec::new();

    while cursor < record.len() {
        let count = read_i32_le(record, &mut cursor, "lotpack rle count")?;
        if count == -1 {
            let skip_raw = read_i32_le(record, &mut cursor, "lotpack skip run")?;
            let skip = usize::try_from(skip_raw).map_err(|_| FormatError::InvalidLayout {
                context: "lotpack",
                message: format!("negative skip count {skip_raw}"),
            })?;
            if skip == 0 || skip > max_squares.saturating_sub(square_idx) {
                return Err(FormatError::InvalidLayout {
                    context: "lotpack",
                    message: format!(
                        "skip run {skip} exceeds remaining squares ({} remaining)",
                        max_squares.saturating_sub(square_idx)
                    ),
                });
            }
            square_idx += skip;
            continue;
        }

        if count < 0 {
            return Err(FormatError::InvalidLayout {
                context: "lotpack",
                message: format!("invalid negative RLE count {count}"),
            });
        }
        if square_idx >= max_squares {
            return Err(FormatError::InvalidLayout {
                context: "lotpack",
                message: format!("square index {square_idx} exceeds max {max_squares}"),
            });
        }

        if count == 1 {
            // Room ID only, zero tiles on this square.
            let _room_id = read_i32_le(record, &mut cursor, "lotpack room id")?;
        } else if count > 1 {
            let tile_count =
                usize::try_from(count - 1).map_err(|_| FormatError::InvalidLayout {
                    context: "lotpack",
                    message: format!("invalid tile count {count}"),
                })?;
            if tile_count > MAX_TILES_PER_SQUARE {
                return Err(FormatError::LimitExceeded {
                    kind: "lotpack square tiles",
                    len: tile_count,
                    max: MAX_TILES_PER_SQUARE,
                });
            }
            let room_raw = read_i32_le(record, &mut cursor, "lotpack room id")?;
            let needed_bytes = tile_count.saturating_mul(4);
            let remaining = record.len().saturating_sub(cursor);
            if needed_bytes > remaining {
                return Err(FormatError::UnexpectedEof {
                    context: "lotpack square tile indices",
                    needed: needed_bytes,
                    remaining,
                });
            }

            let mut tile_indices = Vec::with_capacity(tile_count);
            let z_i32 = header
                .min_level
                .checked_add((square_idx / SQUARES_PER_LAYER) as i32)
                .ok_or(FormatError::InvalidLayout {
                    context: "lotpack",
                    message: "square Z level overflow".to_owned(),
                })?;
            let z = i8::try_from(z_i32)
                .ok()
                .filter(|&level| SquareCoord::is_valid_z(level))
                .ok_or(FormatError::InvalidLayout {
                    context: "lotpack",
                    message: format!("square Z level {z_i32} out of valid Build 42 range"),
                })?;

            let within_layer = square_idx % SQUARES_PER_LAYER;
            let local_x = (within_layer / (CHUNK_SIZE_SQUARES as usize)) as u8;
            let local_y = (within_layer % (CHUNK_SIZE_SQUARES as usize)) as u8;
            let local_sq = SquareCoord {
                x: i32::from(local_x),
                y: i32::from(local_y),
                z,
            };

            for obj_idx in 0..tile_count {
                let raw_tid = read_i32_le(record, &mut cursor, "lotpack tile index")?;
                let tid = usize::try_from(raw_tid).map_err(|_| FormatError::InvalidLayout {
                    context: "lotpack",
                    message: format!("negative tile index {raw_tid}"),
                })?;
                let sprite_name =
                    header
                        .tile_names
                        .get(tid)
                        .ok_or_else(|| FormatError::InvalidLayout {
                            context: "lotpack",
                            message: format!(
                                "tile index {tid} out of bounds for table len {}",
                                header.tile_names.len()
                            ),
                        })?;
                tile_indices.push(tid);

                if let Some(north) = classify_door_sprite(sprite_name) {
                    doors.push(ExtractedDoor {
                        square: local_sq,
                        obj_index: obj_idx as u16,
                        north,
                        sprite_name: sprite_name.clone(),
                        double_door_index: None,
                        garage_door_index: classify_garage_door_segment(sprite_name),
                    });
                }
                if let Some(container_type) = classify_container_sprite(sprite_name) {
                    containers.push(ExtractedContainer {
                        square: local_sq,
                        obj_index: obj_idx as u16,
                        index: obj_idx as u16,
                        container_type: container_type.to_owned(),
                        sprite_name: sprite_name.clone(),
                    });
                }
            }

            squares.push(LotSquareTiles {
                local_x,
                local_y,
                z,
                room_id: (room_raw >= 0).then_some(room_raw),
                tile_indices,
            });
        }

        square_idx += 1;
    }

    Ok(LotChunkTiles {
        local_cx,
        local_cy,
        squares,
        doors,
        containers,
    })
}

/// Projects chunk-local extracted doors and containers into global world `SquareCoord`s.
#[must_use]
pub fn extract_chunk_features(
    coord: ChunkCoord,
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
) -> (Vec<ExtractedDoor>, Vec<ExtractedContainer>) {
    let base_x = coord.x.saturating_mul(CHUNK_SIZE_SQUARES);
    let base_y = coord.y.saturating_mul(CHUNK_SIZE_SQUARES);

    let mut doors = Vec::with_capacity(tiles.doors.len());
    let mut containers = Vec::with_capacity(tiles.containers.len());

    for sq in &tiles.squares {
        let world_sq = SquareCoord {
            x: base_x.saturating_add(i32::from(sq.local_x)),
            y: base_y.saturating_add(i32::from(sq.local_y)),
            z: sq.z,
        };
        for (obj_idx, &tid) in sq.tile_indices.iter().enumerate() {
            let Some(sprite_name) = header.tile_names.get(tid) else {
                continue;
            };
            if let Some(north) = classify_door_sprite(sprite_name) {
                doors.push(ExtractedDoor {
                    square: world_sq,
                    obj_index: obj_idx as u16,
                    north,
                    sprite_name: sprite_name.clone(),
                    double_door_index: None,
                    garage_door_index: classify_garage_door_segment(sprite_name),
                });
            }
            if let Some(container_type) = classify_container_sprite(sprite_name) {
                containers.push(ExtractedContainer {
                    square: world_sq,
                    obj_index: obj_idx as u16,
                    index: obj_idx as u16,
                    container_type: container_type.to_owned(),
                    sprite_name: sprite_name.clone(),
                });
            }
        }
    }

    (doors, containers)
}

/// Extracts all `.lotheader` room regions intersecting the 8×8 chunk at `coord`.
///
/// Build `42.23.0` stores room geometry in cell-local `.lotheader` rectangles (`0..256` per axis),
/// while legacy/synthetic `.lotpack` records may also carry per-square `room_id` values. This
/// helper unions both sources using a per-room 64-bit chunk-square bitmask so overlapping
/// rectangles are never double-counted. Results are sorted deterministically by `(z, room_id)`.
#[must_use]
pub fn extract_chunk_rooms(
    coord: ChunkCoord,
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
) -> Vec<ExtractedRoom> {
    let local_cx = coord.x.rem_euclid(LOTPACK_CHUNKS_PER_CELL as i32);
    let local_cy = coord.y.rem_euclid(LOTPACK_CHUNKS_PER_CELL as i32);
    let chunk_x0 = local_cx.saturating_mul(CHUNK_SIZE_SQUARES);
    let chunk_y0 = local_cy.saturating_mul(CHUNK_SIZE_SQUARES);
    let chunk_x1 = chunk_x0.saturating_add(CHUNK_SIZE_SQUARES);
    let chunk_y1 = chunk_y0.saturating_add(CHUNK_SIZE_SQUARES);

    let mut masks: BTreeMap<(i8, i32), u64> = BTreeMap::new();

    for (idx, room) in header.rooms.iter().enumerate() {
        let Ok(room_id) = i32::try_from(idx) else {
            continue;
        };
        let Ok(z) = i8::try_from(room.layer) else {
            continue;
        };
        if !SquareCoord::is_valid_z(z) {
            continue;
        }
        let mut mask = 0u64;
        for rect in &room.rects {
            if rect.width <= 0 || rect.height <= 0 {
                continue;
            }
            let rx0 = rect.x;
            let ry0 = rect.y;
            let rx1 = rect.x.saturating_add(rect.width);
            let ry1 = rect.y.saturating_add(rect.height);

            let ix0 = rx0.max(chunk_x0);
            let iy0 = ry0.max(chunk_y0);
            let ix1 = rx1.min(chunk_x1);
            let iy1 = ry1.min(chunk_y1);
            if ix0 >= ix1 || iy0 >= iy1 {
                continue;
            }
            for x in ix0..ix1 {
                let lx = (x - chunk_x0) as u32;
                for y in iy0..iy1 {
                    let ly = (y - chunk_y0) as u32;
                    mask |= 1u64 << (ly * (CHUNK_SIZE_SQUARES as u32) + lx);
                }
            }
        }
        if mask != 0 {
            *masks.entry((z, room_id)).or_insert(0) |= mask;
        }
    }

    for sq in &tiles.squares {
        let Some(room_id) = sq.room_id else {
            continue;
        };
        let Ok(room_idx) = usize::try_from(room_id) else {
            continue;
        };
        if room_idx >= header.rooms.len()
            || i32::from(sq.local_x) >= CHUNK_SIZE_SQUARES
            || i32::from(sq.local_y) >= CHUNK_SIZE_SQUARES
            || !SquareCoord::is_valid_z(sq.z)
        {
            continue;
        }
        let bit = u32::from(sq.local_y) * (CHUNK_SIZE_SQUARES as u32) + u32::from(sq.local_x);
        *masks.entry((sq.z, room_id)).or_insert(0) |= 1u64 << bit;
    }

    let mut extracted = Vec::with_capacity(masks.len());
    for ((z, room_id), mask) in masks {
        let square_count = mask.count_ones() as u16;
        if square_count == 0 {
            continue;
        }
        let Some(room) = usize::try_from(room_id)
            .ok()
            .and_then(|idx| header.rooms.get(idx))
        else {
            continue;
        };
        extracted.push(ExtractedRoom {
            room_id,
            name: room.name.clone(),
            z,
            square_count,
        });
    }
    extracted
}

/// Resolves the exact 0-based `.lotheader` room index for chunk-local square `(lx, ly, z)`.
#[must_use]
pub fn room_index_for_square(
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
    lx: u8,
    ly: u8,
    z: i8,
) -> Option<i32> {
    if i32::from(lx) >= CHUNK_SIZE_SQUARES
        || i32::from(ly) >= CHUNK_SIZE_SQUARES
        || !SquareCoord::is_valid_z(z)
    {
        return None;
    }

    let cell_x = i32::from(tiles.local_cx)
        .saturating_mul(CHUNK_SIZE_SQUARES)
        .saturating_add(i32::from(lx));
    let cell_y = i32::from(tiles.local_cy)
        .saturating_mul(CHUNK_SIZE_SQUARES)
        .saturating_add(i32::from(ly));

    for (idx, room) in header.rooms.iter().enumerate() {
        if room.layer != i32::from(z) || room.name.is_empty() {
            continue;
        }
        for rect in &room.rects {
            if rect.width <= 0 || rect.height <= 0 {
                continue;
            }
            if cell_x >= rect.x
                && cell_x < rect.x.saturating_add(rect.width)
                && cell_y >= rect.y
                && cell_y < rect.y.saturating_add(rect.height)
            {
                return i32::try_from(idx).ok();
            }
        }
    }

    for sq in &tiles.squares {
        if sq.local_x == lx
            && sq.local_y == ly
            && sq.z == z
            && let Some(room_id) = sq.room_id
            && let Ok(room_idx) = usize::try_from(room_id)
            && header
                .rooms
                .get(room_idx)
                .is_some_and(|room| !room.name.is_empty())
        {
            return Some(room_id);
        }
    }

    None
}

/// Resolves the exact room name for one chunk-local square `(lx, ly, z)` inside `tiles`.
///
/// Checks Build `42.23.0` `.lotheader` room rectangles first using `(tiles.local_cx * 8 + lx,
/// tiles.local_cy * 8 + ly, z)`, then falls back to per-square `.lotpack` `room_id` metadata.
/// Returns `None` for out-of-bounds coordinates or squares outside any named room.
#[must_use]
pub fn room_name_for_square<'a>(
    header: &'a LotHeaderFull,
    tiles: &LotChunkTiles,
    lx: u8,
    ly: u8,
    z: i8,
) -> Option<&'a str> {
    let idx = usize::try_from(room_index_for_square(header, tiles, lx, ly, z)?).ok()?;
    header.rooms.get(idx).map(|room| room.name.as_str())
}

fn classify_garage_door_segment(sprite_name: &str) -> Option<u8> {
    let (prefix, index) = split_sprite_name(sprite_name)?;
    if prefix.to_ascii_lowercase().starts_with("walls_garage_") {
        let mod8 = index % 8;
        if mod8 <= 2 {
            return Some((mod8 + 1) as u8);
        }
        if mod8 <= 5 {
            return Some((mod8 - 2) as u8);
        }
    }
    None
}

/// Classifies Build 42 standard and garage door tile names, returning `Some(north)`.
///
/// Explicitly excludes door frames (`fixtures_doors_frames_*`) and unrelated `indoor`/`outdoor`
/// decorative tilesets.
#[must_use]
pub fn classify_door_sprite(sprite_name: &str) -> Option<bool> {
    let (prefix, index) = split_sprite_name(sprite_name)?;
    let low = prefix.to_ascii_lowercase();

    if low.contains("frame") {
        return None;
    }

    if low.starts_with("fixtures_doors_") || low.starts_with("d_doors_") {
        // Vanilla door sheets place west-facing closed/open pairs at even indices and
        // north-facing pairs at odd indices (verified on fixtures_doors_01_4/5/36).
        return Some((index % 2) == 1);
    }

    if low.starts_with("walls_garage_") {
        // Garage door strips group west-facing (0..=2) and north-facing (3..=5) segments per row of 8.
        let mod8 = index % 8;
        if mod8 <= 5 {
            return Some(mod8 >= 3);
        }
    }

    None
}

/// Classifies Build 42 furniture container sprites into their logical container type.
#[must_use]
pub fn classify_container_sprite(sprite_name: &str) -> Option<&'static str> {
    let (prefix, index) = split_sprite_name(sprite_name)?;
    let low = prefix.to_ascii_lowercase();

    if low.starts_with("appliances_refrigeration_")
        || low.contains("fridge")
        || low.contains("freezer")
    {
        return Some("fridge");
    }
    if low.starts_with("fixtures_counters_") || low.contains("counter") {
        return Some("counter");
    }
    if low.starts_with("furniture_shelving_") || low.contains("shelv") || low.contains("shelf") {
        return Some("shelves");
    }
    if low.starts_with("furniture_storage_01") || low.contains("cupboard") {
        return Some("cupboard");
    }
    if low.starts_with("furniture_storage_02") || low.contains("locker") {
        return Some("locker");
    }
    if low.contains("crate") || (low == "carpentry_01" && (16..=18).contains(&index)) {
        return Some("crate");
    }
    if low.starts_with("trashcontainers_") {
        return Some("bin");
    }
    if low.starts_with("appliances_cooking_") {
        return Some("stove");
    }
    if low.contains("wardrobe") || low.contains("dresser") {
        return Some("wardrobe");
    }
    if low.contains("cabinet") {
        return Some("cabinet");
    }

    None
}

fn split_sprite_name(sprite_name: &str) -> Option<(&str, u32)> {
    let (prefix, idx_str) = sprite_name.rsplit_once('_')?;
    let index = idx_str.parse::<u32>().ok()?;
    Some((prefix, index))
}

fn read_bounded_count(
    bytes: &[u8],
    cursor: &mut usize,
    max: usize,
    kind: &'static str,
) -> Result<usize, FormatError> {
    let raw = read_i32_le(bytes, cursor, kind)?;
    let count = usize::try_from(raw).map_err(|_| FormatError::LimitExceeded {
        kind,
        len: usize::MAX,
        max,
    })?;
    if count > max {
        return Err(FormatError::LimitExceeded {
            kind,
            len: count,
            max,
        });
    }
    Ok(count)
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
                kind: "lotheader line bytes",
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
            kind: "lotheader line bytes",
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

    fn build_synthetic_lotheader_full(tiles: &[&str], min_level: i32, max_level: i32) -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(&LOTHEADER_MAGIC);
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.extend_from_slice(&(tiles.len() as i32).to_le_bytes());
        for tile in tiles {
            raw.extend_from_slice(tile.as_bytes());
            raw.push(b'\n');
        }
        raw.extend_from_slice(&8i32.to_le_bytes());
        raw.extend_from_slice(&8i32.to_le_bytes());
        raw.extend_from_slice(&min_level.to_le_bytes());
        raw.extend_from_slice(&max_level.to_le_bytes());
        // 1 room ("kitchen") with 1 rect and 1 meta object
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.extend_from_slice(b"kitchen\n");
        raw.extend_from_slice(&0i32.to_le_bytes());
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.extend_from_slice(&10i32.to_le_bytes());
        raw.extend_from_slice(&20i32.to_le_bytes());
        raw.extend_from_slice(&4i32.to_le_bytes());
        raw.extend_from_slice(&5i32.to_le_bytes());
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.extend_from_slice(&7i32.to_le_bytes());
        raw.extend_from_slice(&11i32.to_le_bytes());
        raw.extend_from_slice(&21i32.to_le_bytes());
        // 1 building referencing room 0
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.extend_from_slice(&0i32.to_le_bytes());
        // 1024 zombie intensity bytes
        raw.extend(std::iter::repeat_n(3u8, LOTPACK_CHUNK_COUNT));
        raw
    }

    fn build_synthetic_lotpack(target_cx: u8, target_cy: u8, rle_words: &[i32]) -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(&LOTPACK_MAGIC);
        raw.extend_from_slice(&1i32.to_le_bytes());
        raw.extend_from_slice(&(LOTPACK_CHUNK_COUNT as i32).to_le_bytes());

        let base = (LOTPACK_HEADER_BYTES + LOTPACK_CHUNK_COUNT * LOTPACK_OFFSET_ENTRY_BYTES) as u64;
        let record_len = (rle_words.len() * 4) as u64;
        let target_slot = usize::from(target_cx) * LOTPACK_CHUNKS_PER_CELL + usize::from(target_cy);

        for slot in 0..LOTPACK_CHUNK_COUNT {
            let offset = if slot <= target_slot {
                base
            } else {
                base + record_len
            };
            raw.extend_from_slice(&offset.to_le_bytes());
        }
        for &word in rle_words {
            raw.extend_from_slice(&word.to_le_bytes());
        }
        raw
    }

    #[test]
    fn parses_full_lotheader_and_decodes_lotpack_with_doors_and_containers() {
        let tiles = [
            "floors_interior_tilesandwood_01_43",
            "fixtures_doors_frames_01_0",
            "fixtures_doors_01_5",
            "appliances_refrigeration_01_5",
            "fixtures_counters_01_159",
            "walls_garage_01_3",
            "lighting_indoor_01_0",
            "carpentry_01_16",
        ];
        let hdr_bytes = build_synthetic_lotheader_full(&tiles, -1, 1);
        let header = parse_lotheader_full(&hdr_bytes).unwrap();
        assert_eq!(header.version, 1);
        assert_eq!(header.min_level, -1);
        assert_eq!(header.max_level, 1);
        assert_eq!(header.rooms.len(), 1);
        assert_eq!(header.rooms[0].name, "kitchen");
        assert_eq!(header.rooms[0].rects.len(), 1);
        assert_eq!(header.rooms[0].meta_objects.len(), 1);
        assert_eq!(header.buildings.len(), 1);
        assert_eq!(header.buildings[0].room_ids, vec![0]);
        assert_eq!(header.zombie_intensity.len(), LOTPACK_CHUNK_COUNT);

        // Skip entire z=-1 layer (64 squares), then at (0,0,z=0) place floor + frame + north door + lighting,
        // skip 8 squares -> (1,1,z=0) place floor + fridge + counter + crate,
        // skip to z=1 (55 squares) -> (0,0,z=1) place garage door.
        let rle = [
            -1, 64, // skip z=-1
            5, 0, 0, 1, 2, 6, // (0,0,0): room=0, floor, frame, north door, lighting_indoor
            -1, 8, // skip to sq 9 => (1,1,0)
            5, 0, 0, 3, 4, 7, // (1,1,0): room=0, floor, fridge, counter, crate
            -1, 54, // skip remaining 54 squares of z=0 => sq 64+64=128 => (0,0,1)
            2, -1, 5, // (0,0,1): no room, garage door north
        ];
        let lotpack = build_synthetic_lotpack(24, 20, &rle);
        let decoded = parse_lotpack_chunk(&lotpack, &header, 24, 20).unwrap();

        assert_eq!(decoded.squares.len(), 3);
        assert_eq!(decoded.squares[0].local_x, 0);
        assert_eq!(decoded.squares[0].local_y, 0);
        assert_eq!(decoded.squares[0].z, 0);
        assert_eq!(decoded.squares[0].room_id, Some(0));

        assert_eq!(decoded.squares[1].local_x, 1);
        assert_eq!(decoded.squares[1].local_y, 1);
        assert_eq!(decoded.squares[1].z, 0);

        assert_eq!(decoded.squares[2].local_x, 0);
        assert_eq!(decoded.squares[2].local_y, 0);
        assert_eq!(decoded.squares[2].z, 1);
        assert_eq!(decoded.squares[2].room_id, None);

        // Door frame and lighting_indoor must NOT be classified as doors.
        assert_eq!(decoded.doors.len(), 2);
        assert_eq!(decoded.doors[0].square, SquareCoord { x: 0, y: 0, z: 0 });
        assert_eq!(decoded.doors[0].obj_index, 2);
        assert!(decoded.doors[0].north);
        assert_eq!(decoded.doors[0].sprite_name, "fixtures_doors_01_5");
        assert_eq!(decoded.doors[1].square, SquareCoord { x: 0, y: 0, z: 1 });
        assert_eq!(decoded.doors[1].obj_index, 0);
        assert!(decoded.doors[1].north);
        assert_eq!(decoded.doors[1].sprite_name, "walls_garage_01_3");

        assert_eq!(decoded.containers.len(), 3);
        assert_eq!(decoded.containers[0].container_type, "fridge");
        assert_eq!(decoded.containers[0].obj_index, 1);
        assert_eq!(decoded.containers[0].index, 1);
        assert_eq!(decoded.containers[1].container_type, "counter");
        assert_eq!(decoded.containers[1].obj_index, 2);
        assert_eq!(decoded.containers[1].index, 2);
        assert_eq!(decoded.containers[2].container_type, "crate");
        assert_eq!(decoded.containers[2].obj_index, 3);
        assert_eq!(decoded.containers[2].index, 3);

        // Verify global projection for chunk (1336, 1172)
        let (global_doors, global_containers) =
            extract_chunk_features(ChunkCoord { x: 1336, y: 1172 }, &header, &decoded);
        assert_eq!(
            global_doors[0].square,
            SquareCoord {
                x: 1336 * 8,
                y: 1172 * 8,
                z: 0,
            }
        );
        assert_eq!(
            global_containers[0].square,
            SquareCoord {
                x: 1336 * 8 + 1,
                y: 1172 * 8 + 1,
                z: 0,
            }
        );
    }

    #[test]
    fn rejects_malformed_lotpack_offsets_and_tile_indices() {
        let hdr_bytes = build_synthetic_lotheader_full(&["blends_street_01_101"], 0, 0);
        let header = parse_lotheader_full(&hdr_bytes).unwrap();

        // Out-of-range tile index
        let bad_tile_pack = build_synthetic_lotpack(0, 0, &[2, -1, 99]);
        assert!(matches!(
            parse_lotpack_chunk(&bad_tile_pack, &header, 0, 0),
            Err(FormatError::InvalidLayout {
                context: "lotpack",
                ..
            })
        ));

        // Out-of-range skip
        let bad_skip_pack = build_synthetic_lotpack(0, 0, &[-1, 65]);
        assert!(matches!(
            parse_lotpack_chunk(&bad_skip_pack, &header, 0, 0),
            Err(FormatError::InvalidLayout {
                context: "lotpack",
                ..
            })
        ));

        // Corrupt offset table entry beyond EOF
        let mut bad_offset_pack = build_synthetic_lotpack(0, 0, &[]);
        bad_offset_pack[12..20].copy_from_slice(&(u64::MAX).to_le_bytes());
        assert!(matches!(
            parse_lotpack_chunk(&bad_offset_pack, &header, 0, 0),
            Err(FormatError::InvalidLayout {
                context: "lotpack",
                ..
            })
        ));

        // Out-of-bounds local chunk coords
        let empty_pack = build_synthetic_lotpack(0, 0, &[]);
        assert!(matches!(
            parse_lotpack_chunk(&empty_pack, &header, 32, 0),
            Err(FormatError::InvalidLayout {
                context: "lotpack",
                ..
            })
        ));
    }

    #[test]
    fn extracts_rooms_from_header_rects_and_square_room_ids_without_double_counting() {
        let mut header = LotHeaderFull {
            magic: LOTHEADER_MAGIC,
            version: 1,
            min_level: 0,
            max_level: 1,
            width: 8,
            height: 8,
            tile_names: vec!["floors_interior_tilesandwood_01_43".to_owned()],
            rooms: vec![
                // Chunk (1, 2) covers cell-local x=8..16, y=16..24.
                // Two overlapping rects: [6..12) x [16..20) -> 4x4=16 squares inside chunk,
                // and [10..14) x [16..18) -> overlaps [10..12) x [16..18) (4 squares) + adds [12..14) x [16..18) (4 squares) = 20 total.
                LotRoom {
                    name: "kitchen".to_owned(),
                    layer: 0,
                    rects: vec![
                        LotRoomRect {
                            x: 6,
                            y: 16,
                            width: 6,
                            height: 4,
                        },
                        LotRoomRect {
                            x: 10,
                            y: 16,
                            width: 4,
                            height: 2,
                        },
                    ],
                    meta_objects: Vec::new(),
                },
                // Second floor room completely inside chunk (1, 2): 3x2 = 6 squares.
                LotRoom {
                    name: "bedroom".to_owned(),
                    layer: 1,
                    rects: vec![LotRoomRect {
                        x: 8,
                        y: 16,
                        width: 3,
                        height: 2,
                    }],
                    meta_objects: Vec::new(),
                },
                // Room completely outside chunk (1, 2).
                LotRoom {
                    name: "garage".to_owned(),
                    layer: 0,
                    rects: vec![LotRoomRect {
                        x: 100,
                        y: 100,
                        width: 5,
                        height: 5,
                    }],
                    meta_objects: Vec::new(),
                },
            ],
            buildings: Vec::new(),
            zombie_intensity: Vec::new(),
        };

        // Square (0, 0, z=0) is already covered by kitchen rect -> must not double count.
        // Square (7, 7, z=0) explicitly tagged as room 2 ("garage") -> adds 1 square for room 2.
        let tiles = LotChunkTiles {
            local_cx: 1,
            local_cy: 2,
            squares: vec![
                LotSquareTiles {
                    local_x: 0,
                    local_y: 0,
                    z: 0,
                    room_id: Some(0),
                    tile_indices: vec![0],
                },
                LotSquareTiles {
                    local_x: 7,
                    local_y: 7,
                    z: 0,
                    room_id: Some(2),
                    tile_indices: vec![0],
                },
            ],
            doors: Vec::new(),
            containers: Vec::new(),
        };

        let rooms = extract_chunk_rooms(ChunkCoord { x: 33, y: 34 }, &header, &tiles);
        assert_eq!(
            rooms,
            vec![
                ExtractedRoom {
                    room_id: 0,
                    name: "kitchen".to_owned(),
                    z: 0,
                    square_count: 20,
                },
                ExtractedRoom {
                    room_id: 2,
                    name: "garage".to_owned(),
                    z: 0,
                    square_count: 1,
                },
                ExtractedRoom {
                    room_id: 1,
                    name: "bedroom".to_owned(),
                    z: 1,
                    square_count: 6,
                },
            ]
        );

        // Unmatched chunk with no per-square room IDs returns empty vec cleanly.
        header.rooms.truncate(1);
        let empty_tiles = LotChunkTiles {
            local_cx: 10,
            local_cy: 10,
            squares: Vec::new(),
            doors: Vec::new(),
            containers: Vec::new(),
        };
        assert!(extract_chunk_rooms(ChunkCoord { x: 10, y: 10 }, &header, &empty_tiles).is_empty());
    }

    #[test]
    fn room_name_for_square_distinguishes_exact_rooms_and_levels_within_one_chunk() {
        let header = LotHeaderFull {
            magic: LOTHEADER_MAGIC,
            version: 1,
            width: 8,
            height: 8,
            min_level: 0,
            max_level: 1,
            tile_names: vec!["floors_interior_tilesandwood_01_0".to_owned()],
            rooms: vec![
                LotRoom {
                    name: "livingroom".to_owned(),
                    layer: 0,
                    rects: vec![LotRoomRect {
                        x: 8,
                        y: 16,
                        width: 4,
                        height: 8,
                    }],
                    meta_objects: Vec::new(),
                },
                LotRoom {
                    name: "kitchen".to_owned(),
                    layer: 0,
                    rects: vec![LotRoomRect {
                        x: 12,
                        y: 16,
                        width: 4,
                        height: 4,
                    }],
                    meta_objects: Vec::new(),
                },
                LotRoom {
                    name: "bedroom".to_owned(),
                    layer: 1,
                    rects: vec![LotRoomRect {
                        x: 12,
                        y: 16,
                        width: 4,
                        height: 4,
                    }],
                    meta_objects: Vec::new(),
                },
                LotRoom {
                    name: "garage".to_owned(),
                    layer: 0,
                    rects: Vec::new(),
                    meta_objects: Vec::new(),
                },
            ],
            buildings: Vec::new(),
            zombie_intensity: Vec::new(),
        };
        let tiles = LotChunkTiles {
            local_cx: 1,
            local_cy: 2,
            squares: vec![LotSquareTiles {
                local_x: 7,
                local_y: 7,
                z: 0,
                room_id: Some(3),
                tile_indices: vec![0],
            }],
            doors: Vec::new(),
            containers: Vec::new(),
        };

        assert_eq!(
            room_name_for_square(&header, &tiles, 0, 0, 0),
            Some("livingroom")
        );
        assert_eq!(
            room_name_for_square(&header, &tiles, 4, 0, 0),
            Some("kitchen")
        );
        assert_eq!(
            room_name_for_square(&header, &tiles, 4, 0, 1),
            Some("bedroom")
        );
        assert_eq!(
            room_name_for_square(&header, &tiles, 7, 7, 0),
            Some("garage")
        );
        assert_eq!(room_name_for_square(&header, &tiles, 5, 5, 0), None);
        assert_eq!(room_name_for_square(&header, &tiles, 8, 0, 0), None);
        assert_eq!(room_name_for_square(&header, &tiles, 0, 0, 32), None);
    }

    #[test]
    fn chunk_zombie_intensity_uses_x_major_index_and_bounds_checks() {
        let mut grid = vec![0u8; LOTPACK_CHUNK_COUNT];
        grid[3 * 32 + 7] = 180;
        grid[7 * 32 + 3] = 42;

        let header = LotHeaderFull {
            magic: LOTHEADER_MAGIC,
            version: 1,
            min_level: 0,
            max_level: 0,
            width: 8,
            height: 8,
            tile_names: Vec::new(),
            rooms: Vec::new(),
            buildings: Vec::new(),
            zombie_intensity: grid,
        };
        assert_eq!(header.chunk_zombie_intensity(3, 7), 180);
        assert_eq!(header.chunk_zombie_intensity(7, 3), 42);
        assert_eq!(header.chunk_zombie_intensity(0, 0), 0);
        assert_eq!(header.chunk_zombie_intensity(32, 0), 0);
        assert_eq!(header.chunk_zombie_intensity(0, 32), 0);

        let empty_header = LotHeaderFull {
            zombie_intensity: Vec::new(),
            ..header
        };
        assert_eq!(empty_header.chunk_zombie_intensity(3, 7), 0);
    }

    #[test]
    fn is_outdoor_walkable_rejects_rooms_walls_trees_water_and_missing_floors() {
        let mut tiles_blob = Vec::new();
        tiles_blob.extend_from_slice(&crate::tiles::TILES_MAGIC);
        tiles_blob.extend_from_slice(&1i32.to_le_bytes());
        tiles_blob.extend_from_slice(&5i32.to_le_bytes());
        type TestTileProps<'a> = &'a [(&'a str, &'a str)];
        type TestSheet<'a> = (&'a str, i32, &'a [TestTileProps<'a>]);
        let sheets: &[TestSheet<'_>] = &[
            ("blends_street_01", 1, &[&[("solidfloor", "")]]),
            ("walls_exterior_01", 2, &[&[("WallN", "")]]),
            ("e_maple_1", 3, &[&[("tree", "4")]]),
            (
                "blends_natural_02",
                4,
                &[&[("solidfloor", ""), ("water", "")]],
            ),
            ("overlay_grime_floor_01", 5, &[&[("FloorOverlay", "")]]),
        ];
        for &(name, sheet_id, tiles) in sheets {
            tiles_blob.extend_from_slice(name.as_bytes());
            tiles_blob.push(b'\n');
            tiles_blob.extend_from_slice(format!("{name}.png\n").as_bytes());
            tiles_blob.extend_from_slice(&1i32.to_le_bytes());
            tiles_blob.extend_from_slice(&1i32.to_le_bytes());
            tiles_blob.extend_from_slice(&sheet_id.to_le_bytes());
            tiles_blob.extend_from_slice(&(tiles.len() as i32).to_le_bytes());
            for props in tiles {
                tiles_blob.extend_from_slice(&(props.len() as i32).to_le_bytes());
                for &(k, v) in *props {
                    tiles_blob.extend_from_slice(k.as_bytes());
                    tiles_blob.push(b'\n');
                    tiles_blob.extend_from_slice(v.as_bytes());
                    tiles_blob.push(b'\n');
                }
            }
        }
        let defs = TileDefinitions::parse_tiles_bytes(&tiles_blob).unwrap();

        let header = LotHeaderFull {
            magic: LOTHEADER_MAGIC,
            version: 1,
            min_level: 0,
            max_level: 0,
            width: 8,
            height: 8,
            tile_names: vec![
                "blends_street_01_0".to_owned(),
                "walls_exterior_01_0".to_owned(),
                "e_maple_1_0".to_owned(),
                "blends_natural_02_0".to_owned(),
                "overlay_grime_floor_01_0".to_owned(),
            ],
            rooms: vec![LotRoom {
                name: "kitchen".to_owned(),
                layer: 0,
                rects: vec![LotRoomRect {
                    x: 4,
                    y: 4,
                    width: 2,
                    height: 2,
                }],
                meta_objects: Vec::new(),
            }],
            buildings: Vec::new(),
            zombie_intensity: Vec::new(),
        };

        let chunk = LotChunkTiles {
            local_cx: 0,
            local_cy: 0,
            squares: vec![
                // (0,0): outdoor solid floor + non-blocking grime overlay -> walkable
                LotSquareTiles {
                    local_x: 0,
                    local_y: 0,
                    z: 0,
                    room_id: None,
                    tile_indices: vec![0, 4],
                },
                // (1,0): floor + wall -> blocked
                LotSquareTiles {
                    local_x: 1,
                    local_y: 0,
                    z: 0,
                    room_id: None,
                    tile_indices: vec![0, 1],
                },
                // (2,0): floor + tree -> blocked
                LotSquareTiles {
                    local_x: 2,
                    local_y: 0,
                    z: 0,
                    room_id: None,
                    tile_indices: vec![0, 2],
                },
                // (3,0): water tile -> blocked
                LotSquareTiles {
                    local_x: 3,
                    local_y: 0,
                    z: 0,
                    room_id: None,
                    tile_indices: vec![3],
                },
                // (4,4): indoor room floor -> blocked (not outdoor)
                LotSquareTiles {
                    local_x: 4,
                    local_y: 4,
                    z: 0,
                    room_id: Some(0),
                    tile_indices: vec![0],
                },
                // (5,0): overlay only without solidfloor -> blocked
                LotSquareTiles {
                    local_x: 5,
                    local_y: 0,
                    z: 0,
                    room_id: None,
                    tile_indices: vec![4],
                },
            ],
            doors: Vec::new(),
            containers: Vec::new(),
        };

        assert!(chunk.is_outdoor_walkable(&header, &defs, 0, 0, 0));
        assert!(!chunk.is_outdoor_walkable(&header, &defs, 1, 0, 0));
        assert!(!chunk.is_outdoor_walkable(&header, &defs, 2, 0, 0));
        assert!(!chunk.is_outdoor_walkable(&header, &defs, 3, 0, 0));
        assert!(!chunk.is_outdoor_walkable(&header, &defs, 4, 4, 0));
        assert!(!chunk.is_outdoor_walkable(&header, &defs, 5, 0, 0));
        assert!(!chunk.is_outdoor_walkable(&header, &defs, 7, 7, 0));
        assert!(!chunk.is_outdoor_walkable(&header, &defs, 8, 0, 0));
    }
}
