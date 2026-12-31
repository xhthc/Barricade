#![cfg(test)]

//! Client-visible Wave 2 transitions on a bound localhost server. The fixture
//! supplies an explicit tiny map; these tests do not boot the game's renderer.
mod common;
#[path = "common/scenarios/tz35/mod.rs"]
mod tz35;
#[path = "common/udp.rs"]
pub mod udp;
#[path = "common/wave.rs"]
pub mod wave;

use barricade_core::{ChunkCoord, OnlineId, PeerId, SquareCoord, WorldPos};
use barricade_formats::{ExtractedDoor, ExtractedWindow};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketId, WireEnvelope};
use barricade_server::BoundServer;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider, LoadedChunk, RopeTile};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ContainerKey, ObjectKey, TreeSpec, WorldState};
use common::TestDir;
use std::time::Duration;
use udp::{Client, LOCAL, SPAWN, TestServer};

const DOOR: SquareCoord = SPAWN;
const WINDOW: SquareCoord = SquareCoord { x: 10694, ..SPAWN };
const UPSTAIRS: SquareCoord = SquareCoord { z: 1, ..WINDOW };
const TREE: SquareCoord = SquareCoord {
    x: 10694,
    y: 9382,
    ..SPAWN
};
const SINK: SquareCoord = SquareCoord { y: 9382, ..SPAWN };
const SOFA: SquareCoord = SquareCoord {
    x: 10693,
    y: 9383,
    ..SPAWN
};
const BASE: i16 = 1;

struct House;

impl ChunkProvider for House {
    fn get_chunk_wire_bytes(&self, c: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(c)
    }
    fn load_chunk(&self, c: ChunkCoord) -> Option<LoadedChunk> {
        let mut chunk = FlatWorldChunkProvider.load_chunk(c)?;
        if c != SPAWN.chunk_coord() {
            return Some(chunk);
        }
        chunk.doors.push(ExtractedDoor {
            square: DOOR,
            obj_index: 1,
            north: true,
            sprite_name: "fixtures_doors_01_0".into(),
            double_door_index: None,
            garage_door_index: None,
        });
        for square in [WINDOW, UPSTAIRS] {
            chunk.windows.push(ExtractedWindow {
                square,
                obj_index: 1,
                north: true,
                perma_locked: false,
                sprite_name: "fixtures_windows_01_0".into(),
            });
        }
        for square in [DOOR, WINDOW, UPSTAIRS, TREE, SINK, SOFA] {
            chunk.square_object_counts.insert(square, 2);
        }
        Some(chunk)
    }
    fn zombie_spawns(&self, c: ChunkCoord) -> Vec<(WorldPos, i32)> {
        if c != SPAWN.chunk_coord() {
            return Vec::new();
        }
        (0..28)
            .map(|id| {
                (
                    WorldPos {
                        x: WINDOW.x as f32 + 0.5,
                        y: WINDOW.y as f32 + 0.5,
                        z: 0,
                    },
                    id + 17,
                )
            })
            .collect()
    }
    fn house_sprite(&self, name: &str) -> Option<i32> {
        let (prefix, id) = name.rsplit_once('_')?;
        let base = match prefix {
            "crafted_01" => 1000,
            "fixtures_windows_curtains_01" => 2000,
            _ => return None,
        };
        Some(base + id.parse::<i32>().ok()?)
    }
    fn rope_tile(&self, square: SquareCoord) -> Option<RopeTile> {
        let outside = SquareCoord {
            y: UPSTAIRS.y - 1,
            ..UPSTAIRS
        };
        let ground = SquareCoord { z: 0, ..outside };
        [UPSTAIRS, outside, ground]
            .contains(&square)
            .then_some(RopeTile {
                solid_floor: square != outside,
                climbable: true,
                tie: false,
            })
    }
    fn house_tile_property(&self, sprite: &str, key: &str) -> Option<&str> {
        match (sprite, key) {
            ("fixtures_sinks_01_0", "waterPiped") | ("furniture_seating_indoor_01_0", "chairN") => {
                Some("")
            }
            ("fixtures_sinks_01_0", "CustomName") => Some("Sink"),
            _ => None,
        }
    }
    fn map_object_at(&self, key: ObjectKey) -> Option<barricade_server::world::MapObjectSpec> {
        if key.object_index != 1 {
            return None;
        }
        let (sprite_id, name) = if key.square == SINK {
            (4001, "fixtures_sinks_01_0")
        } else if key.square == SOFA {
            (4002, "furniture_seating_indoor_01_0")
        } else {
            return None;
        };
        Some(barricade_server::world::MapObjectSpec {
            class: 0,
            sprite_id,
            sprite_name: name.into(),
            tree: None,
        })
    }
    fn tree_at(&self, key: ObjectKey) -> Option<TreeSpec> {
        (key.square == TREE && key.object_index == 1).then_some(TreeSpec {
            logs: 2,
            health: 80,
            sprite_id: 3010,
            stump: Some(3011),
        })
    }
}

fn target(square: SquareCoord) -> HouseTarget {
    HouseTarget {
        square,
        object_index: BASE,
    }
}
fn local_item(item_id: i32) -> HouseItem {
    HouseItem {
        container: ContainerId::PlayerInventory(0),
        item_id,
    }
}

fn seed(items: &[&str]) -> (TestDir, Vec<i32>) {
    seed_with_condition(items, |_| 100)
}
fn seed_with_condition(items: &[&str], condition: impl Fn(&str) -> u16) -> (TestDir, Vec<i32>) {
    let dir = TestDir::new();
    let mut world = WorldState::default();
    let owner = OnlineId(0);
    assert!(world.spawn_player(
        owner,
        PeerId(1),
        "alice".into(),
        WorldPos {
            x: 10695.5,
            y: 9383.5,
            z: 0
        }
    ));
    let ids = items
        .iter()
        .map(|name| {
            world
                .mint_item(*name, condition(name), ContainerKey::PlayerInventory(owner))
                .unwrap()
                .0 as i32
        })
        .collect();
    world.despawn_player(owner);
    WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    (dir, ids)
}
async fn boot(dir: TestDir) -> TestServer {
    boot_config(dir, House, false).await
}
async fn boot_config(
    dir: TestDir,
    provider: impl ChunkProvider + 'static,
    zombies: bool,
) -> TestServer {
    let mut bound = BoundServer::bind(ServerConfig {
        bind_addr: LOCAL.parse().unwrap(),
        save_dir: dir.0.clone(),
        strict_unknown_packets: true,
        zombies_enabled: zombies,
        max_active_zombies: 28,
        sandbox: [
            ("ZombieLore.Strength".into(), "1".into()),
            ("WaterShutModifier".into(), "365".into()),
            ("MinutesPerPage".into(), "0.0".into()),
        ]
        .into(),
        ..Default::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(provider);
    TestServer::launch(bound, dir)
}
async fn join(server: &TestServer, name: &str) -> (Client, i16) {
    let mut client = server.connect().await;
    let id = client.enter_world(name, 10695.5, 1).await;
    (client, id)
}
async fn next(c: &mut Client, id: PacketId) -> GamePacketFrame {
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            if let WireEnvelope::Game(frame) = c.receive_app().await
                && frame.id == id
            {
                return frame;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing packet {id:?}"))
}
async fn send(c: &mut Client, tx: u8, action: TimedAction) {
    let packet = NetTimedActionPacket {
        transaction_id: tx,
        player_ref: 0,
        action,
    };
    c.send(&packet.encode().unwrap().encode()).await;
}
async fn terminal(c: &mut Client, tx: u8, expected: TimedAction) {
    let reply = next(c, NET_TIMED_ACTION).await;
    let packet = NetTimedActionPacket::decode(&reply.payload).unwrap();
    assert_eq!(packet.transaction_id, tx);
    assert_eq!(packet.action, expected);
}
async fn start_house(c: &mut Client, owner: i16, tx: u8, kind: HouseActionKind, duration_ms: i64) {
    send(
        c,
        tx,
        TimedAction::House(HouseAction {
            character_id: owner,
            kind,
        }),
    )
    .await;
    terminal(c, tx, TimedAction::Accept { duration_ms }).await;
}
fn change_bytes(square: SquareCoord, index: i32, code: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0];
    for n in [square.x as f32, square.y as f32, f32::from(square.z)] {
        bytes.extend(n.to_be_bytes());
    }
    bytes.extend(index.to_be_bytes());
    bytes.push(code);
    bytes.extend(payload);
    bytes
}

#[tokio::test]
async fn door_sheet_is_replicated_persisted_and_returned_only_once() {
    let (dir, _) = seed(&["Base.Sheet"]);
    let server = boot(dir).await;
    let (mut owner, id) = join(&server, "alice").await;
    let (mut observer, other) = join(&server, "bob").await;
    observer.expect_remote("alice", id).await;
    let door = target(DOOR);
    send(
        &mut observer,
        1,
        TimedAction::House(HouseAction {
            character_id: id,
            kind: HouseActionKind::AddSheet(door),
        }),
    )
    .await;
    terminal(&mut observer, 1, TimedAction::Reject).await;
    assert_ne!(other, id);
    start_house(&mut owner, id, 2, HouseActionKind::AddSheet(door), 1000).await;
    let add = next(&mut owner, OBJECT_CHANGE).await;
    assert_eq!(add, next(&mut observer, OBJECT_CHANGE).await);
    // The byte after ADD_SHEET is the selected side of the door.
    assert!(matches!(add.payload.last(), Some(0 | 1)));
    assert_eq!(
        add.payload.as_ref(),
        change_bytes(DOOR, 1, 18, &[*add.payload.last().unwrap()])
    );
    terminal(&mut owner, 2, TimedAction::Done).await;
    start_house(
        &mut owner,
        id,
        3,
        HouseActionKind::OpenCloseCurtain(door),
        0,
    )
    .await;
    let closed = change_bytes(DOOR, 1, 20, &[0]);
    assert_eq!(
        next(&mut owner, OBJECT_CHANGE).await.payload.as_ref(),
        closed
    );
    assert_eq!(
        next(&mut observer, OBJECT_CHANGE).await.payload.as_ref(),
        closed
    );
    terminal(&mut owner, 3, TimedAction::Done).await;
    let (_, dir) = server.shutdown_and_save().await;

    let server = boot(dir).await;
    let (mut owner, id) = join(&server, "alice").await;
    let add = next(&mut owner, OBJECT_CHANGE).await;
    assert_eq!(add.payload[17], 18);
    assert_eq!(
        next(&mut owner, OBJECT_CHANGE).await.payload.as_ref(),
        closed
    );
    start_house(
        &mut owner,
        id,
        4,
        HouseActionKind::OpenCloseCurtain(door),
        0,
    )
    .await;
    assert_eq!(
        next(&mut owner, OBJECT_CHANGE).await.payload.as_ref(),
        change_bytes(DOOR, 1, 20, &[1])
    );
    terminal(&mut owner, 4, TimedAction::Done).await;
    start_house(&mut owner, id, 5, HouseActionKind::RemoveSheet(door), 1000).await;
    assert_eq!(
        next(&mut owner, OBJECT_CHANGE).await.payload.as_ref(),
        change_bytes(DOOR, 1, 19, &[])
    );
    terminal(&mut owner, 5, TimedAction::Done).await;
    send(
        &mut owner,
        6,
        TimedAction::House(HouseAction {
            character_id: id,
            kind: HouseActionKind::RemoveSheet(door),
        }),
    )
    .await;
    terminal(&mut owner, 6, TimedAction::Reject).await;
    let (_, dir) = server.shutdown_and_save().await;
    let mut world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    world.spawn_player(
        OnlineId(0),
        PeerId(1),
        "alice".into(),
        WorldPos {
            x: 10695.5,
            y: 9383.5,
            z: 0,
        },
    );
    assert_eq!(
        world
            .items_in_container(ContainerKey::PlayerInventory(OnlineId(0)))
            .iter()
            .filter(|item| item.full_type == "Base.Sheet")
            .count(),
        1
    );
}

async fn equip(c: &mut Client, own: i16, tx: u8, id: i32, primary: bool) {
    send(
        c,
        tx,
        TimedAction::EquipWeapon {
            character_id: own,
            item_container: ContainerId::PlayerInventory(0),
            item_id: id,
            max_time_init: Some(15),
            primary,
            two_hands: false,
            always_turn_on: false,
        },
    )
    .await;
    let a = NetTimedActionPacket::decode(&next(c, NET_TIMED_ACTION).await.payload).unwrap();
    assert_eq!(a.transaction_id, tx);
    assert!(matches!(a.action, TimedAction::Accept { .. }));
    let eq = EquipSync::decode(&next(c, EQUIP).await.payload).unwrap();
    assert_eq!(eq.online_id, OnlineId(own));
    terminal(c, tx, TimedAction::Done).await;
}

async fn step(c: &mut Client, square: SquareCoord) {
    let move_to = PlayerUpdateReliable {
        player_slot: 0,
        prediction_type: 0,
        pos: WorldPos {
            x: square.x as f32 + 0.5,
            y: square.y as f32 + 0.5,
            z: square.z,
        },
        direction: 0.0,
        move_direction: 0.0,
        speed: 0.0,
        distance: 0,
        path: None,
        state_flags: 0,
        variables: vec![],
        disconnected: false,
        hit_vehicle_id: -1,
    };
    c.send(&move_to.encode().unwrap().encode()).await;
    // An in-chunk movement need not send ServerMap. A subsequent scoreboard
    // response fences the two ordered client requests without sleeping.
    c.send(&[134, 0, 187]).await;
    next(c, SCOREBOARD_UPDATE).await;
}
fn dynamic_object(frame: &GamePacketFrame) -> (u8, SquareCoord, i32) {
    assert_eq!(frame.id, ADD_ITEM_TO_MAP);
    let bytes = frame.payload.as_ref();
    assert!(bytes.len() >= 20);
    assert_eq!(bytes[0], 1, "IsoObject.save object-present flag");
    let tail = &bytes[bytes.len() - 18..];
    let word = |i: usize| i32::from_be_bytes(tail[i..i + 4].try_into().unwrap());
    (
        bytes[1],
        SquareCoord {
            x: word(0),
            y: word(4),
            z: word(8).try_into().unwrap(),
        },
        word(12),
    )
}
#[tokio::test]
async fn rope_survives_restart_and_returns_two_rope_items_not_the_nail() {
    let (dir, _) = seed(&["Base.SheetRope", "Base.SheetRope", "Base.Nails"]);
    let server = boot(dir).await;
    let (mut owner, id) = join(&server, "alice").await;
    step(&mut owner, UPSTAIRS).await;
    start_house(
        &mut owner,
        id,
        1,
        HouseActionKind::AddSheetRope {
            target: target(UPSTAIRS),
            sheet_rope: true,
        },
        400,
    )
    .await;
    let mut placed = Vec::new();
    for _ in 0..3 {
        let rec = dynamic_object(&next(&mut owner, ADD_ITEM_TO_MAP).await);
        assert_eq!(rec.0, 0);
        placed.push(rec);
    }
    let air = SquareCoord {
        y: UPSTAIRS.y - 1,
        ..UPSTAIRS
    };
    let ground = SquareCoord { z: 0, ..air };
    for square in [UPSTAIRS, air, ground] {
        assert_eq!(placed.iter().filter(|(_, s, _)| *s == square).count(), 1);
    }
    terminal(&mut owner, 1, TimedAction::Done).await;
    let (_, dir) = server.shutdown_and_save().await;
    let server = boot(dir).await;
    let (mut fresh, _) = join(&server, "bob").await;
    let mut replay = Vec::new();
    for _ in 0..3 {
        replay.push(dynamic_object(&next(&mut fresh, ADD_ITEM_TO_MAP).await));
    }
    assert!(placed.iter().all(|p| replay.contains(p)));
    let mut owner = server.connect().await;
    let id = owner.enter_world("alice", UPSTAIRS.x as f32 + 0.5, 1).await;
    start_house(
        &mut owner,
        id,
        2,
        HouseActionKind::RemoveSheetRope(target(UPSTAIRS)),
        400,
    )
    .await;
    for _ in 0..3 {
        let rem = RemoveItemFromSquarePacket::decode(
            &next(&mut fresh, REMOVE_ITEM_FROM_SQUARE).await.payload,
        )
        .unwrap();
        assert!(placed.contains(&(0, rem.square, i32::from(rem.object_index))));
    }
    terminal(&mut owner, 2, TimedAction::Done).await;
    let (_, dir) = server.shutdown_and_save().await;
    let mut w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    w.spawn_player(
        OnlineId(0),
        PeerId(1),
        "alice".into(),
        WorldPos {
            x: 10695.5,
            y: 9383.5,
            z: 0,
        },
    );
    let items = w.items_in_container(ContainerKey::PlayerInventory(OnlineId(0)));
    assert_eq!(
        items
            .iter()
            .filter(|i| i.full_type == "Base.SheetRope")
            .count(),
        2
    );
    assert!(!items.iter().any(|i| i.full_type == "Base.Nails"));
}

#[tokio::test]
async fn axe_fells_fixture_tree_once_and_replicates_vanilla_drop_records() {
    let (dir, ids) = seed(&["Base.Axe"]);
    let server = boot(dir).await;
    let (mut owner, id) = join(&server, "alice").await;
    let (mut observer, _) = join(&server, "bob").await;
    observer.expect_remote("alice", id).await;
    equip(&mut owner, id, 1, ids[0], true).await;
    start_house(
        &mut owner,
        id,
        2,
        HouseActionKind::ChopTree(target(TREE)),
        -1,
    )
    .await;
    let mut endurance = Vec::new();
    let mut muscle = false;
    let mut removed = 0;
    let mut sound = 0;
    let mut classes = Vec::new();
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let WireEnvelope::Game(frame) = owner.receive_app().await else {
                continue;
            };
            match frame.id {
                PLAYER_STATS => {
                    endurance.push(PlayerStatsPacket::decode(&frame.payload).unwrap().stats[3])
                }
                BODY_PART_SYNC => muscle = true,
                REMOVE_ITEM_FROM_SQUARE => {
                    let rm = RemoveItemFromSquarePacket::decode(&frame.payload).unwrap();
                    assert_eq!((rm.square, rm.object_index), (TREE, BASE));
                    removed += 1;
                }
                PLAY_WORLD_SOUND => {
                    assert!(frame.payload.windows(11).any(|s| s == b"FallingTree"));
                    sound += 1;
                }
                ADD_ITEM_TO_MAP => classes.push(dynamic_object(&frame).0),
                NET_TIMED_ACTION => {
                    let p = NetTimedActionPacket::decode(&frame.payload).unwrap();
                    assert_eq!((p.transaction_id, p.action), (2, TimedAction::Done));
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(endurance.iter().any(|&v| v < 1.0));
    assert!(muscle);
    assert_eq!((removed, sound), (1, 1));
    assert!(classes.contains(&0), "missing stump");
    assert!(
        classes.iter().filter(|&&c| c == 6).count() >= 2,
        "missing logs/sapling"
    );
    let removal = RemoveItemFromSquarePacket::decode(
        &next(&mut observer, REMOVE_ITEM_FROM_SQUARE).await.payload,
    )
    .unwrap();
    assert_eq!((removal.square, removal.object_index), (TREE, BASE));
    send(
        &mut owner,
        3,
        TimedAction::House(HouseAction {
            character_id: id,
            kind: HouseActionKind::ChopTree(target(TREE)),
        }),
    )
    .await;
    terminal(&mut owner, 3, TimedAction::Reject).await;
    let (_, dir) = server.shutdown_and_save().await;
    let w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(
        w.items_in_container(ContainerKey::GroundSquare(TREE))
            .iter()
            .any(|i| i.full_type == "Base.Log")
    );
}

async fn transfer(
    c: &mut Client,
    tx: u8,
    item_id: i32,
    from: ContainerId,
    to: ContainerId,
    should_move: bool,
) {
    let req = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: tx,
        player_id: 0,
        item_id,
        source: from,
        destination: to,
    });
    c.send(&req.encode().unwrap().encode()).await;
    let reply = next(c, ITEM_TRANSACTION).await;
    if !should_move {
        assert_eq!(reply.payload.as_ref(), [tx, 0]);
        return;
    }
    assert_eq!(&reply.payload[..2], &[tx, 2]);
    assert_eq!(&next(c, ITEM_TRANSACTION).await.payload[..2], &[tx, 3]);
}
async fn wear(c: &mut Client, id: i16, tx: u8, item_id: i32) -> SyncClothingPacket {
    send(
        c,
        tx,
        TimedAction::WearClothing {
            character_id: id,
            item_container: ContainerId::PlayerInventory(0),
            item_id,
        },
    )
    .await;
    terminal(c, tx, TimedAction::Accept { duration_ms: 1000 }).await;
    let worn = SyncClothingPacket::decode(&next(c, SYNC_CLOTHING).await.payload).unwrap();
    assert_eq!(worn.player_id, id);
    terminal(c, tx, TimedAction::Done).await;
    worn
}
fn has_starter_set(worn: &SyncClothingPacket) {
    for (slot, name) in [
        ("base:belt", "Base.Belt2"),
        ("base:pants", "Base.Trousers_Denim"),
    ] {
        assert_eq!(
            worn.items
                .iter()
                .filter(|i| i.body_location == slot && i.full_type == name)
                .count(),
            1
        );
    }
}
#[tokio::test]
async fn starter_appearance_bag_ownership_and_item_identity_survive_restart() {
    let (dir, ids) = seed(&["Base.Jacket_Black", "Base.Bag_DuffelBag", "Base.Bandage"]);
    let (jacket, bag, loot) = (ids[0], ids[1], ids[2]);
    let server = boot(dir).await;
    let (mut a, id) = join(&server, "alice").await;
    let (mut b, _) = join(&server, "bob").await;
    b.expect_remote("alice", id).await;
    let original = &a.joined_clothing[&id];
    assert_eq!(original.items.len(), 2);
    has_starter_set(original);
    let after = wear(&mut a, id, 1, jacket).await;
    assert_eq!(after.items.len(), 3);
    has_starter_set(&after);
    let both = wear(&mut a, id, 2, bag).await;
    assert_eq!(both.items.len(), 4);
    has_starter_set(&both);
    let bag_item = both.items.iter().find(|i| i.item_id == bag).unwrap();
    assert_eq!(bag_item.body_location, "base:back");
    assert!(bag_item.patches.is_empty());
    let inv = ContainerId::PlayerInventory(0);
    let bag_container = ContainerId::InventoryContainer {
        player_id: 0,
        container_item_id: bag,
    };
    transfer(&mut a, 3, loot, inv.clone(), bag_container.clone(), true).await;
    transfer(&mut a, 4, loot, inv.clone(), bag_container.clone(), false).await;
    transfer(&mut b, 5, loot, bag_container.clone(), inv.clone(), false).await;
    transfer(&mut a, 6, bag, inv.clone(), bag_container.clone(), false).await;
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let contents = saved.items_in_container(ContainerKey::Bag(barricade_server::world::ItemId(
        bag as u64,
    )));
    assert_eq!(
        contents.iter().map(|r| r.id.0 as i32).collect::<Vec<_>>(),
        [loot]
    );
    let server = boot(dir).await;
    let (mut a, id) = join(&server, "alice").await;
    // Stock WornItems.setItem orders distinct entries by BodyLocationGroup.indexOf;
    // inventory insertion order is not part of the persisted visual identity.
    let mut resumed = a.joined_clothing[&id].clone();
    let mut expected = both;
    resumed.items.sort_by_key(|item| item.item_id);
    expected.items.sort_by_key(|item| item.item_id);
    assert_eq!(resumed, expected);
    transfer(&mut a, 1, loot, bag_container.clone(), inv.clone(), true).await;
    transfer(&mut a, 2, loot, bag_container, inv, false).await;
    let (_, dir) = server.shutdown_and_save().await;
    let w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(
        w.items_in_container(ContainerKey::Bag(barricade_server::world::ItemId(
            bag as u64
        )))
        .is_empty()
    );
}

async fn finish_with_frames(c: &mut Client, tx: u8, limit: Duration) -> Vec<GamePacketFrame> {
    tokio::time::timeout(limit, async {
        let mut frames = Vec::new();
        loop {
            let WireEnvelope::Game(frame) = c.receive_app().await else {
                continue;
            };
            if frame.id == NET_TIMED_ACTION {
                let p = NetTimedActionPacket::decode(&frame.payload).unwrap();
                assert_eq!((p.transaction_id, p.action), (tx, TimedAction::Done));
                return frames;
            }
            frames.push(frame);
        }
    })
    .await
    .unwrap()
}
fn captured(frames: &[GamePacketFrame], id: PacketId) -> &GamePacketFrame {
    frames.iter().find(|f| f.id == id).unwrap_or_else(|| {
        panic!(
            "missing {id:?}: {:?}",
            frames.iter().map(|f| f.id).collect::<Vec<_>>()
        )
    })
}
#[tokio::test]
async fn painkiller_deducts_one_dose_and_emits_the_38_byte_owner_effects() {
    let (dir, ids) = seed(&["Base.Pills"]);
    let server = boot(dir).await;
    let (mut owner, id) = join(&server, "alice").await;
    start_house(
        &mut owner,
        id,
        1,
        HouseActionKind::TakePill(local_item(ids[0])),
        3300,
    )
    .await;
    let frames = finish_with_frames(&mut owner, 1, udp::DEADLINE).await;
    let effects = &captured(&frames, PLAYER_EFFECTS).payload;
    assert_eq!(effects.len(), 38);
    assert_eq!(&effects[..2], &id.to_be_bytes());
    assert_eq!(&effects[30..34], &5400.0f32.to_be_bytes());
    assert_eq!(&effects[34..], &0.45f32.to_be_bytes());
    let stats = ItemStatsPacket::decode(&captured(&frames, ITEM_STATS).payload).unwrap();
    assert_eq!(stats.item_id, ids[0]);
    assert_eq!(stats.uses, 9);
    assert!((stats.used_delta - 0.9).abs() < 0.00001);
    let status = PlayerStatsPacket::decode(&captured(&frames, PLAYER_STATS).payload).unwrap();
    assert_eq!(status.online_id, OnlineId(id));
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let item = saved
        .get_item(barricade_server::world::ItemId(ids[0] as u64))
        .unwrap();
    assert!((item.food_fraction - 0.9).abs() < 0.00001);
}

async fn scheduled(c: &mut Client, owner: i16, tx: u8, kind: HouseActionKind) -> i64 {
    send(
        c,
        tx,
        TimedAction::House(HouseAction {
            character_id: owner,
            kind,
        }),
    )
    .await;
    let a = NetTimedActionPacket::decode(&next(c, NET_TIMED_ACTION).await.payload).unwrap();
    assert_eq!(a.transaction_id, tx);
    let TimedAction::Accept { duration_ms } = a.action else {
        panic!("rejected valid action: {:?}", a.action)
    };
    duration_ms
}
#[tokio::test]
async fn bottle_fill_and_direct_sink_drink_are_distinct_transactions() {
    let (dir, ids) = seed(&["Base.BottleCrafted"]);
    let server = boot(dir).await;
    let (mut a, id) = join(&server, "alice").await;
    let sink = target(SINK);
    let bottle = local_item(ids[0]);
    assert!(
        scheduled(
            &mut a,
            id,
            1,
            HouseActionKind::TakeWater {
                target: sink,
                item: Some(bottle.clone()),
                water_tainted: None
            }
        )
        .await
            > 0
    );
    let fill = finish_with_frames(&mut a, 1, udp::DEADLINE).await;
    captured(&fill, SYNC_ITEM_FIELDS);
    captured(&fill, ITEM_STATS);
    start_house(
        &mut a,
        id,
        2,
        HouseActionKind::DrinkFromBottle {
            item: bottle,
            uses: 1,
        },
        2400,
    )
    .await;
    let drink = finish_with_frames(&mut a, 2, udp::DEADLINE).await;
    let after = PlayerStatsPacket::decode(&captured(&drink, PLAYER_STATS).payload).unwrap();
    assert!(after.stats[19] < 0.1);
    // A real client sends PZNetKahluaNull for a sink drink; no pretend bottle.
    let server2 = boot(seed(&[]).0).await;
    let (mut fresh, pid) = join(&server2, "alice").await;
    assert!(
        scheduled(
            &mut fresh,
            pid,
            3,
            HouseActionKind::TakeWater {
                target: sink,
                item: None,
                water_tainted: None
            }
        )
        .await
            > 0
    );
    let drank = finish_with_frames(&mut fresh, 3, udp::DEADLINE).await;
    let s = PlayerStatsPacket::decode(&captured(&drank, PLAYER_STATS).payload).unwrap();
    assert!(s.stats[19] < 0.1);
    server2.stop().await;
    server.stop().await;
}

#[tokio::test]
async fn rest_finishes_early_at_full_endurance_and_sends_rested_command() {
    let server = boot(seed(&[]).0).await;
    let (mut c, id) = join(&server, "alice").await;
    step(&mut c, SOFA).await;
    start_house(
        &mut c,
        id,
        1,
        HouseActionKind::Rest {
            target: target(SOFA),
            use_animations: false,
        },
        200_000,
    )
    .await;
    let frames = finish_with_frames(&mut c, 1, Duration::from_secs(2)).await;
    let stats = PlayerStatsPacket::decode(&captured(&frames, PLAYER_STATS).payload).unwrap();
    assert_eq!(stats.stats[3], 1.0);
    let command = &captured(&frames, CLIENT_COMMAND).payload;
    assert!(command.windows(9).any(|s| s == b"character"));
    assert!(command.windows(6).any(|s| s == b"rested"));
    server.stop().await;
}

fn plank(square: SquareCoord) -> HouseActionKind {
    HouseActionKind::Barricade {
        target: target(square),
        is_metal: false,
        is_metal_bar: false,
    }
}
#[tokio::test]
async fn four_planks_replay_in_one_barricade_and_unbarricade_returns_material() {
    let mut names = vec!["Base.Hammer"];
    names.extend(["Base.Plank"; 4]);
    names.extend(["Base.Nails"; 8]);
    let (dir, ids) = seed(&names);
    let server = boot(dir).await;
    let (mut a, id) = join(&server, "alice").await;
    let (mut subscriber, _) = join(&server, "bob").await;
    subscriber.expect_remote("alice", id).await;
    equip(&mut a, id, 1, ids[0], true).await;
    for n in 1..=4u8 {
        equip(&mut a, id, n * 2, ids[usize::from(n)], false).await;
        let tx = n * 2 + 1;
        start_house(&mut a, id, tx, plank(WINDOW), 2000).await;
        let f = if n == 1 {
            ADD_ITEM_TO_MAP
        } else {
            OBJECT_CHANGE
        };
        let packet = next(&mut a, f).await;
        assert_eq!(packet, next(&mut subscriber, f).await);
        if n == 1 {
            assert_eq!(dynamic_object(&packet), (27, WINDOW, 2));
        } else {
            let hp = (0..6)
                .flat_map(|i| {
                    if i < usize::from(n) {
                        1000i16.to_be_bytes()
                    } else {
                        0i16.to_be_bytes()
                    }
                })
                .collect::<Vec<_>>();
            assert_eq!(packet.payload.as_ref(), change_bytes(WINDOW, 2, 10, &hp));
        }
        terminal(&mut a, tx, TimedAction::Done).await;
    }
    let (_, dir) = server.shutdown_and_save().await;
    let server = boot(dir).await;
    let (mut a, id) = join(&server, "alice").await;
    let replay = next(&mut a, ADD_ITEM_TO_MAP).await;
    assert_eq!(dynamic_object(&replay), (27, WINDOW, 2));
    let start = &replay.payload[..replay.payload.len() - 18];
    assert!(
        start
            .windows(8)
            .any(|v| v == [3, 232, 3, 232, 3, 232, 3, 232])
    );
    for i in 0..4 {
        start_house(
            &mut a,
            id,
            10 + i,
            HouseActionKind::Unbarricade(target(WINDOW)),
            4000,
        )
        .await;
        let out = finish_with_frames(&mut a, 10 + i, udp::DEADLINE).await;
        if i == 3 {
            let r = RemoveItemFromSquarePacket::decode(
                &captured(&out, REMOVE_ITEM_FROM_SQUARE).payload,
            )
            .unwrap();
            assert_eq!((r.square, r.object_index), (WINDOW, 2));
        } else {
            captured(&out, OBJECT_CHANGE);
        }
    }
    let (_, dir) = server.shutdown_and_save().await;
    let mut w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    w.spawn_player(
        OnlineId(0),
        PeerId(1),
        "alice".into(),
        WorldPos {
            x: 10695.5,
            y: 9383.5,
            z: 0,
        },
    );
    let all = w.items_in_container(ContainerKey::PlayerInventory(OnlineId(0)));
    assert_eq!(
        all.iter().filter(|r| r.full_type == "Base.Plank").count(),
        4
    );
    assert!(!all.iter().any(|r| r.full_type == "Base.Nails"));
}

#[tokio::test]
async fn read_book_and_consume_crossword_update_only_the_correct_item() {
    let (dir, ids) = seed(&["Base.BookCarpentry1", "Base.MagazineCrossword"]);
    let server = boot(dir).await;
    let (mut owner, id) = join(&server, "alice").await;
    assert!(
        scheduled(
            &mut owner,
            id,
            1,
            HouseActionKind::ReadBook(local_item(ids[0]))
        )
        .await
            > 0
    );
    let book = finish_with_frames(&mut owner, 1, Duration::from_secs(8)).await;
    let pages: Vec<_> = book
        .iter()
        .filter(|f| f.id == SYNC_ITEM_FIELDS)
        .map(|f| SyncItemFieldsPacket::decode(&f.payload, SharpnessLayout::Plain).unwrap())
        .collect();
    assert!(!pages.is_empty());
    assert!(
        pages
            .iter()
            .all(|p| p.player_id == id && p.item_id == ids[0])
    );
    assert_eq!(pages.last().unwrap().already_read_pages, 220);
    assert!(
        pages
            .windows(2)
            .all(|p| p[0].already_read_pages <= p[1].already_read_pages)
    );
    let xp = &captured(&book, ADD_XP_MULTIPLIER).payload;
    assert_eq!(&xp[..2], &id.to_be_bytes());
    assert_eq!(
        &captured(&book, SYNC_PLAYER_FIELDS).payload[..3],
        &[id.to_be_bytes()[0], id.to_be_bytes()[1], 7]
    );
    assert!(
        scheduled(
            &mut owner,
            id,
            2,
            HouseActionKind::ReadBook(local_item(ids[1]))
        )
        .await
            > 0
    );
    let mag = finish_with_frames(&mut owner, 2, udp::DEADLINE).await;
    assert!(
        captured(&mag, CLIENT_COMMAND)
            .payload
            .windows(14)
            .any(|s| s == b"readLiterature")
    );
    let del = SyncItemDeletePacket::decode(&captured(&mag, SYNC_ITEM_DELETE).payload).unwrap();
    assert_eq!(del.item_ids, [ids[1]]);
    let (_, dir) = server.shutdown_and_save().await;
    let w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(
        w.get_item(barricade_server::world::ItemId(ids[0] as u64))
            .is_some()
    );
    assert!(
        w.get_item(barricade_server::world::ItemId(ids[1] as u64))
            .is_none()
    );
}

#[tokio::test]
async fn zombie_thumps_strip_the_last_plank_before_damaging_window() {
    // A worn plank keeps the exercise inside one genuine cooldown window.
    // The full four-plank, 4000 HP case is covered independently above.
    let (dir, ids) = seed_with_condition(
        &["Base.Hammer", "Base.Plank", "Base.Nails", "Base.Nails"],
        |name| if name == "Base.Plank" { 1 } else { 100 },
    );
    let server = boot_config(dir, House, true).await;
    let (mut a, id) = join(&server, "alice").await;
    let list = ZombieListPacket::decode(&next(&mut a, ZOMBIE_LIST).await.payload).unwrap();
    assert_eq!(list.ids.len(), 28);
    equip(&mut a, id, 1, ids[0], true).await;
    equip(&mut a, id, 2, ids[1], false).await;
    start_house(&mut a, id, 3, plank(WINDOW), 2000).await;
    let added = next(&mut a, ADD_ITEM_TO_MAP).await;
    assert_eq!(dynamic_object(&added), (27, WINDOW, 2));
    let initial = i16::from_be_bytes(added.payload[4..6].try_into().unwrap());
    assert!((1..1000).contains(&initial));
    terminal(&mut a, 3, TimedAction::Done).await;
    let hit = |zombie_id| ThumpHit {
        zombie_id,
        target: Thumpable {
            position: [WINDOW.x as f32, WINDOW.y as f32, 0.0],
            object_index: 1,
        },
    };
    let one = ZombieHitThumpablePacket {
        hits: vec![hit(list.ids[0])],
    };
    a.send(&one.encode().unwrap().encode()).await;
    let damaged = next(&mut a, OBJECT_CHANGE).await;
    assert_eq!(&damaged.payload[13..18], &[0, 0, 0, 2, 10]);
    let remaining = i16::from_be_bytes(damaged.payload[18..20].try_into().unwrap());
    assert!((1..initial).contains(&remaining));
    let damage = initial - remaining;
    let more = (i32::from(remaining) + i32::from(damage) - 1) / i32::from(damage);
    assert!(more > 0 && more + 1 < list.ids.len() as i32);
    let packet = ZombieHitThumpablePacket {
        hits: list.ids[1..=more as usize]
            .iter()
            .copied()
            .map(hit)
            .collect(),
    };
    a.send(&packet.encode().unwrap().encode()).await;
    let remove = next(&mut a, REMOVE_ITEM_FROM_SQUARE).await;
    assert_eq!(
        RemoveItemFromSquarePacket::decode(&remove.payload)
            .unwrap()
            .object_index,
        2
    );
    let (_, dir) = server.shutdown_and_save().await;
    let w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let key = ObjectKey {
        square: WINDOW,
        object_index: 1,
    };
    let health = w.window_state(key).unwrap().health;
    assert_eq!(
        health, 50,
        "underlying window lost HP before its barricade broke"
    );
    let server = boot_config(dir, House, true).await;
    let (mut a, _) = join(&server, "alice").await;
    let zn = ZombieListPacket::decode(&next(&mut a, ZOMBIE_LIST).await.payload).unwrap();
    a.send(
        &ZombieHitThumpablePacket {
            hits: vec![hit(zn.ids[0])],
        }
        .encode()
        .unwrap()
        .encode(),
    )
    .await;
    let delta = SyncIsoObject::decode(&next(&mut a, SYNC_ISO_OBJECT).await.payload).unwrap();
    assert!(
        matches!(delta,SyncIsoObject::Window{square,health:h,..} if square==WINDOW && h<health)
    );
    server.stop().await;
}

fn nearby_native_tree(
    native: &barricade_server::chunks::NativeMapChunkProvider,
) -> (HouseTarget, TreeSpec) {
    let center = SPAWN.chunk_coord();
    let mut nearby = Vec::new();
    for x in center.x - 6..=center.x + 6 {
        for y in center.y - 6..=center.y + 6 {
            nearby.push(ChunkCoord { x, y });
        }
    }
    nearby.sort_by_key(|c| c.x.abs_diff(center.x) + c.y.abs_diff(center.y));
    for coord in nearby {
        let c = native.load_chunk(coord).unwrap();
        let data = barricade_formats::decode_zlib_stored(&c.wire_bytes).unwrap();
        if barricade_formats::verify_iso_chunk_42_23(&data)
            .unwrap()
            .tree_count
            == 0
        {
            continue;
        }
        let mut squares: Vec<_> = c
            .square_object_counts
            .into_iter()
            .filter(|(s, _)| s.z == 0)
            .collect();
        squares.sort_by_key(|(s, _)| (s.x.abs_diff(SPAWN.x) + s.y.abs_diff(SPAWN.y), s.x, s.y));
        for (square, count) in squares {
            for object_index in 0..count.min(128) {
                let key = ObjectKey {
                    square,
                    object_index: object_index as u8,
                };
                if let Some(tree) = native.tree_at(key) {
                    assert!(tree.health > 0 && tree.logs > 0);
                    return (
                        HouseTarget {
                            square,
                            object_index: object_index as i16,
                        },
                        tree,
                    );
                }
            }
        }
    }
    panic!("no native class-28 tree near the verified Muldraugh spawn");
}
#[tokio::test]
#[ignore = "requires local Project Zomboid 42.23.0 map"]
async fn fire_axe_fells_a_serialized_muldraugh_tree_over_udp() {
    let game = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
    let native =
        barricade_server::chunks::NativeMapChunkProvider::from_game_dir(&game, "Muldraugh, KY")
            .unwrap();
    let (tree, spec) = nearby_native_tree(&native);
    eprintln!("stock tree selected: {tree:?}, metadata {spec:?}");
    let (dir, ids) = seed(&["Base.Axe"]);
    let server = boot_config(dir, native, false).await;
    let (mut owner, id) = join(&server, "alice").await;
    let dest = tree.square.chunk_coord();
    if dest != SPAWN.chunk_coord() {
        let mut request = barricade_protocol::PacketWriter::new();
        request.write_bytes(&[134, 0, 41]);
        request.write_i32_be(1);
        request.write_i32_be(77);
        request.write_i32_be(dest.x);
        request.write_i32_be(dest.y);
        request.write_i64_be(0);
        owner.send(request.as_slice()).await;
        let mut got = std::collections::BTreeSet::new();
        loop {
            let part = next(&mut owner, SENT_CHUNK).await;
            let mut reader = part.reader();
            assert_eq!(reader.read_i32_be().unwrap(), 77);
            let n = reader.read_i32_be().unwrap();
            got.insert(reader.read_i32_be().unwrap());
            if got.len() == usize::try_from(n).unwrap() {
                break;
            }
        }
    }
    step(&mut owner, tree.square).await;
    equip(&mut owner, id, 1, ids[0], true).await;
    start_house(&mut owner, id, 2, HouseActionKind::ChopTree(tree), -1).await;
    let frames = finish_with_frames(&mut owner, 2, Duration::from_secs(30)).await;
    let rem =
        RemoveItemFromSquarePacket::decode(&captured(&frames, REMOVE_ITEM_FROM_SQUARE).payload)
            .unwrap();
    assert_eq!(
        (rem.square, rem.object_index),
        (tree.square, tree.object_index)
    );
    let sound = &captured(&frames, PLAY_WORLD_SOUND).payload;
    assert!(sound.windows(11).any(|s| s == b"FallingTree"));
    let objects: Vec<_> = frames
        .iter()
        .filter(|f| f.id == ADD_ITEM_TO_MAP)
        .map(dynamic_object)
        .collect();
    assert!(
        objects
            .iter()
            .any(|&(class, sq, _)| class == 6 && sq == tree.square)
    );
    assert_eq!(
        objects.iter().any(|&(class, _, _)| class == 0),
        spec.stump.is_some()
    );
    eprintln!(
        "native tree at {:?} index {}, HP {}, logs {}, stump {:?}",
        tree.square, tree.object_index, spec.health, spec.logs, spec.stump
    );
    server.stop().await;
}

#[tokio::test]
async fn window_sheet_add_toggle_remove_uses_one_dynamic_curtain() {
    let (dir, _) = seed(&["Base.Sheet"]);
    let server = boot(dir).await;
    let (mut owner, id) = join(&server, "alice").await;
    let (mut observer, _) = join(&server, "bob").await;
    let window = HouseTarget {
        square: WINDOW,
        object_index: BASE,
    };
    start_house(&mut owner, id, 1, HouseActionKind::AddSheet(window), 1000).await;
    let add = next(&mut owner, ADD_ITEM_TO_MAP).await;
    assert_eq!(
        next(&mut observer, ADD_ITEM_TO_MAP).await.payload,
        add.payload
    );
    let parsed = AddMapObjectPacket::decode(&add.payload).unwrap();
    assert_eq!(parsed.square, WINDOW);
    assert_eq!(parsed.object_index, 2);
    assert!(parsed.special);
    assert_eq!(
        parsed.object,
        HouseMapObject::Curtain {
            sprite_id: 2022,
            alternate_sprite_id: 2018,
            open: true,
            north: true,
            health: 1000,
            barricade_strength: 0
        }
    );
    terminal(&mut owner, 1, TimedAction::Done).await;
    let curtain = HouseTarget {
        square: WINDOW,
        object_index: 2,
    };
    start_house(
        &mut owner,
        id,
        2,
        HouseActionKind::OpenCloseCurtain(window),
        0,
    )
    .await;
    let toggle = next(&mut owner, SYNC_ISO_OBJECT).await;
    assert_eq!(
        next(&mut observer, SYNC_ISO_OBJECT).await.payload,
        toggle.payload
    );
    assert!(matches!(
        SyncIsoObject::decode(&toggle.payload).unwrap(),
        SyncIsoObject::Curtain {
            square: WINDOW,
            object_index: 2,
            open: false
        }
    ));
    terminal(&mut owner, 2, TimedAction::Done).await;
    start_house(
        &mut owner,
        id,
        3,
        HouseActionKind::RemoveSheet(curtain),
        1000,
    )
    .await;
    let removed = next(&mut owner, REMOVE_ITEM_FROM_SQUARE).await;
    assert_eq!(
        next(&mut observer, REMOVE_ITEM_FROM_SQUARE).await.payload,
        removed.payload
    );
    assert_eq!(
        RemoveItemFromSquarePacket::decode(&removed.payload).unwrap(),
        RemoveItemFromSquarePacket {
            square: WINDOW,
            object_index: 2
        }
    );
    terminal(&mut owner, 3, TimedAction::Done).await;
    let (_, dir) = server.shutdown_and_save().await;
    let mut world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    world.spawn_player(
        OnlineId(0),
        PeerId(1),
        "alice".into(),
        WorldPos {
            x: 10695.5,
            y: 9383.5,
            z: 0,
        },
    );
    assert_eq!(
        world
            .items_in_container(ContainerKey::PlayerInventory(OnlineId(0)))
            .iter()
            .filter(|i| i.full_type == "Base.Sheet")
            .count(),
        1
    );
}
