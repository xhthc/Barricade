mod house_tiles;
pub(crate) mod native_curtains;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};

use barricade_core::{CELL_SIZE_SQUARES, CHUNK_SIZE_SQUARES, ChunkCoord, SquareCoord, WorldPos};
use barricade_formats::{
    ExtractedContainer, ExtractedDoor, ExtractedLightSwitch, ExtractedRoom, ExtractedStove,
    ExtractedWindow, FormatError, LootTables, LotChunkTiles, LotHeaderFull, NativeMapLoader,
    SynthesizedChunk, TileDefinitions, WALL_EDGE_NORTH, WALL_EDGE_SE, WALL_EDGE_WEST,
    load_spawnpoints_file, room_index_for_square,
};
use tracing::{debug, info, warn};

use crate::storage::crc32;
use crate::world::{SafehouseBounds, SafehouseBuilding};

const CHUNK_CACHE_LIMIT: usize = 512;
const HOUSE_SPAWN: SquareCoord = SquareCoord {
    x: 10695,
    y: 9383,
    z: 0,
};

#[derive(Debug, Clone)]
pub struct LoadedChunk {
    pub wire_bytes: Arc<[u8]>,
    pub doors: Vec<ExtractedDoor>,
    pub containers: Vec<ExtractedContainer>,
    pub windows: Vec<ExtractedWindow>,
    pub stoves: Vec<ExtractedStove>,
    pub light_switches: Vec<ExtractedLightSwitch>,
    pub square_object_counts: HashMap<SquareCoord, u16>,
    pub rooms: Vec<ExtractedRoom>,
    pub square_rooms: HashMap<SquareCoord, String>,
}

/// Evidence for the rope's vertical path. Missing map information is not clear air.
#[derive(Debug, Clone, Copy)]
pub struct RopeTile {
    pub solid_floor: bool,
    pub climbable: bool,
    pub tie: bool,
}

pub struct RopeOpening {
    pub north: bool,
    pub accepts_sheet: bool,
}

/// Indoor room fragment from trusted native cell metadata.
pub struct PopulationRoom {
    pub room_id: i32,
    pub building_id: u64,
    pub z: i8,
    pub area: u32,
    pub local_area: u32,
    pub rooms_in_building: usize,
    pub raw_intensity: u8,
    pub positions: Vec<WorldPos>,
}

pub trait ChunkProvider: Send + Sync {
    fn native_population(&self) -> bool {
        false
    }

    /// The complete native x-major 32x32 intensity grid, or None for explicit fixtures.
    fn population_cell(&self, _coord: ChunkCoord) -> Option<Vec<u8>> {
        None
    }

    /// Walkable outside positions for virtual population materialization.
    fn population_positions(
        &self,
        coord: ChunkCoord,
        wanted: usize,
        _seed: u64,
    ) -> Vec<(WorldPos, i32)> {
        self.zombie_spawns(coord).into_iter().take(wanted).collect()
    }

    fn population_rooms(&self, _coord: ChunkCoord) -> Vec<PopulationRoom> {
        Vec::new()
    }

    /// Identity of the authored building containing this interior square, by cell and building index.
    fn building_at(&self, _square: SquareCoord) -> Option<u64> {
        None
    }

    fn safehouse_building(&self, _square: SquareCoord) -> Option<crate::world::SafehouseBuilding> {
        None
    }

    fn open_door_sheet_inside(
        &self,
        _key: crate::world::ObjectKey,
        _north: bool,
        _actor: WorldPos,
    ) -> Option<bool> {
        None
    }
    fn house_tile_property(&self, _sprite: &str, _key: &str) -> Option<&str> {
        None
    }
    fn rope_opening(&self, key: crate::world::ObjectKey) -> Option<RopeOpening> {
        let obj = self.map_object_at(key)?;
        let has = |k| self.house_tile_property(&obj.sprite_name, k).is_some();
        let hop = (has("HoppableN"), has("HoppableW"));
        let frame = (has("WindowN"), has("WindowW"));
        let (north, west) = match obj.class {
            0 => hop,
            41 => frame,
            18 => (hop.0 || frame.0, hop.1 || frame.1),
            _ => return None,
        };
        (north || west).then_some(RopeOpening {
            north,
            accepts_sheet: obj.class == 41,
        })
    }

    fn map_object_at(&self, _key: crate::world::ObjectKey) -> Option<crate::world::MapObjectSpec> {
        None
    }
    fn tree_at(&self, key: crate::world::ObjectKey) -> Option<crate::world::TreeSpec> {
        self.map_object_at(key)?.tree
    }
    fn house_sprite(&self, _name: &str) -> Option<i32> {
        None
    }
    fn rope_tile(&self, _square: SquareCoord) -> Option<RopeTile> {
        None
    }

    /// IsoRegion square flags, one 8x8 plane per non-negative level.
    fn region_flags(&self, _coord: ChunkCoord) -> Option<Vec<u8>> {
        None
    }

    /// Explicit placements for the first load of a chunk. Native population generation is opt-in.
    fn zombie_spawns(&self, _coord: ChunkCoord) -> Vec<(WorldPos, i32)> {
        Vec::new()
    }

    /// Explicit providers are limited to their placement list. Native maps can sample more tiles.
    fn scaled_zombie_spawns(&self, coord: ChunkCoord, density: f32) -> Vec<(WorldPos, i32)> {
        let mut spawns = self.zombie_spawns(coord);
        spawns.truncate((spawns.len() as f32 * density).round() as usize);
        spawns
    }

    /// One complete zlib stream, before splitting it into SentChunk packets.
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>>;

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        Some(LoadedChunk {
            wire_bytes: self.get_chunk_wire_bytes(coord)?.into(),
            doors: Vec::new(),
            containers: Vec::new(),
            windows: Vec::new(),
            stoves: Vec::new(),
            light_switches: Vec::new(),
            square_object_counts: HashMap::new(),
            rooms: Vec::new(),
            square_rooms: HashMap::new(),
        })
    }

    fn room_name_for_square(&self, _square: SquareCoord) -> Option<String> {
        None
    }

    fn loot_tables(&self) -> Option<&LootTables> {
        None
    }
}

pub use crate::world::{match_container_room, match_container_room_exact};

pub struct NativeMapChunkProvider {
    loader: Mutex<NativeMapLoader>,
    house_tiles: house_tiles::HouseTiles,
    loot_tables: Option<LootTables>,
    cache: Mutex<VecDeque<(ChunkCoord, Arc<LoadedChunk>)>>,
}

impl NativeMapChunkProvider {
    fn new(loader: NativeMapLoader, loot_tables: Option<LootTables>) -> Self {
        Self {
            loader: Mutex::new(loader),
            house_tiles: Default::default(),
            loot_tables,
            cache: Mutex::new(VecDeque::new()),
        }
    }

    pub fn from_game_dir(game_dir: &Path, map_name: &str) -> Result<Self, FormatError> {
        let loader = NativeMapLoader::from_game_dir(game_dir, map_name)?;
        if let Some(tiles) = loader.tile_defs() {
            info!(
                map_name,
                tilesets = tiles.tileset_count(),
                sprites = tiles.len(),
                "loaded native map"
            );
        }
        let loot_tables = LootTables::load_from_game_dir(game_dir)?;
        info!(
            procedural = loot_tables.procedural.len(),
            rooms = loot_tables.rooms.len(),
            "loaded vanilla loot tables"
        );
        let mut provider = Self::new(loader, Some(loot_tables));
        provider.house_tiles = house_tiles::HouseTiles::load(game_dir)?;
        Ok(provider)
    }

    #[must_use]
    pub fn loot_tables(&self) -> Option<&LootTables> {
        self.loot_tables.as_ref()
    }

    /// Resolves the exact `.lotheader`/`.lotpack` room name for a global world `SquareCoord`.
    pub fn room_name_for_square(&self, square: SquareCoord) -> Result<Option<String>, FormatError> {
        self.loader
            .lock()
            .map_err(|_| std::io::Error::other("native map loader lock poisoned"))?
            .room_name_for_square(square)
    }

    /// The stock 42.23 bedroom has a clear path north to a door and an east-facing nightstand.
    pub fn spawn(&self, game_dir: &Path) -> Result<WorldPos, FormatError> {
        let points =
            load_spawnpoints_file(&game_dir.join("media/maps/Muldraugh, KY/spawnpoints.lua"))?;
        let square = HOUSE_SPAWN;
        let invalid = || FormatError::InvalidLayout {
            context: "Muldraugh spawn",
            message: "expected the stock bedroom spawn, door and nightstand".into(),
        };
        let pos = points
            .get("unemployed")
            .ok_or_else(invalid)?
            .iter()
            .map(barricade_formats::SpawnPoint::to_world_pos)
            .find(|p| (p.x, p.y, p.z) == (square.x as f32 + 0.5, square.y as f32 + 0.5, square.z))
            .ok_or_else(invalid)?;
        let chunk = self
            .native_chunk(square.chunk_coord())?
            .ok_or_else(invalid)?;
        let door = SquareCoord {
            y: square.y - 2,
            ..square
        };
        let table = SquareCoord {
            x: square.x - 1,
            y: square.y - 1,
            ..square
        };
        if !chunk.doors.iter().any(|d| d.square == door && d.north)
            || !chunk
                .containers
                .iter()
                .any(|c| c.square == table && c.container_type == "sidetable")
        {
            return Err(invalid());
        }
        Ok(pos)
    }

    fn native_chunk(&self, coord: ChunkCoord) -> Result<Option<SynthesizedChunk>, FormatError> {
        self.loader
            .lock()
            .map_err(|_| std::io::Error::other("native map loader lock poisoned"))?
            .load_chunk(coord)
    }

    fn native_chunk_with_rooms(
        &self,
        coord: ChunkCoord,
    ) -> Result<Option<LoadedChunk>, FormatError> {
        let mut loader = self
            .loader
            .lock()
            .map_err(|_| std::io::Error::other("native map loader lock poisoned"))?;
        let Some(mut chunk) = loader.load_chunk(coord)? else {
            return Ok(None);
        };
        if let Some(defs) = loader.tile_defs() {
            native_curtains::normalize(&mut chunk, defs)?;
        }
        let rooms = loader.load_chunk_rooms(coord)?.unwrap_or_default();
        let square_rooms = loader.load_chunk_square_rooms(coord)?.unwrap_or_default();
        Ok(Some(LoadedChunk {
            wire_bytes: chunk.wire_compressed.into(),
            doors: chunk.doors,
            containers: chunk.containers,
            windows: chunk.windows,
            stoves: chunk.stoves,
            light_switches: chunk.light_switches,
            square_object_counts: chunk.square_object_counts,
            rooms,
            square_rooms,
        }))
    }

    /// Immutable base terrain. Runtime object state is kept in `WorldState`.
    fn shared_chunk(&self, coord: ChunkCoord) -> Option<Arc<LoadedChunk>> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| warn!("chunk cache lock poisoned"))
            .ok()?;
        if let Some(i) = cache.iter().position(|(key, _)| *key == coord) {
            let hit = cache.remove(i)?;
            cache.push_back(hit);
            return cache.back().map(|(_, chunk)| Arc::clone(chunk));
        }
        let loaded = match self.native_chunk_with_rooms(coord) {
            Ok(Some(loaded)) => {
                debug!(
                    ?coord,
                    bytes = loaded.wire_bytes.len(),
                    doors = loaded.doors.len(),
                    containers = loaded.containers.len(),
                    rooms = loaded.rooms.len(),
                    "loaded native chunk"
                );
                loaded
            }
            Ok(None) => {
                debug!(?coord, "missing map cell, using flat terrain");
                FlatWorldChunkProvider.load_chunk(coord)?
            }
            Err(error) => {
                warn!(?coord, %error, "failed to load native chunk");
                return None;
            }
        };
        let chunk = Arc::new(loaded);
        if cache.len() == CHUNK_CACHE_LIMIT {
            cache.pop_front();
        }
        cache.push_back((coord, Arc::clone(&chunk)));
        Some(chunk)
    }

    fn with_tiles<T>(
        &self,
        coord: ChunkCoord,
        visit: impl FnOnce(&LotChunkTiles, &LotHeaderFull, &TileDefinitions, u8) -> T,
    ) -> Result<Option<T>, FormatError> {
        let mut loader = self
            .loader
            .lock()
            .map_err(|_| std::io::Error::other("native map loader lock poisoned"))?;
        let Some(intensity) = loader.chunk_zombie_intensity(coord)? else {
            return Ok(None);
        };
        Ok(loader
            .with_chunk_tiles(coord, |tiles, header, defs| {
                defs.map(|defs| visit(tiles, header, defs, intensity))
            })?
            .flatten())
    }
}

pub(crate) fn zombie_outfit(roll: u32) -> i32 {
    // 42.23 PersistentOutfits registers sorted female names first. Generic01..05 fit both sexes.
    let female = (roll & 1) << 31;
    let outfit = 64 + (roll / 2) % 5;
    let seed = 1 + (roll / 10) % 500;
    (female | (outfit << 16) | seed) as i32
}

pub(super) fn building_key(cell: barricade_core::CellCoord, index: usize) -> u64 {
    let packed = (u64::from(cell.x as u32) << 32) | u64::from(cell.y as u32);
    barricade_formats::loot::mix64(packed) ^ index as u64
}

/// Derive the entire authored building from the map's cell header, not client bounds
/// or the rooms visible in a single streamed chunk.
fn building_from_map(
    square: SquareCoord,
    tiles: &LotChunkTiles,
    header: &LotHeaderFull,
) -> Option<SafehouseBuilding> {
    let room_id = room_index_for_square(
        header,
        tiles,
        square.x.rem_euclid(CHUNK_SIZE_SQUARES) as u8,
        square.y.rem_euclid(CHUNK_SIZE_SQUARES) as u8,
        square.z,
    )?;
    let building = header
        .buildings
        .iter()
        .find(|building| building.room_ids.contains(&room_id))?;
    let cell = square.cell_coord();
    let origin_x = cell.x.checked_mul(CELL_SIZE_SQUARES)?;
    let origin_y = cell.y.checked_mul(CELL_SIZE_SQUARES)?;
    let mut names = Vec::new();
    let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for id in &building.room_ids {
        let room = header.rooms.get(usize::try_from(*id).ok()?)?;
        names.push(room.name.clone());
        for rect in &room.rects {
            if rect.width <= 0 || rect.height <= 0 {
                return None;
            }
            left = left.min(rect.x);
            top = top.min(rect.y);
            right = right.max(rect.x.checked_add(rect.width)?);
            bottom = bottom.max(rect.y.checked_add(rect.height)?);
        }
    }
    let bounds = SafehouseBounds {
        x: origin_x.checked_add(left)?,
        y: origin_y.checked_add(top)?,
        w: right.checked_sub(left)?,
        h: bottom.checked_sub(top)?,
    };
    (bounds.valid() && bounds.contains_square(square)).then_some(SafehouseBuilding {
        bounds,
        room_names: names,
    })
}

impl ChunkProvider for NativeMapChunkProvider {
    fn native_population(&self) -> bool {
        true
    }

    fn population_cell(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        self.with_tiles(coord, |_, header, _, _| {
            if header.zombie_intensity.len() == 1024 {
                header.zombie_intensity.clone()
            } else {
                vec![0; 1024]
            }
        })
        .ok()
        .flatten()
    }

    fn population_positions(
        &self,
        coord: ChunkCoord,
        wanted: usize,
        seed: u64,
    ) -> Vec<(WorldPos, i32)> {
        self.with_tiles(coord, |tiles, header, defs, _| {
            let hash = barricade_formats::loot::mix64(
                seed ^ ((coord.x as u32 as u64) << 32 | coord.y as u32 as u64),
            );
            let mut out = Vec::new();
            for i in 0..64 {
                let slot = (hash as u32).wrapping_add(i * 37) % 64;
                let (lx, ly) = ((slot % 8) as u8, (slot / 8) as u8);
                if !tiles.is_outdoor_walkable(header, defs, lx, ly, 0) {
                    continue;
                }
                let x = coord
                    .x
                    .saturating_mul(CHUNK_SIZE_SQUARES)
                    .saturating_add(i32::from(lx));
                let y = coord
                    .y
                    .saturating_mul(CHUNK_SIZE_SQUARES)
                    .saturating_add(i32::from(ly));
                let roll = barricade_formats::loot::mix64(hash ^ u64::from(slot));
                out.push((
                    WorldPos {
                        x: x as f32 + 0.5,
                        y: y as f32 + 0.5,
                        z: 0,
                    },
                    zombie_outfit(roll as u32),
                ));
                if out.len() >= wanted {
                    break;
                }
            }
            out
        })
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    fn population_rooms(&self, coord: ChunkCoord) -> Vec<PopulationRoom> {
        self.with_tiles(coord, |tiles, header, defs, intensity| {
            use barricade_formats::room_index_for_square;
            let mut result = std::collections::BTreeMap::<i32, PopulationRoom>::new();
            let cell = coord.cell_coord();
            for square in &tiles.squares {
                let Some(room_id) =
                    room_index_for_square(header, tiles, square.local_x, square.local_y, square.z)
                else {
                    continue;
                };
                let Some(room) = usize::try_from(room_id)
                    .ok()
                    .and_then(|i| header.rooms.get(i))
                else {
                    continue;
                };
                let building = header
                    .buildings
                    .iter()
                    .enumerate()
                    .find(|(_, b)| b.room_ids.contains(&room_id));
                let (building_id, rooms) = building.map_or_else(
                    || {
                        (
                            building_key(
                                cell,
                                header.buildings.len().saturating_add(room_id as usize),
                            ),
                            1,
                        )
                    },
                    |(i, b)| (building_key(cell, i), b.room_ids.len()),
                );
                let area = room
                    .rects
                    .iter()
                    .map(|r| (r.width.max(0) as u32).saturating_mul(r.height.max(0) as u32))
                    .fold(0u32, u32::saturating_add);
                let r = result.entry(room_id).or_insert_with(|| PopulationRoom {
                    room_id,
                    building_id,
                    z: square.z,
                    area,
                    local_area: 0,
                    rooms_in_building: rooms,
                    raw_intensity: room.rects.iter().map(|r| (r.x, r.y)).min().map_or(
                        intensity,
                        |(x, y)| {
                            header.chunk_zombie_intensity(
                                x.div_euclid(8) as u8,
                                y.div_euclid(8) as u8,
                            )
                        },
                    ),
                    positions: Vec::new(),
                });
                r.local_area = r.local_area.saturating_add(1);
                let mut floor = false;
                let mut blocked = false;
                for &tid in &square.tile_indices {
                    let Some(def) = header
                        .tile_names
                        .get(tid)
                        .and_then(|name| defs.get_by_name(name))
                    else {
                        blocked = true;
                        break;
                    };
                    blocked |= def.is_door()
                        || def.is_window()
                        || def.wall_edges != 0
                        || def.tree_logs.is_some()
                        || self.house_tiles.find(&def.name).is_some_and(|f| f.blocked);
                    floor |= def.is_solid_floor;
                }
                if floor && !blocked {
                    r.positions.push(WorldPos {
                        x: (coord.x * CHUNK_SIZE_SQUARES + i32::from(square.local_x)) as f32 + 0.5,
                        y: (coord.y * CHUNK_SIZE_SQUARES + i32::from(square.local_y)) as f32 + 0.5,
                        z: square.z,
                    });
                }
            }
            result.into_values().collect()
        })
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    fn safehouse_building(&self, square: SquareCoord) -> Option<crate::world::SafehouseBuilding> {
        self.with_tiles(square.chunk_coord(), |tiles, header, _, _| {
            building_from_map(square, tiles, header)
        })
        .ok()
        .flatten()
        .flatten()
    }

    fn building_at(&self, square: SquareCoord) -> Option<u64> {
        self.with_tiles(square.chunk_coord(), |tiles, header, _, _| {
            let lx = square.x.rem_euclid(CHUNK_SIZE_SQUARES) as u8;
            let ly = square.y.rem_euclid(CHUNK_SIZE_SQUARES) as u8;
            let room = barricade_formats::room_index_for_square(header, tiles, lx, ly, square.z)?;
            let index = header
                .buildings
                .iter()
                .position(|b| b.room_ids.contains(&room))?;
            Some(building_key(square.cell_coord(), index))
        })
        .ok()
        .flatten()
        .flatten()
    }
    fn open_door_sheet_inside(
        &self,
        key: crate::world::ObjectKey,
        north: bool,
        actor: WorldPos,
    ) -> Option<bool> {
        let closed = self.map_object_at(key)?;
        if closed.class != 17 {
            return None;
        }
        let loader = self.loader.lock().ok()?;
        let defs = loader.tile_defs()?;
        let open = defs.get_by_id(defs.get_by_id(closed.sprite_id)?.door_open_sprite_id())?;
        let flags = self.house_tiles.find(&open.name)?;
        Some(flags.open_door_inside(
            north,
            actor.x.floor() as i32,
            actor.y.floor() as i32,
            key.square,
        ))
    }
    fn house_tile_property(&self, sprite: &str, key: &str) -> Option<&str> {
        self.house_tiles.find(sprite)?.property(key)
    }
    fn map_object_at(&self, key: crate::world::ObjectKey) -> Option<crate::world::MapObjectSpec> {
        self.with_tiles(key.square.chunk_coord(), |tiles, header, defs, _| {
            crate::world::barricades::native_object(key, tiles, header, defs)
        })
        .ok()
        .flatten()
        .flatten()
    }
    fn house_sprite(&self, name: &str) -> Option<i32> {
        self.loader
            .lock()
            .ok()?
            .tile_defs()?
            .sprite_id_by_name(name)
    }

    fn rope_tile(&self, square: SquareCoord) -> Option<RopeTile> {
        self.with_tiles(square.chunk_coord(), |tiles, header, _defs, _| {
            let x = square.x.rem_euclid(CHUNK_SIZE_SQUARES) as u8;
            let y = square.y.rem_euclid(CHUNK_SIZE_SQUARES) as u8;
            let tile = tiles
                .squares
                .iter()
                .find(|t| (t.local_x, t.local_y, t.z) == (x, y, square.z));
            let mut result = RopeTile {
                solid_floor: false,
                climbable: true,
                tie: false,
            };
            if let Some(tile) = tile {
                for &i in &tile.tile_indices {
                    let flags = self.house_tiles.find(header.tile_names.get(i)?)?;
                    result.solid_floor |= flags.floor;
                    result.climbable &= !flags.blocked;
                    result.tie |= flags.tie;
                }
            }
            if square.z == 0 && !result.solid_floor && header.min_level < 0 {
                return None;
            }
            Some(result)
        })
        .ok()
        .flatten()
        .flatten()
    }

    fn region_flags(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        self.with_tiles(coord, |tiles, header, defs, _| {
            // IsoRegions.calculateSquareFlags: N/W walls, openings and solid floor.
            let mut flags = vec![0; 64];
            for sq in tiles
                .squares
                .iter()
                .filter(|sq| (0..=barricade_core::MAX_Z_LEVEL).contains(&sq.z))
            {
                let z = sq.z as usize;
                if flags.len() < (z + 1) * 64 {
                    flags.resize((z + 1) * 64, 0);
                }
                let i = z * 64 + usize::from(sq.local_y) * 8 + usize::from(sq.local_x);
                let Some(flag) = flags.get_mut(i) else {
                    continue;
                };
                let mut walls = 0;
                for &index in &sq.tile_indices {
                    let Some(def) = header
                        .tile_names
                        .get(index)
                        .and_then(|name| defs.get_by_name(name))
                    else {
                        continue;
                    };
                    walls |= def.wall_edges;
                    if def.is_solid_floor {
                        *flag |= 0x10;
                    }
                    if def.is_door_north || def.is_window_north {
                        *flag |= 0x05;
                    }
                    if def.is_door_west || def.is_window_west {
                        *flag |= 0x0a;
                    }
                }
                if walls & WALL_EDGE_NORTH != 0 {
                    *flag |= 1;
                }
                if walls & (WALL_EDGE_WEST | WALL_EDGE_SE) == WALL_EDGE_WEST {
                    *flag |= 2;
                }
            }
            flags
        })
        .unwrap_or_else(|error| {
            warn!(?coord, %error, "failed to read IsoRegion tiles");
            None
        })
    }

    fn zombie_spawns(&self, coord: ChunkCoord) -> Vec<(WorldPos, i32)> {
        self.scaled_zombie_spawns(coord, 1.0)
    }

    fn scaled_zombie_spawns(&self, coord: ChunkCoord, density: f32) -> Vec<(WorldPos, i32)> {
        self.with_tiles(coord, |tiles, header, defs, intensity| {
            let seed = (coord.x as u32).wrapping_mul(0x9e37_79b9)
                ^ (coord.y as u32).wrapping_mul(0x85eb_ca6b);
            // Stochastic rounding keeps fractional populations in low-intensity chunks.
            let count =
                (f32::from(intensity) * density + (seed & 0xffff) as f32 / 65536.0) as usize;
            if count == 0 {
                return Vec::new();
            }
            let mut spawns = Vec::new();
            // An odd stride visits each tile of the 8x8 chunk exactly once.
            for i in 0..64 {
                let slot = (seed >> 16).wrapping_add(i * 37) % 64;
                let (lx, ly) = ((slot % 8) as u8, (slot / 8) as u8);
                let x = coord
                    .x
                    .saturating_mul(CHUNK_SIZE_SQUARES)
                    .saturating_add(i32::from(lx));
                let y = coord
                    .y
                    .saturating_mul(CHUNK_SIZE_SQUARES)
                    .saturating_add(i32::from(ly));
                if (x.abs_diff(HOUSE_SPAWN.x) as f32).hypot(y.abs_diff(HOUSE_SPAWN.y) as f32) <= 8.0
                    || !tiles.is_outdoor_walkable(header, defs, lx, ly, 0)
                {
                    continue;
                }
                let pos = WorldPos {
                    x: x as f32 + 0.5,
                    y: y as f32 + 0.5,
                    z: 0,
                };
                spawns.push((pos, zombie_outfit(seed.wrapping_add(slot))));
                if spawns.len() == count {
                    break;
                }
            }
            spawns
        })
        .unwrap_or_else(|error| {
            warn!(?coord, %error, "failed to read zombie spawn tiles");
            None
        })
        .unwrap_or_default()
    }

    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        Some(self.shared_chunk(coord)?.wire_bytes.to_vec())
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        Some(self.shared_chunk(coord)?.as_ref().clone())
    }

    fn room_name_for_square(&self, square: SquareCoord) -> Option<String> {
        self.room_name_for_square(square).ok().flatten()
    }

    fn loot_tables(&self) -> Option<&LootTables> {
        self.loot_tables.as_ref()
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FlatWorldChunkProvider;

impl ChunkProvider for FlatWorldChunkProvider {
    fn get_chunk_wire_bytes(&self, _coord: ChunkCoord) -> Option<Vec<u8>> {
        // RequestZipList binds the coordinates to a request ID outside the record.
        static WIRE: LazyLock<Option<Vec<u8>>> = LazyLock::new(flat_chunk);
        WIRE.clone()
    }
}

fn flat_chunk() -> Option<Vec<u8>> {
    // floors_exterior_natural_01_0: base tileset 21, zero-based sheet and tile.
    const FLOOR: u32 = (21 - 1) << 10;
    const SOIL: u8 = 10;

    // Single-level v253 layout observed in b4223_m1_flow event #5523.
    let mut body = vec![0, 0x0f, 0, 1, 0x1f, 0, 0];
    body.extend([0; 12]); // max Z, min Z, blood splat count
    for _ in 0..CHUNK_SIZE_SQUARES.pow(2) {
        body.extend((1u64 << 32).to_be_bytes()); // Z mask starts at -32
        body.extend([3, 0, SOIL, 0]); // initialized square, no erosion categories
        // Tile _0 has grass properties but no texture in 42.23.0 Tiles2x.floor.
        // Keep it as getFloor() and draw the packed _17 surface above it.
        body.push(0x13);
        for sprite in [FLOOR, FLOOR + 17] {
            body.extend([0, 1, 0]);
            body.extend(sprite.to_be_bytes());
            body.push(0);
        }
        body.push(0);
    }
    body.push(1); // initialized chunk erosion data
    body.extend([0; 8]);
    body.extend(0.625f32.to_be_bytes());
    body.extend(0.625f32.to_be_bytes());
    body.push(SOIL);
    body.extend([0; 4]);
    body.extend((-1i32).to_be_bytes()); // no loot respawn
    body.extend([0; 2]);

    // RFC 1950 with one final stored DEFLATE block. Only LEN and NLEN are LE.
    let len = u16::try_from(17 + body.len()).ok()?;
    let mut wire = Vec::with_capacity(usize::from(len) + 11);
    wire.extend([0x78, 0x01, 0x01]);
    wire.extend(len.to_le_bytes());
    wire.extend((!len).to_le_bytes());
    let start = wire.len();
    wire.push(0);
    wire.extend(253i32.to_be_bytes());
    wire.extend(i32::from(len).to_be_bytes());
    wire.extend(u64::from(crc32(&body)).to_be_bytes());
    wire.extend(body);

    let (mut a, mut b) = (1u32, 0u32);
    for &byte in wire.iter().skip(start) {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    wire.extend(((b << 16) | a).to_be_bytes());
    Some(wire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_outfits_use_both_sexes_and_one_based_seed_slots() {
        assert_eq!(zombie_outfit(0).to_be_bytes(), [0, 0x40, 0, 1]);
        assert_eq!(zombie_outfit(1).to_be_bytes(), [0x80, 0x40, 0, 1]);
        assert_eq!(zombie_outfit(4999).to_be_bytes(), [0x80, 0x44, 1, 0xf4]);
        assert_eq!(zombie_outfit(5000), zombie_outfit(0));
    }

    #[test]
    fn native_wire_cache_shares_hits_and_evicts_the_least_recently_used() {
        let dir = crate::common::TestDir::new();
        let native = NativeMapChunkProvider::new(NativeMapLoader::new(dir.0.clone()), None);
        let get = |x| {
            Arc::clone(
                &native
                    .load_chunk(ChunkCoord { x, y: 0 })
                    .unwrap()
                    .wire_bytes,
            )
        };
        let first = get(0);
        let second = get(1);
        for x in 2..512 {
            get(x);
        }
        assert!(std::sync::Arc::ptr_eq(&first, &get(0)));
        get(512);
        assert!(std::sync::Arc::ptr_eq(&first, &get(0)));
        assert!(!std::sync::Arc::ptr_eq(&second, &get(1)));
        assert_eq!(native.cache.lock().unwrap().len(), 512);
    }

    #[test]
    #[ignore = "requires local Project Zomboid 42.23.0"]
    fn muldraugh_zombies_are_deterministic_outdoors_and_clear_of_spawn() {
        use barricade_formats::{parse_lotheader_full, parse_lotpack_chunk};
        let game = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
        let native = NativeMapChunkProvider::from_game_dir(&game, "Muldraugh, KY").unwrap();
        let dir = game.join("media/maps/Muldraugh, KY");
        let header =
            parse_lotheader_full(&std::fs::read(dir.join("41_36.lotheader")).unwrap()).unwrap();
        let pack = std::fs::read(dir.join("world_41_36.lotpack")).unwrap();
        let spawn = native.spawn(&game).unwrap();
        let flags = native.region_flags(HOUSE_SPAWN.chunk_coord()).unwrap();
        assert_eq!(flags[7 + 7 * 8], 0x10);
        assert_eq!(flags[7 + 5 * 8] & 0x15, 0x15);
        let mut occupied = std::collections::HashSet::new();
        for x in 1330..=1342 {
            for y in 1166..=1178 {
                let coord = ChunkCoord { x, y };
                let spawns = native.zombie_spawns(coord);
                assert_eq!(spawns, native.zombie_spawns(coord));
                let tiles =
                    parse_lotpack_chunk(&pack, &header, (x % 32) as u8, (y % 32) as u8).unwrap();
                assert!(
                    spawns.len()
                        <= usize::from(
                            header.chunk_zombie_intensity(tiles.local_cx, tiles.local_cy)
                        )
                );
                let loader = native.loader.lock().unwrap();
                for (pos, _) in spawns {
                    assert_eq!(pos.z, 0);
                    assert!((pos.x - spawn.x).hypot(pos.y - spawn.y) > 8.0);
                    let square = SquareCoord {
                        x: pos.x as i32,
                        y: pos.y as i32,
                        z: 0,
                    };
                    assert!(occupied.insert(square));
                    assert_eq!(square.chunk_coord(), coord);
                    assert!(tiles.is_outdoor_walkable(
                        &header,
                        loader.tile_defs().unwrap(),
                        (square.x % 8) as u8,
                        (square.y % 8) as u8,
                        0
                    ));
                }
            }
        }
        assert!(!occupied.is_empty());
    }

    #[test]
    fn only_missing_cells_fall_back_to_flat_terrain() {
        let dir = crate::common::TestDir::new();
        let native = NativeMapChunkProvider::new(NativeMapLoader::new(dir.0.clone()), None);
        let missing = ChunkCoord { x: -1, y: -1 };
        let loaded = native.load_chunk(missing).unwrap();
        assert_eq!(loaded.wire_bytes.as_ref(), chunk(-1, -1));
        assert!(loaded.doors.is_empty() && loaded.containers.is_empty() && loaded.rooms.is_empty());
        assert_eq!(
            native.get_chunk_wire_bytes(missing),
            Some(loaded.wire_bytes.to_vec())
        );

        std::fs::write(dir.0.join("0_0.lotheader"), b"corrupt").unwrap();
        std::fs::write(dir.0.join("world_0_0.lotpack"), b"corrupt").unwrap();
        assert!(native.load_chunk(ChunkCoord { x: 0, y: 0 }).is_none());
    }

    #[test]
    #[ignore = "requires local Project Zomboid 42.23.0"]
    fn muldraugh_spawn_and_neighborhood() {
        use barricade_formats::{
            decode_zlib_stored, parse_lotheader_full, parse_lotpack_chunk, verify_iso_chunk_42_23,
        };
        let game = std::env::var_os("PZ_GAME_DIR")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                panic!("PZ_GAME_DIR is not set; run with PZ_GAME_DIR=\"<path-to-ProjectZomboid>\"")
            });
        let native = NativeMapChunkProvider::from_game_dir(&game, "Muldraugh, KY").unwrap();
        let pos = native.spawn(&game).unwrap();
        assert_eq!((pos.x, pos.y, pos.z), (10695.5, 9383.5, 0));
        let center = ChunkCoord { x: 1336, y: 1172 };
        let spawn = native.load_chunk(center).unwrap();
        let door = spawn
            .doors
            .iter()
            .find(|d| (d.square.x, d.square.y, d.square.z) == (10695, 9381, 0))
            .unwrap();
        assert!(door.north && door.obj_index == 4);
        let mut nearby = spawn.containers.iter().filter(|c| {
            let s = c.square;
            s.z == 0 && (s.x - 10695).pow(2) + (s.y - 9383).pow(2) <= 2
        });
        let table = nearby.next().unwrap();
        assert!(nearby.next().is_none());
        assert_eq!((table.square.x, table.square.y), (10694, 9382));
        assert_eq!((table.obj_index, table.index), (4, 0));
        assert_eq!(table.container_type, "sidetable");

        let dir = game.join("media/maps/Muldraugh, KY");
        let header =
            parse_lotheader_full(&std::fs::read(dir.join("41_36.lotheader")).unwrap()).unwrap();
        let pack = std::fs::read(dir.join("world_41_36.lotpack")).unwrap();
        let tiles = parse_lotpack_chunk(&pack, &header, 24, 20).unwrap();
        {
            let loader = native.loader.lock().unwrap();
            let defs = loader.tile_defs().unwrap();
            assert!(!defs.get_by_name(&door.sprite_name).unwrap().is_door_locked);
            // From the spawn (7, 7), one step north reaches both the door and the nightstand.
            for y in [7, 6] {
                let square = tiles
                    .squares
                    .iter()
                    .find(|s| (s.local_x, s.local_y, s.z) == (7, y, 0))
                    .unwrap();
                assert_eq!(square.tile_indices.len(), 1);
                let name = &header.tile_names[square.tile_indices[0]];
                assert!(defs.get_by_name(name).unwrap().is_solid_floor);
            }
        }

        let flat = chunk(center.x, center.y);
        let mut totals = [0; 5];
        let mut world = crate::world::WorldState::default();
        for x in center.x - 6..=center.x + 6 {
            for y in center.y - 6..=center.y + 6 {
                let coord = ChunkCoord { x, y };
                let loaded = native.load_chunk(coord).unwrap();
                assert_ne!(loaded.wire_bytes.as_ref(), flat);
                let stats =
                    verify_iso_chunk_42_23(&decode_zlib_stored(&loaded.wire_bytes).unwrap())
                        .unwrap();
                assert_eq!(stats.door_count, loaded.doors.len());
                assert_eq!(stats.container_count, loaded.containers.len());
                totals[0] += 1;
                totals[1] += stats.door_count;
                totals[2] += stats.container_count;
                totals[3] += stats.window_count;
                totals[4] += stats.tree_count;
                world
                    .register_chunk(coord, loaded.doors, loaded.containers, pos)
                    .unwrap();
            }
        }
        // A newly synthesized world uses seed zero. The same 169 chunks in the stock
        // save contain 28 trees under its recorded seed (see the formats parity test).
        assert_eq!(totals, [169, 69, 243, 76, 29]);
        assert_eq!(world.doors().len(), 69);
        assert!(world.door_for_object(door.square, 4).is_some());
        let key = crate::world::ContainerKey::object(table.square, 4, 0);
        assert!(world.known_container(key));
        assert_eq!(world.items_in_container(key).len(), 2);
    }

    fn chunk(x: i32, y: i32) -> Vec<u8> {
        FlatWorldChunkProvider
            .get_chunk_wire_bytes(ChunkCoord { x, y })
            .unwrap()
    }

    fn inflate_stored(wire: &[u8]) -> &[u8] {
        assert_eq!(&wire[..3], &[0x78, 0x01, 0x01]);
        let len = u16::from_le_bytes(wire[3..5].try_into().unwrap());
        assert_eq!(&wire[5..7], &(!len).to_le_bytes());
        let (record, trailer) = wire[7..].split_at(usize::from(len));
        let mut a = 1u32;
        let mut b = 0u32;
        for &byte in record {
            a = (a + u32::from(byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        assert_eq!(trailer, &((b << 16) | a).to_be_bytes());
        record
    }

    #[test]
    fn stored_chunk_has_v253_header_and_valid_checksums() {
        let wire = chunk(0, 0);
        let record = inflate_stored(&wire);
        let header = barricade_formats::parse_chunk_bin_header(record).unwrap();
        assert_eq!(header.world_version, 253);
        assert_eq!(header.payload_len + 9, record.len());
        // Independent zlib.crc32(record[17:]) and zlib.adler32(record).
        assert_eq!(&record[9..17], &0x4a3f_0843u64.to_be_bytes());
        assert_eq!(&wire[wire.len() - 4..], &0x02d7_3c8du32.to_be_bytes());
    }

    #[test]
    fn all_64_columns_have_a_grass_floor_and_visible_surface_at_z_zero() {
        let wire = chunk(-1, -32);
        let record = inflate_stored(&wire);
        assert_eq!(&record[24..32], &[0; 8]);
        let (columns, rest) = record[36..record.len() - 28].as_chunks::<30>();
        assert!(rest.is_empty());
        assert_eq!(columns.len(), 64);
        for column in columns {
            assert_eq!(&column[..8], &(1u64 << 32).to_be_bytes());
            assert_eq!(&column[12..16], &[0x13, 0, 1, 0]);
            assert_eq!(&column[16..20], &0x5000u32.to_be_bytes());
            assert_eq!(&column[20..24], &[0, 0, 1, 0]);
            assert_eq!(&column[24..28], &0x5011u32.to_be_bytes());
            assert_eq!(&column[28..], &[0, 0]);
        }
    }

    #[test]
    fn flat_world_is_deterministic_across_signed_coordinates() {
        let first = chunk(-1, -32);
        assert_eq!(chunk(-1, -32), first);
        assert_eq!(chunk(1337, 1172), first);
        assert_eq!(chunk(i32::MIN, i32::MAX), first);
    }

    #[test]
    fn container_room_matcher_prefers_exact_loot_table_room_then_dominant_floor_then_all() {
        let mut tables = LootTables::default();
        tables.rooms.insert(
            ("kitchen".into(), "fridge".into()),
            barricade_formats::RoomContainerLoot {
                room: "kitchen".into(),
                container: "fridge".into(),
                procedural_lists: Vec::new(),
                direct_rolls: 1,
                direct_items: Vec::new(),
            },
        );
        let rooms = vec![
            ExtractedRoom {
                room_id: 1,
                name: "bedroom".into(),
                z: 0,
                square_count: 30,
            },
            ExtractedRoom {
                room_id: 2,
                name: "kitchen".into(),
                z: 0,
                square_count: 14,
            },
            ExtractedRoom {
                room_id: 3,
                name: "attic".into(),
                z: 1,
                square_count: 40,
            },
        ];
        let mk = |z, kind: &str| ExtractedContainer {
            square: SquareCoord { x: 10, y: 10, z },
            obj_index: 1,
            index: 0,
            container_type: kind.into(),
            sprite_name: String::new(),
        };
        assert_eq!(
            match_container_room(&mk(0, "fridge"), &rooms, Some(&tables)),
            "kitchen"
        );
        assert_eq!(
            match_container_room(&mk(0, "wardrobe"), &rooms, Some(&tables)),
            "bedroom"
        );
        assert_eq!(
            match_container_room(&mk(1, "crate"), &rooms, Some(&tables)),
            "attic"
        );
        assert_eq!(
            match_container_room(&mk(2, "crate"), &rooms, Some(&tables)),
            "all"
        );
    }
}
