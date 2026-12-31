//! Localhost character claims, capacity and physiology through native game packets.
use super::{next_matching, send};
use crate::common::TestDir;
use crate::udp::{Client, LOCAL, SPAWN, TestServer};
use barricade_core::{OnlineId, PeerId, WorldPos};
use barricade_protocol::WireEnvelope;
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::BoundServer;
use barricade_server::chunks::FlatWorldChunkProvider;
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, WorldState};
use std::time::Duration;

fn pos() -> WorldPos {
    WorldPos {
        x: SPAWN.x as f32 + 0.5,
        y: SPAWN.y as f32 + 0.5,
        z: SPAWN.z,
    }
}

fn seed_character(world: &mut WorldState, name: &str, with_bag: bool) -> (i32, i32, i32) {
    let actor = OnlineId(0);
    assert!(world.spawn_player(actor, PeerId(1), name.into(), pos()));
    let own = ContainerKey::PlayerInventory(actor);
    let mut bag = 0;
    let mut bat = 0;
    if with_bag {
        let id = world.mint_item("Base.Bag_DuffelBag", 10, own).unwrap();
        bag = i32::try_from(id.0).unwrap();
        for _ in 0..9 {
            world
                .mint_item("Base.BaseballBat", 10, ContainerKey::Bag(id))
                .unwrap();
        }
        bat = i32::try_from(world.mint_item("Base.BaseballBat", 10, own).unwrap().0).unwrap();
    }
    let item = if with_bag {
        "Base.Bandage"
    } else {
        "Base.Jacket_Black"
    };
    let other = i32::try_from(world.mint_item(item, 10, own).unwrap().0).unwrap();
    world.despawn_player(actor);
    (bag, bat, other)
}

async fn start(mut config: ServerConfig, world: &WorldState) -> TestServer {
    let dir = TestDir::new();
    WorldStore::new(&dir.0).save(world, "barricade").unwrap();
    config.bind_addr = LOCAL.parse().unwrap();
    config.save_dir = dir.0.clone();
    let mut bound = BoundServer::bind(config).await.unwrap();
    bound.set_chunk_provider(FlatWorldChunkProvider);
    TestServer::launch(bound, dir)
}

async fn join(
    server: &TestServer,
    name: &str,
    traits: &[&str],
    native: bool,
) -> (Client, OnlineId) {
    let mut c = server.connect().await;
    c.native_muldraugh = native;
    assert!(c.phase_one(name, true).await.is_none());
    c.stream_chunks(1).await;
    let worn = [
        ("base:belt", "Belt2", "Item_Belt"),
        ("base:pants", "Trousers_Denim", "Item_TrousersDenimBlue"),
    ]
    .into_iter()
    .map(|(slot, item, texture)| WornItem {
        body_location: slot.into(),
        item_type: item.into(),
        texture: texture.into(),
        tint: [1.0; 4],
        color: [1.0; 4],
        texture_indices: [0, -1],
    })
    .collect();
    send(
        &mut c,
        CreatePlayerRequest {
            slot: 0,
            spawn_region: "Muldraugh, KY".into(),
            descriptor: SurvivorDesc {
                id: 1,
                forename: name.into(),
                surname: "Test".into(),
                torso: "Kate".into(),
                gender: 1,
                profession: "base:unemployed".into(),
                voice_prefix: "VoiceFemale".into(),
                ..Default::default()
            },
            worn,
            traits: traits.iter().map(|t| (*t).to_owned()).collect(),
            ..Default::default()
        }
        .encode()
        .unwrap(),
    )
    .await;
    c.game_reply(CREATE_PLAYER).await;
    c.game_reply(META_DATA).await;
    c.game_reply(CLIMATE_MANAGER).await;
    c.finish_loading().await;
    c.request_items(ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 3,
        container_index: 1,
    })
    .await;
    c.send(&[134, 0, 187]).await;
    c.send(&[134, 0, 209, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        .await;
    c.game_reply(SCOREBOARD_UPDATE).await;
    c.send(&[134, 0, 6, 0, 13]).await;
    let local = next_matching(&mut c, CONNECTED_PLAYER, |frame| {
        ConnectedPlayerPacket::decode(&frame.payload)
            .is_ok_and(|p| matches!(p.kind, ConnectedPlayerKind::Local(_)))
    })
    .await;
    let id = ConnectedPlayerPacket::decode(&local.payload)
        .unwrap()
        .online_id;
    (c, id)
}

async fn transfer(c: &mut Client, tx: u8, item: i32, to: ContainerId) -> Option<i64> {
    send(
        c,
        ItemTransactionPacket::Request(ItemTransfer {
            transaction_id: tx,
            player_id: 0,
            item_id: item,
            source: ContainerId::PlayerInventory(0),
            destination: to,
        })
        .encode()
        .unwrap(),
    )
    .await;
    let response = next_matching(c, ITEM_TRANSACTION, |frame| {
        frame.payload.first() == Some(&tx)
    })
    .await;
    let duration = match ItemTransactionPacket::decode(&response.payload).unwrap() {
        ItemTransactionPacket::Reject { .. } => return None,
        ItemTransactionPacket::AcceptBatch { duration_ms, .. }
        | ItemTransactionPacket::Accept { duration_ms, .. } => duration_ms,
        other => panic!("unexpected transfer receipt: {other:?}"),
    };
    next_matching(c, ITEM_TRANSACTION, |frame| {
        frame.payload.first() == Some(&tx) && frame.payload.get(1) == Some(&3)
    })
    .await;
    Some(duration)
}

#[tokio::test]
async fn trait_transfer_duration_and_organized_capacity_are_authoritative() {
    let mut world = WorldState::default();
    let (a_bag, a_bat, a_bandage) = seed_character(&mut world, "organized-thumbs", true);
    let (b_bag, b_bat, b_bandage) = seed_character(&mut world, "dexterous", true);
    let server = start(ServerConfig::default(), &world).await;
    let (mut a, _) = join(
        &server,
        "organized-thumbs",
        &["base:organized", "base:allthumbs"],
        false,
    )
    .await;
    let slow = transfer(&mut a, 11, a_bandage, ContainerId::floor(SPAWN))
        .await
        .unwrap();
    assert!(
        transfer(
            &mut a,
            12,
            a_bat,
            ContainerId::InventoryContainer {
                player_id: 0,
                container_item_id: a_bag
            }
        )
        .await
        .is_some()
    );
    let (mut b, _) = join(&server, "dexterous", &["base:dextrous"], false).await;
    let fast = transfer(&mut b, 13, b_bandage, ContainerId::floor(SPAWN))
        .await
        .unwrap();
    // Native inventory transfer modifiers: 2.0x / 0.5x = fourfold difference.
    assert_eq!(slow, 4 * fast);
    assert!(
        transfer(
            &mut b,
            14,
            b_bat,
            ContainerId::InventoryContainer {
                player_id: 0,
                container_item_id: b_bag
            }
        )
        .await
        .is_none()
    );
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let a_bag = barricade_server::world::ItemId(a_bag as u64);
    let b_bag = barricade_server::world::ItemId(b_bag as u64);
    assert_eq!(saved.items_in_container(ContainerKey::Bag(a_bag)).len(), 10);
    assert_eq!(saved.items_in_container(ContainerKey::Bag(b_bag)).len(), 9);
}

async fn forage_xp(server: &TestServer, name: &str, traits: &[&str]) -> f32 {
    let (mut c, id) = join(server, name, traits, false).await;
    send(
        &mut c,
        ForageRequestZonePacket {
            player_slot: 0,
            focus: "None".into(),
        }
        .encode()
        .unwrap(),
    )
    .await;
    let pool =
        ForagePoolPacket::decode(&next_matching(&mut c, FORAGE_POOL, |_| true).await.payload)
            .unwrap();
    let icon = pool.icons.first().expect("fixture has a forage discovery");
    send(
        &mut c,
        PlayerUpdateReliable {
            player_slot: 0,
            pos: WorldPos {
                x: icon.x as f32 + 0.5,
                y: icon.y as f32 + 0.5,
                z: icon.z,
            },
            prediction_type: 0,
            direction: 0.0,
            move_direction: 0.0,
            speed: 1.0,
            distance: 0,
            path: None,
            state_flags: 0x4000,
            variables: vec![],
            disconnected: false,
            hit_vehicle_id: -1,
        }
        .encode()
        .unwrap(),
    )
    .await;
    send(
        &mut c,
        ForageSpotPacket {
            player_slot: 0,
            icon_id: icon.id.clone(),
        }
        .encode()
        .unwrap(),
    )
    .await;
    send(
        &mut c,
        NetTimedActionPacket {
            transaction_id: 33,
            player_ref: 0,
            action: TimedAction::Forage(ForageAction {
                character_id: id.0,
                icon_id: icon.id.clone(),
                item_type: icon.item_type.clone(),
                item_data: Vec::new(),
                target_container: Some(ContainerId::PlayerInventory(id.0)),
            }),
        }
        .encode()
        .unwrap(),
    )
    .await;
    next_matching(&mut c, NET_TIMED_ACTION, |frame| {
        NetTimedActionPacket::decode(&frame.payload)
            .is_ok_and(|p| p.transaction_id == 33 && matches!(p.action, TimedAction::Accept { .. }))
    })
    .await;
    let xp =
        PlayerXpPacket::decode(&next_matching(&mut c, PLAYER_XP, |_| true).await.payload).unwrap();
    next_matching(&mut c, NET_TIMED_ACTION, |frame| {
        NetTimedActionPacket::decode(&frame.payload)
            .is_ok_and(|p| p.transaction_id == 33 && p.action == TimedAction::Done)
    })
    .await;
    xp.perk_xp("PlantScavenging").unwrap()
}

#[tokio::test]
async fn fast_learner_changes_native_foraging_xp() {
    let world = WorldState::default();
    let normal = start(ServerConfig::default(), &world).await;
    let a = forage_xp(&normal, "normal-learner", &[]).await;
    normal.stop().await;
    let fast = start(ServerConfig::default(), &world).await;
    let b = forage_xp(&fast, "fast-learner", &["base:fastlearner"]).await;
    fast.stop().await;
    assert!(a > 0.0);
    assert!(
        (b / a - 1.3).abs() < 0.01,
        "XP snapshots: normal {a}, fast {b}"
    );
}

/// WorldLife counts whole days from 07:00, not midnight. Reconstruct the
/// monotonic game age so the exposure fence remains correct across either wrap.
fn game_hours(clock: GameTimePacket) -> f64 {
    f64::from(clock.nights_survived) * 24.0 + (f64::from(clock.time_of_day) - 7.0).rem_euclid(24.0)
}

async fn clock_on_wire(c: &mut Client) -> f64 {
    let frame = next_matching(c, SYNC_CLOCK, |f| {
        GameTimePacket::decode(&f.payload).is_ok()
    })
    .await;
    game_hours(GameTimePacket::decode(&frame.payload).unwrap())
}

async fn changed_stats(c: &mut Client, id: OnlineId, sample_after: f64) -> PlayerStatsPacket {
    tokio::time::timeout(Duration::from_secs(65), async {
        let mut exposure_completed = false;
        loop {
            let WireEnvelope::Game(frame) = c.receive_app().await else {
                continue;
            };
            // SyncClock is emitted each server second. Both clients must first
            // observe the same game-time fence; stats are accepted only after it.
            if frame.id == SYNC_CLOCK {
                if let Ok(clock) = GameTimePacket::decode(&frame.payload) {
                    exposure_completed |= game_hours(clock) >= sample_after;
                }
            } else if exposure_completed && frame.id == PLAYER_STATS {
                let p = PlayerStatsPacket::decode(&frame.payload).unwrap();
                if p.online_id == id
                    && p.stats[21] > 0.0
                    && p.nutrition[0] < 0.0
                    && p.nutrition[4] < 80.0
                {
                    break p;
                }
            }
        }
    })
    .await
    .expect("authoritative cold rain and nutrition update after shared game-clock exposure")
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn cold_rain_and_caloric_deficit_use_native_clothing_and_weight_stats() {
    let mut world = WorldState::default();
    let (_, _, jacket) = seed_character(&mut world, "warm-character", false);
    let game_dir = std::env::var_os("PZ_GAME_DIR")
        .expect("set PZ_GAME_DIR")
        .into();
    let config = ServerConfig {
        game_dir: Some(game_dir),
        auth_mode: barricade_server::auth::AuthMode::AutoCreate,
        admin_users: vec!["cold-admin".into()],
        // Native DayLength enum 28 is the stock one-minute game day.
        sandbox: [("DayLength".into(), "28".into())].into(),
        ..Default::default()
    };
    let server = start(config, &world).await;
    let (mut naked, a) = join(&server, "cold-admin", &[], true).await;
    let (mut clothed, b) = join(&server, "warm-character", &[], true).await;
    send(
        &mut clothed,
        NetTimedActionPacket {
            transaction_id: 44,
            player_ref: 0,
            action: TimedAction::WearClothing {
                character_id: b.0,
                item_container: ContainerId::PlayerInventory(0),
                item_id: jacket,
            },
        }
        .encode()
        .unwrap(),
    )
    .await;
    next_matching(&mut clothed, NET_TIMED_ACTION, |f| {
        NetTimedActionPacket::decode(&f.payload)
            .is_ok_and(|p| p.transaction_id == 44 && p.action == TimedAction::Done)
    })
    .await;
    let mut climate = ClimateAdminVars::default();
    climate.numbers[3] = (true, 1.0);
    climate.numbers[4] = (true, -8.0);
    climate.numbers[6] = (true, 0.8);
    let mut request = climate.encode().unwrap();
    let mut payload = request.payload.to_vec();
    payload[0] = 6;
    request.payload = payload.into();
    send(&mut naked, request).await;
    // Wait for the authoritative climate override on both connections; never compare
    // old join/periodic stats from before exposure. At the fastest native day length,
    // a resting player needs roughly 35 real seconds to burn through 800 kcal.
    let applied = |frame: &barricade_protocol::GamePacketFrame| {
        ClimateManagerPacket::decode(&frame.payload)
            .is_ok_and(|p| p.variables[3] == 1.0 && p.variables[4] == -8.0 && p.variables[6] == 0.8)
    };
    tokio::join!(
        next_matching(&mut naked, CLIMATE_MANAGER, applied),
        next_matching(&mut clothed, CLIMATE_MANAGER, applied)
    );
    let (cold_clock, warm_clock) =
        tokio::join!(clock_on_wire(&mut naked), clock_on_wire(&mut clothed));
    // At DayLength=28, 17 game hours is at least 42 native seconds of exposure.
    let sample_after = cold_clock.max(warm_clock) + 17.0;
    let (cold, warm) = tokio::join!(
        changed_stats(&mut naked, a, sample_after),
        changed_stats(&mut clothed, b, sample_after)
    );
    assert!(
        cold.stats[18] < warm.stats[18],
        "core temperature without coat {} vs with coat {}",
        cold.stats[18],
        warm.stats[18]
    );
    assert!(
        cold.stats[21] > warm.stats[21],
        "wetness without coat {} vs with coat {}",
        cold.stats[21],
        warm.stats[21]
    );
    server.stop().await;
}
