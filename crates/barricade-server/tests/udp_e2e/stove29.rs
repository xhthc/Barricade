use crate::{common::TestDir, udp::SPAWN, wave};
use barricade_core::ChunkCoord;
use barricade_formats::{ExtractedContainer, ExtractedStove};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider, LoadedChunk};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, ObjectKey, WorldState};
use std::time::Duration;

struct Kitchen(&'static str);
impl ChunkProvider for Kitchen {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }
    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let mut chunk = FlatWorldChunkProvider.load_chunk(coord)?;
        if coord == SPAWN.chunk_coord() {
            chunk.square_object_counts.insert(SPAWN, 3);
            chunk.stoves.push(ExtractedStove {
                square: SPAWN,
                obj_index: 2,
                container_type: Some(self.0.into()),
                sprite_name: "appliances_cooking_01_12".into(),
            });
            chunk.containers.push(ExtractedContainer {
                square: SPAWN,
                obj_index: 2,
                index: 0,
                container_type: self.0.into(),
                sprite_name: "appliances_cooking_01_12".into(),
            });
        }
        Some(chunk)
    }

    fn map_object_at(&self, key: ObjectKey) -> Option<barricade_server::world::MapObjectSpec> {
        (key.square == SPAWN && key.object_index == 1).then(|| {
            barricade_server::world::MapObjectSpec {
                class: 0,
                sprite_id: 4001,
                sprite_name: "fixtures_sinks_01_0".into(),
                tree: None,
            }
        })
    }

    fn house_tile_property(&self, sprite: &str, key: &str) -> Option<&str> {
        match (sprite, key) {
            ("fixtures_sinks_01_0", "waterPiped") => Some(""),
            ("fixtures_sinks_01_0", "CustomName") => Some("Sink"),
            _ => None,
        }
    }
}

fn toggle(timer: i32) -> Vec<u8> {
    let mut w = barricade_protocol::PacketWriter::new();
    w.write_bytes(&[0x86, 0, 0xc6, 0]);
    w.write_pz_string_i16("stove").unwrap();
    w.write_pz_string_i16("setOvenParamsAndToggle").unwrap();
    w.write_bool(true);
    w.write_i32_be(5);
    for (name, value) in [
        ("x", f64::from(SPAWN.x)),
        ("y", f64::from(SPAWN.y)),
        ("z", 0.),
        ("timer", f64::from(timer)),
        ("maxTemperature", 200.),
    ] {
        w.write_u8(0);
        w.write_pz_string_i16(name).unwrap();
        w.write_u8(1);
        w.write_f64_be(value);
    }
    w.finish().to_vec()
}
fn config(native: bool) -> ServerConfig {
    ServerConfig {
        game_dir: native.then(wave::game),
        day_length_seconds: 60,
        sandbox: [
            ("DayLength".into(), "28".into()),
            ("ElecShutModifier".into(), "365".into()),
        ]
        .into(),
        ..Default::default()
    }
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn active_oven_heats_raw_meat_through_cooked_to_burnt_and_saves_it() {
    let dir = TestDir::new();
    let mut w = WorldState::default();
    let id = w
        .mint_item(
            "Base.MincedMeat",
            10,
            ContainerKey::WorldContainer {
                square: SPAWN,
                index: 2,
            },
        )
        .unwrap();
    WorldStore::new(&dir.0).save(&w, "barricade").unwrap();
    let server = wave::start(config(true), dir, Kitchen("stove")).await;
    let (mut owner, _) = wave::join(&server, true, "cook").await;
    owner.send(&toggle(0)).await;
    let mut cooked = false;
    let mut last_time = 0.0;
    let mut peak = 0.0_f32;
    tokio::time::timeout(Duration::from_secs(95), async {
        loop {
            let frame = wave::frame(&mut owner, ITEM_STATS).await;
            let (item, t) = ItemStatsPacket::decode_with_thermal(&frame.payload).unwrap();
            if item.item_id != id.0 as i32 {
                continue;
            }
            assert_eq!(item.uses, 40);
            assert_eq!(item.used_delta, 0.4);
            // Object container (14), item fields (16), fluid flag, heat and food flag (6).
            let mut food = barricade_protocol::PacketReader::new(&frame.payload[36..]);
            let mask = food.read_u32_be().unwrap();
            assert_eq!(mask & 0x60, 0x60);
            if mask & 0x10 != 0 {
                assert_eq!(food.read_f32_be().unwrap(), t.cooking_time);
            }
            assert_eq!(food.read_f32_be().unwrap(), 50.);
            assert_eq!(food.read_f32_be().unwrap(), 70.);
            assert_eq!(
                item.container,
                ContainerId::ObjectContainer {
                    square: SPAWN,
                    object_index: 2,
                    container_index: 0
                }
            );
            assert!(t.cooking_time >= last_time);
            peak = peak.max(t.heat);
            last_time = t.cooking_time;
            if t.cooked {
                assert!(!t.burnt && t.cooking_time > 50.);
                cooked = true;
            }
            if t.burnt {
                assert!(cooked && !t.cooked && t.cooking_time > 70.);
                break;
            }
        }
    })
    .await
    .expect("oven should transmit cooked then burnt on 0x0088");
    assert!(peak > 1.6);
    let (_, dir) = server.shutdown_and_save().await;
    let w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let saved = w.food_thermal(id);
    assert!(saved.burnt && !saved.cooked && saved.cooking_time >= last_time);
    eprintln!("cooked then burnt; heat={peak}, cookingTime={last_time}");
    let restart = wave::start(config(true), dir, Kitchen("stove")).await;
    let (mut other, _) = wave::join(&restart, true, "observer").await;
    other
        .request_items(ContainerId::ObjectContainer {
            square: SPAWN,
            object_index: 2,
            container_index: 0,
        })
        .await;
    let item = AddInventoryItemToContainerPacket::decode(
        &wave::frame(&mut other, ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await
            .payload,
    )
    .unwrap();
    assert!(item.items.iter().any(|i| i.item_id == id.0 as i32));
    restart.stop().await;
}

#[tokio::test]
async fn microwave_timer_expires_and_persists_power_off() {
    let server = wave::start(config(false), TestDir::new(), Kitchen("microwave")).await;
    let (mut c, _) = wave::join(&server, false, "cook").await;
    c.send(&toggle(2)).await;
    let oven = |bytes: &[u8]| match SyncIsoObject::decode(bytes).unwrap() {
        SyncIsoObject::Stove {
            activated,
            seconds_timer,
            ..
        } => (activated, seconds_timer),
        other => panic!("expected stove, got {other:?}"),
    };
    assert_eq!(
        oven(&wave::frame(&mut c, SYNC_ISO_OBJECT).await.payload),
        (true, 2)
    );
    assert_eq!(
        oven(&wave::frame(&mut c, SYNC_ISO_OBJECT).await.payload),
        (false, 0)
    );
    let (_, dir) = server.shutdown_and_save().await;
    let w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(
        !w.stove_state(ObjectKey {
            square: SPAWN,
            object_index: 2
        })
        .unwrap()
        .activated
    );
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn disinfect_bandage_uses_hot_water_in_a_nearby_oven() {
    let (dir, ids) = wave::seed(&["Base.Bandage", "Base.BottleCrafted"]);
    let server = wave::start(config(true), dir, Kitchen("stove")).await;
    let (mut owner, player) = wave::join(&server, true, wave::NAME).await;
    wave::frame(&mut owner, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let inv = ContainerId::PlayerInventory(player);
    let oven = ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 2,
        container_index: 0,
    };
    let (_, fill) = wave::run_action(
        &mut owner,
        1,
        TimedAction::House(HouseAction {
            character_id: player,
            kind: HouseActionKind::TakeWater {
                target: HouseTarget {
                    square: SPAWN,
                    object_index: 1,
                },
                item: Some(HouseItem {
                    container: inv.clone(),
                    item_id: ids[1],
                }),
                water_tainted: None,
            },
        }),
    )
    .await;
    assert!(fill.iter().filter(|f| f.id == ITEM_STATS).any(|f| {
        WaterItemStatsPacket::decode(&f.payload)
            .is_ok_and(|p| p.stats.item_id == ids[1] && p.fluid.amount == 1.)
    }));
    let mut recipe = super::inventory(player, "DisinfectBandage", ids.clone());
    wave::send_action(&mut owner, 2, TimedAction::Handcraft(recipe.clone())).await;
    assert_eq!(
        wave::action_reply(&mut owner, 2).await,
        TimedAction::Reject,
        "cold water must not disinfect"
    );
    owner
        .send(
            &ItemTransactionPacket::Request(ItemTransfer {
                transaction_id: 3,
                player_id: 0,
                item_id: ids[1],
                source: inv,
                destination: oven.clone(),
            })
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    assert_eq!(
        &wave::frame(&mut owner, ITEM_TRANSACTION).await.payload[..2],
        &[3, 2]
    );
    assert_eq!(
        &wave::frame(&mut owner, ITEM_TRANSACTION).await.payload[..2],
        &[3, 3]
    );
    owner.send(&toggle(0)).await;
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let frame = wave::frame(&mut owner, ITEM_STATS).await;
            if WaterItemStatsPacket::decode(&frame.payload).is_ok_and(|p| {
                p.stats.container == oven && p.stats.item_id == ids[1] && p.stats.heat > 1.6
            }) {
                break;
            }
        }
    })
    .await
    .expect("server should heat the filled vessel");
    recipe.containers.push(oven.clone());
    recipe.items[1].0 = oven.clone();
    let (ms, effects) =
        wave::run_action(&mut owner, 4, TimedAction::Handcraft(recipe.clone())).await;
    assert_eq!(ms, 10_000);
    assert!(effects.iter().filter(|f| f.id == ITEM_STATS).any(|f| {
        WaterItemStatsPacket::decode(&f.payload).is_ok_and(|p| {
            p.stats.container == oven && p.stats.item_id == ids[1] && p.fluid.amount == 0.5
        })
    }));
    wave::send_action(&mut owner, 5, TimedAction::Handcraft(recipe)).await;
    assert_eq!(wave::action_reply(&mut owner, 5).await, TimedAction::Reject);
    let (_, dir) = server.shutdown_and_save().await;
    let w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let profile = w.profile(wave::NAME).unwrap();
    let owned: Vec<_> = profile
        .inventory_items
        .iter()
        .map(|id| w.get_item(*id).unwrap().full_type.as_str())
        .collect();
    assert_eq!(owned, ["Base.AlcoholBandage"]);
    assert_eq!(
        w.get_item(barricade_server::world::ItemId(ids[1] as u64))
            .unwrap()
            .location,
        ContainerKey::WorldContainer {
            square: SPAWN,
            index: 2
        }
    );
}
