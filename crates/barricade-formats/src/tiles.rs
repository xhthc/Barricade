//! Build `42.23.0` binary `.tiles` (`tdef`) sprite & property loader.
//!
//! Resolves vanilla tileset sprite names (e.g. `"fixtures_doors_01_4"`,
//! `"appliances_refrigeration_01_0"`, `"d_generic_1_11"`) to exact `IsoSprite` numeric IDs and
//! extracts authentic gameplay properties (`doorN`/`doorW`, `DoubleDoor`, `windowN`/`windowW`,
//! `container`, `ContainerCapacity`, `Freezer`, `solidfloor`, overlays, walls, and trees).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::binary::{format_magic, read_exact_array, read_i32_le};
use crate::error::FormatError;

/// Four-byte magic header of Project Zomboid binary tile definition files (`"tdef"`).
pub const TILES_MAGIC: [u8; 4] = *b"tdef";

/// Maximum accepted `.tiles` file size on disk (16 MiB; vanilla `newtiledefinitions.tiles` is ~3 MiB).
pub const MAX_TILES_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum tilesets allowed in a single `.tiles` file.
pub const MAX_TILESETS_PER_FILE: usize = 2048;

/// Maximum tiles allowed in a single tileset sheet.
pub const MAX_TILES_PER_TILESET: usize = 1024;

/// Maximum key-value properties allowed on a single tile.
pub const MAX_PROPS_PER_TILE: usize = 256;

/// Maximum UTF-8 line length for tileset names and property keys/values.
pub const MAX_TILE_PROP_LINE_BYTES: usize = 512;

/// Maximum total sprites accepted across all merged `.tiles` files.
pub const MAX_TOTAL_SPRITES: usize = 200_000;

/// Synthetic placeholder sprite registered by vanilla `IsoWorld` outside the six `.tiles` files.
pub const JUMBO_TREE_SYNTHETIC_NAME: &str = "jumbo_tree_01_0";

/// Verified `IsoSprite` ID for `jumbo_tree_01_0` (`7 * 262_144 + 6144 = 0x001C_1800`).
pub const JUMBO_TREE_SYNTHETIC_ID: i32 = 7 * 262_144 + 6144;

/// Verified Build `42.23.0` seasonal vanilla jumbo `IsoTree` sprites observed in `server-ref`
/// Muldraugh chunks (`jumbo_trees.tiles` and `jumbo_trees_big.tiles`), used to replace raw
/// `.lotheader` `jumbo_tree_01_0` placeholders deterministically per world square.
pub const SEASONAL_JUMBO_TREE_SPRITES: &[&str] = &[
    "e_riverbirchJUMBO_1_0",
    "e_riverbirchJUMBO_1_1",
    "e_riverbirchJUMBOXL_1_0",
    "e_riverbirchJUMBOXXL_1_0",
    "e_redmapleJUMBO_1_0",
    "e_redmapleJUMBO_1_1",
    "e_redmapleJUMBOXL_1_0",
    "e_redmapleJUMBOXXL_1_0",
    "e_dogwoodJUMBO_1_0",
    "e_dogwoodJUMBO_1_1",
    "e_dogwoodJUMBOXL_1_0",
    "e_dogwoodJUMBOXXL_1_0",
    "e_americanlindenJUMBO_1_0",
    "e_americanlindenJUMBO_1_1",
    "e_americanlindenJUMBOXL_1_0",
    "e_americanlindenJUMBOXXL_1_0",
    "e_carolinasilverbellJUMBO_1_0",
    "e_carolinasilverbellJUMBO_1_1",
    "e_carolinasilverbellJUMBOXL_1_0",
    "e_carolinasilverbellJUMBOXXL_1_0",
    "e_cockspurhawthornJUMBO_1_0",
    "e_cockspurhawthornJUMBO_1_1",
    "e_cockspurhawthornJUMBOXL_1_0",
    "e_cockspurhawthornJUMBOXXL_1_0",
    "e_easternredbudJUMBO_1_0",
    "e_easternredbudJUMBO_1_1",
    "e_easternredbudJUMBOXL_1_0",
    "e_easternredbudJUMBOXXL_1_0",
];

/// West wall / edge bitmask flag for overlay attachment matching.
pub const WALL_EDGE_WEST: u8 = 1;
/// North wall / edge bitmask flag for overlay attachment matching.
pub const WALL_EDGE_NORTH: u8 = 2;
/// South-east corner pillar bitmask flag for overlay attachment matching.
pub const WALL_EDGE_SE: u8 = 4;

const MAX_FILE_NUMBER: i32 = 64;
const DEFAULT_CONTAINER_CAPACITY: i32 = 50;
const DEFAULT_FREEZER_CAPACITY: i32 = 15;
const DEFAULT_DOOR_HEALTH: i32 = 500;
const FENCE_DOOR_HEALTH: i32 = 100;
const LOCKED_DOOR_HEALTH: i32 = 2000;

/// Vanilla Build `42.23.0` `IsoWorld` `.tiles` load order and file numbers.
///
/// File `1` uses a `1024`-sprite stride per tileset starting at `0`.
/// Files `N >= 2` use a `512`-sprite stride starting at `1_048_576 + (N - 2) * 262_144`.
/// Sound-only `*.patch.tiles` files do not register sprite IDs and are skipped.
const VANILLA_TILES_FILES: &[(i32, &str)] = &[
    (1, "newtiledefinitions.tiles"),
    (2, "tiledefinitions_erosion.tiles"),
    (4, "tiledefinitions_overlays.tiles"),
    (5, "tiledefinitions_b42chunkcaching.tiles"),
    (6, "jumbo_trees_big.tiles"),
    (8, "jumbo_trees.tiles"),
];

/// Parsed vanilla sprite definition and Build `42.23.0` tile properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TileSpriteDef {
    pub sprite_id: i32,
    pub name: String,
    pub is_door_north: bool,
    pub is_door_west: bool,
    pub is_double_door: bool,
    pub double_door_index: Option<u8>,
    pub is_window_north: bool,
    pub is_window_west: bool,
    pub container_type: Option<String>,
    pub container_capacity: Option<i32>,
    pub is_solid_floor: bool,
    pub is_garage_door: bool,
    pub garage_door_index: Option<u8>,
    pub is_door_locked: bool,
    pub door_health: i32,
    pub open_tile_offset: i32,
    pub smashed_tile_offset: i32,
    pub glass_removed_offset: i32,
    pub is_window_locked: bool,
    pub has_freezer: bool,
    pub freezer_capacity: Option<i32>,
    pub is_stove: bool,
    pub is_light_switch: bool,
    pub light_rgb: Option<[u8; 3]>,
    pub light_radius: Option<i32>,
    pub is_streetlight: bool,
    pub is_floor_overlay: bool,
    pub is_wall_overlay: bool,
    pub wall_overlay_edge: u8,
    pub wall_edges: u8,
    pub is_diamond_floor: bool,
    pub is_transparent_floor: bool,
    pub tree_logs: Option<u8>,
    pub(crate) is_block_rain: bool,
    pub(crate) is_countertop: bool,
    pub(crate) is_countertop_attach: bool,
    pub(crate) blocks_walk: bool,
}

impl TileSpriteDef {
    /// Returns `true` when this tile represents any interactive `IsoDoor`
    /// (single door, multi-tile double door, or garage door).
    #[must_use]
    pub fn is_door(&self) -> bool {
        self.is_door_north || self.is_door_west
    }

    /// Returns `true` when this tile represents a standard single-tile interactive `IsoDoor`
    /// (excluding multi-tile double doors and garage doors).
    #[must_use]
    pub fn is_single_door(&self) -> bool {
        self.is_door() && !self.is_double_door && !self.is_garage_door
    }

    /// Returns `true` when this tile represents an interactive `IsoWindow`.
    #[must_use]
    pub fn is_window(&self) -> bool {
        self.is_window_north || self.is_window_west
    }

    /// Returns the vanilla open-door sprite ID (`+2` single, `+4` double, `+8` garage).
    #[must_use]
    pub fn door_open_sprite_id(&self) -> i32 {
        let delta = if self.is_garage_door {
            8
        } else if self.is_double_door {
            4
        } else {
            2
        };
        self.sprite_id.saturating_add(delta)
    }

    /// Returns the ordered `(container_type, capacity)` compartments serialized on this tile's
    /// `IsoObject` (e.g. `[("fridge", 40), ("freezer", 20)]` for a standard refrigerator).
    #[must_use]
    pub fn container_slots(&self) -> Vec<(&str, i32)> {
        let mut slots = Vec::new();
        if let Some(ref ctype) = self.container_type {
            slots.push((
                ctype.as_str(),
                self.container_capacity
                    .unwrap_or(DEFAULT_CONTAINER_CAPACITY),
            ));
        }
        if self.has_freezer {
            slots.push((
                "freezer",
                self.freezer_capacity.unwrap_or(DEFAULT_FREEZER_CAPACITY),
            ));
        }
        slots
    }
}

/// Merged Build `42.23.0` tile definitions table mapping sprite names to exact vanilla `sprite_id`s
/// and gameplay properties.
#[derive(Debug, Clone, Default)]
pub struct TileDefinitions {
    sprites_by_name: HashMap<String, TileSpriteDef>,
    names_by_id: HashMap<i32, String>,
    tileset_count: usize,
}

impl TileDefinitions {
    /// Creates an empty `TileDefinitions` registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses a single `.tiles` (`tdef`) binary payload using primary file number `1`
    /// (`newtiledefinitions.tiles` stride = `1024`, base = `0`).
    pub fn parse_tiles_bytes(bytes: &[u8]) -> Result<Self, FormatError> {
        Self::parse_tiles_bytes_with_file_number(bytes, 1)
    }

    /// Parses a single `.tiles` (`tdef`) binary payload with an explicit `IsoWorld` `file_number`.
    pub fn parse_tiles_bytes_with_file_number(
        bytes: &[u8],
        file_number: i32,
    ) -> Result<Self, FormatError> {
        let mut defs = Self::new();
        defs.merge_tiles_bytes(bytes, file_number)?;
        Ok(defs)
    }

    /// Parses a `.tiles` (`tdef`) binary payload and merges all tilesets into `self`.
    ///
    /// Existing sprite names retain their first-registered `sprite_id` (matching vanilla
    /// `IsoSpriteManager.AddSprite`), while updating properties from the later definition.
    /// Returns the number of tilesets parsed from `bytes`.
    pub fn merge_tiles_bytes(
        &mut self,
        bytes: &[u8],
        file_number: i32,
    ) -> Result<usize, FormatError> {
        if !(1..=MAX_FILE_NUMBER).contains(&file_number) {
            return Err(FormatError::InvalidLayout {
                context: "tiles",
                message: format!("file_number {file_number} out of range 1..={MAX_FILE_NUMBER}"),
            });
        }

        let mut cursor = 0usize;
        let magic = read_exact_array::<4>(bytes, &mut cursor, "tiles magic")?;
        if magic != TILES_MAGIC {
            return Err(FormatError::InvalidMagic {
                expected: "tdef",
                actual: format_magic(&magic),
            });
        }

        let version = read_i32_le(bytes, &mut cursor, "tiles version")?;
        if version != 1 {
            return Err(FormatError::UnsupportedVersion {
                format: "tiles",
                version,
            });
        }

        let sheet_count_raw = read_i32_le(bytes, &mut cursor, "tileset count")?;
        let sheet_count =
            usize::try_from(sheet_count_raw).map_err(|_| FormatError::InvalidLayout {
                context: "tiles",
                message: format!("negative tileset count {sheet_count_raw}"),
            })?;
        if sheet_count > MAX_TILESETS_PER_FILE {
            return Err(FormatError::LimitExceeded {
                kind: "tilesets per file",
                len: sheet_count,
                max: MAX_TILESETS_PER_FILE,
            });
        }

        let stride: i32 = if file_number == 1 { 1024 } else { 512 };
        let file_base: i32 = if file_number == 1 {
            0
        } else {
            1_048_576i32
                .checked_add((file_number - 2).saturating_mul(262_144))
                .ok_or_else(|| FormatError::InvalidLayout {
                    context: "tiles",
                    message: format!("sprite_id base overflow for file_number {file_number}"),
                })?
        };

        let mut props: Vec<(String, String)> = Vec::new();
        for _ in 0..sheet_count {
            let sheet_name =
                read_bounded_line(bytes, &mut cursor, MAX_TILE_PROP_LINE_BYTES, "tileset name")?;
            let _image_name = read_bounded_line(
                bytes,
                &mut cursor,
                MAX_TILE_PROP_LINE_BYTES,
                "tileset image",
            )?;
            let cols = read_i32_le(bytes, &mut cursor, "tileset cols")?;
            let rows = read_i32_le(bytes, &mut cursor, "tileset rows")?;
            let sheet_id = read_i32_le(bytes, &mut cursor, "tileset id")?;
            let tile_count_raw = read_i32_le(bytes, &mut cursor, "tileset tile count")?;

            if sheet_name.is_empty() {
                return Err(FormatError::InvalidLayout {
                    context: "tiles",
                    message: "empty tileset name".to_owned(),
                });
            }
            if cols <= 0 || rows <= 0 {
                return Err(FormatError::InvalidLayout {
                    context: "tiles",
                    message: format!(
                        "invalid tileset '{sheet_name}' dimensions {cols}x{rows} (must be > 0)"
                    ),
                });
            }
            if !(1..=stride).contains(&sheet_id) {
                return Err(FormatError::InvalidLayout {
                    context: "tiles",
                    message: format!(
                        "tileset '{sheet_name}' id {sheet_id} out of range 1..={stride}"
                    ),
                });
            }
            let expected_tiles =
                cols.checked_mul(rows)
                    .ok_or_else(|| FormatError::InvalidLayout {
                        context: "tiles",
                        message: format!("tileset '{sheet_name}' dimension overflow {cols}x{rows}"),
                    })?;
            if tile_count_raw != expected_tiles
                || tile_count_raw <= 0
                || tile_count_raw > stride
                || (tile_count_raw as usize) > MAX_TILES_PER_TILESET
            {
                return Err(FormatError::InvalidLayout {
                    context: "tiles",
                    message: format!(
                        "tileset '{sheet_name}' tile count {tile_count_raw} invalid for {cols}x{rows} (stride {stride})"
                    ),
                });
            }

            let tile_count = tile_count_raw as usize;
            let sheet_base = file_base
                .checked_add((sheet_id - 1).saturating_mul(stride))
                .ok_or_else(|| FormatError::InvalidLayout {
                    context: "tiles",
                    message: format!("sprite_id overflow for tileset '{sheet_name}'"),
                })?;

            for tile_idx in 0..tile_count {
                let prop_count_raw = read_i32_le(bytes, &mut cursor, "tile property count")?;
                let prop_count =
                    usize::try_from(prop_count_raw).map_err(|_| FormatError::InvalidLayout {
                        context: "tiles",
                        message: format!("negative property count {prop_count_raw}"),
                    })?;
                if prop_count > MAX_PROPS_PER_TILE {
                    return Err(FormatError::LimitExceeded {
                        kind: "tile properties",
                        len: prop_count,
                        max: MAX_PROPS_PER_TILE,
                    });
                }

                props.clear();
                for _ in 0..prop_count {
                    let key = read_bounded_line(
                        bytes,
                        &mut cursor,
                        MAX_TILE_PROP_LINE_BYTES,
                        "tile property key",
                    )?;
                    let val = read_bounded_line(
                        bytes,
                        &mut cursor,
                        MAX_TILE_PROP_LINE_BYTES,
                        "tile property value",
                    )?;
                    props.push((key, val));
                }

                let full_name = format!("{sheet_name}_{tile_idx}");
                let computed_id = sheet_base.checked_add(tile_idx as i32).ok_or_else(|| {
                    FormatError::InvalidLayout {
                        context: "tiles",
                        message: format!("sprite_id overflow for '{full_name}'"),
                    }
                })?;
                let sprite_id = self
                    .sprites_by_name
                    .get(&full_name)
                    .map_or(computed_id, |existing| existing.sprite_id);

                if !self.sprites_by_name.contains_key(&full_name)
                    && self.sprites_by_name.len() >= MAX_TOTAL_SPRITES
                {
                    return Err(FormatError::LimitExceeded {
                        kind: "total tile sprites",
                        len: self.sprites_by_name.len() + 1,
                        max: MAX_TOTAL_SPRITES,
                    });
                }

                let def = build_sprite_def(full_name.clone(), sprite_id, &props)?;
                self.names_by_id.insert(sprite_id, full_name.clone());
                self.sprites_by_name.insert(full_name, def);
            }
        }

        if cursor != bytes.len() {
            return Err(FormatError::InvalidLayout {
                context: "tiles",
                message: format!(
                    "trailing data after {sheet_count} tilesets ({} unconsumed bytes)",
                    bytes.len().saturating_sub(cursor)
                ),
            });
        }

        self.tileset_count = self.tileset_count.saturating_add(sheet_count);
        Ok(sheet_count)
    }

    /// Loads a single `.tiles` file from disk, inferring its canonical `IsoWorld` file number
    /// when the filename matches a vanilla Build `42.23.0` tiles file (defaulting to `1`).
    pub fn load_file(path: &Path) -> Result<Self, FormatError> {
        let bytes = read_bounded_file(path, MAX_TILES_FILE_BYTES, "tiles file")?;
        let file_num = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(canonical_file_number)
            .unwrap_or(1);
        Self::parse_tiles_bytes_with_file_number(&bytes, file_num)
    }

    /// Auto-discovers and merges all vanilla `.tiles` files under `<game_dir>/media/tile_definitions/`
    /// (falling back to `<game_dir>/media/` or `<game_dir>` directly when `tile_definitions/` is absent).
    ///
    /// Loads the six vanilla Build `42.23.0` tile definition files in `IsoWorld` order, skips
    /// sound-only `*.patch.tiles` files, merges any additional non-patch `*.tiles` files found,
    /// and registers the vanilla synthetic `jumbo_tree_01_0` placeholder sprite.
    pub fn load_from_game_dir(game_dir: &Path) -> Result<Self, FormatError> {
        let tiles_dir = resolve_tiles_dir(game_dir)?;
        let mut defs = Self::new();
        let mut loaded_names: HashSet<String> = HashSet::new();

        // 1. Load known vanilla Build 42.23.0 files in canonical IsoWorld order.
        for &(file_num, filename) in VANILLA_TILES_FILES {
            let path = tiles_dir.join(filename);
            if path.is_file() {
                let bytes = read_bounded_file(&path, MAX_TILES_FILE_BYTES, "tiles file")?;
                defs.merge_tiles_bytes(&bytes, file_num)?;
                loaded_names.insert(filename.to_ascii_lowercase());
            }
        }

        // 2. Discover any extra non-patch *.tiles files (sorted deterministically by filename).
        let mut extra_files: Vec<(String, PathBuf)> = Vec::new();
        for entry in fs::read_dir(&tiles_dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if !lower.ends_with(".tiles")
                || lower.ends_with(".patch.tiles")
                || loaded_names.contains(&lower)
            {
                continue;
            }
            extra_files.push((lower, path));
        }
        extra_files.sort_by(|a, b| a.0.cmp(&b.0));

        for (next_file_num, (_, path)) in (9i32..=MAX_FILE_NUMBER).zip(extra_files) {
            let bytes = read_bounded_file(&path, MAX_TILES_FILE_BYTES, "tiles file")?;
            defs.merge_tiles_bytes(&bytes, next_file_num)?;
        }

        if defs.is_empty() {
            return Err(FormatError::InvalidLayout {
                context: "tiles directory",
                message: format!("no .tiles definitions found in {}", tiles_dir.display()),
            });
        }

        // 3. Register vanilla IsoWorld synthetic jumbo tree placeholder if absent.
        if !defs.sprites_by_name.contains_key(JUMBO_TREE_SYNTHETIC_NAME) {
            let jumbo = build_sprite_def(
                JUMBO_TREE_SYNTHETIC_NAME.to_owned(),
                JUMBO_TREE_SYNTHETIC_ID,
                &[("tree".to_owned(), "4".to_owned())],
            )?;
            defs.names_by_id.insert(
                JUMBO_TREE_SYNTHETIC_ID,
                JUMBO_TREE_SYNTHETIC_NAME.to_owned(),
            );
            defs.sprites_by_name
                .insert(JUMBO_TREE_SYNTHETIC_NAME.to_owned(), jumbo);
        }

        Ok(defs)
    }

    /// Looks up a sprite definition by full sprite name (e.g. `"fixtures_doors_01_4"`).
    #[must_use]
    pub fn get_by_name(&self, sprite_name: &str) -> Option<&TileSpriteDef> {
        self.sprites_by_name.get(sprite_name)
    }

    /// Looks up a sprite definition by numeric `IsoSprite` ID.
    #[must_use]
    pub fn get_by_id(&self, sprite_id: i32) -> Option<&TileSpriteDef> {
        let name = self.names_by_id.get(&sprite_id)?;
        self.sprites_by_name.get(name)
    }

    /// Resolves a sprite name to its exact numeric `IsoSprite` ID.
    #[must_use]
    pub fn sprite_id_by_name(&self, sprite_name: &str) -> Option<i32> {
        self.sprites_by_name
            .get(sprite_name)
            .map(|def| def.sprite_id)
    }

    /// Deterministically resolves a valid vanilla seasonal `IsoTree` sprite to replace the raw
    /// `.lotheader` `jumbo_tree_01_0` placeholder at `(world_x, world_y)`.
    ///
    /// Probes [`SEASONAL_JUMBO_TREE_SPRITES`] first (O(1) when vanilla `jumbo_trees*.tiles` are
    /// loaded) and falls back to the lowest-ID loaded non-placeholder `tree` sprite in minimal
    /// synthetic tile sets.
    #[must_use]
    pub fn resolve_seasonal_tree(&self, world_x: i32, world_y: i32) -> Option<&TileSpriteDef> {
        let mut h = (u64::from(world_x as u32) << 32) | u64::from(world_y as u32);
        h ^= h >> 30;
        h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h ^= h >> 27;
        h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
        h ^= h >> 31;

        let len = SEASONAL_JUMBO_TREE_SPRITES.len();
        let start = (h as usize) % len;
        for &name in SEASONAL_JUMBO_TREE_SPRITES
            .iter()
            .cycle()
            .skip(start)
            .take(len)
        {
            if let Some(def) = self.sprites_by_name.get(name)
                && def.tree_logs.is_some()
            {
                return Some(def);
            }
        }

        self.sprites_by_name
            .values()
            .filter(|def| {
                def.tree_logs.is_some()
                    && def.sprite_id != JUMBO_TREE_SYNTHETIC_ID
                    && def.name != JUMBO_TREE_SYNTHETIC_NAME
                    && !def.name.starts_with("vegetation_trees_")
            })
            .min_by_key(|def| def.sprite_id)
    }

    /// Returns the total number of tileset sheets parsed across all loaded `.tiles` files.
    #[must_use]
    pub fn tileset_count(&self) -> usize {
        self.tileset_count
    }

    /// Returns the number of distinct sprites registered in this table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.sprites_by_name.len()
    }

    /// Returns `true` if no sprites have been loaded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sprites_by_name.is_empty()
    }
}

fn canonical_file_number(filename: &str) -> Option<i32> {
    let lower = filename.to_ascii_lowercase();
    VANILLA_TILES_FILES
        .iter()
        .find(|(_, name)| *name == lower)
        .map(|&(num, _)| num)
}

fn resolve_tiles_dir(game_dir: &Path) -> Result<PathBuf, FormatError> {
    let candidates = [
        game_dir.join("media").join("tile_definitions"),
        game_dir.join("tile_definitions"),
        game_dir.join("media"),
        game_dir.to_path_buf(),
    ];
    for candidate in &candidates {
        if dir_contains_tiles(candidate)? {
            return Ok(candidate.clone());
        }
    }
    Err(FormatError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "no .tiles files found under {} (checked media/tile_definitions and media)",
            game_dir.display()
        ),
    )))
}

fn dir_contains_tiles(dir: &Path) -> Result<bool, FormatError> {
    if !dir.is_dir() {
        return Ok(false);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".tiles") && !lower.ends_with(".patch.tiles") {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn build_sprite_def(
    name: String,
    sprite_id: i32,
    props: &[(String, String)],
) -> Result<TileSpriteDef, FormatError> {
    let get = |key: &str| {
        props
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let has = |key: &str| get(key).is_some();

    let parse_opt_i32 = |key: &str| -> Result<Option<i32>, FormatError> {
        let Some(raw) = get(key) else {
            return Ok(None);
        };
        let parsed = raw
            .parse::<i16>()
            .map(i32::from)
            .map_err(|_| FormatError::InvalidLayout {
                context: "tiles",
                message: format!("invalid integer property '{key}={raw}' on '{name}'"),
            })?;
        Ok(Some(parsed))
    };

    let is_door_north = has("doorN");
    let is_door_west = has("doorW");
    let double_door_index = get("DoubleDoor")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|v| (1..=8).contains(v));
    let is_double_door = double_door_index.is_some() || has("DoubleDoor");
    let garage_door_index = get("GarageDoor")
        .and_then(|v| v.parse::<u8>().ok())
        .filter(|v| (1..=6).contains(v));
    let is_garage_door = garage_door_index.is_some() || has("GarageDoor");
    let is_door_locked = has("forceLocked");
    let door_health = if name.contains("fences") {
        FENCE_DOOR_HEALTH
    } else if is_door_locked {
        LOCKED_DOOR_HEALTH
    } else {
        DEFAULT_DOOR_HEALTH
    };

    let is_window_north = has("windowN");
    let is_window_west = has("windowW");
    let is_window_locked = has("WindowLocked");
    let open_tile_offset = parse_opt_i32("OpenTileOffset")?.unwrap_or(0);
    let smashed_tile_offset = parse_opt_i32("SmashedTileOffset")?.unwrap_or(0);
    let glass_removed_offset = parse_opt_i32("GlassRemovedOffset")?.unwrap_or(smashed_tile_offset);

    // Fruit bushes and corn are vegetation harvestables, not interactive IsoObject ItemContainers.
    let container_type = get("container")
        .filter(|v| !v.is_empty() && !v.starts_with("fruitbush") && *v != "corn")
        .map(str::to_owned);
    if let Some(ref ctype) = container_type
        && ctype.len() > 255
    {
        return Err(FormatError::LimitExceeded {
            kind: "container type name",
            len: ctype.len(),
            max: 255,
        });
    }
    let container_capacity = if container_type.is_some() {
        Some(parse_opt_i32("ContainerCapacity")?.unwrap_or(DEFAULT_CONTAINER_CAPACITY))
    } else {
        parse_opt_i32("ContainerCapacity")?
    };

    let has_freezer = has("Freezer");
    let freezer_capacity = if has_freezer {
        Some(parse_opt_i32("FreezerCapacity")?.unwrap_or(DEFAULT_FREEZER_CAPACITY))
    } else {
        None
    };

    let is_stove = get("IsoType").is_some_and(|v| v.eq_ignore_ascii_case("IsoStove"))
        || matches!(
            container_type.as_deref(),
            Some("stove" | "microwave" | "toaster" | "coffeemaker")
        );
    let is_light_switch = has("lightswitch");
    let light_rgb = if has("lightR") || has("lightG") || has("lightB") {
        let ch = |key: &str| {
            get(key)
                .and_then(|v| v.parse::<i32>().ok())
                .unwrap_or(0)
                .clamp(0, 255) as u8
        };
        Some([ch("lightR"), ch("lightG"), ch("lightB")])
    } else {
        None
    };
    let light_radius = parse_opt_i32("LightRadius")?;
    let is_streetlight = has("streetlight");

    let is_solid_floor = has("solidfloor");
    let is_block_rain = has("BlockRain");
    let is_diamond_floor = has("diamondFloor");
    let is_transparent_floor = has("transparentFloor");
    let is_countertop = has("Countertop");
    let is_countertop_attach = has("CountertopAttach");

    let is_floor_overlay = has("FloorOverlay");
    let is_wall_overlay = !is_floor_overlay && has("WallOverlay");
    let wall_overlay_edge = if is_wall_overlay {
        if has("attachedSE") {
            WALL_EDGE_SE
        } else if has("attachedNW") {
            WALL_EDGE_WEST | WALL_EDGE_NORTH
        } else if has("attachedW") {
            WALL_EDGE_WEST
        } else if has("attachedN") {
            WALL_EDGE_NORTH
        } else {
            WALL_EDGE_WEST | WALL_EDGE_NORTH | WALL_EDGE_SE
        }
    } else {
        0
    };

    let mut wall_edges = 0u8;
    for (key, _) in props {
        match key.as_str() {
            "WallW" | "WallWTrans" | "WindowW" | "DoorWallW" | "DoorWallWTrans" => {
                wall_edges |= WALL_EDGE_WEST;
            }
            "WallN" | "WallNTrans" | "WindowN" | "DoorWallN" | "DoorWallNTrans" => {
                wall_edges |= WALL_EDGE_NORTH;
            }
            "WallNW" => {
                wall_edges |= WALL_EDGE_WEST | WALL_EDGE_NORTH;
            }
            "WallSE" => {
                wall_edges |= WALL_EDGE_SE;
            }
            _ => {}
        }
    }

    let tree_logs = if has("tree") {
        let size = parse_opt_i32("tree")?.unwrap_or(4).clamp(1, 8) as usize;
        const LOGS_BY_SIZE: [u8; 8] = [1, 1, 2, 3, 4, 5, 6, 8];
        LOGS_BY_SIZE.get(size - 1).copied()
    } else {
        None
    };

    let blocks_walk = has("solid")
        || has("solidtrans")
        || has("water")
        || has("collideN")
        || has("collideW")
        || wall_edges != 0
        || is_door_north
        || is_door_west
        || is_window_north
        || is_window_west
        || tree_logs.is_some();

    Ok(TileSpriteDef {
        sprite_id,
        name,
        is_door_north,
        is_door_west,
        is_double_door,
        double_door_index,
        is_window_north,
        is_window_west,
        container_type,
        container_capacity,
        is_solid_floor,
        is_garage_door,
        garage_door_index,
        is_door_locked,
        door_health,
        open_tile_offset,
        smashed_tile_offset,
        glass_removed_offset,
        is_window_locked,
        has_freezer,
        freezer_capacity,
        is_stove,
        is_light_switch,
        light_rgb,
        light_radius,
        is_streetlight,
        is_floor_overlay,
        is_wall_overlay,
        wall_overlay_edge,
        wall_edges,
        is_diamond_floor,
        is_transparent_floor,
        tree_logs,
        is_block_rain,
        is_countertop,
        is_countertop_attach,
        blocks_walk,
    })
}

pub(crate) fn read_bounded_file_handle(
    file: File,
    max_bytes: u64,
    kind: &'static str,
) -> Result<Vec<u8>, FormatError> {
    let meta_len = file.metadata()?.len();
    if meta_len > max_bytes {
        return Err(FormatError::LimitExceeded {
            kind,
            len: usize::try_from(meta_len).unwrap_or(usize::MAX),
            max: usize::try_from(max_bytes).unwrap_or(usize::MAX),
        });
    }
    let mut raw = Vec::with_capacity(usize::try_from(meta_len).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut raw)?;
    if (raw.len() as u64) > max_bytes {
        return Err(FormatError::LimitExceeded {
            kind,
            len: raw.len(),
            max: usize::try_from(max_bytes).unwrap_or(usize::MAX),
        });
    }
    Ok(raw)
}

fn read_bounded_file(
    path: &Path,
    max_bytes: u64,
    kind: &'static str,
) -> Result<Vec<u8>, FormatError> {
    read_bounded_file_handle(File::open(path)?, max_bytes, kind)
}

fn read_bounded_line(
    bytes: &[u8],
    cursor: &mut usize,
    max_len: usize,
    context: &'static str,
) -> Result<String, FormatError> {
    let remaining = bytes.get(*cursor..).ok_or(FormatError::UnexpectedEof {
        context,
        needed: 1,
        remaining: 0,
    })?;
    let window = remaining
        .get(..max_len.saturating_add(2))
        .unwrap_or(remaining);
    let mut parts = window.splitn(2, |&b| b == b'\n');
    let (Some(raw_line), Some(_)) = (parts.next(), parts.next()) else {
        if remaining.len() > max_len {
            return Err(FormatError::LimitExceeded {
                kind: context,
                len: max_len + 1,
                max: max_len,
            });
        }
        return Err(FormatError::UnexpectedEof {
            context,
            needed: 1,
            remaining: remaining.len(),
        });
    };

    let trimmed = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
    if trimmed.len() > max_len {
        return Err(FormatError::LimitExceeded {
            kind: context,
            len: trimmed.len(),
            max: max_len,
        });
    }

    let text = std::str::from_utf8(trimmed)
        .map_err(|_| FormatError::InvalidUtf8 { context })?
        .to_owned();
    *cursor = cursor.saturating_add(raw_line.len() + 1);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    type SyntheticTileProps<'a> = &'a [(&'a str, &'a str)];
    type SyntheticSheet<'a> = (&'a str, i32, i32, i32, &'a [SyntheticTileProps<'a>]);

    fn build_synthetic_tiles(sheets: &[SyntheticSheet<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&TILES_MAGIC);
        out.extend_from_slice(&1i32.to_le_bytes());
        out.extend_from_slice(&(sheets.len() as i32).to_le_bytes());
        for &(name, cols, rows, sheet_id, tiles) in sheets {
            out.extend_from_slice(name.as_bytes());
            out.push(b'\n');
            out.extend_from_slice(format!("{name}.png\n").as_bytes());
            out.extend_from_slice(&cols.to_le_bytes());
            out.extend_from_slice(&rows.to_le_bytes());
            out.extend_from_slice(&sheet_id.to_le_bytes());
            out.extend_from_slice(&(tiles.len() as i32).to_le_bytes());
            for props in tiles {
                out.extend_from_slice(&(props.len() as i32).to_le_bytes());
                for &(k, v) in *props {
                    out.extend_from_slice(k.as_bytes());
                    out.push(b'\n');
                    out.extend_from_slice(v.as_bytes());
                    out.push(b'\n');
                }
            }
        }
        out
    }

    #[test]
    fn parses_synthetic_tiles_and_extracts_exact_sprite_ids_and_properties() {
        let blob = build_synthetic_tiles(&[
            (
                "fixtures_doors_01",
                2,
                2,
                12, // (12 - 1) * 1024 = 0x2C00
                &[
                    &[("doorW", "")],
                    &[("doorN", "")],
                    &[("doorW", ""), ("DoubleDoor", "1")],
                    &[("doorN", ""), ("forceLocked", "")],
                ],
            ),
            (
                "appliances_refrigeration_01",
                2,
                1,
                3, // (3 - 1) * 1024 = 0x0800
                &[
                    &[
                        ("container", "fridge"),
                        ("ContainerCapacity", "40"),
                        ("Freezer", ""),
                        ("FreezerCapacity", "20"),
                    ],
                    &[("container", "fruitbusha")],
                ],
            ),
            (
                "fixtures_windows_01",
                2,
                1,
                17, // (17 - 1) * 1024 = 0x4000
                &[
                    &[
                        ("windowW", ""),
                        ("OpenTileOffset", "2"),
                        ("SmashedTileOffset", "4"),
                        ("GlassRemovedOffset", "6"),
                    ],
                    &[
                        ("windowN", ""),
                        ("WindowLocked", ""),
                        ("SmashedTileOffset", "4"),
                    ],
                ],
            ),
            (
                "blends_street_01",
                1,
                1,
                126, // (126 - 1) * 1024 = 0x1F400
                &[&[("solidfloor", ""), ("diamondFloor", "")]],
            ),
        ]);

        let defs = TileDefinitions::parse_tiles_bytes(&blob).unwrap();
        assert_eq!(defs.tileset_count(), 4);
        assert_eq!(defs.len(), 9);
        assert!(!defs.is_empty());

        let door_w = defs.get_by_name("fixtures_doors_01_0").unwrap();
        assert_eq!(door_w.sprite_id, 0x0000_2C00);
        assert!(door_w.is_door_west);
        assert!(!door_w.is_door_north);
        assert!(!door_w.is_double_door);
        assert!(door_w.is_single_door());
        assert_eq!(door_w.door_open_sprite_id(), 0x0000_2C02);
        assert_eq!(door_w.door_health, 500);

        let double_door = defs.get_by_name("fixtures_doors_01_2").unwrap();
        assert!(double_door.is_double_door);
        assert_eq!(double_door.double_door_index, Some(1));
        assert!(double_door.is_door());
        assert!(!double_door.is_single_door());
        assert_eq!(double_door.door_open_sprite_id(), 0x0000_2C06);

        let locked_door = defs.get_by_name("fixtures_doors_01_3").unwrap();
        assert!(locked_door.is_door_locked);
        assert_eq!(locked_door.door_health, 2000);

        let fridge = defs.get_by_name("appliances_refrigeration_01_0").unwrap();
        assert_eq!(fridge.sprite_id, 0x0000_0800);
        assert_eq!(fridge.container_type.as_deref(), Some("fridge"));
        assert_eq!(fridge.container_capacity, Some(40));
        assert!(fridge.has_freezer);
        assert_eq!(fridge.freezer_capacity, Some(20));
        assert_eq!(
            fridge.container_slots(),
            vec![("fridge", 40), ("freezer", 20)]
        );

        // Vegetation fruitbushes are excluded from interactive ItemContainer classification.
        let bush = defs.get_by_name("appliances_refrigeration_01_1").unwrap();
        assert!(bush.container_type.is_none());
        assert!(bush.container_slots().is_empty());

        let win_w = defs.get_by_name("fixtures_windows_01_0").unwrap();
        assert_eq!(win_w.sprite_id, 0x0000_4000);
        assert!(win_w.is_window_west);
        assert!(!win_w.is_window_locked);
        assert_eq!(win_w.open_tile_offset, 2);
        assert_eq!(win_w.smashed_tile_offset, 4);
        assert_eq!(win_w.glass_removed_offset, 6);

        let win_n = defs.get_by_name("fixtures_windows_01_1").unwrap();
        assert!(win_n.is_window_north);
        assert!(win_n.is_window_locked);
        assert_eq!(win_n.glass_removed_offset, 4);

        let floor = defs.get_by_name("blends_street_01_0").unwrap();
        assert_eq!(floor.sprite_id, 0x0001_F400);
        assert!(floor.is_solid_floor);
        assert_eq!(
            defs.sprite_id_by_name("blends_street_01_0"),
            Some(0x0001_F400)
        );
        assert_eq!(defs.get_by_id(0x0001_F400), Some(floor));
    }

    #[test]
    fn loads_and_merges_game_dir_with_canonical_file_numbers_and_skips_patches() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_tiles_{}_{}",
            std::process::id(),
            unique
        ));
        let td = root.join("media").join("tile_definitions");
        fs::create_dir_all(&td).unwrap();

        let base =
            build_synthetic_tiles(&[("blends_natural_01", 1, 1, 125, &[&[("solidfloor", "")]])]);
        let erosion = build_synthetic_tiles(&[(
            "d_generic_1",
            2,
            1,
            2, // file 2: 0x0010_0000 + (2 - 1) * 512 = 0x0010_0200
            &[&[], &[("canBeRemoved", "")]],
        )]);
        // Sound patch file must be skipped and never corrupt sprite IDs.
        let patch = build_synthetic_tiles(&[(
            "blends_natural_01",
            1,
            1,
            1,
            &[&[("ContainerOpenSound", "Dummy")]],
        )]);

        fs::write(td.join("newtiledefinitions.tiles"), base).unwrap();
        fs::write(td.join("tiledefinitions_erosion.tiles"), erosion).unwrap();
        fs::write(td.join("tiledefinitions_noiseworks.patch.tiles"), patch).unwrap();

        let defs = TileDefinitions::load_from_game_dir(&root).unwrap();
        assert_eq!(
            defs.sprite_id_by_name("blends_natural_01_0"),
            Some(0x0001_F000)
        );
        assert_eq!(defs.sprite_id_by_name("d_generic_1_1"), Some(0x0010_0201));
        assert_eq!(
            defs.sprite_id_by_name(JUMBO_TREE_SYNTHETIC_NAME),
            Some(JUMBO_TREE_SYNTHETIC_ID)
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_corrupt_truncated_wrong_magic_and_oversized_tiles_without_panicking() {
        let mut cursor = 0;
        assert_eq!(
            read_bounded_line(b"abc\r\nxyz", &mut cursor, 3, "name").unwrap(),
            "abc"
        );
        assert_eq!(cursor, 5);
        assert!(matches!(
            read_bounded_line(b"abc\r\nxyz", &mut cursor, 3, "name"),
            Err(FormatError::UnexpectedEof { .. })
        ));
        assert!(matches!(
            read_bounded_line(b"abc\r\nxyzz\n", &mut cursor, 3, "name"),
            Err(FormatError::LimitExceeded { .. })
        ));
        assert_eq!(cursor, 5);
        assert!(matches!(
            TileDefinitions::parse_tiles_bytes(b"NOPE\x01\0\0\0\0\0\0\0"),
            Err(FormatError::InvalidMagic {
                expected: "tdef",
                ..
            })
        ));
        assert!(matches!(
            TileDefinitions::parse_tiles_bytes(b"tdef\x02\0\0\0\0\0\0\0"),
            Err(FormatError::UnsupportedVersion {
                format: "tiles",
                version: 2
            })
        ));
        assert!(matches!(
            TileDefinitions::parse_tiles_bytes(b"tdef\x01\0\0\0"),
            Err(FormatError::UnexpectedEof { .. })
        ));
        // Oversized tileset count
        let mut huge = Vec::new();
        huge.extend_from_slice(&TILES_MAGIC);
        huge.extend_from_slice(&1i32.to_le_bytes());
        huge.extend_from_slice(&(999_999i32).to_le_bytes());
        assert!(matches!(
            TileDefinitions::parse_tiles_bytes(&huge),
            Err(FormatError::LimitExceeded { .. })
        ));
        // Dimension mismatch (cols*rows != tile_count)
        let mut bad_dim = build_synthetic_tiles(&[("sheet_a", 1, 1, 1, &[&[]])]);
        // Patch tile_count at offset: 12 + "sheet_a\n"(8) + "sheet_a.png\n"(12) + 12 = 44
        bad_dim[44..48].copy_from_slice(&5i32.to_le_bytes());
        assert!(matches!(
            TileDefinitions::parse_tiles_bytes(&bad_dim),
            Err(FormatError::InvalidLayout { .. })
        ));
        // Trailing bytes rejected
        let mut with_trail = build_synthetic_tiles(&[("sheet_a", 1, 1, 1, &[&[]])]);
        with_trail.push(0xAA);
        assert!(matches!(
            TileDefinitions::parse_tiles_bytes(&with_trail),
            Err(FormatError::InvalidLayout { .. })
        ));
    }
}
