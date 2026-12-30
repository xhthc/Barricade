use super::*;
use barricade_core::{ChannelId, ChunkCoord, OnlineId, Reliability, WorldPos};
use barricade_protocol::packets::PlayerUpdateUnreliable;
use barricade_protocol::{GamePacketFrame, packet_id};
use barricade_raknet::{OutboundPacket, RakNetConfig, RakNetServer};

async fn new_sender() -> Direct {
    let conf = RakNetConfig {
        bind_addr: ([127, 0, 0, 1], 0).into(),
        ..RakNetConfig::default()
    };
    let (handle, _events) = RakNetServer::bind(conf).await.unwrap().spawn();
    Direct::new(handle)
}

fn send(peer: u64, reliability: Reliability, payload: impl Into<Vec<u8>>) -> ServerCommand {
    ServerCommand::Send(OutboundPacket {
        peer: PeerId(peer),
        channel: ChannelId(5),
        reliability,
        payload: payload.into().into(),
    })
}

fn motion(pos: WorldPos, flags: u16) -> ServerCommand {
    let frame = PlayerUpdateUnreliable {
        player_slot: 0,
        prediction_type: 0,
        pos,
        direction: 1.0,
        move_direction: 1.0,
        speed: 1.0,
        distance: 0,
        path: None,
        state_flags: flags,
        variables: vec![],
        disconnected: false,
        hit_vehicle_id: -1,
    }
    .encode()
    .unwrap();
    ServerCommand::Send(OutboundPacket {
        peer: PeerId(88),
        channel: ChannelId(5),
        reliability: Reliability::UnreliableSequenced,
        payload: frame.encode(),
    })
}

#[tokio::test]
async fn dense_chunk_merges_only_unsent_disposable_positions_after_32_residents() {
    let mut tx = new_sender().await;
    let mut world = WorldState::default();
    let mut pos = WorldPos {
        x: -0.5,
        y: 1.0,
        z: 0,
    };
    let chunk = ChunkCoord { x: -1, y: 0 };
    for i in 0..32 {
        assert!(world.spawn_player(OnlineId(i), PeerId(i as u64), format!("P{i}"), pos));
    }
    tx.extend(vec![motion(pos, 0)], Some(&world));
    tx.extend(vec![motion(pos, 0)], Some(&world));
    assert_eq!(tx.pending(), 2);
    assert!(world.spawn_player(OnlineId(33), PeerId(33), "last".into(), pos));
    assert_eq!(world.residents_in(chunk), 33);
    tx.extend(vec![motion(pos, 0)], Some(&world));
    pos.x = -1.5;
    assert!(world.update_player_pos(OnlineId(0), pos));
    tx.extend(vec![motion(pos, 0)], Some(&world));
    assert_eq!(tx.pending(), 3);
    tx.extend(vec![motion(pos, 1)], Some(&world));
    tx.extend(vec![motion(pos, 0)], Some(&world));
    let transition = GamePacketFrame {
        id: packet_id::STATE,
        payload: vec![5].into(),
    };
    tx.extend(
        vec![send(
            88,
            Reliability::ReliableOrdered,
            transition.encode().to_vec(),
        )],
        Some(&world),
    );
    tx.extend(vec![motion(pos, 0)], Some(&world));
    assert_eq!(tx.pending(), 7);
    assert_eq!(tx.stats.coalesced_movement, 1);
    let lane = &tx.lanes[&PeerId(88)];
    let ServerCommand::Send(kept) = &lane.waiting[2].command else {
        panic!("missing position")
    };
    let last = GamePacketFrame::decode(kept.payload.clone()).unwrap();
    assert_eq!(
        PlayerUpdateUnreliable::decode(&last.payload).unwrap().pos,
        pos
    );
    assert!(world.update_player_pos(OnlineId(33), WorldPos { x: 8.0, ..pos }));
    assert_eq!(world.residents_in(chunk), 32);
    world.despawn_player(OnlineId(0)).unwrap();
    assert_eq!(world.residents_in(chunk), 31);
    assert_eq!(world.residents_in(ChunkCoord { x: 1, y: 0 }), 1);
}

#[tokio::test]
async fn pressure_closes_only_the_oversubscribed_lane_and_preserves_a_healthy_fifo() {
    let mut tx = new_sender().await;
    for _ in 0..=PEER_HIGH_WATER {
        tx.queue(send(7, Reliability::ReliableOrdered, [1]), None);
    }
    // A close is explicit and every abandoned reliable command is counted.
    let slow = &tx.lanes[&PeerId(7)];
    assert!(matches!(
        slow.waiting[0].command,
        ServerCommand::Disconnect {
            peer: PeerId(7),
            reason: DisconnectReason::RateLimited
        }
    ));
    assert_eq!(slow.waiting.len(), 1);
    assert_eq!(tx.stats.failed_commands, (PEER_HIGH_WATER + 1) as u64);
    assert_eq!(tx.stats.pressure_disconnects, 1);
    for marker in [10, 11, 12] {
        tx.queue(send(8, Reliability::ReliableOrdered, [marker]), None);
    }
    let healthy = &tx.lanes[&PeerId(8)];
    let ordered: Vec<_> = healthy
        .waiting
        .iter()
        .filter_map(|q| match &q.command {
            ServerCommand::Send(p) => Some(p.payload[0]),
            _ => None,
        })
        .collect();
    assert_eq!(ordered, [10, 11, 12]);
    assert_eq!(tx.pending(), 4);
    tx.start_ready();
    assert_eq!(tx.jobs.len(), 2);
    assert_eq!(tx.busy.len(), 2);
}

#[tokio::test]
async fn oversized_peer_byte_budget_does_not_consume_other_queues() {
    let mut tx = new_sender().await;
    for _ in 0..9 {
        tx.queue(
            send(7, Reliability::ReliableOrdered, vec![1; 1024 * 1024]),
            None,
        );
    }
    assert_eq!(tx.pending(), 1);
    assert_eq!(tx.bytes, 0);
    tx.queue(send(8, Reliability::ReliableOrdered, [42]), None);
    assert_eq!(tx.stats.failed_commands, 9);
    assert_eq!(tx.stats.pressure_disconnects, 1);
    assert_eq!(tx.stats.peak_pending_bytes, PEER_BYTES);
    assert_eq!(tx.bytes, 1);
}
