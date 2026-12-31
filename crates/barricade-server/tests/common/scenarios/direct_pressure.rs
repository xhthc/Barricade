//! Exercise the public engine against the real, bounded, per-peer RakNet TX windows.
use super::{Client, LOCAL};
use crate::common::TestDir;
use barricade_core::{ChannelId, PeerId, Reliability};
use barricade_protocol::packets::ZNetServerConfig;
use barricade_raknet::{
    DisconnectReason, OutboundPacket, PeerEvent, RakNetConfig, RakNetError, RakNetHandle,
    RakNetServer,
};
use barricade_server::{config::ServerConfig, engine::ServerEngine};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

fn reliable(peer: PeerId, len: usize) -> OutboundPacket {
    OutboundPacket {
        peer,
        channel: ChannelId(5),
        reliability: Reliability::ReliableOrdered,
        payload: vec![0x42; len].into(),
    }
}

async fn fill_window(handle: &RakNetHandle, peer: PeerId, size: usize, limit: usize) {
    let packet = reliable(peer, size);
    for _ in 0..limit {
        match handle.send(packet.clone()).await {
            Err(RakNetError::RateLimited) => return,
            result => result.unwrap(),
        }
    }
    panic!("expected the bounded RakNet window to refuse further output");
}

#[tokio::test]
async fn saturated_peer_does_not_block_another_real_udp_reply() {
    let dir = TestDir::new();
    let engine = ServerEngine::new(ServerConfig {
        save_dir: dir.0.clone(),
        ..Default::default()
    })
    .unwrap();
    let server = RakNetServer::bind(RakNetConfig {
        bind_addr: LOCAL.parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();
    let mut slow = Client::handshake(UdpSocket::bind(LOCAL).await.unwrap(), addr).await;

    // Observe the server-assigned peer ID without guessing or replacing the wire protocol.
    let connected = events.recv().await.unwrap();
    let PeerEvent::Connected { peer, .. } = connected else {
        panic!("expected first connection")
    };
    let (feed, replay) = mpsc::channel(16);
    feed.send(connected).await.unwrap();
    let (observed, slow_queued) = oneshot::channel();
    let bridge = tokio::spawn(async move {
        let mut observed = Some(observed);
        while let Some(event) = events.recv().await {
            let from_slow =
                matches!(&event, PeerEvent::Payload {peer: source, ..} if *source == peer);
            if feed.send(event).await.is_err() {
                break;
            }
            if from_slow && let Some(signal) = observed.take() {
                let _ = signal.send(());
            }
        }
    });
    let (stop, signal) = watch::channel(false);
    let task = tokio::spawn(engine.run(replay, handle.clone(), signal));
    let mut healthy = Client::handshake(UdpSocket::bind(LOCAL).await.unwrap(), addr).await;

    // Do not read/ACK slow's socket: fill both the reliable window and its retained FIFO.
    fill_window(&handle, peer, 64 * 1024, 600).await;
    fill_window(&handle, peer, 1, 2100).await;
    slow.send(&[44, 0, 0, 0, 0]).await;
    timeout(Duration::from_secs(3), slow_queued)
        .await
        .unwrap()
        .unwrap();
    healthy.send(&[44, 0, 0, 0, 0]).await;
    assert_eq!(
        healthy.receive_app().await,
        ZNetServerConfig::default().encode().unwrap()
    );
    // If a serialized retry loop blocked the healthy reply, the slow peer would
    // have timed out by now and returned UnknownPeer instead of RateLimited.
    assert!(matches!(
        handle.send(reliable(peer, 1)).await,
        Err(RakNetError::RateLimited)
    ));
    handle
        .disconnect(peer, DisconnectReason::ClientRequested)
        .await
        .unwrap();
    stop.send(true).unwrap();
    let report = timeout(Duration::from_secs(3), task)
        .await
        .unwrap()
        .unwrap();
    assert!(report.stats.outbound.window_retries > 0);
    assert!(report.stats.outbound.accepted > 0);
    assert!(handle.shutdown_and_wait(Duration::from_secs(1)).await);
    bridge.await.unwrap();
}
