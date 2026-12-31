//! Build `42.23.0` (`WorldVersion 253`) `IsoChunk` synthesizer, verifier, and bounded `NativeMapLoader`.

mod biome;
mod forest;
mod loader;
mod synth;
mod verify;

#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};

use barricade_core::{CHUNK_SIZE_SQUARES, CHUNKS_PER_CELL, CellCoord, ChunkCoord, SquareCoord};

use crate::binary::{read_i32_be, read_i64_be, read_u8, read_u16_be, read_u64_be};
use crate::error::FormatError;
use crate::lotpack::{
    ExtractedRoom, LotChunkTiles, LotHeaderFull, extract_chunk_features, extract_chunk_rooms,
    room_name_for_square as lotpack_room_name_for_square,
};
use crate::map::{MAX_CHUNK_BIN_BYTES, parse_chunk_bin_header, save_chunk_path};
use crate::tiles::TileDefinitions;
use crate::zlib::crc32_ieee;

use loader::{
    CellCacheEntry, build_chunk_square_rooms, ensure_cell_cached, load_cached_chunk_tiles,
    read_bounded_file_optional, resolve_map_dir,
};
pub use synth::SynthesizedChunk;
use synth::{
    ExtractedChunkObjects, ISO_SQUARE_BIT_SECONDARY, OUTER_HEADER_LEN, SerializedObjectKind,
    SerializedSquareObject, WORLD_VERSION_V253, build_chunk_columns, encode_iso_chunk_v253,
};
#[cfg(test)]
use synth::{
    ISO_CLASS_TREE, ISO_OBJ_FLAG_NORMAL, ISO_SQUARE_BIT_1_OBJ, ISO_SQUARE_BIT_3_OBJ,
    ISO_SQUARE_BIT_HAVE_ROOF,
};
use verify::{
    VerifiedObjectCounts, verify_chunk_footer_v253, verify_chunk_header_v253,
    verify_iso_object_v253, verify_square_erosion, verify_square_secondary_v253,
};

/// Project Zomboid Build `42.23.0` world serialization version (`0x000000FD`).
pub const WORLD_VERSION_42_23: i32 = WORLD_VERSION_V253;

/// Fixed 17-byte outer header length of a Build `42.23.0` `IsoChunk` payload:
/// `flags: u8 (0x00)` + `world_version: i32 BE (253)` + `total_len: i32 BE` + `crc32: i64 BE`.
pub const ISO_CHUNK_OUTER_HEADER_LEN: usize = OUTER_HEADER_LEN;

/// Default maximum number of decoded cells held in `NativeMapLoader`'s LRU cache.
pub const DEFAULT_CELL_CACHE_CAPACITY: usize = 16;

/// Structural verification statistics returned by [`verify_iso_chunk_42_23`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChunkVerifyStats {
    pub world_version: i32,
    pub total_len: usize,
    pub checksum: i64,
    pub min_level: i32,
    pub max_level: i32,
    pub populated_squares: usize,
    pub total_objects: usize,
    pub door_count: usize,
    pub window_count: usize,
    pub stove_count: usize,
    pub light_switch_count: usize,
    pub container_count: usize,
    pub tree_count: usize,
    pub trailer_len: usize,
}

/// Resolves a Build `42.23.0` tile sprite name (e.g., `"blends_street_01_101"`) to a numeric
/// `IsoSprite` ID (`i32 BE`) for `IsoChunk` object serialization.
///
/// Known Build `42.23.0` tileset base offsets verified against live `42.23.0` chunks are mapped
/// directly; unknown or synthetic sprite names receive a deterministic positive fallback ID so
/// serialization never fails or collides with `-1`. For exact 100% vanilla resolution across all
/// tilesets, pass [`TileDefinitions`] to [`synthesize_chunk_42_23_with_tiles`] or
/// [`NativeMapLoader::with_tile_defs`].
#[must_use]
pub fn resolve_sprite_id(sprite_name: &str) -> i32 {
    let (prefix, tile_index) = match sprite_name.rsplit_once('_') {
        Some((p, idx)) => match idx.parse::<u32>() {
            Ok(n) => (p, n),
            Err(_) => (sprite_name, 0),
        },
        None => (sprite_name, 0),
    };

    if let Some(base) = known_tileset_base_id(prefix) {
        return base.saturating_add((tile_index & 0x3FF) as i32);
    }

    // Deterministic clean-room fallback in high tileset range (0x10_0000..0x3F_FC00).
    let mut hash = 2_166_136_261u32;
    for &b in prefix.as_bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16_777_619);
    }
    let sheet = 1024 + (hash % 3072);
    ((sheet << 10) | (tile_index & 0x3FF)) as i32
}

fn known_tileset_base_id(prefix: &str) -> Option<i32> {
    match prefix {
        "appliances_refrigeration_01" => Some(0x0000_0800),
        "carpentry_01" => Some(0x0000_1400),
        "fixtures_counters_01" => Some(0x0000_2800),
        "fixtures_doors_01" => Some(0x0000_2C00),
        "fixtures_doors_frames_01" => Some(0x0000_3000),
        "floors_exterior_street_01" => Some(0x0000_5400),
        "floors_exterior_tilesandstone_01" => Some(0x0000_5800),
        "floors_interior_tilesandwood_01" => Some(0x0000_6000),
        "floors_rugs_01" => Some(0x0000_6400),
        "overlay_grime_floor_01" => Some(0x0000_E800),
        "walls_interior_house_01" => Some(0x0001_5000),
        "walls_interior_detailing_01" => Some(0x0001_C800),
        "blends_natural_01" => Some(0x0001_F000),
        "blends_street_01" => Some(0x0001_F400),
        _ => None,
    }
}

/// Synthesizes a valid Build `42.23.0` (`WorldVersion 253`) flat 8×8 chunk at `z = 0` covered with
/// `floor_sprite`.
pub fn build_flat_chunk_42_23(
    coord: ChunkCoord,
    floor_sprite: &str,
) -> Result<SynthesizedChunk, FormatError> {
    if floor_sprite.is_empty() {
        return Err(FormatError::InvalidLayout {
            context: "flat chunk",
            message: "floor sprite name must not be empty".to_owned(),
        });
    }

    let sprite_id = resolve_sprite_id(floor_sprite);
    let mut columns: [[BTreeMap<i8, Vec<SerializedSquareObject>>; 8]; 8] =
        std::array::from_fn(|_| std::array::from_fn(|_| BTreeMap::new()));
    for col in &mut columns {
        for cell in col {
            cell.insert(
                0,
                vec![SerializedSquareObject {
                    sprite_id,
                    sprite_name: floor_sprite.to_owned(),
                    kind: SerializedObjectKind::Static,
                    attachments: Vec::new(),
                    containers: Vec::new(),
                    is_solid_floor: true,
                    is_block_rain: false,
                    is_diamond_floor: false,
                    is_countertop_attach: false,
                    wall_edges: 0,
                }],
            );
        }
    }

    let mut square_object_counts = HashMap::new();
    let base_x = coord.x.saturating_mul(CHUNK_SIZE_SQUARES);
    let base_y = coord.y.saturating_mul(CHUNK_SIZE_SQUARES);
    for lx in 0..8 {
        for ly in 0..8 {
            square_object_counts.insert(
                SquareCoord {
                    x: base_x.saturating_add(lx),
                    y: base_y.saturating_add(ly),
                    z: 0,
                },
                1,
            );
        }
    }

    encode_iso_chunk_v253(
        coord,
        0,
        0,
        &columns,
        ExtractedChunkObjects {
            doors: Vec::new(),
            containers: Vec::new(),
            windows: Vec::new(),
            stoves: Vec::new(),
            light_switches: Vec::new(),
            square_object_counts,
        },
    )
}

/// Synthesizes a Build `42.23.0` (`WorldVersion 253`) `IsoChunk` payload from decoded `.lotpack`
/// tile stacks using fallback sprite resolution and static `IsoObject` records.
///
/// For authentic vanilla `sprite_id`s and interactive `IsoDoor`, `IsoWindow`, and `ItemContainer`
/// serialization, use [`synthesize_chunk_42_23_with_tiles`].
pub fn synthesize_chunk_42_23(
    coord: ChunkCoord,
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
) -> Result<SynthesizedChunk, FormatError> {
    synthesize_chunk_42_23_with_tiles(coord, header, tiles, None)
}

/// Synthesizes a Build `42.23.0` (`WorldVersion 253`) `IsoChunk` payload from decoded `.lotpack`
/// tile stacks, optionally resolving exact vanilla `sprite_id`s, overlay attachments, and
/// interactive `IsoDoor`, `IsoWindow`, `IsoTree`, and `IsoObject` + `ItemContainer` records from
/// `tile_defs`.
pub fn synthesize_chunk_42_23_with_tiles(
    coord: ChunkCoord,
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
    tile_defs: Option<&TileDefinitions>,
) -> Result<SynthesizedChunk, FormatError> {
    let (columns, min_level, max_level, mut extracted) =
        build_chunk_columns(coord, header, tiles, tile_defs, resolve_sprite_id)?;

    if tile_defs.is_none() {
        let (fallback_doors, fallback_containers) = extract_chunk_features(coord, header, tiles);
        extracted.doors = fallback_doors;
        extracted.containers = fallback_containers;
    }

    encode_iso_chunk_v253(coord, min_level, max_level, &columns, extracted)
}

/// Validates and walks a Build `42.23.0` (`WorldVersion 253`) `IsoChunk` binary payload from byte
/// `0` through the trailing `IsoChunk` footer.
///
/// Checks outer 17-byte framing (`world_version == 253`, exact `total_len`, IEEE CRC-32 over
/// `raw[17..]`), 19+ byte chunk header, all 64 columns, 64-bit Z-masks, square erosion & bitheader
/// framing, serialized `IsoObject` / `IsoDoor` / `IsoWindow` / `IsoTree` / `ItemContainer` /
/// `GameEntity` / `IsoCurtain` / `IsoStove` / `IsoWindowFrame` / `IsoLightSwitch` records, and the
/// exact trailing `IsoChunk` footer.
pub fn verify_iso_chunk_42_23(raw: &[u8]) -> Result<ChunkVerifyStats, FormatError> {
    if raw.len() > MAX_CHUNK_BIN_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "iso chunk bytes",
            len: raw.len(),
            max: MAX_CHUNK_BIN_BYTES,
        });
    }

    let mut cursor = 0usize;
    let debug_save = read_u8(raw, &mut cursor, "iso chunk debug flag")?;
    if debug_save != 0x00 {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!("unsupported debug save flag 0x{debug_save:02x}"),
        });
    }
    let world_version = read_i32_be(raw, &mut cursor, "iso chunk world_version")?;
    if world_version != WORLD_VERSION_42_23 {
        return Err(FormatError::UnsupportedVersion {
            format: "iso chunk",
            version: world_version,
        });
    }
    let total_len_raw = read_i32_be(raw, &mut cursor, "iso chunk total_len")?;
    let total_len = usize::try_from(total_len_raw).map_err(|_| FormatError::InvalidLayout {
        context: "iso chunk",
        message: format!("negative total_len {total_len_raw}"),
    })?;
    if total_len != raw.len() {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!(
                "declared total_len {total_len} does not match buffer len {}",
                raw.len()
            ),
        });
    }

    let checksum = read_i64_be(raw, &mut cursor, "iso chunk crc32")?;
    let body = raw
        .get(ISO_CHUNK_OUTER_HEADER_LEN..)
        .ok_or(FormatError::UnexpectedEof {
            context: "iso chunk body",
            needed: ISO_CHUNK_OUTER_HEADER_LEN,
            remaining: raw.len(),
        })?;
    let computed_crc = i64::from(crc32_ieee(body));
    if checksum != computed_crc {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!(
                "crc32 mismatch: declared 0x{checksum:08x}, computed 0x{computed_crc:08x}"
            ),
        });
    }

    let (min_level, max_level) = verify_chunk_header_v253(raw, &mut cursor)?;

    let mut stats = ChunkVerifyStats {
        world_version,
        total_len,
        checksum,
        min_level,
        max_level,
        ..ChunkVerifyStats::default()
    };
    let mut obj_counts = VerifiedObjectCounts::default();

    // 64 square columns (8x8, X-major, Y-minor).
    for _col in 0..64 {
        let z_mask = read_u64_be(raw, &mut cursor, "column z_mask")?;
        for bit in 0..64u32 {
            if (z_mask & (1u64 << bit)) == 0 {
                continue;
            }
            let z = (bit as i32) - 32;
            if z < min_level || z > max_level {
                return Err(FormatError::InvalidLayout {
                    context: "iso chunk column",
                    message: format!("z_mask bit for z={z} outside [{min_level}, {max_level}]"),
                });
            }
            stats.populated_squares += 1;
            verify_square_erosion(raw, &mut cursor)?;

            let sq_bh = read_u8(raw, &mut cursor, "square bitheader")?;
            if (sq_bh & 0x80) != 0 {
                return Err(FormatError::InvalidLayout {
                    context: "iso square",
                    message: format!("unsupported square bitheader 0x{sq_bh:02x}"),
                });
            }
            let obj_count: usize = match sq_bh & 0x0F {
                0x00 => 0,
                0x01 => 1,
                0x03 => 2,
                0x05 => 3,
                0x09 => usize::from(read_u16_be(raw, &mut cursor, "square object count")?),
                other => {
                    return Err(FormatError::InvalidLayout {
                        context: "iso square",
                        message: format!("unsupported square bitheader low nibble 0x{other:x}"),
                    });
                }
            };

            for _ in 0..obj_count {
                stats.total_objects += 1;
                verify_iso_object_v253(raw, &mut cursor, &mut obj_counts)?;
            }

            if (sq_bh & ISO_SQUARE_BIT_SECONDARY) != 0 {
                verify_square_secondary_v253(raw, &mut cursor)?;
            }

            let visibility = read_u8(raw, &mut cursor, "square visibility")?;
            if visibility > 0x0F {
                return Err(FormatError::InvalidLayout {
                    context: "iso square",
                    message: format!("unsupported square visibility 0x{visibility:02x}"),
                });
            }
        }
    }

    stats.door_count = obj_counts.door_count;
    stats.window_count = obj_counts.window_count;
    stats.stove_count = obj_counts.stove_count;
    stats.light_switch_count = obj_counts.light_switch_count;
    stats.container_count = obj_counts.container_count;
    stats.tree_count = obj_counts.tree_count;
    stats.trailer_len = verify_chunk_footer_v253(raw, &mut cursor)?;
    Ok(stats)
}

/// Bounded-memory native Build `42.23.0` map cell loader and chunk synthesizer.
///
/// Caches up to `max_cached_cells` (default `16`) parsed `.lotheader`/`.lotpack` cell pairs in an
/// LRU queue so loading a 13×13 (169-chunk) spawn neighborhood reads each cell from disk once.
/// When configured with [`TileDefinitions`] (via [`Self::with_tile_defs`] or
/// [`Self::from_game_dir`]), synthesizes exact vanilla `sprite_id`s and interactive `IsoDoor`,
/// `IsoWindow`, `IsoTree`, and `ItemContainer` records.
pub struct NativeMapLoader {
    map_dir: PathBuf,
    max_cached_cells: usize,
    cache: VecDeque<(CellCoord, CellCacheEntry)>,
    tile_defs: Option<TileDefinitions>,
    worldgen_seed: i32,
}

impl NativeMapLoader {
    /// Creates a `NativeMapLoader` rooted at `map_dir` (e.g. `.../media/maps/Muldraugh, KY`) with
    /// the default bounded cache capacity (`16` cells).
    #[must_use]
    pub fn new(map_dir: PathBuf) -> Self {
        Self::with_cache_capacity(map_dir, DEFAULT_CELL_CACHE_CAPACITY)
    }

    /// Creates a `NativeMapLoader` with an explicit cell cache capacity (clamped to at least `1`).
    #[must_use]
    pub fn with_cache_capacity(map_dir: PathBuf, max_cached_cells: usize) -> Self {
        let cap = max_cached_cells.max(1);
        Self {
            map_dir,
            max_cached_cells: cap,
            cache: VecDeque::with_capacity(cap),
            tile_defs: None,
            worldgen_seed: 0,
        }
    }

    /// Attaches parsed [`TileDefinitions`] to enable exact vanilla `sprite_id` resolution and
    /// interactive `IsoDoor` / `IsoWindow` / `ItemContainer` chunk synthesis.
    #[must_use]
    pub fn with_tile_defs(mut self, tile_defs: TileDefinitions) -> Self {
        self.tile_defs = Some(tile_defs);
        self
    }

    /// Returns a reference to the loaded [`TileDefinitions`], if attached.
    #[must_use]
    pub fn tile_defs(&self) -> Option<&TileDefinitions> {
        self.tile_defs.as_ref()
    }

    /// Loads all vanilla Build `42.23.0` `.tiles` definitions under `game_dir` and binds this
    /// loader to `<game_dir>/media/maps/<map_name>` (or `<game_dir>/maps/<map_name>` if `media/`
    /// was passed directly).
    pub fn from_game_dir(game_dir: &Path, map_name: &str) -> Result<Self, FormatError> {
        let map_dir = resolve_map_dir(game_dir, map_name)?;
        let tile_defs = TileDefinitions::load_from_game_dir(game_dir)?;
        Ok(Self::new(map_dir).with_tile_defs(tile_defs))
    }

    /// Returns the number of cells currently held in the bounded cache.
    #[must_use]
    pub fn cached_cells(&self) -> usize {
        self.cache.len()
    }

    /// Returns the `.lotheader` zombie population intensity byte (`0..=255`) for `coord`, or
    /// `Ok(None)` if the enclosing cell files do not exist.
    pub fn chunk_zombie_intensity(&mut self, coord: ChunkCoord) -> Result<Option<u8>, FormatError> {
        let cell = coord.cell_coord();
        ensure_cell_cached(&self.map_dir, self.max_cached_cells, &mut self.cache, cell)?;
        let Some((_, entry)) = self.cache.back() else {
            return Err(FormatError::InvalidLayout {
                context: "cell cache",
                message: "cache unexpectedly empty after load".to_owned(),
            });
        };
        let CellCacheEntry::Loaded(loaded) = entry else {
            return Ok(None);
        };
        let local_cx = coord.x.rem_euclid(CHUNKS_PER_CELL) as u8;
        let local_cy = coord.y.rem_euclid(CHUNKS_PER_CELL) as u8;
        Ok(Some(
            loaded.header.chunk_zombie_intensity(local_cx, local_cy),
        ))
    }

    /// Loads and synthesizes the Build `42.23.0` chunk at `coord`, returning `Ok(None)` cleanly if
    /// the corresponding `.lotheader`/`.lotpack` cell files do not exist.
    pub fn load_chunk(
        &mut self,
        coord: ChunkCoord,
    ) -> Result<Option<SynthesizedChunk>, FormatError> {
        self.with_chunk_tiles(coord, |tiles, header, defs| {
            synthesize_chunk_42_23_with_tiles(coord, header, tiles, defs)
        })?
        .transpose()
    }

    /// Read tile stacks with the same forest placements used for streamed chunks.
    pub fn with_chunk_tiles<T>(
        &mut self,
        coord: ChunkCoord,
        visit: impl FnOnce(&LotChunkTiles, &LotHeaderFull, Option<&TileDefinitions>) -> T,
    ) -> Result<Option<T>, FormatError> {
        let Some((loaded, mut tiles, _, _)) =
            load_cached_chunk_tiles(&self.map_dir, self.max_cached_cells, &mut self.cache, coord)?
        else {
            return Ok(None);
        };
        if let (Some(forest), Some(defs)) = (&mut loaded.forest, &self.tile_defs) {
            forest.apply(
                &mut tiles,
                &loaded.header,
                coord,
                defs,
                self.worldgen_seed,
                |x, y| {
                    crate::lotpack::parse_lotpack_chunk_indexed(
                        &loaded.lotpack_bytes,
                        &loaded.index,
                        &loaded.header,
                        x,
                        y,
                    )
                },
            )?;
            return Ok(Some(forest.with_names(&mut loaded.header, |header| {
                visit(&tiles, header, Some(defs))
            })));
        }
        Ok(Some(visit(&tiles, &loaded.header, self.tile_defs.as_ref())))
    }

    /// Extracts room metadata (`room_id`, name, `z`, `square_count`) intersecting the Build
    /// `42.23.0` chunk at `coord`, returning `Ok(None)` cleanly if the corresponding
    /// `.lotheader`/`.lotpack` cell files do not exist.
    pub fn load_chunk_rooms(
        &mut self,
        coord: ChunkCoord,
    ) -> Result<Option<Vec<ExtractedRoom>>, FormatError> {
        let Some((loaded, tiles, _, _)) =
            load_cached_chunk_tiles(&self.map_dir, self.max_cached_cells, &mut self.cache, coord)?
        else {
            return Ok(None);
        };
        Ok(Some(extract_chunk_rooms(coord, &loaded.header, &tiles)))
    }

    /// Resolves the exact room name at global `square`, returning `Ok(None)` if the cell does
    /// not exist, `square.z` is out of range, or the square is outside any named room.
    pub fn room_name_for_square(
        &mut self,
        square: SquareCoord,
    ) -> Result<Option<String>, FormatError> {
        if !SquareCoord::is_valid_z(square.z) {
            return Ok(None);
        }
        let coord = square.chunk_coord();
        let Some((loaded, tiles, _, _)) =
            load_cached_chunk_tiles(&self.map_dir, self.max_cached_cells, &mut self.cache, coord)?
        else {
            return Ok(None);
        };
        let lx = square.x.rem_euclid(CHUNK_SIZE_SQUARES) as u8;
        let ly = square.y.rem_euclid(CHUNK_SIZE_SQUARES) as u8;
        Ok(
            lotpack_room_name_for_square(&loaded.header, &tiles, lx, ly, square.z)
                .map(str::to_owned),
        )
    }

    /// Builds a per-square room map for every square inside `coord` belonging to a named room.
    pub fn load_chunk_square_rooms(
        &mut self,
        coord: ChunkCoord,
    ) -> Result<Option<HashMap<SquareCoord, String>>, FormatError> {
        let Some((loaded, tiles, local_cx, local_cy)) =
            load_cached_chunk_tiles(&self.map_dir, self.max_cached_cells, &mut self.cache, coord)?
        else {
            return Ok(None);
        };
        Ok(Some(build_chunk_square_rooms(
            coord,
            &loaded.header,
            &tiles,
            local_cx,
            local_cy,
        )))
    }

    /// Loads a raw Build `42.23.0` saved chunk blob from `save_dir/map/<x>/<y>.bin`, validating
    /// its header and length bounds. Returns `Ok(None)` if the file does not exist.
    pub fn load_save_chunk_blob(
        save_dir: &Path,
        coord: ChunkCoord,
    ) -> Result<Option<Vec<u8>>, FormatError> {
        let path = save_chunk_path(save_dir, coord);
        let Some(raw) = read_bounded_file_optional(&path, MAX_CHUNK_BIN_BYTES as u64, "chunk.bin")?
        else {
            return Ok(None);
        };
        let _header = parse_chunk_bin_header(&raw)?;
        Ok(Some(raw))
    }
}
