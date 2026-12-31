use crate::{common::TestDir, udp::SPAWN, wave};
use barricade_core::{ChunkCoord, OnlineId};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{MapObjectSpec, ObjectKey};
use std::time::Duration;

struct Sink;

impl ChunkProvider for Sink {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn house_tile_property(&self, _: &str, key: &str) -> Option<&str> {
        match key {
            "waterPiped" => Some(""),
            "CustomName" => Some("Sink"),
            _ => None,
        }
    }

    fn map_object_at(&self, key: ObjectKey) -> Option<MapObjectSpec> {
        (key.square == SPAWN && key.object_index == 1).then(|| MapObjectSpec {
            class: 0,
            sprite_id: 4001,
            sprite_name: "fixtures_sinks_01_0".into(),
            tree: None,
        })
    }
}

fn treatment(player: i16, part: u8, item: Option<i32>) -> TimedAction {
    TimedAction::Medical(MedicalAction {
        character_id: player,
        patient_id: player,
        patient_slot: 0,
        part,
        treatment: Treatment::Bandage {
            apply: item.is_some(),
        },
        item: item.map(|i| (ContainerId::PlayerInventory(0), i)),
    })
}

// Set up a reproducible wound or shorten the dressing timer in this test's private save.
fn edit_wound(dir: &TestDir, part: u8, edit: impl FnOnce(&mut BodyPartState)) {
    let store = WorldStore::new(&dir.0);
    let world = store.load().unwrap().unwrap().world;
    let profile = world
        .profile(wave::NAME)
        .unwrap()
        .character
        .as_ref()
        .unwrap();
    let mut stats = PlayerStatsPacket::healthy_default(OnlineId(0));
    stats.stats[1] = profile.boredom;
    stats.stats[7] = profile.hunger;
    stats.stats[19] = profile.thirst;
    stats.stats[20] = profile.unhappiness;
    stats.nutrition = [
        profile.calories,
        profile.proteins,
        profile.lipids,
        profile.carbohydrates,
        80.,
    ];
    stats.health_from_food_timer = profile.health_from_food_timer;
    let mut after = CreatePlayerResponse::decode_saved(0, &profile.character_blob, &stats).unwrap();
    after.restore_moodles(&mut stats);
    let mut parts = after.body_state().unwrap();
    edit(&mut parts[usize::from(part)]);
    after.set_body_state(&parts).unwrap();
    let b = after.encode_saved(&stats).unwrap();
    assert_eq!(profile.character_blob.len(), b.len());
    let path = store.snapshot_path();
    let mut db = std::fs::read(&path).unwrap();
    let matches: Vec<_> = db
        .windows(profile.character_blob.len())
        .enumerate()
        .filter(|(_, bytes)| *bytes == profile.character_blob.as_slice())
        .map(|(i, _)| i)
        .collect();
    assert_eq!(matches.len(), 1);
    let start = matches[0];
    db[start..start + b.len()].copy_from_slice(&b);
    let crc = barricade_formats::crc32_ieee(&db[24..]);
    db[20..24].copy_from_slice(&crc.to_be_bytes());
    std::fs::write(path, db).unwrap();
    assert!(store.load().unwrap().is_some());
}

#[tokio::test]
async fn wound_hurts_then_heals_after_bandaging_and_the_dirty_dressing_can_be_washed() {
    let (dir, items) = wave::seed(&["Base.Bandage"]);
    let server = wave::start(ServerConfig::default(), dir, FlatWorldChunkProvider).await;
    let (_owner, _) = wave::join(&server, false, wave::NAME).await;
    let (_, dir) = server.shutdown_and_save().await;
    let part = 2;
    edit_wound(&dir, part, |p| {
        p.scratch_time = 9.;
        p.scratched = true;
        p.bleeding = true;
        p.bleeding_time = 2.;
        p.additional_pain = 24.;
    });
    let server = wave::start(ServerConfig::default(), dir, FlatWorldChunkProvider).await;
    let (mut owner, player) = wave::join(&server, false, wave::NAME).await;
    let stats =
        PlayerStatsPacket::decode(&wave::frame(&mut owner, PLAYER_STATS).await.payload).unwrap();
    assert!(stats.stats[12] > 0.0);
    let untreated =
        PlayerHealthPacket::decode(&wave::frame(&mut owner, PLAYER_HEALTH).await.payload).unwrap();
    assert!(untreated.health[part as usize] < 100.);
    let (time, updates) =
        wave::run_action(&mut owner, 91, treatment(player, part, Some(items[0]))).await;
    assert_eq!(time, 2400);
    assert!(updates.iter().any(|f| f.id == BODY_PART_SYNC));
    let treated =
        PlayerHealthPacket::decode(&wave::frame(&mut owner, PLAYER_HEALTH).await.payload).unwrap();
    let next =
        PlayerHealthPacket::decode(&wave::frame(&mut owner, PLAYER_HEALTH).await.payload).unwrap();
    assert!(next.health[part as usize] > treated.health[part as usize]);
    let (_, dir) = server.shutdown_and_save().await;
    edit_wound(&dir, part, |p| {
        assert!(p.bandaged && p.bleeding_time > 0. && p.additional_pain < 24.);
        p.bandage_life = 0.00001;
    });
    let config = ServerConfig {
        sandbox: [("WaterShutModifier".into(), "30".into())].into(),
        ..Default::default()
    };
    let server = wave::start(config, dir, Sink).await;
    let (mut owner, player) = wave::join(&server, false, wave::NAME).await;
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let p = wave::frame(&mut owner, BODY_PART_SYNC).await;
            if p.payload[2] != part {
                continue;
            }
            let mask = i64::from_be_bytes(p.payload[3..11].try_into().unwrap());
            if mask & 0xfff == 1 << 11 && p.payload[11..15] == 0.0_f32.to_be_bytes() {
                break;
            }
        }
    })
    .await
    .expect("bandage life must reach zero on the wire");
    let (_, updates) = wave::run_action(&mut owner, 92, treatment(player, part, None)).await;
    let added = updates
        .iter()
        .find(|f| f.id == ADD_INVENTORY_ITEM_TO_CONTAINER)
        .unwrap();
    let returned = AddInventoryItemToContainerPacket::decode(&added.payload).unwrap();
    assert_eq!(returned.items.len(), 1);
    let dirty = returned.items[0].item_id;
    let dirty_registry = returned.items[0].registry_id;
    let wash = TimedAction::House(HouseAction {
        character_id: player,
        kind: HouseActionKind::WashDressing {
            sink: HouseTarget {
                square: SPAWN,
                object_index: 1,
            },
            item: HouseItem {
                container: ContainerId::PlayerInventory(0),
                item_id: dirty,
            },
            no_soap: true,
        },
    });
    let (time, updates) = wave::run_action(&mut owner, 93, wash.clone()).await;
    assert_eq!(time, 2000);
    let deleted = updates.iter().find(|f| f.id == SYNC_ITEM_DELETE).unwrap();
    assert_eq!(
        SyncItemDeletePacket::decode(&deleted.payload)
            .unwrap()
            .item_ids,
        [dirty]
    );
    assert!(
        updates
            .iter()
            .any(|f| f.id == ADD_INVENTORY_ITEM_TO_CONTAINER)
    );
    wave::send_action(&mut owner, 94, wash).await;
    assert_eq!(
        wave::action_reply(&mut owner, 94).await,
        TimedAction::Reject
    );
    let (_, dir) = server.shutdown_and_save().await;
    let world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(
        world
            .world_dict()
            .iter()
            .any(|entry| { entry.id == dirty_registry && entry.full_type == "Base.BandageDirty" })
    );
    let names = world
        .profile(wave::NAME)
        .unwrap()
        .inventory_items
        .iter()
        .map(|id| world.get_item(*id).unwrap().full_type.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["Base.Bandage"]);
}

fn visible_bandage(packet: &SyncClothingPacket, player: i16) -> bool {
    packet.player_id == player
        && packet.items.iter().any(|i| {
            i.full_type == "Base.Bandage_LeftLowerArm" && i.body_location == "base:bandage"
        })
}

#[tokio::test]
async fn bandage_model_replicates_to_observer_and_rejoined_owner_and_scratch_clears() {
    let (dir, items) = wave::seed(&["Base.Bandage"]);
    let server = wave::start(ServerConfig::default(), dir, FlatWorldChunkProvider).await;
    let (_client, _) = wave::join(&server, false, wave::NAME).await;
    let (_, dir) = server.shutdown_and_save().await;
    edit_wound(&dir, 2, |p| {
        p.health = 96.;
        p.scratched = true;
        p.scratch_time = 5.;
        p.bleeding = true;
        p.bleeding_time = 2.;
    });
    let server = wave::start(ServerConfig::default(), dir, FlatWorldChunkProvider).await;
    let (mut owner, id) = wave::join(&server, false, wave::NAME).await;
    let (mut observer, _) = wave::join(&server, false, "bandage-observer").await;
    let (_, updates) = wave::run_action(&mut owner, 102, treatment(id, 2, Some(items[0]))).await;
    assert!(updates.iter().any(|f| f.id == BODY_PART_SYNC));
    assert!(
        updates
            .iter()
            .filter(|f| f.id == SYNC_CLOTHING)
            .any(|f| visible_bandage(&SyncClothingPacket::decode(&f.payload).unwrap(), id)),
        "model item is required; medical UI flags alone cannot draw a bandage"
    );
    let other = wave::frame(&mut observer, SYNC_CLOTHING).await;
    assert!(visible_bandage(
        &SyncClothingPacket::decode(&other.payload).unwrap(),
        id
    ));
    let (_, dir) = server.shutdown_and_save().await;
    edit_wound(&dir, 2, |p| {
        assert!(p.bandaged && p.scratch_time > 0.);
        assert!(
            !p.scratched,
            "stock bandaging masks the scratch display flag"
        );
        p.scratch_time = 0.001;
        p.bleeding_time = 0.;
        p.bleeding = false;
    });
    let server = wave::start(
        ServerConfig {
            day_length_seconds: 60,
            ..Default::default()
        },
        dir,
        FlatWorldChunkProvider,
    )
    .await;
    let (mut owner, id) = wave::join(&server, false, wave::NAME).await;
    assert!(
        visible_bandage(owner.joined_clothing.get(&id).unwrap(), id),
        "persisted injury drives login projection"
    );
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let frame = wave::frame(&mut owner, BODY_PART_SYNC).await;
            if frame.payload[2] != 2 {
                continue;
            }
            let mut reader = frame.reader();
            assert_eq!(reader.read_i16_be().unwrap(), id);
            reader.read_u8().unwrap();
            let mask = reader.read_i64_be().unwrap();
            if mask & (1 << 12) != 0 {
                for bit in [2, 3, 6, 8] {
                    if mask & (1 << bit) != 0 {
                        let flag = reader.read_bool().unwrap();
                        if bit == 6 {
                            assert!(!flag);
                        }
                    }
                }
                if mask & (1 << 11) != 0 {
                    reader.read_f32_be().unwrap();
                }
                if reader.read_f32_be().unwrap() == 0. {
                    break;
                }
            }
        }
    })
    .await
    .expect("scratch clears on actual simulation tick");
    let (_, dir) = server.shutdown_and_save().await;
    edit_wound(&dir, 2, |p| {
        assert_eq!(p.scratch_time, 0.);
        assert!(!p.scratched);
    });
}

#[tokio::test]
async fn burpees_award_real_xp_drain_endurance_and_cause_delayed_stiffness() {
    let server = wave::start(
        ServerConfig {
            day_length_seconds: 60,
            ..Default::default()
        },
        TestDir::new(),
        FlatWorldChunkProvider,
    )
    .await;
    let (mut athlete, id) = wave::join(&server, false, "athlete").await;
    let start = TimedAction::Fitness {
        character_id: id,
        action: FitnessAction {
            exercise: FitnessExercise::Burpees,
            minutes: 60,
        },
    };
    wave::send_action(&mut athlete, 110, start).await;
    let TimedAction::Accept { duration_ms } = wave::action_reply(&mut athlete, 110).await else {
        panic!("stock burpees rejected")
    };
    assert!(duration_ms > 0);
    // Fitness is measured by real XP snapshots and replicated stat/body deltas, not an action receipt.
    let updates = wave::finish(
        &mut athlete,
        110,
        Duration::from_millis(duration_ms.try_into().unwrap()),
    )
    .await;
    let xp = updates
        .iter()
        .filter(|f| f.id == PLAYER_XP)
        .map(|f| PlayerXpPacket::decode(&f.payload).unwrap())
        .last()
        .expect("exercise XP snapshot");
    assert_eq!(xp.player_id, id);
    assert!(xp.perk_xp("Fitness").unwrap() > 37_500.);
    assert!(xp.perk_xp("Strength").unwrap() > 37_500.);
    assert!(
        updates
            .iter()
            .filter(|f| f.id == SYNC_PLAYER_FIELDS && f.payload.get(2) == Some(&32))
            .any(|f| SyncFitnessPacket::decode(&f.payload)
                .unwrap()
                .fitness
                .regularity
                .iter()
                .any(|(name, amount)| name == "burpees" && *amount > 0.)),
        "real regularity state advances"
    );
    let depleted = updates
        .iter()
        .filter(|f| f.id == PLAYER_STATS)
        .any(|f| PlayerStatsPacket::decode(&f.payload).unwrap().stats[3] < 1.);
    assert!(depleted, "exercise drains authoritative endurance");
    let stiff = tokio::time::timeout(Duration::from_secs(45), async {
        let mut limbs = std::collections::BTreeSet::new();
        loop {
            let barricade_protocol::WireEnvelope::Game(f) = athlete.receive_app().await else {
                continue;
            };
            if f.id != BODY_PART_SYNC {
                continue;
            }
            let mask = i64::from_be_bytes(f.payload[3..11].try_into().unwrap());
            if mask == (1 << 40) && f32::from_be_bytes(f.payload[11..15].try_into().unwrap()) > 0. {
                limbs.insert(f.payload[2]);
                if limbs.iter().any(|x| (2..=5).contains(x))
                    && limbs.iter().any(|x| (11..=14).contains(x))
                {
                    return limbs;
                }
            }
        }
    })
    .await
    .expect("burpees create delayed arm and leg stiffness");
    assert!(stiff.len() >= 2);
    server.stop().await;
}
