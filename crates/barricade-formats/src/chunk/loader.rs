//! Bounded LRU cell cache and file-reading helpers backing `NativeMapLoader`.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use barricade_core::{CHUNK_SIZE_SQUARES, CHUNKS_PER_CELL, CellCoord, ChunkCoord, SquareCoord};

use super::forest::Forest;
use crate::error::FormatError;
use crate::lotpack::{
    LotChunkTiles, LotHeaderFull, LotPackIndex, parse_lotheader_full, parse_lotpack_chunk_indexed,
};
use crate::map::{cell_lotheader_path, cell_lotpack_path};

/// Maximum `.lotheader` file size accepted when loading from disk (16 MiB).
const MAX_LOTHEADER_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum `.lotpack` file size accepted when loading from disk (64 MiB).
const MAX_LOTPACK_FILE_BYTES: u64 = 64 * 1024 * 1024;

pub(super) struct CachedCell {
    pub(super) header: LotHeaderFull,
    pub(super) lotpack_bytes: Vec<u8>,
    pub(super) index: LotPackIndex,
    pub(super) forest: Option<Box<Forest>>,
}

pub(super) enum CellCacheEntry {
    Loaded(CachedCell),
    Missing,
}

pub(super) fn ensure_cell_cached(
    map_dir: &Path,
    max_cached_cells: usize,
    cache: &mut VecDeque<(CellCoord, CellCacheEntry)>,
    cell: CellCoord,
) -> Result<(), FormatError> {
    if let Some(pos) = cache.iter().position(|(c, _)| *c == cell) {
        if let Some(item) = cache.remove(pos) {
            cache.push_back(item);
        }
        return Ok(());
    }

    let lh_path = cell_lotheader_path(map_dir, cell);
    let lp_path = cell_lotpack_path(map_dir, cell);

    let entry = match (
        read_bounded_file_optional(&lh_path, MAX_LOTHEADER_FILE_BYTES, "lotheader")?,
        read_bounded_file_optional(&lp_path, MAX_LOTPACK_FILE_BYTES, "lotpack")?,
    ) {
        (Some(lh_bytes), Some(lp_bytes)) => {
            let header = parse_lotheader_full(&lh_bytes)?;
            let index = LotPackIndex::parse(&lp_bytes)?;
            let path = map_dir
                .join("maps")
                .join(format!("biomemap_{}_{}.png", cell.x, cell.y));
            let forest = read_bounded_file_optional(&path, 65536, "biome raster")?
                .map(|bytes| Forest::new(&bytes).map(Box::new))
                .transpose()?;
            CellCacheEntry::Loaded(CachedCell {
                header,
                lotpack_bytes: lp_bytes,
                index,
                forest,
            })
        }
        _ => CellCacheEntry::Missing,
    };

    if cache.len() >= max_cached_cells {
        cache.pop_front();
    }
    cache.push_back((cell, entry));
    Ok(())
}

pub(super) fn load_cached_chunk_tiles<'a>(
    map_dir: &Path,
    max_cached_cells: usize,
    cache: &'a mut VecDeque<(CellCoord, CellCacheEntry)>,
    coord: ChunkCoord,
) -> Result<Option<(&'a mut CachedCell, LotChunkTiles, u8, u8)>, FormatError> {
    let cell = coord.cell_coord();
    ensure_cell_cached(map_dir, max_cached_cells, cache, cell)?;
    let Some((_, entry)) = cache.back_mut() else {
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
    let tiles = parse_lotpack_chunk_indexed(
        &loaded.lotpack_bytes,
        &loaded.index,
        &loaded.header,
        local_cx,
        local_cy,
    )?;
    Ok(Some((loaded, tiles, local_cx, local_cy)))
}

pub(super) fn build_chunk_square_rooms(
    coord: ChunkCoord,
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
    local_cx: u8,
    local_cy: u8,
) -> HashMap<SquareCoord, String> {
    let base_x = coord.x.saturating_mul(CHUNK_SIZE_SQUARES);
    let base_y = coord.y.saturating_mul(CHUNK_SIZE_SQUARES);
    let chunk_x0 = i32::from(local_cx).saturating_mul(CHUNK_SIZE_SQUARES);
    let chunk_y0 = i32::from(local_cy).saturating_mul(CHUNK_SIZE_SQUARES);
    let chunk_x1 = chunk_x0.saturating_add(CHUNK_SIZE_SQUARES);
    let chunk_y1 = chunk_y0.saturating_add(CHUNK_SIZE_SQUARES);

    let mut map: HashMap<SquareCoord, String> = HashMap::new();
    for room in &header.rooms {
        if room.name.is_empty() {
            continue;
        }
        let Ok(z) = i8::try_from(room.layer) else {
            continue;
        };
        if !SquareCoord::is_valid_z(z) {
            continue;
        }
        for rect in &room.rects {
            if rect.width <= 0 || rect.height <= 0 {
                continue;
            }
            let ix0 = rect.x.max(chunk_x0);
            let iy0 = rect.y.max(chunk_y0);
            let ix1 = rect.x.saturating_add(rect.width).min(chunk_x1);
            let iy1 = rect.y.saturating_add(rect.height).min(chunk_y1);
            if ix0 >= ix1 || iy0 >= iy1 {
                continue;
            }
            for cx in ix0..ix1 {
                let lx = cx - chunk_x0;
                for cy in iy0..iy1 {
                    let ly = cy - chunk_y0;
                    let world_sq = SquareCoord {
                        x: base_x.saturating_add(lx),
                        y: base_y.saturating_add(ly),
                        z,
                    };
                    map.entry(world_sq).or_insert_with(|| room.name.clone());
                }
            }
        }
    }
    for sq in &tiles.squares {
        if i32::from(sq.local_x) >= CHUNK_SIZE_SQUARES
            || i32::from(sq.local_y) >= CHUNK_SIZE_SQUARES
            || !SquareCoord::is_valid_z(sq.z)
        {
            continue;
        }
        if let Some(room_id) = sq.room_id
            && let Ok(room_idx) = usize::try_from(room_id)
            && let Some(room) = header.rooms.get(room_idx)
            && !room.name.is_empty()
        {
            let world_sq = SquareCoord {
                x: base_x.saturating_add(i32::from(sq.local_x)),
                y: base_y.saturating_add(i32::from(sq.local_y)),
                z: sq.z,
            };
            map.entry(world_sq).or_insert_with(|| room.name.clone());
        }
    }
    map
}

pub(super) fn resolve_map_dir(game_dir: &Path, map_name: &str) -> Result<PathBuf, FormatError> {
    if map_name.is_empty()
        || map_name.contains('/')
        || map_name.contains('\\')
        || map_name.contains("..")
    {
        return Err(FormatError::InvalidLayout {
            context: "map directory",
            message: format!("invalid map name '{map_name}'"),
        });
    }
    let candidate_media = game_dir.join("media").join("maps").join(map_name);
    let candidate_direct = game_dir.join("maps").join(map_name);
    if candidate_media.is_dir() {
        Ok(candidate_media)
    } else if candidate_direct.is_dir() {
        Ok(candidate_direct)
    } else {
        Err(FormatError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "map directory '{}' not found under {}",
                map_name,
                game_dir.display()
            ),
        )))
    }
}

pub(super) fn read_bounded_file_optional(
    path: &Path,
    max_bytes: u64,
    kind: &'static str,
) -> Result<Option<Vec<u8>>, FormatError> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(FormatError::Io(err)),
    };
    crate::tiles::read_bounded_file_handle(file, max_bytes, kind).map(Some)
}
