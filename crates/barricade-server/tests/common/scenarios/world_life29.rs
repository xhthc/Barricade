use crate::{
    common::TestDir,
    maintain,
    udp::{DEADLINE, SPAWN},
    wave,
};
use barricade_core::{ChunkCoord, SquareCoord, WorldPos};
use barricade_protocol::packet_id::*;
use barricade_protocol::packets::*;
use barricade_server::chunks::{ChunkProvider, FlatWorldChunkProvider};
use barricade_server::config::ServerConfig;
use barricade_server::storage::WorldStore;
use barricade_server::world::{ObjectKey, WorldState};
fn hours(t: GameTimePacket) -> f32 {
    24.0 * t.nights_survived as f32 + (t.time_of_day - 7.0).rem_euclid(24.0)
}

#[tokio::test]
async fn advancing_clock_and_weather_survive_restart_on_the_wire() {
    fn config() -> ServerConfig {
        ServerConfig {
            day_length_seconds: 60,
            ..Default::default()
        }
    }
    let dir = TestDir::new();
    let server = wave::start(config(), dir, FlatWorldChunkProvider).await;
    let (mut a, _) = wave::join(&server, false, "first").await;
    let start = a.bootstrap_clock.unwrap();
    let initial_climate = a.join_climate.expect("0xbf after connect");
    let advanced = tokio::time::timeout(DEADLINE, async {
        loop {
            let frame = wave::frame(&mut a, SYNC_CLOCK).await;
            let t = GameTimePacket::decode(&frame.payload).unwrap();
            if hours(t) > hours(start) + 0.25 {
                break t;
            }
        }
    })
    .await
    .expect("clock did not advance");
    let (b, _) = wave::join(&server, false, "second").await;
    let second = b.bootstrap_clock.unwrap();
    assert!(hours(second) >= hours(advanced));
    assert_ne!(
        initial_climate.variables[4],
        b.join_climate.unwrap().variables[4],
        "no diurnal temperature change"
    );
    let (_, dir) = server.shutdown_and_save().await;
    let reboot = wave::start(config(), dir, FlatWorldChunkProvider).await;
    let (c, _) = wave::join(&reboot, false, "third").await;
    let resumed = c.bootstrap_clock.unwrap();
    assert!(
        hours(resumed) >= hours(second),
        "world clock jumped backwards on boot"
    );
    assert!(
        hours(resumed) - hours(second) < 1.0,
        "large stop/restart time jump"
    );
    reboot.stop().await;
}

#[tokio::test]
async fn disconnected_grid_generator_supplies_only_its_saved_radius() {
    let dir = TestDir::new();
    let mut world = WorldState::default();
    let key = ObjectKey {
        square: SPAWN,
        object_index: 2,
    };
    assert!(world.register_generator(key, 5.0, 100));
    WorldStore::new(&dir.0).save(&world, "barricade").unwrap();
    fn config() -> ServerConfig {
        ServerConfig {
            sandbox: [("ElecShut".into(), "1".into())].into(),
            ..Default::default()
        }
    }
    let server = wave::start(config(), dir, FlatWorldChunkProvider).await;
    let (mut owner, p) = wave::join(&server, false, wave::NAME).await;
    let target = HouseTarget {
        square: SPAWN,
        object_index: 2,
    };
    for (tx, kind, on) in [
        (1, MaintenanceKind::Plug { target, on: true }, false),
        (2, MaintenanceKind::Activate { target, on: true }, true),
    ] {
        let packets = maintain(&mut owner, p, tx, kind).await;
        let iso = packets
            .iter()
            .find(|f| f.id == SYNC_ISO_OBJECT)
            .expect("generator state");
        match SyncIsoObject::decode(&iso.payload).unwrap() {
            SyncIsoObject::Generator {
                square,
                object_index,
                activated,
                connected,
                fuel,
                condition,
            } => {
                assert_eq!(
                    (square, object_index, activated, connected),
                    (SPAWN, 2, on, true)
                );
                assert_eq!((fuel, condition), (5., 100));
            }
            other => panic!("expected a generator, got {other:?}"),
        }
    }
    let (_, dir) = server.shutdown_and_save().await;
    let mut restarted = barricade_server::engine::ServerEngine::new(ServerConfig {
        save_dir: dir.0.clone(),
        ..config()
    })
    .unwrap();
    let saved = restarted.world_mut();
    assert!(saved.has_electricity_at(SquareCoord {
        x: SPAWN.x + 20,
        ..SPAWN
    }));
    assert!(!saved.has_electricity_at(SquareCoord {
        x: SPAWN.x + 21,
        ..SPAWN
    }));
    drop(restarted);
    let reboot = wave::start(config(), dir, FlatWorldChunkProvider).await;
    let (mut viewer, _) = wave::join(&reboot, false, wave::NAME).await;
    let replay = wave::frame(&mut viewer, SYNC_ISO_OBJECT).await;
    assert_eq!(replay.payload.len(), 26);
    assert!(matches!(
        SyncIsoObject::decode(&replay.payload).unwrap(),
        SyncIsoObject::Generator {
            square: SPAWN,
            object_index: 2,
            activated: true,
            connected: true,
            fuel: 5.,
            condition: 100
        }
    ));
    reboot.stop().await;
}

struct InfectedContact;
impl ChunkProvider for InfectedContact {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }
    fn zombie_spawns(&self, coord: ChunkCoord) -> Vec<(WorldPos, i32)> {
        if coord != SPAWN.chunk_coord() {
            return vec![];
        }
        vec![(
            WorldPos {
                x: SPAWN.x as f32 + 0.2,
                y: SPAWN.y as f32 + 0.2,
                z: 0,
            },
            0x0040_0001,
        )]
    }
}
#[tokio::test]
async fn infectious_contact_kills_the_owner_and_spawns_a_new_zombie() {
    let server = wave::start(
        ServerConfig {
            zombies_enabled: true,
            max_active_zombies: 12,
            day_length_seconds: 60,
            sandbox: [
                ("ZombieLore.Transmission".into(), "3".into()),
                ("ZombieLore.Mortality".into(), "2".into()),
                ("ZombieLore.Reanimate".into(), "1".into()),
            ]
            .into(),
            ..Default::default()
        },
        TestDir::new(),
        InfectedContact,
    )
    .await;
    let (mut owner, p) = wave::join(&server, false, "patient").await;
    let sync = ZombieSynchronizationPacket::decode(
        &wave::frame(&mut owner, ZOMBIE_SYNCHRONIZATION_RELIABLE)
            .await
            .payload,
    )
    .unwrap();
    let old = sync.records[0].zombie_id;
    let (mut witness, _) = wave::join(&server, false, "witness").await;
    let contact = ZombieHitPlayerPacket {
        zombie: HitZombie {
            character: HitCharacter {
                id: old,
                ..Default::default()
            },
            ..Default::default()
        },
        target: HitPlayer {
            character: HitCharacter {
                id: p,
                ..Default::default()
            },
            ..Default::default()
        },
        bite: Bite {
            flags: 2,
            direction: 0.,
            reaction: String::new(),
            body_part: 1,
        },
    };
    owner.send(&contact.encode().unwrap().encode()).await;
    let death = PlayerDeathPacket::decode(&wave::frame(&mut owner, PLAYER_DEATH).await.payload)
        .unwrap()
        .death;
    assert_eq!(death.victim, CharacterId::Player(p));
    let before = hours(owner.bootstrap_clock.unwrap());
    let after =
        hours(GameTimePacket::decode(&wave::frame(&mut owner, SYNC_CLOCK).await.payload).unwrap());
    assert!(
        (before..=after + 0.00001).contains(&death.reanimate_time),
        "instant reanimation due at {} outside {before}..{after}",
        death.reanimate_time
    );
    let removed = RemoveCorpseFromMapPacket::decode(
        &wave::frame(&mut witness, REMOVE_CORPSE_FROM_MAP)
            .await
            .payload,
    )
    .unwrap();
    assert_eq!(
        (removed.body_id, removed.character),
        (death.body_id, death.victim)
    );
    tokio::time::timeout(DEADLINE, async {
        loop {
            let z = ZombieSynchronizationPacket::decode(
                &wave::frame(&mut witness, ZOMBIE_SYNCHRONIZATION_RELIABLE)
                    .await
                    .payload,
            )
            .unwrap();
            if z.records.iter().any(|r| {
                r.zombie_id != old
                    && r.variables.is_some_and(|bits| bits & (1 << 5) != 0)
                    && r.body_id == Some(death.body_id)
                    && (r.x - SPAWN.x as f32).abs() < 2.
                    && (r.y - SPAWN.y as f32).abs() < 2.
            }) {
                break;
            }
        }
    })
    .await
    .expect("observer saw no new zombie after the player's death");
    let (_, dir) = server.shutdown_and_save().await;
    let w = WorldStore::new(&dir.0).load().unwrap().unwrap().world;
    assert!(
        w.profile("patient")
            .unwrap()
            .character
            .as_ref()
            .unwrap()
            .dead
    );
}
