#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use barricade_core::{ChannelId, Reliability};
use barricade_raknet::{
    AckRange, ConnectedControlPacket, DATAGRAM_FLAG_DATA_DEFAULT, DEFAULT_PROTOCOL_VERSION,
    DataDatagram, DecodedDatagram, DecodedFrame, DecodedMessage, DisconnectReason,
    EncapsulatedFrame, ID_USER_PACKET_ENUM, OfflinePacket, OpenConnectionRequest1,
    OpenConnectionRequest2, OutboundPacket, PassiveRakNetDecoder, PeerEvent, RakNetConfig,
    RakNetServer, SplitHeader, U24, UnconnectedPing, WireReliability, default_internal_addresses,
    encode_ack,
};
use bytes::Bytes;
use tokio::net::UdpSocket;
use tokio::time::timeout;

struct TestClient {
    socket: UdpSocket,
    target: SocketAddr,
    client_guid: u64,
    mtu: u16,
    next_dg_seq: U24,
    next_reliable: U24,
    next_order: [U24; 32],
    next_seq: [U24; 32],
    next_split_id: u16,
    decoder: PassiveRakNetDecoder,
}

impl TestClient {
    async fn new(target: SocketAddr, client_guid: u64) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        socket.connect(target).await.unwrap();
        Self {
            socket,
            target,
            client_guid,
            mtu: 1200,
            next_dg_seq: U24::ZERO,
            next_reliable: U24::ZERO,
            next_order: [U24::ZERO; 32],
            next_seq: [U24::ZERO; 32],
            next_split_id: 0,
            decoder: PassiveRakNetDecoder::new(1024 * 1024),
        }
    }

    async fn send_offline(&self, pkt: OfflinePacket) {
        let wire = pkt.encode().unwrap();
        self.socket.send(&wire).await.unwrap();
    }

    async fn recv_decoded(&mut self) -> DecodedDatagram {
        let mut buf = vec![0u8; 65_535];
        let len = timeout(Duration::from_secs(3), self.socket.recv(&mut buf))
            .await
            .expect("timed out waiting for server datagram")
            .unwrap();
        let decoded = self.decoder.decode_at(&buf[..len], Instant::now()).unwrap();
        if let DecodedDatagram::Data { sequence, .. } = &decoded {
            let ack = encode_ack(&[AckRange::single(*sequence)]).unwrap();
            let _ = self.socket.send(&ack).await;
        }
        decoded
    }

    async fn recv_next_frame(&mut self) -> DecodedFrame {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for decoded frame from server"
            );
            let dg = self.recv_decoded().await;
            if let DecodedDatagram::Data { mut frames, .. } = dg
                && !frames.is_empty()
            {
                return frames.remove(0);
            }
        }
    }

    async fn send_reliable_ordered(&mut self, channel: ChannelId, payload: Bytes) {
        let max_chunk = usize::from(self.mtu).saturating_sub(75);
        let ch = usize::from(channel.0);
        let order_idx = self.next_order[ch];
        self.next_order[ch] = order_idx.next();
        self.next_seq[ch] = U24::ZERO;

        if payload.len() <= max_chunk {
            let dg = DataDatagram {
                flags: DATAGRAM_FLAG_DATA_DEFAULT,
                sequence: self.next_dg_seq,
                frames: vec![EncapsulatedFrame {
                    reliability: WireReliability::ReliableOrdered,
                    reliable_index: Some(self.next_reliable),
                    sequencing_index: None,
                    ordering_index: Some(order_idx),
                    ordering_channel: Some(channel),
                    split: None,
                    payload,
                }],
            };
            self.next_dg_seq = self.next_dg_seq.next();
            self.next_reliable = self.next_reliable.next();
            let wire = dg.encode().unwrap();
            self.socket.send(&wire).await.unwrap();
            return;
        }

        let parts: Vec<Bytes> = payload
            .chunks(max_chunk)
            .map(Bytes::copy_from_slice)
            .collect();
        let count = parts.len() as u32;
        let split_id = self.next_split_id;
        self.next_split_id = self.next_split_id.wrapping_add(1);

        for (index, part) in parts.into_iter().enumerate() {
            let dg = DataDatagram {
                flags: DATAGRAM_FLAG_DATA_DEFAULT,
                sequence: self.next_dg_seq,
                frames: vec![EncapsulatedFrame {
                    reliability: WireReliability::ReliableOrdered,
                    reliable_index: Some(self.next_reliable),
                    sequencing_index: None,
                    ordering_index: Some(order_idx),
                    ordering_channel: Some(channel),
                    split: Some(SplitHeader {
                        count,
                        id: split_id,
                        index: index as u32,
                    }),
                    payload: part,
                }],
            };
            self.next_dg_seq = self.next_dg_seq.next();
            self.next_reliable = self.next_reliable.next();
            let wire = dg.encode().unwrap();
            self.socket.send(&wire).await.unwrap();
        }
    }

    async fn send_reliable(&mut self, payload: Bytes) {
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: self.next_dg_seq,
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::Reliable,
                reliable_index: Some(self.next_reliable),
                sequencing_index: None,
                ordering_index: None,
                ordering_channel: None,
                split: None,
                payload,
            }],
        };
        self.next_dg_seq = self.next_dg_seq.next();
        self.next_reliable = self.next_reliable.next();
        let wire = dg.encode().unwrap();
        self.socket.send(&wire).await.unwrap();
    }

    async fn send_raw_reliable_ordered(
        &mut self,
        channel: ChannelId,
        ordering_index: U24,
        payload: Bytes,
    ) {
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: self.next_dg_seq,
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::ReliableOrdered,
                reliable_index: Some(self.next_reliable),
                sequencing_index: None,
                ordering_index: Some(ordering_index),
                ordering_channel: Some(channel),
                split: None,
                payload,
            }],
        };
        self.next_dg_seq = self.next_dg_seq.next();
        self.next_reliable = self.next_reliable.next();
        let wire = dg.encode().unwrap();
        self.socket.send(&wire).await.unwrap();
    }

    async fn send_unreliable_sequenced(&mut self, channel: ChannelId, payload: Bytes) {
        let ch = usize::from(channel.0);
        let order_idx = self.next_order[ch];
        let seq_idx = self.next_seq[ch];
        self.next_seq[ch] = seq_idx.next();
        self.send_raw_sequenced(channel, order_idx, seq_idx, payload)
            .await;
    }

    async fn send_raw_sequenced(
        &mut self,
        channel: ChannelId,
        ordering_index: U24,
        sequencing_index: U24,
        payload: Bytes,
    ) {
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: self.next_dg_seq,
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::UnreliableSequenced,
                reliable_index: None,
                sequencing_index: Some(sequencing_index),
                ordering_index: Some(ordering_index),
                ordering_channel: Some(channel),
                split: None,
                payload,
            }],
        };
        self.next_dg_seq = self.next_dg_seq.next();
        let wire = dg.encode().unwrap();
        self.socket.send(&wire).await.unwrap();
    }

    async fn send_unreliable(&mut self, payload: Bytes) {
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: self.next_dg_seq,
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::Unreliable,
                reliable_index: None,
                sequencing_index: None,
                ordering_index: None,
                ordering_channel: None,
                split: None,
                payload,
            }],
        };
        self.next_dg_seq = self.next_dg_seq.next();
        let wire = dg.encode().unwrap();
        self.socket.send(&wire).await.unwrap();
    }

    async fn complete_handshake(&mut self) -> u64 {
        // 1. OpenConnectionRequest1 -> OpenConnectionReply1
        self.send_offline(OfflinePacket::OpenConnectionRequest1(
            OpenConnectionRequest1 {
                protocol_version: DEFAULT_PROTOCOL_VERSION,
                mtu_size: 1200,
            },
        ))
        .await;
        let server_guid = match self.recv_decoded().await {
            DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply1(reply)) => {
                assert_ne!(reply.server_guid, 0);
                assert!(!reply.use_security);
                self.mtu = reply.mtu_size;
                reply.server_guid
            }
            other => panic!("expected OpenConnectionReply1, got {other:?}"),
        };

        // 2. OpenConnectionRequest2 -> OpenConnectionReply2
        self.send_offline(OfflinePacket::OpenConnectionRequest2(
            OpenConnectionRequest2 {
                server_address: self.target,
                mtu_size: self.mtu,
                client_guid: self.client_guid,
            },
        ))
        .await;
        match self.recv_decoded().await {
            DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply2(reply)) => {
                assert_eq!(reply.server_guid, server_guid);
                assert_eq!(reply.mtu_size, self.mtu);
            }
            other => panic!("expected OpenConnectionReply2, got {other:?}"),
        }

        // 3. ConnectionRequest -> ConnectionRequestAccepted
        let conn_req = ConnectedControlPacket::ConnectionRequest {
            client_guid: self.client_guid,
            request_time: 10_000,
            use_security: false,
        }
        .encode()
        .unwrap();
        self.send_reliable_ordered(ChannelId(0), conn_req).await;

        let accepted_frame = self.recv_next_frame().await;
        let reply_time = match accepted_frame.message {
            DecodedMessage::Control(ConnectedControlPacket::ConnectionRequestAccepted {
                request_time,
                reply_time,
                internal_addresses,
                ..
            }) => {
                assert_eq!(request_time, 10_000);
                assert_eq!(internal_addresses.len(), 10);
                reply_time
            }
            other => panic!("expected ConnectionRequestAccepted, got {other:?}"),
        };

        // 4. NewIncomingConnection
        let incoming = ConnectedControlPacket::NewIncomingConnection {
            server_address: self.target,
            internal_addresses: default_internal_addresses(),
            request_time: 10_000,
            reply_time,
        }
        .encode()
        .unwrap();
        self.send_reliable_ordered(ChannelId(0), incoming).await;

        server_guid
    }
}

fn make_pz_payload(packet_id: u16, total_len: usize) -> Bytes {
    assert!(total_len >= 3);
    let mut data = Vec::with_capacity(total_len);
    data.push(ID_USER_PACKET_ENUM);
    data.extend_from_slice(&packet_id.to_be_bytes());
    for i in 0..(total_len - 3) {
        data.push(((i * 31 + usize::from(packet_id)) & 0xFF) as u8);
    }
    Bytes::from(data)
}

#[tokio::test]
async fn full_handshake_fragmented_exchange_ping_and_disconnect() {
    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0, // Exercise non-zero automatic GUID derivation
        max_connections: 4,
        max_mtu: 1200,
        max_packets_per_sec_per_peer: 300,
        max_split_packet_bytes: 1024 * 1024,
        idle_timeout: Duration::from_secs(5),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut client = TestClient::new(addr, 0x1234_5678_9ABC_DEF0).await;

    // Verify UnconnectedPing -> UnconnectedPong
    client
        .send_offline(OfflinePacket::UnconnectedPing(UnconnectedPing {
            time_ms: 777,
            client_guid: client.client_guid,
            open_connections_only: false,
        }))
        .await;
    match client.recv_decoded().await {
        DecodedDatagram::Offline(OfflinePacket::UnconnectedPong(pong)) => {
            assert_eq!(pong.time_ms, 777);
            assert_ne!(pong.server_guid, 0);
        }
        other => panic!("expected UnconnectedPong, got {other:?}"),
    }

    // Verify IncompatibleProtocolVersion on mismatched protocol byte
    client
        .send_offline(OfflinePacket::OpenConnectionRequest1(
            OpenConnectionRequest1 {
                protocol_version: 99,
                mtu_size: 1200,
            },
        ))
        .await;
    match client.recv_decoded().await {
        DecodedDatagram::Offline(OfflinePacket::IncompatibleProtocolVersion(incompat)) => {
            assert_eq!(incompat.protocol_version, DEFAULT_PROTOCOL_VERSION);
        }
        other => panic!("expected IncompatibleProtocolVersion, got {other:?}"),
    }

    // Full handshake
    let _server_guid = client.complete_handshake().await;

    let peer_id = match timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("timed out waiting for PeerEvent::Connected")
        .unwrap()
    {
        PeerEvent::Connected {
            peer,
            client_guid,
            mtu,
            ..
        } => {
            assert_eq!(client_guid, client.client_guid);
            assert_eq!(mtu, 1200);
            peer
        }
        other => panic!("expected PeerEvent::Connected, got {other:?}"),
    };

    // 1. Small reliable-ordered 0x86 C->S
    let small_c2s = make_pz_payload(0x0001, 42);
    client
        .send_reliable_ordered(ChannelId(0), small_c2s.clone())
        .await;
    match timeout(Duration::from_secs(3), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Payload {
            peer,
            reliability,
            channel,
            payload,
        } => {
            assert_eq!(peer, peer_id);
            assert_eq!(reliability, Reliability::ReliableOrdered);
            assert_eq!(channel, ChannelId(0));
            assert_eq!(payload, small_c2s);
        }
        other => panic!("expected small C->S payload, got {other:?}"),
    }

    // 2. Small reliable-ordered 0x86 S->C
    let small_s2c = make_pz_payload(0x0007, 64);
    handle
        .send(OutboundPacket {
            peer: peer_id,
            reliability: Reliability::ReliableOrdered,
            channel: ChannelId(1),
            payload: small_s2c.clone(),
        })
        .await
        .unwrap();
    let recv_small = client.recv_next_frame().await;
    assert!(!recv_small.was_split);
    assert_eq!(recv_small.ordering_channel, Some(ChannelId(1)));
    assert_eq!(recv_small.message, DecodedMessage::Application(small_s2c));

    // 3. Large multi-fragment (4096 bytes > 1200 MTU) reliable-ordered 0x86 C->S
    let large_c2s = make_pz_payload(0x002B, 4096);
    client
        .send_reliable_ordered(ChannelId(2), large_c2s.clone())
        .await;
    match timeout(Duration::from_secs(3), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Payload {
            peer,
            reliability,
            channel,
            payload,
        } => {
            assert_eq!(peer, peer_id);
            assert_eq!(reliability, Reliability::ReliableOrdered);
            assert_eq!(channel, ChannelId(2));
            assert_eq!(payload, large_c2s);
        }
        other => panic!("expected large C->S payload, got {other:?}"),
    }

    // 4. Large multi-fragment (4096 bytes > 1200 MTU) reliable-ordered 0x86 S->C
    let large_s2c = make_pz_payload(0x0028, 4096);
    handle
        .send(OutboundPacket {
            peer: peer_id,
            reliability: Reliability::ReliableOrdered,
            channel: ChannelId(3),
            payload: large_s2c.clone(),
        })
        .await
        .unwrap();
    let recv_large = client.recv_next_frame().await;
    assert!(recv_large.was_split);
    assert!(recv_large.split_parts.unwrap() >= 4);
    assert_eq!(recv_large.ordering_channel, Some(ChannelId(3)));
    assert_eq!(recv_large.message, DecodedMessage::Application(large_s2c));

    // 5. ConnectedPing -> ConnectedPong
    let ping = ConnectedControlPacket::ConnectedPing { ping_time: 99_555 }
        .encode()
        .unwrap();
    client.send_unreliable(ping).await;
    let pong_frame = client.recv_next_frame().await;
    match pong_frame.message {
        DecodedMessage::Control(ConnectedControlPacket::ConnectedPong { ping_time, .. }) => {
            assert_eq!(ping_time, 99_555);
        }
        other => panic!("expected ConnectedPong, got {other:?}"),
    }

    // 6. Clean client disconnect
    let disc = ConnectedControlPacket::DisconnectionNotification
        .encode()
        .unwrap();
    client.send_reliable_ordered(ChannelId(0), disc).await;
    match timeout(Duration::from_secs(3), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Disconnected { peer, reason } => {
            assert_eq!(peer, peer_id);
            assert_eq!(reason, DisconnectReason::ClientRequested);
        }
        other => panic!("expected PeerEvent::Disconnected, got {other:?}"),
    }

    handle.shutdown();
}

#[tokio::test]
async fn idle_timeout_disconnects_silent_peer() {
    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 42,
        max_connections: 2,
        max_mtu: 1200,
        max_packets_per_sec_per_peer: 300,
        max_split_packet_bytes: 64 * 1024,
        idle_timeout: Duration::from_millis(150),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut client = TestClient::new(addr, 0xAAAA_BBBB).await;
    let _ = client.complete_handshake().await;

    let peer_id = match timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Connected { peer, .. } => peer,
        other => panic!("expected Connected, got {other:?}"),
    };

    match timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Disconnected { peer, reason } => {
            assert_eq!(peer, peer_id);
            assert_eq!(reason, DisconnectReason::TimedOut);
        }
        other => panic!("expected TimedOut disconnect, got {other:?}"),
    }

    handle.shutdown();
}

#[tokio::test]
async fn max_connections_and_server_initiated_disconnect_work() {
    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 77,
        max_connections: 1,
        max_mtu: 1200,
        max_packets_per_sec_per_peer: 300,
        max_split_packet_bytes: 64 * 1024,
        idle_timeout: Duration::from_secs(5),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut client1 = TestClient::new(addr, 0x1111).await;
    let _ = client1.complete_handshake().await;
    let peer1 = match timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Connected { peer, .. } => peer,
        other => panic!("expected Connected for client1, got {other:?}"),
    };

    // Second client should be rejected when max_connections == 1
    let mut client2 = TestClient::new(addr, 0x2222).await;
    client2
        .send_offline(OfflinePacket::OpenConnectionRequest1(
            OpenConnectionRequest1 {
                protocol_version: DEFAULT_PROTOCOL_VERSION,
                mtu_size: 1200,
            },
        ))
        .await;
    match client2.recv_decoded().await {
        DecodedDatagram::Unknown { header, .. } => {
            assert_eq!(header, barricade_raknet::ID_NO_FREE_INCOMING_CONNECTIONS);
        }
        other => panic!("expected ID_NO_FREE_INCOMING_CONNECTIONS (0x14), got {other:?}"),
    }

    // Server kicks client1 -> emits Disconnected(Kicked) and sends DisconnectionNotification
    handle
        .disconnect(peer1, DisconnectReason::Kicked)
        .await
        .unwrap();
    match timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Disconnected { peer, reason } => {
            assert_eq!(peer, peer1);
            assert_eq!(reason, DisconnectReason::Kicked);
        }
        other => panic!("expected Kicked disconnect, got {other:?}"),
    }
    assert!(matches!(
        client1.recv_next_frame().await.message,
        DecodedMessage::Control(ConnectedControlPacket::DisconnectionNotification)
    ));

    handle.shutdown();
}

#[tokio::test]
async fn b4223_33_byte_pong_mtu_1464_and_non_0x86_znet_payloads_loopback() {
    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x0560_0033_AE81_A3FE,
        ..RakNetConfig::default()
    };
    let expected_mtu = config.max_mtu;
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut client = TestClient::new(addr, 0x08C0_0033_AF7D_96F9).await;

    // 1. Default RakNetServer responds to UnconnectedPing with exact 33-byte Build 42.23.0 pong.
    client
        .send_offline(OfflinePacket::UnconnectedPing(UnconnectedPing {
            time_ms: 1_798_593_276_119,
            client_guid: 0,
            open_connections_only: false,
        }))
        .await;
    let mut raw_pong = [0u8; 64];
    let raw_len = timeout(Duration::from_secs(3), client.socket.recv(&mut raw_pong))
        .await
        .expect("timed out waiting for raw UnconnectedPong")
        .unwrap();
    assert_eq!(raw_len, 33);
    match client
        .decoder
        .decode_at(&raw_pong[..raw_len], Instant::now())
        .unwrap()
    {
        DecodedDatagram::Offline(OfflinePacket::UnconnectedPong(pong)) => {
            assert_eq!(pong.time_ms, 1_798_593_276_119);
            assert_eq!(pong.server_guid, 0x0560_0033_AE81_A3FE);
            assert!(pong.motd.is_empty());
        }
        other => panic!("expected 33-byte UnconnectedPong, got {other:?}"),
    }

    // 2. OpenConnectionRequest1 with proto=6 and 1464-byte payload negotiates cleanly with default config.
    client
        .send_offline(OfflinePacket::OpenConnectionRequest1(
            OpenConnectionRequest1 {
                protocol_version: DEFAULT_PROTOCOL_VERSION,
                mtu_size: 1464,
            },
        ))
        .await;
    match client.recv_decoded().await {
        DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply1(reply)) => {
            assert_eq!(reply.server_guid, 0x0560_0033_AE81_A3FE);
            assert!(!reply.use_security);
            assert_eq!(reply.mtu_size, expected_mtu);
            client.mtu = reply.mtu_size;
        }
        other => panic!("expected OpenConnectionReply1, got {other:?}"),
    }

    client
        .send_offline(OfflinePacket::OpenConnectionRequest2(
            OpenConnectionRequest2 {
                server_address: addr,
                mtu_size: client.mtu,
                client_guid: client.client_guid,
            },
        ))
        .await;
    match client.recv_decoded().await {
        DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply2(reply)) => {
            assert_eq!(reply.mtu_size, expected_mtu);
            assert!(!reply.use_encryption);
        }
        other => panic!("expected OpenConnectionReply2, got {other:?}"),
    }

    // 3. Complete connected handshake, packing NewIncomingConnection + 0x2c in the same datagram
    // just like stock PZ Build 42.23.0.
    let conn_req = ConnectedControlPacket::ConnectionRequest {
        client_guid: client.client_guid,
        request_time: 222_031_678,
        use_security: false,
    }
    .encode()
    .unwrap();
    client.send_reliable_ordered(ChannelId(0), conn_req).await;

    let reply_time = match client.recv_next_frame().await.message {
        DecodedMessage::Control(ConnectedControlPacket::ConnectionRequestAccepted {
            reply_time,
            ..
        }) => reply_time,
        other => panic!("expected ConnectionRequestAccepted, got {other:?}"),
    };

    let incoming = ConnectedControlPacket::NewIncomingConnection {
        server_address: addr,
        internal_addresses: default_internal_addresses(),
        request_time: 222_031_678,
        reply_time,
    }
    .encode()
    .unwrap();
    let znet_2c = Bytes::from_static(&[0x2C, 0x00, 0x00, 0x00, 0x00]);
    let bundled = DataDatagram {
        flags: DATAGRAM_FLAG_DATA_DEFAULT,
        sequence: client.next_dg_seq,
        frames: vec![
            EncapsulatedFrame {
                reliability: WireReliability::ReliableOrdered,
                reliable_index: Some(client.next_reliable),
                sequencing_index: None,
                ordering_index: Some(client.next_order[0]),
                ordering_channel: Some(ChannelId(0)),
                split: None,
                payload: incoming,
            },
            EncapsulatedFrame {
                reliability: WireReliability::ReliableOrdered,
                reliable_index: Some(client.next_reliable.next()),
                sequencing_index: None,
                ordering_index: Some(client.next_order[0].next()),
                ordering_channel: Some(ChannelId(0)),
                split: None,
                payload: znet_2c.clone(),
            },
        ],
    };
    client.next_dg_seq = client.next_dg_seq.next();
    client.next_reliable = client.next_reliable.next().next();
    client.next_order[0] = client.next_order[0].next().next();
    client
        .socket
        .send(&bundled.encode().unwrap())
        .await
        .unwrap();

    let peer_id = match timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("timed out waiting for PeerEvent::Connected")
        .unwrap()
    {
        PeerEvent::Connected { peer, mtu, .. } => {
            assert_eq!(mtu, expected_mtu);
            peer
        }
        other => panic!("expected PeerEvent::Connected, got {other:?}"),
    };

    // Verify C->S 0x2c payload is forwarded verbatim via PeerEvent::Payload.
    match timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("timed out waiting for 0x2c PeerEvent::Payload")
        .unwrap()
    {
        PeerEvent::Payload {
            peer,
            reliability,
            channel,
            payload,
        } => {
            assert_eq!(peer, peer_id);
            assert_eq!(reliability, Reliability::ReliableOrdered);
            assert_eq!(channel, ChannelId(0));
            assert_eq!(payload, znet_2c);
        }
        other => panic!("expected 0x2c PeerEvent::Payload, got {other:?}"),
    }

    // 4. Verify S->C 0x2d (33-byte ZNet control/voice config) is sent verbatim via RakNetHandle::send.
    let mut znet_2d_vec = vec![0x2D, 0x00, 0x00, 0x00, 0x01];
    znet_2d_vec.resize(33, 0x42);
    let znet_2d = Bytes::from(znet_2d_vec);
    handle
        .send(OutboundPacket {
            peer: peer_id,
            reliability: Reliability::ReliableOrdered,
            channel: ChannelId(0),
            payload: znet_2d.clone(),
        })
        .await
        .unwrap();

    let recv_2d = client.recv_next_frame().await;
    assert_eq!(recv_2d.message, DecodedMessage::Application(znet_2d));

    assert!(handle.shutdown_and_wait(Duration::from_secs(2)).await);
}

fn make_chunk_burst_payload(client_tag: u8, chunk_seq: u16, total_len: usize) -> Bytes {
    assert!(total_len >= 8);
    let mut data = Vec::with_capacity(total_len);
    data.push(ID_USER_PACKET_ENUM);
    data.extend_from_slice(&0x0028u16.to_be_bytes());
    data.push(client_tag);
    data.extend_from_slice(&chunk_seq.to_be_bytes());
    data.extend_from_slice(&(total_len as u16).to_be_bytes());
    for i in 0..(total_len - 8) {
        let byte = ((i
            .wrapping_mul(37)
            .wrapping_add(usize::from(chunk_seq) * 13)
            .wrapping_add(usize::from(client_tag) * 7))
            & 0xFF) as u8;
        data.push(byte);
    }
    Bytes::from(data)
}

#[tokio::test]
async fn two_clients_concurrent_169_chunk_burst_and_shutdown_and_wait() {
    const CHUNKS_PER_CLIENT: usize = 169;

    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x0422_3000_0000_0169,
        max_connections: 4,
        max_mtu: 1400,
        max_packets_per_sec_per_peer: 300,
        max_split_packet_bytes: 1024 * 1024,
        idle_timeout: Duration::from_secs(10),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut client1 = TestClient::new(addr, 0xC11E_0001).await;
    let mut client2 = TestClient::new(addr, 0xC11E_0002).await;

    let (_, _) = tokio::join!(client1.complete_handshake(), client2.complete_handshake());

    let mut peer_by_guid = std::collections::HashMap::new();
    for _ in 0..2 {
        match timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("timed out waiting for PeerEvent::Connected")
            .unwrap()
        {
            PeerEvent::Connected {
                peer, client_guid, ..
            } => {
                peer_by_guid.insert(client_guid, peer);
            }
            other => panic!("expected PeerEvent::Connected, got {other:?}"),
        }
    }
    let peer1 = peer_by_guid[&0xC11E_0001];
    let peer2 = peer_by_guid[&0xC11E_0002];

    let expected_c1: Vec<Bytes> = (0..CHUNKS_PER_CLIENT)
        .map(|idx| {
            let len = if idx % 2 == 0 { 500 } else { 2500 };
            make_chunk_burst_payload(1, idx as u16, len)
        })
        .collect();
    let expected_c2: Vec<Bytes> = (0..CHUNKS_PER_CLIENT)
        .map(|idx| {
            let len = if idx % 2 == 0 { 2500 } else { 500 };
            make_chunk_burst_payload(2, idx as u16, len)
        })
        .collect();

    // Receive concurrently on both clients while the server blasts 2 x 169 = 338 reliable-ordered
    // chunk-sized payloads (mix of single-datagram 500B and multi-fragment 2500B frames).
    let recv_client = |mut client: TestClient, expected: Vec<Bytes>| async move {
        let mut ordered_buf: std::collections::BTreeMap<u32, Bytes> =
            std::collections::BTreeMap::new();
        let mut next_order: Option<u32> = None;
        let mut delivered = Vec::with_capacity(expected.len());
        let deadline = Instant::now() + Duration::from_secs(15);

        while delivered.len() < expected.len() {
            assert!(
                Instant::now() < deadline,
                "timed out receiving burst: got {}/{}",
                delivered.len(),
                expected.len()
            );
            let dg = client.recv_decoded().await;
            if let DecodedDatagram::Data { frames, .. } = dg {
                for frame in frames {
                    if let DecodedMessage::Application(payload) = frame.message {
                        let ord = frame
                            .ordering_index
                            .expect("reliable-ordered frame must carry ordering_index")
                            .value();
                        let expected_ord = *next_order.get_or_insert(ord);
                        if ord == expected_ord {
                            delivered.push(payload);
                            let mut cur = ord.wrapping_add(1) & 0x00FF_FFFF;
                            while let Some(queued) = ordered_buf.remove(&cur) {
                                delivered.push(queued);
                                cur = cur.wrapping_add(1) & 0x00FF_FFFF;
                            }
                            next_order = Some(cur);
                        } else {
                            ordered_buf.insert(ord, payload);
                        }
                    }
                }
            }
        }

        assert_eq!(delivered.len(), expected.len());
        for (idx, (got, want)) in delivered.iter().zip(expected.iter()).enumerate() {
            assert_eq!(got, want, "payload mismatch at chunk index {idx}");
        }
        client
    };

    let h1 = handle.clone();
    let h2 = handle.clone();
    let send_c1 = expected_c1.clone();
    let send_c2 = expected_c2.clone();

    let sender1 = tokio::spawn(async move {
        for payload in send_c1 {
            h1.send(OutboundPacket {
                peer: peer1,
                reliability: Reliability::ReliableOrdered,
                channel: ChannelId(0),
                payload,
            })
            .await
            .unwrap();
        }
    });
    let sender2 = tokio::spawn(async move {
        for payload in send_c2 {
            h2.send(OutboundPacket {
                peer: peer2,
                reliability: Reliability::ReliableOrdered,
                channel: ChannelId(0),
                payload,
            })
            .await
            .unwrap();
        }
    });

    let (r1, r2, s1, s2) = tokio::join!(
        recv_client(client1, expected_c1),
        recv_client(client2, expected_c2),
        sender1,
        sender2
    );
    s1.unwrap();
    s2.unwrap();
    let mut client1 = r1;
    let _client2 = r2;

    // Queue a disconnect right before shutdown_and_wait and verify both flush and port release.
    handle
        .disconnect(peer1, DisconnectReason::Kicked)
        .await
        .unwrap();
    assert!(handle.shutdown_and_wait(Duration::from_secs(2)).await);

    assert!(matches!(
        client1.recv_next_frame().await.message,
        DecodedMessage::Control(ConnectedControlPacket::DisconnectionNotification)
    ));

    // Port must be immediately re-bindable once shutdown_and_wait returns true.
    let rebound = UdpSocket::bind(addr)
        .await
        .expect("UDP port must be released after shutdown_and_wait");
    drop(rebound);
}

#[tokio::test]
async fn mixed_unreliable_sequenced_and_reliable_ordered_on_channel_5() {
    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x0505_000D_000E,
        max_connections: 4,
        max_mtu: 1200,
        max_packets_per_sec_per_peer: 300,
        max_split_packet_bytes: 64 * 1024,
        idle_timeout: Duration::from_secs(5),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut client = TestClient::new(addr, 0x5555_0005).await;
    let _ = client.complete_handshake().await;

    let peer_id = match timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("timed out waiting for PeerEvent::Connected")
        .unwrap()
    {
        PeerEvent::Connected { peer, .. } => peer,
        other => panic!("expected PeerEvent::Connected, got {other:?}"),
    };

    let ch = ChannelId(5);

    // 1. Server -> Client mixed 0x000D (ReliableOrdered) and 0x000E (UnreliableSequenced) on ChannelId(5).
    let s2c_ord0 = make_pz_payload(0x000D, 16);
    let s2c_seq0 = make_pz_payload(0x000E, 18);
    let s2c_seq1 = make_pz_payload(0x000E, 20);
    let s2c_ord1 = make_pz_payload(0x000D, 22);
    let s2c_seq2 = make_pz_payload(0x000E, 24);
    let s2c_ord2 = make_pz_payload(0x000D, 26);

    for (reliability, payload) in [
        (Reliability::ReliableOrdered, s2c_ord0.clone()),
        (Reliability::UnreliableSequenced, s2c_seq0.clone()),
        (Reliability::UnreliableSequenced, s2c_seq1.clone()),
        (Reliability::ReliableOrdered, s2c_ord1.clone()),
        (Reliability::UnreliableSequenced, s2c_seq2.clone()),
        (Reliability::ReliableOrdered, s2c_ord2.clone()),
    ] {
        handle
            .send(OutboundPacket {
                peer: peer_id,
                reliability,
                channel: ch,
                payload,
            })
            .await
            .unwrap();
    }

    let expected_s2c = [
        (
            WireReliability::ReliableOrdered,
            U24::new(0),
            None,
            s2c_ord0,
        ),
        (
            WireReliability::UnreliableSequenced,
            U24::new(1),
            Some(U24::new(0)),
            s2c_seq0,
        ),
        (
            WireReliability::UnreliableSequenced,
            U24::new(1),
            Some(U24::new(1)),
            s2c_seq1,
        ),
        (
            WireReliability::ReliableOrdered,
            U24::new(1),
            None,
            s2c_ord1,
        ),
        (
            WireReliability::UnreliableSequenced,
            U24::new(2),
            Some(U24::new(0)),
            s2c_seq2,
        ),
        (
            WireReliability::ReliableOrdered,
            U24::new(2),
            None,
            s2c_ord2,
        ),
    ];

    for (want_rel, want_ord, want_seq, want_payload) in expected_s2c {
        let frame = client.recv_next_frame().await;
        assert_eq!(frame.reliability, want_rel);
        assert_eq!(frame.ordering_channel, Some(ch));
        assert_eq!(frame.ordering_index, Some(want_ord));
        assert_eq!(frame.sequencing_index, want_seq);
        assert_eq!(frame.message, DecodedMessage::Application(want_payload));
    }

    // 2. Client -> Server mixed 0x000D + 0x000E on ChannelId(5), including a dropped/stale 0x000E.
    let c2s_ord0 = make_pz_payload(0x000D, 15);
    let c2s_seq_ok = make_pz_payload(0x000E, 17);
    let c2s_seq_stale = make_pz_payload(0x000E, 19);
    let c2s_ord1 = make_pz_payload(0x000D, 21);
    let c2s_seq_epoch2 = make_pz_payload(0x000E, 23);

    client.send_reliable_ordered(ch, c2s_ord0.clone()).await;
    // Skip seq=0 to simulate UDP loss, send seq=1, then send stale seq=0.
    client
        .send_raw_sequenced(ch, U24::new(1), U24::new(1), c2s_seq_ok.clone())
        .await;
    client
        .send_raw_sequenced(ch, U24::new(1), U24::new(0), c2s_seq_stale)
        .await;
    client.send_reliable_ordered(ch, c2s_ord1.clone()).await;
    // Epoch 2 starts fresh at seq=0 and must NOT be dropped despite epoch 1 reaching seq=1.
    client
        .send_unreliable_sequenced(ch, c2s_seq_epoch2.clone())
        .await;

    let expected_c2s = [
        (Reliability::ReliableOrdered, c2s_ord0),
        (Reliability::UnreliableSequenced, c2s_seq_ok),
        (Reliability::ReliableOrdered, c2s_ord1),
        (Reliability::UnreliableSequenced, c2s_seq_epoch2),
    ];
    for (want_rel, want_payload) in expected_c2s {
        match timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("timed out waiting for C->S ChannelId(5) payload")
            .unwrap()
        {
            PeerEvent::Payload {
                peer,
                reliability,
                channel,
                payload,
            } => {
                assert_eq!(peer, peer_id);
                assert_eq!(channel, ch);
                assert_eq!(reliability, want_rel);
                assert_eq!(payload, want_payload);
            }
            other => panic!("expected PeerEvent::Payload, got {other:?}"),
        }
    }

    assert!(handle.shutdown_and_wait(Duration::from_secs(2)).await);
}

#[tokio::test]
async fn retry_exhaustion_evicts_unacked_peer_while_healthy_peer_continues() {
    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x0E1C_7000,
        max_connections: 4,
        max_mtu: 1200,
        max_packets_per_sec_per_peer: 300,
        max_split_packet_bytes: 64 * 1024,
        // Long idle timeout proves disconnect is triggered by retry exhaustion, not inactivity.
        idle_timeout: Duration::from_secs(10),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut bad_client = TestClient::new(addr, 0xBAD0_0001).await;
    let mut good_client = TestClient::new(addr, 0x600D_0002).await;

    let _ = bad_client.complete_handshake().await;
    let _ = good_client.complete_handshake().await;

    let mut peers = std::collections::HashMap::new();
    for _ in 0..2 {
        match timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("timed out waiting for PeerEvent::Connected")
            .unwrap()
        {
            PeerEvent::Connected {
                peer, client_guid, ..
            } => {
                peers.insert(client_guid, peer);
            }
            other => panic!("expected PeerEvent::Connected, got {other:?}"),
        }
    }
    let bad_peer = peers[&0xBAD0_0001];
    let good_peer = peers[&0x600D_0002];

    // Send a reliable packet to `bad_peer` and capture its datagram sequence WITHOUT ACKing it.
    let unacked_payload = make_pz_payload(0x0028, 64);
    handle
        .send(OutboundPacket {
            peer: bad_peer,
            reliability: Reliability::ReliableOrdered,
            channel: ChannelId(0),
            payload: unacked_payload,
        })
        .await
        .unwrap();

    let mut raw_buf = vec![0u8; 2048];
    let target_seq = loop {
        let len = timeout(Duration::from_secs(3), bad_client.socket.recv(&mut raw_buf))
            .await
            .expect("timed out waiting for server data datagram")
            .unwrap();
        if let Ok(dg) = DataDatagram::decode(&raw_buf[..len]) {
            break dg.sequence;
        }
    };

    // Repeatedly NACK each retransmitted datagram past MAX_RETRIES while keeping the peer alive
    // with pings (matches RakNet 4.x, where re-packed retransmits receive new datagram sequences).
    let mut active_seq = target_seq;
    let ping_wire = ConnectedControlPacket::ConnectedPing { ping_time: 1234 }
        .encode()
        .unwrap();
    let disconnected = timeout(Duration::from_secs(3), async {
        loop {
            while let Ok(len) = bad_client.socket.try_recv(&mut raw_buf) {
                if let Ok(dg) = DataDatagram::decode(&raw_buf[..len])
                    && dg.frames.iter().any(|f| f.reliability.is_reliable())
                {
                    active_seq = dg.sequence;
                }
            }
            let nack_wire = barricade_raknet::encode_nack(&[AckRange::single(active_seq)]).unwrap();
            let _ = bad_client.socket.send(&nack_wire).await;
            bad_client.send_unreliable(ping_wire.clone()).await;
            match timeout(Duration::from_millis(25), events.recv()).await {
                Ok(Some(PeerEvent::Disconnected { peer, reason })) => break (peer, reason),
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => panic!("event stream closed unexpectedly"),
            }
        }
    })
    .await
    .expect("bad peer must disconnect quickly once retry budget is exhausted");

    assert_eq!(disconnected, (bad_peer, DisconnectReason::TimedOut));

    // Verify `good_peer` continues exchanging both ReliableOrdered and UnreliableSequenced cleanly.
    let ok_s2c = make_pz_payload(0x000D, 32);
    handle
        .send(OutboundPacket {
            peer: good_peer,
            reliability: Reliability::ReliableOrdered,
            channel: ChannelId(5),
            payload: ok_s2c.clone(),
        })
        .await
        .unwrap();
    let frame = good_client.recv_next_frame().await;
    assert_eq!(frame.ordering_channel, Some(ChannelId(5)));
    assert_eq!(frame.message, DecodedMessage::Application(ok_s2c));

    let ok_c2s = make_pz_payload(0x000E, 28);
    good_client
        .send_unreliable_sequenced(ChannelId(5), ok_c2s.clone())
        .await;
    match timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("healthy peer must still deliver C->S traffic")
        .unwrap()
    {
        PeerEvent::Payload {
            peer,
            reliability,
            channel,
            payload,
        } => {
            assert_eq!(peer, good_peer);
            assert_eq!(reliability, Reliability::UnreliableSequenced);
            assert_eq!(channel, ChannelId(5));
            assert_eq!(payload, ok_c2s);
        }
        other => panic!("expected PeerEvent::Payload from healthy peer, got {other:?}"),
    }

    assert!(handle.shutdown_and_wait(Duration::from_secs(2)).await);
}

#[tokio::test]
async fn sixteen_channel_mixed_reliability_concurrent_stress_no_cross_channel_stranding() {
    const CHANNELS: u8 = 16;
    const KIND_ORDERED: u8 = 1;
    const KIND_RELIABLE: u8 = 2;
    const KIND_SEQUENCED: u8 = 3;

    fn tagged_payload(ch: u8, kind: u8, seq: u8, len: usize) -> Bytes {
        assert!(len >= 6);
        let mut data = Vec::with_capacity(len);
        data.push(ID_USER_PACKET_ENUM);
        data.push(0x16);
        data.push(ch);
        data.push(kind);
        data.push(seq);
        data.push(ch ^ kind ^ seq);
        for i in 6..len {
            data.push(((i as u8).wrapping_mul(31)).wrapping_add(ch ^ seq));
        }
        Bytes::from(data)
    }

    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x0016_0016_CAFE_BABE,
        max_connections: 4,
        max_mtu: 1200,
        max_packets_per_sec_per_peer: 2_000,
        max_split_packet_bytes: 64 * 1024,
        idle_timeout: Duration::from_secs(10),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut client = TestClient::new(addr, 0x1616_1616).await;
    let _ = client.complete_handshake().await;

    let peer_id = match timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("timed out waiting for PeerEvent::Connected")
        .unwrap()
    {
        PeerEvent::Connected { peer, .. } => peer,
        other => panic!("expected PeerEvent::Connected, got {other:?}"),
    };

    // 1. C->S stress: deliberately hold back next_order[0] on ChannelId(0) by
    // sending next_order[0].next() first, then blast mixed ReliableOrdered,
    // Reliable, and UnreliableSequenced across ChannelId(0..16) concurrently.
    let ch0_hold_ord = client.next_order[0];
    let ch0_ord0_payload = tagged_payload(0, KIND_ORDERED, 0, 20);
    let ch0_ord1_payload = tagged_payload(0, KIND_ORDERED, 1, 20);
    client
        .send_raw_reliable_ordered(ChannelId(0), ch0_hold_ord.next(), ch0_ord1_payload.clone())
        .await;

    let mut expected_c2s_ordered: [Vec<Bytes>; CHANNELS as usize] =
        std::array::from_fn(|_| Vec::new());
    let mut expected_c2s_reliable = std::collections::BTreeSet::new();
    let mut expected_c2s_sequenced: [Vec<Bytes>; CHANNELS as usize] =
        std::array::from_fn(|_| Vec::new());

    for ch in 0..CHANNELS {
        let rel_payload = tagged_payload(ch, KIND_RELIABLE, 0, 18);
        expected_c2s_reliable.insert(rel_payload.clone());
        client.send_reliable(rel_payload).await;
    }
    for ch in 1..CHANNELS {
        let channel = ChannelId(ch);
        let ord0 = tagged_payload(ch, KIND_ORDERED, 0, 22);
        expected_c2s_ordered[usize::from(ch)].push(ord0.clone());
        client.send_reliable_ordered(channel, ord0).await;

        let seq_ok = tagged_payload(ch, KIND_SEQUENCED, 1, 16);
        let seq_stale = tagged_payload(ch, KIND_SEQUENCED, 0, 16);
        expected_c2s_sequenced[usize::from(ch)].push(seq_ok.clone());
        client
            .send_raw_sequenced(channel, U24::new(1), U24::new(1), seq_ok)
            .await;
        client
            .send_raw_sequenced(channel, U24::new(1), U24::new(0), seq_stale)
            .await;
    }
    for ch in 1..CHANNELS {
        let channel = ChannelId(ch);
        let ord1 = tagged_payload(ch, KIND_ORDERED, 1, 24);
        expected_c2s_ordered[usize::from(ch)].push(ord1.clone());
        client.send_reliable_ordered(channel, ord1).await;

        let seq_epoch2 = tagged_payload(ch, KIND_SEQUENCED, 2, 16);
        expected_c2s_sequenced[usize::from(ch)].push(seq_epoch2.clone());
        client.send_unreliable_sequenced(channel, seq_epoch2).await;

        let ord2 = tagged_payload(ch, KIND_ORDERED, 2, 26);
        expected_c2s_ordered[usize::from(ch)].push(ord2.clone());
        client.send_reliable_ordered(channel, ord2).await;
    }

    let mut got_c2s_ordered: [Vec<Bytes>; CHANNELS as usize] = std::array::from_fn(|_| Vec::new());
    let mut got_c2s_reliable = std::collections::BTreeSet::new();
    let mut got_c2s_sequenced: [Vec<Bytes>; CHANNELS as usize] =
        std::array::from_fn(|_| Vec::new());

    let expected_unblocked = 16usize + 15 * 3 + 15 * 2;
    for _ in 0..expected_unblocked {
        match timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("timed out waiting for unblocked C->S frames across channels 1..16")
            .unwrap()
        {
            PeerEvent::Payload {
                peer,
                reliability,
                channel,
                payload,
            } => {
                assert_eq!(peer, peer_id);
                let tag_ch = payload[2];
                match reliability {
                    Reliability::ReliableOrdered => {
                        assert_ne!(
                            channel,
                            ChannelId(0),
                            "ChannelId(0) order=1 must stay buffered until order=0 arrives"
                        );
                        assert_eq!(channel, ChannelId(tag_ch));
                        got_c2s_ordered[usize::from(tag_ch)].push(payload);
                    }
                    Reliability::Reliable => {
                        assert!(got_c2s_reliable.insert(payload));
                    }
                    Reliability::UnreliableSequenced => {
                        assert_eq!(channel, ChannelId(tag_ch));
                        got_c2s_sequenced[usize::from(tag_ch)].push(payload);
                    }
                    other => panic!("unexpected C->S reliability: {other:?}"),
                }
            }
            other => panic!("expected PeerEvent::Payload, got {other:?}"),
        }
    }

    assert_eq!(got_c2s_reliable, expected_c2s_reliable);
    for ch in 1..usize::from(CHANNELS) {
        assert_eq!(
            got_c2s_ordered[ch], expected_c2s_ordered[ch],
            "C->S ReliableOrdered mismatch on channel {ch}"
        );
        assert_eq!(
            got_c2s_sequenced[ch], expected_c2s_sequenced[ch],
            "C->S UnreliableSequenced mismatch on channel {ch}"
        );
    }

    // Release the held-back order=0 frame on ChannelId(0) and confirm [ord0, ord1] flush in order.
    client
        .send_raw_reliable_ordered(ChannelId(0), ch0_hold_ord, ch0_ord0_payload.clone())
        .await;
    let mut ch0_flushed = Vec::new();
    for _ in 0..2 {
        match timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("timed out waiting for released ChannelId(0) frames")
            .unwrap()
        {
            PeerEvent::Payload {
                peer,
                reliability,
                channel,
                payload,
            } => {
                assert_eq!(peer, peer_id);
                assert_eq!(reliability, Reliability::ReliableOrdered);
                assert_eq!(channel, ChannelId(0));
                ch0_flushed.push(payload);
            }
            other => panic!("expected PeerEvent::Payload on ChannelId(0), got {other:?}"),
        }
    }
    assert_eq!(ch0_flushed, vec![ch0_ord0_payload, ch0_ord1_payload]);

    // 2. S->C stress: interleave ReliableOrdered (including multi-part split frames
    // on even channels), Reliable, and UnreliableSequenced across ChannelId(0..16).
    let mut expected_s2c_ordered: [Vec<Bytes>; CHANNELS as usize] =
        std::array::from_fn(|_| Vec::new());
    let mut expected_s2c_reliable = std::collections::BTreeSet::new();
    let mut expected_s2c_seq_count = 0usize;

    let base_ord = |ch: u8| -> u32 { if ch == 0 { 1 } else { 0 } };

    for round in 0u8..3 {
        for ch in 0..CHANNELS {
            let channel = ChannelId(ch);
            let ord_len = if round == 1 && ch.is_multiple_of(2) {
                1_600
            } else {
                28
            };
            let ord_payload = tagged_payload(ch, KIND_ORDERED, round, ord_len);
            expected_s2c_ordered[usize::from(ch)].push(ord_payload.clone());
            handle
                .send(OutboundPacket {
                    peer: peer_id,
                    reliability: Reliability::ReliableOrdered,
                    channel,
                    payload: ord_payload,
                })
                .await
                .unwrap();

            let rel_payload = tagged_payload(ch, KIND_RELIABLE, round, 24);
            expected_s2c_reliable.insert(rel_payload.clone());
            handle
                .send(OutboundPacket {
                    peer: peer_id,
                    reliability: Reliability::Reliable,
                    channel,
                    payload: rel_payload,
                })
                .await
                .unwrap();

            if round < 2 {
                let seq_payload = tagged_payload(ch, KIND_SEQUENCED, round, 20);
                expected_s2c_seq_count += 1;
                handle
                    .send(OutboundPacket {
                        peer: peer_id,
                        reliability: Reliability::UnreliableSequenced,
                        channel,
                        payload: seq_payload,
                    })
                    .await
                    .unwrap();
            }
        }
    }

    let mut got_s2c_ordered: [Vec<(U24, Bytes)>; CHANNELS as usize] =
        std::array::from_fn(|_| Vec::new());
    let mut got_s2c_reliable = std::collections::BTreeSet::new();
    let mut got_s2c_sequenced = 0usize;
    let total_expected_s2c = usize::from(CHANNELS) * 3 * 2 + expected_s2c_seq_count;

    for _ in 0..total_expected_s2c {
        let frame = client.recv_next_frame().await;
        let DecodedMessage::Application(payload) = frame.message else {
            panic!("expected Application frame, got {:?}", frame.message);
        };
        let tag_ch = payload[2];
        let tag_kind = payload[3];
        let tag_round = payload[4];
        match frame.reliability {
            WireReliability::ReliableOrdered => {
                assert_eq!(tag_kind, KIND_ORDERED);
                assert_eq!(frame.ordering_channel, Some(ChannelId(tag_ch)));
                assert_eq!(frame.sequencing_index, None);
                let ord_idx = frame.ordering_index.expect("ReliableOrdered needs ord idx");
                got_s2c_ordered[usize::from(tag_ch)].push((ord_idx, payload));
            }
            WireReliability::Reliable => {
                assert_eq!(tag_kind, KIND_RELIABLE);
                assert_eq!(frame.ordering_channel, None);
                assert!(got_s2c_reliable.insert(payload));
            }
            WireReliability::UnreliableSequenced => {
                assert_eq!(tag_kind, KIND_SEQUENCED);
                assert_eq!(frame.ordering_channel, Some(ChannelId(tag_ch)));
                assert_eq!(
                    frame.ordering_index,
                    Some(U24::new(base_ord(tag_ch) + u32::from(tag_round) + 1))
                );
                assert_eq!(frame.sequencing_index, Some(U24::new(0)));
                got_s2c_sequenced += 1;
            }
            other => panic!("unexpected S->C wire reliability: {other:?}"),
        }
    }

    assert_eq!(got_s2c_reliable, expected_s2c_reliable);
    assert_eq!(got_s2c_sequenced, expected_s2c_seq_count);
    for ch in 0..CHANNELS {
        let idx = usize::from(ch);
        assert_eq!(
            got_s2c_ordered[idx].len(),
            3,
            "missing S->C ReliableOrdered frames on channel {ch}"
        );
        for (round, (ord_idx, payload)) in got_s2c_ordered[idx].iter().enumerate() {
            assert_eq!(
                *ord_idx,
                U24::new(base_ord(ch) + round as u32),
                "wrong ordering index on channel {ch} round {round}"
            );
            assert_eq!(
                payload, &expected_s2c_ordered[idx][round],
                "payload mismatch on channel {ch} round {round}"
            );
        }
    }

    assert!(handle.shutdown_and_wait(Duration::from_secs(2)).await);
}
