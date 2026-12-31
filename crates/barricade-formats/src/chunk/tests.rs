use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::lotpack::{LOTPACK_CHUNK_COUNT, LOTPACK_CHUNKS_PER_CELL, LotSquareTiles};
use crate::map::{LOTHEADER_MAGIC, LOTPACK_MAGIC, cell_lotheader_path, cell_lotpack_path};
use crate::tiles::{JUMBO_TREE_SYNTHETIC_ID, JUMBO_TREE_SYNTHETIC_NAME, TILES_MAGIC};
use crate::zlib::decode_zlib_stored;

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
fn builds_valid_flat_chunk_42_23_with_crc_and_zlib_roundtrip() {
    let coord = ChunkCoord { x: 1336, y: 1172 };
    let chunk = build_flat_chunk_42_23(coord, "blends_street_01_101").unwrap();

    assert_eq!(chunk.coord, coord);
    assert!(chunk.doors.is_empty());
    assert!(chunk.containers.is_empty());

    let bin_hdr = parse_chunk_bin_header(&chunk.raw_iso_chunk).unwrap();
    assert_eq!(bin_hdr.world_version, WORLD_VERSION_42_23);
    assert_eq!(bin_hdr.payload_len + 9, chunk.raw_iso_chunk.len());

    let embedded_crc = i64::from_be_bytes(chunk.raw_iso_chunk[9..17].try_into().unwrap());
    assert_eq!(embedded_crc, chunk.checksum);
    assert_eq!(
        embedded_crc,
        i64::from(crc32_ieee(&chunk.raw_iso_chunk[17..]))
    );

    let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
    assert_eq!(stats.world_version, WORLD_VERSION_42_23);
    assert_eq!(stats.populated_squares, 64);
    assert_eq!(stats.total_objects, 64);
    assert_eq!(stats.door_count, 0);
    assert_eq!(stats.window_count, 0);
    assert_eq!(stats.container_count, 0);
    assert_eq!(stats.trailer_len, 28);

    let decompressed = decode_zlib_stored(&chunk.wire_compressed).unwrap();
    assert_eq!(decompressed, chunk.raw_iso_chunk);

    // Exact expected size for flat 64-square chunk:
    // 17 outer + 19 header + 64 * (8 zmask + 1 er + 1 bh + 8 obj + 1 sq_end) + 28 trailer = 1280 bytes.
    assert_eq!(chunk.raw_iso_chunk.len(), 17 + 19 + 64 * 19 + 28);
}

#[test]
fn synthesizes_multilevel_chunk_with_basement_doors_and_containers() {
    let header = LotHeaderFull {
        magic: LOTHEADER_MAGIC,
        version: 1,
        min_level: -1,
        max_level: 1,
        width: 8,
        height: 8,
        tile_names: vec![
            "floors_exterior_street_01_0".to_owned(),
            "floors_interior_tilesandwood_01_43".to_owned(),
            "walls_interior_house_01_37".to_owned(),
            "fixtures_doors_01_36".to_owned(),
            "appliances_refrigeration_01_5".to_owned(),
        ],
        rooms: Vec::new(),
        buildings: Vec::new(),
        zombie_intensity: Vec::new(),
    };
    let tiles = LotChunkTiles {
        local_cx: 24,
        local_cy: 20,
        squares: vec![
            LotSquareTiles {
                local_x: 0,
                local_y: 0,
                z: -1,
                room_id: None,
                tile_indices: vec![0],
            },
            LotSquareTiles {
                local_x: 0,
                local_y: 0,
                z: 0,
                room_id: Some(0),
                tile_indices: vec![1, 2, 3, 4],
            },
            LotSquareTiles {
                local_x: 0,
                local_y: 0,
                z: 1,
                room_id: None,
                tile_indices: vec![0, 2],
            },
        ],
        doors: Vec::new(),
        containers: Vec::new(),
    };

    let coord = ChunkCoord { x: 1336, y: 1172 };
    let chunk = synthesize_chunk_42_23(coord, &header, &tiles).unwrap();

    assert_eq!(
        i32::from_be_bytes(chunk.raw_iso_chunk[24..28].try_into().unwrap()),
        1
    );
    assert_eq!(
        i32::from_be_bytes(chunk.raw_iso_chunk[28..32].try_into().unwrap()),
        -1
    );
    assert_eq!(
        u64::from_be_bytes(chunk.raw_iso_chunk[36..44].try_into().unwrap()),
        0x0000_0003_8000_0000
    );

    let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
    assert_eq!(stats.min_level, -1);
    assert_eq!(stats.max_level, 1);
    assert_eq!(stats.populated_squares, 3);
    assert_eq!(stats.total_objects, 7);

    assert_eq!(chunk.doors.len(), 1);
    assert_eq!(
        chunk.doors[0].square,
        SquareCoord {
            x: 1336 * 8,
            y: 1172 * 8,
            z: 0,
        }
    );
    assert_eq!(chunk.doors[0].obj_index, 2);
    assert!(!chunk.doors[0].north);

    assert_eq!(chunk.containers.len(), 1);
    assert_eq!(chunk.containers[0].container_type, "fridge");
    assert_eq!(chunk.containers[0].obj_index, 3);
    assert_eq!(chunk.containers[0].index, 3);
    assert_eq!(
        decode_zlib_stored(&chunk.wire_compressed).unwrap(),
        chunk.raw_iso_chunk
    );
}

#[test]
fn synthesizes_interactive_door_window_container_with_overlays_and_verifies() {
    let tiles_blob = build_synthetic_tiles(&[
        (
            "floors_interior_tilesandwood_01",
            1,
            1,
            25, // 0x6000
            &[&[("solidfloor", ""), ("diamondFloor", "")]],
        ),
        (
            "overlay_grime_floor_01",
            1,
            1,
            59, // 0xE800
            &[&[("FloorOverlay", "")]],
        ),
        (
            "walls_interior_house_01",
            1,
            1,
            85, // 0x15000
            &[&[("WallN", "")]],
        ),
        (
            "overlay_grime_wall_01",
            1,
            1,
            60, // 0xEC00
            &[&[("WallOverlay", ""), ("attachedN", "")]],
        ),
        (
            "fixtures_doors_01",
            1,
            1,
            12, // 0x2C00
            &[&[("doorN", "")]],
        ),
        (
            "fixtures_windows_01",
            1,
            1,
            17, // 0x4000
            &[&[
                ("windowW", ""),
                ("OpenTileOffset", "2"),
                ("SmashedTileOffset", "4"),
                ("GlassRemovedOffset", "6"),
            ]],
        ),
        (
            "appliances_refrigeration_01",
            1,
            1,
            3, // 0x0800
            &[&[
                ("container", "fridge"),
                ("ContainerCapacity", "40"),
                ("Freezer", ""),
                ("FreezerCapacity", "20"),
            ]],
        ),
        ("e_americanholly_1", 1, 1, 10, &[&[("tree", "4")]]),
    ]);
    let tile_defs = TileDefinitions::parse_tiles_bytes(&tiles_blob).unwrap();

    let header = LotHeaderFull {
        magic: LOTHEADER_MAGIC,
        version: 1,
        min_level: 0,
        max_level: 0,
        width: 8,
        height: 8,
        tile_names: vec![
            "floors_interior_tilesandwood_01_0".to_owned(),
            "overlay_grime_floor_01_0".to_owned(),
            "walls_interior_house_01_0".to_owned(),
            "overlay_grime_wall_01_0".to_owned(),
            "fixtures_doors_01_0".to_owned(),
            "fixtures_windows_01_0".to_owned(),
            "appliances_refrigeration_01_0".to_owned(),
            "e_americanholly_1_0".to_owned(),
        ],
        rooms: Vec::new(),
        buildings: Vec::new(),
        zombie_intensity: Vec::new(),
    };
    let tiles = LotChunkTiles {
        local_cx: 0,
        local_cy: 0,
        squares: vec![LotSquareTiles {
            local_x: 2,
            local_y: 3,
            z: 0,
            room_id: Some(0),
            tile_indices: vec![0, 1, 2, 3, 4, 5, 6, 7],
        }],
        doors: Vec::new(),
        containers: Vec::new(),
    };

    let coord = ChunkCoord { x: 1336, y: 1172 };
    let chunk =
        synthesize_chunk_42_23_with_tiles(coord, &header, &tiles, Some(&tile_defs)).unwrap();

    // Overlays attach to floor (idx 0) and wall (idx 1), so emitted objects are:
    // [0] floor+overlay, [1] wall+overlay, [2] IsoDoor, [3] IsoWindow, [4] Fridge+Freezer, [5] IsoTree.
    let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
    assert_eq!(stats.world_version, WORLD_VERSION_42_23);
    assert_eq!(stats.populated_squares, 1);
    assert_eq!(stats.total_objects, 6);
    assert_eq!(stats.door_count, 1);
    assert_eq!(stats.window_count, 1);
    assert_eq!(stats.container_count, 2);
    assert_eq!(stats.tree_count, 1);
    assert_eq!(stats.trailer_len, 28);

    assert_eq!(chunk.doors.len(), 1);
    assert_eq!(chunk.doors[0].obj_index, 2);
    assert!(chunk.doors[0].north);
    assert_eq!(
        chunk.doors[0].square,
        SquareCoord {
            x: 1336 * 8 + 2,
            y: 1172 * 8 + 3,
            z: 0,
        }
    );

    assert_eq!(chunk.containers.len(), 2);
    assert_eq!(chunk.containers[0].obj_index, 4);
    assert_eq!(chunk.containers[0].index, 0);
    assert_eq!(chunk.containers[0].container_type, "fridge");
    assert_eq!(chunk.containers[1].obj_index, 4);
    assert_eq!(chunk.containers[1].index, 1);
    assert_eq!(chunk.containers[1].container_type, "freezer");

    // Verify zlib wire roundtrip.
    assert_eq!(
        decode_zlib_stored(&chunk.wire_compressed).unwrap(),
        chunk.raw_iso_chunk
    );

    // Verify strict rejection on corrupt CRC, truncated buffer, and trailing bytes.
    let mut bad_crc = chunk.raw_iso_chunk.clone();
    bad_crc[20] ^= 0xFF;
    assert!(matches!(
        verify_iso_chunk_42_23(&bad_crc),
        Err(FormatError::InvalidLayout { .. })
    ));
    assert!(matches!(
        verify_iso_chunk_42_23(&chunk.raw_iso_chunk[..chunk.raw_iso_chunk.len() - 1]),
        Err(FormatError::InvalidLayout { .. })
    ));
    let mut bad_ver = chunk.raw_iso_chunk.clone();
    bad_ver[1..5].copy_from_slice(&251i32.to_be_bytes());
    assert!(matches!(
        verify_iso_chunk_42_23(&bad_ver),
        Err(FormatError::UnsupportedVersion {
            format: "iso chunk",
            version: 251
        })
    ));
}

fn vegetation_chunk(names: &[&str], defs: Option<&TileDefinitions>) -> Vec<u8> {
    let header = LotHeaderFull {
        magic: LOTHEADER_MAGIC,
        version: 1,
        min_level: 0,
        max_level: 0,
        width: 8,
        height: 8,
        tile_names: names.iter().map(|&name| name.to_owned()).collect(),
        rooms: Vec::new(),
        buildings: Vec::new(),
        zombie_intensity: Vec::new(),
    };
    let tiles = LotChunkTiles {
        local_cx: 0,
        local_cy: 0,
        squares: vec![LotSquareTiles {
            local_x: 0,
            local_y: 0,
            z: 0,
            room_id: None,
            tile_indices: (0..names.len()).collect(),
        }],
        doors: Vec::new(),
        containers: Vec::new(),
    };
    synthesize_chunk_42_23_with_tiles(ChunkCoord { x: 1333, y: 1175 }, &header, &tiles, defs)
        .unwrap()
        .raw_iso_chunk
}

// The reference areas are single-level forest, with a floor and at most one plant or tree.
fn forest_squares(raw: &[u8]) -> Vec<(i32, Option<i32>)> {
    let stats = verify_iso_chunk_42_23(raw).unwrap();
    assert_eq!(
        (stats.min_level, stats.max_level, stats.populated_squares),
        (0, 0, 64)
    );
    let mut at = ISO_CHUNK_OUTER_HEADER_LEN;
    verify_chunk_header_v253(raw, &mut at).unwrap();
    let mut counts = VerifiedObjectCounts::default();
    let mut squares = Vec::new();
    for _ in 0..64 {
        assert_eq!(read_u64_be(raw, &mut at, "column").unwrap(), 1 << 32);
        verify_square_erosion(raw, &mut at).unwrap();
        let flags = read_u8(raw, &mut at, "flags").unwrap();
        assert!(
            matches!(flags, 0x11 | 0x13),
            "roof or unexpected stack at {at}"
        );
        assert_eq!(&raw[at..at + 3], &[0, 1, 0]);
        let floor = i32::from_be_bytes(raw[at + 3..at + 7].try_into().unwrap());
        verify_iso_object_v253(raw, &mut at, &mut counts).unwrap();
        let mut tree = None;
        if flags == 0x13 {
            if raw[at + 2] == ISO_CLASS_TREE {
                tree = Some(i32::from_be_bytes(raw[at + 3..at + 7].try_into().unwrap()));
            }
            verify_iso_object_v253(raw, &mut at, &mut counts).unwrap();
        }
        assert_eq!(read_u8(raw, &mut at, "multiplayer seen mask").unwrap(), 0);
        squares.push((floor, tree));
    }
    assert_eq!(at + stats.trailer_len, raw.len());
    squares
}

#[test]
#[ignore = "requires 42.23 PZ_GAME_DIR and the server-ref save in BARRICADE_SANDBOX_DIR"]
fn forest_generation_matches_reference_floors_and_sight_blockers() {
    let game = PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
    let map = std::env::var_os("PZ_SERVER_REF_MAP_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                std::env::var_os("BARRICADE_SANDBOX_DIR")
                    .expect("set BARRICADE_SANDBOX_DIR or PZ_SERVER_REF_MAP_DIR"),
            )
            .join("server-ref/Saves/Multiplayer/barricade_ref/map")
        });
    let save = map.parent().unwrap();
    let mut loader = NativeMapLoader::from_game_dir(&game, "Muldraugh, KY").unwrap();
    let params = fs::read(save.join("map_worldgen.bin")).unwrap();
    assert_eq!(&params[..8], b"WGEN\0\0\0\xfd");
    let len = usize::from(u16::from_be_bytes([params[8], params[9]]));
    loader.worldgen_seed = std::str::from_utf8(&params[10..10 + len])
        .unwrap()
        .encode_utf16()
        .fold(0i32, |hash, c| {
            hash.wrapping_mul(31).wrapping_add(i32::from(c))
        });
    let mut total = 0;
    for (cx, cy) in [(1320, 1164), (1320, 1166), (1336, 1162), (1336, 1164)] {
        // Request the far corner first: a tree can originate in a different 8x8 chunk.
        for (dx, dy) in [(1, 1), (0, 1), (1, 0), (0, 0)] {
            let coord = ChunkCoord {
                x: cx + dx,
                y: cy + dy,
            };
            let raw = NativeMapLoader::load_save_chunk_blob(save, coord)
                .unwrap()
                .unwrap();
            let expected = forest_squares(&raw);
            let generated = loader.load_chunk(coord).unwrap().unwrap();
            let actual = forest_squares(&decode_zlib_stored(&generated.wire_compressed).unwrap());
            let count = |s: &[(i32, Option<i32>)]| s.iter().filter(|(_, t)| t.is_some()).count();
            assert_eq!(
                count(&actual),
                count(&expected),
                "sight blockers in {coord:?}"
            );
            for (i, (a, b)) in actual.iter().zip(&expected).enumerate() {
                assert_eq!(a, b, "{coord:?} local ({},{})", i / 8, i % 8);
            }
            total += count(&actual);
        }
    }
    assert_eq!(total, 107);

    // This broader region includes inhabited (and mutable) urban squares. Check density
    // using the stock save's actual WGEN seed, independently of the default-seed smoke test.
    let mut stock_trees = 0;
    let mut actual_trees = 0;
    for x in 1330..=1342 {
        for y in 1166..=1178 {
            let at = ChunkCoord { x, y };
            let reference = NativeMapLoader::load_save_chunk_blob(save, at)
                .unwrap()
                .unwrap();
            let generated = loader.load_chunk(at).unwrap().unwrap();
            stock_trees += verify_iso_chunk_42_23(&reference).unwrap().tree_count;
            actual_trees += verify_iso_chunk_42_23(&generated.raw_iso_chunk)
                .unwrap()
                .tree_count;
        }
    }
    assert_eq!(stock_trees, 28);
    assert_eq!(actual_trees, stock_trees);
}

#[test]
fn serializes_spawned_tree_with_trunk_foliage_and_literal_species() {
    // 42.23 server-ref 1333/1175, (10667,9406): erosion at 1114, tree at 1141.
    let mut defs = TileDefinitions::parse_tiles_bytes(&build_synthetic_tiles(&[(
        "blends_natural_01",
        1,
        1,
        125,
        &[&[("solidfloor", "")]],
    )]))
    .unwrap();
    defs.merge_tiles_bytes(
        &build_synthetic_tiles(&[(
            "e_carolinasilverbellJUMBOXXL_1",
            4,
            1,
            12,
            &[[("tree", "8")].as_slice(); 4],
        )]),
        6,
    )
    .unwrap();
    let floor = "blends_natural_01_0";
    let leaves = "e_carolinasilverbellJUMBOXXL_1_3";
    let raw = vegetation_chunk(&[floor, leaves], Some(&defs));
    assert_eq!(verify_iso_chunk_42_23(&raw).unwrap().tree_count, 1);
    assert_eq!(raw[44], 0x05);
    assert_eq!(&raw[48..58], &[0, 0, 2, 0x82, 7, 6, 7, 0, 0, 0x13]);
    let tree = &raw[66..]; // after the 8-byte floor
    assert_eq!(&tree[..8], &[0, 1, 0x1c, 0, 0x20, 0x16, 0, 0x17]);
    assert_eq!(&tree[8..13], &[0, 0x20, 0x16, 3, 8]);
    // The server sends no object dictionary, so use the literal form of ID 6.
    assert_eq!(&tree[13..35], b"\x08\x00\x13Carolina Silverbell");
    assert_eq!(&tree[35..38], &[8, 56, 0]); // yield, damage/10, visibility
    assert_eq!(vegetation_chunk(&[floor, leaves, leaves], Some(&defs)), raw);
}

#[test]
fn fresh_roadside_vegetation_requires_first_erosion_update() {
    // 1329/1175 (10637,9400): map groundcover 0x10c12 becomes NaturePlants, not a texture.
    for marker in [
        "vegetation_groundcover_01_18",
        "blends_grassoverlays_01_43",
        "vegetation_foliage_01_11",
    ] {
        let raw = vegetation_chunk(&["blends_natural_01_53", marker], None);
        assert_eq!(verify_iso_chunk_42_23(&raw).unwrap().trailer_len, 11);
        assert_eq!(raw[raw.len() - 11], 0); // ErosionMain.initChunk computes soil and stamps -1
    }
}

#[test]
fn replaces_jumbo_tree_placeholder_with_deterministic_seasonal_iso_tree() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "barricade_formats_trees_{}_{}",
        std::process::id(),
        unique
    ));
    let td = root.join("media").join("tile_definitions");
    fs::create_dir_all(&td).unwrap();

    let base = build_synthetic_tiles(&[
        ("blends_natural_01", 1, 1, 125, &[&[("solidfloor", "")]]),
        (
            "vegetation_trees_01",
            10,
            1,
            71,
            &[[("tree", "2")].as_slice(); 10],
        ),
    ]);
    let jumbo = build_synthetic_tiles(&[
        (
            "e_riverbirchJUMBO_1",
            2,
            1,
            9,
            &[&[("tree", "5")], &[("tree", "6")]],
        ),
        (
            "e_redmapleJUMBO_1",
            2,
            1,
            8,
            &[&[("tree", "5")], &[("tree", "6")]],
        ),
    ]);
    fs::write(td.join("newtiledefinitions.tiles"), base).unwrap();
    fs::write(td.join("jumbo_trees.tiles"), jumbo).unwrap();

    let defs = TileDefinitions::load_from_game_dir(&root).unwrap();
    assert_eq!(
        defs.sprite_id_by_name(JUMBO_TREE_SYNTHETIC_NAME),
        Some(JUMBO_TREE_SYNTHETIC_ID)
    );

    let floor = "blends_natural_01_0";
    let stack = [floor, JUMBO_TREE_SYNTHETIC_NAME];
    let raw = vegetation_chunk(&stack, Some(&defs));
    assert_eq!(vegetation_chunk(&stack, Some(&defs)), raw);
    let stats = verify_iso_chunk_42_23(&raw).unwrap();
    assert_eq!(stats.tree_count, 1);

    let placeholder_bytes = JUMBO_TREE_SYNTHETIC_ID.to_be_bytes();
    let mut tree_marker = [0u8; 7];
    tree_marker[0] = ISO_OBJ_FLAG_NORMAL;
    tree_marker[1] = 0x01;
    tree_marker[2] = ISO_CLASS_TREE;
    tree_marker[3..7].copy_from_slice(&placeholder_bytes);
    assert!(
        !raw.windows(tree_marker.len()).any(|w| w == tree_marker),
        "synthesized IsoTree must never emit jumbo_tree_01_0 placeholder sprite"
    );

    let expected_def = defs.resolve_seasonal_tree(1333 * 8, 1175 * 8).unwrap();
    tree_marker[3..7].copy_from_slice(&expected_def.sprite_id.to_be_bytes());
    assert!(
        raw.windows(tree_marker.len()).any(|w| w == tree_marker),
        "synthesized IsoTree must emit resolved seasonal sprite {}",
        expected_def.name
    );

    // 1342/1166 (10736,9334): map ID 0x11809 has no texture in the 42.23 packs.
    let vegetation = [floor, "vegetation_trees_01_9"];
    assert_eq!(vegetation_chunk(&vegetation, Some(&defs)), raw);

    // 1322/1179 @362: ordinary stage 2 red maple uses leaves 12 sprites after the trunk.
    let mut defs = defs;
    let regular = build_synthetic_tiles(&[
        ("e_redmaple_1", 15, 1, 18, &[[("tree", "3")].as_slice(); 15]),
        (
            "e_riverbirch_1",
            15,
            1,
            19,
            &[[("tree", "3")].as_slice(); 15],
        ),
    ]);
    defs.merge_tiles_bytes(&regular, 2).unwrap();
    let ordinary = vegetation_chunk(&vegetation, Some(&defs));
    assert_eq!(ordinary[51], 0x12);
    let raw = vegetation_chunk(&[floor, "e_redmaple_1_2"], Some(&defs));
    assert_eq!(&raw[48..57], &[0, 0, 2, 0x12, 9, 2, 0, 0, 0x13]);
    assert_eq!(
        &raw[65..78],
        &[0, 1, 0x1c, 0, 0x10, 0x22, 2, 0x17, 0, 0x10, 0x22, 14, 8]
    );
    assert_eq!(&raw[89..92], &[2, 8, 0]);
    let no_floor = vegetation_chunk(&["vegetation_trees_01_9"], Some(&defs));
    assert_eq!(verify_iso_chunk_42_23(&no_floor).unwrap().tree_count, 0);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn native_map_loader_caches_cells_handles_missing_and_loads_save_blobs() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "barricade_formats_loader_{}_{}",
        std::process::id(),
        unique
    ));
    let map_dir = root.join("map_cells");
    let save_dir = root.join("save");
    fs::create_dir_all(&map_dir).unwrap();

    // Create 3 synthetic cells to verify cache eviction at capacity=2.
    for cell_x in 0..3 {
        let mut lh = Vec::new();
        lh.extend_from_slice(&LOTHEADER_MAGIC);
        lh.extend_from_slice(&1i32.to_le_bytes());
        lh.extend_from_slice(&2i32.to_le_bytes());
        lh.extend_from_slice(b"blends_street_01_101\nfixtures_doors_01_5\n");
        lh.extend_from_slice(&8i32.to_le_bytes());
        lh.extend_from_slice(&8i32.to_le_bytes());
        lh.extend_from_slice(&0i32.to_le_bytes());
        lh.extend_from_slice(&0i32.to_le_bytes());
        lh.extend_from_slice(&0i32.to_le_bytes()); // 0 rooms
        lh.extend_from_slice(&0i32.to_le_bytes()); // 0 buildings
        fs::write(
            cell_lotheader_path(&map_dir, CellCoord { x: cell_x, y: 0 }),
            lh,
        )
        .unwrap();

        let mut lp = Vec::new();
        lp.extend_from_slice(&LOTPACK_MAGIC);
        lp.extend_from_slice(&1i32.to_le_bytes());
        lp.extend_from_slice(&(LOTPACK_CHUNK_COUNT as i32).to_le_bytes());
        let base = (12 + LOTPACK_CHUNK_COUNT * 8) as u64;
        let words = [3i32, -1, 0, 1];
        let rec_len = (words.len() * 4) as u64;
        for slot in 0..LOTPACK_CHUNK_COUNT {
            let off = if slot == 0 { base } else { base + rec_len };
            lp.extend_from_slice(&off.to_le_bytes());
        }
        for w in words {
            lp.extend_from_slice(&w.to_le_bytes());
        }
        fs::write(
            cell_lotpack_path(&map_dir, CellCoord { x: cell_x, y: 0 }),
            lp,
        )
        .unwrap();
    }

    let mut loader = NativeMapLoader::with_cache_capacity(map_dir, 2);

    // Missing cell returns Ok(None) cleanly
    assert!(
        loader
            .load_chunk(ChunkCoord { x: 999, y: 999 })
            .unwrap()
            .is_none()
    );
    assert_eq!(loader.cached_cells(), 1);

    // Load chunks across 3 existing cells -> cache stays bounded at capacity=2
    for cell_x in 0..3 {
        let chunk = loader
            .load_chunk(ChunkCoord {
                x: cell_x * (LOTPACK_CHUNKS_PER_CELL as i32),
                y: 0,
            })
            .unwrap()
            .unwrap();
        assert_eq!(chunk.doors.len(), 1);
        assert!(loader.cached_cells() <= 2);
    }
    assert_eq!(loader.cached_cells(), 2);

    // Save blob loader: missing -> Ok(None), valid -> Ok(Some(bytes))
    let target = ChunkCoord { x: 1336, y: 1172 };
    assert!(
        NativeMapLoader::load_save_chunk_blob(&save_dir, target)
            .unwrap()
            .is_none()
    );
    let synth = build_flat_chunk_42_23(target, "blends_street_01_101").unwrap();
    let save_path = save_chunk_path(&save_dir, target);
    fs::create_dir_all(save_path.parent().unwrap()).unwrap();
    fs::write(&save_path, &synth.raw_iso_chunk).unwrap();
    let loaded_blob = NativeMapLoader::load_save_chunk_blob(&save_dir, target)
        .unwrap()
        .unwrap();
    assert_eq!(loaded_blob, synth.raw_iso_chunk);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn native_map_loader_from_game_dir_loads_tiles_and_synthesizes_interactive_objects() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "barricade_formats_gamedir_{}_{}",
        std::process::id(),
        unique
    ));
    let td = root.join("media").join("tile_definitions");
    let map_dir = root.join("media").join("maps").join("TestTown");
    fs::create_dir_all(&td).unwrap();
    fs::create_dir_all(&map_dir).unwrap();

    let tiles_blob = build_synthetic_tiles(&[
        ("blends_street_01", 1, 1, 126, &[&[("solidfloor", "")]]),
        ("fixtures_doors_01", 1, 1, 12, &[&[("doorN", "")]]),
        (
            "carpentry_01",
            1,
            1,
            6,
            &[&[("container", "crate"), ("ContainerCapacity", "60")]],
        ),
    ]);
    fs::write(td.join("newtiledefinitions.tiles"), tiles_blob).unwrap();

    let mut lh = Vec::new();
    lh.extend_from_slice(&LOTHEADER_MAGIC);
    lh.extend_from_slice(&1i32.to_le_bytes());
    lh.extend_from_slice(&3i32.to_le_bytes());
    lh.extend_from_slice(b"blends_street_01_0\nfixtures_doors_01_0\ncarpentry_01_0\n");
    lh.extend_from_slice(&8i32.to_le_bytes());
    lh.extend_from_slice(&8i32.to_le_bytes());
    lh.extend_from_slice(&0i32.to_le_bytes());
    lh.extend_from_slice(&0i32.to_le_bytes());
    // 1 room ("kitchen") spanning 3x2 inside chunk (0, 0)
    lh.extend_from_slice(&1i32.to_le_bytes());
    lh.extend_from_slice(b"kitchen\n");
    lh.extend_from_slice(&0i32.to_le_bytes());
    lh.extend_from_slice(&1i32.to_le_bytes());
    lh.extend_from_slice(&0i32.to_le_bytes());
    lh.extend_from_slice(&0i32.to_le_bytes());
    lh.extend_from_slice(&3i32.to_le_bytes());
    lh.extend_from_slice(&2i32.to_le_bytes());
    lh.extend_from_slice(&0i32.to_le_bytes());
    lh.extend_from_slice(&0i32.to_le_bytes());
    fs::write(cell_lotheader_path(&map_dir, CellCoord { x: 0, y: 0 }), lh).unwrap();

    let mut lp = Vec::new();
    lp.extend_from_slice(&LOTPACK_MAGIC);
    lp.extend_from_slice(&1i32.to_le_bytes());
    lp.extend_from_slice(&(LOTPACK_CHUNK_COUNT as i32).to_le_bytes());
    let base = (12 + LOTPACK_CHUNK_COUNT * 8) as u64;
    let words = [4i32, -1, 0, 1, 2];
    let rec_len = (words.len() * 4) as u64;
    for slot in 0..LOTPACK_CHUNK_COUNT {
        let off = if slot == 0 { base } else { base + rec_len };
        lp.extend_from_slice(&off.to_le_bytes());
    }
    for w in words {
        lp.extend_from_slice(&w.to_le_bytes());
    }
    fs::write(cell_lotpack_path(&map_dir, CellCoord { x: 0, y: 0 }), lp).unwrap();

    let mut loader = NativeMapLoader::from_game_dir(&root, "TestTown").unwrap();
    assert!(loader.tile_defs().is_some());

    let chunk = loader
        .load_chunk(ChunkCoord { x: 0, y: 0 })
        .unwrap()
        .unwrap();
    let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
    assert_eq!(stats.door_count, 1);
    assert_eq!(stats.container_count, 1);
    assert_eq!(chunk.doors.len(), 1);
    assert_eq!(chunk.doors[0].obj_index, 1);
    assert_eq!(chunk.containers.len(), 1);
    assert_eq!(chunk.containers[0].obj_index, 2);
    assert_eq!(chunk.containers[0].index, 0);
    assert_eq!(chunk.containers[0].container_type, "crate");

    let rooms = loader
        .load_chunk_rooms(ChunkCoord { x: 0, y: 0 })
        .unwrap()
        .unwrap();
    assert_eq!(rooms.len(), 1);
    assert_eq!(rooms[0].room_id, 0);
    assert_eq!(rooms[0].name, "kitchen");
    assert_eq!(rooms[0].z, 0);
    assert_eq!(rooms[0].square_count, 6);
    assert_eq!(
        loader
            .room_name_for_square(SquareCoord { x: 0, y: 0, z: 0 })
            .unwrap()
            .as_deref(),
        Some("kitchen")
    );
    assert_eq!(
        loader
            .room_name_for_square(SquareCoord { x: 7, y: 7, z: 0 })
            .unwrap(),
        None
    );
    let sq_rooms = loader
        .load_chunk_square_rooms(ChunkCoord { x: 0, y: 0 })
        .unwrap()
        .unwrap();
    assert_eq!(sq_rooms.len(), 6);
    assert_eq!(
        sq_rooms
            .get(&SquareCoord { x: 2, y: 1, z: 0 })
            .map(String::as_str),
        Some("kitchen")
    );
    assert!(
        loader
            .load_chunk_rooms(ChunkCoord { x: 999, y: 999 })
            .unwrap()
            .is_none()
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn synthesizes_iso_stove_light_switch_double_and_garage_doors_and_verifies() {
    let tiles_blob = build_synthetic_tiles(&[
        (
            "floors_interior_tilesandwood_01",
            1,
            1,
            25,
            &[&[("solidfloor", "")]],
        ),
        (
            "appliances_cooking_01",
            2,
            1,
            1,
            &[
                &[
                    ("IsoType", "IsoStove"),
                    ("container", "stove"),
                    ("ContainerCapacity", "15"),
                ],
                &[("IsoType", "IsoStove"), ("container", "microwave")],
            ],
        ),
        (
            "lighting_indoor_01",
            2,
            1,
            35,
            &[
                &[("lightswitch", "")],
                &[
                    ("lightswitch", ""),
                    ("lightR", "255"),
                    ("lightG", "100"),
                    ("lightB", "80"),
                ],
            ],
        ),
        (
            "fixtures_doors_fences_01",
            2,
            1,
            116,
            &[
                &[("doorN", ""), ("DoubleDoor", "1")],
                &[("doorW", ""), ("GarageDoor", "2")],
            ],
        ),
    ]);
    let tile_defs = TileDefinitions::parse_tiles_bytes(&tiles_blob).unwrap();
    let header = LotHeaderFull {
        magic: LOTHEADER_MAGIC,
        version: 1,
        min_level: 0,
        max_level: 0,
        width: 8,
        height: 8,
        tile_names: vec![
            "floors_interior_tilesandwood_01_0".to_owned(),
            "appliances_cooking_01_0".to_owned(),
            "lighting_indoor_01_0".to_owned(),
            "lighting_indoor_01_1".to_owned(),
            "fixtures_doors_fences_01_0".to_owned(),
            "fixtures_doors_fences_01_1".to_owned(),
        ],
        rooms: vec![crate::lotpack::LotRoom {
            name: "kitchen".to_owned(),
            layer: 0,
            rects: vec![crate::lotpack::LotRoomRect {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            }],
            meta_objects: Vec::new(),
        }],
        buildings: Vec::new(),
        zombie_intensity: Vec::new(),
    };
    let tiles = LotChunkTiles {
        local_cx: 0,
        local_cy: 0,
        squares: vec![LotSquareTiles {
            local_x: 1,
            local_y: 1,
            z: 0,
            room_id: Some(0),
            tile_indices: vec![0, 1, 2, 3, 4, 5],
        }],
        doors: Vec::new(),
        containers: Vec::new(),
    };

    let chunk = synthesize_chunk_42_23_with_tiles(
        ChunkCoord { x: 0, y: 0 },
        &header,
        &tiles,
        Some(&tile_defs),
    )
    .unwrap();
    let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
    assert_eq!(stats.stove_count, 1);
    assert_eq!(stats.light_switch_count, 2);
    assert_eq!(stats.door_count, 2);
    assert_eq!(stats.container_count, 1);

    assert_eq!(chunk.stoves.len(), 1);
    assert_eq!(chunk.stoves[0].obj_index, 1);
    assert_eq!(chunk.stoves[0].container_type.as_deref(), Some("stove"));

    assert_eq!(chunk.light_switches.len(), 2);
    assert!(chunk.light_switches[0].light_room);
    assert_eq!(chunk.light_switches[0].room_id, 0);
    assert!(!chunk.light_switches[1].light_room);
    assert_eq!(chunk.light_switches[1].room_id, -1);

    assert_eq!(chunk.doors.len(), 2);
    assert_eq!(chunk.doors[0].double_door_index, Some(1));
    assert_eq!(chunk.doors[0].garage_door_index, None);
    assert_eq!(chunk.doors[1].double_door_index, None);
    assert_eq!(chunk.doors[1].garage_door_index, Some(2));
}

fn light_switch_record(raw: &[u8], sprite: i32) -> &[u8] {
    let start = raw
        .windows(7)
        .position(|w| w[..3] == [0, 1, 29] && w[3..] == sprite.to_be_bytes())
        .expect("serialized IsoLightSwitch");
    let mut end = start;
    verify_iso_object_v253(raw, &mut end, &mut VerifiedObjectCounts::default()).unwrap();
    &raw[start..end]
}

#[test]
fn streetlight_uses_an_active_fixed_switch_without_changing_other_lights() {
    let fixed = &[
        ("lightswitch", ""),
        ("streetlight", ""),
        ("lightR", "255"),
        ("lightG", "80"),
        ("lightB", "20"),
        ("LightRadius", "60"),
    ];
    let bulb = &[("lightswitch", ""), ("lightR", "255"), ("IsMoveAble", "")];
    let sign = &[("streetlight", ""), ("lightR", "255")];
    let tiles = build_synthetic_tiles(&[("lighting_outdoor_01", 3, 1, 36, &[fixed, bulb, sign])]);
    let defs = TileDefinitions::parse_tiles_bytes(&tiles).unwrap();
    let names = [
        "lighting_outdoor_01_0",
        "lighting_outdoor_01_1",
        "lighting_outdoor_01_2",
    ];
    let raw = vegetation_chunk(&names, Some(&defs));
    assert_eq!(verify_iso_chunk_42_23(&raw).unwrap().light_switch_count, 2);
    let lamp = light_switch_record(&raw, 35840);
    assert_eq!(lamp[8], 0); // lightRoom
    assert_eq!(&lamp[9..17], &(-1_i64).to_be_bytes());
    assert_eq!(&lamp[17..19], &[1, 0]);
    assert_eq!(&lamp[19..], &[0xff; 12]);
    assert_eq!(&light_switch_record(&raw, 35841)[17..19], &[0, 1]);
}

#[test]
#[ignore = "requires 42.23 PZ_GAME_DIR and the server-ref save in BARRICADE_SANDBOX_DIR"]
fn muldraugh_streetlights_match_reference_switch_records() {
    let game = PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
    let save = PathBuf::from(std::env::var_os("BARRICADE_SANDBOX_DIR").unwrap())
        .join("server-ref/Saves/Multiplayer/barricade_ref");
    let mut loader = NativeMapLoader::from_game_dir(&game, "Muldraugh, KY").unwrap();
    for (x, y, sprite) in [
        (1332, 1167, 35848),
        (1333, 1170, 35849),
        (1333, 1178, 35849),
        (1334, 1175, 35851),
        (1329, 1188, 183437),
    ] {
        let coord = ChunkCoord { x, y };
        let reference = NativeMapLoader::load_save_chunk_blob(&save, coord)
            .unwrap()
            .unwrap();
        verify_iso_chunk_42_23(&reference).unwrap();
        let chunk = loader.load_chunk(coord).unwrap().unwrap();
        let raw = decode_zlib_stored(&chunk.wire_compressed).unwrap();
        verify_iso_chunk_42_23(&raw).unwrap();
        assert_eq!(
            light_switch_record(&raw, sprite),
            light_switch_record(&reference, sprite),
            "{coord:?}"
        );
    }
}

fn finalize_synthetic_chunk(body: Vec<u8>) -> Vec<u8> {
    let total_len = (ISO_CHUNK_OUTER_HEADER_LEN + body.len()) as i32;
    let crc = i64::from(crc32_ieee(&body));
    let mut raw = Vec::with_capacity(ISO_CHUNK_OUTER_HEADER_LEN + body.len());
    raw.push(0x00); // debug = false
    raw.extend_from_slice(&WORLD_VERSION_42_23.to_be_bytes());
    raw.extend_from_slice(&total_len.to_be_bytes());
    raw.extend_from_slice(&crc.to_be_bytes());
    raw.extend_from_slice(&body);
    raw
}

#[test]
fn verify_iso_chunk_v253_covers_blood_splats_generators_erosion_and_objects() {
    let mut body = Vec::new();
    // Header with partial blending depths (bm=0x07 != 0x0F, partial=1 -> 4 depth bytes)
    // + 1 partial attachment coord (12 B) + 2 floor blood splats (18 B).
    body.push(0x00); // blendingDoneFull
    body.push(0x07); // blendingModified (missing E)
    body.push(0x01); // blendingDonePartial
    body.extend_from_slice(&[1, 2, 3, 4]); // 4 i8 blending depths
    body.push(0x00); // attachmentsDoneFull
    body.push(0x07); // attachmentsState
    body.extend_from_slice(&1i16.to_be_bytes()); // partial coord count = 1
    body.extend_from_slice(&[0u8; 12]); // xyz partial coord
    body.extend_from_slice(&0i32.to_be_bytes()); // max_level
    body.extend_from_slice(&0i32.to_be_bytes()); // min_level
    body.extend_from_slice(&2i32.to_be_bytes()); // blood splat count = 2
    body.extend_from_slice(&[0u8; 18]); // 2 * 9 B splats

    // Column 0 has z=0 square with:
    // - erosion 0x10 (3 categories): WallVines (2,0) w/ top, WallCracks (2,1) w/ top + stage escape 0x80, NatureTrees (0,0)
    // - 3 objects: absent (serialize=0), Barricade (cls 27), Radio w/ DeviceData (cls 9)
    // - secondary extension 0x02 (KahluaTable) + visibility 0x03
    body.extend_from_slice(&(1u64 << 32).to_be_bytes());
    body.push(0x11); // erosion: init (0x01) + count=3 (0x10)
    body.extend_from_slice(&[10, 5, 2]); // noiseMain, soil, magicNum
    // Cat 1: WallVines (2,0), top=1
    body.extend_from_slice(&[2, 0, 1, 0x08]);
    body.extend_from_slice(&[0u8; 8]); // trees tail + curId
    body.push(1); // top = true
    body.extend_from_slice(&[0u8; 7]);
    // Cat 2: WallCracks (2,1), stage escape 0x80, top=1
    body.extend_from_slice(&[2, 1, 1, 0x80, 6]);
    body.extend_from_slice(&[0u8; 11]);
    body.push(1); // top = true
    body.extend_from_slice(&[0u8; 11]);
    // Cat 3: NatureTrees (0,0)
    body.extend_from_slice(&[0, 0, 2, 0x08]);
    body.extend_from_slice(&[0u8; 4]);

    body.push(0x15 | ISO_SQUARE_BIT_SECONDARY); // 3 objects + overlayDone + secondary
    // Obj 1: absent (serialize=0)
    body.extend_from_slice(&[0x00, 0x00]);
    // Obj 2: IsoBarricade (cls 27, no O): dir(1), count(4), 4*i16 + 2*i16
    body.extend_from_slice(&[0x02, 0x01, 27, 0, 4]);
    body.extend_from_slice(&[0u8; 12]);
    // Obj 3: IsoRadio (cls 9) with custom RGB (0x08) and DeviceData (device=1, no presets, no media)
    body.extend_from_slice(&[0x00, 0x01, 9]);
    body.extend_from_slice(&123i32.to_be_bytes()); // sprite_id
    body.push(0x08); // custom RGB
    body.extend_from_slice(&[10, 20, 30]);
    body.push(1); // hasDevice = true
    body.extend_from_slice(&5u16.to_be_bytes());
    body.extend_from_slice(b"Radio");
    body.extend_from_slice(&[0u8; 48]); // core fields
    body.push(0); // hasPresets = false
    body.extend_from_slice(&[0u8; 3]); // mediaIndex + mediaType
    body.push(0); // hasMediaItem = false
    body.push(0); // noTransmit

    // Secondary bitheader: KahluaTable (0x02) with 1 string->bool pair
    body.push(0x02);
    body.extend_from_slice(&1i32.to_be_bytes()); // 1 pair
    body.push(0); // key tag = string
    body.extend_from_slice(&1u16.to_be_bytes());
    body.push(b'k');
    body.push(3); // value tag = bool
    body.push(1);
    // Local save visibility = 0x03
    body.push(0x03);

    // Remaining 63 empty columns
    for _ in 1..64 {
        body.extend_from_slice(&0u64.to_be_bytes());
    }

    // Footer with erosion_init=1, 2 generators (2 * 9 = 18 B), 0 vehicles, lootHour=-1, 1 spawned room (8 B)
    body.push(0x01);
    body.extend_from_slice(&[0u8; 17]);
    body.extend_from_slice(&2i16.to_be_bytes());
    body.extend_from_slice(&[0u8; 18]);
    body.extend_from_slice(&0i16.to_be_bytes());
    body.extend_from_slice(&(-1i32).to_be_bytes());
    body.extend_from_slice(&1i16.to_be_bytes());
    body.extend_from_slice(&42i64.to_be_bytes());

    let raw = finalize_synthetic_chunk(body.clone());
    let stats = verify_iso_chunk_42_23(&raw).unwrap();
    assert_eq!(stats.populated_squares, 1);
    assert_eq!(stats.total_objects, 3);
    assert_eq!(stats.trailer_len, 1 + 17 + 2 + 18 + 2 + 4 + 2 + 8);

    // Reject blood splat count > 1000
    let mut too_many_splats = body;
    // Offset of blood splat count inside body: 3 + 4 + 2 + 2 + 12 + 8 = 31
    too_many_splats[31..35].copy_from_slice(&1001i32.to_be_bytes());
    let raw_bad = finalize_synthetic_chunk(too_many_splats);
    assert!(matches!(
        verify_iso_chunk_42_23(&raw_bad),
        Err(FormatError::LimitExceeded {
            kind: "iso chunk floor blood splats",
            len: 1001,
            max: 1000
        })
    ));
}

#[test]
fn synthesizes_have_roof_bit_and_attaches_countertop_and_east_wall_overlay() {
    let tiles_blob = build_synthetic_tiles(&[
        ("floors_interior_01", 1, 1, 25, &[&[("solidfloor", "")]]),
        ("walls_exterior_01", 1, 1, 85, &[&[("WallSE", "")]]),
        (
            "overlay_grime_wall_01",
            1,
            1,
            60,
            &[&[("WallOverlay", ""), ("attachedE", "")]],
        ),
        (
            "fixtures_counters_01",
            2,
            1,
            11,
            &[&[("CountertopAttach", "")], &[("Countertop", "")]],
        ),
        ("roofs_01", 1, 1, 90, &[&[("BlockRain", "")]]),
    ]);
    let defs = TileDefinitions::parse_tiles_bytes(&tiles_blob).unwrap();

    let header = LotHeaderFull {
        magic: LOTHEADER_MAGIC,
        version: 1,
        min_level: 0,
        max_level: 1,
        width: 8,
        height: 8,
        tile_names: vec![
            "floors_interior_01_0".to_owned(),
            "walls_exterior_01_0".to_owned(),
            "overlay_grime_wall_01_0".to_owned(),
            "fixtures_counters_01_0".to_owned(),
            "fixtures_counters_01_1".to_owned(),
            "roofs_01_0".to_owned(),
        ],
        rooms: Vec::new(),
        buildings: Vec::new(),
        zombie_intensity: Vec::new(),
    };

    let tiles = LotChunkTiles {
        local_cx: 0,
        local_cy: 0,
        squares: vec![
            // (0,0,z=0) covered by BlockRain at (0,0,z=1): must get haveRoof (0x20)
            // and attach both attachedE WallOverlay and Countertop -> 3 objects total.
            LotSquareTiles {
                local_x: 0,
                local_y: 0,
                z: 0,
                room_id: None,
                tile_indices: vec![0, 1, 2, 3, 4],
            },
            LotSquareTiles {
                local_x: 0,
                local_y: 0,
                z: 1,
                room_id: None,
                tile_indices: vec![5],
            },
            // (0,1,z=0) uncovered outdoor square: must NOT set haveRoof (0x20).
            LotSquareTiles {
                local_x: 0,
                local_y: 1,
                z: 0,
                room_id: None,
                tile_indices: vec![0],
            },
        ],
        doors: Vec::new(),
        containers: Vec::new(),
    };

    let chunk =
        synthesize_chunk_42_23_with_tiles(ChunkCoord { x: 0, y: 0 }, &header, &tiles, Some(&defs))
            .unwrap();
    let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
    // (0,0,0) has 3 objects (floor, wall+attachedE, counter+countertop), (0,0,1) has 1, (0,1,0) has 1.
    assert_eq!(stats.total_objects, 5);
    assert_eq!(
        chunk
            .square_object_counts
            .get(&SquareCoord { x: 0, y: 0, z: 0 }),
        Some(&3)
    );
    // Column 0 starts at offset 36: 8B z_mask + 1B erosion(0x00) + 1B sq_bh for (0,0,0).
    let sq0_bh = chunk.raw_iso_chunk[36 + 8 + 1];
    assert_eq!(sq0_bh, ISO_SQUARE_BIT_3_OBJ | ISO_SQUARE_BIT_HAVE_ROOF);

    // Locate column 1 (0,1,0) z_mask and confirm sq_bh has NO haveRoof bit.
    let z0_mask = (1u64 << 32).to_be_bytes();
    let col1_pos = chunk.raw_iso_chunk[46..]
        .windows(8)
        .position(|w| w == z0_mask)
        .unwrap()
        + 46;
    let sq1_bh = chunk.raw_iso_chunk[col1_pos + 8 + 1];
    assert_eq!(sq1_bh, ISO_SQUARE_BIT_1_OBJ);
}

#[test]
fn native_map_loader_exports_chunk_zombie_intensity() {
    let root = std::env::temp_dir().join(format!("barricade_formats_zi_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    let mut lh = Vec::new();
    lh.extend_from_slice(&LOTHEADER_MAGIC);
    lh.extend_from_slice(&1i32.to_le_bytes());
    lh.extend_from_slice(&1i32.to_le_bytes());
    lh.extend_from_slice(b"blends_street_01_0\n");
    lh.extend_from_slice(&8i32.to_le_bytes());
    lh.extend_from_slice(&8i32.to_le_bytes());
    lh.extend_from_slice(&0i32.to_le_bytes());
    lh.extend_from_slice(&0i32.to_le_bytes());
    lh.extend_from_slice(&0i32.to_le_bytes()); // 0 rooms
    lh.extend_from_slice(&0i32.to_le_bytes()); // 0 buildings
    let mut zi = vec![0u8; LOTPACK_CHUNK_COUNT];
    zi[24 * 32 + 20] = 77;
    lh.extend_from_slice(&zi);
    fs::write(cell_lotheader_path(&root, CellCoord { x: 41, y: 36 }), lh).unwrap();

    let mut lp = Vec::new();
    lp.extend_from_slice(&LOTPACK_MAGIC);
    lp.extend_from_slice(&1i32.to_le_bytes());
    lp.extend_from_slice(&(LOTPACK_CHUNK_COUNT as i32).to_le_bytes());
    let base = (12 + LOTPACK_CHUNK_COUNT * 8) as u64;
    for _ in 0..LOTPACK_CHUNK_COUNT {
        lp.extend_from_slice(&base.to_le_bytes());
    }
    fs::write(cell_lotpack_path(&root, CellCoord { x: 41, y: 36 }), lp).unwrap();

    let mut loader = NativeMapLoader::new(root.clone());
    assert_eq!(
        loader
            .chunk_zombie_intensity(ChunkCoord {
                x: 41 * 32 + 24,
                y: 36 * 32 + 20,
            })
            .unwrap(),
        Some(77)
    );
    assert_eq!(
        loader
            .chunk_zombie_intensity(ChunkCoord {
                x: 41 * 32,
                y: 36 * 32,
            })
            .unwrap(),
        Some(0)
    );
    assert_eq!(
        loader
            .chunk_zombie_intensity(ChunkCoord { x: 9999, y: 9999 })
            .unwrap(),
        None
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn attaches_wall_overlay_to_first_wall_window_and_garage_door_and_marks_bush_erosion() {
    let tiles_blob = build_synthetic_tiles(&[
        ("blends_street_01", 1, 1, 30, &[&[("solidfloor", "")]]),
        ("walls_interior_house_04", 1, 1, 31, &[&[("WallW", "")]]),
        (
            "location_restaurant_pileocrepe_01",
            1,
            1,
            32,
            &[&[("WallWTrans", "")]],
        ),
        (
            "walls_commercial_02",
            1,
            1,
            33,
            &[&[("windowW", ""), ("WindowLocked", "")]],
        ),
        (
            "walls_garage_01",
            1,
            1,
            34,
            &[&[("GarageDoor", "4"), ("doorW", "")]],
        ),
        (
            "overlay_grime_wall_01",
            2,
            1,
            35,
            &[
                &[("WallOverlay", ""), ("attachedW", "")],
                &[("WallOverlay", ""), ("attachedE", "")],
            ],
        ),
        ("f_bushes_1", 1, 1, 36, &[&[]]),
    ]);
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
            "walls_interior_house_04_0".to_owned(),
            "location_restaurant_pileocrepe_01_0".to_owned(),
            "walls_commercial_02_0".to_owned(),
            "walls_garage_01_0".to_owned(),
            "overlay_grime_wall_01_0".to_owned(),
            "overlay_grime_wall_01_1".to_owned(),
            "f_bushes_1_0".to_owned(),
        ],
        rooms: Vec::new(),
        buildings: Vec::new(),
        zombie_intensity: Vec::new(),
    };

    let tiles = LotChunkTiles {
        local_cx: 0,
        local_cy: 0,
        squares: vec![
            // Square (0,0): two West walls + attachedW overlay -> attaches to FIRST wall, 3 objects total.
            LotSquareTiles {
                local_x: 0,
                local_y: 0,
                z: 0,
                room_id: None,
                tile_indices: vec![0, 1, 2, 5],
            },
            // Square (1,0): West window + attachedW overlay -> attaches to window, 2 objects total.
            LotSquareTiles {
                local_x: 1,
                local_y: 0,
                z: 0,
                room_id: None,
                tile_indices: vec![0, 3, 5],
            },
            // Square (2,0): West garage door + attachedW + attachedE -> attachedW attaches to garage door,
            // attachedE stays standalone (matches 1326/1175 reference), 3 objects total.
            LotSquareTiles {
                local_x: 2,
                local_y: 0,
                z: 0,
                room_id: None,
                tile_indices: vec![0, 4, 5, 6],
            },
            // Square (3,0): raw f_bushes_1_* placeholder must trigger ErosionMain.initChunk (init=0).
            LotSquareTiles {
                local_x: 3,
                local_y: 0,
                z: 0,
                room_id: None,
                tile_indices: vec![0, 7],
            },
        ],
        doors: Vec::new(),
        containers: Vec::new(),
    };

    let coord = ChunkCoord { x: 1326, y: 1175 };
    let synth = synthesize_chunk_42_23_with_tiles(coord, &header, &tiles, Some(&defs)).unwrap();
    let stats = verify_iso_chunk_42_23(&synth.raw_iso_chunk).unwrap();
    assert_eq!(stats.populated_squares, 4);
    assert_eq!(stats.total_objects, 10);

    let base_x = coord.x * 8;
    let base_y = coord.y * 8;
    assert_eq!(
        synth.square_object_counts.get(&SquareCoord {
            x: base_x,
            y: base_y,
            z: 0
        }),
        Some(&3)
    );
    assert_eq!(
        synth.square_object_counts.get(&SquareCoord {
            x: base_x + 1,
            y: base_y,
            z: 0
        }),
        Some(&2)
    );
    assert_eq!(
        synth.square_object_counts.get(&SquareCoord {
            x: base_x + 2,
            y: base_y,
            z: 0
        }),
        Some(&3)
    );

    // Verify first wall on (0,0) received the attachedW sprite rather than the second wall.
    let first_wall_id = defs.sprite_id_by_name("walls_interior_house_04_0").unwrap();
    let overlay_w_id = defs.sprite_id_by_name("overlay_grime_wall_01_0").unwrap();
    let mut expected_pattern = Vec::new();
    expected_pattern.extend_from_slice(&first_wall_id.to_be_bytes());
    expected_pattern.push(0x03); // OBJ_BH_ATTACHED_SINGLE
    expected_pattern.extend_from_slice(&overlay_w_id.to_be_bytes());
    assert!(
        synth
            .raw_iso_chunk
            .windows(expected_pattern.len())
            .any(|w| w == expected_pattern.as_slice()),
        "attachedW overlay must attach to the first West wall (CellLoader.getWall order)"
    );

    // Verify chunk footer has erosion init = 0 because f_bushes_1_0 is present on z=0.
    let raw = &synth.raw_iso_chunk;
    assert_eq!(
        raw[raw.len() - 11],
        0,
        "f_bushes_1_* square must leave erosion init=0 so ErosionMain initializes bushes"
    );
}
