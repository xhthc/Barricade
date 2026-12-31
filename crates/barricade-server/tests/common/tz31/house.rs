use crate::common::TestDir;
use crate::{udp, wave};
use barricade_core::{ChunkCoord, SquareCoord};
use barricade_formats::{ExtractedDoor, ExtractedWindow, loot::mix64};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider, LoadedChunk};
use barricade_server::config::{DEFAULT_WORLD_SEED, ServerConfig};
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, DoorKey, MapObjectSpec, ObjectKey, WorldState};

const HOME: SquareCoord = udp::SPAWN;
const NEXT: SquareCoord = SquareCoord {
    x: 10693,
    y: 9380,
    z: 0,
};
const GLASS: SquareCoord = SquareCoord {
    x: 10694,
    y: 9380,
    z: 0,
};
const CURTAIN: SquareCoord = SquareCoord {
    x: 10694,
    y: 9383,
    z: 0,
};
struct StockHouseFixture;
fn locked_fixture_building() -> u64 {
    (2..1000)
        .find(|id| mix64(DEFAULT_WORLD_SEED ^ id) % 100 < 70)
        .unwrap()
}
impl ChunkProvider for StockHouseFixture {
    fn get_chunk_wire_bytes(&self, c: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(c)
    }
    fn building_at(&self, s: SquareCoord) -> Option<u64> {
        if s == HOME || s == CURTAIN {
            Some(1)
        } else if [NEXT, GLASS].contains(&s) {
            Some(locked_fixture_building())
        } else {
            None
        }
    }
    fn load_chunk(&self, c: ChunkCoord) -> Option<LoadedChunk> {
        let mut chunk = FlatWorldChunkProvider.load_chunk(c)?;
        if c == HOME.chunk_coord() {
            for square in [HOME, NEXT] {
                chunk.doors.push(ExtractedDoor {
                    square,
                    obj_index: 1,
                    north: true,
                    sprite_name: "fixtures_doors_01_0".into(),
                    double_door_index: None,
                    garage_door_index: None,
                });
                chunk.square_object_counts.insert(square, 2);
            }
            chunk.windows.push(ExtractedWindow {
                square: GLASS,
                obj_index: 1,
                north: true,
                perma_locked: false,
                sprite_name: "fixtures_windows_01_0".into(),
            });
            chunk.square_object_counts.insert(GLASS, 2);
            chunk.square_object_counts.insert(CURTAIN, 2);
        }
        Some(chunk)
    }
    fn map_object_at(&self, key: ObjectKey) -> Option<MapObjectSpec> {
        (key.square == CURTAIN && key.object_index == 1).then(|| MapObjectSpec {
            class: 8,
            sprite_id: 2020,
            sprite_name: "fixtures_windows_curtains_01_20".into(),
            tree: None,
        })
    }
    fn house_sprite(&self, n: &str) -> Option<i32> {
        match n {
            "fixtures_windows_curtains_01_16" => Some(2016),
            "fixtures_windows_curtains_01_20" => Some(2020),
            _ => None,
        }
    }
}
fn target(square: SquareCoord) -> HouseTarget {
    HouseTarget {
        square,
        object_index: 1,
    }
}
fn house(player: i16, kind: HouseActionKind) -> TimedAction {
    TimedAction::House(HouseAction {
        character_id: player,
        kind,
    })
}

#[tokio::test]
async fn existing_curtain_is_removed_at_its_base_index_and_building_lock_scopes_persist() {
    let dir = TestDir::new();
    let config = ServerConfig {
        sandbox: [("LockedHouses".into(), "6".into())].into(),
        ..Default::default()
    };
    let server = wave::start(config, dir, StockHouseFixture).await;
    let (mut owner, id) = wave::join(&server, false, "curtain-owner").await;
    let (mut observer, _) = wave::join(&server, false, "curtain-observer").await;
    for (tx, open) in [(31, false), (32, true)] {
        let (_, updates) = wave::run_action(
            &mut owner,
            tx,
            house(id, HouseActionKind::OpenCloseCurtain(target(CURTAIN))),
        )
        .await;
        assert!(updates.iter().any(|f| f.id == SYNC_ISO_OBJECT
            && SyncIsoObject::decode(&f.payload).unwrap()
                == SyncIsoObject::Curtain {
                    square: CURTAIN,
                    object_index: 1,
                    open
                }));
        loop {
            let frame = wave::frame(&mut observer, SYNC_ISO_OBJECT).await;
            if SyncIsoObject::decode(&frame.payload).unwrap()
                == (SyncIsoObject::Curtain {
                    square: CURTAIN,
                    object_index: 1,
                    open,
                })
            {
                break;
            }
        }
    }
    let (_, updates) = wave::run_action(
        &mut owner,
        33,
        house(id, HouseActionKind::RemoveSheet(target(CURTAIN))),
    )
    .await;
    let removed = updates
        .iter()
        .find(|f| f.id == REMOVE_ITEM_FROM_SQUARE)
        .unwrap();
    assert_eq!(
        RemoveItemFromSquarePacket::decode(&removed.payload).unwrap(),
        RemoveItemFromSquarePacket {
            square: CURTAIN,
            object_index: 1
        }
    );
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(
        !saved
            .door_state(DoorKey {
                square: HOME,
                north: true
            })
            .unwrap()
            .is_locked
    );
    assert!(
        saved
            .door_state(DoorKey {
                square: NEXT,
                north: true
            })
            .unwrap()
            .is_locked
    );
    assert!(
        saved
            .window_state(ObjectKey {
                square: GLASS,
                object_index: 1
            })
            .unwrap()
            .is_locked
    );
    assert!(
        saved
            .profile("curtain-owner")
            .unwrap()
            .inventory_items
            .iter()
            .any(|id| saved.get_item(*id).unwrap().full_type == "Base.Sheet")
    );
    drop(saved);
    let server = wave::start(ServerConfig::default(), dir, StockHouseFixture).await;
    let (mut owner, id) = wave::join(&server, false, "curtain-owner").await;
    wave::send_action(
        &mut owner,
        34,
        house(id, HouseActionKind::RemoveSheet(target(CURTAIN))),
    )
    .await;
    assert_eq!(
        wave::action_reply(&mut owner, 34).await,
        TimedAction::Reject
    );
    // A genuine lock changes access: ordinary door/window attempts cannot simply open it.
    let move_to_glass = PlayerUpdateReliable {
        player_slot: 0,
        pos: barricade_core::WorldPos {
            x: GLASS.x as f32 + 0.5,
            y: GLASS.y as f32 + 0.5,
            z: 0,
        },
        prediction_type: 0,
        direction: 0.,
        move_direction: 0.,
        speed: 1.,
        distance: 0,
        path: None,
        state_flags: 0x4000,
        variables: vec![],
        disconnected: false,
        hit_vehicle_id: -1,
    };
    owner.send(&move_to_glass.encode().unwrap().encode()).await;
    for (tx, action) in [
        (
            35,
            TimedAction::OpenCloseDoor {
                character_id: id,
                square: NEXT,
                object_index: 1,
            },
        ),
        (
            36,
            TimedAction::OpenCloseWindow {
                character_id: id,
                square: GLASS,
                object_index: 1,
            },
        ),
    ] {
        wave::send_action(&mut owner, tx, action).await;
        let first = wave::action_reply(&mut owner, tx).await;
        if matches!(first, TimedAction::Accept { .. }) {
            assert_eq!(
                wave::action_reply(&mut owner, tx).await,
                TimedAction::Reject
            );
        } else {
            assert_eq!(first, TimedAction::Reject);
        }
    }
    owner
        .send(
            &SmashWindowPacket {
                square: GLASS,
                object_index: 1,
                action: SMASH_WINDOW_ACTION_SMASH,
            }
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    tokio::time::timeout(udp::DEADLINE,async {
        loop {let f=wave::frame(&mut owner,SYNC_ISO_OBJECT).await;
            if matches!(SyncIsoObject::decode(&f.payload).unwrap(),SyncIsoObject::Window{square,object_index:1,destroyed:true,locked:false,..} if square==GLASS){break;}}
    }).await.expect("locked glass is breakable while normal entry is blocked");
    let (_, dir) = server.shutdown_and_save().await;
    assert!(
        WorldStore::new(&dir.0)
            .load()
            .unwrap()
            .unwrap()
            .world
            .window_state(ObjectKey {
                square: GLASS,
                object_index: 1
            })
            .unwrap()
            .destroyed
    );
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn cabinet_screwdriver_variant_bytes_survive_transfer_and_reload() {
    let dir = TestDir::new();
    let cabinet = ContainerKey::WorldContainer {
        square: HOME,
        index: 3,
    };
    let mut world = WorldState::default();
    let ids: Vec<i32> = (0..4)
        .map(|_| {
            world
                .mint_item("Base.Screwdriver", 100, cabinet)
                .unwrap()
                .0
                .try_into()
                .unwrap()
        })
        .collect();
    WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    let config = || ServerConfig {
        game_dir: Some(wave::game()),
        vehicles_enabled: false,
        ..Default::default()
    };
    let server = wave::start(config(), dir, FlatWorldChunkProvider).await;
    let (mut owner, id) = wave::join(&server, true, "tool-owner").await;
    let cid = ContainerId::ObjectContainer {
        square: HOME,
        object_index: 3,
        container_index: 0,
    };
    owner.request_items(cid.clone()).await;
    let items = loop {
        let f = wave::frame(&mut owner, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
        let add = AddInventoryItemToContainerPacket::decode(&f.payload).unwrap();
        if add.container == Some(cid.clone()) {
            break add.items;
        }
    };
    assert!(items.len() >= 2);
    let source = items
        .iter()
        .map(|i| (i.item_id, i.to_raw_blob().unwrap()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(source.len(), ids.len());
    let variants = source
        .values()
        .map(|blob| {
            let mut r = barricade_protocol::PacketReader::new(blob);
            r.read_i16_be().unwrap();
            assert_eq!(r.read_u8().unwrap(), 255);
            r.read_i32_be().unwrap();
            let bh1 = r.read_u8().unwrap();
            if bh1 & 1 != 0 {
                r.read_i32_be().unwrap();
            }
            if bh1 & 4 != 0 {
                r.read_u8().unwrap();
            }
            assert_eq!(
                bh1 & 8,
                0,
                "stock screwdriver skin is a model index, not a clothing visual"
            );
            let bh2 = r.read_u32_be().unwrap();
            assert_ne!(
                bh2 & 0x2000_0000,
                0,
                "server must transmit the actual model index"
            );
            if bh2 & 0x0002_0000 != 0 {
                r.read_i32_be().unwrap();
            }
            r.read_i32_be().unwrap()
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        variants,
        [0, 1].into_iter().collect(),
        "both stock blue and red icons are present"
    );
    for (tx, item) in ids.iter().enumerate() {
        let transfer = ItemTransactionPacket::Request(ItemTransfer {
            transaction_id: 40 + u8::try_from(tx).unwrap(),
            player_id: 0,
            item_id: *item,
            source: cid.clone(),
            destination: ContainerId::PlayerInventory(0),
        });
        owner.send(&transfer.encode().unwrap().encode()).await;
        let f = wave::frame(&mut owner, ITEM_TRANSACTION).await;
        assert!(matches!(
            ItemTransactionPacket::decode(&f.payload).unwrap(),
            ItemTransactionPacket::Accept { .. }
        ));
        let f = wave::frame(&mut owner, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
        let add = AddInventoryItemToContainerPacket::decode(&f.payload).unwrap();
        assert_eq!(add.container, Some(ContainerId::PlayerInventory(id)));
        assert_eq!(add.items.len(), 1);
        assert_eq!(add.items[0].to_raw_blob().unwrap(), source[item]);
        assert!(matches!(
            ItemTransactionPacket::decode(&wave::frame(&mut owner, ITEM_TRANSACTION).await.payload)
                .unwrap(),
            ItemTransactionPacket::Done { .. }
        ));
    }
    let (_, dir) = server.shutdown_and_save().await;
    let server = wave::start(config(), dir, FlatWorldChunkProvider).await;
    let (mut owner, id) = wave::join(&server, true, "tool-owner").await;
    let f = wave::frame(&mut owner, ADD_INVENTORY_ITEM_TO_CONTAINER).await;
    let add = AddInventoryItemToContainerPacket::decode(&f.payload).unwrap();
    assert_eq!(add.container, Some(ContainerId::PlayerInventory(id)));
    let restored = add
        .items
        .iter()
        .map(|i| (i.item_id, i.to_raw_blob().unwrap()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(restored, source);
    server.stop().await;
}

async fn walk_and_load_native_curtain(owner: &mut udp::Client, square: SquareCoord) {
    for y in [udp::SPAWN.y - 8, udp::SPAWN.y - 16, square.y] {
        let movement = PlayerUpdateReliable {
            player_slot: 0,
            pos: barricade_core::WorldPos {
                x: square.x as f32 + 0.5,
                y: y as f32 + 0.5,
                z: square.z,
            },
            prediction_type: 0,
            direction: 0.,
            move_direction: 0.,
            speed: 1.,
            distance: 0,
            path: None,
            state_flags: 0x4000,
            variables: vec![],
            disconnected: false,
            hit_vehicle_id: -1,
        };
        owner.send(&movement.encode().unwrap().encode()).await;
    }
    owner
        .send(
            &RequestZipList {
                entries: vec![ZipRequest {
                    req_id: 920,
                    coord: square.chunk_coord(),
                    client_crc: 0,
                }],
            }
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    wave::frame(owner, SENT_CHUNK).await;
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn original_muldraugh_curtain_becomes_a_real_sheet_and_rips_into_cloth() {
    // Independently examined stock fixture: fixtures_windows_curtains_02_31,
    // map object index 4, opened, north-facing, paired texture index 27.
    let square = SquareCoord {
        x: 10695,
        y: 9362,
        z: 0,
    };
    let curtain = HouseTarget {
        square,
        object_index: 4,
    };
    let config = || ServerConfig {
        game_dir: Some(wave::game()),
        vehicles_enabled: false,
        ..Default::default()
    };
    let server = udp::TestServer::start(config()).await;
    let (mut owner, id) = wave::join(&server, true, "native-curtain-ripper").await;
    walk_and_load_native_curtain(&mut owner, square).await;
    let (_, closed) = wave::run_action(
        &mut owner,
        81,
        house(id, HouseActionKind::OpenCloseCurtain(curtain)),
    )
    .await;
    assert!(closed.iter().any(|f| f.id == SYNC_ISO_OBJECT
        && SyncIsoObject::decode(&f.payload).unwrap()
            == (SyncIsoObject::Curtain {
                square,
                object_index: 4,
                open: false
            })));
    let (_, removed) = wave::run_action(
        &mut owner,
        82,
        house(id, HouseActionKind::RemoveSheet(curtain)),
    )
    .await;
    let sheet = removed
        .iter()
        .filter(|f| f.id == ADD_INVENTORY_ITEM_TO_CONTAINER)
        .flat_map(|f| {
            AddInventoryItemToContainerPacket::decode(&f.payload)
                .unwrap()
                .items
        })
        .next()
        .expect("a real Base.Sheet is minted")
        .item_id;
    assert!(removed.iter().any(|f| f.id == REMOVE_ITEM_FROM_SQUARE
        && RemoveItemFromSquarePacket::decode(&f.payload).unwrap()
            == (RemoveItemFromSquarePacket {
                square,
                object_index: 4
            })));
    let inv = ContainerId::PlayerInventory(id);
    wave::run_action(
        &mut owner,
        83,
        TimedAction::Handcraft(HandcraftAction {
            character_id: id,
            recipe: "Base.RipSheets".into(),
            containers: vec![inv.clone()],
            items: vec![(inv, sheet)],
            manual: Default::default(),
            variable_ratio: 1.,
            eat_percentage: 0.,
        }),
    )
    .await;
    let (_, dir) = server.shutdown_and_save().await;
    let world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let names = world
        .profile("native-curtain-ripper")
        .unwrap()
        .inventory_items
        .iter()
        .map(|id| world.get_item(*id).unwrap().full_type.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["Base.RippedSheets"; 10]);
    drop(world);
    let server = udp::TestServer::start_in(config(), dir).await;
    let (mut owner, id) = wave::join(&server, true, "native-curtain-ripper").await;
    walk_and_load_native_curtain(&mut owner, square).await;
    wave::send_action(
        &mut owner,
        84,
        house(id, HouseActionKind::RemoveSheet(curtain)),
    )
    .await;
    assert_eq!(
        wave::action_reply(&mut owner, 84).await,
        TimedAction::Reject
    );
    server.stop().await;
}
