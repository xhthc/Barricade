use super::*;
use crate::common::TestDir;
use crate::storage::WorldStore;

const ALICE: OnlineId = OnlineId(3);
const BOB: OnlineId = OnlineId(1);
const POS: WorldPos = WorldPos {
    x: -8.5,
    y: 17.0,
    z: 1,
};
const MOVED: WorldPos = WorldPos { x: -9.25, ..POS };
const DOOR: DoorKey = DoorKey {
    square: SquareCoord { x: -9, y: 17, z: 1 },
    north: true,
};
const CHEST: ContainerKey = ContainerKey::WorldContainer {
    square: DOOR.square,
    index: 4,
};
const GROUND: ContainerKey = ContainerKey::GroundSquare(DOOR.square);
const A: ContainerKey = ContainerKey::PlayerInventory(ALICE);
const B: ContainerKey = ContainerKey::PlayerInventory(BOB);

#[test]
fn map_registration_picks_nearest_compartment_once_and_preserves_a_loaded_door() {
    let mut world = WorldState::default();
    world.register_door_object(DOOR, 3, true, true);
    let square = DOOR.square;
    let door = barricade_formats::ExtractedDoor {
        square,
        north: true,
        obj_index: 3,
        sprite_name: String::new(),
        double_door_index: None,
        garage_door_index: None,
    };
    let compartment = barricade_formats::ExtractedContainer {
        square,
        obj_index: 4,
        index: 1,
        container_type: "freezer".into(),
        sprite_name: String::new(),
    };
    let mut far = compartment.clone();
    far.square.y += 3;
    let chunk = square.chunk_coord();
    world
        .register_chunk(chunk, vec![door], vec![far, compartment.clone()], POS)
        .unwrap();
    let key = ContainerKey::WorldContainer {
        square,
        index: 0x104,
    };
    assert_eq!(world.containers[&key], "freezer");
    assert_eq!(world.items_in_container(key).len(), 2);
    assert!(world.door_state(DOOR).unwrap().is_open);
    assert!(world.door_state(DOOR).unwrap().is_locked);
    let revision = world.world_revision();
    let mut changed = compartment;
    changed.container_type = "other".into();
    world
        .register_chunk(chunk, vec![], vec![changed], POS)
        .unwrap();
    assert_eq!(world.containers[&key], "freezer");
    assert_eq!(world.world_revision(), revision);
    assert_eq!(world.next_item_id, 3);
}

#[test]
fn implicit_door_cannot_reuse_a_registered_index() {
    let mut world = two_players();
    let west = DoorKey {
        north: false,
        ..DOOR
    };
    assert!(world.register_door_object(west, 1, false, false));
    let before = world.world_revision();
    assert!(world.toggle_door(DOOR, ALICE).is_err());
    assert_eq!(world.world_revision(), before);
    assert!(world.door_state(DOOR).is_none());
}

#[test]
fn door_object_index_survives_restart_and_does_not_alias_another_edge() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    let west = DoorKey {
        north: false,
        ..DOOR
    };
    assert!(world.register_door_object(DOOR, 3, true, false));
    assert!(!world.register_door_object(west, 3, false, false));
    assert!(world.register_door_object(west, 4, false, true));
    store.save(&world, "test").unwrap();
    let world = store.load().unwrap().unwrap().world;
    assert_eq!(world.door_for_object(DOOR.square, 3), Some(DOOR));
    assert_eq!(world.door_for_object(DOOR.square, 4), Some(west));
    assert!(world.door_for_object(DOOR.square, 1).is_none());
}

#[test]
fn streaming_grid_tracks_negative_coordinates_and_removes_old_subscriptions() {
    let mut world = WorldState::default();
    assert!(world.spawn_player(ALICE, PeerId(1), "alice".into(), POS));
    world.refresh_chunk_interest(ALICE);
    let west = ChunkCoord { x: -8, y: 8 };
    assert_eq!(world.player(ALICE).unwrap().loaded_chunks.len(), 169);
    assert!(world.subscribers_for_chunk(west).unwrap().contains(&ALICE));
    assert!(world.update_player_pos(ALICE, WorldPos { x: -8.0, ..POS }));
    world.refresh_chunk_interest(ALICE);
    assert!(world.subscribers_for_chunk(west).is_none());
    assert_eq!(world.player(ALICE).unwrap().loaded_chunks.len(), 169);
    assert!(
        world
            .subscribers_for_chunk(ChunkCoord { x: 5, y: -4 })
            .unwrap()
            .contains(&ALICE)
    );
    world.despawn_player(ALICE);
    assert!(world.chunk_subscribers.is_empty());
}

fn two_players() -> WorldState {
    let mut world = WorldState::default();
    for (id, peer, name) in [(ALICE, 1, "alice"), (BOB, 2, "bob")] {
        assert!(world.spawn_player(id, PeerId(peer), name.into(), POS));
        assert!(world.set_chunk_interest(id, DOOR.square.chunk_coord(), true));
    }
    assert!(world.update_player_pos(BOB, MOVED));
    world
}

fn play_one_tick() -> WorldState {
    let mut world = two_players();
    world.advance_tick();
    let opened = world.toggle_door(DOOR, ALICE).unwrap();
    assert_eq!(opened.key, DOOR);
    assert!(opened.is_open);
    assert_eq!(opened.revision, 1);
    assert_eq!(opened.notify_players, [BOB, ALICE]);
    assert_eq!(world.door_state(DOOR).unwrap().last_actor, Some(ALICE));

    let axe = world.mint_item("Base.Axe", 87, CHEST).unwrap();
    assert_eq!(axe, ItemId(1));
    let revision = world.world_revision();
    let taken = world.transfer_item(axe, CHEST, A, ALICE).unwrap();
    assert_eq!(taken.world_revision, revision + 1);
    assert_eq!(
        world.transfer_item(axe, CHEST, B, BOB),
        Err(WorldError::ItemLocationMismatch {
            item_id: axe,
            expected: CHEST,
            actual: A,
        })
    );
    assert_eq!(world.world_revision(), taken.world_revision);
    world.assert_invariants();
    world.transfer_item(axe, A, GROUND, ALICE).unwrap();
    world.transfer_item(axe, GROUND, B, BOB).unwrap();
    world.assert_invariants();
    assert_eq!(world.items_in_container(B), [world.get_item(axe).unwrap()]);
    for empty in [CHEST, A, GROUND] {
        assert!(world.items_in_container(empty).is_empty());
    }
    world
}

#[test]
fn same_tick_pickup_has_one_winner_and_one_final_owner() {
    let world = play_one_tick();
    assert!(world.is_dirty());
    assert!(world.profile("alice").unwrap().inventory_items.is_empty());
    assert_eq!(
        world.profile("bob").unwrap().inventory_items,
        [ItemId(1)].into()
    );
}

#[test]
fn restart_restores_both_positions_and_one_axe_even_with_swapped_ids() {
    let dir = TestDir::new();
    let store = WorldStore::new(dir.0.join("world"));
    assert!(store.load().unwrap().is_none());
    let world = play_one_tick();
    let revision = world.world_revision();
    let stats = store.save(&world, "Muldraugh").unwrap();
    assert_eq!((stats.doors, stats.profiles, stats.items), (1, 2, 1));
    drop(world);

    let loaded = store.load().unwrap().unwrap();
    assert_eq!(loaded.world_name, "Muldraugh");
    let mut world = loaded.world;
    assert_eq!(world.tick(), ServerTick(1));
    assert_eq!(world.world_revision(), revision);
    assert!(!world.is_dirty());
    assert!(world.player(ALICE).is_none());
    assert!(
        world
            .subscribers_for_chunk(DOOR.square.chunk_coord())
            .is_none()
    );
    world.register_door(DOOR, false, false);
    let door = world.door_state(DOOR).unwrap();
    assert!(door.is_open);
    assert_eq!((door.revision, door.last_actor), (1, None));
    assert_eq!(
        world.profile("bob").unwrap().inventory_items,
        [ItemId(1)].into()
    );
    world.assert_invariants();
    let bytes = std::fs::read(store.snapshot_path()).unwrap();
    store.save(&world, "Muldraugh").unwrap();
    assert_eq!(std::fs::read(store.snapshot_path()).unwrap(), bytes);

    assert!(world.spawn_player(ALICE, PeerId(8), "bob".into(), POS));
    assert!(world.spawn_player(BOB, PeerId(9), "alice".into(), MOVED));
    assert_eq!(world.player(ALICE).unwrap().pos, MOVED);
    assert_eq!(world.player(BOB).unwrap().pos, POS);
    assert_eq!(world.items_in_container(A).len(), 1);
    assert!(world.items_in_container(B).is_empty());
    let axe = world.get_item(ItemId(1)).unwrap();
    assert_eq!(
        (axe.full_type.as_str(), axe.condition, axe.location),
        ("Base.Axe", 87, A)
    );
    assert_eq!(
        world.mint_item("Base.Hammer", 100, CHEST).unwrap(),
        ItemId(2)
    );
    world.assert_invariants();
}

#[test]
fn disconnected_owner_keeps_items_when_another_player_reuses_the_slot() {
    let mut world = play_one_tick();
    assert!(!world.spawn_player(OnlineId(4), PeerId(3), "bob".into(), POS));
    world.despawn_player(BOB).unwrap();
    world.assert_invariants();
    assert!(world.spawn_player(BOB, PeerId(4), "eve".into(), POS));
    assert!(world.items_in_container(B).is_empty());
    let offline = world.get_item(ItemId(1)).unwrap().location;
    assert!(world.transfer_item(ItemId(1), offline, B, BOB).is_err());
    let id = OnlineId(7);
    assert!(world.spawn_player(id, PeerId(5), "bob".into(), POS));
    assert_eq!(world.player(id).unwrap().pos, MOVED);
    assert_eq!(
        world.get_item(ItemId(1)).unwrap().location,
        ContainerKey::PlayerInventory(id)
    );
    world.assert_invariants();
}

#[test]
fn mixed_online_and_offline_inventories_round_trip_in_profile_name_order() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut world = WorldState::default();
    assert!(world.spawn_player(BOB, PeerId(1), "bob".into(), POS));
    let axe = world
        .mint_item("Base.Axe", ItemRecord::DEFAULT_CONDITION, B)
        .unwrap();
    let hammer = world.mint_item("Base.Hammer", 50, B).unwrap();
    world.despawn_player(BOB).unwrap();
    assert!(world.spawn_player(BOB, PeerId(2), "alice".into(), MOVED));
    let saw = world.mint_item("Base.Saw", 25, B).unwrap();
    store.save(&world, "test").unwrap();
    let mut world = store.load().unwrap().unwrap().world;
    world.assert_invariants();
    assert!(world.spawn_player(BOB, PeerId(3), "bob".into(), POS));
    assert!(world.spawn_player(ALICE, PeerId(4), "alice".into(), POS));
    assert_eq!(world.get_item(axe).unwrap().condition, 100);
    assert_eq!(
        world
            .items_in_container(B)
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>(),
        [axe, hammer]
    );
    assert_eq!(world.get_item(saw).unwrap().location, A);
    world.transfer_item(hammer, B, A, BOB).unwrap();
    world.assert_invariants();
}

#[test]
fn exhausted_counters_do_not_wrap_or_partially_update_state() {
    let mut world = two_players();
    world.next_item_id = u64::MAX;
    assert_eq!(
        world.mint_item("Base.Axe", 100, A),
        Err(WorldError::CounterExhausted)
    );
    world.register_door(DOOR, false, false);
    world.doors.get_mut(&DOOR).unwrap().revision = u64::MAX;
    world.dirty = false;
    assert_eq!(
        world.toggle_door(DOOR, BOB),
        Err(WorldError::CounterExhausted)
    );
    assert!(!world.door_state(DOOR).unwrap().is_open);
    assert!(!world.is_dirty());
    world.assert_invariants();
}

#[test]
fn locked_door_and_unknown_actor_cannot_mutate_either_edge() {
    let mut world = two_players();
    let west = DoorKey {
        north: false,
        ..DOOR
    };
    world.register_door(DOOR, false, true);
    assert_eq!(
        world.toggle_door(DOOR, ALICE),
        Err(WorldError::DoorLocked(DOOR))
    );
    let absent = OnlineId(10);
    assert_eq!(
        world.toggle_door(west, absent),
        Err(WorldError::UnknownPlayer(absent))
    );
    assert!(world.door_state(west).is_none());
    assert_eq!(world.door_state(DOOR).unwrap().revision, 0);
    world.register_door(west, true, false);
    world.set_chunk_interest(ALICE, west.square.chunk_coord(), false);
    let closed = world.toggle_door(west, BOB).unwrap();
    assert!(!closed.is_open);
    assert_eq!(closed.notify_players, [BOB]);
    assert_eq!(world.toggle_door(west, ALICE).unwrap().revision, 2);
    assert!(world.door_state(DOOR).unwrap().is_locked);
}

#[test]
fn rejected_transactions_preserve_ids_revision_and_indexes() {
    let mut world = two_players();
    let absent = OnlineId(100);
    let missing = ContainerKey::PlayerInventory(absent);
    assert!(world.mint_item("  ", 100, A).is_err());
    assert_eq!(
        world.mint_item("Base.Axe", 100, missing),
        Err(WorldError::UnknownPlayer(absent))
    );
    let item = world.mint_item("Base.Axe", 100, A).unwrap();
    assert_eq!(item, ItemId(1));
    let revision = world.world_revision();
    assert_eq!(
        world.transfer_item(item, A, GROUND, absent),
        Err(WorldError::UnknownPlayer(absent))
    );
    assert_eq!(
        world.transfer_item(ItemId(2), A, GROUND, ALICE),
        Err(WorldError::ItemNotFound(ItemId(2)))
    );
    assert_eq!(
        world.transfer_item(item, A, A, ALICE),
        Err(WorldError::SameContainer)
    );
    assert_eq!(
        world.transfer_item(item, A, missing, ALICE),
        Err(WorldError::UnknownPlayer(absent))
    );
    assert!(world.transfer_item(item, A, B, BOB).is_err());
    assert_eq!(world.world_revision(), revision);
    assert_eq!(world.get_item(item).unwrap().location, A);
    world.assert_invariants();
}

#[test]
fn character_rejects_bad_snapshots_and_detaches_transferred_or_deleted_items() {
    let mut world = two_players();
    let hat = world.mint_item("Base.Hat", 100, A).unwrap();
    let axe = world.mint_item("Base.Axe", 80, A).unwrap();
    let foreign = world.mint_item("Base.Saw", 56, B).unwrap();
    let saved = CharacterSnapshot {
        hunger: 0.1,
        thirst: 0.5,
        calories: 1600.0,
        proteins: 0.0,
        lipids: 0.0,
        carbohydrates: 0.0,
        boredom: 0.0,
        unhappiness: 0.0,
        health_from_food_timer: 0.0,
        primary_hand: Some(axe),
        secondary_hand: Some(axe),
        worn_items: [("Hat".to_owned(), (hat, "Base.Hat".to_owned()))].into(),
        world_version: 253,
        dead: false,
        split_username: "alice".into(),
        character_blob: vec![1, 1],
    };
    world.mark_saved();
    world.set_character(ALICE, saved.clone()).unwrap();
    assert!(world.is_dirty());
    let revision = world.world_revision();
    world.set_character(ALICE, saved.clone()).unwrap();
    for bad in [
        CharacterSnapshot {
            hunger: f32::NAN,
            ..saved.clone()
        },
        CharacterSnapshot {
            thirst: 1.01,
            ..saved.clone()
        },
        CharacterSnapshot {
            calories: f32::NEG_INFINITY,
            ..saved.clone()
        },
        CharacterSnapshot {
            health_from_food_timer: -1.0,
            ..saved.clone()
        },
        CharacterSnapshot {
            primary_hand: Some(foreign),
            ..saved.clone()
        },
        CharacterSnapshot {
            worn_items: [("Hat".to_owned(), (hat, "Base.Axe".to_owned()))].into(),
            ..saved.clone()
        },
        CharacterSnapshot {
            character_blob: vec![0; 1_000_000],
            ..saved.clone()
        },
    ] {
        assert_eq!(
            world.set_character(ALICE, bad),
            Err(WorldError::InvalidCharacter)
        );
    }
    assert_eq!(world.world_revision(), revision);
    assert_eq!(
        world.profile("alice").unwrap().character.as_ref(),
        Some(&saved)
    );
    world.transfer_item(axe, A, B, ALICE).unwrap();
    world.delete_item(hat, A, ALICE).unwrap();
    let character = world.profile("alice").unwrap().character.as_ref().unwrap();
    assert_eq!(
        (character.primary_hand, character.secondary_hand),
        (None, None)
    );
    assert!(character.worn_items.is_empty());
    assert_eq!(character.character_blob, saved.character_blob);
    world.assert_invariants();
}

#[test]
fn exhausted_interactable_revisions_do_not_apply_partial_changes() {
    let mut world = two_players();
    let key = |object_index| ObjectKey {
        square: DOOR.square,
        object_index,
    };
    let stove = StoveState {
        revision: u64::MAX,
        ..Default::default()
    };
    let light = LightSwitchState {
        revision: u64::MAX,
        ..Default::default()
    };
    let window = WindowState {
        revision: u64::MAX,
        ..Default::default()
    };
    assert!(world.restore_stove(key(2), stove));
    assert!(world.restore_light_switch(key(3), light));
    assert!(world.restore_window(key(4), window));
    world.mark_saved();
    assert_eq!(
        world.toggle_stove(key(2), ALICE),
        Err(WorldError::CounterExhausted)
    );
    assert_eq!(world.stove_state(key(2)), Some(&stove));
    assert_eq!(
        world.sync_stove(key(2), ALICE, true, 120, 250.0),
        Err(WorldError::CounterExhausted)
    );
    assert_eq!(world.stove_state(key(2)), Some(&stove));
    assert_eq!(
        world.toggle_light_switch(key(3), ALICE),
        Err(WorldError::CounterExhausted)
    );
    assert_eq!(world.light_switch_state(key(3)), Some(&light));
    assert_eq!(
        world.sync_light_switch(key(3), ALICE, true),
        Err(WorldError::CounterExhausted)
    );
    assert_eq!(world.light_switch_state(key(3)), Some(&light));
    assert_eq!(
        world.toggle_window(key(4), ALICE),
        Err(WorldError::CounterExhausted)
    );
    assert_eq!(world.window_state(key(4)), Some(&window));
    assert_eq!(
        world.sync_window(key(4), ALICE, false, false, true, true),
        Err(WorldError::CounterExhausted)
    );
    assert_eq!(world.window_state(key(4)), Some(&window));
    assert_eq!(
        world.smash_window(key(4), ALICE, false),
        Err(WorldError::CounterExhausted)
    );
    assert_eq!(world.window_state(key(4)), Some(&window));
    assert!(!world.is_dirty());
}

#[test]
fn object_indices_cannot_alias_across_interactable_types_or_doors() {
    let mut world = two_players();
    let key = ObjectKey {
        square: DOOR.square,
        object_index: DOOR.default_index(),
    };
    assert!(world.register_window(key, true, false));
    assert!(!world.register_stove(key));
    assert!(!world.register_light_switch(key, true, 10));
    assert!(!world.register_door_object(DOOR, key.object_index, false, false));
    assert_eq!(
        world.toggle_door(DOOR, ALICE),
        Err(WorldError::InvalidSquare(DOOR.square))
    );
}

#[test]
fn duplicate_registration_preserves_live_interactables() {
    let mut world = two_players();
    let key = |object_index| ObjectKey {
        square: DOOR.square,
        object_index,
    };
    assert!(world.register_stove(key(2)));
    assert!(world.register_light_switch(key(3), true, 10));
    assert!(world.register_window(key(4), true, false));
    let (stove, _) = world.sync_stove(key(2), ALICE, true, 87, 220.5).unwrap();
    let (light, _) = world.toggle_light_switch(key(3), ALICE).unwrap();
    let (window, _) = world.smash_window(key(4), ALICE, false).unwrap();
    let before = world.world_revision();
    assert!(!world.register_stove(key(2)));
    assert!(!world.register_light_switch(key(3), false, -1));
    assert!(!world.register_window(key(4), false, true));
    assert_eq!(world.stove_state(key(2)), Some(&stove));
    assert_eq!(world.light_switch_state(key(3)), Some(&light));
    assert_eq!(world.window_state(key(4)), Some(&window));
    assert_eq!(world.world_revision(), before);
}

#[test]
fn fractions_follow_existing_items_and_reject_nonfinite_updates() {
    let mut world = two_players();
    let food = world.mint_item("Base.Apple", 50, A).unwrap();
    assert_eq!(world.food_fraction(food), 1.0);
    world.set_food_fraction(food, 0.375);
    world.transfer_item(food, A, B, ALICE).unwrap();
    let before = world.world_revision();
    world.set_food_fraction(food, f32::NAN);
    world.set_food_fraction(food, 0.0);
    world.set_food_fraction(food, f32::INFINITY);
    world.set_food_fraction(ItemId(2), 0.25);
    assert_eq!(world.food_fraction(food), 0.375);
    assert_eq!(world.world_revision(), before);
    assert_eq!(world.mint_item("Base.Apple", 50, B).unwrap(), ItemId(2));
    assert_eq!(world.food_fraction(ItemId(2)), 1.0);
}

#[test]
fn stove_light_and_window_sync_clamp_inputs_and_smash_window_tracks_glass() {
    let mut world = two_players();
    let stove_key = ObjectKey {
        square: DOOR.square,
        object_index: 2,
    };
    let light_key = ObjectKey {
        square: DOOR.square,
        object_index: 3,
    };
    let win_key = ObjectKey {
        square: DOOR.square,
        object_index: 4,
    };
    assert!(world.register_stove(stove_key));
    assert!(world.register_light_switch(light_key, true, 10));
    assert!(world.register_window(win_key, true, false));

    let (stove, notify) = world
        .sync_stove(stove_key, ALICE, true, -45, 999.0)
        .unwrap();
    assert!(stove.activated);
    assert_eq!(stove.seconds_timer, 0);
    assert!((stove.max_temperature - 500.0).abs() < f32::EPSILON);
    assert_eq!(notify, [BOB, ALICE]);

    let (stove_low, _) = world
        .sync_stove(stove_key, ALICE, false, 120, -10.0)
        .unwrap();
    assert!(!stove_low.activated);
    assert_eq!(stove_low.seconds_timer, 120);
    assert!((stove_low.max_temperature - 0.0).abs() < f32::EPSILON);

    let (ls, _) = world.sync_light_switch(light_key, ALICE, true).unwrap();
    assert!(ls.activated);

    // Removing broken glass before smashing is rejected.
    assert!(world.smash_window(win_key, ALICE, true).is_err());

    let (smashed, _) = world.smash_window(win_key, ALICE, false).unwrap();
    assert!(smashed.destroyed);
    assert!(!smashed.glass_removed);
    assert!(!smashed.is_open);
    assert_eq!(smashed.health, 0);

    // Double smash is rejected.
    assert!(world.smash_window(win_key, ALICE, false).is_err());

    let (cleared, _) = world.smash_window(win_key, ALICE, true).unwrap();
    assert!(cleared.destroyed);
    assert!(cleared.glass_removed);

    // Syncing a destroyed window cannot un-destroy or open it.
    let (resynced, _) = world
        .sync_window(win_key, ALICE, true, false, false, false)
        .unwrap();
    assert!(resynced.destroyed);
    assert!(resynced.glass_removed);
    assert!(!resynced.is_open);
}
