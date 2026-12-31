#![cfg(test)]

mod common;
#[path = "common/scenarios/hotbar.rs"]
mod hotbar;
#[path = "common/udp.rs"]
pub mod udp;

use barricade_core::{ChunkCoord, OnlineId, SquareCoord};
use barricade_formats::{ExtractedDoor, ExtractedLightSwitch, ExtractedStove, ExtractedWindow};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketReader, PacketWriter, packet_id};
use barricade_server::BoundServer;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider, LoadedChunk};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, ItemId, ObjectKey, WorldState};
use std::collections::HashMap;
use std::time::Duration;
use tokio::time::timeout;
use udp::*;

#[tokio::test]
async fn timed_transfer_anti_dupe_and_mid_animation_cancel_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let chest = ContainerKey::WorldContainer {
        square: SPAWN,
        index: u16::from_le_bytes([3, 0]),
    };
    let mut seed = WorldState::default();
    let axe_id = seed.mint_item("Base.Axe", 100, chest).unwrap().0 as i32;
    let book_id = seed.mint_item("Base.Book", 100, chest).unwrap().0 as i32;
    store.save(&seed, "barricade").unwrap();

    let server = TestServer::start_in(
        ServerConfig {
            strict_unknown_packets: true,
            ..ServerConfig::default()
        },
        dir,
    )
    .await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    let chest_cid = ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 3,
        container_index: 0,
    };
    assert_eq!(alice.items(chest_cid.clone()).await.len(), 2);
    assert_eq!(bob.items(chest_cid.clone()).await.len(), 2);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    let inv = ContainerId::PlayerInventory(0);
    let grab_axe = |tx_id| {
        ItemTransactionPacket::Request(ItemTransfer {
            transaction_id: tx_id,
            player_id: 0,
            item_id: axe_id,
            source: chest_cid.clone(),
            destination: inv.clone(),
        })
        .encode()
        .unwrap()
        .encode()
    };

    // 1. Alice starts picking up Base.Axe -> receives Accept with duration_ms > 0 (NOT instant Done!).
    alice.send(&grab_axe(21)).await;
    let accept_frame = alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    let ItemTransactionPacket::Accept { duration_ms, .. } =
        ItemTransactionPacket::decode(&accept_frame.payload).unwrap()
    else {
        panic!("expected Accept");
    };
    assert!(
        duration_ms >= 150,
        "expected realistic positive pickup duration, got {duration_ms}ms"
    );

    // 2. While Alice's timer is running, Bob tries to grab the SAME Axe -> immediate Reject!
    bob.send(&grab_axe(22)).await;
    let bob_reject = bob
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(
        ItemTransactionPacket::decode(&bob_reject.payload).unwrap(),
        ItemTransactionPacket::Reject { transaction_id: 22 }
    );

    // 3. After timer elapses, Alice gets 0x007E + 0x007D + Done (and Bob observes 0x007E + 0x007D).
    let rem = {
        let removal =
            alice.game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER);
        tokio::pin!(removal);
        let earliest = Duration::from_millis((duration_ms as u64).saturating_sub(100));
        assert!(
            timeout(earliest, &mut removal).await.is_err(),
            "early transfer"
        );
        removal.await
    };
    assert_eq!(
        rem,
        bob.game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
            .await
    );
    let add = alice
        .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
        .await;
    assert_eq!(
        add,
        bob.game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await
    );
    let done_frame = alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&done_frame.payload).unwrap(),
        ItemTransactionPacket::Done { .. }
    ));

    // 4. Mid-animation cancel: Alice starts picking up Book, immediately cancels via 0x0078 Reject!
    let grab_book = |tx_id| {
        ItemTransactionPacket::Request(ItemTransfer {
            transaction_id: tx_id,
            player_id: 0,
            item_id: book_id,
            source: chest_cid.clone(),
            destination: inv.clone(),
        })
        .encode()
        .unwrap()
        .encode()
    };
    alice.send(&grab_book(23)).await;
    let book_accept = alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&book_accept.payload).unwrap(),
        ItemTransactionPacket::Accept { duration_ms, .. } if duration_ms >= 150
    ));
    alice
        .send(
            &ItemTransactionPacket::Reject { transaction_id: 23 }
                .encode()
                .unwrap()
                .encode(),
        )
        .await;
    alice.send(&[134, 0, 187]).await;
    alice
        .game_reply_skip_heartbeat(packet_id::SCOREBOARD_UPDATE)
        .await;
    bob.send(&grab_book(24)).await;
    let bob_accept = bob
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&bob_accept.payload).unwrap(),
        ItemTransactionPacket::Accept { .. }
    ));
    bob.game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    bob.game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
        .await;
    let bob_done = bob
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&bob_done.payload).unwrap(),
        ItemTransactionPacket::Done { .. }
    ));

    let (_summary, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(saved.items_in_container(chest).is_empty());
    assert_eq!(
        saved.profile("alice").unwrap().inventory_items,
        [ItemId(axe_id as u64)].into()
    );
    assert_eq!(
        saved.profile("bob").unwrap().inventory_items,
        [ItemId(book_id as u64)].into()
    );
}

struct InteractiveChunk;

impl ChunkProvider for InteractiveChunk {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let wire_bytes = self.get_chunk_wire_bytes(coord)?.into();
        if coord != SPAWN.chunk_coord() {
            return Some(LoadedChunk {
                wire_bytes,
                doors: Vec::new(),
                containers: Vec::new(),
                windows: Vec::new(),
                stoves: Vec::new(),
                light_switches: Vec::new(),
                square_object_counts: HashMap::new(),
                rooms: Vec::new(),
                square_rooms: HashMap::new(),
            });
        }
        let mut counts = HashMap::new();
        counts.insert(SPAWN, 4);
        Some(LoadedChunk {
            wire_bytes,
            doors: vec![
                // 4-part North DoubleDoor at (10692..=10695, 9382, 0)
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10692,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 2,
                    north: true,
                    sprite_name: "double_1".into(),
                    double_door_index: Some(1),
                    garage_door_index: None,
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10693,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 2,
                    north: true,
                    sprite_name: "double_2".into(),
                    double_door_index: Some(2),
                    garage_door_index: None,
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10694,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 2,
                    north: true,
                    sprite_name: "double_3".into(),
                    double_door_index: Some(3),
                    garage_door_index: None,
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10695,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 2,
                    north: true,
                    sprite_name: "double_4".into(),
                    double_door_index: Some(4),
                    garage_door_index: None,
                },
                // 4-part West GarageDoor at (10696, 9381..=9384, 0), segments 3, 2, 2, 1 (north=false -> prev=(0,+1), next=(0,-1))
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10696,
                        y: 9381,
                        z: 0,
                    },
                    obj_index: 3,
                    north: false,
                    sprite_name: "garage_3".into(),
                    double_door_index: None,
                    garage_door_index: Some(3),
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10696,
                        y: 9382,
                        z: 0,
                    },
                    obj_index: 3,
                    north: false,
                    sprite_name: "garage_2a".into(),
                    double_door_index: None,
                    garage_door_index: Some(2),
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10696,
                        y: 9383,
                        z: 0,
                    },
                    obj_index: 3,
                    north: false,
                    sprite_name: "garage_2b".into(),
                    double_door_index: None,
                    garage_door_index: Some(2),
                },
                ExtractedDoor {
                    square: SquareCoord {
                        x: 10696,
                        y: 9384,
                        z: 0,
                    },
                    obj_index: 3,
                    north: false,
                    sprite_name: "garage_1".into(),
                    double_door_index: None,
                    garage_door_index: Some(1),
                },
            ],
            containers: Vec::new(),
            windows: vec![ExtractedWindow {
                square: SquareCoord {
                    x: 10694,
                    y: 9383,
                    z: 0,
                },
                obj_index: 2,
                north: false,
                perma_locked: false,
                sprite_name: "fixtures_windows_01_0".into(),
            }],
            stoves: vec![ExtractedStove {
                square: SquareCoord {
                    x: 10695,
                    y: 9384,
                    z: 0,
                },
                obj_index: 2,
                container_type: Some("stove".into()),
                sprite_name: "appliances_cooking_01_12".into(),
            }],
            light_switches: vec![ExtractedLightSwitch {
                square: SquareCoord {
                    x: 10694,
                    y: 9384,
                    z: 0,
                },
                obj_index: 3,
                light_room: true,
                room_id: 40,
                sprite_name: "lighting_indoor_01_1".into(),
            }],
            square_object_counts: counts,
            rooms: Vec::new(),
            square_rooms: HashMap::new(),
        })
    }
}

#[tokio::test]
async fn interactive_appliances_equip_wear_eat_and_visual_climb_relays_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut seed = WorldState::default();
    let spawn_pos = barricade_core::WorldPos {
        x: 10695.5,
        y: 9383.5,
        z: 0,
    };
    assert!(seed.spawn_player(
        OnlineId(0),
        barricade_core::PeerId(1),
        "alice".into(),
        spawn_pos
    ));
    let axe_id = seed
        .mint_item("Base.Axe", 100, ContainerKey::PlayerInventory(OnlineId(0)))
        .unwrap()
        .0 as i32;
    let hat_id = seed
        .mint_item(
            "Base.Hat_GolfHat",
            100,
            ContainerKey::PlayerInventory(OnlineId(0)),
        )
        .unwrap()
        .0 as i32;
    let apple_id = seed
        .mint_item(
            "Base.Apple",
            100,
            ContainerKey::PlayerInventory(OnlineId(0)),
        )
        .unwrap()
        .0 as i32;
    seed.despawn_player(OnlineId(0));
    store.save(&seed, "barricade").unwrap();

    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    assert_eq!(alice.items(ContainerId::PlayerInventory(a)).await.len(), 3);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    let stove_sq = SquareCoord {
        x: 10695,
        y: 9384,
        z: 0,
    };
    let light_sq = SquareCoord {
        x: 10694,
        y: 9384,
        z: 0,
    };
    let win_sq = SquareCoord {
        x: 10694,
        y: 9383,
        z: 0,
    };

    // 1. Toggle IsoStove (0x007A -> Accept(20) -> 0x00C5 class 16 (24B) -> Done)
    let toggle_stove = NetTimedActionPacket {
        transaction_id: 1,
        player_ref: 0,
        action: TimedAction::ToggleStove {
            character_id: a,
            square: stove_sq,
            object_index: 2,
        },
    };
    alice.send(&toggle_stove.encode().unwrap().encode()).await;
    assert_eq!(
        NetTimedActionPacket::decode(
            &alice
                .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
                .await
                .payload
        )
        .unwrap()
        .action,
        TimedAction::Accept { duration_ms: 20 }
    );
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(f.payload.len(), 24);
        assert!(matches!(
            SyncIsoObject::decode(&f.payload).unwrap(),
            SyncIsoObject::Stove {
                square,
                object_index: 2,
                activated: true,
                ..
            } if square == stove_sq
        ));
    }
    assert_eq!(
        NetTimedActionPacket::decode(
            &alice
                .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
                .await
                .payload
        )
        .unwrap()
        .action,
        TimedAction::Done
    );

    // 2. Toggle IsoLightSwitch (0x007A -> Accept(20) -> 0x00C5 class 29 (16B) -> Done)
    let toggle_light = NetTimedActionPacket {
        transaction_id: 2,
        player_ref: 0,
        action: TimedAction::ToggleLight {
            character_id: a,
            square: light_sq,
            object_index: 3,
        },
    };
    alice.send(&toggle_light.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(f.payload.len(), 16);
        assert_eq!(
            SyncIsoObject::decode(&f.payload).unwrap(),
            SyncIsoObject::LightSwitch {
                square: light_sq,
                object_index: 3,
                activated: true,
            }
        );
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 3. Toggle IsoWindow (0x007A -> Accept(20) -> 0x00C5 class 26 (25B) -> Done)
    let toggle_win = NetTimedActionPacket {
        transaction_id: 3,
        player_ref: 0,
        action: TimedAction::OpenCloseWindow {
            character_id: a,
            square: win_sq,
            object_index: 2,
        },
    };
    alice.send(&toggle_win.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(f.payload.len(), 25);
        assert!(matches!(
            SyncIsoObject::decode(&f.payload).unwrap(),
            SyncIsoObject::Window {
                square,
                object_index: 2,
                open: true,
                ..
            } if square == win_sq
        ));
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 4. Equip weapon (ISEquipWeaponAction -> Accept -> 0x0013 EquipSync to alice & bob -> Done)
    let equip_act = NetTimedActionPacket {
        transaction_id: 4,
        player_ref: 0,
        action: TimedAction::EquipWeapon {
            character_id: a,
            item_container: ContainerId::PlayerInventory(0),
            item_id: axe_id,
            max_time_init: Some(15),
            primary: true,
            two_hands: true,
            always_turn_on: false,
        },
    };
    alice.send(&equip_act.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let eq = client.game_reply_skip_heartbeat(packet_id::EQUIP).await;
        let decoded = EquipSync::decode(&eq.payload).unwrap();
        assert_eq!(decoded.online_id, OnlineId(a));
        assert!(matches!(decoded.primary, HandStatus::Item { .. }));
        assert_eq!(decoded.secondary, HandStatus::SameAsPrimary);
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 5. Wear clothing (ISWearClothing -> Accept -> 0x0011 SyncClothing to alice & bob -> Done)
    let wear_act = NetTimedActionPacket {
        transaction_id: 5,
        player_ref: 0,
        action: TimedAction::WearClothing {
            character_id: a,
            item_container: ContainerId::PlayerInventory(0),
            item_id: hat_id,
        },
    };
    alice.send(&wear_act.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let cloth = client
            .game_reply_skip_heartbeat(packet_id::SYNC_CLOTHING)
            .await;
        let decoded = SyncClothingPacket::decode(&cloth.payload).unwrap();
        assert_eq!(decoded.player_id, a);
        assert_eq!(decoded.items.len(), 3);
        assert!(
            decoded
                .items
                .iter()
                .any(|i| i.item_id == hat_id && i.body_location == "base:hat")
        );
        for (slot, kind) in [
            ("base:belt", "Base.Belt2"),
            ("base:pants", "Base.Trousers_Denim"),
        ] {
            assert!(
                decoded
                    .items
                    .iter()
                    .any(|i| i.body_location == slot && i.full_type == kind)
            );
        }
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 6a. Eat partial food (50% of Base.Apple -> 0x0088 ItemStats + 0x00A8 PlayerStats + Done)
    let eat_half = NetTimedActionPacket {
        transaction_id: 6,
        player_ref: 0,
        action: TimedAction::EatFood {
            character_id: a,
            item_container: ContainerId::PlayerInventory(0),
            item_id: apple_id,
            percentage: 0.5,
        },
    };
    alice.send(&eat_half.encode().unwrap().encode()).await;
    let eat_acc = alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    assert_eq!(
        NetTimedActionPacket::decode(&eat_acc.payload)
            .unwrap()
            .action,
        TimedAction::Accept { duration_ms: 4_640 }
    );
    let item_stats_frame = alice.game_reply_skip_heartbeat(packet_id::ITEM_STATS).await;
    let item_stats = ItemStatsPacket::decode(&item_stats_frame.payload).unwrap();
    assert_eq!(item_stats.item_id, apple_id);
    assert!(item_stats.food.is_some());
    assert!((item_stats.used_delta - 0.5).abs() < 0.01);
    let pstats_frame = alice
        .game_reply_skip_heartbeat(packet_id::PLAYER_STATS)
        .await;
    assert_eq!(pstats_frame.payload.len(), PlayerStatsPacket::PAYLOAD_LEN);
    let pstats1 = PlayerStatsPacket::decode(&pstats_frame.payload).unwrap();
    assert_eq!(pstats1.online_id, OnlineId(a));
    assert_eq!(pstats1.stats[7], 0.0);
    assert!(pstats1.nutrition[0] > 1600.0, "eating must add calories");
    assert!(
        pstats1.health_from_food_timer > 0.0,
        "eating when hunger drops low must set positive healthFromFoodTimer for Well Fed"
    );
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // Keep bob's RakNet session active while alice finishes a second 4.64 s meal.
    bob.send(&[134, 0, 187]).await;
    bob.game_reply_skip_heartbeat(packet_id::SCOREBOARD_UPDATE)
        .await;

    // 6b. Eat remaining 50% -> 0x0080 SyncItemDelete + 0x00A8 PlayerStats + Done
    let eat_rest = NetTimedActionPacket {
        transaction_id: 7,
        player_ref: 0,
        action: TimedAction::EatFood {
            character_id: a,
            item_container: ContainerId::PlayerInventory(0),
            item_id: apple_id,
            percentage: 0.5,
        },
    };
    alice.send(&eat_rest.encode().unwrap().encode()).await;
    let eat_rest_acc = alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    assert_eq!(
        NetTimedActionPacket::decode(&eat_rest_acc.payload)
            .unwrap()
            .action,
        TimedAction::Accept { duration_ms: 4_640 }
    );
    let del_frame = alice
        .game_reply_skip_heartbeat(packet_id::SYNC_ITEM_DELETE)
        .await;
    let del = SyncItemDeletePacket::decode(&del_frame.payload).unwrap();
    assert_eq!(del.item_ids, vec![apple_id]);
    let pstats2_frame = alice
        .game_reply_skip_heartbeat(packet_id::PLAYER_STATS)
        .await;
    assert_eq!(pstats2_frame.payload.len(), PlayerStatsPacket::PAYLOAD_LEN);
    let pstats2 = PlayerStatsPacket::decode(&pstats2_frame.payload).unwrap();
    assert_eq!(pstats2.stats[7], 0.0);
    assert!(
        pstats2.health_from_food_timer > pstats1.health_from_food_timer,
        "finishing food must extend healthFromFoodTimer"
    );
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 7. Validated relays: 0x0010 HumanVisual + 0x0057 ClimbThroughWindowState
    let hv = HumanVisualPacket {
        player_id: 0,
        visual: HumanVisual::default(),
    };
    alice.send(&hv.encode().unwrap().encode()).await;
    let relayed_hv = HumanVisualPacket::decode(
        &bob.game_reply_skip_heartbeat(packet_id::HUMAN_VISUAL)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(relayed_hv.player_id, a);

    let climb = StatePacket {
        x: 10694.5,
        y: 9383.5,
        z: 0.0,
        char_online_id: a,
        char_kind: 1,
        state_class: "zombie.ai.states.ClimbThroughWindowState".to_owned(),
        is_sub_state: false,
        params_raw: vec![0, 0, 0, 0].into(),
        events: Vec::new(),
        stage: 0,
    };
    alice.send(&climb.encode().unwrap().encode()).await;
    let relayed_climb = StatePacket::decode(
        &bob.game_reply_skip_heartbeat(packet_id::STATE)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(relayed_climb.char_online_id, a);
    assert!(relayed_climb.is_climb_or_vault_state());

    let (_, dir) = server.shutdown_and_save().await;
    let world = store.load().unwrap().unwrap().world;
    let stove_state = world
        .stove_state(ObjectKey {
            square: stove_sq,
            object_index: 2,
        })
        .unwrap();
    assert!(stove_state.activated);
    assert_eq!(stove_state.max_temperature, 200.0);
    let saved = world.profile("alice").unwrap().character.as_ref().unwrap();
    assert_eq!(saved.calories, pstats2.nutrition[0]);
    assert!(
        saved.health_from_food_timer > 0.0
            && saved.health_from_food_timer <= pstats2.health_from_food_timer
    );
    assert_eq!(saved.worn_items["base:hat"].0, ItemId(hat_id as u64));
    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let restarted = TestServer::launch(bound, dir);
    let mut returning = restarted.connect().await;
    let id = returning.enter_world("alice", 10695.5, 1).await;
    assert_eq!(
        returning
            .items(ContainerId::PlayerInventory(id))
            .await
            .len(),
        2
    );
    assert_eq!(saved.primary_hand, Some(ItemId(axe_id as u64)));
    assert_eq!(saved.secondary_hand, saved.primary_hand);
    let frame = returning.game_reply(packet_id::EQUIP).await;
    let equip = EquipSync::decode(&frame.payload).unwrap();
    assert_eq!(equip.online_id, OnlineId(id));
    assert_eq!(equip.secondary, HandStatus::SameAsPrimary);
    // Returning PLAYER_CONNECT intentionally omits partial 0x0011 SyncClothing so starter clothing
    // restored from character_blob is not stripped; chunk object syncs follow directly.
    let stove = returning.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(
        matches!(SyncIsoObject::decode(&stove.payload).unwrap(), SyncIsoObject::Stove { square, activated: true, .. } if square == stove_sq)
    );
    let light = returning.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(
        matches!(SyncIsoObject::decode(&light.payload).unwrap(), SyncIsoObject::LightSwitch { square, activated: true, .. } if square == light_sq)
    );
    let window = returning.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(
        matches!(SyncIsoObject::decode(&window.payload).unwrap(), SyncIsoObject::Window { square, open: true, .. } if square == win_sq)
    );
    restarted.stop().await;
}

#[tokio::test]
async fn ground_world_items_0081_drop_and_0084_world_object_sentinel_pickup_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut seed = WorldState::default();
    let spawn_pos = barricade_core::WorldPos {
        x: 10695.5,
        y: 9383.5,
        z: 0,
    };
    assert!(seed.spawn_player(
        OnlineId(0),
        barricade_core::PeerId(1),
        "alice".into(),
        spawn_pos
    ));
    let axe_id = seed
        .mint_item("Base.Axe", 100, ContainerKey::PlayerInventory(OnlineId(0)))
        .unwrap()
        .0 as i32;
    seed.despawn_player(OnlineId(0));
    store.save(&seed, "barricade").unwrap();

    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    assert_eq!(alice.items(ContainerId::PlayerInventory(a)).await.len(), 1);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // Drop via 0x09 Floor -> both receive 0x0081 AddItemToMap with exact square base object_index (4).
    let drop_req = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 30,
        player_id: 0,
        item_id: axe_id,
        source: ContainerId::PlayerInventory(0),
        destination: ContainerId::floor(SPAWN),
    });
    alice.send(&drop_req.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    alice
        .game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    bob.game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    let map_a = AddItemToMapPacket::decode(
        &alice
            .game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
            .await
            .payload,
    )
    .unwrap();
    let map_b = AddItemToMapPacket::decode(
        &bob.game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(map_a, map_b);
    assert_eq!(map_a.square, SPAWN);
    assert_eq!(map_a.object_index, 4);
    assert_eq!(map_a.item_id(), Some(axe_id));
    alice
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;

    // Bob picks up via 0x02 WorldObject with sentinel item_id = -1!
    let pickup_req = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 31,
        player_id: 0,
        item_id: -1,
        source: ContainerId::WorldObject {
            square: SPAWN,
            world_item_id: axe_id,
        },
        destination: ContainerId::PlayerInventory(0),
    });
    bob.send(&pickup_req.encode().unwrap().encode()).await;
    bob.game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    let rem_a = RemoveItemFromSquarePacket::decode(
        &alice
            .game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
            .await
            .payload,
    )
    .unwrap();
    let rem_b = RemoveItemFromSquarePacket::decode(
        &bob.game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(rem_a, rem_b);
    assert_eq!(rem_a.square, SPAWN);
    assert_eq!(rem_a.object_index, 4);
    let bob_added = bob.items(ContainerId::PlayerInventory(b)).await;
    assert_eq!(bob_added.len(), 1);
    assert_eq!(bob_added[0].item_id, axe_id);
    let bob_done = bob
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert!(matches!(
        ItemTransactionPacket::decode(&bob_done.payload).unwrap(),
        ItemTransactionPacket::Done { .. }
    ));

    let (_summary, _dir) = server.shutdown_and_save().await;
}

#[tokio::test]
async fn double_door_4part_and_garage_door_npart_00c5_sync_over_udp() {
    let dir = common::TestDir::new();
    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // 1. Toggle 4-part North DoubleDoor via inner segment 2 (10693, 9382, 0) -> syncs hinge 1 (10692, 9382, 0) with 28B!
    let dd_act = NetTimedActionPacket {
        transaction_id: 40,
        player_ref: 0,
        action: TimedAction::OpenCloseDoor {
            character_id: a,
            square: SquareCoord {
                x: 10693,
                y: 9382,
                z: 0,
            },
            object_index: 2,
        },
    };
    alice.send(&dd_act.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(
            f.payload.len(),
            28,
            "DoubleDoor 0x00C5 must be 28B (hasParts=0)"
        );
        let door = SyncIsoObjectPacket::decode(&f.payload).unwrap();
        assert_eq!(
            door.square,
            SquareCoord {
                x: 10692,
                y: 9382,
                z: 0
            }
        );
        assert_eq!(door.object_index, 2);
        assert!(door.is_open);
        assert_eq!(door.last_player_online_id, a);
        assert!(door.parts.is_empty());
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    // 2. Toggle 4-part West GarageDoor via segment (10696, 9382, 0) -> syncs with hasParts=1 and 4 NetObjects (77B)!
    let gd_act = NetTimedActionPacket {
        transaction_id: 41,
        player_ref: 0,
        action: TimedAction::OpenCloseDoor {
            character_id: a,
            square: SquareCoord {
                x: 10696,
                y: 9382,
                z: 0,
            },
            object_index: 3,
        },
    };
    alice.send(&gd_act.encode().unwrap().encode()).await;
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(
            f.payload.len(),
            77,
            "4-part GarageDoor 0x00C5 must be 77B (29 + 4*12)"
        );
        let door = SyncIsoObjectPacket::decode(&f.payload).unwrap();
        assert_eq!(
            door.square,
            SquareCoord {
                x: 10696,
                y: 9382,
                z: 0
            }
        );
        assert!(door.is_open);
        assert_eq!(door.last_player_online_id, a);
        assert_eq!(door.parts.len(), 4);
    }
    alice
        .game_reply_skip_heartbeat(packet_id::NET_TIMED_ACTION)
        .await;

    let (_summary, _dir) = server.shutdown_and_save().await;
}

#[tokio::test]
async fn sync_iso_object_stove_dial_and_window_smash_broken_glass_over_udp() {
    let dir = common::TestDir::new();
    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InteractiveChunk);
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 1),
        bob.enter_world("bob", 10695.5, 1)
    );
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    let stove_sq = SquareCoord {
        x: 10695,
        y: 9384,
        z: 0,
    };
    let light_sq = SquareCoord {
        x: 10694,
        y: 9384,
        z: 0,
    };
    let win_sq = SquareCoord {
        x: 10694,
        y: 9383,
        z: 0,
    };

    // 1. ISOvenUI:ChangeKnob sync (the OK button uses ClientCommand).
    let stove_dial = SyncIsoObject::Stove {
        square: stove_sq,
        object_index: 2,
        activated: true,
        seconds_timer: -15,
        max_temperature: 999.0,
    };
    alice.send(&stove_dial.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(f.payload.len(), 24);
        assert_eq!(
            SyncIsoObject::decode(&f.payload).unwrap(),
            SyncIsoObject::Stove {
                square: stove_sq,
                object_index: 2,
                activated: true,
                seconds_timer: 0,
                max_temperature: 500.0,
            }
        );
    }

    // 2. Inbound C->S 0x00C5 IsoLightSwitch & IsoWindow rebroadcast to chunk subscribers.
    let light_sync = SyncIsoObject::LightSwitch {
        square: light_sq,
        object_index: 3,
        activated: true,
    };
    alice.send(&light_sync.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(SyncIsoObject::decode(&f.payload).unwrap(), light_sync);
    }

    let win_open = SyncIsoObject::Window {
        square: win_sq,
        object_index: 2,
        open: true,
        destroyed: false,
        locked: false,
        perma_locked: false,
        glass_removed: false,
        health: 50,
    };
    alice.send(&win_open.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(SyncIsoObject::decode(&f.payload).unwrap(), win_open);
    }

    // 3. Smash window (0x0059 action=0) -> broadcasts 0x00C5 (destroyed=true) + 0x0089 AddBrokenGlass.
    let smash = SmashWindowPacket {
        square: win_sq,
        object_index: 2,
        action: SMASH_WINDOW_ACTION_SMASH,
    };
    alice.send(&smash.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let win_f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(
            SyncIsoObject::decode(&win_f.payload).unwrap(),
            SyncIsoObject::Window {
                square: win_sq,
                object_index: 2,
                open: false,
                destroyed: true,
                locked: false,
                perma_locked: false,
                glass_removed: false,
                health: 0,
            }
        );
        let glass_f = client
            .game_reply_skip_heartbeat(packet_id::ADD_BROKEN_GLASS)
            .await;
        assert_eq!(glass_f.payload.len(), AddBrokenGlassPacket::PAYLOAD_LEN);
        assert_eq!(
            AddBrokenGlassPacket::decode(&glass_f.payload).unwrap(),
            AddBrokenGlassPacket { square: win_sq }
        );
        let sound = client
            .game_reply_skip_heartbeat(packet_id::WORLD_SOUND)
            .await;
        let sound = WorldSoundPacket::decode(&sound.payload).unwrap();
        assert_eq!((sound.square, sound.radius, sound.volume), (win_sq, 10, 20));
        assert_eq!((sound.zombie_ignore_dist, sound.stress_mod), (4.0, 15.0));
        assert_eq!(sound.source, CharacterId::Unknown);
        assert!(sound.stress_humans && sound.stress_zombies && !sound.repeating);
    }

    // 4. Remove broken glass (0x0059 action=1) -> broadcasts 0x00C5 (destroyed=true, glass_removed=true).
    let remove_glass = SmashWindowPacket {
        square: win_sq,
        object_index: 2,
        action: SMASH_WINDOW_ACTION_REMOVE_GLASS,
    };
    alice.send(&remove_glass.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let win_f = client
            .game_reply_skip_heartbeat(packet_id::SYNC_ISO_OBJECT)
            .await;
        assert_eq!(
            SyncIsoObject::decode(&win_f.payload).unwrap(),
            SyncIsoObject::Window {
                square: win_sq,
                object_index: 2,
                open: false,
                destroyed: true,
                locked: false,
                perma_locked: false,
                glass_removed: true,
                health: 0,
            }
        );
    }

    // 5. Direct C->S 0x0089 AddBrokenGlass on adjacent tile broadcasts to chunk subscribers.
    let adj_sq = SquareCoord {
        x: 10693,
        y: 9383,
        z: 0,
    };
    let adj_glass = AddBrokenGlassPacket { square: adj_sq };
    alice.send(&adj_glass.encode().unwrap().encode()).await;
    for client in [&mut alice, &mut bob] {
        let glass_f = client
            .game_reply_skip_heartbeat(packet_id::ADD_BROKEN_GLASS)
            .await;
        assert_eq!(
            AddBrokenGlassPacket::decode(&glass_f.payload).unwrap(),
            adj_glass
        );
    }

    let (_summary, _dir) = server.shutdown_and_save().await;
}
