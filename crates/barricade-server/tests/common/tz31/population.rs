use crate::{udp, wave};
use barricade_core::{ChunkCoord, SquareCoord, WorldPos};
use barricade_protocol::WireEnvelope;
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::chunks::{ChunkProvider, NativeMapChunkProvider};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use std::collections::BTreeSet;

async fn walk_to(c: &mut udp::Client, coord: ChunkCoord) {
    c.send(
        &PlayerUpdateReliable {
            player_slot: 0,
            pos: WorldPos {
                x: (coord.x * 8 + 4) as f32 + 0.5,
                y: (coord.y * 8 + 4) as f32 + 0.5,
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
        }
        .encode()
        .unwrap()
        .encode(),
    )
    .await;
}
async fn load_chunks(c: &mut udp::Client, coords: &[ChunkCoord], serial: i32) {
    c.send(
        &RequestZipList {
            entries: coords
                .iter()
                .enumerate()
                .map(|(i, coord)| ZipRequest {
                    req_id: serial + i as i32,
                    coord: *coord,
                    client_crc: 0,
                })
                .collect(),
        }
        .encode()
        .unwrap()
        .encode(),
    )
    .await;
}

#[tokio::test]
#[ignore = "requires installed Build 42.23.0: PZ_GAME_DIR"]
async fn leaving_town_materializes_rural_stock_population_and_saves_counts() {
    let root = wave::game();
    let source = NativeMapChunkProvider::from_game_dir(&root, "Muldraugh, KY").unwrap();
    let center = udp::SPAWN.chunk_coord();
    // Search a bounded eastbound corridor across at least one actual cell edge.
    let mut rural = Vec::new();
    for x in center.x + 40..center.x + 100 {
        let c = ChunkCoord { x, y: center.y };
        let Some(cell) = source.population_cell(c) else {
            continue;
        };
        let i = (c.x.rem_euclid(32) * 32 + c.y.rem_euclid(32)) as usize;
        if cell.get(i) == Some(&0) && !source.population_positions(c, 1, 7).is_empty() {
            rural.push(c);
            if rural.len() == 9 {
                break;
            }
        }
    }
    assert!(
        rural.len() >= 3,
        "installed terrain must contain low-intensity rural roadway/wood"
    );
    let config = ServerConfig {
        game_dir: Some(root),
        vehicles_enabled: false,
        zombies_enabled: true,
        max_active_zombies: 16,
        sandbox: [
            ("ZombieConfig.PopulationMultiplier".into(), "4.0".into()),
            (
                "ZombieConfig.PopulationStartMultiplier".into(),
                "4.0".into(),
            ),
            ("ZombieConfig.PopulationPeakMultiplier".into(), "4.0".into()),
            ("ZombieConfig.RespawnHours".into(), "0.0".into()),
            ("ZombieConfig.RespawnMultiplier".into(), "0.0".into()),
            ("ZombieVoronoiNoise".into(), "false".into()),
            ("ZombieLore.PlayerSpawnZombieRemoval".into(), "4".into()),
        ]
        .into(),
        ..Default::default()
    };
    let server = udp::TestServer::start(config).await;
    let (mut client, _) = wave::join(&server, true, "rural-hiker").await;
    let mut used = BTreeSet::new();
    let first = rural[0];
    for x in (center.x + 1)..=first.x {
        walk_to(&mut client, ChunkCoord { x, y: center.y }).await;
    }
    for (i, c) in rural.iter().enumerate() {
        walk_to(&mut client, *c).await;
        load_chunks(&mut client, &[*c], 100 + i as i32).await;
        used.insert((c.x, c.y));
    }
    let record = tokio::time::timeout(std::time::Duration::from_secs(12), async {
        loop {
            let WireEnvelope::Game(frame) = client.receive_app().await else {
                continue;
            };
            if !matches!(
                frame.id,
                ZOMBIE_SYNCHRONIZATION_RELIABLE | ZOMBIE_SYNCHRONIZATION_UNRELIABLE
            ) {
                continue;
            }
            let p = ZombieSynchronizationPacket::decode(&frame.payload).unwrap();
            for z in p.records {
                let c = SquareCoord {
                    x: z.x.floor() as i32,
                    y: z.y.floor() as i32,
                    z: z.z.unwrap_or(0),
                }
                .chunk_coord();
                if used.contains(&(c.x, c.y)) {
                    return (c, z);
                }
            }
        }
    })
    .await
    .expect("a rural tile with raw zombie intensity zero must materialize a clothed actor");
    assert_ne!(record.0.cell_coord(), center.cell_coord());
    assert!(record.1.outfit as u32 & 0x7fff_0000 != 0 && record.1.health > 0);
    // Return far enough to release the original rural actor; the persistent virtual ledger must retain it.
    walk_to(&mut client, center).await;
    load_chunks(&mut client, &[center], 300).await;
    // A native clock round-trip fences the movement and request before shutdown.
    client
        .send(
            &SyncClockPacket {
                client_ns: 870,
                server_ns: 0,
            }
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    wave::frame(&mut client, TIME_SYNC).await;
    let (_, dir) = server.shutdown_and_save().await;
    let world = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    let saved = world
        .saved_zombie_count(record.0)
        .expect("rural patch persists");
    assert!(saved > 0);
    // Load the same independently validated v5 snapshot again: dematerialized totals are durable.
    let again = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert_eq!(again.saved_zombie_count(record.0), Some(saved));
}

struct IndoorFixture;
const INDOOR: ChunkCoord = ChunkCoord { x: 1380, y: 1190 };
impl ChunkProvider for IndoorFixture {
    fn get_chunk_wire_bytes(&self, c: ChunkCoord) -> Option<Vec<u8>> {
        barricade_server::chunks::FlatWorldChunkProvider.get_chunk_wire_bytes(c)
    }
    fn native_population(&self) -> bool {
        true
    }
    fn population_cell(&self, _c: ChunkCoord) -> Option<Vec<u8>> {
        Some(vec![0; 1024])
    }
    fn population_positions(
        &self,
        _c: ChunkCoord,
        _wanted: usize,
        _seed: u64,
    ) -> Vec<(WorldPos, i32)> {
        Vec::new()
    }
    fn population_rooms(&self, c: ChunkCoord) -> Vec<barricade_server::chunks::PopulationRoom> {
        if c != INDOOR {
            return Vec::new();
        }
        let positions = (0..36)
            .map(|i| WorldPos {
                x: (c.x * 8 + i % 6 + 1) as f32 + 0.5,
                y: (c.y * 8 + i / 6 + 1) as f32 + 0.5,
                z: 1,
            })
            .collect();
        vec![barricade_server::chunks::PopulationRoom {
            room_id: 42,
            building_id: 10,
            z: 1,
            area: 110,
            local_area: 36,
            rooms_in_building: 110,
            raw_intensity: 12,
            positions,
        }]
    }
}
async fn find_indoor(c: &mut udp::Client) -> ZombiePacketRecord {
    tokio::time::timeout(udp::DEADLINE, async {
        loop {
            let WireEnvelope::Game(f) = c.receive_app().await else {
                continue;
            };
            if !matches!(
                f.id,
                ZOMBIE_SYNCHRONIZATION_UNRELIABLE | ZOMBIE_SYNCHRONIZATION_RELIABLE
            ) {
                continue;
            }
            if let Some(z) = ZombieSynchronizationPacket::decode(&f.payload)
                .unwrap()
                .records
                .into_iter()
                .find(|r| r.z == Some(1))
            {
                return z;
            }
        }
    })
    .await
    .expect("authored indoor floor 1 must materialize near a level-0 survivor")
}
#[tokio::test]
async fn first_indoor_visit_and_rejoin_do_not_duplicate_virtual_room_population() {
    let config = || ServerConfig {
        zombies_enabled: true,
        max_active_zombies: 32,
        sandbox: [
            ("ZombieConfig.PopulationMultiplier".into(), "1.0".into()),
            (
                "ZombieConfig.PopulationStartMultiplier".into(),
                "1.0".into(),
            ),
            ("ZombieConfig.PopulationPeakMultiplier".into(), "1.0".into()),
            ("ZombieConfig.RespawnHours".into(), "0.0".into()),
            ("ZombieConfig.RedistributeHours".into(), "0.0".into()),
            ("ZombieVoronoiNoise".into(), "false".into()),
            ("ZombieLore.PlayerSpawnZombieRemoval".into(), "4".into()),
        ]
        .into(),
        ..Default::default()
    };
    let server = wave::start(config(), crate::common::TestDir::new(), IndoorFixture).await;
    let (mut client, _) = wave::join(&server, false, "indoor-first").await;
    walk_to(&mut client, INDOOR).await;
    load_chunks(&mut client, &[INDOOR], 100).await;
    let z = find_indoor(&mut client).await;
    assert!(z.health > 0);
    // Duplicate request is not a second first approach to this room.
    load_chunks(&mut client, &[INDOOR], 101).await;
    let (_, dir) = server.shutdown_and_save().await;
    let before = WorldStore::new(&dir.0)
        .load()
        .unwrap()
        .unwrap()
        .world
        .saved_zombie_count(INDOOR)
        .unwrap();
    assert!(before > 0);
    let server = wave::start(config(), dir, IndoorFixture).await;
    let (mut client, _) = wave::join(&server, false, "indoor-second").await;
    walk_to(&mut client, INDOOR).await;
    load_chunks(&mut client, &[INDOOR], 102).await;
    assert!(find_indoor(&mut client).await.health > 0);
    let (_, dir) = server.shutdown_and_save().await;
    assert_eq!(
        WorldStore::new(&dir.0)
            .load()
            .unwrap()
            .unwrap()
            .world
            .saved_zombie_count(INDOOR),
        Some(before)
    );
}
