#![cfg(test)]

//! Headless Build 42.23 door destruction, including mutable square-list indices.

mod common;
#[path = "common/udp.rs"]
pub mod udp;

use barricade_core::{ChunkCoord, SquareCoord, WorldPos};
use barricade_formats::{ExtractedDoor, ExtractedWindow};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, PacketId, WireEnvelope};
use barricade_server::BoundServer;
use barricade_server::chunks::{
    ChunkProvider, FlatWorldChunkProvider, LoadedChunk, NativeMapChunkProvider,
};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{DoorKey, ObjectKey};
use udp::{Client, LOCAL, SPAWN, TestServer};

// Muldraugh bedroom door at base index 4 (native-map check in chunks.rs).
// A second door and a window after it expose erroneous duplicate/index-shift removals.
const SQUARE: SquareCoord = SquareCoord { y: 9381, ..SPAWN };

struct House(Option<NativeMapChunkProvider>);

impl ChunkProvider for House {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn load_chunk(&self, coord: ChunkCoord) -> Option<LoadedChunk> {
        if let Some(native) = &self.0 {
            return native.load_chunk(coord);
        }
        let mut chunk = FlatWorldChunkProvider.load_chunk(coord)?;
        if coord == SQUARE.chunk_coord() {
            for (obj_index, north) in [(4, true), (5, false)] {
                chunk.doors.push(ExtractedDoor {
                    square: SQUARE,
                    obj_index,
                    north,
                    sprite_name: "fixtures_doors_01_0".into(),
                    double_door_index: None,
                    garage_door_index: None,
                });
            }
            chunk.windows.push(ExtractedWindow {
                square: SQUARE,
                obj_index: 6,
                north: true,
                perma_locked: false,
                sprite_name: "fixtures_windows_01_0".into(),
            });
        }
        Some(chunk)
    }

    fn zombie_spawns(&self, coord: ChunkCoord) -> Vec<(WorldPos, i32)> {
        if coord != SQUARE.chunk_coord() {
            return Vec::new();
        }
        (0..28)
            .map(|id| {
                (
                    WorldPos {
                        x: 10695.5,
                        y: 9381.5,
                        z: 0,
                    },
                    17 + id,
                )
            })
            .collect()
    }
}

async fn start(dir: common::TestDir, native: Option<NativeMapChunkProvider>) -> TestServer {
    let mut bound = BoundServer::bind(ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr: LOCAL.parse().unwrap(),
        zombies_enabled: true,
        max_active_zombies: 28,
        sandbox: [("ZombieLore.Strength".into(), "1".into())].into(),
        ..Default::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(House(native));
    TestServer::launch(bound, dir)
}

async fn until(client: &mut Client, id: PacketId) -> GamePacketFrame {
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            if let WireEnvelope::Game(frame) = client.receive_app().await
                && frame.id == id
            {
                return frame;
            }
        }
    })
    .await
    .unwrap()
}

async fn strike(client: &mut Client, targets: impl Iterator<Item = (i16, i32)>) {
    let hits = targets
        .map(|(zombie_id, object_index)| ThumpHit {
            zombie_id,
            target: Thumpable {
                position: [10695.0, 9381.0, 0.0],
                object_index,
            },
        })
        .collect();
    client
        .send(&ZombieHitThumpablePacket { hits }.encode().unwrap().encode())
        .await;
}

async fn removals(client: &mut Client) {
    for index in [5, 4] {
        let frame = until(client, REMOVE_ITEM_FROM_SQUARE).await;
        assert_eq!(
            frame.payload.as_ref(),
            &[0, 0, 0x29, 0xc7, 0, 0, 0x24, 0xa5, 0, 0, index]
        );
    }
}

#[tokio::test]
#[ignore = "requires local Project Zomboid 42.23.0"]
async fn zombie_thumps_remove_the_stock_muldraugh_bedroom_door() {
    let game = std::path::PathBuf::from(std::env::var_os("PZ_GAME_DIR").unwrap());
    let native = NativeMapChunkProvider::from_game_dir(&game, "Muldraugh, KY").unwrap();
    let chunk = native.load_chunk(SQUARE.chunk_coord()).unwrap();
    assert!(
        chunk
            .doors
            .iter()
            .any(|d| d.square == SQUARE && d.north && d.obj_index == 4)
    );
    let server = start(common::TestDir::new(), Some(native)).await;
    let mut owner = server.connect().await;
    owner.enter_world("owner", 10695.5, 1).await;
    until(&mut owner, ZOMBIE_LIST).await;
    strike(&mut owner, (0..9).map(|id| (id, 4))).await;
    let frame = until(&mut owner, REMOVE_ITEM_FROM_SQUARE).await;
    assert_eq!(
        frame.payload.as_ref(),
        &[0, 0, 0x29, 0xc7, 0, 0, 0x24, 0xa5, 0, 0, 4]
    );
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert_eq!(
        saved
            .door_state(DoorKey {
                square: SQUARE,
                north: true
            })
            .unwrap()
            .health,
        0
    );
}

#[tokio::test]
async fn zombie_thumps_remove_two_doors_but_not_the_next_object_across_restart() {
    let server = start(common::TestDir::new(), None).await;
    let mut owner = server.connect().await;
    let a = owner.enter_world("owner", 10695.5, 1).await;
    let list = until(&mut owner, ZOMBIE_LIST).await;
    assert_eq!(
        ZombieListPacket::decode(&list.payload).unwrap().ids.len(),
        28
    );
    let mut other = server.connect().await;
    other.enter_world("other", 10695.5, 1).await;
    other.expect_remote("owner", a).await;
    // Wait until the observer is in the zombie relevance set before sending 0x38.
    until(&mut other, ZOMBIE_SYNCHRONIZATION_RELIABLE).await;

    // 0x38 is an animation, not damage. The first 0xa3 costs exactly 5 + 2 * 28 HP.
    owner
        .send(
            &ThumpPacket {
                zombie_id: 0,
                thump: 1,
                object_type: 1,
                object_id: 4,
                tile: Some(SQUARE),
            }
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    until(&mut other, THUMP).await;
    strike(&mut owner, [(0, 4)].into_iter()).await;
    let frame = until(&mut other, SYNC_ISO_OBJECT).await;
    assert_eq!(
        SyncIsoObjectPacket::decode(&frame.payload).unwrap().health,
        439
    );

    // Eight more hits destroy the north door; nine destroy the adjacent west door.
    strike(
        &mut owner,
        (1..=8).map(|z| (z, 4)).chain((9..=17).map(|z| (z, 5))),
    )
    .await;
    removals(&mut owner).await;
    removals(&mut other).await;
    // The remaining window moves from index 6 to 4 in the client's ArrayList.
    strike(&mut owner, [(18, 4)].into_iter()).await;
    let frame = until(&mut other, SYNC_ISO_OBJECT).await;
    assert!(matches!(
        SyncIsoObject::decode(&frame.payload).unwrap(),
        SyncIsoObject::Window {
            object_index: 4,
            health: 45,
            ..
        }
    ));
    let (_, dir) = server.shutdown_and_save().await;
    let saved = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    for north in [true, false] {
        assert_eq!(
            saved
                .door_state(DoorKey {
                    square: SQUARE,
                    north
                })
                .unwrap()
                .health,
            0
        );
    }
    assert_eq!(
        saved
            .window_state(ObjectKey {
                square: SQUARE,
                object_index: 6
            })
            .unwrap()
            .health,
        45
    );

    let server = start(dir, None).await;
    let mut fresh = server.connect().await;
    fresh.enter_world("fresh", 10695.5, 1).await;
    removals(&mut fresh).await;
    let frame = until(&mut fresh, SYNC_ISO_OBJECT).await;
    assert!(matches!(
        SyncIsoObject::decode(&frame.payload).unwrap(),
        SyncIsoObject::Window {
            object_index: 4,
            health: 45,
            ..
        }
    ));
    // Polling existing terrain MUST NOT remove a third object.
    let query = ChunkObjectStateRequest {
        chunks: vec![SQUARE.chunk_coord()],
    };
    fresh.send(&query.encode().unwrap().encode()).await;
    loop {
        if let WireEnvelope::Game(frame) = fresh.receive_app().await {
            assert_ne!(frame.id, REMOVE_ITEM_FROM_SQUARE);
            if frame.id == SYNC_ISO_OBJECT {
                break;
            }
        }
    }
    server.stop().await;
}
