use super::*;
use crate::common::TestDir;
use crate::world::snapshot::{LIGHT_SWITCH_BYTES, STOVE_BYTES, WINDOW_BYTES};
use crate::world::{CharacterSnapshot, ContainerKey, DoorKey, ItemId, ObjectKey, WorldError};
use barricade_core::{OnlineId, PeerId, SquareCoord, WorldPos};
use barricade_formats::{ExtractedLightSwitch, ExtractedStove, ExtractedWindow};
use barricade_protocol::ProtocolError;

const SQUARE: SquareCoord = SquareCoord {
    x: -300,
    y: 7,
    z: -2,
};

const POS: WorldPos = WorldPos {
    x: -299.5,
    y: 7.5,
    z: -2,
};

#[test]
fn v5_preserves_character_inventory_and_objects_through_reconnect_and_chunk_load() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    let actor = OnlineId(1);
    assert!(world.spawn_player(actor, PeerId(1), "alice".into(), POS));
    let inv = ContainerKey::PlayerInventory(actor);
    let apple = world.mint_item("Base.Apple", 74, inv).unwrap();
    let hat = world.mint_item("Base.Hat", 58, inv).unwrap();
    let axe = world.mint_item("Base.Axe", 87, inv).unwrap();
    world.set_food_fraction(apple, 0.375);
    let character = CharacterSnapshot {
        hunger: 0.33,
        thirst: 0.44,
        calories: -72.25,
        proteins: 5.0,
        lipids: 6.0,
        carbohydrates: 7.0,
        boredom: 9.0,
        unhappiness: 11.0,
        health_from_food_timer: 123.5,
        primary_hand: Some(axe),
        secondary_hand: Some(axe),
        worn_items: [("Hat".to_owned(), (hat, "Base.Hat".to_owned()))].into(),
        hotbar: Default::default(),
        worn_visuals: Default::default(),
        survival: Default::default(),
        world_version: 252,
        dead: true,
        split_username: "Alicia".into(),
        character_blob: vec![1, 1, 0, 0xff, 2, 0],
    };
    world.set_character(actor, character.clone()).unwrap();
    let key = |object_index| ObjectKey {
        square: SQUARE,
        object_index,
    };
    assert!(world.register_stove(key(2)));
    assert!(world.register_light_switch(key(3), true, i64::MAX));
    assert!(world.register_window(key(4), true, false));
    assert!(world.register_window(key(5), false, true));
    let (stove, _) = world.sync_stove(key(2), actor, true, 97, 173.5).unwrap();
    let (light, _) = world.toggle_light_switch(key(3), actor).unwrap();
    let (open, _) = world.toggle_window(key(4), actor).unwrap();
    world.smash_window(key(5), actor, false).unwrap();
    let (broken, _) = world.smash_window(key(5), actor, true).unwrap();
    let revision = world.world_revision();
    store.save(&world, "test").unwrap();
    let original = fs::read(store.snapshot_path()).unwrap();
    let mut world = store.load().unwrap().unwrap().world;
    assert_eq!(
        world.profile("alice").unwrap().character.as_ref(),
        Some(&character)
    );
    assert_eq!(world.get_item(apple).unwrap().food_fraction, 0.375);
    world.register_chunk_interactables(
        vec![ExtractedWindow {
            square: SQUARE,
            obj_index: 5,
            north: true,
            perma_locked: false,
            sprite_name: String::new(),
        }],
        vec![ExtractedStove {
            square: SQUARE,
            obj_index: 2,
            container_type: None,
            sprite_name: String::new(),
        }],
        vec![ExtractedLightSwitch {
            square: SQUARE,
            obj_index: 3,
            light_room: false,
            room_id: -1,
            sprite_name: String::new(),
        }],
        Default::default(),
    );
    assert_eq!(world.stove_state(key(2)), Some(&stove));
    assert_eq!(world.light_switch_state(key(3)), Some(&light));
    assert_eq!(world.window_state(key(4)), Some(&open));
    assert_eq!(world.window_state(key(5)), Some(&broken));
    assert_eq!(world.world_revision(), revision);
    assert!(!world.is_dirty());
    assert!(world.spawn_player(
        OnlineId(7),
        PeerId(8),
        "alice".into(),
        WorldPos { x: 1.0, ..POS }
    ));
    assert_eq!(world.player(OnlineId(7)).unwrap().pos, POS);
    assert_eq!(
        world.get_item(apple).unwrap().location,
        ContainerKey::PlayerInventory(OnlineId(7))
    );
    assert_eq!(world.food_fraction(apple), 0.375);
    assert_eq!(
        world.profile("alice").unwrap().character.as_ref(),
        Some(&character)
    );
    world.despawn_player(OnlineId(7)).unwrap();
    world.assert_invariants();
    store.save(&world, "test").unwrap();
    assert_eq!(fs::read(store.snapshot_path()).unwrap(), original);
}

#[test]
fn v4_profile_and_dictionary_migrate_without_reseeding_or_fabricating_a_character() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    // Build the old layout independently of the current encoder, including gaps and a tombstone.
    let mut v4 = PacketWriter::new();
    v4.write_pz_string("legacy").unwrap();
    v4.write_u64_be(77);
    v4.write_u64_be(45);
    v4.write_u64_be(22);
    v4.write_u32_be(1);
    v4.write_i32_be(SQUARE.x);
    v4.write_i32_be(SQUARE.y);
    v4.write_i8(SQUARE.z);
    v4.write_bool(true);
    v4.write_bool(true);
    v4.write_bool(false);
    v4.write_u64_be(10);
    v4.write_u8(7);
    v4.write_u32_be(1);
    v4.write_pz_string("alice").unwrap();
    v4.write_f32_be(POS.x);
    v4.write_f32_be(POS.y);
    v4.write_i8(POS.z);
    v4.write_u32_be(1);
    v4.write_u64_be(18);
    v4.write_pz_string("Base.Apple").unwrap();
    v4.write_u16_be(64);
    v4.write_u8(0);
    v4.write_pz_string("alice").unwrap();
    v4.write_u64_be(23);
    v4.write_u32_be(1);
    let chunk = SQUARE.chunk_coord();
    v4.write_i32_be(chunk.x);
    v4.write_i32_be(chunk.y);
    v4.write_i16_be(8);
    v4.write_u32_be(2);
    for (id, flags, name) in [(3, 2, "Base.Apple"), (6, 10, "Base.Retired")] {
        v4.write_i16_be(id);
        v4.write_u8(flags);
        v4.write_pz_string(name).unwrap();
    }
    store.write_snapshot(v4.as_slice()).unwrap();
    let path = store.snapshot_path();
    let mut bytes = fs::read(&path).unwrap();
    bytes[8..10].copy_from_slice(&4u16.to_be_bytes());
    fs::write(&path, &bytes).unwrap();
    let loaded = store.load().unwrap().unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(loaded.world_name, "legacy");
    store.save(&loaded.world, &loaded.world_name).unwrap();
    assert_eq!(&fs::read(&path).unwrap()[8..10], &5u16.to_be_bytes());
    let mut world = store.load().unwrap().unwrap().world;
    assert_eq!((world.tick(), world.world_revision()), (ServerTick(77), 45));
    assert!(!world.is_dirty());
    assert_eq!(world.world_seed(), 23);
    assert!(world.is_loot_chunk_seeded(chunk));
    assert_eq!(world.next_dict_info_id(), 8);
    assert_eq!(world.world_dict()[0].id, 3);
    assert_eq!(world.world_dict()[1].flags, 10);
    assert_eq!(world.world_dict(), loaded.world.world_dict());
    let door = world
        .door_state(DoorKey {
            square: SQUARE,
            north: true,
        })
        .unwrap();
    assert_eq!(
        (door.object_index, door.is_open, door.revision),
        (7, true, 10)
    );
    assert_eq!(
        (
            world.windows().len(),
            world.stoves().len(),
            world.light_switches().len()
        ),
        (0, 0, 0)
    );
    let profile = world.profile("alice").unwrap();
    assert!(profile.character.is_none());
    assert_eq!(profile.last_pos, POS);
    assert_eq!(profile.inventory_items, [ItemId(18)].into());
    let id = OnlineId(9);
    assert!(world.spawn_player(id, PeerId(3), "alice".into(), POS));
    let apple = world.get_item(ItemId(18)).unwrap();
    assert_eq!(apple.location, ContainerKey::PlayerInventory(id));
    assert_eq!(
        (
            apple.full_type.as_str(),
            apple.condition,
            apple.food_fraction
        ),
        ("Base.Apple", 64, 1.0)
    );
    assert_eq!(
        world
            .mint_item("Base.Apple", 90, ContainerKey::PlayerInventory(id))
            .unwrap(),
        ItemId(22)
    );
    world.assert_invariants();
}

#[test]
fn duplicate_dictionary_ids_and_names_are_rejected_on_restore() {
    let mut world = WorldState::default();
    world
        .reconcile_world_dictionary(["Base.A", "Base.B"])
        .unwrap();
    let snapshot = encode(&world, "w").unwrap();
    let data = snapshot.as_slice();
    let second = data.len() - 12 - (2 + 1 + 2 + "Base.B".len());
    for (index, replacement) in [(second + 1, 0), (second + 10, b'A')] {
        let mut bad = data.to_vec();
        bad[index] = replacement;
        assert!(matches!(decode(&bad, 5), Err(StorageError::InvalidData(_))));
    }
}

#[test]
fn v5_rejects_all_truncations_and_invalid_values_even_with_a_valid_checksum() {
    let mut world = WorldState::default();
    let actor = OnlineId(1);
    assert!(world.spawn_player(actor, PeerId(1), "a".into(), POS));
    let id = world
        .mint_item("X", 57, ContainerKey::PlayerInventory(actor))
        .unwrap();
    world.set_food_fraction(id, 0.75);
    world
        .set_character(
            actor,
            CharacterSnapshot {
                character_blob: vec![0x01, 0x02, 0x03],
                primary_hand: Some(id),
                ..CharacterSnapshot::default()
            },
        )
        .unwrap();
    let key = |object_index| ObjectKey {
        square: SQUARE,
        object_index,
    };
    assert!(world.register_stove(key(2)));
    assert!(world.register_light_switch(key(3), false, 5));
    assert!(world.register_window(key(4), false, false));
    let encoded = encode(&world, "w").unwrap();
    let payload = encoded.as_slice();
    for end in 0..payload.len() {
        assert!(
            decode(&payload[..end], 5).is_err(),
            "accepted {end} of {} bytes",
            payload.len()
        );
    }
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    // Length-prefixed world and player names, counters, door/profile counts, position, presence.
    let hunger = 3 + 24 + 4 + 4 + 3 + 9 + 1;
    let hand = hunger + 9 * 4;
    let worn_count = hand + 16;
    let version = worn_count + 1;
    let blob_len = version + 4 + 1 + 2;
    let window = payload.len() - WINDOW_BYTES;
    let light = window - 4 - LIGHT_SWITCH_BYTES;
    let stove = light - 4 - STOVE_BYTES;
    let fraction = stove - 4 - 6 - 12 - 4;
    assert_eq!(&payload[fraction..fraction + 4], &0.75f32.to_be_bytes());
    for (offset, value) in [
        (hunger - 1, 2),
        (hunger, 0x7f),
        (hand + 7, 9),
        (worn_count, 128),
        (version, 0xff),
        (version + 4, 2),
        (blob_len, 0x80),
        (blob_len + 3, 9),
        (fraction, 0xff),
        (stove - 4, 0xff),
        (stove + 9, 128),
        (stove + 18, 2),
        (stove + 19, 0xff),
        (stove + 23, 0x7f),
        (light + 9, 2),
        (light + 18, 2),
        (window + 8, 32),
        (window + 22, 1),
        (window + 23, 1),
        (window + 24, 0xff),
    ] {
        let mut bad = payload.to_vec();
        bad[offset] = value;
        store.write_snapshot(&bad).unwrap();
        let err = store.load().unwrap_err();
        assert!(
            !matches!(err, StorageError::ChecksumMismatch),
            "offset {offset}"
        );
    }
    let mut trailing = payload.to_vec();
    trailing.push(0);
    store.write_snapshot(&trailing).unwrap();
    assert!(matches!(
        store.load(),
        Err(StorageError::Codec(ProtocolError::TrailingBytes { .. }))
    ));
    store.write_snapshot(payload).unwrap();
    let mut bytes = fs::read(store.snapshot_path()).unwrap();
    bytes[HEADER_SIZE + blob_len + 4] ^= 0x80;
    fs::write(store.snapshot_path(), bytes).unwrap();
    assert!(matches!(store.load(), Err(StorageError::ChecksumMismatch)));
}

#[test]
fn v5_blob_and_split_username_share_the_profile_frame_limit() {
    let mut world = WorldState::default();
    let actor = OnlineId(1);
    assert!(world.spawn_player(actor, PeerId(1), "alice".into(), POS));
    let mut character = CharacterSnapshot {
        split_username: "é".into(),
        character_blob: vec![3; CharacterSnapshot::MAX_CONTENT_BYTES - 2],
        ..CharacterSnapshot::default()
    };
    world.set_character(actor, character.clone()).unwrap();
    let w = encode(&world, "w").unwrap();
    let restored = decode(w.as_slice(), 5).unwrap().world;
    assert_eq!(
        restored.profile("alice").unwrap().character.as_ref(),
        Some(&character)
    );
    character.character_blob.push(4);
    assert_eq!(
        world.set_character(actor, character),
        Err(WorldError::InvalidCharacter)
    );
}

#[test]
fn crc_matches_iso_hdlc_check_value() {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32(&[]), 0);
}

#[test]
fn overwrite_replaces_existing_snapshot_and_recovers_from_stale_temp() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    let ground = ContainerKey::GroundSquare(SQUARE);
    let chest = ContainerKey::WorldContainer {
        square: SQUARE,
        index: 42,
    };
    let first = world.mint_item("Base.Axe", 100, ground).unwrap();
    store.save(&world, "world").unwrap();
    let tmp = dir.0.join("world.barricadedb.tmp");
    fs::write(&tmp, b"partial write").unwrap();
    assert_eq!(store.load().unwrap().unwrap().world.items().len(), 1);
    let second = world.mint_item("Base.Hammer", 92, chest).unwrap();
    store.save(&world, "world").unwrap();
    assert!(!tmp.exists());
    let world = store.load().unwrap().unwrap().world;
    assert_eq!(world.get_item(first).unwrap().location, ground);
    assert_eq!(world.get_item(second).unwrap().location, chest);
    world.assert_invariants();
}

#[test]
fn second_writer_cannot_remove_an_in_progress_temp_file() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let lock = File::create(dir.0.join("world.barricadedb.lock")).unwrap();
    lock.try_lock().unwrap();
    let tmp = dir.0.join("world.barricadedb.tmp");
    fs::write(&tmp, b"active").unwrap();
    assert!(matches!(
        store.save(&WorldState::default(), "world"),
        Err(StorageError::Io(_))
    ));
    assert_eq!(fs::read(tmp).unwrap(), b"active");
    assert!(!store.snapshot_path().exists());
}

#[cfg(windows)]
#[test]
fn windows_denied_replace_preserves_previous_snapshot_and_allows_retry() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    store.save(&world, "world").unwrap();
    let locked = File::options()
        .read(true)
        .share_mode(1)
        .open(store.snapshot_path())
        .unwrap();
    world.advance_tick();
    assert!(matches!(
        store.save(&world, "world"),
        Err(StorageError::Io(_))
    ));
    drop(locked);
    assert!(!dir.0.join("world.barricadedb.tmp").exists());
    assert_eq!(store.load().unwrap().unwrap().world.tick().0, 0);
    store.save(&world, "world").unwrap();
    assert_eq!(store.load().unwrap().unwrap().world.tick().0, 1);
}

#[test]
fn rejects_bad_header_lengths_checksum_and_trailing_data() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    store.save(&WorldState::default(), "test").unwrap();
    let path = store.snapshot_path();
    let bytes = fs::read(&path).unwrap();
    assert_eq!(&bytes[..16], b"BARRDB01\0\x05\0\x2a\0\x17\0\0");
    let reject = |data: &[u8]| {
        fs::write(&path, data).unwrap();
        store.load().unwrap_err()
    };
    for len in [0, 16, bytes.len() - 1] {
        assert!(matches!(reject(&bytes[..len]), StorageError::InvalidLength));
    }
    let flip = |i| {
        let mut bad = bytes.clone();
        bad[i] ^= 0x80;
        reject(&bad)
    };
    assert!(matches!(flip(0), StorageError::BadMagic));
    assert!(matches!(flip(9), StorageError::UnsupportedVersion(_)));
    assert!(matches!(flip(13), StorageError::UnsupportedBuild(_)));
    assert!(matches!(flip(16), StorageError::InvalidLength));
    assert!(matches!(flip(24), StorageError::ChecksumMismatch));
    assert!(matches!(
        reject(&[bytes, vec![1]].concat()),
        StorageError::InvalidLength
    ));
}

#[test]
fn pre_wire_snapshot_restores_door_without_an_object_index() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    let key = DoorKey {
        square: SQUARE,
        north: true,
    };
    world.register_door(key, true, false);
    store.save(&world, "w").unwrap();
    let mut bytes = fs::read(store.snapshot_path()).unwrap();
    bytes[9] = 1;
    // Drop the v3 seed and count, v4 dictionary header and three v5 object counts.
    bytes.truncate(bytes.len() - 12 - 6 - 12);
    // Strip v2 door object_index byte.
    bytes.remove(HEADER_SIZE + 3 + 24 + 4 + 20);
    let len = (bytes.len() - HEADER_SIZE) as u32;
    let crc = crc32(&bytes[HEADER_SIZE..]);
    bytes[16..20].copy_from_slice(&len.to_be_bytes());
    bytes[20..24].copy_from_slice(&crc.to_be_bytes());
    fs::write(store.snapshot_path(), bytes).unwrap();
    let loaded = store.load().unwrap().unwrap().world;
    assert_eq!(loaded.door_for_object(SQUARE, 1), Some(key));
    assert!(loaded.door_state(key).unwrap().is_open);
    assert_eq!(loaded.world_seed(), crate::config::DEFAULT_WORLD_SEED);
}

#[test]
fn v2_snapshot_upgrades_cleanly_and_new_saves_persist_seed_and_chunks() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::with_seed(0x1234_5678_9ABC_DEF0);
    let key = DoorKey {
        square: SQUARE,
        north: false,
    };
    world.register_door_object(key, 4, true, false);
    let chest = ContainerKey::WorldContainer {
        square: SQUARE,
        index: 3,
    };
    let item = world.mint_item("Base.Axe", 15, chest).unwrap();
    let seeded_a = barricade_core::ChunkCoord { x: 1336, y: 1172 };
    let seeded_b = barricade_core::ChunkCoord { x: -4, y: 9 };
    assert!(world.mark_loot_chunk_seeded(seeded_a));
    assert!(world.mark_loot_chunk_seeded(seeded_b));
    store.save(&world, "w").unwrap();

    let loaded = store.load().unwrap().unwrap().world;
    assert_eq!(loaded.world_seed(), 0x1234_5678_9ABC_DEF0);
    assert!(loaded.is_loot_chunk_seeded(seeded_a));
    assert!(loaded.is_loot_chunk_seeded(seeded_b));
    assert_eq!(loaded.seeded_loot_chunks().len(), 2);
    assert_eq!(loaded.get_item(item).unwrap().location, chest);

    // Strip the single item's fraction, v3 seed and chunks, v4 dictionary and v5 counts.
    let mut bytes = fs::read(store.snapshot_path()).unwrap();
    bytes[9] = 2;
    bytes.truncate(bytes.len() - 4 - 28 - 6 - 12);
    let len = (bytes.len() - HEADER_SIZE) as u32;
    let crc = crc32(&bytes[HEADER_SIZE..]);
    bytes[16..20].copy_from_slice(&len.to_be_bytes());
    bytes[20..24].copy_from_slice(&crc.to_be_bytes());
    fs::write(store.snapshot_path(), bytes).unwrap();

    let v2_loaded = store.load().unwrap().unwrap().world;
    assert_eq!(v2_loaded.world_seed(), crate::config::DEFAULT_WORLD_SEED);
    assert_eq!(v2_loaded.door_for_object(SQUARE, 4), Some(key));
    assert_eq!(v2_loaded.get_item(item).unwrap().location, chest);
    // Occupied v2 world-container chunk is marked seeded on upgrade to prevent double-seeding.
    assert!(v2_loaded.is_loot_chunk_seeded(SQUARE.chunk_coord()));
}

#[test]
fn v3_upgrades_and_persisted_world_dictionary_never_shifts_or_drops_tombstones() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::with_seed(0x55AA_1234_5678_9ABC);
    assert!(
        world
            .reconcile_world_dictionary(["Base.Axe", "Base.Bandage", "Base.OldItem"])
            .unwrap()
    );
    assert_eq!(world.next_dict_info_id(), 3);
    let axe_id_initial = world
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.Axe")
        .unwrap()
        .id;
    assert_eq!(axe_id_initial, 0);

    store.save(&world, "w").unwrap();
    let bytes = fs::read(store.snapshot_path()).unwrap();

    let loaded = store.load().unwrap().unwrap().world;
    assert_eq!(loaded.next_dict_info_id(), 3);
    assert_eq!(loaded.world_dict(), world.world_dict());

    // Simulate mod update: add alphabetically-earlier "Base.AAA_ModItem", remove "Base.OldItem".
    let mut upgraded = loaded;
    assert!(
        upgraded
            .reconcile_world_dictionary(["Base.AAA_ModItem", "Base.Axe", "Base.Bandage"])
            .unwrap()
    );
    assert_eq!(upgraded.next_dict_info_id(), 4);
    let axe = upgraded
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.Axe")
        .unwrap();
    assert_eq!(axe.id, axe_id_initial, "Base.Axe ID must NEVER shift");
    assert_eq!(axe.flags, crate::world::WORLD_DICT_FLAG_VANILLA);

    let old = upgraded
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.OldItem")
        .unwrap();
    assert_eq!(old.id, 2, "removed item must retain its persisted ID");
    assert_ne!(
        old.flags & crate::world::WORLD_DICT_FLAG_REMOVED,
        0,
        "removed item must be tombstoned with 0x08"
    );

    let added = upgraded
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.AAA_ModItem")
        .unwrap();
    assert_eq!(added.id, 3, "new item must append at next_dict_info_id++");

    // Save & reload again to confirm persisted tombstones & new ID survive restart.
    store.save(&upgraded, "w").unwrap();
    let reloaded = store.load().unwrap().unwrap().world;
    assert_eq!(reloaded.world_dict(), upgraded.world_dict());
    assert_eq!(reloaded.next_dict_info_id(), 4);

    // The v3 layout ends just before the dictionary and object counts.
    let v4_trailer_len = 2
        + 4
        + (2 + 1 + 2 + "Base.Axe".len())
        + (2 + 1 + 2 + "Base.Bandage".len())
        + (2 + 1 + 2 + "Base.OldItem".len());
    let mut v3_bytes = bytes;
    v3_bytes[9] = 3;
    v3_bytes.truncate(v3_bytes.len() - v4_trailer_len - 12);
    let len = (v3_bytes.len() - HEADER_SIZE) as u32;
    let crc = crc32(&v3_bytes[HEADER_SIZE..]);
    v3_bytes[16..20].copy_from_slice(&len.to_be_bytes());
    v3_bytes[20..24].copy_from_slice(&crc.to_be_bytes());
    fs::write(store.snapshot_path(), v3_bytes).unwrap();
    let v3_loaded = store.load().unwrap().unwrap().world;
    assert_eq!(v3_loaded.world_seed(), 0x55AA_1234_5678_9ABC);
    assert!(v3_loaded.world_dict().is_empty());
    assert_eq!(v3_loaded.next_dict_info_id(), 0);
}

#[test]
fn valid_crc_cannot_hide_duplicate_ids_stale_counter_or_invalid_location() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    for _ in 0..2 {
        world
            .mint_item("X", 100, ContainerKey::GroundSquare(SQUARE))
            .unwrap();
    }
    store.save(&world, "w").unwrap();
    let bytes = fs::read(store.snapshot_path()).unwrap();
    // Header, length-prefixed "w", clock, revision, counter, three counts.
    let next = 24 + 3 + 16;
    let first = next + 8 + 12;
    let second = first + 8 + 3 + 2 + 1 + 9 + 4;
    for (offset, value) in [
        (next + 7, 2),
        (second + 7, 1),
        (first + 7, 0),
        (first + 13, 99),
        (second - 5, 32),
    ] {
        let mut bad = bytes.clone();
        bad[offset] = value;
        let crc = crc32(&bad[24..]);
        bad[20..24].copy_from_slice(&crc.to_be_bytes());
        fs::write(store.snapshot_path(), bad).unwrap();
        assert!(
            matches!(
                store.load(),
                Err(StorageError::InvalidData(_) | StorageError::World(_))
            ),
            "offset {offset}"
        );
    }
}
