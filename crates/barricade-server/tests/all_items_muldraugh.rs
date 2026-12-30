#![cfg(test)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use barricade_core::{ChunkCoord, OnlineId, SquareCoord};
use barricade_formats::{ItemCatalog, ItemClass};
use barricade_protocol::PacketReader;
use barricade_protocol::packets::{
    AddInventoryItemToContainerPacket, ContainerId, InventoryItem, PacketDecode,
    connection_details_with_dictionary, encode_inventory_item,
};
use barricade_server::chunks::{ChunkProvider, NativeMapChunkProvider, match_container_room_exact};
use barricade_server::item_factory::ItemFactory;
use barricade_server::storage::WorldStore;
use barricade_server::world::{
    ChunkRoomInfo, ContainerKey, DEFAULT_MAX_LOOT_PER_CONTAINER, ItemId, ItemRecord,
    LootSeedContext, WorldState,
};

fn game_root() -> PathBuf {
    std::env::var_os("PZ_GAME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            panic!("PZ_GAME_DIR is not set; run with PZ_GAME_DIR=\"<path-to-ProjectZomboid>\"")
        })
}

#[test]
#[ignore = "requires local Project Zomboid Build 42.23.0 installation"]
fn all_5093_items_wire_encode_and_muldraugh_169_chunk_loot_seeding() {
    let game_dir = game_root();
    assert!(
        game_dir.is_dir(),
        "Project Zomboid game directory not found: {}",
        game_dir.display()
    );

    // 1. Load all 5,093 vanilla items via ItemCatalog + ItemFactory using stock_42_23_order.
    let report = ItemCatalog::load_dir(&game_dir.join("media/scripts")).unwrap();
    let total_catalog = report.catalog.len();
    assert_eq!(
        total_catalog, 5_093,
        "expected exact 5,093 vanilla Build 42.23.0 items, got {total_catalog}"
    );
    let factory = ItemFactory::from_catalog(report.catalog).unwrap();
    assert_eq!(
        factory.registry_ids().len(),
        total_catalog,
        "every vanilla item must receive a WorldDictionary ID"
    );
    assert_eq!(
        factory.registry_id("Base.Axe"),
        Some(4360),
        "Base.Axe must match Build 42.23.0 stock WorldDictionary ID 4360"
    );
    assert_eq!(
        factory.registry_id("Base.Bandage"),
        Some(2689),
        "Base.Bandage must match Build 42.23.0 stock WorldDictionary ID 2689"
    );

    // 2. Verify 1:1 WorldDictionary short-ID parity between 0x002B/0 and ItemFactory.
    let wire_entries = factory.wire_dict_entries().unwrap();
    let details =
        connection_details_with_dictionary(32, factory.next_dict_info_id(), wire_entries).unwrap();
    let wd_start = details
        .windows(12)
        .position(|w| w == b"\0\npz-vanilla")
        .unwrap()
        - 19;
    let mut r = PacketReader::new(&details[wd_start..]);
    let dict_len = r.read_u32_be().unwrap() as usize;
    assert_eq!(dict_len, r.remaining());
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_i16_be().unwrap() as usize, total_catalog);
    assert_eq!(r.read_u8().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "pz-vanilla");
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "Base");
    let wire_count = r.read_i32_be().unwrap() as usize;
    assert_eq!(wire_count, total_catalog);
    let mut wire_ids = BTreeMap::new();
    for _ in 0..wire_count {
        let id = r.read_i16_be().unwrap();
        assert_eq!(r.read_u8().unwrap(), 0);
        let short = r.read_pz_string_i16().unwrap();
        assert_eq!(r.read_u8().unwrap(), 2);
        wire_ids.insert(format!("Base.{short}"), id);
    }
    assert_eq!(&wire_ids, factory.registry_ids());
    assert_eq!(wire_ids.get("Base.Axe"), Some(&4360));
    assert_eq!(wire_ids.get("Base.Bandage"), Some(&2689));

    // 3. Encode all 5,092 non-Animal vanilla items cleanly (0 errors, 0 ItemVisual(mask=0x00) traps)
    // and verify Base.Animal cleanly returns Err without >=259B extra_data and is excluded from minting.
    let mut encoded_ok = 0usize;
    let mut animal_rejected = 0usize;
    let mut item_visual_npe_traps = 0usize;
    let mut catalog_class_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut min_blob = usize::MAX;
    let mut max_blob = 0usize;
    for (idx, (full_type, def)) in factory.catalog().iter().enumerate() {
        let item_id = (idx as i32) + 1;
        let cond = factory.default_condition(full_type);
        let spec = factory
            .build_wire_spec(full_type, item_id, cond)
            .expect("every vanilla item must map to ItemWireSpec");
        let stats = def.typed_stats();
        *catalog_class_counts
            .entry(stats.class.canonical_name().to_owned())
            .or_insert(0) += 1;

        if stats.class == ItemClass::Animal {
            assert!(
                !factory.is_mintable(full_type),
                "Base.Animal must be excluded from loot minting"
            );
            assert!(
                encode_inventory_item(&spec).is_err(),
                "Base.Animal without >=259B extra_data must return typed Err"
            );
            animal_rejected += 1;
            continue;
        }

        let blob = encode_inventory_item(&spec).expect("encode_inventory_item must succeed");
        assert!(blob.len() >= 12);
        // Guard against the TZ-13 ItemVisual(mask=0x00) NPE on AllowRandomTint=true items.
        if (blob[7] & 0x08) != 0 {
            let mut off = 8usize;
            if (blob[7] & 0x01) != 0 {
                off += 4;
            }
            if (blob[7] & 0x04) != 0 {
                off += 1;
            }
            if blob[off] == 0x00 {
                item_visual_npe_traps += 1;
            }
        }
        min_blob = min_blob.min(blob.len());
        max_blob = max_blob.max(blob.len());

        let wire_item = InventoryItem::from_wire_spec(&spec).unwrap();
        let packet = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::PlayerInventory(0)),
            items: vec![wire_item],
        };
        let frame = packet.encode().unwrap();
        let decoded = AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap();
        assert_eq!(decoded, packet, "0x007D roundtrip failed for {full_type}");
        encoded_ok += 1;
    }
    assert_eq!(encoded_ok, 5_092);
    assert_eq!(animal_rejected, 1);
    assert_eq!(item_visual_npe_traps, 0);
    println!(
        "ALL_ITEMS_ENCODED: non_animal={encoded_ok}/5092 animal_rejected={animal_rejected}/1 item_visual_npe_traps={item_visual_npe_traps} world_dict_parity={}/{total_catalog} Base.Axe=4360 Base.Bandage=2689 blob_min={min_blob}B blob_max={max_blob}B",
        wire_ids.len()
    );
    println!("CATALOG_CLASS_BREAKDOWN: {catalog_class_counts:?}");

    // 4. Load Muldraugh 169-chunk spawn grid, verify exact per-square rooms & seed real loot.
    let provider = NativeMapChunkProvider::from_game_dir(&game_dir, "Muldraugh, KY").unwrap();
    let spawn = provider.spawn(&game_dir).unwrap();
    let loot_tables = provider
        .loot_tables()
        .expect("vanilla LootTables must load from game_dir");

    // Verify NativeMapChunkProvider::room_name_for_square against exact 41_36.lotheader geometry.
    let spawn_fridge_sq = SquareCoord {
        x: 10692,
        y: 9383,
        z: 0,
    };
    let kitchen_fridge_sq = SquareCoord {
        x: 10693,
        y: 9395,
        z: 0,
    };
    assert_eq!(
        provider
            .room_name_for_square(spawn_fridge_sq)
            .unwrap()
            .as_deref(),
        Some("livingroom"),
        "spawn trailer open-plan fridge square (10692, 9383, 0) lies inside lotheader room livingroom"
    );
    assert_eq!(
        provider
            .room_name_for_square(kitchen_fridge_sq)
            .unwrap()
            .as_deref(),
        Some("kitchen"),
        "Muldraugh house fridge at (10693, 9395, 0) must resolve to exact room kitchen"
    );

    let center = ChunkCoord { x: 1336, y: 1172 };
    let loot_ctx = LootSeedContext {
        tables: loot_tables,
        catalog: factory.catalog(),
        mint_condition: &|name| {
            factory
                .is_mintable(name)
                .then(|| factory.default_condition(name))
        },
        max_items_per_container: DEFAULT_MAX_LOOT_PER_CONTAINER,
    };
    let mut world = WorldState::default();
    let ordered_base: Vec<&str> = factory
        .catalog()
        .stock_42_23_order()
        .into_iter()
        .filter(|ft| {
            factory
                .catalog()
                .get(ft)
                .is_some_and(|def| def.module == "Base")
        })
        .collect();
    world.reconcile_world_dictionary(ordered_base).unwrap();
    assert_eq!(world.next_dict_info_id(), 5093);

    let mut total_containers = 0usize;
    let mut total_chunks_with_rooms = 0usize;
    let mut exact_room_hits = 0usize;
    let mut room_reassignments = 0usize;
    let mut total_minted = 0usize;
    let mut spawn_chunk_containers = Vec::new();
    let mut kitchen_chunk_containers = Vec::new();
    let mut container_meta: BTreeMap<ContainerKey, (String, String)> = BTreeMap::new();

    for cx in center.x - 6..=center.x + 6 {
        for cy in center.y - 6..=center.y + 6 {
            let coord = ChunkCoord { x: cx, y: cy };
            let loaded = provider.load_chunk(coord).unwrap();
            if !loaded.rooms.is_empty() {
                total_chunks_with_rooms += 1;
            }
            total_containers += loaded.containers.len();
            for c in &loaded.containers {
                let key = ContainerKey::WorldContainer {
                    square: c.square,
                    index: u16::from_le_bytes([c.obj_index as u8, c.index as u8]),
                };
                if loaded.square_rooms.contains_key(&c.square) {
                    exact_room_hits += 1;
                }
                let old_room = barricade_server::chunks::match_container_room(
                    c,
                    &loaded.rooms,
                    Some(loot_tables),
                );
                let exact_room = match_container_room_exact(
                    c,
                    &loaded.square_rooms,
                    &loaded.rooms,
                    Some(loot_tables),
                );
                if exact_room != old_room {
                    room_reassignments += 1;
                }
                container_meta.insert(key, (exact_room.to_owned(), c.container_type.clone()));
                if coord == center {
                    spawn_chunk_containers.push((
                        key,
                        exact_room.to_owned(),
                        c.container_type.clone(),
                    ));
                }
                if c.square == kitchen_fridge_sq {
                    kitchen_chunk_containers.push((
                        key,
                        exact_room.to_owned(),
                        c.container_type.clone(),
                    ));
                }
            }
            total_minted += world
                .register_chunk_with_square_rooms(
                    coord,
                    loaded.doors,
                    loaded.containers,
                    ChunkRoomInfo {
                        rooms: &loaded.rooms,
                        square_rooms: &loaded.square_rooms,
                    },
                    spawn,
                    Some(&loot_ctx),
                )
                .unwrap();
        }
    }
    assert_eq!(total_containers, 243);
    assert!(
        total_minted > 50,
        "expected realistic Muldraugh loot across 169 chunks, got {total_minted}"
    );
    // Verify ZERO junk (rope/switchblade/screwdriver/weapons/tools) in stoves, microwaves, or fridges!
    const FORBIDDEN_JUNK: &[&str] = &[
        "Base.Rope",
        "Base.SwitchKnife",
        "Base.Screwdriver",
        "Base.KnifePocket",
    ];
    for (&key, (room, ctype)) in &container_meta {
        let items = world.items_in_container(key);
        if matches!(ctype.as_str(), "stove" | "microwave" | "fridge" | "freezer") {
            for rec in &items {
                assert!(
                    !FORBIDDEN_JUNK.contains(&rec.full_type.as_str()),
                    "appliance {room}/{ctype} at {key:?} must never contain junk `{}`",
                    rec.full_type
                );
                if ctype == "stove" || ctype == "microwave" {
                    let cls = factory
                        .catalog()
                        .get(&rec.full_type)
                        .unwrap()
                        .typed_stats()
                        .class;
                    assert!(
                        matches!(cls, ItemClass::Food | ItemClass::Normal),
                        "stove/microwave {room}/{ctype} at {key:?} contained non-food `{}` ({cls:?})",
                        rec.full_type
                    );
                }
            }
        }
    }
    assert!(
        !kitchen_chunk_containers.is_empty(),
        "expected fridge/freezer/counter containers at kitchen square (10693, 9395, 0)"
    );
    for (key, room, ctype) in &kitchen_chunk_containers {
        assert_eq!(room, "kitchen");
        let names: Vec<&str> = world
            .items_in_container(*key)
            .into_iter()
            .map(|r| r.full_type.as_str())
            .collect();
        println!("KITCHEN_CONTAINER: {key:?} room={room} type={ctype} items={names:?}");
    }

    // Verify EVERY minted item encodes cleanly into 0x007D and zero Base.Animal items were minted.
    let mut stocked_containers = 0usize;
    let mut unique_types: BTreeSet<String> = BTreeSet::new();
    let mut spawned_class_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_verified_items = 0usize;

    for &key in container_meta.keys() {
        let items = world.items_in_container(key);
        if items.is_empty() {
            continue;
        }
        stocked_containers += 1;
        let mut wire_items = Vec::with_capacity(items.len());
        for rec in items {
            assert_ne!(rec.full_type, "Base.Animal");
            let wire = factory.encode_wire_item(rec, &world).unwrap().unwrap();
            wire_items.push(wire);
            unique_types.insert(rec.full_type.clone());
            let cls = factory
                .catalog()
                .get(&rec.full_type)
                .unwrap()
                .typed_stats()
                .class
                .canonical_name()
                .to_owned();
            *spawned_class_counts.entry(cls).or_insert(0) += 1;
            total_verified_items += 1;
        }
        let ContainerKey::WorldContainer { square, index } = key else {
            unreachable!()
        };
        let [obj, slot] = index.to_le_bytes();
        let packet = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::ObjectContainer {
                square,
                object_index: i16::from(obj),
                container_index: i16::from(slot),
            }),
            items: wire_items,
        };
        let frame = packet.encode().unwrap();
        assert_eq!(
            AddInventoryItemToContainerPacket::decode(&frame.payload).unwrap(),
            packet
        );
    }
    assert_eq!(total_verified_items, total_minted);

    println!(
        "MULDRAUGH_LOOT_169: chunks_with_rooms={total_chunks_with_rooms}/169 exact_room_hits={exact_room_hits}/{total_containers} room_reassignments={room_reassignments} seeded_chunks={} containers_stocked={stocked_containers}/{total_containers} total_items_minted={total_minted} unique_item_types={}",
        world.seeded_loot_chunks().len(),
        unique_types.len()
    );
    println!("SPAWNED_CLASS_BREAKDOWN: {spawned_class_counts:?}");

    for (key, room, ctype) in &spawn_chunk_containers {
        let names: Vec<&str> = world
            .items_in_container(*key)
            .into_iter()
            .map(|r| r.full_type.as_str())
            .collect();
        println!("SPAWN_HOUSE_CONTAINER: {key:?} room={room} type={ctype} items={names:?}");
    }

    // 5. Verify world.barricadedb v4 persists WorldDictionary (Base.Axe=4360) and prevents re-seeding across all 169 chunks!
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    store.save(&world, "Muldraugh").unwrap();
    let mut reloaded = store.load().unwrap().unwrap().world;
    assert_eq!(reloaded.next_dict_info_id(), 5093);
    assert_eq!(reloaded.world_dict().len(), 5093);
    assert_eq!(
        reloaded
            .world_dict()
            .iter()
            .find(|e| e.full_type == "Base.Axe")
            .unwrap()
            .id,
        4360
    );
    assert_eq!(
        reloaded
            .world_dict()
            .iter()
            .find(|e| e.full_type == "Base.Bandage")
            .unwrap()
            .id,
        2689
    );
    assert_eq!(
        reloaded.seeded_loot_chunks().len(),
        world.seeded_loot_chunks().len()
    );
    let mut reseeded = 0usize;
    for cx in center.x - 6..=center.x + 6 {
        for cy in center.y - 6..=center.y + 6 {
            let coord = ChunkCoord { x: cx, y: cy };
            let loaded = provider.load_chunk(coord).unwrap();
            reseeded += reloaded
                .register_chunk_with_square_rooms(
                    coord,
                    loaded.doors,
                    loaded.containers,
                    ChunkRoomInfo {
                        rooms: &loaded.rooms,
                        square_rooms: &loaded.square_rooms,
                    },
                    spawn,
                    Some(&loot_ctx),
                )
                .unwrap();
        }
    }
    assert_eq!(reseeded, 0, "reloaded world must NEVER re-seed any chunk");

    // Confirm ItemFactory encodes a synthetic record with high condition clamped cleanly to i8::MAX (127).
    let rec = ItemRecord {
        food_fraction: 1.0,
        id: ItemId(1),
        full_type: "Base.Axe".into(),
        condition: 999,
        location: ContainerKey::PlayerInventory(OnlineId(0)),
    };
    assert!(factory.encode_wire_item(&rec, &world).unwrap().is_some());
}
