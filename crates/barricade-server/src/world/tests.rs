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

#[test]
fn hunger_uses_awake_appetite_and_day_length_but_timer_uses_real_time() {
    let mut c = CharacterSnapshot::default();
    assert_eq!(c.hunger, 0.0);
    assert!(!c.advance_metabolism_for_day(f32::NAN, 3600, 1.0));
    assert!(!c.advance_metabolism_for_day(1.0, 0, 1.0));
    assert!(c.advance_metabolism_for_day(1.0, 3600, 1.0));
    assert!((c.hunger - 0.0002304).abs() < 1e-8);
    c.hunger = 0.5;
    c.advance_metabolism_for_day(1.0, 1800, 1.0);
    assert!((c.hunger - 0.5002304).abs() < 1e-7);
    c.health_from_food_timer = 72.0;
    let before = c.hunger;
    c.advance_metabolism_for_day(1.0, 7200, 1.0);
    assert_eq!((c.hunger, c.health_from_food_timer), (before, 24.0));
    c.advance_metabolism_for_day(1.0, 3600, 1.0);
    assert_eq!(c.health_from_food_timer, 0.0);
    assert!((c.hunger - before - 0.0000576).abs() < 1e-7);
    c.hunger = 0.0;
    for _ in 0..4 {
        c.advance_metabolism_for_day(0.05, 1, 1.0);
    }
    assert_eq!(c.food_moodles(), (1, 0));
    c.dead = true;
    assert!(!c.advance_metabolism_for_day(10.0, 3600, 1.0));
}

#[test]
fn food_bonus_requires_minimum_hunger_and_uses_strict_moodle_thresholds() {
    let mut c = CharacterSnapshot {
        hunger: 0.25,
        ..Default::default()
    };
    c.eat(-0.15);
    assert_eq!(c.health_from_food_timer, 0.0);
    c.eat(-0.125);
    assert_eq!((c.hunger, c.health_from_food_timer), (0.0, 1625.0));
    c.eat(-0.125);
    assert_eq!(c.health_from_food_timer, 3250.0);
    c.eat(-1.0);
    assert_eq!(c.health_from_food_timer, 11_000.0);
    for (level, threshold) in [0.15, 0.25, 0.45, 0.7].into_iter().enumerate() {
        c.hunger = threshold;
        c.health_from_food_timer = level as f32 * 1600.0;
        assert_eq!(c.food_moodles(), (level as u8, level as u8));
        c.hunger = c.hunger.next_up();
        c.health_from_food_timer += 1.0;
        assert_eq!(c.food_moodles(), (level as u8 + 1, level as u8 + 1));
    }
}

#[test]
fn transfer_batch_preflights_every_move_before_mutating_ownership() {
    let mut world = two_players();
    let a = world.mint_item("Base.Axe", 80, A).unwrap();
    let b = world.mint_item("Base.Saw", 70, GROUND).unwrap();
    let foreign = world.mint_item("Base.Hat", 50, B).unwrap();
    let rev = world.world_revision();
    let first = (a, A, GROUND);
    for invalid in [
        (a, A, GROUND),
        (b, A, GROUND),
        (b, GROUND, CHEST),
        (foreign, B, A),
        (b, GROUND, ContainerKey::OfflinePlayer(0)),
        (b, GROUND, ContainerKey::PlayerInventory(OnlineId(42))),
    ] {
        assert!(world.transfer_batch(&[first, invalid], ALICE).is_err());
        assert_eq!(world.world_revision(), rev);
        assert_eq!(world.get_item(a).unwrap().location, A);
        world.assert_invariants();
    }
    let moves = [first, (b, GROUND, A)];
    world.container_index.remove(&GROUND);
    assert!(world.transfer_batch(&moves, ALICE).is_err());
    world.index_item(b, GROUND);
    world.world_revision = u64::MAX - 1;
    assert_eq!(
        world.transfer_batch(&moves, ALICE),
        Err(WorldError::CounterExhausted)
    );
    assert_eq!(world.get_item(a).unwrap().location, A);
    world.world_revision = rev;
    world.transfer_batch(&moves, ALICE).unwrap();
    assert_eq!(world.world_revision(), rev + 2);
    assert_eq!(world.get_item(b).unwrap().location, A);
    assert!(world.ground_object(b).is_none());
    assert!(world.ground_object(a).is_some());
    world.assert_invariants();
}

#[test]
fn death_transfers_inventory_once_and_corpse_loot_survives_restart() {
    let mut world = two_players();
    let id = world.mint_item("Base.Axe", 80, A).unwrap();
    let saved = CharacterSnapshot {
        character_blob: vec![1],
        primary_hand: Some(id),
        secondary_hand: Some(id),
        worn_items: [("back".into(), (id, "Base.Axe".into()))].into(),
        ..Default::default()
    };
    world.set_character(ALICE, saved).unwrap();
    world
        .create_corpse(MOVED, -2, CorpsePose::default())
        .unwrap();
    let first = world.create_corpse(POS, 47, CorpsePose::default()).unwrap();
    let body_id = world
        .change_player_health(ALICE, HealthChange::Damage(100.0))
        .unwrap()
        .unwrap();
    let body = world.corpse_at(DOOR.square, 1).unwrap();
    assert_eq!(
        (body.body_id, body.former_online_id, body.pos),
        (body_id, ALICE.0, POS)
    );
    assert_eq!(body.container_items, [id]);
    assert_eq!(world.corpse(first).unwrap().static_moving_index, 0);
    let key = body.key();
    assert_ne!(key, GROUND);
    assert_eq!(world.get_item(id).unwrap().location, key);
    let profile = world.profile("alice").unwrap();
    assert!(profile.inventory_items.is_empty());
    let saved = profile.character.as_ref().unwrap();
    assert!(saved.dead && saved.worn_items.is_empty());
    assert_eq!((saved.primary_hand, saved.secondary_hand), (None, None));
    assert!(
        world
            .change_player_health(ALICE, HealthChange::Damage(100.0))
            .is_err()
    );
    assert!(world.corpse_at(DOOR.square, 2).is_none());
    for index in [-1, 0, 2] {
        let invalid = ContainerKey::DeadBody {
            square: DOOR.square,
            index,
        };
        assert!(world.transfer_item(id, invalid, B, BOB).is_err());
    }
    assert!(world.transfer_item(id, key, A, ALICE).is_err());
    world.assert_invariants();
    let encoded = snapshot::encode(&world, "test").unwrap();
    for end in 0..encoded.len() {
        assert!(snapshot::decode(&encoded.as_slice()[..end], 5).is_err());
    }
    let mut restored = snapshot::decode(encoded.as_slice(), 5).unwrap().world;
    assert!(restored.spawn_player(BOB, PeerId(2), "bob".into(), MOVED));
    assert!(restored.spawn_player(ALICE, PeerId(1), "alice".into(), POS));
    assert!(restored.items_in_container(A).is_empty());
    assert_eq!(restored.corpse_at(DOOR.square, 1), world.corpse(body_id));
    assert_eq!(
        restored
            .corpse_slots()
            .flatten()
            .map(|b| (b.was_zombie, b.former_online_id))
            .collect::<Vec<_>>(),
        [(true, -2), (true, 47), (false, ALICE.0)]
    );
    restored.transfer_item(id, key, B, BOB).unwrap();
    assert!(restored.transfer_item(id, key, A, ALICE).is_err());
    assert!(restored.corpse(body_id).unwrap().container_items.is_empty());
    assert_eq!(restored.get_item(id).unwrap().location, B);
    restored.assert_invariants();
}

#[test]
fn reanimation_moves_loot_once_and_closes_the_gap_in_a_stack() {
    let mut world = two_players();
    let item = world.mint_item("Base.Axe", 80, A).unwrap();
    let id = world
        .change_player_health(ALICE, HealthChange::Damage(100.))
        .unwrap()
        .unwrap();
    let old = world.corpse(id).unwrap().key();
    let second = world.create_corpse(POS, 5, CorpsePose::default()).unwrap();
    let other = world
        .mint_item("Base.Hat", 50, world.corpse(second).unwrap().key())
        .unwrap();
    world.life.risen.insert(id, 1.0);
    world.lift_body(id);
    assert_eq!(world.get_item(other).unwrap().location, old);
    assert!(world.transfer_item(item, old, B, BOB).is_err());
    world.assert_invariants();
    let bytes = snapshot::encode(&world, "test").unwrap();
    let mut restored = snapshot::decode(bytes.as_slice(), 5).unwrap().world;
    restored.lift_body(id);
    let dead = restored
        .create_corpse(MOVED, 7, CorpsePose::default())
        .unwrap();
    restored.drop_carried_body(id, dead);
    assert!(restored.corpse(id).is_none());
    assert!(restored.life.risen.is_empty());
    assert_eq!(restored.corpse(dead).unwrap().container_items, [item]);
    assert_eq!(restored.get_item(other).unwrap().location, old);
    restored.assert_invariants();
}

#[test]
fn removing_empty_corpses_never_rebinds_ids_or_pending_loot() {
    let mut world = two_players();
    let first = world.create_corpse(POS, 5, CorpsePose::default()).unwrap();
    let second = world.create_corpse(POS, 6, CorpsePose::default()).unwrap();
    let key = world.corpse(second).unwrap().key();
    let loot = world.mint_item("Base.Hat", 50, key).unwrap();
    let rev = world.world_revision();
    assert!(!world.remove_empty_corpse(-1));
    assert!(!world.remove_empty_corpse(first));
    assert!(!world.remove_empty_corpse(second));
    assert_eq!(world.world_revision(), rev);
    world.transfer_item(loot, key, B, BOB).unwrap();
    assert!(world.remove_empty_corpse(second));
    assert!(!world.remove_empty_corpse(second));
    assert!(world.corpse_at(DOOR.square, 1).is_none());
    let payload = snapshot::encode(&world, "test").unwrap();
    let mut world = snapshot::decode(payload.as_slice(), 5).unwrap().world;
    let replacement = world.create_corpse(POS, 7, CorpsePose::default()).unwrap();
    assert!(replacement > second);
    assert!(world.corpse(second).is_none());
    assert_eq!(
        world
            .corpse_slots()
            .flatten()
            .map(|body| body.body_id)
            .collect::<Vec<_>>(),
        [first, replacement]
    );
    assert_eq!(
        world.corpse_at(DOOR.square, 1).unwrap().body_id,
        replacement
    );
    assert!(world.spawn_player(BOB, PeerId(2), "bob".into(), MOVED));
    assert!(world.transfer_item(loot, key, B, BOB).is_err());
    assert!(world.transfer_item(loot, B, key, BOB).is_err());
    assert_eq!(world.get_item(loot).unwrap().location, B);
    world.assert_invariants();
}

#[test]
fn object_damage_and_combat_state_round_trip_without_repairing_broken_doors() {
    let mut world = two_players();
    world.register_door(DOOR, false, true);
    let key = ObjectKey {
        square: DOOR.square,
        object_index: 1,
    };
    let window = ObjectKey {
        object_index: 3,
        ..key
    };
    assert!(world.register_window(window, false, false));
    world.damage_object(window, None, 1).unwrap();
    assert_eq!(world.window_state(window).unwrap().health, 49);
    world.damage_object(window, Some(ALICE), 50).unwrap();
    let win = world.window_state(window).unwrap();
    assert!(win.destroyed && !win.is_open && !win.is_locked && win.health == 0);
    assert!(world.damage_object(window, Some(ALICE), 1).is_err());
    world.damage_object(key, Some(ALICE), 30).unwrap();
    let gun = world.mint_item("Base.Pistol", 80, A).unwrap();
    world.set_ammo(gun, 3).unwrap();
    assert_eq!(
        world
            .change_player_health(BOB, HealthChange::Damage(25.0))
            .unwrap(),
        None
    );
    let payload = snapshot::encode(&world, "test").unwrap();
    let mut world = snapshot::decode(payload.as_slice(), 5).unwrap().world;
    assert!(world.spawn_player(BOB, PeerId(2), "bob".into(), MOVED));
    assert_eq!(world.player_health(BOB), Some(75.0));
    assert_eq!(world.ammo(gun), 3);
    assert_eq!(world.door_state(DOOR).unwrap().health, 470);
    world.damage_object(key, None, i32::MAX).unwrap();
    assert_eq!(world.door_state(DOOR).unwrap().health, 0);
    assert!(world.toggle_door_group(DOOR, BOB).is_err());
    assert!(world.damage_object(key, None, 2).is_err());
    assert!(
        world
            .change_player_health(BOB, HealthChange::Damage(f32::NAN))
            .is_err()
    );
    assert_eq!(world.player_health(BOB), Some(75.0));
}

#[test]
fn health_transition_rejects_invalid_damage_and_cannot_revive() {
    let mut world = two_players();
    for invalid in [0.0, -1.0, f32::NAN, f32::INFINITY, 201.0] {
        assert!(
            world
                .change_player_health(BOB, HealthChange::Damage(invalid))
                .is_err()
        );
    }
    assert_eq!(world.player_health(BOB), Some(100.0));
    assert_eq!(
        world
            .change_player_health(BOB, HealthChange::Damage(25.0))
            .unwrap(),
        None
    );
    assert_eq!(
        world
            .change_player_health(BOB, HealthChange::HealTo(90.0))
            .unwrap(),
        None
    );
    for invalid in [89.0, 101.0, f32::NAN] {
        assert!(
            world
                .change_player_health(BOB, HealthChange::HealTo(invalid))
                .is_err()
        );
    }
    assert_eq!(world.player_health(BOB), Some(90.0));
    assert!(
        world
            .change_player_health(BOB, HealthChange::Damage(90.0))
            .unwrap()
            .is_some()
    );
    assert!(
        world
            .change_player_health(BOB, HealthChange::HealTo(1.0))
            .is_err()
    );
    assert_eq!(world.player_health(BOB), Some(0.0));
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
        hotbar: Default::default(),
        worn_visuals: Default::default(),
        survival: Default::default(),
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

#[test]
fn profile_lookup_and_spawn_are_ascii_case_insensitive() {
    let mut world = WorldState::default();
    let pos = WorldPos {
        x: 100.5,
        y: 200.5,
        z: 0,
    };
    assert!(world.spawn_player(ALICE, PeerId(1), "Alice".into(), pos));
    // Active duplicate in different ASCII case is rejected.
    assert!(!world.spawn_player(BOB, PeerId(2), "alice".into(), pos));

    let item = world
        .mint_item("Base.Apple", 100, ContainerKey::PlayerInventory(ALICE))
        .unwrap();
    assert_eq!(world.profile("alice").unwrap().username, "Alice");
    assert_eq!(world.profile("ALICE").unwrap().username, "Alice");

    let moved = WorldPos {
        x: 112.5,
        y: 204.5,
        z: 0,
    };
    assert!(world.update_player_pos(ALICE, moved));
    world.despawn_player(ALICE).unwrap();

    // Returning under different ASCII casing reuses the canonical profile and inventory.
    assert!(world.spawn_player(BOB, PeerId(2), "aLiCe".into(), pos));
    assert_eq!(world.profiles().len(), 1);
    assert_eq!(world.player(BOB).unwrap().username, "Alice");
    assert_eq!(world.player(BOB).unwrap().pos, moved);
    assert_eq!(
        world.get_item(item).unwrap().location,
        ContainerKey::PlayerInventory(BOB)
    );
    world.assert_invariants();

    let encoded = snapshot::encode(&world, "case-world").unwrap();
    let loaded = snapshot::decode(encoded.as_slice(), 5).unwrap().world;
    assert_eq!(loaded.profiles().len(), 1);
    assert_eq!(loaded.profile("alice").unwrap().username, "Alice");
    assert_eq!(loaded.profile("ALICE").unwrap().last_pos, moved);
    loaded.assert_invariants();
}

impl WorldState {
    pub fn assert_invariants(&self) {
        let mut seen = BTreeSet::new();
        for (&key, ids) in &self.container_index {
            assert!(!ids.is_empty());
            for &id in ids {
                assert!(seen.insert(id));
                assert_eq!(self.items[&id].id, id);
                assert_eq!(self.items[&id].location, key);
                assert!(id.0 > 0 && id.0 < self.next_item_id);
            }
            if matches!(
                key,
                ContainerKey::PlayerInventory(_) | ContainerKey::OfflinePlayer(_)
            ) {
                let owner = self.inventory_owner(key).unwrap();
                assert_eq!(&self.profile(owner).unwrap().inventory_items, ids);
            }
        }
        assert_eq!(seen.len(), self.items().len());
        for corpse in self.corpses.iter().flatten() {
            let items = self
                .container_items(corpse.key())
                .map(|i| i.id)
                .collect::<BTreeSet<_>>();
            assert_eq!(items.len(), corpse.container_items.len());
            assert_eq!(items, corpse.container_items.iter().copied().collect());
        }
        for (key, profile) in &self.profiles {
            assert_eq!(key, &profile_key(&profile.username));
            for id in &profile.inventory_items {
                assert_eq!(
                    self.inventory_owner(self.items[id].location),
                    Some(profile.username.as_str())
                );
            }
        }
    }
}
