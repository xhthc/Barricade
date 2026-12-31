#![cfg(test)]
#[path = "common/scenarios/body29.rs"]
mod body29;
mod common;
#[path = "common/scenarios/stacked_bodies.rs"]
mod stacked_bodies;
#[path = "common/udp.rs"]
pub mod udp;
#[path = "common/wave.rs"]
pub mod wave;

use barricade_core::{SquareCoord, WorldPos};
use barricade_formats::{NativeMapLoader, decode_zlib_stored, verify_iso_chunk_42_23};
use barricade_protocol::packet_id::{SENT_CHUNK, SERVER_MAP};
use barricade_protocol::packets::{
    PlayerUpdateReliable, RequestZipList, SentChunk, ServerMapPacket, ZipRequest,
};
use barricade_server::config::ServerConfig;
use std::collections::{BTreeMap, BTreeSet};
use udp::{Client, SPAWN, TestServer};

async fn one_chunk(c: &mut Client, square: SquareCoord, id: i32) -> Vec<u8> {
    c.send(
        &RequestZipList {
            entries: vec![ZipRequest {
                req_id: id,
                coord: square.chunk_coord(),
                client_crc: 0,
            }],
        }
        .encode()
        .unwrap()
        .encode(),
    )
    .await;
    let mut parts = BTreeMap::new();
    let mut received = 0;
    let total = loop {
        let part = SentChunk::decode(&wave::frame(c, SENT_CHUNK).await.payload).unwrap();
        assert_eq!(part.req_id, id);
        let len = part.data.len();
        if parts.insert(part.offset, part.data).is_none() {
            received += len;
        }
        assert!(received <= part.total_bytes);
        if received == part.total_bytes {
            break part.total_bytes;
        }
    };
    let mut wire = Vec::with_capacity(total);
    for (offset, bytes) in parts {
        assert_eq!(wire.len(), offset);
        wire.extend_from_slice(&bytes);
    }
    decode_zlib_stored(&wire).unwrap()
}

fn step(square: SquareCoord) -> PlayerUpdateReliable {
    PlayerUpdateReliable {
        player_slot: 0,
        pos: WorldPos {
            x: square.x as f32 + 0.5,
            y: square.y as f32 + 0.5,
            z: square.z,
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
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn native_walk_delivers_complete_muldraugh_chunks_past_a_cell_edge() {
    let root = wave::game();
    let mut source = NativeMapLoader::from_game_dir(&root, "Muldraugh, KY").unwrap();
    let server = TestServer::start(ServerConfig {
        game_dir: Some(root),
        ..Default::default()
    })
    .await;
    let mut client = server.connect().await;
    client.native_muldraugh = true;
    client
        .enter_world_with_grid("walker", SPAWN.x as f32 + 0.5, 1, 20)
        .await;
    let mut cells = BTreeSet::new();
    let mut trees = 0;
    for i in 1..=17 {
        let square = SquareCoord {
            x: SPAWN.x + 8 * i,
            y: SPAWN.y + 5,
            ..SPAWN
        };
        client.send(&step(square).encode().unwrap().encode()).await;
        let map = wave::frame(&mut client, SERVER_MAP).await;
        assert_eq!(map.payload.len(), 30);
        assert_eq!(&map.payload[10..26], &[1; 16]);
        assert_eq!(&map.payload[26..30], &[0; 4]);
        let coverage = ServerMapPacket::decode(&map.payload).unwrap();
        assert_eq!((coverage.x, coverage.y), (square.x, square.y));
        assert_eq!(coverage.loaded, vec![true; 16]);
        let coord = square.chunk_coord();
        let geometry = one_chunk(&mut client, square, i + 100).await;
        let expected = source
            .load_chunk(coord)
            .unwrap()
            .expect("Muldraugh lotpack");
        assert_eq!(geometry, expected.raw_iso_chunk, "walked chunk {coord:?}");
        let record = verify_iso_chunk_42_23(&geometry).unwrap();
        assert!(
            record.populated_squares >= 64,
            "missing ground squares at {coord:?}"
        );
        trees += record.tree_count;
        let cell = coord.cell_coord();
        cells.insert((cell.x, cell.y));
    }
    assert!(cells.len() >= 2, "walk must cross a cell");
    assert!(trees > 0, "walk must cross wooded chunks");
    eprintln!(
        "walk=136x5 tiles; cells={}, chunks=17, trees={trees}",
        cells.len()
    );
    server.stop().await;
}
