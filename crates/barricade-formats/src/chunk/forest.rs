//! Build 42.23 forest markers are placement candidates in a 2×2 chunk area.

use std::collections::HashMap;

use barricade_core::ChunkCoord;

use crate::error::FormatError;
use crate::lotpack::{LotChunkTiles, LotHeaderFull, MAX_TILES_PER_SQUARE};
use crate::tiles::{JUMBO_TREE_SYNTHETIC_NAME, TileDefinitions};

use super::biome;

// (weight in percent, footprint width, trunk sprite). The two 2×2 variants are consecutive.
type Feature = (u8, usize, i32);
const GRASS: i32 = 0x101c00;
const BUSH: i32 = 0x102c00;
const STONE: i32 = 0x48828;
const BUSHES: [i32; 16] = [
    67, 69, 70, 72, 73, 75, 76, 79, 99, 101, 102, 104, 105, 107, 108, 111,
];

// BiomeMapConfig red channel and the ordered TREE feature weights of the stock map biomes.
fn features(biome: u8) -> &'static [Feature] {
    match biome {
        230 => &[
            (15, 5, 0x200e00),
            (20, 3, 0x202800),
            (5, 2, 0x281000),
            (5, 1, BUSH),
            (5, 1, STONE),
            (5, 2, 0x280a00),
            (5, 3, 0x202200),
            (7, 5, 0x200800),
            (5, 2, 0x280e00),
            (5, 3, 0x202600),
            (8, 5, 0x200c00),
            (5, 2, 0x280200),
            (5, 3, 0x201a00),
            (5, 5, 0x200200),
        ],
        179 => &[
            (10, 3, 0x202400),
            (5, 5, 0x200a00),
            (15, 2, 0x280c00),
            (15, 2, 0x280800),
            (5, 5, 0x200600),
            (10, 3, 0x202000),
            (15, 2, 0x280600),
            (10, 3, 0x201e00),
            (5, 5, 0x201600),
            (10, 1, GRASS),
        ],
        217 => &[
            (30, 5, 0x200e00),
            (40, 3, 0x202800),
            (10, 2, 0x281000),
            (10, 1, BUSH),
            (10, 1, STONE),
        ],
        204 => &[
            (10, 2, 0x281400),
            (10, 3, 0x201e00),
            (15, 5, 0x201400),
            (10, 2, 0x280e00),
            (10, 3, 0x202600),
            (15, 5, 0x200c00),
            (10, 2, 0x280600),
            (10, 3, 0x201e00),
            (10, 5, 0x201600),
        ],
        128 | 141 | 192 => &[
            (5, 2, 0x281400),
            (5, 3, 0x201e00),
            (8, 5, 0x201400),
            (10, 2, 0x280e00),
            (10, 3, 0x202600),
            (15, 5, 0x200c00),
            (5, 2, 0x280600),
            (5, 3, 0x201e00),
            (5, 5, 0x201600),
            (5, 2, 0x280a00),
            (10, 3, 0x202200),
            (7, 5, 0x200800),
            (5, 2, 0x280200),
            (5, 3, 0x201a00),
            (5, 5, 0x200200),
        ],
        243 => &[
            (10, 2, 0x280a00),
            (10, 3, 0x202200),
            (15, 5, 0x200800),
            (10, 2, 0x280e00),
            (10, 3, 0x202600),
            (15, 5, 0x200c00),
            (10, 2, 0x280200),
            (10, 3, 0x201a00),
            (10, 5, 0x200200),
        ],
        _ => &[],
    }
}

// WorldGenParams.getRandom seeds java.util.Random from two signed nextLong values.
struct Random(u64);

impl Random {
    const MULTIPLIER: u64 = 0x5deece66d;

    fn next(&mut self, bits: u32) -> u32 {
        self.0 = self.0.wrapping_mul(Self::MULTIPLIER).wrapping_add(11) & ((1 << 48) - 1);
        (self.0 >> (48 - bits)) as u32
    }

    fn at(seed: i32, x: i32, y: i32) -> Self {
        let seed = seed as u64;
        let mut r = Self(seed ^ Self::MULTIPLIER);
        let mut axis = |v: i32| {
            let long = (u64::from(r.next(32)) << 32).wrapping_add(r.next(32) as i32 as u64);
            // genMapSquare passes the world coordinate plus the chunk origin.
            long.wrapping_mul(v.wrapping_add(v & !7) as u64)
        };
        Self(axis(x) ^ axis(y) ^ seed ^ Self::MULTIPLIER)
    }

    fn variant(&mut self, sprite: i32) -> i32 {
        match sprite {
            BUSH => BUSH + BUSHES[self.next(4) as usize & 15],
            GRASS => GRASS + (self.next(31) % 6) as i32,
            STONE => STONE + self.next(4) as i32,
            _ => sprite + self.next(1) as i32,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Square {
    biome: u8,
    natural: bool,
    marker: bool,
    pending: Option<i32>,
}

// The pending grid uses the same X-major order as lotpack columns.
type Area = [[Square; 16]; 16];

fn place(grid: &mut Area, x: usize, y: usize, rng: &mut Random) -> Option<i32> {
    let sq = grid.get(x)?.get(y)?;
    let choices = features(sq.biome);
    let mut limit = 8;
    let mut retry_corner = true;
    while limit > 0 {
        let eligible = choices.iter().filter(|(_, side, _)| *side <= limit);
        let total: u32 = eligible.clone().map(|&(p, _, _)| u32::from(p)).sum();
        let mut roll = (rng.next(24) * total) >> 24;
        let &(_, side, sprite) = eligible.into_iter().find(|&&(weight, _, _)| {
            let hit = roll < u32::from(weight);
            roll = roll.saturating_sub(u32::from(weight));
            hit
        })?;
        let variant = rng.variant(sprite);
        limit /= 2;
        if x + side > 16 || y + side > 16 {
            continue;
        }
        let columns = grid.get_mut(x..x + side)?;
        if columns.iter().any(|col| {
            col.iter()
                .skip(y)
                .take(side)
                .any(|s| !s.natural || s.pending.is_some_and(|id| id != 0))
        }) {
            continue;
        }
        if side == 1 {
            return Some(variant);
        }
        for (i, col) in columns.iter_mut().enumerate() {
            for (j, cell) in col.iter_mut().skip(y).take(side).enumerate() {
                // 5×5 corners are $any. Other non-trunk squares defer to the subbiome.
                cell.pending = if side == 5 && matches!(i, 0 | 4) && matches!(j, 0 | 4) {
                    None
                } else {
                    Some(0)
                };
            }
        }
        if side == 2 {
            return Some(variant);
        }
        columns.get_mut(side / 2)?.get_mut(y + side / 2)?.pending = Some(sprite);
        if side == 5 && retry_corner {
            retry_corner = false;
            limit = 8;
            continue;
        }
        break;
    }
    None
}

pub(super) struct Forest {
    pixels: Vec<u8>,
    names: Vec<String>,
    indices: HashMap<i32, usize>,
    areas: HashMap<(u8, u8), Box<[Option<i32>; 256]>>,
}

impl Forest {
    pub(super) fn new(bytes: &[u8]) -> Result<Self, FormatError> {
        let pixels = biome::decode(bytes).ok_or_else(|| FormatError::InvalidLayout {
            context: "biome raster",
            message: "invalid or unsupported 42.23 biome PNG".into(),
        })?;
        Ok(Self {
            pixels,
            names: Vec::new(),
            indices: HashMap::new(),
            areas: HashMap::new(),
        })
    }

    /// Make generated names visible to the visitor, never to the raw lotpack parser.
    pub(super) fn with_names<T>(
        &mut self,
        header: &mut LotHeaderFull,
        visit: impl FnOnce(&LotHeaderFull) -> T,
    ) -> T {
        let added = self.names.len();
        header.tile_names.append(&mut self.names);
        let result = visit(header);
        self.names
            .extend((0..added).filter_map(|_| header.tile_names.pop()));
        self.names.reverse();
        result
    }

    pub(super) fn apply(
        &mut self,
        tiles: &mut LotChunkTiles,
        header: &LotHeaderFull,
        coord: ChunkCoord,
        defs: &TileDefinitions,
        seed: i32,
        read: impl Fn(u8, u8) -> Result<LotChunkTiles, FormatError>,
    ) -> Result<(), FormatError> {
        let corner = (tiles.local_cx & !1, tiles.local_cy & !1);
        let area = self.areas.entry(corner);
        let placements = match area {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let mut grid = [[Square::default(); 16]; 16];
                for cx in corner.0..=corner.0 + 1 {
                    for cy in corner.1..=corner.1 + 1 {
                        let other;
                        let chunk = if (cx, cy) == (tiles.local_cx, tiles.local_cy) {
                            &*tiles
                        } else {
                            other = read(cx, cy)?;
                            &other
                        };
                        for sq in chunk.squares.iter().filter(|s| s.z == 0) {
                            let x = usize::from(cx) * 8 + usize::from(sq.local_x);
                            let y = usize::from(cy) * 8 + usize::from(sq.local_y);
                            let cell = &mut grid[x % 16][y % 16];
                            cell.biome = *self.pixels.get(x + y * 256).ok_or_else(bad_index)?;
                            let mut natural = None;
                            let mut structure = sq.room_id.is_some();
                            for &id in &sq.tile_indices {
                                let name = header.tile_names.get(id).ok_or_else(bad_index)?;
                                if let Some(n) = name.strip_prefix("blends_natural_01_") {
                                    if defs.get_by_name(name).is_some_and(|t| t.is_solid_floor) {
                                        // Ground is the first solid floor. The TREE list augments GENERIC
                                        // and re-enables all four *_64/69/70/71 variants in forest biomes.
                                        natural.get_or_insert(!matches!(n, "0" | "5" | "6" | "7"));
                                    }
                                } else if tree_marker(name, defs) {
                                    cell.marker = true;
                                } else if !ground_cover(name) && !name.starts_with("boulders_") {
                                    structure = true;
                                }
                            }
                            cell.natural = natural == Some(true) && (!structure || cell.marker);
                        }
                    }
                }
                let mut placed = Box::new([None; 256]);
                for cx in [0, 8] {
                    for cy in [0, 8] {
                        for x in cx..cx + 8 {
                            for y in cy..cy + 8 {
                                let sq = *grid
                                    .get(x)
                                    .and_then(|col| col.get(y))
                                    .ok_or_else(bad_index)?;
                                if !sq.natural
                                    || (sq.pending.is_none()
                                        && (!sq.marker || features(sq.biome).is_empty()))
                                {
                                    continue;
                                }
                                let mut rng = Random::at(
                                    seed,
                                    (coord.x & !1).wrapping_mul(8) + x as i32,
                                    (coord.y & !1).wrapping_mul(8) + y as i32,
                                );
                                let trunk = match sq.pending {
                                    Some(0) => None,
                                    Some(id) => Some(id),
                                    None => place(&mut grid, x, y, &mut rng),
                                };
                                *placed.get_mut(x * 16 + y).ok_or_else(bad_index)? =
                                    trunk.or_else(|| {
                                        sq.marker.then(|| {
                                            rng.variant(if sq.biome == 179 { BUSH } else { GRASS })
                                        })
                                    });
                            }
                        }
                    }
                }
                e.insert(placed)
            }
        };
        for sq in tiles.squares.iter_mut().filter(|s| s.z == 0) {
            let x = usize::from(tiles.local_cx % 2 * 8 + sq.local_x);
            let y = usize::from(tiles.local_cy % 2 * 8 + sq.local_y);
            // The dirt biome has no TREE feature, so vanilla deletes an authored
            // tree even on a square whose natural-floor overlay is not placeable.
            if self.pixels.get(
                (usize::from(tiles.local_cx) * 8 + usize::from(sq.local_x))
                    + (usize::from(tiles.local_cy) * 8 + usize::from(sq.local_y)) * 256,
            ) == Some(&254)
            {
                sq.tile_indices.retain(|&id| {
                    header
                        .tile_names
                        .get(id)
                        .is_none_or(|name| !tree_marker(name, defs))
                });
            }
            let Some(sprite) = placements
                .get(x * 16 + y)
                .ok_or_else(bad_index)?
                .and_then(|id| defs.get_by_id(id))
            else {
                continue;
            };
            let index = self.indices.entry(sprite.sprite_id).or_insert_with(|| {
                let i = header.tile_names.len() + self.names.len();
                self.names.push(sprite.name.clone());
                i
            });
            // Indices were checked against this same header during lotpack decode.
            // Keep any unrecognised index so downstream validation cannot lose it.
            sq.tile_indices.retain(|&id| {
                header
                    .tile_names
                    .get(id)
                    .is_none_or(|name| !tree_marker(name, defs) && !ground_cover(name))
            });
            if sq.tile_indices.len() == MAX_TILES_PER_SQUARE {
                return Err(FormatError::LimitExceeded {
                    kind: "forest square",
                    len: MAX_TILES_PER_SQUARE + 1,
                    max: MAX_TILES_PER_SQUARE,
                });
            }
            sq.tile_indices.push(*index);
        }
        Ok(())
    }
}

fn bad_index() -> FormatError {
    FormatError::InvalidLayout {
        context: "forest placement",
        message: "invalid terrain coordinate or tile index".into(),
    }
}

fn tree_marker(name: &str, defs: &TileDefinitions) -> bool {
    name.starts_with("vegetation_trees_")
        || name == JUMBO_TREE_SYNTHETIC_NAME
        || name.starts_with("e_")
            && defs
                .get_by_name(name)
                .is_some_and(|tile| tile.tree_logs.is_some())
}

fn ground_cover(name: &str) -> bool {
    name.starts_with("blends_grassoverlays_")
        || name.starts_with("vegetation_groundcover_")
        || name.starts_with("f_bushes_1_")
        || name.starts_with("e_newgrass_")
}
