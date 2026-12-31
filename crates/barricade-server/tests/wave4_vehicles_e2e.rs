#![cfg(test)]
mod common;
#[path = "common/udp.rs"]
pub mod udp;
#[path = "common/vehicle.rs"]
mod vehicle;
#[path = "common/wave.rs"]
pub mod wave;

use barricade_core::SquareCoord;
use barricade_formats::VehicleCatalog;
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, ItemId};
use vehicle::*;

async fn enter(c: &mut udp::Client, id: i16) {
    send(
        c,
        VehicleSeatPacket::Enter {
            vehicle_id: id,
            player: 0,
            to: 0,
        }
        .encode()
        .unwrap(),
    )
    .await;
}

async fn engine(c: &mut udp::Client, player: i16, tx: u8, action: VehicleTimedAction) {
    let (ms, _) = wave::run_action(
        c,
        tx,
        TimedAction::Vehicle {
            character_id: player,
            action,
        },
    )
    .await;
    assert_eq!(ms, 0);
}

async fn seats_and_start(
    a: &mut udp::Client,
    b: &mut udp::Client,
    aid: i16,
    bid: i16,
    vehicle_id: i16,
) {
    // The local slot is 0 for both peers; the observer must see Alice's online ID.
    enter(a, vehicle_id).await;
    let enter_frame = wave::frame(b, VEHICLE_ENTER).await;
    assert_eq!(
        VehicleSeatPacket::decode(enter_frame.id, &enter_frame.payload).unwrap(),
        VehicleSeatPacket::Enter {
            vehicle_id,
            player: aid,
            to: 0
        }
    );
    enter(b, vehicle_id).await;
    let correction = wave::frame(b, VEHICLE_EXIT).await;
    assert_eq!(
        VehicleSeatPacket::decode(correction.id, &correction.payload).unwrap(),
        VehicleSeatPacket::Exit {
            vehicle_id,
            player: bid,
            from: 0
        }
    );
    let occupied = snapshot(b, vehicle_id, SEATS).await;
    assert_eq!(occupied.passengers, [aid, -1]);
    assert!(!occupied.save.engine_running);
    wave::send_action(
        b,
        12,
        TimedAction::Vehicle {
            character_id: bid,
            action: VehicleTimedAction::StartEngine,
        },
    )
    .await;
    assert_eq!(wave::action_reply(b, 12).await, TimedAction::Reject);
    engine(a, aid, 13, VehicleTimedAction::StartEngine).await;
    let owner = until_update(b, vehicle_id, |u| {
        u.auth.is_some_and(|auth| auth.owner == aid)
    })
    .await;
    assert_eq!(
        owner.auth,
        Some(VehicleAuth {
            mode: 3,
            owner: aid
        })
    );
    assert!(snapshot(b, vehicle_id, SEATS).await.save.engine_running);
}

async fn drive_across(
    a: &mut udp::Client,
    b: &mut udp::Client,
    aid: i16,
    park: &VehicleFullUpdatePacket,
) -> [f32; 3] {
    let id = park.vehicle_id;
    let bogus = drive(park, server_ms(b).await, 1.);
    send(b, bogus.encode(true).unwrap()).await;
    assert_eq!(
        snapshot(b, id, SEATS).await.interp.pose.position,
        park.interp.pose.position,
        "an otherwise valid non-driver frame must not move this car"
    );
    let motion = drive(park, server_ms(a).await, -1.);
    assert_ne!(tile(motion.pose.position).chunk_coord(), PARK.chunk_coord());
    send(a, motion.encode(true).unwrap()).await;
    let relay = wave::frame(b, VEHICLE_PHYSICS_RELIABLE).await;
    assert_eq!(
        VehiclePhysicsPacket::decode(&relay.payload).unwrap(),
        motion
    );
    let at = snapshot(b, id, SEATS).await;
    assert_eq!(at.interp.pose.position, motion.pose.position);
    assert_eq!(
        at.auth,
        VehicleAuth {
            mode: 3,
            owner: aid
        }
    );

    // An older owner frame must not rewind the transform.
    let mut stale = motion.clone();
    stale.time_ms -= 1;
    stale.pose.position = park.interp.pose.position;
    send(a, stale.encode(true).unwrap()).await;
    assert_eq!(
        snapshot(a, id, SEATS).await.interp.pose.position,
        motion.pose.position
    );
    lights(a, true).await;
    until_update(b, id, |u| u.lights.as_ref().is_some_and(|(on, _, _)| *on)).await;
    assert!(snapshot(b, id, SEATS).await.save.headlights);
    let tank = u8::try_from(part(park, "GasTank").0).unwrap();
    until_update(b, id, |u| {
        u.content_amounts
            .iter()
            .any(|(i, litres)| *i == tank && *litres < f64::from(fuel(park)))
    })
    .await;
    let mut stopped = motion.clone();
    stopped.time_ms = server_ms(a).await;
    stopped.pose.throttle = 0.;
    stopped.pose.velocity = [0.; 3];
    stopped.speed_kmh = 0.;
    send(a, stopped.encode(true).unwrap()).await;
    let relay = wave::frame(b, VEHICLE_PHYSICS_RELIABLE).await;
    assert_eq!(
        VehiclePhysicsPacket::decode(&relay.payload).unwrap(),
        stopped
    );
    send(
        a,
        VehicleSeatPacket::Exit {
            vehicle_id: id,
            player: 0,
            from: 0,
        }
        .encode()
        .unwrap(),
    )
    .await;
    let exit = wave::frame(b, VEHICLE_EXIT).await;
    assert_eq!(
        VehicleSeatPacket::decode(exit.id, &exit.payload).unwrap(),
        VehicleSeatPacket::Exit {
            vehicle_id: id,
            player: aid,
            from: 0
        }
    );
    let idle = snapshot(b, id, SEATS).await;
    assert_eq!(idle.auth, VehicleAuth { mode: 0, owner: -1 });
    assert_eq!(idle.passengers, [-1, -1]);
    assert!(idle.save.engine_running);
    assert!(
        fuel(&idle) < fuel(park),
        "running engine consumes authoritative fuel"
    );
    motion.pose.position
}

async fn race(
    a: &mut udp::Client,
    b: &mut udp::Client,
    car: &VehicleFullUpdatePacket,
    aid: i16,
    bid: i16,
) -> (i16, i32, Vec<i32>) {
    let trunk = container(car, "TruckBed");
    let initial = cargo_ids(car, "TruckBed");
    assert!(
        initial.len() >= 2,
        "need one retained and one contested item"
    );
    let contested = initial[0];
    let (seen_a, seen_b) = tokio::join!(read_cargo(a, &trunk), read_cargo(b, &trunk));
    assert_eq!(seen_a, initial);
    assert_eq!(seen_b, initial);
    let qa = take(&trunk, contested, 21);
    let qb = take(&trunk, contested, 22);
    tokio::join!(send(a, qa), send(b, qb));
    let (ra, rb) = tokio::join!(response(a), response(b));
    let (winner, tx) = match (ra, rb) {
        (
            ItemTransactionPacket::Accept {
                transfer,
                duration_ms,
            },
            ItemTransactionPacket::Reject { transaction_id: 22 },
        ) if transfer.transaction_id == 21 && duration_ms > 0 => (aid, 21),
        (
            ItemTransactionPacket::Reject { transaction_id: 21 },
            ItemTransactionPacket::Accept {
                transfer,
                duration_ms,
            },
        ) if transfer.transaction_id == 22 && duration_ms > 0 => (bid, 22),
        other => panic!("expected exactly one reservation {other:?}"),
    };
    for peer in [&mut *a, &mut *b] {
        let remove = wave::frame(peer, REMOVE_INVENTORY_ITEM_FROM_CONTAINER).await;
        assert_eq!(remove.payload[0], 6, "direct vehicle part wire tag");
        let delta = RemoveInventoryItemFromContainerPacket::decode(&remove.payload).unwrap();
        assert_eq!(delta.container, trunk);
        assert_eq!(delta.item_ids, [contested]);
    }
    let winning_peer = if winner == aid { a } else { b };
    let added = wave::frame(winning_peer, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let item = AddInventoryItemToContainerPacket::decode(&added.payload).unwrap();
    assert_eq!(item.container, Some(ContainerId::PlayerInventory(winner)));
    assert_eq!(item.items.len(), 1);
    assert_eq!(item.items[0].item_id, contested);
    assert!(
        matches!(response(winning_peer).await,ItemTransactionPacket::Done{transfer,..} if transfer.transaction_id==tx && transfer.item_id==contested)
    );
    let remaining: Vec<_> = initial.into_iter().filter(|x| *x != contested).collect();
    (winner, contested, remaining)
}

#[tokio::test]
async fn driver_signals_reach_observers_and_only_lightbar_survives_restart() {
    let police = || {
        let mut cfg = fixture();
        let script = cfg.vehicle_script.as_mut().unwrap();
        *script = script.replace("part Engine {}", "part Engine {} part lightbar {}");
        cfg
    };
    let server = udp::TestServer::start(police()).await;
    let (mut driver, _) = wave::join(&server, false, "driver").await;
    let (mut watcher, _) = wave::join(&server, false, "watcher").await;
    let id = discover(&mut driver, PARK, SEATS).await.vehicle_id;
    on_foot(&mut driver, PARK).await;
    enter(&mut driver, id).await;
    wave::frame(&mut watcher, VEHICLE_ENTER).await;
    for (command, arg, horn, modes) in [
        ("onHorn", "start", true, [0, 0]),
        ("setLightbarLightsMode", "3", true, [3, 0]),
        ("onHorn", "stop", false, [3, 0]),
        ("setLightbarSirenMode", "2", false, [3, 2]),
    ] {
        let mut w = barricade_protocol::PacketWriter::new();
        w.write_u8(0);
        w.write_pz_string_i16("vehicle").unwrap();
        w.write_pz_string_i16(command).unwrap();
        w.write_bytes(&[1, 0, 0, 0, 1, 0]);
        if command == "onHorn" {
            w.write_pz_string_i16("state").unwrap();
            w.write_u8(0);
            w.write_pz_string_i16(arg).unwrap();
        } else {
            w.write_pz_string_i16("mode").unwrap();
            w.write_u8(1);
            w.write_f64_be(arg.parse().unwrap());
        }
        send(
            &mut driver,
            barricade_protocol::GamePacketFrame {
                id: CLIENT_COMMAND,
                payload: w.finish(),
            },
        )
        .await;
        let update = until_update(&mut watcher, id, |v| {
            v.horn == Some(horn) && v.lightbar == modes
        })
        .await;
        assert_eq!(update.lightbar, modes);
        if arg == "start" || arg == "2" {
            let f = wave::frame(&mut watcher, WORLD_SOUND).await;
            let sound = WorldSoundPacket::decode(&f.payload).unwrap();
            assert_eq!(sound.square, PARK);
            assert!(sound.stress_zombies);
            assert_eq!(
                (sound.radius, sound.volume, sound.repeating),
                if horn {
                    (150, 150, false)
                } else {
                    (100, 60, true)
                }
            );
        }
    }
    let full = snapshot(&mut driver, id, SEATS).await;
    assert_eq!(full.save.lightbar, [3, 2]);
    let (_, dir) = server.shutdown_and_save().await;
    let restart = udp::TestServer::start_in(police(), dir).await;
    let (mut c, _) = wave::join(&restart, false, "returning").await;
    let saved = discover(&mut c, PARK, SEATS).await.save;
    assert_eq!(saved.lightbar, [3, 2]);
    assert!(!saved.horn);
    let f = wave::frame(&mut c, WORLD_SOUND).await;
    assert!(WorldSoundPacket::decode(&f.payload).unwrap().repeating);
    restart.stop().await;
}

#[tokio::test]
async fn driver_crosses_a_chunk_and_two_clients_race_for_persistent_cargo() {
    let server = udp::TestServer::start(fixture()).await;
    let (mut a, aid) = wave::join(&server, false, "alice").await;
    let (mut b, bid) = wave::join(&server, false, "bob").await;
    let park = discover(&mut a, PARK, SEATS).await;
    assert_eq!(park.save.script, "Base.CarNormal");
    assert!(!park.save.engine_running && park.save.keys_in_ignition);
    assert_ne!(aid, bid);
    let id = park.vehicle_id;
    tokio::join!(on_foot(&mut a, PARK), on_foot(&mut b, PARK));
    seats_and_start(&mut a, &mut b, aid, bid, id).await;
    let arrived = drive_across(&mut a, &mut b, aid, &park).await;
    let car = snapshot(&mut b, id, SEATS).await;
    assert_eq!(car.interp.pose.position, arrived);
    let (winner, taken, remaining) = race(&mut a, &mut b, &car, aid, bid).await;
    assert_eq!(
        cargo_ids(&snapshot(&mut b, id, SEATS).await, "TruckBed"),
        remaining
    );
    let (_, dir) = server.shutdown_and_save().await;
    let durable = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let restored = durable.vehicle(id).unwrap();
    assert_eq!(restored.motion.pos, arrived);
    assert!(restored.engine_running && restored.headlights);
    let saved_fuel = restored.fuel;
    let item = ItemId(u64::try_from(taken).unwrap());
    // Disk profiles own inventory by offline slot, not by the connection-scoped online ID.
    assert!(matches!(
        durable.get_item(item).unwrap().location,
        ContainerKey::OfflinePlayer(_)
    ));
    let winner_name = if winner == aid { "alice" } else { "bob" };
    assert!(
        durable
            .profile(winner_name)
            .unwrap()
            .inventory_items
            .contains(&item)
    );
    assert_eq!(
        ["alice", "bob"]
            .into_iter()
            .filter(|n| durable.profile(n).unwrap().inventory_items.contains(&item))
            .count(),
        1
    );
    drop(durable);
    let restart = udp::TestServer::start_in(fixture(), dir).await;
    let (mut probe, pid) = wave::join(&restart, false, "inspector").await;
    let active = discover(&mut probe, tile(arrived), SEATS).await;
    assert_eq!(
        (active.vehicle_id, active.interp.pose.position),
        (id, arrived)
    );
    assert!(active.save.engine_running && active.save.headlights);
    assert_eq!(cargo_ids(&active, "TruckBed"), remaining);
    // A restarted running engine may tick while the inspector logs in.
    assert!((saved_fuel - fuel(&active)).abs() < 0.05);
    on_foot(&mut probe, tile(arrived)).await;
    enter(&mut probe, id).await;
    engine(&mut probe, pid, 24, VehicleTimedAction::ShutOffEngine).await;
    lights(&mut probe, false).await;
    let still = snapshot(&mut probe, id, SEATS).await;
    assert!(!still.save.engine_running && !still.save.headlights);
    let (_, dir) = restart.shutdown_and_save().await;
    let final_boot = udp::TestServer::start_in(fixture(), dir).await;
    let (mut probe, _) = wave::join(&final_boot, false, "inspector-two").await;
    let persisted = discover(&mut probe, tile(arrived), SEATS).await;
    assert_eq!(persisted.interp.pose.position, arrived);
    assert_eq!(
        (persisted.save.engine_running, persisted.save.headlights),
        (false, false)
    );
    assert_eq!(
        fuel(&persisted).to_bits(),
        fuel(&still).to_bits(),
        "stopped tank must survive bit-for-bit"
    );
    assert_eq!(cargo_ids(&persisted, "TruckBed"), remaining);
    final_boot.stop().await;
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn streamed_muldraugh_vehicles_use_real_catalogue_models_and_part_order() {
    let root = wave::game();
    let catalog = VehicleCatalog::load_from_game_dir(&root).unwrap();
    let server = udp::TestServer::start(ServerConfig {
        game_dir: Some(root),
        ..Default::default()
    })
    .await;
    let (mut c, _) = wave::join(&server, true, "vehicle-surveyor").await;
    let mut ids = std::collections::BTreeSet::new();
    for (script, square) in [
        ("Base.CarNormal", PARK),
        (
            "Base.PickUpVan",
            SquareCoord {
                x: 10688,
                y: 9398,
                z: 0,
            },
        ),
    ] {
        let def = catalog.get(script).expect("stock model");
        let live = discover(&mut c, square, usize::from(def.seats)).await;
        assert!(ids.insert(live.vehicle_id));
        assert_eq!(live.save.script, script);
        if script == "Base.CarNormal" {
            // Independent v253 save observation: indices are used by live container transfers.
            assert_eq!(live.save.parts.len(), 41);
            for (index, name) in [
                (0, "TrunkDoor"),
                (1, "TruckBed"),
                (6, "GloveBox"),
                (7, "GasTank"),
                (8, "Battery"),
                (9, "Engine"),
                (19, "DoorFrontLeft"),
                (23, "TireFrontLeft"),
                (35, "Radio"),
                (40, "PassengerCompartment"),
            ] {
                assert_eq!(live.save.parts[index].id, name);
            }
        }
        assert_eq!(live.passengers.len(), usize::from(def.seats));
        assert_eq!(
            live.save.parts.iter().map(|p| &p.id).collect::<Vec<_>>(),
            def.parts.iter().map(|p| &p.id).collect::<Vec<_>>()
        );
        assert!(
            live.save
                .parts
                .iter()
                .any(|p| p.id == "GloveBox" && p.container.is_some())
        );
        assert!(
            live.save
                .parts
                .iter()
                .any(|p| p.id.starts_with("TruckBed") && p.container.is_some())
        );
        assert_eq!(
            snapshot(&mut c, live.vehicle_id, usize::from(def.seats))
                .await
                .interp
                .pose
                .position,
            live.interp.pose.position
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn driver_disconnect_releases_authority_and_a_passenger_can_take_the_wheel() {
    use barricade_raknet::wire::ConnectedControlPacket;
    let server = udp::TestServer::start(fixture()).await;
    let (mut driver, did) = wave::join(&server, false, "driver").await;
    let (mut rider, rid) = wave::join(&server, false, "rider").await;
    let id = discover(&mut driver, PARK, SEATS).await.vehicle_id;
    tokio::join!(on_foot(&mut driver, PARK), on_foot(&mut rider, PARK));
    seats_and_start(&mut driver, &mut rider, did, rid, id).await;
    send(
        &mut rider,
        VehicleSeatPacket::Enter {
            vehicle_id: id,
            player: 0,
            to: 1,
        }
        .encode()
        .unwrap(),
    )
    .await;
    let both = snapshot(&mut rider, id, SEATS).await;
    assert_eq!(both.passengers, [did, rid]);
    send(
        &mut rider,
        VehicleSeatPacket::Switch {
            vehicle_id: id,
            player: 0,
            from: 1,
            to: 0,
        }
        .encode()
        .unwrap(),
    )
    .await;
    let correction = wave::frame(&mut rider, VEHICLE_SWITCH_SEAT).await;
    assert_eq!(
        VehicleSeatPacket::decode(correction.id, &correction.payload).unwrap(),
        VehicleSeatPacket::Switch {
            vehicle_id: id,
            player: rid,
            from: 0,
            to: 1
        }
    );

    let (duration, _) = wave::run_action(
        &mut driver,
        17,
        TimedAction::Vehicle {
            character_id: did,
            action: VehicleTimedAction::LockDoors {
                vehicle_id: id,
                locked: true,
            },
        },
    )
    .await;
    assert_eq!(duration, 200);
    let doors = until_update(&mut rider, id, |v| !v.doors.is_empty()).await;
    let (_, left) = doors
        .doors
        .iter()
        .find(|(i, _)| i16::from(*i) == part(&both, "DoorFrontLeft").0)
        .expect("driver door state");
    assert!(left.locked);
    driver
        .send_control(ConnectedControlPacket::DisconnectionNotification)
        .await;
    let exit = wave::frame(&mut rider, VEHICLE_EXIT).await;
    assert_eq!(
        VehicleSeatPacket::decode(exit.id, &exit.payload).unwrap(),
        VehicleSeatPacket::Exit {
            vehicle_id: id,
            player: did,
            from: 0
        }
    );
    let released = snapshot(&mut rider, id, SEATS).await;
    assert!(released.save.engine_running);
    assert_eq!(released.passengers, [-1, rid]);
    assert_eq!(released.auth, VehicleAuth { mode: 0, owner: -1 });
    send(
        &mut rider,
        VehicleSeatPacket::Switch {
            vehicle_id: id,
            player: 0,
            from: 1,
            to: 0,
        }
        .encode()
        .unwrap(),
    )
    .await;
    let takeover = snapshot(&mut rider, id, SEATS).await;
    assert_eq!(takeover.passengers, [rid, -1]);
    assert_eq!(
        takeover.auth,
        VehicleAuth {
            mode: 3,
            owner: rid
        }
    );
    server.stop().await;
}

async fn move_checked(
    c: &mut udp::Client,
    tx: u8,
    from: &ContainerId,
    to: &ContainerId,
    item: i32,
) {
    send(
        c,
        ItemTransactionPacket::Request(ItemTransfer {
            transaction_id: tx,
            player_id: 0,
            item_id: item,
            source: from.clone(),
            destination: to.clone(),
        })
        .encode()
        .unwrap(),
    )
    .await;
    assert!(
        matches!(response(c).await,ItemTransactionPacket::Accept{transfer,..} if transfer.transaction_id==tx)
    );
    let removed = wave::frame(c, REMOVE_INVENTORY_ITEM_FROM_CONTAINER).await;
    let removed = RemoveInventoryItemFromContainerPacket::decode(&removed.payload).unwrap();
    assert_eq!(
        (removed.container, removed.item_ids),
        (from.clone(), vec![item])
    );
    let added = wave::frame(c, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let added = AddInventoryItemToContainerPacket::decode(&added.payload).unwrap();
    assert_eq!(added.container.as_ref(), Some(to));
    assert_eq!(added.items[0].item_id, item);
    assert!(
        matches!(response(c).await,ItemTransactionPacket::Done{transfer,..} if transfer.transaction_id==tx)
    );
}

#[tokio::test]
async fn seat_cargo_moves_through_the_authoritative_part_container() {
    let (dir, items) = wave::seed(&["Base.Bandage"]);
    let mut cfg = fixture();
    let script = cfg.vehicle_script.as_mut().unwrap();
    *script = script.replace(
        "part SeatFrontRight {}",
        "part SeatFrontRight { container { capacity = 20, } }",
    );
    let server = udp::TestServer::start_in(cfg, dir).await;
    let (mut driver, player) = wave::join(&server, false, wave::NAME).await;
    let car = discover(&mut driver, PARK, SEATS).await;
    assert_eq!(
        part(&car, "SeatFrontRight")
            .1
            .container
            .as_ref()
            .map(|c| c.capacity),
        Some(20)
    );
    on_foot(&mut driver, PARK).await;
    enter(&mut driver, car.vehicle_id).await;
    let seat = container(&car, "SeatFrontRight");
    let inventory = ContainerId::PlayerInventory(player);
    move_checked(&mut driver, 1, &inventory, &seat, items[0]).await;
    let loaded = snapshot(&mut driver, car.vehicle_id, SEATS).await;
    assert_eq!(cargo_ids(&loaded, "SeatFrontRight"), items);
    move_checked(&mut driver, 2, &seat, &inventory, items[0]).await;
    server.stop().await;
}

#[tokio::test]
async fn glovebox_bag_uses_tag_five_only_for_its_contents_after_restart() {
    let (dir, items) = wave::seed(&["Base.Bag_DuffelBag", "Base.Bandage"]);
    let (bag, bandage) = (items[0], items[1]);
    let server = udp::TestServer::start_in(fixture(), dir).await;
    let (mut owner, player) = wave::join(&server, false, wave::NAME).await;
    assert_eq!(player, 0);
    let car = discover(&mut owner, PARK, SEATS).await;
    on_foot(&mut owner, PARK).await;
    enter(&mut owner, car.vehicle_id).await;
    assert_eq!(
        snapshot(&mut owner, car.vehicle_id, SEATS).await.passengers[0],
        player
    );
    let glove = container(&car, "GloveBox");
    let player_inventory = ContainerId::PlayerInventory(player);
    let carried_bag = ContainerId::InventoryContainer {
        player_id: player,
        container_item_id: bag,
    };
    move_checked(&mut owner, 31, &player_inventory, &carried_bag, bandage).await;
    move_checked(&mut owner, 32, &player_inventory, &glove, bag).await;
    let bag_in = |part_index| ContainerId::ObjectInVehicle {
        square: PARK,
        vehicle_id: car.vehicle_id,
        part_index,
        world_item_id: bag,
    };
    let nested = bag_in(part(&car, "GloveBox").0);
    assert_eq!(read_cargo(&mut owner, &nested).await, [bandage]);
    send(
        &mut owner,
        take(&bag_in(part(&car, "TruckBed").0), bandage, 33),
    )
    .await;
    assert_eq!(
        response(&mut owner).await,
        ItemTransactionPacket::Reject { transaction_id: 33 }
    );
    let (_, dir) = server.shutdown_and_save().await;
    let server = udp::TestServer::start_in(fixture(), dir).await;
    let (mut visitor, v) = wave::join(&server, false, "glovebox-visitor").await;
    assert_eq!(v, 0);
    on_foot(&mut visitor, PARK).await;
    let after = discover(&mut visitor, PARK, SEATS).await;
    assert_eq!(cargo_ids(&after, "GloveBox"), [bag]);
    assert_eq!(read_cargo(&mut visitor, &glove).await, [bag]);
    assert_eq!(read_cargo(&mut visitor, &nested).await, [bandage]);
    move_checked(
        &mut visitor,
        34,
        &nested,
        &ContainerId::PlayerInventory(v),
        bandage,
    )
    .await;
    send(&mut visitor, take(&nested, bandage, 35)).await;
    assert_eq!(
        response(&mut visitor).await,
        ItemTransactionPacket::Reject { transaction_id: 35 }
    );
    server.stop().await;
}

#[path = "common/tz31/vehicles_admin.rs"]
mod vehicles_admin;
