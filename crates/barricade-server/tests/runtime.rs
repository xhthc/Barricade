#![cfg(test)]

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use barricade_core::{ChannelId, OnlineId, PeerId, Reliability, SquareCoord, WorldPos};
use barricade_protocol::packets::{LoginRequest, WorldDataChunk};
use barricade_protocol::{AuthPolicy, DirectionPolicy, PacketDescriptor, PacketId};
use barricade_raknet::{DisconnectReason, PeerEvent};
use barricade_server::config::ServerConfig;
use barricade_server::engine::{EngineSummary, ServerCommand, ServerEngine};
use barricade_server::storage::{StorageError, WorldStore};
use barricade_server::world::{ContainerKey, DoorKey};
use barricade_server::{BoundServer, ServerError};
use common::TestDir;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

const FRAME: &[u8] = &[0x86, 0xfe, 0xdc, 42];
const TEST_ID: PacketId = PacketId(0xfedc);
const DEADLINE: Duration = Duration::from_secs(3);

fn connect(peer: u64) -> PeerEvent {
    PeerEvent::Connected {
        peer: PeerId(peer),
        addr: SocketAddr::from(([127, 0, 0, 1], 1234)),
        client_guid: peer,
        mtu: 1400,
    }
}

fn payload(peer: u64, bytes: &'static [u8]) -> PeerEvent {
    PeerEvent::Payload {
        peer: PeerId(peer),
        reliability: Reliability::ReliableOrdered,
        channel: ChannelId(0),
        payload: bytes.into(),
    }
}

fn disconnect(peer: u64) -> PeerEvent {
    PeerEvent::Disconnected {
        peer: PeerId(peer),
        reason: DisconnectReason::ClientRequested,
    }
}

fn engine_with_packet(config: ServerConfig, cost: u32) -> ServerEngine {
    let mut engine = ServerEngine::new(config).unwrap();
    let mut desc = PacketDescriptor::new(
        TEST_ID,
        "synthetic",
        DirectionPolicy::ClientToServerOnly,
        AuthPolicy::PreAuthAllowed,
        1,
    );
    desc.rate_cost = cost;
    engine.registry_mut().register(desc).unwrap();
    engine
}

async fn replay(
    engine: ServerEngine,
    events: Vec<PeerEvent>,
) -> (EngineSummary, mpsc::Receiver<ServerCommand>) {
    let (tx_events, rx_events) = mpsc::channel(events.len());
    let (tx_commands, rx_commands) = mpsc::channel(events.len() + 256);
    let (_shutdown, shutdown) = watch::channel(false);
    for event in events {
        tx_events.send(event).await.unwrap();
    }
    drop(tx_events);
    let summary = timeout(DEADLINE, engine.run(rx_events, tx_commands, shutdown))
        .await
        .unwrap();
    assert_eq!(summary.unsent_commands, 0);
    assert!(summary.save_error.is_none());
    (summary, rx_commands)
}

async fn assert_disconnect(
    rx: &mut mpsc::Receiver<ServerCommand>,
    id: u64,
    expected: DisconnectReason,
) {
    if matches!(
        expected,
        DisconnectReason::ProtocolViolation | DisconnectReason::RateLimited
    ) {
        assert_notice(rx, id, 0x73, "UI_Policy_Kick").await;
    }
    let command = timeout(DEADLINE, rx.recv()).await.unwrap();
    assert!(
        matches!(command, Some(ServerCommand::Disconnect { peer, reason }) if peer == PeerId(id) && reason == expected),
        "{command:?}"
    );
}

async fn assert_notice(rx: &mut mpsc::Receiver<ServerCommand>, id: u64, opcode: u8, message: &str) {
    let Some(ServerCommand::Send(packet)) = rx.recv().await else {
        panic!("missing disconnect notice")
    };
    assert_eq!(packet.peer, PeerId(id));
    assert_eq!(&packet.payload[..3], &[0x86, 0, opcode]);
    let mut body = barricade_protocol::PacketReader::new(&packet.payload[3..]);
    assert_eq!(body.read_pz_string_i16().unwrap(), message);
    if opcode == 0x73 {
        assert!(!body.read_pz_string_i16().unwrap().is_empty());
    }
    body.ensure_eof().unwrap();
}

#[tokio::test]
async fn ping_counts_probing_peer_and_does_not_advance_login() {
    let dir = TestDir::new();
    let engine = ServerEngine::new(ServerConfig {
        save_dir: dir.0.clone(),
        max_players: 8,
        ..ServerConfig::default()
    })
    .unwrap();
    let (summary, mut commands) = replay(
        engine,
        vec![
            connect(1),
            payload(1, &[134, 0, 116, 0, 1, b'x']),
            login(1, "probe", "42.23.0"),
        ],
    )
    .await;
    assert_eq!(summary.stats.accepted_packets, 2);
    let Some(ServerCommand::Send(packet)) = commands.recv().await else {
        panic!("missing ping reply")
    };
    assert_eq!(packet.reliability, Reliability::Unreliable);
    assert_eq!(
        &packet.payload[..],
        &[134, 0, 116, 0, 1, b'x', 0, 0, 0, 1, 0, 0, 0, 8]
    );
}

fn login(peer: u64, username: &str, version: &str) -> PeerEvent {
    let login = LoginRequest {
        username: username.into(),
        password: String::new(),
        client_version: version.into(),
        auth_type: 1,
    };
    PeerEvent::Payload {
        peer: PeerId(peer),
        channel: ChannelId(0),
        reliability: Reliability::ReliableOrdered,
        payload: login.encode().unwrap().encode(),
    }
}

#[tokio::test]
async fn login_rejects_invalid_names_and_builds_without_bootstrap() {
    let dir = TestDir::new();
    for (name, version) in [
        ("", "42.23.0"),
        ("a/b", "42.23.0"),
        ("ctrl\n", "42.23.0"),
        ("dev1", "42.22.2"),
    ] {
        let engine = ServerEngine::new(ServerConfig {
            save_dir: dir.0.clone(),
            ..ServerConfig::default()
        })
        .unwrap();
        let (summary, mut commands) = replay(
            engine,
            vec![
                connect(1),
                payload(1, &[44, 0, 0, 0, 0]),
                login(1, name, version),
            ],
        )
        .await;
        assert_eq!(summary.stats.rejected_peers, 1);
        assert!(
            matches!(commands.recv().await, Some(ServerCommand::Send(packet)) if packet.payload[0] == 45)
        );
        let reason = if name == "dev1" {
            "ClientVersionMismatch##42.22.2##42.23.0"
        } else {
            "InvalidUsername"
        };
        assert_notice(&mut commands, 1, 0x66, reason).await;
        assert_disconnect(&mut commands, 1, DisconnectReason::Kicked).await;
        assert!(commands.recv().await.is_none());
    }
}

#[tokio::test]
async fn stock_client_without_voice_starts_with_login() {
    let dir = TestDir::new();
    let engine = ServerEngine::new(ServerConfig {
        save_dir: dir.0.clone(),
        ..ServerConfig::default()
    })
    .unwrap();
    let (summary, mut commands) =
        replay(engine, vec![connect(1), login(1, "alice", "42.23.0")]).await;
    assert_eq!(summary.stats.malformed_packets, 0);
    assert!(
        matches!(commands.recv().await, Some(ServerCommand::Send(packet)) if packet.payload.starts_with(&[134, 0, 117]))
    );
}

#[tokio::test]
async fn login_order_and_direction_are_enforced_before_dispatch() {
    let dir = TestDir::new();
    let engine = ServerEngine::new(ServerConfig {
        save_dir: dir.0.clone(),
        ..ServerConfig::default()
    })
    .unwrap();
    let (summary, mut commands) = replay(
        engine,
        vec![
            connect(1),
            payload(1, &[134, 0, 43, 1, 1]),
            payload(1, &[134, 0, 4, 0]),
            payload(1, &[134, 0, 2]),
        ],
    )
    .await;
    assert_eq!(summary.stats.malformed_packets, 3);
    assert_eq!(summary.stats.accepted_packets, 0);
    assert_disconnect(&mut commands, 1, DisconnectReason::ProtocolViolation).await;
}

#[tokio::test]
async fn loading_rejects_repeated_login_and_skipped_stages() {
    let dir = TestDir::new();
    let engine = ServerEngine::new(ServerConfig {
        save_dir: dir.0.clone(),
        ..ServerConfig::default()
    })
    .unwrap();
    let (summary, mut commands) = replay(
        engine,
        vec![
            connect(1),
            payload(1, &[44, 0, 0, 0, 0]),
            login(1, "alice", "42.23.0"),
            login(1, "bob", "42.23.0"),
            payload(1, &[134, 0, 2]),
            payload(1, &[134, 0, 43, 1, 5]),
        ],
    )
    .await;
    assert_eq!(summary.stats.malformed_packets, 3);
    assert_eq!(summary.stats.accepted_packets, 2);
    let mut clocks = 0;
    while let Some(command) = commands.recv().await {
        match command {
            ServerCommand::Send(packet) => {
                clocks += usize::from(packet.payload.starts_with(&[134, 0, 106]))
            }
            ServerCommand::Disconnect { reason, .. } => {
                assert_eq!(reason, DisconnectReason::ProtocolViolation)
            }
        }
    }
    assert_eq!(clocks, 1);
}

#[test]
fn configured_game_directory_requires_native_map_data() {
    let dir = TestDir::new();
    let scripts = dir.0.join("media/scripts");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(
        scripts.join("items.txt"),
        "module Base { item SyntheticItem { Weight = 1, } }",
    )
    .unwrap();
    let result = ServerEngine::new(ServerConfig {
        game_dir: Some(dir.0.clone()),
        save_dir: dir.0.clone(),
        ..ServerConfig::default()
    });
    assert!(matches!(result, Err(ServerError::Catalog(_))));
}

#[tokio::test]
async fn disconnect_releases_the_name() {
    let dir = TestDir::new();
    let engine = ServerEngine::new(ServerConfig {
        server_name: "Rust County".into(),
        save_dir: dir.0.clone(),
        ..ServerConfig::default()
    })
    .unwrap();
    let (summary, mut commands) = replay(
        engine,
        vec![
            connect(1),
            payload(1, &[44, 0, 0, 0, 0]),
            login(1, "alice", "42.23.0"),
            disconnect(1),
            connect(2),
            payload(2, &[44, 0, 0, 0, 0]),
            login(2, "alice", "42.23.0"),
        ],
    )
    .await;
    assert_eq!(summary.stats.rejected_peers, 0);
    let mut parts = Vec::new();
    while let Some(cmd) = commands.recv().await {
        if let ServerCommand::Send(packet) = cmd
            && packet.peer == PeerId(2)
            && packet.payload.starts_with(&[134, 0, 43])
        {
            parts.push(WorldDataChunk::decode(&packet.payload[3..]).unwrap());
        }
    }
    let details = WorldDataChunk::reassemble(&parts).unwrap();
    assert!(
        details
            .windows(23)
            .any(|s| s == b"PublicName\0\x0bRust County")
    );
    assert!(details.windows(7).any(|s| s == b"Bandage"));
}

#[tokio::test]
async fn two_peers_exchange_frames_and_reuse_both_ids() {
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        max_players: 2,
        strict_unknown_packets: true,
        ..ServerConfig::default()
    };
    let (summary, _) = replay(
        engine_with_packet(config, 1),
        vec![
            connect(1),
            connect(2),
            payload(1, FRAME),
            payload(2, FRAME),
            disconnect(1),
            disconnect(2),
            payload(1, FRAME),
            connect(1),
            connect(2),
        ],
    )
    .await;
    assert_eq!(summary.stats.admitted_peers, 4);
    assert_eq!(summary.stats.rejected_peers, 0);
    assert_eq!(summary.stats.accepted_packets, 2);
    assert_eq!(summary.stats.malformed_packets, 0);
    // FIFO OnlineId recycling: PeerId(1) disconnected before PeerId(2), so OnlineId(0) is reused first.
    assert_eq!(summary.peers_at_shutdown[&PeerId(1)], OnlineId(0));
    assert_eq!(summary.peers_at_shutdown[&PeerId(2)], OnlineId(1));
}

#[tokio::test]
async fn third_peer_is_kicked_and_never_owns_a_slot() {
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        max_players: 2,
        ..ServerConfig::default()
    };
    let (summary, mut commands) = replay(
        ServerEngine::new(config).unwrap(),
        vec![
            connect(1),
            connect(2),
            connect(3),
            payload(3, FRAME),
            disconnect(1),
            disconnect(2),
        ],
    )
    .await;
    assert_notice(&mut commands, 3, 0x66, "ServerFull").await;
    assert_disconnect(&mut commands, 3, DisconnectReason::Kicked).await;
    assert!(commands.recv().await.is_none());
    assert_eq!(summary.stats.admitted_peers, 2);
    assert_eq!(summary.stats.rejected_peers, 1);
    assert!(summary.stats.unknown_packet_ids.is_empty());
    assert!(summary.peers_at_shutdown.is_empty());
}

#[tokio::test]
async fn rate_limited_peer_cannot_starve_a_healthy_peer() {
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        max_packets_per_sec: 1,
        rate_limit_burst: 1,
        rate_limit_disconnect_strikes: 2,
        ..ServerConfig::default()
    };
    let (summary, mut commands) = replay(
        engine_with_packet(config, 1),
        vec![
            connect(1),
            connect(2),
            payload(2, &[]),
            payload(2, &[0]),
            payload(2, &[0]),
            payload(2, FRAME),
            payload(1, FRAME),
            disconnect(2),
        ],
    )
    .await;
    assert_disconnect(&mut commands, 2, DisconnectReason::RateLimited).await;
    assert_eq!(summary.stats.rate_limited_drops, 2);
    assert_eq!(summary.stats.malformed_packets, 1);
    assert_eq!(summary.stats.accepted_packets, 1);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    assert_eq!(summary.peers_at_shutdown[&PeerId(1)], OnlineId(0));
    assert_disconnect(&mut commands, 1, DisconnectReason::Kicked).await;
    assert!(commands.recv().await.is_none());
}

#[tokio::test]
async fn packet_cost_is_charged_before_acceptance() {
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        rate_limit_burst: 2,
        rate_limit_disconnect_strikes: 1,
        ..ServerConfig::default()
    };
    let (summary, mut commands) = replay(
        engine_with_packet(config, 3),
        vec![connect(1), payload(1, FRAME)],
    )
    .await;
    assert_disconnect(&mut commands, 1, DisconnectReason::RateLimited).await;
    assert!(commands.recv().await.is_none());
    assert_eq!(summary.stats.accepted_packets, 0);
    assert_eq!(summary.stats.rate_limited_drops, 1);
}

#[tokio::test]
async fn unknown_packets_are_counted_in_both_modes_and_never_dispatched() {
    for strict_unknown_packets in [false, true] {
        let dir = TestDir::new();
        let config = ServerConfig {
            save_dir: dir.0.clone(),
            strict_unknown_packets,
            ..ServerConfig::default()
        };
        let (summary, mut commands) = replay(
            ServerEngine::new(config).unwrap(),
            vec![
                connect(1),
                payload(1, FRAME),
                payload(1, FRAME),
                payload(1, FRAME),
                disconnect(1),
            ],
        )
        .await;
        assert_eq!(summary.stats.unknown_packet_ids[&TEST_ID], 3);
        assert_eq!(summary.stats.accepted_packets, 0);
        assert_eq!(
            summary.stats.malformed_packets,
            if strict_unknown_packets { 3 } else { 0 }
        );
        if strict_unknown_packets {
            assert_disconnect(&mut commands, 1, DisconnectReason::ProtocolViolation).await;
        }
        assert!(commands.recv().await.is_none());
    }
}

#[tokio::test]
async fn invalid_channel_bad_frame_and_oversize_payload_trigger_one_disconnect() {
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        ..ServerConfig::default()
    };
    let mut bad_channel = payload(1, FRAME);
    if let PeerEvent::Payload { channel, .. } = &mut bad_channel {
        *channel = ChannelId(32);
    }
    let (summary, mut commands) = replay(
        engine_with_packet(config, 1),
        vec![
            connect(1),
            bad_channel,
            payload(1, &[0x86]),
            payload(1, &[0x86, 0xfe, 0xdc, 1, 2]),
            payload(1, FRAME),
        ],
    )
    .await;
    assert_disconnect(&mut commands, 1, DisconnectReason::ProtocolViolation).await;
    assert!(commands.recv().await.is_none());
    assert_eq!(summary.stats.malformed_packets, 3);
    assert_eq!(summary.stats.accepted_packets, 0);
}

#[tokio::test]
async fn watch_shutdown_drains_sessions_and_reports_ticks() {
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        max_players: 1,
        tick_rate_hz: 120,
        ..ServerConfig::default()
    };
    let engine = ServerEngine::new(config).unwrap();
    let (events, rx) = mpsc::channel(4);
    let (tx, mut commands) = mpsc::channel(1);
    let (shutdown, signal) = watch::channel(false);
    let task = tokio::spawn(engine.run(rx, tx, signal));
    events.send(connect(1)).await.unwrap();
    events.send(payload(1, FRAME)).await.unwrap();
    events.send(connect(2)).await.unwrap();
    assert_notice(&mut commands, 2, 0x66, "ServerFull").await;
    assert_disconnect(&mut commands, 2, DisconnectReason::Kicked).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    shutdown.send(true).unwrap();
    assert_disconnect(&mut commands, 1, DisconnectReason::Kicked).await;
    let summary = timeout(DEADLINE, task).await.unwrap().unwrap();
    assert!(summary.stats.ticks_executed > 0);
    assert_eq!(summary.stats.ticks_executed, summary.final_tick.0);
    assert_eq!(summary.stats.admitted_peers, 1);
    assert_eq!(summary.stats.rejected_peers, 1);
    assert_eq!(summary.stats.unknown_packet_ids[&TEST_ID], 1);
    assert_eq!(summary.unsent_commands, 0);
    assert!(events.is_closed());
}

#[tokio::test]
async fn full_command_queue_does_not_block_shutdown() {
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        max_players: 1,
        ..ServerConfig::default()
    };
    let engine = ServerEngine::new(config).unwrap();
    let (events, rx) = mpsc::channel(1);
    let (tx, mut commands) = mpsc::channel(2);
    let (shutdown, signal) = watch::channel(false);
    let task = tokio::spawn(engine.run(rx, tx, signal));
    for peer in 1..=4 {
        timeout(DEADLINE, events.send(connect(peer)))
            .await
            .unwrap()
            .unwrap();
    }
    shutdown.send(true).unwrap();
    let summary = timeout(DEADLINE, task).await.unwrap().unwrap();
    assert_notice(&mut commands, 2, 0x66, "ServerFull").await;
    assert_disconnect(&mut commands, 2, DisconnectReason::Kicked).await;
    assert_eq!(summary.stats.rejected_peers, 2);
    assert_eq!(summary.unsent_commands, 3);
}

#[tokio::test]
async fn watch_shutdown_saves_and_startup_restores_the_authoritative_world() {
    let dir = TestDir::new();
    let config = || ServerConfig {
        save_dir: dir.0.clone(),
        autosave_interval_secs: 0,
        max_players: 1,
        ..ServerConfig::default()
    };
    let store = WorldStore::new(&dir.0);
    let mut engine = ServerEngine::new(config()).unwrap();
    let world = engine.world_mut();
    let actor = OnlineId(0);
    let pos = WorldPos {
        x: 1.25,
        y: -2.0,
        z: 0,
    };
    let door = DoorKey {
        square: SquareCoord { x: 1, y: -2, z: 0 },
        north: false,
    };
    assert!(world.spawn_player(actor, PeerId(1), "alice".into(), pos));
    world.toggle_door(door, actor).unwrap();
    let item = world
        .mint_item("Base.Axe", 100, ContainerKey::PlayerInventory(actor))
        .unwrap();
    let revision = world.world_revision();
    world.advance_tick();
    let (events, rx) = mpsc::channel(2);
    let (tx, mut commands) = mpsc::channel(2);
    let (shutdown, signal) = watch::channel(false);
    let task = tokio::spawn(engine.run(rx, tx, signal));
    events.send(connect(1)).await.unwrap();
    events.send(connect(2)).await.unwrap();
    assert_notice(&mut commands, 2, 0x66, "ServerFull").await;
    assert_disconnect(&mut commands, 2, DisconnectReason::Kicked).await;
    assert!(!store.snapshot_path().exists());
    shutdown.send(true).unwrap();
    assert_disconnect(&mut commands, 1, DisconnectReason::Kicked).await;
    let summary = timeout(DEADLINE, task).await.unwrap().unwrap();
    assert!(summary.save_error.is_none());
    assert!(commands.recv().await.is_none());
    let loaded = store.load().unwrap().unwrap().world;
    assert_eq!(loaded.tick(), summary.final_tick);
    assert_eq!(loaded.world_revision(), revision);
    assert!(loaded.door_state(door).unwrap().is_open);
    assert_eq!(
        loaded.profile("alice").unwrap().inventory_items,
        [item].into()
    );
    let mut restarted = ServerEngine::new(config()).unwrap();
    let world = restarted.world_mut();
    assert_eq!(world.tick(), summary.final_tick);
    let id = OnlineId(42);
    assert!(world.spawn_player(id, PeerId(3), "alice".into(), WorldPos { x: 0.0, ..pos }));
    assert_eq!(world.player(id).unwrap().pos, pos);
    assert_eq!(
        world.get_item(item).unwrap().location,
        ContainerKey::PlayerInventory(id)
    );
}

#[tokio::test]
async fn autosave_commits_while_running_and_shutdown_never_rolls_back() {
    let dir = TestDir::new();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        autosave_interval_secs: 1,
        ..ServerConfig::default()
    };
    let store = WorldStore::new(&dir.0);
    let mut engine = ServerEngine::new(config).unwrap();
    engine.world_mut().advance_tick();
    let (_events, rx) = mpsc::channel(1);
    let (tx, _commands) = mpsc::channel(1);
    let (shutdown, signal) = watch::channel(false);
    let task = tokio::spawn(engine.run(rx, tx, signal));
    timeout(DEADLINE, async {
        while !store.snapshot_path().exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let first = store.load().unwrap().unwrap().world.tick();
    assert!(first.0 > 1);
    shutdown.send(true).unwrap();
    let summary = timeout(DEADLINE, task).await.unwrap().unwrap();
    assert!(summary.save_error.is_none());
    assert_eq!(summary.final_tick.0, summary.stats.ticks_executed + 1);
    assert!(summary.final_tick >= first);
    assert_eq!(
        store.load().unwrap().unwrap().world.tick(),
        summary.final_tick
    );
}

#[tokio::test]
async fn corrupt_snapshot_blocks_engine_and_udp_startup_without_overwrite() {
    let dir = TestDir::new();
    let path = WorldStore::new(&dir.0).snapshot_path();
    std::fs::write(&path, b"corrupt").unwrap();
    let config = || ServerConfig {
        save_dir: dir.0.clone(),
        ..ServerConfig::default()
    };
    assert!(matches!(
        ServerEngine::new(config()),
        Err(ServerError::Storage(StorageError::InvalidLength))
    ));
    assert!(matches!(
        BoundServer::bind(config()).await,
        Err(ServerError::Storage(StorageError::InvalidLength))
    ));
    assert_eq!(std::fs::read(path).unwrap(), b"corrupt");
}

#[test]
fn startup_rejects_a_save_directory_belonging_to_another_world() {
    let dir = TestDir::new();
    let store = WorldStore::new(&dir.0);
    store.save(&Default::default(), "another world").unwrap();
    let config = ServerConfig {
        save_dir: dir.0.clone(),
        ..ServerConfig::default()
    };
    assert!(matches!(
        ServerEngine::new(config),
        Err(ServerError::Storage(StorageError::InvalidData(_)))
    ));
    assert_eq!(store.load().unwrap().unwrap().world_name, "another world");
}

#[tokio::test]
async fn shutdown_reports_failed_save() {
    let dir = TestDir::new();
    let mut engine = ServerEngine::new(ServerConfig {
        save_dir: dir.0.clone(),
        ..ServerConfig::default()
    })
    .unwrap();
    engine.world_mut().advance_tick();
    std::fs::create_dir(dir.0.join("world.barricadedb.tmp")).unwrap();
    let (_events, rx) = mpsc::channel(1);
    let (tx, _commands) = mpsc::channel(1);
    let (_shutdown, signal) = watch::channel(true);
    let summary = engine.run(rx, tx, signal).await;
    assert!(matches!(summary.save_error, Some(StorageError::Io(_))));
}
