#![cfg(test)]

mod common;
#[path = "common/udp.rs"]
pub mod udp;

use barricade_core::{ChunkCoord, SquareCoord};
use barricade_formats::{
    ExtractedContainer, ExtractedDoor, ExtractedRoom, ItemCatalog, LootEntry, LootTables,
    ProceduralTable, RoomContainerLoot,
};
use barricade_protocol::packets::*;
use barricade_protocol::{PacketId, PacketReader, PacketWriter, packet_id};
use barricade_server::BoundServer;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider, LoadedChunk};
use barricade_server::config::ServerConfig;
use barricade_server::item_factory::ItemFactory;
use barricade_server::storage::WorldStore;
use barricade_server::world::{
    ContainerKey, DoorKey, ItemId, WORLD_DICT_FLAG_REMOVED, WORLD_DICT_FLAG_VANILLA, WorldState,
};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use udp::*;

const DOOR: DoorKey = DoorKey {
    square: SquareCoord {
        x: 10696,
        y: 9383,
        z: 0,
    },
    north: true,
};

fn door_request(y: i32, character: i16) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_bytes(&[134, 0, 122, 7, 1, 0, 0]);
    w.write_pz_string_i16("ISOpenCloseDoor").unwrap();
    w.write_pz_string_i16("").unwrap();
    w.write_i32_be(2);
    w.write_u8(1);
    w.write_pz_string_i16("character").unwrap();
    w.write_u8(8);
    w.write_i16_be(character);
    w.write_bytes(&[0, 1]);
    w.write_pz_string_i16("item").unwrap();
    w.write_bytes(&[7, 1, 0, 1]);
    w.write_i32_be(DOOR.square.x);
    w.write_i32_be(y);
    w.write_i8(0);
    w.finish().to_vec()
}

fn pickup(id: i16, item: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.write_bytes(&[134, 0, 120, 9, 1, 0, 0, 0, 0, 0, 1]);
    w.write_i32_be(item);
    w.write_u8(4);
    w.write_i32_be(DOOR.square.x);
    w.write_i32_be(DOOR.square.y);
    w.write_bytes(&[0, 0, 1, 0, 0, 7]);
    w.write_i16_be(id);
    w.write_u8(0);
    w.finish().to_vec()
}

async fn pickup_result(client: &mut Client, own: i16, item: i32) -> i16 {
    let first = client
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(first.payload[0], 9);
    let accepted = first.payload[1] == 2;
    if !accepted {
        // Loser receives immediate Reject while winner's timer runs, then observes container sync.
        assert_eq!(&first.payload[..], &[9, 0]);
    }
    let rem = client
        .game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
        .await;
    assert_eq!(&rem.payload[14..16], &[0, 1]);
    assert_eq!(&rem.payload[16..], &item.to_be_bytes());
    let add = client
        .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
        .await;
    assert_eq!(add.payload[0], 7);
    let owner = i16::from_be_bytes(add.payload[1..3].try_into().unwrap());
    assert_eq!(&add.payload[16..20], &item.to_be_bytes());
    assert_eq!(accepted, owner == own);
    if accepted {
        let done = client
            .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
            .await;
        assert_eq!(&done.payload[..2], &[9, 3]);
        assert_eq!(&done.payload[2..4], &own.to_be_bytes());
    }
    owner
}

#[tokio::test]
async fn milestone_shared_world_race_and_restart_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let mut seed = WorldState::default();
    seed.register_door(DOOR, false, false);
    let locked = DoorKey {
        square: SquareCoord {
            y: 9384,
            ..DOOR.square
        },
        ..DOOR
    };
    seed.register_door(locked, false, true);
    let chest = ContainerKey::WorldContainer {
        square: DOOR.square,
        index: 1,
    };
    let item = seed.mint_item("Base.Axe", 87, chest).unwrap();
    let wire_item = i32::try_from(item.0).unwrap();
    store.save(&seed, "barricade").unwrap();
    let config = || ServerConfig {
        strict_unknown_packets: true,
        ..ServerConfig::default()
    };
    let server = TestServer::start_in(config(), dir).await;
    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    let (a, b) = tokio::join!(
        alice.enter_world("alice", 10695.5, 169),
        bob.enter_world("bob", 10695.5, 39)
    );
    assert_ne!(a, b);
    let chest_id = ContainerId::ObjectContainer {
        square: DOOR.square,
        object_index: 1,
        container_index: 0,
    };
    for client in [&mut alice, &mut bob] {
        let items = client.items(chest_id.clone()).await;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item_id, wire_item);
        assert_eq!(items[0].condition, Some(87));
    }
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    let mut update = PacketWriter::new();
    update.write_bytes(&[134, 0, 13, 0, 99, 0]); // Untrusted player reference
    for v in [10696.5, 9383.5, 0.0, 0.5, 0.0, 0.0] {
        update.write_f32_be(v);
    }
    update.write_bytes(&[0, 64, 0, 1, 0]);
    update.write_f32_be(0.01);
    update.write_bytes(&[0, 255, 255]);
    alice.send(update.as_slice()).await;
    alice.game_reply(packet_id::SERVER_MAP).await;
    let moved = bob.game_reply(packet_id::PLAYER_UPDATE_RELIABLE).await;
    assert_eq!(&moved.payload[..2], &a.to_be_bytes());
    assert_eq!(&moved.payload[2..], &update.as_slice()[5..]);
    let mut unreliable = update.as_slice().to_vec();
    unreliable[2] = 14;
    alice.send(&unreliable).await;
    let moved = bob.game_reply(packet_id::PLAYER_UPDATE_UNRELIABLE).await;
    assert_eq!(&moved.payload[..2], &a.to_be_bytes());
    assert_eq!(&moved.payload[2..], &unreliable[5..]);
    let mut resync = vec![134, 0, 15];
    resync.extend_from_slice(&a.to_be_bytes());
    bob.send(&resync).await;
    bob.expect_remote("alice", a).await;
    bob.send(&[134, 0, 187]).await;
    let scores = bob.game_reply(packet_id::SCOREBOARD_UPDATE).await;
    let ScoreboardUpdate::Reply(mut names) = ScoreboardUpdate::decode(&scores.payload).unwrap()
    else {
        panic!()
    };
    names.sort();
    assert_eq!(
        names,
        [
            ("alice".into(), "alice".into(), 0),
            ("bob".into(), "bob".into(), 0)
        ]
    );

    for (y, character) in [(9384, a), (9385, a), (9383, b)] {
        alice.send(&door_request(y, character)).await;
        let reject = alice.game_reply(packet_id::NET_TIMED_ACTION).await;
        assert_eq!(&reject.payload[..2], &[7, 0]);
    }
    let mut invalid_floor = door_request(9383, b);
    *invalid_floor.last_mut().unwrap() = 32;
    bob.send(&invalid_floor).await;
    let reject = bob.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&reject.payload[..], &[7, 0, 0, b as u8]);
    alice.send(&door_request(9383, a)).await;
    let accept = alice.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&accept.payload[..2], &[7, 2]);
    assert_eq!(&accept.payload[4..], &[0; 8]);
    for client in [&mut alice, &mut bob] {
        let door = client.game_reply(packet_id::SYNC_ISO_OBJECT).await;
        assert_eq!(door.payload.len(), 28);
        assert_eq!(&door.payload[12..17], &[1, 1, 0, 17, 1]);
    }
    let done = alice.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&done.payload[..2], &[7, 3]);

    let mut fetch = vec![134, 0, 134, 0, 0];
    fetch.extend_from_slice(&pickup(0, wire_item)[15..29]);
    bob.send(&fetch).await;
    let fill = bob.items(chest_id).await;
    assert_eq!(fill.len(), 1);
    assert_eq!(fill[0].item_id, wire_item);
    assert_eq!(fill[0].condition, Some(87));

    // A client cannot address a second player's local slot to steal an item.
    alice.send(&pickup(2, wire_item)).await;
    assert_eq!(
        &alice.game_reply(packet_id::ITEM_TRANSACTION).await.payload[..],
        &[9, 0]
    );

    // Both clients use local slot zero, even when their online IDs differ.
    let take_a = pickup(0, wire_item);
    let take_b = pickup(0, wire_item);
    tokio::join!(alice.send(&take_a), bob.send(&take_b));
    let (owner_a, owner_b) = tokio::join!(
        pickup_result(&mut alice, a, wire_item),
        pickup_result(&mut bob, b, wire_item)
    );
    assert_eq!(owner_a, owner_b);
    assert!(owner_a == a || owner_a == b);
    alice.send(&pickup(0, wire_item + 1)).await;
    assert_eq!(
        &alice
            .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
            .await
            .payload[..],
        &[9, 0]
    );
    let (summary, dir) = server.shutdown_and_save().await;
    assert_eq!(summary.stats.rate_limited_drops, 0);
    assert!(summary.stats.unknown_packet_ids.is_empty());
    let assert_saved = || {
        let saved = store.load().unwrap().unwrap().world;
        assert!(saved.door_state(DOOR).unwrap().is_open);
        assert_eq!(saved.door_state(DOOR).unwrap().revision, 1);
        assert_eq!(saved.door_state(locked).unwrap().revision, 0);
        assert!(saved.items_in_container(chest).is_empty());
        for (name, id) in [("alice", a), ("bob", b)] {
            let profile = saved.profile(name).unwrap();
            assert_eq!(profile.inventory_items.contains(&item), owner_a == id);
            assert_eq!(profile.inventory_items.len(), usize::from(owner_a == id));
        }
    };
    assert_saved();
    let server = TestServer::start_in(config(), dir).await;
    let mut bob = server.connect().await;
    let mut alice = server.connect().await;
    let b2 = bob.enter_world("bob", 10695.5, 1).await;
    let a2 = alice.enter_world("alice", 10696.5, 1).await;
    let (winner, new_id) = if owner_a == a {
        (&mut alice, a2)
    } else {
        (&mut bob, b2)
    };
    let inventory = winner.items(ContainerId::PlayerInventory(new_id)).await;
    assert_eq!(inventory.len(), 1);
    assert_eq!(inventory[0].item_id, wire_item);
    for client in [&mut alice, &mut bob] {
        client.expect_open_door(DOOR.square, 1).await;
    }
    tokio::join!(
        alice.expect_remote("bob", b2),
        bob.expect_remote("alice", a2)
    );
    let query = ChunkObjectStateRequest {
        chunks: vec![DOOR.square.chunk_coord(), locked.square.chunk_coord()],
    };
    alice.send(&query.encode().unwrap().encode()).await;
    let door = alice.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(SyncIsoObjectPacket::decode(&door.payload).unwrap().is_open);
    let lock = alice.game_reply(packet_id::SYNC_ISO_OBJECT).await;
    assert!(SyncIsoObjectPacket::decode(&lock.payload).unwrap().locked);
    // Drop the recovered item, then pick it up as the other player.
    let (winner, other, other_id) = if owner_a == a {
        (&mut alice, &mut bob, b2)
    } else {
        (&mut bob, &mut alice, a2)
    };
    let floor = ContainerId::floor(DOOR.square);
    let inventory = ContainerId::PlayerInventory(0);
    transfer_success(
        winner,
        Some(other),
        inventory.clone(),
        floor.clone(),
        wire_item,
    )
    .await;
    other.request_items(floor.clone()).await;
    let map_item = other
        .game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
        .await;
    let decoded_ground = AddItemToMapPacket::decode(&map_item.payload).unwrap();
    assert_eq!(decoded_ground.item_id(), Some(wire_item));
    assert_eq!(decoded_ground.square, DOOR.square);
    let pickup = transfer_success(
        other,
        Some(winner),
        ContainerId::WorldObject {
            square: DOOR.square,
            world_item_id: wire_item,
        },
        inventory,
        -1,
    )
    .await;
    winner.send(&pickup.encode().unwrap().encode()).await;
    let reject = winner
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(&reject.payload[..], &[10, 0]);
    let (summary, _dir) = server.shutdown_and_save().await;
    assert_eq!(summary.peers_at_shutdown.len(), 2);
    let saved = store.load().unwrap().unwrap().world;
    assert!(saved.door_state(DOOR).unwrap().is_open);
    assert!(
        saved
            .items_in_container(ContainerKey::GroundSquare(DOOR.square))
            .is_empty()
    );
    for (name, id) in [("alice", a2), ("bob", b2)] {
        assert_eq!(
            saved.profile(name).unwrap().inventory_items.contains(&item),
            other_id == id
        );
    }
}

async fn transfer_success(
    actor: &mut Client,
    mut observer: Option<&mut Client>,
    source: ContainerId,
    destination: ContainerId,
    item_id: i32,
) -> ItemTransactionPacket {
    let to_ground = matches!(destination, ContainerId::Floor { .. });
    let from_ground = matches!(
        source,
        ContainerId::Floor { .. } | ContainerId::WorldObject { .. }
    );
    let request = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 10,
        player_id: 0,
        item_id,
        source,
        destination,
    });
    actor.send(&request.encode().unwrap().encode()).await;
    let accept = actor
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(&accept.payload[..2], &[10, 2]);
    if to_ground {
        let rem = actor
            .game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
            .await;
        if let Some(other) = &mut observer {
            assert_eq!(
                rem,
                other
                    .game_reply_skip_heartbeat(packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER)
                    .await
            );
        }
        let add_map = actor
            .game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
            .await;
        AddItemToMapPacket::decode(&add_map.payload).unwrap();
        if let Some(other) = &mut observer {
            assert_eq!(
                add_map,
                other
                    .game_reply_skip_heartbeat(packet_id::ADD_ITEM_TO_MAP)
                    .await
            );
        }
    } else if from_ground {
        let rem_sq = actor
            .game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
            .await;
        RemoveItemFromSquarePacket::decode(&rem_sq.payload).unwrap();
        if let Some(other) = &mut observer {
            assert_eq!(
                rem_sq,
                other
                    .game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
                    .await
            );
        }
        let _add = actor
            .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await;
    } else {
        for id in [
            packet_id::REMOVE_INVENTORY_ITEM_FROM_CONTAINER,
            packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER,
        ] {
            let reply = actor.game_reply_skip_heartbeat(id).await;
            if let Some(other) = &mut observer {
                assert_eq!(reply, other.game_reply_skip_heartbeat(id).await);
            }
        }
    }
    let done = actor
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(&done.payload[..2], &[10, 3]);
    request
}

struct SpawnChunk;

impl ChunkProvider for SpawnChunk {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        if coord != SPAWN.chunk_coord() {
            return None;
        }
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let door = |north, obj_index| ExtractedDoor {
            square: SPAWN,
            obj_index,
            north,
            sprite_name: "test_door".into(),
            double_door_index: None,
            garage_door_index: None,
        };
        let chest = |square| ExtractedContainer {
            square,
            obj_index: 3,
            index: 1,
            container_type: "crate".into(),
            sprite_name: "test_crate".into(),
        };
        Some(LoadedChunk {
            wire_bytes: self.get_chunk_wire_bytes(coord)?.into(),
            doors: vec![door(false, 128), door(true, 6)],
            containers: vec![
                chest(SquareCoord { x: 10694, ..SPAWN }),
                chest(SquareCoord { z: 1, ..SPAWN }),
                chest(SPAWN),
            ],
            windows: Vec::new(),
            stoves: Vec::new(),
            light_switches: Vec::new(),
            square_object_counts: HashMap::new(),
            rooms: Vec::new(),
            square_rooms: HashMap::new(),
        })
    }
}

async fn enter_spawn_world(
    dir: common::TestDir,
    bind_addr: SocketAddr,
) -> (TestServer, Client, i16) {
    let mut server = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    server.set_chunk_provider(SpawnChunk);
    let server = TestServer::launch(server, dir);
    let mut client = server.connect().await;
    let player = client.enter_world("alice", 10695.5, 1).await;
    (server, client, player)
}

#[tokio::test]
async fn spawn_chunk_loot_and_world_state_survive_udp_restarts() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let (server, mut client, player) = enter_spawn_world(dir, LOCAL.parse().unwrap()).await;
    let addr = server.addr;
    let chest = ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 3,
        container_index: 1,
    };
    let floor = ContainerId::floor(SPAWN);
    let starter = client.items(chest.clone()).await;
    assert_eq!(starter.len(), 2);
    assert_eq!((starter[0].item_id, starter[1].item_id), (1, 2));
    assert!(starter.iter().all(|item| item.stack_ids.is_empty()));
    let (axe, _bandage) = starter.split_at(1);
    // Stock sends the complete grid immediately after PlayerConnect. A second
    // additive inventory update here triggers "Dupe item ID" for both items.
    let center = SPAWN.chunk_coord();
    let full = ChunkObjectStateRequest {
        chunks: (-6..=6)
            .flat_map(|x| {
                (-6..=6).map(move |y| ChunkCoord {
                    x: center.x + x,
                    y: center.y + y,
                })
            })
            .collect(),
    };
    client.send(&full.encode().unwrap().encode()).await;
    // Cancel a batch that was already sent, while moving across a chunk edge.
    client.send(&[134, 0, 42, 0, 0, 0, 1, 0, 0, 0, 0]).await;
    client.send(&[134, 0, 187]).await;
    client.game_reply(packet_id::SCOREBOARD_UPDATE).await;
    client.request_items(chest.clone()).await;
    assert_eq!(client.items(chest.clone()).await, starter);

    let wait = b"\x86\0\x7a\x06\x01\0\0\0\x14ISWaitWhileGettingUp\0\0\0\0\0\x01\x01\0\x09character\x08\0\0\0";
    client.send(wait).await;
    let accept = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&accept.payload[..2], &[6, 2]);
    assert_eq!(&accept.payload[4..], &(-1i64).to_be_bytes());
    let done = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&done.payload[..2], &[6, 3]);

    let open = NetTimedActionPacket {
        transaction_id: 7,
        player_ref: 0,
        action: TimedAction::OpenCloseDoor {
            character_id: player,
            square: SPAWN,
            object_index: 6,
        },
    };
    client.send(&open.encode().unwrap().encode()).await;
    let accept = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&accept.payload[..2], &[7, 2]);
    client.expect_open_door(SPAWN, 6).await;
    let done = client.game_reply(packet_id::NET_TIMED_ACTION).await;
    assert_eq!(&done.payload[..2], &[7, 3]);
    transfer_success(&mut client, None, chest.clone(), floor.clone(), 2).await;

    let (_, dir) = server.shutdown_and_save().await;
    client.expect_server_quit_and_disconnect().await;
    let saved = store.load().unwrap().unwrap().world;
    let key = |north| DoorKey {
        square: SPAWN,
        north,
    };
    let door = saved.door_state(key(true)).unwrap();
    assert!(door.is_open);
    assert_eq!((door.object_index, door.revision), (6, 1));
    assert!(saved.door_state(key(false)).is_none());
    assert_eq!(saved.get_item(ItemId(2)).unwrap().full_type, "Base.Bandage");
    let chest_key = ContainerKey::WorldContainer {
        square: SPAWN,
        index: u16::from_le_bytes([3, 1]),
    };
    let remaining = saved.items_in_container(chest_key);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, ItemId(1));
    assert_eq!(remaining[0].full_type, "Base.Axe");

    let (server, mut client, _) = enter_spawn_world(dir, addr).await;
    client.expect_open_door(SPAWN, 6).await;
    assert_eq!(client.items(chest.clone()).await, axe);
    let ground_sync =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync.item_id(), Some(2));
    assert_eq!(ground_sync.square, SPAWN);
    let query = ChunkObjectStateRequest {
        chunks: vec![SPAWN.chunk_coord()],
    };
    client.send(&query.encode().unwrap().encode()).await;
    client.expect_open_door(SPAWN, 6).await;
    assert_eq!(client.items(chest.clone()).await, axe);
    let ground_sync2 =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync2.item_id(), Some(2));
    client.request_items(chest.clone()).await;
    assert_eq!(client.items(chest.clone()).await, axe);
    let take = transfer_success(
        &mut client,
        None,
        chest.clone(),
        ContainerId::PlayerInventory(0),
        1,
    )
    .await;
    client.send(&take.encode().unwrap().encode()).await;
    let rejected = client.game_reply(packet_id::ITEM_TRANSACTION).await;
    assert_eq!(&rejected.payload[..], &[10, 0]);
    // Stock echoes a two-byte cancellation after Reject.
    client.send(&rejected.encode()).await;

    // Reloading an occupied chunk must not refill its emptied container.
    client.stream_chunks(1).await;
    client.expect_open_door(SPAWN, 6).await;
    let ground_sync3 =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync3.item_id(), Some(2));
    let (_, dir) = server.shutdown_and_save().await;
    client.expect_server_quit_and_disconnect().await;

    let (server, mut client, player) = enter_spawn_world(dir, addr).await;
    assert_eq!(
        client.items(ContainerId::PlayerInventory(player)).await,
        axe
    );
    client.expect_open_door(SPAWN, 6).await;
    let ground_sync4 =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync4.item_id(), Some(2));
    client.request_items(chest).await;
    client.request_items(floor).await;
    let ground_sync5 =
        AddItemToMapPacket::decode(&client.game_reply(packet_id::ADD_ITEM_TO_MAP).await.payload)
            .unwrap();
    assert_eq!(ground_sync5.item_id(), Some(2));
    let (_, _dir) = server.shutdown_and_save().await;
    client.expect_server_quit_and_disconnect().await;
    let saved = store.load().unwrap().unwrap().world;
    assert!(saved.items_in_container(chest_key).is_empty());
    assert_eq!(
        saved.profile("alice").unwrap().inventory_items,
        [ItemId(1)].into()
    );
    assert_eq!(
        saved.get_item(ItemId(2)).unwrap().location,
        ContainerKey::GroundSquare(SPAWN)
    );
    assert!(saved.get_item(ItemId(3)).is_none());
}

struct MultiClassLootChunk {
    fridge_square: SquareCoord,
}

impl ChunkProvider for MultiClassLootChunk {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        let center = SPAWN.chunk_coord();
        let neighbor = ChunkCoord {
            x: center.x + 1,
            y: center.y,
        };
        if coord != center && coord != neighbor {
            return None;
        }
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        let wire_bytes = self.get_chunk_wire_bytes(coord)?.into();
        let center = SPAWN.chunk_coord();
        if coord == center {
            return Some(LoadedChunk {
                wire_bytes,
                doors: Vec::new(),
                containers: vec![ExtractedContainer {
                    square: SPAWN,
                    obj_index: 3,
                    index: 0,
                    container_type: "counter".into(),
                    sprite_name: "test_counter".into(),
                }],
                windows: Vec::new(),
                stoves: Vec::new(),
                light_switches: Vec::new(),
                square_object_counts: HashMap::new(),
                rooms: vec![ExtractedRoom {
                    room_id: 1,
                    name: "kitchen".into(),
                    z: 0,
                    square_count: 16,
                }],
                square_rooms: HashMap::new(),
            });
        }
        Some(LoadedChunk {
            wire_bytes,
            doors: Vec::new(),
            containers: vec![ExtractedContainer {
                square: self.fridge_square,
                obj_index: 2,
                index: 0,
                container_type: "fridge".into(),
                sprite_name: "test_fridge".into(),
            }],
            windows: Vec::new(),
            stoves: Vec::new(),
            light_switches: Vec::new(),
            square_object_counts: HashMap::new(),
            rooms: vec![ExtractedRoom {
                room_id: 2,
                name: "kitchen".into(),
                z: 0,
                square_count: 20,
            }],
            square_rooms: HashMap::new(),
        })
    }
}

fn synthetic_kitchen_loot_tables() -> LootTables {
    let mut tables = LootTables::default();
    tables.procedural.insert(
        "KitchenFridge".into(),
        ProceduralTable {
            name: "KitchenFridge".into(),
            rolls: 2,
            items: vec![LootEntry {
                item_type: "Base.Apple".into(),
                weight: 100.0,
            }],
        },
    );
    tables.rooms.insert(
        ("kitchen".into(), "fridge".into()),
        RoomContainerLoot {
            room: "kitchen".into(),
            container: "fridge".into(),
            procedural_lists: vec![("KitchenFridge".into(), 100.0)],
            direct_rolls: 0,
            direct_items: Vec::new(),
        },
    );
    tables
}

async fn request_two_chunks(client: &mut Client, first: ChunkCoord, second: ChunkCoord) {
    let mut batch = PacketWriter::new();
    batch.write_bytes(&[134, 0, 41]);
    batch.write_i32_be(2);
    for (req_id, coord) in [(0, first), (1, second)] {
        batch.write_i32_be(req_id);
        batch.write_i32_be(coord.x);
        batch.write_i32_be(coord.y);
        batch.write_i64_be(0);
    }
    client.send(batch.as_slice()).await;
    client.receive_chunks(2).await;
}

async fn race_ground_pickup(client: &mut Client, own: i16, item: i32) -> Option<i16> {
    let first = client
        .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
        .await;
    assert_eq!(first.payload[0], 11);
    let accepted = first.payload[1] == 2;
    if !accepted {
        assert_eq!(&first.payload[..], &[11, 0]);
    }
    let rem_sq = client
        .game_reply_skip_heartbeat(packet_id::REMOVE_ITEM_FROM_SQUARE)
        .await;
    RemoveItemFromSquarePacket::decode(&rem_sq.payload).unwrap();
    if accepted {
        let add = client
            .game_reply_skip_heartbeat(packet_id::ADD_INVENTORY_ITEM_TO_CONTAINER)
            .await;
        assert_eq!(add.payload[0], 7);
        let owner = i16::from_be_bytes(add.payload[1..3].try_into().unwrap());
        assert_eq!(owner, own);
        assert_eq!(&add.payload[16..20], &item.to_be_bytes());
        let done = client
            .game_reply_skip_heartbeat(packet_id::ITEM_TRANSACTION)
            .await;
        assert_eq!(&done.payload[..2], &[11, 3]);
        Some(owner)
    } else {
        None
    }
}

#[tokio::test]
async fn multi_class_loot_transfer_race_and_restart_no_reseed_over_udp() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);
    let center = SPAWN.chunk_coord();
    let neighbor = ChunkCoord {
        x: center.x + 1,
        y: center.y,
    };
    let fridge_square = SquareCoord {
        x: neighbor.x * 8 + 2,
        y: neighbor.y * 8 + 2,
        z: 0,
    };
    let chest_key = ContainerKey::WorldContainer {
        square: SPAWN,
        index: u16::from_le_bytes([3, 0]),
    };
    let fridge_key = ContainerKey::WorldContainer {
        square: fridge_square,
        index: u16::from_le_bytes([2, 0]),
    };

    // Pre-seed the spawn counter with 6 distinct item classes and mark only the spawn chunk seeded.
    // The neighbor chunk remains unseeded so BoundServer rolls real LootTables into its fridge live!
    let mut initial = WorldState::default();
    let food_id = initial.mint_item("Base.Apple", 100, chest_key).unwrap();
    let weapon_id = initial.mint_item("Base.Axe", 100, chest_key).unwrap();
    let lit_id = initial.mint_item("Base.Book", 100, chest_key).unwrap();
    let cloth_id = initial
        .mint_item("Base.Trousers_Denim", 100, chest_key)
        .unwrap();
    let drain_id = initial
        .mint_item("Base.WaterBottle", 100, chest_key)
        .unwrap();
    let bag_id = initial
        .mint_item("Base.Bag_DuffelBag", 100, chest_key)
        .unwrap();
    initial.mark_loot_chunk_seeded(center);
    store.save(&initial, "barricade").unwrap();

    let spawn_bound = |save_dir: std::path::PathBuf| async move {
        let mut server = BoundServer::bind(ServerConfig {
            save_dir,
            bind_addr: LOCAL.parse().unwrap(),
            strict_unknown_packets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        server.set_chunk_provider(MultiClassLootChunk { fridge_square });
        server.set_loot_tables(Some(synthetic_kitchen_loot_tables()));
        server
    };

    let bound = spawn_bound(dir.0.clone()).await;
    let server = TestServer::launch(bound, dir);

    let (mut alice, mut bob) = tokio::join!(server.connect(), server.connect());
    // Enter world while streaming both `center` (6 multi-class items) and `neighbor` (live fridge loot).
    alice.phase_one("alice", true).await;
    request_two_chunks(&mut alice, center, neighbor).await;
    // Finish alice's spawn & connect.
    let mut create_alice = PacketWriter::new();
    create_alice.write_bytes(&[134, 0, 5, 0]);
    create_alice.write_pz_string_i16("Muldraugh, KY").unwrap();
    create_alice.write_i32_be(1);
    for field in ["alice", "Test", "Kate"] {
        create_alice.write_pz_string_i16(field).unwrap();
    }
    create_alice.write_i32_be(1);
    create_alice.write_pz_string_i16("base:unemployed").unwrap();
    create_alice.write_i32_be(0);
    create_alice.write_i32_be(0);
    create_alice.write_pz_string_i16("VoiceFemale").unwrap();
    create_alice.write_f32_be(0.0);
    create_alice.write_i32_be(0);
    create_alice.write_i16_be(2);
    for (slot, item, texture) in [
        ("base:belt", "Belt2", "Item_Belt"),
        ("base:pants", "Trousers_Denim", "Item_TrousersDenimBlue"),
    ] {
        for field in [slot, item, texture] {
            create_alice.write_pz_string_i16(field).unwrap();
        }
        for _ in 0..4 {
            create_alice.write_f32_be(1.0);
        }
        create_alice.write_i32_be(0);
        create_alice.write_i32_be(-1);
        for _ in 0..4 {
            create_alice.write_f32_be(1.0);
        }
    }
    create_alice.write_bytes(&[0; 11]);
    create_alice.write_i16_be(0);
    alice.send(create_alice.as_slice()).await;
    alice.game_reply(packet_id::CREATE_PLAYER).await;
    alice.game_reply(packet_id::META_DATA).await;
    alice.game_reply(packet_id::CLIMATE_MANAGER).await;
    alice.finish_loading().await;
    alice.send(&[134, 0, 6, 0, 13]).await;
    alice.game_reply(PacketId(269)).await;
    for _ in 0..5 {
        alice.game_reply(PacketId(270)).await;
        alice.game_reply(PacketId(275)).await;
    }
    alice.game_reply(PacketId(277)).await;
    let local_a = alice.game_reply(packet_id::CONNECTED_PLAYER).await;
    let a = i16::from_be_bytes(local_a.payload[3..5].try_into().unwrap());
    alice.game_reply(packet_id::PLAYER_ROLE).await;
    alice.game_reply(packet_id::SERVER_MAP).await;
    alice.game_reply(packet_id::CLIMATE_MANAGER).await;
    alice.game_reply(packet_id::SYNC_CLOCK).await;
    alice.game_reply(packet_id::META_DATA).await;

    let chest_cid = ContainerId::ObjectContainer {
        square: SPAWN,
        object_index: 3,
        container_index: 0,
    };
    let fridge_cid = ContainerId::ObjectContainer {
        square: fridge_square,
        object_index: 2,
        container_index: 0,
    };

    // Initial sync delivers chest (6 items) and neighbor fridge (2 rolled apples) in sorted ContainerKey order.
    let initial_chest = alice.items(chest_cid.clone()).await;
    assert_eq!(initial_chest.len(), 6);
    let initial_fridge = alice.items(fridge_cid.clone()).await;
    assert_eq!(initial_fridge.len(), 2);
    let fridge_item_ids: Vec<i32> = initial_fridge.iter().map(|i| i.item_id).collect();

    // Connect bob so both players observe transfers and race for dropped Food.
    let b = bob.enter_world("bob", 10695.5, 1).await;
    assert_eq!(bob.items(chest_cid.clone()).await.len(), 6);
    assert_eq!(bob.items(fridge_cid.clone()).await.len(), 2);
    tokio::join!(alice.expect_remote("bob", b), bob.expect_remote("alice", a));

    // Verify explicit 0x0086 RequestItemsForContainer returns all 6 multi-class items cleanly.
    alice.request_items(chest_cid.clone()).await;
    let fetched = alice.items(chest_cid.clone()).await;
    assert_eq!(fetched.len(), 6);
    let fetched_ids: Vec<i32> = fetched.iter().map(|i| i.item_id).collect();
    assert_eq!(
        fetched_ids,
        vec![
            food_id.0 as i32,
            weapon_id.0 as i32,
            lit_id.0 as i32,
            cloth_id.0 as i32,
            drain_id.0 as i32,
            bag_id.0 as i32,
        ]
    );

    // Alice takes Food (Apple) and Literature (Book) into inventory, and empties the neighbor fridge.
    let inv = ContainerId::PlayerInventory(0);
    transfer_success(
        &mut alice,
        Some(&mut bob),
        chest_cid.clone(),
        inv.clone(),
        food_id.0 as i32,
    )
    .await;
    transfer_success(
        &mut alice,
        Some(&mut bob),
        chest_cid.clone(),
        inv.clone(),
        lit_id.0 as i32,
    )
    .await;
    for &fid in &fridge_item_ids {
        transfer_success(
            &mut alice,
            Some(&mut bob),
            fridge_cid.clone(),
            inv.clone(),
            fid,
        )
        .await;
    }

    // Alice drops Food on ground (0x09), then Alice and Bob race to pick it up via WorldObject (0x02) sentinel!
    let ground = ContainerId::floor(SPAWN);
    transfer_success(
        &mut alice,
        Some(&mut bob),
        inv.clone(),
        ground,
        food_id.0 as i32,
    )
    .await;

    let grab = ItemTransactionPacket::Request(ItemTransfer {
        transaction_id: 11,
        player_id: 0,
        item_id: -1,
        source: ContainerId::WorldObject {
            square: SPAWN,
            world_item_id: food_id.0 as i32,
        },
        destination: inv,
    })
    .encode()
    .unwrap()
    .encode();
    tokio::join!(alice.send(&grab), bob.send(&grab));
    let (owner_a, owner_b) = tokio::join!(
        race_ground_pickup(&mut alice, a, food_id.0 as i32),
        race_ground_pickup(&mut bob, b, food_id.0 as i32)
    );
    let winner_id = match (owner_a, owner_b) {
        (Some(id), None) | (None, Some(id)) => id,
        other => panic!("expected exactly one ground pickup winner, got {other:?}"),
    };
    assert!(winner_id == a || winner_id == b);

    // Shutdown cleanly and verify world.barricadedb v4 persisted both seeded chunks and exact ownership.
    let (_, dir) = server.shutdown_and_save().await;
    let saved_before_restart = store.load().unwrap().unwrap().world;
    assert!(saved_before_restart.is_loot_chunk_seeded(center));
    assert!(saved_before_restart.is_loot_chunk_seeded(neighbor));
    assert!(
        saved_before_restart
            .items_in_container(fridge_key)
            .is_empty()
    );
    assert_eq!(saved_before_restart.items_in_container(chest_key).len(), 4);

    // Restart BoundServer against the SAME save_dir and SAME LootTables -> ZERO re-seeding!
    let bound2 = spawn_bound(dir.0.clone()).await;
    let server2 = TestServer::launch(bound2, dir);
    let mut alice2 = server2.connect().await;
    assert!(alice2.phase_one("alice", true).await.is_some());
    request_two_chunks(&mut alice2, center, neighbor).await;
    alice2.finish_loading().await;
    alice2.send(&[134, 0, 6, 0, 13]).await;
    alice2.game_reply(PacketId(269)).await;
    for _ in 0..5 {
        alice2.game_reply(PacketId(270)).await;
        alice2.game_reply(PacketId(275)).await;
    }
    alice2.game_reply(PacketId(277)).await;
    let local_a2 = alice2.game_reply(packet_id::CONNECTED_PLAYER).await;
    let a2 = i16::from_be_bytes(local_a2.payload[3..5].try_into().unwrap());
    alice2.game_reply(packet_id::PLAYER_ROLE).await;
    alice2.game_reply(packet_id::SERVER_MAP).await;
    alice2.game_reply(packet_id::CLIMATE_MANAGER).await;
    alice2.game_reply(packet_id::SYNC_CLOCK).await;
    alice2.game_reply(packet_id::META_DATA).await;
    alice2.game_reply(packet_id::PLAYER_STATS).await;

    // Restored inventory arrives first, then the remaining 4 items in chest (fridge is NOT sent because empty!).
    let restored_inv = alice2.items(ContainerId::PlayerInventory(a2)).await;
    let expected_alice_items = if winner_id == a { 4 } else { 3 }; // Book + 2 fridge apples (+ Apple if alice won)
    assert_eq!(restored_inv.len(), expected_alice_items);
    let restored_chest = alice2.items(chest_cid.clone()).await;
    assert_eq!(restored_chest.len(), 4);

    // Explicit 0x0086 on emptied fridge must NOT produce any items, and 0x0086 on chest returns the 4 remaining items.
    alice2.request_items(fridge_cid).await;
    alice2.request_items(chest_cid.clone()).await;
    assert_eq!(alice2.items(chest_cid).await.len(), 4);

    let (_, _dir) = server2.shutdown_and_save().await;
    let final_world = store.load().unwrap().unwrap().world;
    assert!(final_world.is_loot_chunk_seeded(center));
    assert!(final_world.is_loot_chunk_seeded(neighbor));
    assert!(final_world.items_in_container(fridge_key).is_empty());
    assert_eq!(final_world.items_in_container(chest_key).len(), 4);

    // Verify every single item ID (1..=8) exists exactly once across chest + alice + bob.
    let mut seen = std::collections::BTreeSet::new();
    for item in final_world.items_in_container(chest_key) {
        assert!(seen.insert(item.id));
    }
    for name in ["alice", "bob"] {
        for &id in &final_world.profile(name).unwrap().inventory_items {
            assert!(seen.insert(id), "duplicate item {id:?}");
        }
    }
    assert_eq!(seen.len(), 8);
    assert!(final_world.get_item(ItemId(9)).is_none());
}

fn parse_wire_world_dict(details: &[u8]) -> (i16, BTreeMap<String, (i16, u8)>) {
    let wd_start = details
        .windows(12)
        .position(|w| w == b"\0\npz-vanilla")
        .unwrap()
        - 19;
    let mut r = PacketReader::new(&details[wd_start..]);
    let dict_len = r.read_u32_be().unwrap() as usize;
    assert_eq!(dict_len, r.remaining());
    assert_eq!(r.read_i32_be().unwrap(), 1);
    let next_info_id = r.read_i16_be().unwrap();
    assert_eq!(r.read_u8().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 0);
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "pz-vanilla");
    assert_eq!(r.read_i32_be().unwrap(), 1);
    assert_eq!(r.read_pz_string_i16().unwrap(), "Base");
    let count = r.read_i32_be().unwrap() as usize;
    let mut out = BTreeMap::new();
    for _ in 0..count {
        let id = r.read_i16_be().unwrap();
        assert_eq!(r.read_u8().unwrap(), 0);
        let short = r.read_pz_string_i16().unwrap();
        let flags = r.read_u8().unwrap();
        out.insert(format!("Base.{short}"), (id, flags));
    }
    (next_info_id, out)
}

#[tokio::test]
async fn world_dictionary_v4_persists_ids_across_mod_changes_and_legacy_v3_upgrade() {
    let dir = common::TestDir::new();
    let store = WorldStore::new(&dir.0);

    // 1. Seed a v4 world with initial catalog (Base.Axe, Base.Bandage, Base.LegacyWidget).
    let mut cat1 = ItemCatalog::new();
    cat1.ingest_script_str(
        r#"
module Base {
    item Axe { ItemType = base:weapon, Weight = 3.0, }
    item Bandage { ItemType = base:normal, Weight = 0.1, }
    item LegacyWidget { ItemType = base:normal, Weight = 0.5, }
}
"#,
    )
    .unwrap();
    let mut world = WorldState::default();
    world
        .reconcile_world_dictionary(cat1.stock_42_23_order())
        .unwrap();
    let axe_id = world
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.Axe")
        .unwrap()
        .id;
    let legacy_id = world
        .world_dict()
        .iter()
        .find(|e| e.full_type == "Base.LegacyWidget")
        .unwrap()
        .id;
    store.save(&world, "barricade").unwrap();

    // 2. Simulate restart after mod update: add alphabetically-earlier "Base.AAA_ModItem",
    // remove "Base.LegacyWidget" -> Base.Axe ID must NOT shift, LegacyWidget stays tombstoned (0x08).
    let mut cat2 = ItemCatalog::new();
    cat2.ingest_script_str(
        r#"
module Base {
    item AAA_ModItem { ItemType = base:normal, Weight = 0.2, }
    item Axe { ItemType = base:weapon, Weight = 3.0, }
    item Bandage { ItemType = base:normal, Weight = 0.1, }
}
"#,
    )
    .unwrap();
    let mut reloaded = store.load().unwrap().unwrap().world;
    assert!(
        reloaded
            .reconcile_world_dictionary(cat2.stock_42_23_order())
            .unwrap()
    );
    store.save(&reloaded, "barricade").unwrap();

    let persisted = store.load().unwrap().unwrap().world;
    let factory = ItemFactory::from_catalog_and_world_dict(
        cat2,
        persisted.world_dict(),
        persisted.next_dict_info_id(),
    )
    .unwrap();
    assert_eq!(factory.registry_id("Base.Axe"), Some(axe_id));
    assert_eq!(factory.registry_id("Base.AAA_ModItem"), Some(3));
    assert_eq!(
        factory.registry_id("Base.LegacyWidget"),
        None,
        "tombstoned removed item must not resolve as active"
    );

    // Confirm wire 0x002B/0 preserves exact IDs + tombstone flag 0x08!
    let wire_details = connection_details_with_dictionary(
        8,
        factory.next_dict_info_id(),
        factory.wire_dict_entries().unwrap(),
    )
    .unwrap();
    let (wire_next, wire_map) = parse_wire_world_dict(&wire_details);
    assert_eq!(wire_next, 4);
    assert_eq!(wire_map["Base.Axe"], (axe_id, WORLD_DICT_FLAG_VANILLA));
    assert_eq!(wire_map["Base.AAA_ModItem"], (3, WORLD_DICT_FLAG_VANILLA));
    assert_eq!(
        wire_map["Base.LegacyWidget"],
        (legacy_id, WORLD_DICT_FLAG_VANILLA | WORLD_DICT_FLAG_REMOVED)
    );

    // 3. Verify live BoundServer persists v4 WorldDictionary on shutdown and serves identical IDs on restart.
    let dir2 = common::TestDir::new();
    let store2 = WorldStore::new(&dir2.0);
    let server1 = TestServer::start_in(
        ServerConfig {
            strict_unknown_packets: true,
            ..ServerConfig::default()
        },
        dir2,
    )
    .await;
    let mut c1 = server1.connect().await;
    c1.begin_login("alice", true).await;
    for _ in 0..4 {
        c1.game_reply(packet_id::SPAWN_REGION).await;
    }
    let details1 = c1.receive_resource(DataSection::ConnectionDetails).await;
    let (next1, map1) = parse_wire_world_dict(&details1);
    assert!(map1.contains_key("Base.Axe"));
    let (_summary, dir2) = server1.shutdown_and_save().await;

    let saved_v4 = store2.load().unwrap().unwrap().world;
    assert_eq!(saved_v4.next_dict_info_id(), next1);
    assert_eq!(saved_v4.world_dict().len(), map1.len());

    let server2 = TestServer::start_in(
        ServerConfig {
            strict_unknown_packets: true,
            ..ServerConfig::default()
        },
        dir2,
    )
    .await;
    let mut c2 = server2.connect().await;
    c2.begin_login("alice", true).await;
    for _ in 0..4 {
        c2.game_reply(packet_id::SPAWN_REGION).await;
    }
    let details2 = c2.receive_resource(DataSection::ConnectionDetails).await;
    let (next2, map2) = parse_wire_world_dict(&details2);
    assert_eq!(next2, next1);
    assert_eq!(map2, map1);
    let (_summary, _dir2) = server2.shutdown_and_save().await;
}
