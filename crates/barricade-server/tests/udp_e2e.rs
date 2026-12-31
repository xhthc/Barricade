#![cfg(test)]

#[path = "common/scenarios/direct_pressure.rs"]
mod direct_pressure;

mod common;
#[path = "common/udp.rs"]
pub mod udp;

use barricade_protocol::{GamePacketFrame, PacketId, packet_id};
use barricade_raknet::datagram::{EncapsulatedFrame, WireReliability};
use barricade_raknet::wire::ConnectedControlPacket as Control;
use barricade_server::config::ServerConfig;
use barricade_server::transport::build_raknet_config;
use barricade_server::{BoundServer, ServerError};
use tokio::net::UdpSocket;
use udp::*;

const SMALL: PacketId = PacketId(0xfe01);
const LARGE: PacketId = PacketId(0xfe02);

fn game(id: PacketId, len: usize) -> GamePacketFrame {
    GamePacketFrame {
        id,
        payload: vec![0x42; len].into(),
    }
}

#[tokio::test]
async fn late_chunk_acks_do_not_lose_frames_when_raknet_window_fills() {
    let server = TestServer::start(ServerConfig {
        tick_rate_hz: 120,
        ..Default::default()
    })
    .await;
    let mut client = server.connect().await;
    client.phase_one("stream", true).await;
    client.request_chunks(0, 169).await;
    client.request_chunks(169, 169).await;
    // Hold 512 data datagram ACKs before releasing them during the two transfers.
    client.receive_chunks_with_delayed_acks(338, 512).await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.rate_limited_drops, 0);
}

#[test]
fn transport_limits_leave_headroom_and_saturate() {
    let mut config = ServerConfig {
        max_players: 2,
        max_packets_per_sec: 5,
        ..ServerConfig::default()
    };
    let transport = build_raknet_config(&config);
    assert_eq!(transport.max_connections, 6);
    assert_eq!(transport.max_packets_per_sec_per_peer, 10);
    config.max_packets_per_sec = u32::MAX;
    assert_eq!(
        build_raknet_config(&config).max_packets_per_sec_per_peer,
        u32::MAX
    );
}

#[tokio::test]
async fn bind_reports_invalid_config_and_occupied_socket() {
    let dir = common::TestDir::new();
    let socket = UdpSocket::bind(LOCAL).await.unwrap();
    let bind_addr = socket.local_addr().unwrap();
    let invalid = ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr,
        max_players: 0,
        ..ServerConfig::default()
    };
    assert!(matches!(
        BoundServer::bind(invalid).await,
        Err(ServerError::Config(_))
    ));
    let valid = ServerConfig {
        save_dir: dir.0.clone(),
        bind_addr,
        ..ServerConfig::default()
    };
    assert!(matches!(
        BoundServer::bind(valid).await,
        Err(ServerError::Transport(_))
    ));
}

#[tokio::test]
async fn two_udp_clients_handshake_exchange_and_reconnect() {
    let server = TestServer::start(ServerConfig {
        max_players: 4,
        tick_rate_hz: 100,
        ..ServerConfig::default()
    })
    .await;
    let mut a = server.connect().await;
    let mut b = server.connect().await;
    for client in [&mut a, &mut b] {
        client.send(&game(SMALL, 8).encode()).await;
        client.send(&game(LARGE, 3000).encode()).await;
        client.wait_ack().await;
    }
    for client in [&mut a, &mut b] {
        client
            .send_control(Control::DisconnectionNotification)
            .await;
        client.wait_ack().await;
    }
    let mut reconnected = Client::handshake(a.socket, a.server_addr).await;
    reconnected.ping().await;
    reconnected.send(b"\x86\x00\x74\x00\x04host").await;
    reconnected.game_reply(packet_id::PING).await;
    let summary = server.stop().await;
    reconnected.expect_disconnect().await;
    assert_eq!(summary.stats.admitted_peers, 3);
    assert_eq!(summary.stats.rejected_peers, 0);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    assert_eq!(
        summary.stats.unknown_packet_ids,
        [(SMALL, 2), (LARGE, 2)].into()
    );
    assert!(summary.stats.ticks_executed > 0);
    assert_eq!(summary.final_tick.0, summary.stats.ticks_executed);
}

#[tokio::test]
async fn udp_max_players_rejects_third_client() {
    let server = TestServer::start(ServerConfig {
        max_players: 2,
        ..ServerConfig::default()
    })
    .await;
    let mut a = server.connect().await;
    let mut b = server.connect().await;
    let mut excess = server.connect().await;
    let denied = excess.game_reply(PacketId(102)).await;
    assert_eq!(denied.reader().read_pz_string_i16().unwrap(), "ServerFull");
    excess.expect_disconnect().await;
    a.ping().await;
    b.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.admitted_peers, 2);
    assert_eq!(summary.stats.rejected_peers, 1);
    assert_eq!(summary.peers_at_shutdown.len(), 2);
    a.expect_disconnect().await;
    b.expect_disconnect().await;
}

#[tokio::test]
async fn udp_rate_limited_flooder_disconnected_healthy_peer_survives() {
    let server = TestServer::start(ServerConfig {
        max_packets_per_sec: 5,
        rate_limit_burst: 3,
        rate_limit_disconnect_strikes: 3,
        ..ServerConfig::default()
    })
    .await;
    let mut healthy = server.connect().await;
    let mut flooder = server.connect().await;
    // Batch frames so the engine hits its strike limit below the UDP datagram cap.
    let flood_id = PacketId(0xfe03);
    let frame = EncapsulatedFrame {
        reliability: WireReliability::Unreliable,
        reliable_index: None,
        sequencing_index: None,
        ordering_index: None,
        ordering_channel: None,
        split: None,
        payload: game(flood_id, 8).encode(),
    };
    flooder.datagram(vec![frame; 12]).await;
    let kicked = flooder.game_reply(PacketId(115)).await;
    assert_eq!(
        kicked.reader().read_pz_string_i16().unwrap(),
        "UI_Policy_Kick"
    );
    flooder.expect_disconnect().await;
    healthy.send(&game(SMALL, 8).encode()).await;
    healthy.wait_ack().await;
    healthy.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.rate_limited_drops, 3);
    assert_eq!(summary.stats.unknown_packet_ids[&flood_id], 3);
    assert_eq!(summary.stats.unknown_packet_ids[&SMALL], 1);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    healthy.expect_disconnect().await;
}

#[tokio::test]
async fn udp_graceful_shutdown_disconnects_active_clients() {
    let server = TestServer::start(ServerConfig::default()).await;
    let mut client = server.connect().await;
    client.ping().await;
    let summary = server.stop().await;
    assert_eq!(summary.stats.admitted_peers, 1);
    assert_eq!(summary.peers_at_shutdown.len(), 1);
    client.expect_disconnect().await;
}
