use crate::{enter, udp, vehicle::*, wave};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketWriter};
use barricade_server::auth::AuthMode;
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;

async fn slash(c: &mut udp::Client, cmd: &str) {
    let mut w = PacketWriter::new();
    w.write_pz_string_i16(cmd).unwrap();
    send(
        c,
        GamePacketFrame {
            id: RECEIVE_COMMAND,
            payload: w.finish(),
        },
    )
    .await;
}
async fn feedback(c: &mut udp::Client) -> String {
    let f = wave::frame(c, CHAT_MESSAGE_TO_PLAYER).await;
    ChatMessagePacket::decode_for_type(&f.payload, CHAT_TYPE_SERVER)
        .unwrap()
        .text
}
fn admin_fixture() -> ServerConfig {
    ServerConfig {
        auth_mode: AuthMode::AutoCreate,
        admin_users: vec!["dev1".to_string()],
        zombies_enabled: true,
        ..fixture()
    }
}
async fn admin_join(server: &udp::TestServer, native: bool) -> (udp::Client, i16) {
    let mut c = server.connect().await;
    c.native_muldraugh = native;
    let id = c
        .enter_world_with_role("dev1", udp::SPAWN.x as f32 + 0.5, 1, 13, "admin")
        .await;
    assert_eq!(
        c.joined_role.as_ref().unwrap().capabilities.len(),
        98,
        "stock role must advertise the complete administrator capability set"
    );
    (c, id)
}

#[tokio::test]
async fn administrator_account_grant_is_persistent_and_user_cannot_run_privileged_slash_commands() {
    let server = udp::TestServer::start(admin_fixture()).await;
    let (mut admin, aid) = admin_join(&server, false).await;
    let (mut user, uid) = wave::join(&server, false, "unprivileged").await;
    assert_ne!(aid, uid);
    assert_eq!(user.joined_role.as_ref(), Some(&WireRole::user()));
    for cmd in [
        "/addvehicle Base.CarNormal unprivileged",
        "/additem unprivileged Base.Hammer 1",
        "/createhorde 2 unprivileged",
        "/godmod unprivileged",
        "/invisible unprivileged",
        "/heal unprivileged",
        "/noclip unprivileged",
        "/ghost unprivileged",
        "/teleportto 10698,9383,0",
        "/settime 12",
        "/setclimate 1",
        "/teleport unprivileged dev1",
    ] {
        slash(&mut user, cmd).await;
        assert_eq!(
            feedback(&mut user).await,
            "Permission denied.",
            "RBAC: {cmd}"
        );
    }
    // Native AdminPanel cheat widget sends `Cheats`; authority uses the authenticated account, not these flags.
    let cheats = PlayerCheatsPacket {
        player: 0,
        flags: vec![0, 1, 15],
    };
    send(&mut user, cheats.encode().unwrap()).await;
    let denied = PlayerCheatsPacket::decode(&wave::frame(&mut user, CHEATS).await.payload).unwrap();
    assert_eq!(
        denied,
        PlayerCheatsPacket {
            player: uid,
            flags: Vec::new()
        }
    );
    assert_eq!(feedback(&mut user).await, "Permission denied.");
    send(&mut admin, cheats.encode().unwrap()).await;
    let approved =
        PlayerCheatsPacket::decode(&wave::frame(&mut user, CHEATS).await.payload).unwrap();
    assert_eq!(
        approved,
        PlayerCheatsPacket {
            player: aid,
            flags: vec![0, 1, 15]
        }
    );
    let req = GamePacketFrame {
        id: CLIMATE_MANAGER,
        payload: vec![5].into(),
    };
    send(&mut user, req.clone()).await;
    assert_eq!(feedback(&mut user).await, "Permission denied.");
    send(&mut admin, req).await;
    let mut vars = loop {
        let f = wave::frame(&mut admin, CLIMATE_MANAGER).await;
        if f.payload.first() == Some(&4) {
            break ClimateAdminVars::decode(&f.payload).unwrap();
        }
    };
    vars.numbers[4] = (true, 23.5);
    let mut climate_request = vars.encode().unwrap();
    let mut payload = climate_request.payload.to_vec();
    payload[0] = 6;
    climate_request.payload = payload.into();
    send(&mut admin, climate_request).await;
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let f = wave::frame(&mut user, CLIMATE_MANAGER).await;
            if let Ok(p) = ClimateManagerPacket::decode(&f.payload)
                && p.variables[4] == 23.5
            {
                break;
            }
        }
    })
    .await
    .expect("admin climate override reaches the ordinary observer");
    slash(&mut admin, "/settime 12").await;
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let f = wave::frame(&mut user, SYNC_CLOCK).await;
            let t = GameTimePacket::decode(&f.payload).unwrap();
            if (12.0..12.1).contains(&t.time_of_day) {
                break;
            }
        }
    })
    .await
    .expect("admin time command changes authoritative clock for nearby user");
    let _ = feedback(&mut admin).await;
    slash(&mut admin, "/additem dev1 Base.Hammer 1").await;
    let add = AddInventoryItemToContainerPacket::decode(
        &wave::frame(&mut admin, ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(add.container, Some(ContainerId::PlayerInventory(aid)));
    assert_eq!(add.items.len(), 1);
    let hammer = add.items[0].item_id;
    let _ = feedback(&mut admin).await;

    let parked = discover(&mut admin, PARK, SEATS).await.vehicle_id;
    slash(&mut admin, "/addvehicle Base.CarNormal dev1").await;
    let spawned = tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let frame = wave::frame(&mut user, VEHICLE_FULL_UPDATE).await;
            let v = VehicleFullUpdatePacket::decode(&frame.payload, SEATS).unwrap();
            if v.vehicle_id != parked {
                break v;
            }
        }
    })
    .await
    .expect("nearby observer receives the spawned admin vehicle");
    assert_eq!(spawned.save.script, "Base.CarNormal");
    assert!(spawned.save.keys_in_ignition);
    let _ = feedback(&mut admin).await;
    on_foot(&mut admin, tile(spawned.interp.pose.position)).await;
    enter(&mut admin, spawned.vehicle_id).await;
    wave::run_action(
        &mut admin,
        61,
        TimedAction::Vehicle {
            character_id: aid,
            action: VehicleTimedAction::StartEngine,
        },
    )
    .await;
    let live = snapshot(&mut admin, spawned.vehicle_id, SEATS).await;
    assert_eq!(
        live.auth,
        VehicleAuth {
            mode: 3,
            owner: aid
        }
    );
    let move_packet = drive(&live, server_ms(&mut admin).await, 0.5);
    send(&mut admin, move_packet.encode(true).unwrap()).await;
    assert_eq!(
        VehiclePhysicsPacket::decode(
            &wave::frame(&mut user, VEHICLE_PHYSICS_RELIABLE)
                .await
                .payload
        )
        .unwrap(),
        move_packet
    );
    wave::run_action(
        &mut admin,
        62,
        TimedAction::Vehicle {
            character_id: aid,
            action: VehicleTimedAction::ShutOffEngine,
        },
    )
    .await;
    send(
        &mut admin,
        VehicleSeatPacket::Exit {
            vehicle_id: live.vehicle_id,
            player: 0,
            from: 0,
        }
        .encode()
        .unwrap(),
    )
    .await;
    // The observer sees the accepted transform; the saved fleet must include this new ID.
    slash(&mut admin, "/heal unprivileged").await;
    let health =
        PlayerHealthPacket::decode(&wave::frame(&mut user, PLAYER_HEALTH).await.payload).unwrap();
    assert!(health.health.iter().all(|n| *n == 100.));
    let _ = feedback(&mut admin).await;
    slash(&mut admin, "/teleportto 10700,9383,0").await;
    let teleport =
        TeleportPacket::decode(&wave::frame(&mut admin, TELEPORT).await.payload).unwrap();
    assert_eq!(teleport.online_id.0, aid);
    assert_eq!(teleport.position, [10700., 9383., 0.]);
    let _ = feedback(&mut admin).await;
    slash(&mut admin, "/createhorde 2 unprivileged").await;
    let mut ids = std::collections::BTreeSet::new();
    tokio::time::timeout(udp::DEADLINE, async {
        while ids.len() < 2 {
            let f = wave::frame(&mut user, ZOMBIE_SYNCHRONIZATION_RELIABLE).await;
            for z in ZombieSynchronizationPacket::decode(&f.payload)
                .unwrap()
                .records
            {
                assert!(z.outfit as u32 & 0x7fff_0000 != 0 && z.health > 0);
                ids.insert(z.zombie_id);
            }
        }
    })
    .await
    .expect("admin horde reaches other peer");
    let _ = feedback(&mut admin).await;
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let item = saved
        .get_item(barricade_server::world::ItemId(
            u64::try_from(hammer).unwrap(),
        ))
        .unwrap();
    assert_eq!(item.full_type, "Base.Hammer");
    assert_eq!(
        saved.profile("unprivileged").unwrap().inventory_items.len(),
        0
    );
    assert!(saved.vehicle(spawned.vehicle_id).is_some());
    drop(saved);
    // Verify from the next successful authenticated session, not a local trusted UI claim.
    let restart = udp::TestServer::start_in(
        ServerConfig {
            auth_mode: AuthMode::AutoCreate,
            ..fixture()
        },
        dir,
    )
    .await;
    let mut again = restart.connect().await;
    again
        .enter_world_with_role("dev1", 10700., 1, 13, "admin")
        .await;
    assert_eq!(again.joined_role.as_ref().unwrap().capabilities.len(), 98);
    restart.stop().await;
}

async fn expect_door_delta(
    observer: &mut udp::Client,
    id: i16,
    seats: usize,
    index: i16,
    open: bool,
) {
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let f = wave::frame(observer, VEHICLE_UPDATE).await;
            if f.reader().read_i16_be().unwrap() != id {
                continue;
            }
            let update = VehicleUpdatePacket::decode(&f.payload, seats).unwrap();
            if update
                .doors
                .iter()
                .any(|(i, d)| i16::from(*i) == index && d.open == open)
            {
                break;
            }
        }
    })
    .await
    .expect("observer must receive actual door state delta");
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn sheriff_spawn_has_stock_cargo_fuel_and_working_doors() {
    let server = udp::TestServer::start(ServerConfig {
        game_dir: Some(wave::game()),
        auth_mode: AuthMode::AutoCreate,
        admin_users: vec!["dev1".to_owned()],
        ..Default::default()
    })
    .await;
    let (mut driver, aid) = admin_join(&server, true).await;
    let (mut observer, _) = wave::join(&server, true, "witness").await;
    let script = "Base.CarLightsBulletinSheriff";
    slash(&mut driver, &format!("/addvehicle {script} dev1")).await;
    let car = tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let f = wave::frame(&mut observer, VEHICLE_FULL_UPDATE).await;
            if let Ok(v) = VehicleFullUpdatePacket::decode(&f.payload, 4)
                && v.save.script == script
            {
                break v;
            }
        }
    })
    .await
    .unwrap();
    let id = car.vehicle_id;
    for (name, max) in [
        ("GasTank", 49),
        ("TruckBed", 55),
        ("GloveBox", 5),
        ("SeatFrontLeft", 20),
        ("SeatFrontRight", 20),
        ("SeatRearLeft", 20),
        ("SeatRearRight", 20),
    ] {
        let p = part(&car, name).1;
        let item = p.installed.as_ref().unwrap();
        assert_eq!(
            item[7], 0x64,
            "{name} condition, itemCapacity and extended header"
        );
        let amount = f32::from_be_bytes(item[9..13].try_into().unwrap());
        assert_eq!(&item[13..17], &0x0220_0000u32.to_be_bytes());
        assert_eq!(
            i32::from_be_bytes(item[17..21].try_into().unwrap()),
            max,
            "{name}"
        );
        if name == "GasTank" {
            assert_eq!(amount, fuel(&car));
            assert!((amount - 34.3).abs() < 0.001);
            assert!(p.container.is_none());
        } else {
            assert_eq!(amount, 0.);
            let effective = if name == "TruckBed" { 52 } else { max };
            assert_eq!(p.container.as_ref().unwrap().capacity, effective, "{name}");
        }
    }
    on_foot(&mut driver, tile(car.interp.pose.position)).await;
    let index = part(&car, "DoorFrontRight").0;
    for (tx, open) in [(1, true), (2, true), (3, false), (4, false)] {
        let (_, events) = wave::run_action(
            &mut driver,
            tx,
            TimedAction::Vehicle {
                character_id: aid,
                action: VehicleTimedAction::DoorOpen {
                    vehicle_id: id,
                    part: "DoorFrontRight".into(),
                    open,
                },
            },
        )
        .await;
        assert!(events.iter().filter(|f| f.id == VEHICLE_UPDATE).any(|f| {
            VehicleUpdatePacket::decode(&f.payload, 4).is_ok_and(|v| {
                v.vehicle_id == id
                    && v.doors.iter().any(|(i, d)| {
                        i16::from(*i) == index && d.open == open && !d.locked && !d.broken_lock
                    })
            })
        }));
        expect_door_delta(&mut observer, id, 4, index, open).await;
    }
    server.stop().await;
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn native_car_door_open_close_and_smash_locked_glass_enable_entry() {
    let root = wave::game();
    let catalog = barricade_formats::VehicleCatalog::load_from_game_dir(&root).unwrap();
    let seats = usize::from(catalog.get("Base.CarNormal").unwrap().seats);
    let server = udp::TestServer::start(ServerConfig {
        game_dir: Some(root),
        ..Default::default()
    })
    .await;
    let (mut driver, aid) = wave::join(&server, true, "open-window-driver").await;
    let (mut observer, _) = wave::join(&server, true, "open-window-observer").await;
    let car = discover(&mut driver, PARK, seats).await;
    let id = car.vehicle_id;
    let _initial = discover(&mut observer, PARK, seats).await;
    on_foot(&mut driver, PARK).await;
    let door = |open| VehicleTimedAction::DoorOpen {
        vehicle_id: id,
        part: "DoorFrontLeft".to_owned(),
        open,
    };
    let cmd = |action| TimedAction::Vehicle {
        character_id: aid,
        action,
    };
    wave::run_action(&mut driver, 1, cmd(door(true))).await;
    expect_door_delta(
        &mut observer,
        id,
        seats,
        part(&car, "DoorFrontLeft").0,
        true,
    )
    .await;
    let opened = snapshot(&mut observer, id, seats).await;
    assert!(part(&opened, "DoorFrontLeft").1.door.as_ref().unwrap().open);
    enter(&mut driver, id).await;
    let entered = wave::frame(&mut observer, VEHICLE_ENTER).await;
    assert_eq!(
        VehicleSeatPacket::decode(entered.id, &entered.payload).unwrap(),
        VehicleSeatPacket::Enter {
            vehicle_id: id,
            player: aid,
            to: 0
        }
    );
    assert_eq!(snapshot(&mut observer, id, seats).await.passengers[0], aid);
    wave::run_action(&mut driver, 2, cmd(door(false))).await;
    expect_door_delta(
        &mut observer,
        id,
        seats,
        part(&car, "DoorFrontLeft").0,
        false,
    )
    .await;
    assert!(
        !part(&snapshot(&mut observer, id, seats).await, "DoorFrontLeft")
            .1
            .door
            .as_ref()
            .unwrap()
            .open
    );
    wave::run_action(
        &mut driver,
        3,
        cmd(VehicleTimedAction::LockDoors {
            vehicle_id: id,
            locked: true,
        }),
    )
    .await;
    send(
        &mut driver,
        VehicleSeatPacket::Exit {
            vehicle_id: id,
            player: 0,
            from: 0,
        }
        .encode()
        .unwrap(),
    )
    .await;
    let locked = snapshot(&mut observer, id, seats).await;
    assert!(
        part(&locked, "DoorFrontLeft")
            .1
            .door
            .as_ref()
            .unwrap()
            .locked
    );
    enter(&mut driver, id).await;
    assert_eq!(snapshot(&mut observer, id, seats).await.passengers[0], -1);
    wave::run_action(
        &mut driver,
        4,
        cmd(VehicleTimedAction::SmashWindow {
            vehicle_id: id,
            part: "WindowFrontLeft".to_owned(),
        }),
    )
    .await;
    let smashed = snapshot(&mut observer, id, seats).await;
    assert_eq!(part(&smashed, "WindowFrontLeft").1.window.unwrap().0, 0);
    enter(&mut driver, id).await;
    let reentered = snapshot(&mut observer, id, seats).await;
    assert_eq!(reentered.passengers[0], aid);
    wave::run_action(&mut driver, 5, cmd(VehicleTimedAction::StartEngine)).await;
    let live = snapshot(&mut observer, id, seats).await;
    let motion = drive(&live, server_ms(&mut driver).await, 0.5);
    send(&mut driver, motion.encode(true).unwrap()).await;
    assert_eq!(
        VehiclePhysicsPacket::decode(
            &wave::frame(&mut observer, VEHICLE_PHYSICS_RELIABLE)
                .await
                .payload
        )
        .unwrap(),
        motion
    );
    server.stop().await;
}
