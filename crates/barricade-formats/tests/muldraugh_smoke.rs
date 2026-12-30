#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use barricade_core::{ChunkCoord, SquareCoord};
use barricade_formats::{
    ItemCatalog, JUMBO_TREE_SYNTHETIC_ID, LootTables, NativeMapLoader, TileDefinitions,
    VANILLA_MAP_REGIONS, WORLD_VERSION_42_23, encode_zlib_stored, load_vanilla_regions,
    parse_chunk_bin_header, parse_lotheader_full, parse_lotpack_chunk, verify_iso_chunk_42_23,
};

fn game_root() -> PathBuf {
    std::env::var_os("PZ_GAME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            panic!("PZ_GAME_DIR is not set; run with PZ_GAME_DIR=\"<path-to-ProjectZomboid>\"")
        })
}

fn maps_root() -> PathBuf {
    std::env::var_os("PZ_MAPS_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| game_root().join("media").join("maps"))
}

fn server_ref_map_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PZ_SERVER_REF_MAP_DIR").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("BARRICADE_SANDBOX_DIR")
        .filter(|v| !v.is_empty())
        .map(|sandbox| {
            PathBuf::from(sandbox)
                .join("server-ref")
                .join("Saves")
                .join("Multiplayer")
                .join("barricade_ref")
                .join("map")
        })
}

fn collect_bin_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_bin_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("bin") {
            out.push(path);
        }
    }
}

/// Scans `sprite_id`s from verified `WorldVersion 253` `server-ref` chunks by walking object headers
/// on chunks that passed `verify_iso_chunk_42_23`.
fn collect_server_ref_sprite_ids(raw: &[u8], out: &mut HashSet<i32>) {
    if raw.len() < 36 {
        return;
    }
    let blend_mod = raw[18];
    let blend_partial = raw[19];
    let mut pos = 20usize;
    if blend_partial != 0 && (blend_mod & 0x0F) != 0x0F {
        pos += 4;
    }
    if pos + 4 > raw.len() {
        return;
    }
    pos += 2; // attachmentsDoneFull + attachmentsState
    let partial_cnt = i16::from_be_bytes(raw[pos..pos + 2].try_into().unwrap());
    if partial_cnt < 0 {
        return;
    }
    pos += 2 + (partial_cnt as usize) * 12;
    if pos + 12 > raw.len() {
        return;
    }
    pos += 8; // max_level + min_level
    let blood_cnt = i32::from_be_bytes(raw[pos..pos + 4].try_into().unwrap());
    if !(0..=1000).contains(&blood_cnt) {
        return;
    }
    pos += 4 + (blood_cnt as usize) * 9;
    if pos > raw.len() {
        return;
    }
    for _col in 0..64 {
        if pos + 8 > raw.len() {
            return;
        }
        let z_mask = u64::from_be_bytes(raw[pos..pos + 8].try_into().unwrap());
        pos += 8;
        for bit in 0..64u32 {
            if (z_mask & (1u64 << bit)) == 0 {
                continue;
            }
            if pos >= raw.len() {
                return;
            }
            let ef = raw[pos];
            pos += 1;
            if (ef & 0x01) != 0 {
                pos += 3;
                let region_count = match ef & !0x03 {
                    0x00 => 0usize,
                    0x04 => 1,
                    0x08 => 2,
                    0x10 => 3,
                    0x20 => 4,
                    0x40 => {
                        let c = usize::from(raw[pos]);
                        pos += 1;
                        c
                    }
                    _ => return,
                };
                for _ in 0..region_count {
                    let rid = raw[pos];
                    let cid = raw[pos + 1];
                    let cflags = raw[pos + 3];
                    pos += 4;
                    if (cflags & 0x80) != 0 {
                        pos += 1;
                    }
                    match (rid, cid) {
                        (0, 0 | 1) => pos += 4,
                        (0, 2) => pos += 3,
                        (0, 3) => pos += 5,
                        (1, 0) => pos += 9,
                        (2, 0) => {
                            pos += 8;
                            let top = raw[pos];
                            pos += 1;
                            if top != 0 {
                                pos += 7;
                            }
                        }
                        (2, 1) => {
                            pos += 11;
                            let top = raw[pos];
                            pos += 1;
                            if top != 0 {
                                pos += 11;
                            }
                        }
                        (3, 0) => pos += 1,
                        _ => return,
                    }
                }
            }
            let sq_bh = raw[pos];
            pos += 1;
            let obj_count = match sq_bh & 0x0F {
                0x00 => 0usize,
                0x01 => 1,
                0x03 => 2,
                0x05 => 3,
                0x09 => {
                    let n = usize::from(u16::from_be_bytes(raw[pos..pos + 2].try_into().unwrap()));
                    pos += 2;
                    n
                }
                _ => return,
            };
            for _ in 0..obj_count {
                let _oflags = raw[pos];
                let ser = raw[pos + 1];
                pos += 2;
                if ser == 0 {
                    continue;
                }
                let cls = raw[pos];
                pos += 1;
                if cls == 6 || cls == 27 {
                    return;
                }
                let sp = i32::from_be_bytes(raw[pos..pos + 4].try_into().unwrap());
                pos += 4;
                if sp >= 0 {
                    out.insert(sp);
                }
                let obh = raw[pos];
                pos += 1;
                if (obh & 0x01) != 0 {
                    let cnt = if (obh & 0x02) != 0 {
                        1usize
                    } else {
                        let c = usize::from(raw[pos]);
                        pos += 1;
                        c
                    };
                    for _ in 0..cnt {
                        let asp = i32::from_be_bytes(raw[pos..pos + 4].try_into().unwrap());
                        pos += 4;
                        if asp >= 0 {
                            out.insert(asp);
                        }
                        let af = raw[pos];
                        pos += 1;
                        if (af & 0x02) != 0 {
                            pos += 15;
                        }
                        if (af & 0x10) != 0 {
                            pos += 4;
                        }
                    }
                }
                if (obh & 0x04) != 0 {
                    let nbh = raw[pos];
                    pos += 1;
                    if (nbh & 0x04) != 0 {
                        pos += 1;
                    }
                    if (nbh & 0x08) != 0 {
                        let n =
                            usize::from(u16::from_be_bytes(raw[pos..pos + 2].try_into().unwrap()));
                        pos += 2 + n;
                    }
                    if (nbh & 0x10) != 0 {
                        pos += 4;
                    }
                    if (nbh & 0x20) != 0 {
                        let n =
                            usize::from(u16::from_be_bytes(raw[pos..pos + 2].try_into().unwrap()));
                        pos += 2 + n;
                    }
                }
                if (obh & 0x08) != 0 {
                    pos += 3;
                }
                if (obh & 0x40) != 0 {
                    let ext = u16::from_be_bytes(raw[pos..pos + 2].try_into().unwrap());
                    pos += 2;
                    if (ext & 0x0001) != 0 {
                        let sc = usize::from(raw[pos]);
                        pos += 1 + sc * 8;
                    }
                    if (ext & 0x0002) != 0 {
                        let cc = usize::from(raw[pos]);
                        pos += 1;
                        for _ in 0..cc {
                            let n = usize::from(u16::from_be_bytes(
                                raw[pos..pos + 2].try_into().unwrap(),
                            ));
                            pos += 2 + n + 1;
                            let gc = usize::from(u16::from_be_bytes(
                                raw[pos..pos + 2].try_into().unwrap(),
                            ));
                            pos += 2;
                            for _ in 0..gc {
                                let inst = i32::from_be_bytes(raw[pos..pos + 4].try_into().unwrap())
                                    as usize;
                                let ilen =
                                    i32::from_be_bytes(raw[pos + 4..pos + 8].try_into().unwrap())
                                        as usize;
                                pos += 8 + ilen + inst.saturating_sub(1) * 4;
                            }
                            pos += 1 + 4;
                        }
                    }
                    if (ext & 0x0004) != 0 {
                        return;
                    }
                    if (ext & 0x0010) != 0 {
                        pos += 4;
                    }
                    if (ext & 0x0040) != 0 {
                        pos += 4;
                    }
                    if (ext & 0x0080) != 0 {
                        pos += 4;
                    }
                    if (ext & 0x0100) != 0 {
                        if (ext & 0x0200) != 0 {
                            let n = usize::from(u16::from_be_bytes(
                                raw[pos..pos + 2].try_into().unwrap(),
                            ));
                            pos += 2 + n;
                        } else {
                            pos += 4;
                        }
                        if (ext & 0x0400) != 0 {
                            pos += 4;
                        }
                    }
                    if (ext & 0x1000) != 0 {
                        let cc = usize::from(raw[pos]);
                        pos += 1;
                        for _ in 0..cc {
                            let clen =
                                i32::from_be_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
                            pos += 4 + clen;
                        }
                    }
                    if (ext & 0x2000) != 0 {
                        let n =
                            usize::from(u16::from_be_bytes(raw[pos..pos + 2].try_into().unwrap()));
                        pos += 2 + n;
                    }
                }
                match cls {
                    0x00 | 0x07 | 0x14 | 0x28 => {}
                    0x08 => pos += 14,
                    0x0D => pos += 1,
                    0x0E => pos += 5,
                    0x0F => pos += 13,
                    0x10 => pos += 11,
                    0x11 => pos += 25,
                    0x17 => pos += 16,
                    0x1A => {
                        pos += 10;
                        for _ in 0..4 {
                            let p = raw[pos];
                            pos += 1;
                            if p != 0 {
                                pos += 4;
                            }
                        }
                        pos += 4;
                    }
                    0x1C => pos += 2,
                    0x1D => {
                        let cm = raw[pos + 10];
                        pos += 11;
                        if cm != 0 {
                            let hb = raw[pos + 2];
                            pos += 3;
                            if hb != 0 {
                                let n = usize::from(u16::from_be_bytes(
                                    raw[pos..pos + 2].try_into().unwrap(),
                                ));
                                pos += 2 + n;
                            }
                            pos += 20;
                        }
                        pos += 12;
                    }
                    0x20 => pos += 47,
                    0x22 => pos += 7,
                    0x23 => pos += 6,
                    0x29 => pos += 1,
                    _ => return,
                }
            }
            if (sq_bh & 0x40) != 0 {
                return;
            }
            pos += 1; // sq visibility
        }
    }
}

#[test]
#[ignore = "read-only smoke test against local Project Zomboid 42.23.0 installation"]
fn smoke_muldraugh_169_chunks_spawnpoints_and_external_zlib_verify() {
    let game_dir = game_root();
    let maps = maps_root();
    let muldraugh = maps.join("Muldraugh, KY");
    assert!(
        muldraugh.is_dir(),
        "Muldraugh map directory not found: {}",
        muldraugh.display()
    );

    // 1. Load ALL vanilla Build 42.23.0 .tiles definitions via TileDefinitions::load_from_game_dir.
    let tiles_start = Instant::now();
    let tile_defs = TileDefinitions::load_from_game_dir(&game_dir).unwrap();
    let tiles_ms = tiles_start.elapsed().as_secs_f64() * 1_000.0;
    println!(
        "TILES_LOADED: tilesets={} sprites={} elapsed_ms={tiles_ms:.2}",
        tile_defs.tileset_count(),
        tile_defs.len()
    );
    assert!(tile_defs.tileset_count() >= 450);
    assert!(tile_defs.len() >= 50_000);

    // 2. Synthesize full 13x13 (169 chunks) grid via NativeMapLoader::from_game_dir with interactive objects.
    let mut loader = NativeMapLoader::from_game_dir(&game_dir, "Muldraugh, KY").unwrap();

    let mut synthesized_grid = Vec::with_capacity(169);
    let synth_start = Instant::now();
    for cx in (1336 - 6)..=(1336 + 6) {
        for cy in (1172 - 6)..=(1172 + 6) {
            let coord = ChunkCoord { x: cx, y: cy };
            let chunk = loader
                .load_chunk(coord)
                .unwrap()
                .expect("Muldraugh spawn grid chunk must exist");
            synthesized_grid.push((coord, chunk));
        }
    }
    let synth_ms = synth_start.elapsed().as_secs_f64() * 1_000.0;

    let mut non_empty_chunks = 0usize;
    let mut verified_chunks = 0usize;
    let mut total_tiles = 0usize;
    let mut resolved_tiles = 0usize;
    let mut unresolved_names: HashSet<String> = HashSet::new();
    let mut total_doors = 0usize;
    let mut total_windows = 0usize;
    let mut total_stoves = 0usize;
    let mut total_light_switches = 0usize;
    let mut total_garage_or_double_doors = 0usize;
    let mut total_containers = 0usize;
    let mut total_trees = 0usize;
    let mut synth_jumbo_placeholders = 0usize;
    let mut synth_sprites: HashSet<i32> = HashSet::new();
    let mut spawn_house_stove_verified = false;
    let mut total_raw_bytes = 0usize;
    let mut total_wire_bytes = 0usize;
    let mut min_wire = usize::MAX;
    let mut max_wire = 0usize;
    let mut min_raw = usize::MAX;
    let mut max_raw = 0usize;

    let cell_lh_bytes = std::fs::read(muldraugh.join("41_36.lotheader")).unwrap();
    let cell_lp_bytes = std::fs::read(muldraugh.join("world_41_36.lotpack")).unwrap();
    let cell_header = parse_lotheader_full(&cell_lh_bytes).unwrap();

    let mut sample_wire: Vec<u8> = Vec::new();
    let mut sample_raw: Vec<u8> = Vec::new();

    for (coord, chunk) in synthesized_grid {
        let hdr = parse_chunk_bin_header(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(hdr.world_version, WORLD_VERSION_42_23);

        // Strict binary verification of every synthesized chunk.
        let vstats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(vstats.world_version, WORLD_VERSION_42_23);
        assert_eq!(vstats.door_count, chunk.doors.len());
        assert_eq!(vstats.window_count, chunk.windows.len());
        assert_eq!(vstats.stove_count, chunk.stoves.len());
        assert_eq!(vstats.light_switch_count, chunk.light_switches.len());
        assert_eq!(vstats.container_count, chunk.containers.len());
        assert!(matches!(vstats.trailer_len, 11 | 28));
        if coord == (ChunkCoord { x: 1330, y: 1176 }) {
            // 42.23 reference (10642,9409): square header @583, road @584, cone @597.
            let road = [0x13, 0, 1, 0, 0, 1, 0xf4, 101, 3, 0, 1, 0xf4, 25, 8];
            let cone = [0, 1, 0, 0, 0, 0xf8, 26, 0, 0];
            let square = [road.as_slice(), cone.as_slice()].concat();
            assert!(
                chunk
                    .raw_iso_chunk
                    .windows(square.len())
                    .any(|w| w == square)
            );
            assert_eq!(vstats.trailer_len, 11);
        }
        verified_chunks += 1;

        let mut chunk_sprites = HashSet::new();
        collect_server_ref_sprite_ids(&chunk.raw_iso_chunk, &mut chunk_sprites);
        assert!(
            !chunk_sprites
                .iter()
                .any(|id| (0x11808..=0x1180b).contains(id)),
            "untextured vegetation_trees marker in {coord:?}"
        );
        if chunk_sprites.contains(&JUMBO_TREE_SYNTHETIC_ID) {
            synth_jumbo_placeholders += 1;
        }
        synth_sprites.extend(chunk_sprites);

        total_garage_or_double_doors += chunk
            .doors
            .iter()
            .filter(|d| d.double_door_index.is_some() || d.garage_door_index.is_some())
            .count();

        if let Some(stove) = chunk.stoves.iter().find(|s| {
            s.square
                == SquareCoord {
                    x: 10692,
                    y: 9385,
                    z: 0,
                }
        }) {
            assert_eq!(stove.sprite_name, "appliances_cooking_01_12");
            assert_eq!(stove.container_type.as_deref(), Some("stove"));
            // Verify the serialized chunk contains class_id=0x10 (IsoStove) for sprite 12 with activated=0 tail.
            let marker: [u8; 7] = [0x00, 0x01, 0x10, 0x00, 0x00, 0x00, 12];
            let pos = chunk
                .raw_iso_chunk
                .windows(marker.len())
                .position(|w| w == marker)
                .expect("spawn-house stove must serialize as IsoStove class_id=16");
            // After sprite_id(4)+obh(1)+ext(2)+cnt(1)+str("stove")(7)+exp(1)+grp(2)+loot(1)+cap(4) = 19 bytes after sprite_id:
            let tail_start = pos + marker.len() + 1 + 2 + 1 + 2 + 5 + 1 + 2 + 1 + 4;
            assert_eq!(
                &chunk.raw_iso_chunk[tail_start..tail_start + 11],
                &[0u8; 11],
                "spawn-house IsoStove must serialize OFF (activated=0, 11 zero bytes)"
            );
            spawn_house_stove_verified = true;
            println!(
                "SPAWN_HOUSE_STOVE: square={:?} obj_index={} sprite={} class_id=16 activated=0",
                stove.square, stove.obj_index, stove.sprite_name
            );
        }

        let local_cx = coord.x.rem_euclid(32) as u8;
        let local_cy = coord.y.rem_euclid(32) as u8;
        let decoded_tiles =
            parse_lotpack_chunk(&cell_lp_bytes, &cell_header, local_cx, local_cy).unwrap();
        let mut chunk_tile_count = 0usize;
        for sq in &decoded_tiles.squares {
            for &tid in &sq.tile_indices {
                chunk_tile_count += 1;
                let name = &cell_header.tile_names[tid];
                if tile_defs.sprite_id_by_name(name).is_some() {
                    resolved_tiles += 1;
                } else {
                    unresolved_names.insert(name.clone());
                }
            }
        }
        if chunk_tile_count > 0 {
            non_empty_chunks += 1;
        }
        total_tiles += chunk_tile_count;
        total_doors += vstats.door_count;
        total_windows += vstats.window_count;
        total_stoves += vstats.stove_count;
        total_light_switches += vstats.light_switch_count;
        total_containers += vstats.container_count;
        total_trees += vstats.tree_count;
        total_raw_bytes += chunk.raw_iso_chunk.len();
        total_wire_bytes += chunk.wire_compressed.len();
        min_wire = min_wire.min(chunk.wire_compressed.len());
        max_wire = max_wire.max(chunk.wire_compressed.len());
        min_raw = min_raw.min(chunk.raw_iso_chunk.len());
        max_raw = max_raw.max(chunk.raw_iso_chunk.len());

        if coord == (ChunkCoord { x: 1336, y: 1172 }) {
            sample_wire = chunk.wire_compressed;
            sample_raw = chunk.raw_iso_chunk;
        }
    }
    let resolved_pct = (resolved_tiles as f64) * 100.0 / (total_tiles.max(1) as f64);

    println!(
        "MULDRAUGH_169: synth_ms={synth_ms:.2} cached_cells={} non_empty={non_empty_chunks}/169 verified={verified_chunks}/169 tiles_resolved={resolved_tiles}/{total_tiles} ({resolved_pct:.2}%) unresolved_unique={} doors={total_doors} (multi={total_garage_or_double_doors}) windows={total_windows} stoves={total_stoves} light_switches={total_light_switches} containers={total_containers} trees={total_trees} raw_total_kib={:.1} wire_total_kib={:.1} wire_min={min_wire} wire_max={max_wire} raw_min={min_raw} raw_max={max_raw}",
        loader.cached_cells(),
        unresolved_names.len(),
        total_raw_bytes as f64 / 1024.0,
        total_wire_bytes as f64 / 1024.0,
    );
    assert_eq!(non_empty_chunks, 169);
    assert_eq!(verified_chunks, 169);
    assert_eq!(
        resolved_tiles, total_tiles,
        "unresolved: {unresolved_names:?}"
    );
    assert!(total_doors > 0);
    assert!(total_garage_or_double_doors > 0);
    assert!(total_windows > 0);
    assert!(total_stoves > 0);
    assert!(total_light_switches > 0);
    assert!(spawn_house_stove_verified);
    assert!(total_containers > 0);
    assert!(total_trees > 0);
    assert_eq!(
        synth_jumbo_placeholders, 0,
        "synthesized Muldraugh chunks must contain 0 jumbo_tree_01_0 (0x001C1800) placeholders"
    );
    assert!(
        synth_sprites
            .iter()
            .all(|&id| tile_defs.get_by_id(id).is_some()),
        "every synthesized Muldraugh sprite ID must resolve in vanilla TileDefinitions"
    );
    println!(
        "SYNTH_TREES_VERIFIED: total_trees={total_trees} jumbo_placeholders={synth_jumbo_placeholders} unique_synth_sprites={}",
        synth_sprites.len()
    );
    assert_eq!(loader.cached_cells(), 1);

    // 2b. Extract room metadata across all 169 Muldraugh spawn chunks for future procedural loot.
    let rooms_start = Instant::now();
    let mut chunks_with_rooms = 0usize;
    let mut total_room_entries = 0usize;
    let mut room_type_squares: BTreeMap<String, (usize, u32)> = BTreeMap::new();
    for cx in (1336 - 6)..=(1336 + 6) {
        for cy in (1172 - 6)..=(1172 + 6) {
            let coord = ChunkCoord { x: cx, y: cy };
            let rooms = loader
                .load_chunk_rooms(coord)
                .unwrap()
                .expect("Muldraugh spawn grid cell must exist");
            if !rooms.is_empty() {
                chunks_with_rooms += 1;
            }
            total_room_entries += rooms.len();
            for room in rooms {
                let entry = room_type_squares.entry(room.name).or_insert((0, 0));
                entry.0 += 1;
                entry.1 += u32::from(room.square_count);
            }
        }
    }
    let rooms_ms = rooms_start.elapsed().as_secs_f64() * 1_000.0;
    let unique_room_types: Vec<&str> = room_type_squares.keys().map(String::as_str).collect();
    println!(
        "MULDRAUGH_ROOMS_169: elapsed_ms={rooms_ms:.2} chunks_with_rooms={chunks_with_rooms}/169 total_room_entries={total_room_entries} unique_types={} types={unique_room_types:?}",
        unique_room_types.len()
    );
    assert!(chunks_with_rooms > 0);
    assert!(room_type_squares.contains_key("kitchen"));
    assert!(room_type_squares.contains_key("bedroom"));
    assert!(room_type_squares.contains_key("bathroom"));

    // 2c. Verify exact per-square room resolution across spawn house and neighboring Muldraugh kitchen.
    assert_eq!(
        loader
            .room_name_for_square(SquareCoord {
                x: 10692,
                y: 9383,
                z: 0,
            })
            .unwrap()
            .as_deref(),
        Some("livingroom"),
        "spawn trailer open-plan kitchenette at (10692, 9383, 0) belongs to lotheader room livingroom"
    );
    assert_eq!(
        loader
            .room_name_for_square(SquareCoord {
                x: 10695,
                y: 9380,
                z: 0,
            })
            .unwrap()
            .as_deref(),
        Some("bathroom")
    );
    assert_eq!(
        loader
            .room_name_for_square(SquareCoord {
                x: 10698,
                y: 9380,
                z: 0,
            })
            .unwrap()
            .as_deref(),
        Some("bedroom")
    );
    assert_eq!(
        loader
            .room_name_for_square(SquareCoord {
                x: 10693,
                y: 9395,
                z: 0,
            })
            .unwrap()
            .as_deref(),
        Some("kitchen"),
        "Muldraugh kitchen fridge at (10693, 9395, 0) must resolve to exact room kitchen"
    );

    // 3. Cross-verify real server-ref WorldVersion 253 chunks and sprite_id match rate.
    match server_ref_map_root() {
        Some(ref_dir) if ref_dir.is_dir() => {
            let mut ref_files = Vec::new();
            collect_bin_files(&ref_dir, &mut ref_files);
            ref_files.sort();
            let mut ref_verified = 0usize;
            let mut ref_doors = 0usize;
            let mut ref_windows = 0usize;
            let mut ref_containers = 0usize;
            let mut ref_trees = 0usize;
            let mut ref_sprites: HashSet<i32> = HashSet::new();
            let mut fail_histogram: BTreeMap<String, usize> = BTreeMap::new();

            for path in &ref_files {
                let raw = std::fs::read(path).unwrap();
                match verify_iso_chunk_42_23(&raw) {
                    Ok(stats) => {
                        ref_verified += 1;
                        ref_doors += stats.door_count;
                        ref_windows += stats.window_count;
                        ref_containers += stats.container_count;
                        ref_trees += stats.tree_count;
                        collect_server_ref_sprite_ids(&raw, &mut ref_sprites);
                    }
                    Err(err) => {
                        *fail_histogram.entry(err.to_string()).or_insert(0) += 1;
                    }
                }
            }
            let matched_ref_sprites = ref_sprites
                .iter()
                .filter(|&&id| tile_defs.get_by_id(id).is_some())
                .count();
            let match_pct =
                (matched_ref_sprites as f64) * 100.0 / (ref_sprites.len().max(1) as f64);
            println!(
                "SERVER_REF_VERIFY: verified={ref_verified}/{} doors={ref_doors} windows={ref_windows} containers={ref_containers} trees={ref_trees} unique_sprite_ids={matched_ref_sprites}/{} ({match_pct:.2}%) failures={fail_histogram:?}",
                ref_files.len(),
                ref_sprites.len(),
            );
            assert_eq!(
                ref_verified,
                ref_files.len(),
                "expected 100% of real server-ref chunks to verify cleanly; failures={fail_histogram:?}"
            );
            assert_eq!(matched_ref_sprites, ref_sprites.len());
        }
        Some(ref_dir) => {
            println!(
                "SERVER_REF_VERIFY: skipped (directory not found: {}; set BARRICADE_SANDBOX_DIR or PZ_SERVER_REF_MAP_DIR)",
                ref_dir.display()
            );
        }
        None => {
            println!(
                "SERVER_REF_VERIFY: skipped (set BARRICADE_SANDBOX_DIR=\"<sandbox-dir>\" or PZ_SERVER_REF_MAP_DIR to enable)"
            );
        }
    }

    // 4. Load all 4 canonical vanilla regions via load_vanilla_regions(&game_dir).
    let regions = load_vanilla_regions(&game_dir).unwrap();
    let region_names: Vec<&str> = regions.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(region_names, VANILLA_MAP_REGIONS.to_vec());
    for region in &regions {
        let total_points: usize = region.spawnpoints.values().map(Vec::len).sum();
        println!(
            "VANILLA_REGION: name=\"{}\" folder=\"{}\" professions={} total_points={} unemployed_points={}",
            region.name,
            region.folder,
            region.spawnpoints.len(),
            total_points,
            region.spawnpoints.get("unemployed").map_or(0, Vec::len)
        );
        assert!(!region.spawnpoints.is_empty());
        assert!(total_points > 0);
    }

    // 5. Cross-check single-block (real spawn chunk) and multi-block (>65_535B) zlib output against Python zlib.decompress!
    let multi_raw: Vec<u8> = (0..150_000usize)
        .map(|i| ((i.wrapping_mul(73) + 19) & 0xFF) as u8)
        .collect();
    let multi_wire = encode_zlib_stored(&multi_raw);

    let tmp = std::env::temp_dir();
    let p_single_raw = tmp.join("barricade_smoke_single.raw");
    let p_single_z = tmp.join("barricade_smoke_single.z");
    let p_multi_raw = tmp.join("barricade_smoke_multi.raw");
    let p_multi_z = tmp.join("barricade_smoke_multi.z");
    std::fs::write(&p_single_raw, &sample_raw).unwrap();
    std::fs::write(&p_single_z, &sample_wire).unwrap();
    std::fs::write(&p_multi_raw, &multi_raw).unwrap();
    std::fs::write(&p_multi_z, &multi_wire).unwrap();

    let py_status = Command::new("python")
        .args([
            "-c",
            "import sys, zlib; \
             assert zlib.decompress(open(sys.argv[2],'rb').read()) == open(sys.argv[1],'rb').read(); \
             assert zlib.decompress(open(sys.argv[4],'rb').read()) == open(sys.argv[3],'rb').read(); \
             print('PYTHON_ZLIB_OK')",
            p_single_raw.to_str().unwrap(),
            p_single_z.to_str().unwrap(),
            p_multi_raw.to_str().unwrap(),
            p_multi_z.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    let _ = std::fs::remove_file(&p_single_raw);
    let _ = std::fs::remove_file(&p_single_z);
    let _ = std::fs::remove_file(&p_multi_raw);
    let _ = std::fs::remove_file(&p_multi_z);

    assert!(
        py_status.status.success(),
        "python zlib check failed: {}",
        String::from_utf8_lossy(&py_status.stderr)
    );
    println!(
        "EXTERNAL_ZLIB: {}",
        String::from_utf8_lossy(&py_status.stdout).trim()
    );
}

#[test]
#[ignore = "read-only smoke test against local Project Zomboid 42.23.0 installation"]
fn smoke_build_42_23_item_schema_and_loot_tables() {
    let game_dir = game_root();
    let scripts_dir = game_dir.join("media").join("scripts");
    assert!(
        scripts_dir.is_dir(),
        "scripts directory not found: {}",
        scripts_dir.display()
    );

    let report = ItemCatalog::load_dir(&scripts_dir).unwrap();
    println!(
        "ITEM_CATALOG: files={} items_loaded={} unique={} warnings={}",
        report.files_scanned,
        report.items_loaded,
        report.catalog.len(),
        report.warnings.len()
    );
    assert!(
        report.catalog.len() >= 5_093,
        "expected >= 5093 unique items, got {}",
        report.catalog.len()
    );

    let histogram = report.catalog.class_histogram();
    let mut hist_total = 0usize;
    for (class, count) in &histogram {
        println!("ITEM_CLASS: {class}={count}");
        hist_total += *count;
    }
    assert_eq!(hist_total, report.catalog.len());
    let unmapped: Vec<&String> = histogram
        .keys()
        .filter(|k| k.starts_with("Other("))
        .collect();
    assert!(
        unmapped.is_empty(),
        "found unmapped vanilla ItemTypes: {unmapped:?}"
    );

    let sorted = report.catalog.sorted_full_types();
    assert_eq!(sorted.len(), report.catalog.len());
    assert!(sorted.windows(2).all(|w| w[0] < w[1]));

    let stock_order = report.catalog.stock_42_23_order();
    assert_eq!(stock_order.len(), 5_093);
    let axe_idx = stock_order.iter().position(|&ft| ft == "Base.Axe").unwrap();
    let bandage_idx = stock_order
        .iter()
        .position(|&ft| ft == "Base.Bandage")
        .unwrap();
    println!(
        "STOCK_42_23_ORDER: count={} Base.Axe={axe_idx} Base.Bandage={bandage_idx}",
        stock_order.len()
    );
    assert_eq!(
        axe_idx, 4360,
        "Base.Axe must match stock 42.23.0 HashMap ID 4360"
    );
    assert_eq!(
        bandage_idx, 2689,
        "Base.Bandage must match stock 42.23.0 HashMap ID 2689"
    );

    let tables = LootTables::load_from_game_dir(&game_dir).unwrap();
    println!(
        "LOOT_TABLES: procedural={} rooms={}",
        tables.procedural.len(),
        tables.rooms.len()
    );
    assert!(
        tables.procedural.len() >= 1_400,
        "expected >= 1400 procedural tables, got {}",
        tables.procedural.len()
    );
    assert!(
        tables.rooms.len() >= 1_500,
        "expected >= 1500 room/container mappings, got {}",
        tables.rooms.len()
    );

    let samples = [
        ("kitchen", "fridge", 0x1001_u64),
        ("kitchen", "counter", 0x1002_u64),
        ("bedroom", "wardrobe", 0x1003_u64),
        ("bathroom", "medicine", 0x1004_u64),
        ("garagestorage", "crate", 0x1005_u64),
    ];
    for (room, container, seed) in samples {
        let roll_a = tables.roll_container_loot(room, container, seed, 6, &report.catalog);
        let roll_b = tables.roll_container_loot(room, container, seed, 6, &report.catalog);
        assert_eq!(
            roll_a, roll_b,
            "non-deterministic roll for {room}/{container}"
        );
        let mut saw_non_empty = !roll_a.is_empty();
        for offset in 0..32u64 {
            let rolled =
                tables.roll_container_loot(room, container, seed + offset, 6, &report.catalog);
            if !rolled.is_empty() {
                saw_non_empty = true;
            }
            for full_type in &rolled {
                assert!(
                    report.catalog.get(full_type).is_some(),
                    "rolled unknown item `{full_type}` for {room}/{container}"
                );
            }
        }
        assert!(
            saw_non_empty,
            "expected non-empty loot roll across 32 seeds for {room}/{container}"
        );
        println!("SAMPLE_LOOT {room}/{container}: {roll_a:?}");
    }

    // Verify stoves/microwaves/fridges NEVER spawn random `other` junk (rope/switchblade/screwdriver).
    const FORBIDDEN_APPLIANCE_JUNK: &[&str] = &[
        "Base.Rope",
        "Base.SwitchKnife",
        "Base.Screwdriver",
        "Base.KnifePocket",
    ];
    for room in ["livingroom", "bedroom", "all"] {
        for seed in 0..64u64 {
            let stove_items = tables.roll_container_loot(room, "stove", seed, 4, &report.catalog);
            assert!(
                stove_items.is_empty(),
                "stove in {room} must spawn empty, got {stove_items:?}"
            );
        }
    }
    for room in ["livingroom", "kitchen", "bedroom", "all"] {
        for seed in 0..64u64 {
            for container in ["stove", "microwave", "fridge", "freezer"] {
                let items = tables.roll_container_loot(room, container, seed, 4, &report.catalog);
                for ft in &items {
                    assert!(
                        !FORBIDDEN_APPLIANCE_JUNK.contains(&ft.as_str()),
                        "{room}/{container} must never spawn junk `{ft}`"
                    );
                    if container == "stove" || container == "microwave" {
                        let def = report.catalog.get(ft).unwrap();
                        assert!(
                            matches!(
                                def.typed_stats().class,
                                barricade_formats::ItemClass::Food
                                    | barricade_formats::ItemClass::Normal
                            ),
                            "{room}/{container} rolled non-cooking/food item `{ft}` ({:?})",
                            def.typed_stats().class
                        );
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "read-only 4-town spawn grid smoke test against local Project Zomboid 42.23.0 installation"]
fn smoke_four_towns_13x13_spawn_grids_and_zombie_intensity() {
    let game_dir = game_root();
    let maps = maps_root();
    let muldraugh_dir = maps.join("Muldraugh, KY");
    let tile_defs = TileDefinitions::load_from_game_dir(&game_dir).unwrap();
    let regions = load_vanilla_regions(&game_dir).unwrap();
    let mut loader = NativeMapLoader::from_game_dir(&game_dir, "Muldraugh, KY").unwrap();

    for region in &regions {
        let spawn = region
            .spawnpoints
            .get("unemployed")
            .and_then(|pts| pts.first())
            .expect("each vanilla region must define an unemployed spawnpoint");
        let pos = spawn.to_world_pos();
        let center_sq = SquareCoord {
            x: pos.x.floor() as i32,
            y: pos.y.floor() as i32,
            z: pos.z,
        };
        let center_chunk = center_sq.chunk_coord();

        let mut verified = 0usize;
        let mut jumbo_placeholders = 0usize;
        let mut synth_sprites: HashSet<i32> = HashSet::new();
        let mut doors = 0usize;
        let mut windows = 0usize;
        let mut containers = 0usize;
        let mut trees = 0usize;
        let mut zi_min = u8::MAX;
        let mut zi_max = 0u8;
        let mut zi_sum = 0u64;
        let mut zi_nonzero = 0usize;
        let mut outdoor_walkable_squares = 0usize;

        let mut cell_cache: BTreeMap<(i32, i32), (barricade_formats::LotHeaderFull, Vec<u8>)> =
            BTreeMap::new();

        for cx in (center_chunk.x - 6)..=(center_chunk.x + 6) {
            for cy in (center_chunk.y - 6)..=(center_chunk.y + 6) {
                let coord = ChunkCoord { x: cx, y: cy };
                let chunk = loader
                    .load_chunk(coord)
                    .unwrap()
                    .unwrap_or_else(|| panic!("missing chunk {coord:?} in {}", region.name));
                let vstats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
                assert_eq!(vstats.world_version, WORLD_VERSION_42_23);
                verified += 1;
                doors += vstats.door_count;
                windows += vstats.window_count;
                containers += vstats.container_count;
                trees += vstats.tree_count;

                let mut chunk_sprites = HashSet::new();
                collect_server_ref_sprite_ids(&chunk.raw_iso_chunk, &mut chunk_sprites);
                if chunk_sprites.contains(&JUMBO_TREE_SYNTHETIC_ID) {
                    jumbo_placeholders += 1;
                }
                synth_sprites.extend(chunk_sprites);

                let zi = loader
                    .chunk_zombie_intensity(coord)
                    .unwrap()
                    .expect("existing cell must return zombie intensity");
                zi_min = zi_min.min(zi);
                zi_max = zi_max.max(zi);
                zi_sum += u64::from(zi);
                if zi > 0 {
                    zi_nonzero += 1;
                }

                // Verify `LotChunkTiles::is_outdoor_walkable` on the center chunk of each town.
                if coord == center_chunk {
                    let cell = coord.cell_coord();
                    let (header, lp_bytes) =
                        cell_cache.entry((cell.x, cell.y)).or_insert_with(|| {
                            let lh = std::fs::read(
                                muldraugh_dir.join(format!("{}_{}.lotheader", cell.x, cell.y)),
                            )
                            .unwrap();
                            let lp = std::fs::read(
                                muldraugh_dir.join(format!("world_{}_{}.lotpack", cell.x, cell.y)),
                            )
                            .unwrap();
                            (parse_lotheader_full(&lh).unwrap(), lp)
                        });
                    let local_cx = coord.x.rem_euclid(32) as u8;
                    let local_cy = coord.y.rem_euclid(32) as u8;
                    assert_eq!(header.chunk_zombie_intensity(local_cx, local_cy), zi);
                    let lot_tiles =
                        parse_lotpack_chunk(lp_bytes, header, local_cx, local_cy).unwrap();
                    for lx in 0..8u8 {
                        for ly in 0..8u8 {
                            if lot_tiles.is_outdoor_walkable(header, &tile_defs, lx, ly, 0) {
                                outdoor_walkable_squares += 1;
                                assert!(
                                    barricade_formats::room_index_for_square(
                                        header, &lot_tiles, lx, ly, 0
                                    )
                                    .is_none()
                                );
                            }
                        }
                    }
                }
            }
        }

        let unresolved: Vec<i32> = synth_sprites
            .iter()
            .copied()
            .filter(|&id| tile_defs.get_by_id(id).is_none())
            .collect();
        assert_eq!(
            verified, 169,
            "{}: expected 169 verified chunks",
            region.name
        );
        assert_eq!(
            jumbo_placeholders, 0,
            "{}: expected 0 jumbo_tree_01_0 placeholders",
            region.name
        );
        assert!(
            unresolved.is_empty(),
            "{}: unresolved sprite IDs: {unresolved:?}",
            region.name
        );
        assert!(
            zi_max > 0,
            "{}: expected non-zero zombie intensity inside 13x13 spawn grid",
            region.name
        );
        println!(
            "TOWN_GRID: region=\"{}\" center_chunk=({},{}) verified={verified}/169 sprites={} unresolved=0 jumbo_placeholders={jumbo_placeholders} doors={doors} windows={windows} containers={containers} trees={trees} zi=[min={zi_min},max={zi_max},avg={:.2},nonzero={zi_nonzero}/169] center_outdoor_walkable={outdoor_walkable_squares}/64",
            region.name,
            center_chunk.x,
            center_chunk.y,
            synth_sprites.len(),
            zi_sum as f64 / 169.0,
        );
    }
}
