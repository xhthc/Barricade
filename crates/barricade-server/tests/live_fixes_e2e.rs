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

/// Compare the complete walked wire chunk with the independent formats synthesizer.
/// Only stock curtain promotion is allowed to differ; verify every original byte
/// and the exact opening/orientation/health/alternate tail. Length and CRC are
/// independently checked by the v253 verifier before this comparison.
fn assert_only_authored_curtain_changes(
    raw: &[u8],
    stock: &[u8],
    defs: &barricade_formats::TileDefinitions,
) -> usize {
    assert_eq!(&raw[..5], &stock[..5]);
    assert!(raw.len() >= stock.len());
    assert_eq!(&raw[17..36], &stock[17..36]);
    let (mut original, mut delivered) = (36, 36);
    let mut curtains = 0;
    while original < stock.len() {
        let old = &stock[original..];
        let new = &raw[delivered..];
        let promotion = old.len() >= 8
            && new.len() >= 8
            && old[0] & !2 == 0
            && old[1..3] == [1, 0]
            && new[..3] == [2, 1, 8]
            && old[3..7] == new[3..7];
        if promotion {
            let sprite = i32::from_be_bytes(old[3..7].try_into().unwrap());
            let name = &defs
                .get_by_id(sprite)
                .expect("known stock curtain sprite")
                .name;
            let (sheet, variant) = name
                .rsplit_once('_')
                .expect("numeric curtain sprite variant");
            assert!(sheet.starts_with("fixtures_windows_curtains_"));
            let n = variant.parse::<u32>().unwrap();
            let open = n % 8 >= 4;
            let alternate = defs
                .sprite_id_by_name(&format!("{sheet}_{}", if open { n - 4 } else { n + 4 }))
                .unwrap();
            let mut reader = barricade_protocol::PacketReader::new(&old[7..]);
            let h = reader.read_u8().unwrap();
            let attached = match h & 3 {
                0 => 0,
                3 => 1,
                1 => reader.read_u8().unwrap(),
                _ => panic!("invalid native attached sprite count"),
            };
            for _ in 0..attached {
                reader.read_i32_be().unwrap();
                assert_eq!(reader.read_u8().unwrap(), 8);
            }
            if h & 4 != 0 {
                assert_eq!(reader.read_u8().unwrap(), 8);
                reader.read_bytes_u16_be().unwrap();
            }
            if h & 0x40 != 0 {
                assert_eq!(reader.read_u16_be().unwrap(), 2);
                for _ in 0..reader.read_u8().unwrap() {
                    reader.read_bytes_u16_be().unwrap();
                    reader.read_bytes_exact(8).unwrap();
                }
            }
            let end = 7 + reader.position();
            assert_eq!(
                &old[3..end],
                &new[3..end],
                "only curtain class/flags may change original object bytes"
            );
            let mut actual = barricade_protocol::PacketReader::new(&new[end..end + 14]);
            assert_eq!(actual.read_bool().unwrap(), open);
            assert_eq!(actual.read_bool().unwrap(), n % 4 >= 2);
            assert_eq!(actual.read_i32_be().unwrap(), 1000);
            assert_eq!(actual.read_i32_be().unwrap(), 0);
            assert_eq!(actual.read_i32_be().unwrap(), alternate);
            curtains += 1;
            original += end;
            delivered += end + 14;
        } else {
            assert_eq!(
                old[0], new[0],
                "unexpected chunk change at stock offset {original}"
            );
            original += 1;
            delivered += 1;
        }
    }
    assert_eq!(delivered, raw.len());
    assert_eq!(raw.len() - stock.len(), 14 * curtains);
    curtains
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
    let mut curtains = 0;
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
        let record = verify_iso_chunk_42_23(&geometry).unwrap();
        curtains += assert_only_authored_curtain_changes(
            &geometry,
            &expected.raw_iso_chunk,
            source.tile_defs().unwrap(),
        );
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
    assert!(
        curtains > 0,
        "the original path crosses authored building curtains"
    );
    eprintln!(
        "walk=136x5 tiles; cells={}, chunks=17, trees={trees}, exact curtain promotions={curtains}",
        cells.len()
    );
    server.stop().await;
}
