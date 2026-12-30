use super::*;
use barricade_core::WorldPos;
use barricade_server::{ZombieEvent, ZombieId};
use packet_id::*;

struct InhabitedChunk;

impl ChunkProvider for InhabitedChunk {
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>> {
        FlatWorldChunkProvider.get_chunk_wire_bytes(coord)
    }

    fn zombie_spawns(&self, coord: ChunkCoord) -> Vec<(WorldPos, i32)> {
        assert_eq!(coord, SPAWN.chunk_coord());
        vec![(
            WorldPos {
                x: 10695.5,
                y: 9383.5,
                z: 0,
            },
            17,
        )]
    }
}

async fn snapshot(client: &mut Client, opcode: PacketId) -> ZombiePacketRecord {
    let frame = client.game_reply(opcode).await;
    let sync = ZombieSynchronizationPacket::decode(&frame.payload).unwrap();
    assert_eq!(sync.records.len(), 1);
    sync.records.into_iter().next().unwrap()
}

#[tokio::test]
async fn zombie_authority_simulation_recovery_and_revocation_over_udp() {
    let dir = common::TestDir::new();
    let mut bound = BoundServer::bind(ServerConfig {
        bind_addr: LOCAL.parse().unwrap(),
        save_dir: dir.0.clone(),
        zombies_enabled: true,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    bound.set_chunk_provider(InhabitedChunk);
    let events = bound.zombie_events.clone().unwrap();
    let server = TestServer::launch(bound, dir);
    let mut owner = server.connect().await;
    let a = owner.enter_world("alice", 10695.5, 1).await;
    let list = owner.game_reply(ZOMBIE_LIST).await;
    assert_eq!(ZombieListPacket::decode(&list.payload).unwrap().ids, [0]);
    let initial = snapshot(&mut owner, ZOMBIE_SYNCHRONIZATION_RELIABLE).await;
    assert_eq!(
        (initial.zombie_id, initial.outfit, initial.health),
        (0, 17, 1000)
    );

    let mut observer = server.connect().await;
    let b = observer.enter_world("bob", 10695.5, 1).await;
    observer.expect_remote("alice", a).await;
    owner.expect_remote("bob", b).await;
    assert_eq!(
        snapshot(&mut observer, ZOMBIE_SYNCHRONIZATION_RELIABLE).await,
        initial
    );
    let mut record = initial.clone();
    record.x += 1.0;
    record.health = 0;
    record.outfit = 999;
    record.target = Some(ZombieTarget {
        player_id: a,
        time_since_seen_flesh: 0,
        target_angle: 0,
    });
    let sim = ZombieSimulationPacket {
        records: vec![record],
    };
    observer
        .send(&sim.encode(ZOMBIE_SIMULATION_RELIABLE).unwrap().encode())
        .await;
    observer
        .send(
            &ZombieRequestPacket {
                ids: vec![0, 0, 141],
            }
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    assert_eq!(
        snapshot(&mut observer, ZOMBIE_SYNCHRONIZATION_RELIABLE).await,
        initial
    );
    owner
        .send(&sim.encode(ZOMBIE_SIMULATION_UNRELIABLE).unwrap().encode())
        .await;
    let updated = snapshot(&mut observer, ZOMBIE_SYNCHRONIZATION_UNRELIABLE).await;
    assert_eq!(
        (updated.x, updated.health, updated.outfit),
        (10696.5, 1000, 17)
    );
    let control = observer.game_reply(ZOMBIE_CONTROL).await;
    assert_eq!(
        ZombieControlPacket::decode(&control.payload)
            .unwrap()
            .player_id,
        a
    );
    owner
        .send(&sim.encode(ZOMBIE_SIMULATION_RELIABLE).unwrap().encode())
        .await;
    assert_eq!(
        snapshot(&mut observer, ZOMBIE_SYNCHRONIZATION_RELIABLE).await,
        updated
    );

    events
        .send(ZombieEvent::Slow {
            source: ZombieId(0),
            target: OnlineId(a),
            timer: 2.0,
            factor: 0.3,
        })
        .await
        .unwrap();
    let slow = owner.game_reply(SLOW_FACTOR).await;
    assert_eq!(
        SlowFactorPacket::decode(&slow.payload).unwrap(),
        SlowFactorPacket {
            player_id: a,
            slow_timer: 2.0,
            slow_factor: 0.3
        }
    );

    // Neither a fall on a live ID nor an out-of-range stagger may affect the observer.
    owner
        .send(
            &ZombieFallPacket {
                zombie_id: 0,
                front: true,
            }
            .encode()
            .unwrap()
            .encode(),
        )
        .await;
    let mut stagger = ZombieStaggerPacket {
        zombie_id: 0,
        x: 10710.0,
        y: 9383.5,
        z: 0.0,
        direction: 1.0,
    };
    owner.send(&stagger.encode().unwrap().encode()).await;
    stagger.x = 10696.0;
    owner.send(&stagger.encode().unwrap().encode()).await;
    let relay = observer.game_reply(ZOMBIE_STAGGER).await;
    assert_eq!(
        ZombieStaggerPacket::decode(&relay.payload).unwrap(),
        stagger
    );
    for (object_type, tile) in [(1, Some(SPAWN)), (0, None)] {
        let thump = ThumpPacket {
            zombie_id: 0,
            thump: object_type,
            object_type,
            object_id: 0,
            tile,
        };
        owner.send(&thump.encode().unwrap().encode()).await;
        let relay = observer.game_reply(THUMP).await;
        assert_eq!(ThumpPacket::decode(&relay.payload).unwrap(), thump);
    }

    owner.send_control(Control::DisconnectionNotification).await;
    observer.game_reply(PLAYER_TIMEOUT).await;
    let list = observer.game_reply(ZOMBIE_LIST).await;
    assert_eq!(ZombieListPacket::decode(&list.payload).unwrap().ids, [0]);
    let current = snapshot(&mut observer, ZOMBIE_SYNCHRONIZATION_RELIABLE).await;
    assert!(current.target.is_none());
    let mut third = server.connect().await;
    let c = third.enter_world("charlie", 10695.5, 1).await;
    third.expect_remote("bob", b).await;
    observer.expect_remote("charlie", c).await;
    snapshot(&mut third, ZOMBIE_SYNCHRONIZATION_RELIABLE).await;
    events.send(ZombieEvent::Died(ZombieId(0))).await.unwrap();
    let removed = observer.game_reply(ZOMBIE_DELETE_ON_CLIENT).await;
    assert_eq!(
        ZombieDeleteOnClientPacket::decode(&removed.payload)
            .unwrap()
            .ids,
        [0]
    );
    let list = observer.game_reply(ZOMBIE_LIST).await;
    assert!(
        ZombieListPacket::decode(&list.payload)
            .unwrap()
            .ids
            .is_empty()
    );
    third.game_reply(ZOMBIE_DELETE_ON_CLIENT).await;
    let pose = ZombieFallPacket {
        zombie_id: 0,
        front: true,
    };
    observer.send(&pose.encode().unwrap().encode()).await;
    let fall = third.game_reply(ZOMBIE_FALL).await;
    assert_eq!(ZombieFallPacket::decode(&fall.payload).unwrap(), pose);
    assert!(server.stop().await.stats.unknown_packet_ids.is_empty());
}
