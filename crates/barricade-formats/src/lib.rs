//! Clean-room Project Zomboid Build 42.23 file format parsers.

#[path = "codec/binary.rs"]
mod binary;
pub mod catalog;
pub mod chunk;
pub mod error;
pub mod ini;
pub mod item_schema;
#[path = "lua/loot.rs"]
pub mod loot;
pub mod lotpack;
pub mod map;
pub mod outfits;
pub mod recipes;
#[path = "lua/sandbox.rs"]
pub mod sandbox;
pub mod script;
#[path = "lua/spawnpoints.rs"]
pub mod spawnpoints;
pub mod tiles;
pub mod vehicles;
#[path = "codec/zlib.rs"]
pub mod zlib;
#[path = "lua/zones.rs"]
pub mod zones;

pub use catalog::{
    AEBS_CHANNEL_UUID, CatalogLoadReport, CatalogLoadWarning, CharacterCatalog, EntityBuildCatalog,
    EntityBuildDef, EntityBuildInput, FluidCatalog, FluidDef, FluidPoisonLevel, ItemCatalog,
    OccupationDef, PerkCategory, PerkDef, RadioBroadcastDef, RadioCatalog, RadioChannelDef,
    RadioLineDef, SkillBookDef, TraitDef,
};
pub use chunk::{
    ChunkVerifyStats, DEFAULT_CELL_CACHE_CAPACITY, ISO_CHUNK_OUTER_HEADER_LEN, NativeMapLoader,
    SynthesizedChunk, WORLD_VERSION_42_23, build_flat_chunk_42_23, resolve_sprite_id,
    synthesize_chunk_42_23, synthesize_chunk_42_23_with_tiles, verify_iso_chunk_42_23,
};
pub use error::FormatError;
pub use ini::{MAX_INI_BYTES, PzServerIni};
pub use item_schema::{DEFAULT_USE_DELTA, ItemClass, ItemDef, ItemTypedStats, RadioScriptStats};
pub use loot::{
    DEFAULT_PROC_WEIGHT_CHANCE, LootEntry, LootTables, MAX_LOOT_ENTRIES_PER_TABLE,
    MAX_LOOT_LUA_BYTES, MAX_LOOT_TABLES, MAX_LUA_NESTING_DEPTH, ProceduralTable, RoomContainerLoot,
    VANILLA_LOOT_MODIFIER, is_specialized_container, parse_distributions,
    parse_procedural_distributions,
};
pub use lotpack::{
    ExtractedContainer, ExtractedDoor, ExtractedLightSwitch, ExtractedRoom, ExtractedStove,
    ExtractedWindow, LOTPACK_CHUNK_COUNT, LOTPACK_CHUNKS_PER_CELL, LotBuilding, LotChunkTiles,
    LotHeaderFull, LotMetaObject, LotPackIndex, LotRoom, LotRoomRect, LotSquareTiles,
    MAX_LOTHEADER_BUILDING_ROOMS, MAX_LOTHEADER_BUILDINGS, MAX_LOTHEADER_ROOM_METAS,
    MAX_LOTHEADER_ROOM_RECTS, MAX_TILES_PER_SQUARE, classify_container_sprite,
    classify_door_sprite, extract_chunk_features, extract_chunk_rooms, parse_lotheader_full,
    parse_lotpack_chunk, parse_lotpack_chunk_indexed, room_index_for_square, room_name_for_square,
};
pub use map::{
    CHUNK_BIN_HEADER_LEN, ChunkBinHeader, LOTHEADER_MAGIC, LOTPACK_MAGIC, LotHeaderSummary,
    MAX_CHUNK_BIN_BYTES, MAX_CHUNK_WORLD_VERSION, MAX_LOTHEADER_DIMENSION,
    MAX_LOTHEADER_LEVEL_SPAN, MAX_LOTHEADER_ROOMS, MAX_LOTHEADER_TILES, MAX_TILE_NAME_BYTES,
    MIN_CHUNK_WORLD_VERSION, cell_lotheader_path, cell_lotpack_path, parse_chunk_bin_header,
    parse_lotheader_summary, save_chunk_path,
};
pub use outfits::{OutfitCatalog, ResolvedOutfitItem};
pub use recipes::{CraftRecipeCatalog, CraftRecipeDef, CraftRecipeInput, CraftRecipeOutput};
pub use sandbox::SandboxConfig;
pub use script::{
    MAX_BLOCK_DEPTH, MAX_SCRIPT_BYTES, ScriptBlock, ScriptFile, ScriptModule, parse_script,
};
pub use spawnpoints::{
    MAX_SPAWNPOINT_PROFESSIONS, MAX_SPAWNPOINTS_BYTES, MAX_SPAWNPOINTS_PER_PROFESSION, SpawnPoint,
    VANILLA_MAP_REGIONS, VanillaRegionInfo, load_spawnpoints_file, load_vanilla_regions,
    parse_spawnpoints_lua,
};
pub use tiles::{
    JUMBO_TREE_SYNTHETIC_ID, JUMBO_TREE_SYNTHETIC_NAME, MAX_PROPS_PER_TILE,
    MAX_TILE_PROP_LINE_BYTES, MAX_TILES_FILE_BYTES, MAX_TILES_PER_TILESET, MAX_TILESETS_PER_FILE,
    MAX_TOTAL_SPRITES, SEASONAL_JUMBO_TREE_SPRITES, TILES_MAGIC, TileDefinitions, TileSpriteDef,
    WALL_EDGE_NORTH, WALL_EDGE_SE, WALL_EDGE_WEST,
};
pub use vehicles::{VehicleCatalog, VehicleDef, VehiclePartDef};
pub use zlib::{adler32, crc32_ieee, decode_zlib_stored, encode_zlib_stored};
pub use zones::{
    MapZone, MapZoneCatalog, VehicleZoneDistributions, VehicleZoneSpawnEntry, VehicleZoneTable,
};
