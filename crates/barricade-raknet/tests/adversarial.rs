//! Adversarial transport hardening, coalescing, and fair-flush integration tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use barricade_core::{ChannelId, Reliability};
use barricade_raknet::{
    AckRange, ConnectedControlPacket, DATAGRAM_FLAG_ACK, DATAGRAM_FLAG_DATA_DEFAULT,
    DEFAULT_PROTOCOL_VERSION, DataDatagram, DecodedDatagram, DecodedMessage, EncapsulatedFrame,
    ID_USER_PACKET_ENUM, MAX_SPLIT_FRAGMENTS, OfflinePacket, OpenConnectionRequest1,
    OpenConnectionRequest2, OutboundPacket, PassiveRakNetDecoder, PeerEvent, RakNetConfig,
    RakNetError, RakNetServer, SplitHeader, SplitReassembler, U24, WireReliability,
    coalesce_sequences, decode_ack_ranges, default_internal_addresses, encode_ack, encode_nack,
};
use bytes::{BufMut, Bytes, BytesMut};
use tokio::net::UdpSocket;
use tokio::time::timeout;

#[test]
fn truncated_encapsulated_frame_headers_rejected_across_all_wire_reliability_variants() {
    let variants = [
        WireReliability::Unreliable,
        WireReliability::UnreliableSequenced,
        WireReliability::Reliable,
        WireReliability::ReliableOrdered,
        WireReliability::ReliableSequenced,
        WireReliability::UnreliableWithAckReceipt,
        WireReliability::ReliableWithAckReceipt,
        WireReliability::ReliableOrderedWithAckReceipt,
    ];

    for rel in variants {
        for split in [
            None,
            Some(SplitHeader {
                count: 2,
                id: 0xFFFF,
                index: 1,
            }),
        ] {
            let frame = EncapsulatedFrame {
                reliability: rel,
                reliable_index: rel.is_reliable().then_some(U24::new(0x00FF_FFFF)),
                sequencing_index: rel.is_sequenced().then_some(U24::new(0x00FF_FFFE)),
                ordering_index: rel.is_ordered().then_some(U24::new(0)),
                ordering_channel: rel.is_ordered().then_some(ChannelId(5)),
                split,
                payload: Bytes::from_static(b"\x86\x00\x01ok"),
            };
            let mut raw_frame = BytesMut::new();
            frame.encode(&mut raw_frame).unwrap();

            // Valid full frame decodes cleanly.
            let (decoded, consumed) = EncapsulatedFrame::decode(&raw_frame, 0).unwrap();
            assert_eq!(consumed, raw_frame.len());
            assert_eq!(decoded, frame);

            // Every strict prefix truncation fails with Err and never panics.
            for cut in 0..raw_frame.len() {
                assert!(
                    EncapsulatedFrame::decode(&raw_frame[..cut], 0).is_err(),
                    "variant {rel:?} split={} cut={cut} unexpectedly succeeded",
                    split.is_some()
                );
            }

            // Full datagram wrapper also rejects every truncation length.
            let dg_wire = DataDatagram {
                flags: DATAGRAM_FLAG_DATA_DEFAULT,
                sequence: U24::new(0x00FF_FFFE),
                frames: vec![frame],
            }
            .encode()
            .unwrap();
            for cut in 0..dg_wire.len() {
                assert!(
                    DataDatagram::decode(&dg_wire[..cut]).is_err(),
                    "datagram variant {rel:?} split={} cut={cut} unexpectedly succeeded",
                    split.is_some()
                );
            }
        }
    }

    // Invalid split metadata inside wire frames must be rejected cleanly.
    let mut bad_count_zero = BytesMut::new();
    bad_count_zero.put_u8(0x10); // Unreliable + split
    bad_count_zero.put_u16(8);
    bad_count_zero.put_u32(0); // count = 0
    bad_count_zero.put_u16(7);
    bad_count_zero.put_u32(0);
    bad_count_zero.put_u8(0xAA);
    assert!(matches!(
        EncapsulatedFrame::decode(&bad_count_zero, 0),
        Err(RakNetError::MalformedPacket)
    ));

    let mut bad_index = BytesMut::new();
    bad_index.put_u8(0x10);
    bad_index.put_u16(8);
    bad_index.put_u32(3); // count = 3
    bad_index.put_u16(7);
    bad_index.put_u32(3); // index == count (out of range)
    bad_index.put_u8(0xAA);
    assert!(matches!(
        EncapsulatedFrame::decode(&bad_index, 0),
        Err(RakNetError::MalformedPacket)
    ));
}

#[test]
fn u24_wraparound_ack_and_nack_ranges_roundtrip() {
    let seqs = [
        U24::new(0x00FF_FFFE),
        U24::new(0x00FF_FFFF),
        U24::new(0x0000_0000),
        U24::new(0x0000_0001),
    ];
    let ranges = coalesce_sequences(&seqs);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].start, U24::new(0x00FF_FFFE));
    assert_eq!(ranges[0].end, U24::new(0x0000_0001));
    assert_eq!(ranges[0].len(), 4);
    assert!(ranges[0].contains(U24::new(0x00FF_FFFF)));
    assert!(ranges[0].contains(U24::ZERO));
    assert!(!ranges[0].contains(U24::new(2)));

    let ack = encode_ack(&ranges).unwrap();
    assert_eq!(ack[0], DATAGRAM_FLAG_ACK);
    let (ack_decoded, ack_total) = decode_ack_ranges(&ack[1..]).unwrap();
    assert_eq!(ack_decoded, ranges);
    assert_eq!(ack_total, 4);

    let nack = encode_nack(&ranges).unwrap();
    let (nack_decoded, nack_total) = decode_ack_ranges(&nack[1..]).unwrap();
    assert_eq!(nack_decoded, ranges);
    assert_eq!(nack_total, 4);
}

#[test]
fn split_reassembler_survives_dos_bombs_and_exact_limit_boundary() {
    let max_bytes = 32usize;
    let mut asm = SplitReassembler::new(max_bytes, 4, Duration::from_secs(5));
    let t0 = Instant::now();

    // 1. Zero-length fragment rejected.
    assert!(matches!(
        asm.push(
            SplitHeader {
                count: 2,
                id: 1,
                index: 0,
            },
            Bytes::new(),
            t0
        ),
        Err(RakNetError::MalformedPacket)
    ));

    // 2. Out-of-range split index and count=0 rejected.
    assert!(matches!(
        asm.push(
            SplitHeader {
                count: 2,
                id: 1,
                index: 2,
            },
            Bytes::from_static(b"x"),
            t0
        ),
        Err(RakNetError::MalformedPacket)
    ));
    assert!(matches!(
        asm.push(
            SplitHeader {
                count: 0,
                id: 1,
                index: 0,
            },
            Bytes::from_static(b"x"),
            t0
        ),
        Err(RakNetError::MalformedPacket)
    ));

    // 3. Exceeding MAX_SPLIT_FRAGMENTS rejected without inserting.
    assert!(matches!(
        asm.push(
            SplitHeader {
                count: MAX_SPLIT_FRAGMENTS + 1,
                id: 2,
                index: 0,
            },
            Bytes::from_static(b"x"),
            t0
        ),
        Err(RakNetError::SplitBufferOverflow)
    ));
    assert_eq!(asm.in_flight_count(), 0);

    // 4. Duplicate fragment storm does not double-count bytes or complete early.
    let part0 = Bytes::from(vec![b'A'; 16]);
    for _ in 0..50 {
        assert_eq!(
            asm.push(
                SplitHeader {
                    count: 2,
                    id: 10,
                    index: 0,
                },
                part0.clone(),
                t0
            )
            .unwrap(),
            None
        );
    }
    assert_eq!(asm.stats().duplicates_ignored, 49);

    // 5. Exact max_split_packet_bytes completes cleanly (16 + 16 = 32 == max_bytes).
    let part1 = Bytes::from(vec![b'B'; 16]);
    let exact = asm
        .push(
            SplitHeader {
                count: 2,
                id: 10,
                index: 1,
            },
            part1,
            t0,
        )
        .unwrap()
        .expect("exact max_split_packet_bytes payload must succeed");
    assert_eq!(exact.len(), max_bytes);
    assert_eq!(&exact[..16], &[b'A'; 16]);
    assert_eq!(&exact[16..], &[b'B'; 16]);
    assert_eq!(asm.in_flight_count(), 0);

    // 6. Overlapping/mismatched fragment count for same split ID evicts the group cleanly.
    assert_eq!(
        asm.push(
            SplitHeader {
                count: 3,
                id: 11,
                index: 0,
            },
            Bytes::from_static(b"abcd"),
            t0
        )
        .unwrap(),
        None
    );
    assert!(matches!(
        asm.push(
            SplitHeader {
                count: 2,
                id: 11,
                index: 1,
            },
            Bytes::from_static(b"efgh"),
            t0
        ),
        Err(RakNetError::MalformedPacket)
    ));
    assert_eq!(asm.in_flight_count(), 0);

    // 7. max_split_packet_bytes + 1 rejected and group cleaned up.
    assert_eq!(
        asm.push(
            SplitHeader {
                count: 2,
                id: 12,
                index: 0,
            },
            Bytes::from(vec![b'C'; 16]),
            t0
        )
        .unwrap(),
        None
    );
    assert!(matches!(
        asm.push(
            SplitHeader {
                count: 2,
                id: 12,
                index: 1,
            },
            Bytes::from(vec![b'D'; 17]),
            t0
        ),
        Err(RakNetError::SplitBufferOverflow)
    ));
    assert_eq!(asm.in_flight_count(), 0);

    // 8. Flood of unique split IDs stays strictly bounded by max_inflight (4).
    for id in 100u16..200u16 {
        let _ = asm
            .push(
                SplitHeader {
                    count: 2,
                    id,
                    index: 0,
                },
                Bytes::from_static(b"x"),
                t0,
            )
            .unwrap();
        assert!(asm.in_flight_count() <= 4);
    }
    assert!(asm.stats().evicted >= 96);

    // 9. Incomplete DoS split groups expire cleanly once split_timeout elapses.
    assert_eq!(asm.expire(t0 + Duration::from_secs(6)), 4);
    assert_eq!(asm.in_flight_count(), 0);

    // 10. Split ID 0xFFFF and 0x0000 coexist without colliding.
    let mut wrap_asm = SplitReassembler::new(1024, 4, Duration::from_secs(5));
    assert_eq!(
        wrap_asm
            .push(
                SplitHeader {
                    count: 2,
                    id: 0xFFFF,
                    index: 0,
                },
                Bytes::from_static(b"hi-"),
                t0
            )
            .unwrap(),
        None
    );
    assert_eq!(
        wrap_asm
            .push(
                SplitHeader {
                    count: 2,
                    id: 0x0000,
                    index: 0,
                },
                Bytes::from_static(b"lo-"),
                t0
            )
            .unwrap(),
        None
    );
    assert_eq!(
        wrap_asm
            .push(
                SplitHeader {
                    count: 2,
                    id: 0x0000,
                    index: 1,
                },
                Bytes::from_static(b"end"),
                t0
            )
            .unwrap(),
        Some(Bytes::from_static(b"lo-end"))
    );
    assert_eq!(
        wrap_asm
            .push(
                SplitHeader {
                    count: 2,
                    id: 0xFFFF,
                    index: 1,
                },
                Bytes::from_static(b"end"),
                t0
            )
            .unwrap(),
        Some(Bytes::from_static(b"hi-end"))
    );
}

struct MiniClient {
    socket: UdpSocket,
    target: SocketAddr,
    mtu: u16,
    next_dg_seq: U24,
    next_reliable: U24,
    next_order: U24,
    decoder: PassiveRakNetDecoder,
}

impl MiniClient {
    async fn connect(target: SocketAddr, guid: u64, mtu: u16) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut client = Self {
            socket,
            target,
            mtu,
            next_dg_seq: U24::ZERO,
            next_reliable: U24::ZERO,
            next_order: U24::ZERO,
            decoder: PassiveRakNetDecoder::new(256 * 1024),
        };

        let req1 = OfflinePacket::OpenConnectionRequest1(OpenConnectionRequest1 {
            protocol_version: DEFAULT_PROTOCOL_VERSION,
            mtu_size: mtu,
        })
        .encode()
        .unwrap();
        client.socket.send_to(&req1, target).await.unwrap();
        let DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply1(r1)) =
            client.recv_decoded().await
        else {
            panic!("expected OpenConnectionReply1");
        };
        client.mtu = r1.mtu_size;

        let req2 = OfflinePacket::OpenConnectionRequest2(OpenConnectionRequest2 {
            server_address: target,
            mtu_size: client.mtu,
            client_guid: guid,
        })
        .encode()
        .unwrap();
        client.socket.send_to(&req2, target).await.unwrap();
        assert!(matches!(
            client.recv_decoded().await,
            DecodedDatagram::Offline(OfflinePacket::OpenConnectionReply2(_))
        ));

        let conn_req = ConnectedControlPacket::ConnectionRequest {
            client_guid: guid,
            request_time: 1,
            use_security: false,
        }
        .encode()
        .unwrap();
        client.send_reliable_ordered(conn_req).await;

        let (request_time, reply_time) = 'accept: loop {
            if let DecodedDatagram::Data {
                sequence, frames, ..
            } = client.recv_decoded().await
            {
                client.send_ack(sequence).await;
                for frame in frames {
                    if let DecodedMessage::Control(
                        ConnectedControlPacket::ConnectionRequestAccepted {
                            request_time,
                            reply_time,
                            ..
                        },
                    ) = frame.message
                    {
                        break 'accept (request_time, reply_time);
                    }
                }
            }
        };

        let incoming = ConnectedControlPacket::NewIncomingConnection {
            server_address: target,
            internal_addresses: default_internal_addresses(),
            request_time,
            reply_time,
        }
        .encode()
        .unwrap();
        client.send_reliable_ordered(incoming).await;
        client
    }

    async fn send_reliable_ordered(&mut self, payload: Bytes) {
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: self.next_dg_seq,
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::ReliableOrdered,
                reliable_index: Some(self.next_reliable),
                sequencing_index: None,
                ordering_index: Some(self.next_order),
                ordering_channel: Some(ChannelId(0)),
                split: None,
                payload,
            }],
        }
        .encode()
        .unwrap();
        self.next_dg_seq = self.next_dg_seq.next();
        self.next_reliable = self.next_reliable.next();
        self.next_order = self.next_order.next();
        self.socket.send_to(&dg, self.target).await.unwrap();
    }

    async fn send_ack(&self, seq: U24) {
        let ack = encode_ack(&[AckRange::single(seq)]).unwrap();
        self.socket.send_to(&ack, self.target).await.unwrap();
    }

    async fn send_nack(&self, seq: U24) {
        let nack = encode_nack(&[AckRange::single(seq)]).unwrap();
        self.socket.send_to(&nack, self.target).await.unwrap();
    }

    async fn recv_raw(&self) -> Vec<u8> {
        let mut buf = vec![0u8; 4096];
        let (len, _) = timeout(Duration::from_secs(5), self.socket.recv_from(&mut buf))
            .await
            .expect("timed out waiting for UDP datagram")
            .unwrap();
        buf.truncate(len);
        buf
    }

    async fn recv_decoded(&mut self) -> DecodedDatagram {
        let raw = self.recv_raw().await;
        self.decoder.decode(&raw).unwrap()
    }
}

#[tokio::test]
async fn live_udp_coalesces_mixed_frames_and_nack_retransmits_only_reliable() {
    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x0C0A_1E5C,
        max_connections: 4,
        max_mtu: 1400,
        max_packets_per_sec_per_peer: 1000,
        max_split_packet_bytes: 256 * 1024,
        idle_timeout: Duration::from_secs(10),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut client = MiniClient::connect(addr, 0xAAAA_0001, 1400).await;
    let peer_id = match timeout(Duration::from_secs(3), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Connected { peer, .. } => peer,
        other => panic!("expected Connected, got {other:?}"),
    };

    // Send 4 small mixed frames back-to-back while server drains command queue.
    let items = [
        (
            Reliability::ReliableOrdered,
            ChannelId(1),
            Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x10, 1]),
        ),
        (
            Reliability::Unreliable,
            ChannelId(0),
            Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x11, 2]),
        ),
        (
            Reliability::UnreliableSequenced,
            ChannelId(5),
            Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x12, 3]),
        ),
        (
            Reliability::Reliable,
            ChannelId(2),
            Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x13, 4]),
        ),
    ];
    for (reliability, channel, payload) in items {
        handle
            .send(OutboundPacket {
                peer: peer_id,
                reliability,
                channel,
                payload,
            })
            .await
            .unwrap();
    }

    // Collect the first data datagram(s) containing all 4 initial frames (skipping any ACK).
    let mut initial_seq = None;
    let mut initial_raw_frames = 0usize;
    let mut received_dgs = 0usize;
    while initial_raw_frames < 4 {
        let raw = client.recv_raw().await;
        assert!(
            raw.len() <= 1400 - 28,
            "datagram {} exceeded MTU-28",
            raw.len()
        );
        let decoded = client.decoder.decode(&raw).unwrap();
        if let DecodedDatagram::Data {
            sequence,
            raw_frame_count,
            ..
        } = decoded
        {
            if initial_seq.is_none() {
                initial_seq = Some(sequence);
            }
            initial_raw_frames += raw_frame_count;
            received_dgs += 1;
        }
    }
    assert!(received_dgs <= 4);

    // NACK the first data datagram past cooldown and verify NO unreliable frames are retransmitted.
    let nack_seq = initial_seq.unwrap();
    let mut retransmit_payloads = Vec::new();
    let _ = timeout(Duration::from_millis(500), async {
        let mut buf = vec![0u8; 4096];
        loop {
            client.send_nack(nack_seq).await;
            let Ok(Ok((len, _))) =
                timeout(Duration::from_millis(15), client.socket.recv_from(&mut buf)).await
            else {
                continue;
            };
            let raw = &buf[..len];
            assert!(raw.len() <= 1400 - 28);
            if let Ok(DecodedDatagram::Data {
                sequence, frames, ..
            }) = client.decoder.decode(raw)
            {
                client.send_ack(sequence).await;
                for f in frames {
                    assert!(
                        f.reliability.is_reliable(),
                        "NACK retransmitted non-reliable frame: {:?}",
                        f.reliability
                    );
                    if let DecodedMessage::Application(p) = f.message {
                        retransmit_payloads.push(p);
                    }
                }
                if !retransmit_payloads.is_empty() {
                    break;
                }
            }
        }
    })
    .await;
    assert!(
        !retransmit_payloads.is_empty(),
        "expected reliable frame(s) to retransmit on NACK"
    );
    assert!(
        retransmit_payloads
            .iter()
            .all(|p| p[2] == 0x10 || p[2] == 0x13)
    );
    assert!(handle.shutdown_and_wait(Duration::from_secs(2)).await);
}

#[tokio::test]
async fn fair_flush_prevents_chunk_burst_peer_from_starving_movement_peer() {
    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x0FA1_0001,
        max_connections: 4,
        max_mtu: 1400,
        max_packets_per_sec_per_peer: 2000,
        max_split_packet_bytes: 256 * 1024,
        idle_timeout: Duration::from_secs(10),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let mut heavy = MiniClient::connect(addr, 0xBEEF_0001, 1400).await;
    let mut light = MiniClient::connect(addr, 0xBEEF_0002, 1400).await;

    let mut peers = std::collections::HashMap::new();
    for _ in 0..2 {
        match timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            PeerEvent::Connected {
                peer, client_guid, ..
            } => {
                peers.insert(client_guid, peer);
            }
            other => panic!("expected Connected, got {other:?}"),
        }
    }
    let heavy_peer = peers[&0xBEEF_0001];
    let light_peer = peers[&0xBEEF_0002];

    // Flood heavy_peer with 169 chunk-sized 2500B frames while light_peer gets 8 small 40B moves.
    let chunk_payload = {
        let mut v = vec![0x5A; 2500];
        v[0] = ID_USER_PACKET_ENUM;
        v[1] = 0x00;
        v[2] = 0x28;
        Bytes::from(v)
    };
    let move_payload = {
        let mut v = vec![0x11; 40];
        v[0] = ID_USER_PACKET_ENUM;
        v[1] = 0x00;
        v[2] = 0x0D;
        Bytes::from(v)
    };

    let h_heavy = handle.clone();
    let h_light = handle.clone();
    let send_heavy = tokio::spawn(async move {
        for _ in 0..169 {
            h_heavy
                .send(OutboundPacket {
                    peer: heavy_peer,
                    reliability: Reliability::ReliableOrdered,
                    channel: ChannelId(0),
                    payload: chunk_payload.clone(),
                })
                .await
                .unwrap();
        }
    });
    let send_light = tokio::spawn(async move {
        for _ in 0..8 {
            h_light
                .send(OutboundPacket {
                    peer: light_peer,
                    reliability: Reliability::ReliableOrdered,
                    channel: ChannelId(5),
                    payload: move_payload.clone(),
                })
                .await
                .unwrap();
        }
    });

    // All 8 movement frames must arrive quickly on `light` even while `heavy` is saturated.
    timeout(Duration::from_secs(2), async {
        let mut light_frames = 0usize;
        while light_frames < 8 {
            let raw = light.recv_raw().await;
            assert!(raw.len() <= 1400 - 28);
            if let DecodedDatagram::Data {
                sequence, frames, ..
            } = light.decoder.decode(&raw).unwrap()
            {
                light.send_ack(sequence).await;
                light_frames += frames
                    .iter()
                    .filter(|f| matches!(f.message, DecodedMessage::Application(_)))
                    .count();
            }
        }
    })
    .await
    .expect("light peer movement starved while heavy peer burst chunks");

    // Drain heavy peer's 169 chunks while enforcing MTU-28 on every wire datagram.
    let heavy_chunks = timeout(Duration::from_secs(10), async {
        let mut received = 0usize;
        while received < 169 {
            let raw = heavy.recv_raw().await;
            assert!(raw.len() <= 1400 - 28);
            if let DecodedDatagram::Data {
                sequence, frames, ..
            } = heavy.decoder.decode(&raw).unwrap()
            {
                heavy.send_ack(sequence).await;
                received += frames
                    .iter()
                    .filter(|f| matches!(f.message, DecodedMessage::Application(_)))
                    .count();
            }
        }
        received
    })
    .await
    .expect("timed out draining heavy peer chunks");
    assert_eq!(heavy_chunks, 169);

    send_heavy.await.unwrap();
    send_light.await.unwrap();
    assert!(handle.shutdown_and_wait(Duration::from_secs(2)).await);
}
