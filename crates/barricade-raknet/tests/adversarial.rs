//! Adversarial transport hardening, coalescing, and fair-flush integration tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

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
use tokio::sync::Mutex;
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
    let t0 = Duration::ZERO;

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
    rx_ch0_next_order: U24,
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
            rx_ch0_next_order: U24::ZERO,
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
                    if frame.reliability.is_ordered()
                        && frame.ordering_channel == Some(ChannelId(0))
                        && let Some(ord) = frame.ordering_index
                    {
                        client.rx_ch0_next_order = ord.next();
                    }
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

struct Xorshift64(u64);

impl Xorshift64 {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

fn make_reliable_payload(ch: u8, seq: u16) -> Bytes {
    let len = if ch == 0 && seq % 12 == 0 { 2400 } else { 52 };
    let mut buf = vec![seq as u8 ^ ch.wrapping_mul(31); len];
    buf[0] = ID_USER_PACKET_ENUM;
    buf[1] = 0x00;
    buf[2] = 0x40;
    buf[3] = ch;
    let [hi, lo] = seq.to_be_bytes();
    buf[4] = hi;
    buf[5] = lo;
    Bytes::from(buf)
}

fn make_unreliable_filler(seq: u16) -> Bytes {
    let mut buf = vec![0xA5; 48];
    buf[0] = ID_USER_PACKET_ENUM;
    buf[1] = 0x00;
    buf[2] = 0x41;
    let [hi, lo] = seq.to_be_bytes();
    buf[3] = hi;
    buf[4] = lo;
    Bytes::from(buf)
}

#[derive(Default)]
struct WanRelayStats {
    total_data_dgs: usize,
    dropped_dgs: usize,
    reordered_dgs: usize,
    dropped_unreliable_seqs: HashSet<u16>,
    dropped_datagrams_with_mixed: usize,
}

#[tokio::test]
async fn wan_10pct_loss_and_reorder_preserves_coalesced_reliable_order_and_never_retransmits_unreliable()
 {
    const CHANNELS: usize = 4;
    const MSGS_PER_CHANNEL: u16 = 60;
    const TOTAL_RELIABLE: usize = CHANNELS * MSGS_PER_CHANNEL as usize;
    const FILLER_COUNT: u16 = 120;

    let config = RakNetConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        server_guid: 0x00AA_10CC,
        max_connections: 4,
        max_mtu: 1400,
        max_packets_per_sec_per_peer: 4000,
        max_split_packet_bytes: 256 * 1024,
        idle_timeout: Duration::from_secs(15),
    };
    let server = RakNetServer::bind(config).await.unwrap();
    let server_addr = server.local_addr();
    let (handle, mut events) = server.spawn();

    let relay_sock = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let relay_addr = relay_sock.local_addr().unwrap();
    let impair_enabled = Arc::new(AtomicBool::new(false));
    let client_addr_slot = Arc::new(Mutex::new(None::<SocketAddr>));
    let relay_stats = Arc::new(Mutex::new(WanRelayStats::default()));
    let relay_stop = Arc::new(AtomicBool::new(false));
    let pending_reorder_len = Arc::new(AtomicUsize::new(0));

    let relay_task = {
        let sock = Arc::clone(&relay_sock);
        let impair = Arc::clone(&impair_enabled);
        let client_slot = Arc::clone(&client_addr_slot);
        let stats = Arc::clone(&relay_stats);
        let stop = Arc::clone(&relay_stop);
        let pending_len = Arc::clone(&pending_reorder_len);
        tokio::spawn(async move {
            let mut rng = Xorshift64(0x9E37_79B9_7F4A_7C15);
            let mut buf = vec![0u8; 4096];
            let mut reorder_buf: Vec<Vec<u8>> = Vec::with_capacity(4);

            loop {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let wait = if reorder_buf.is_empty() {
                    Duration::from_millis(20)
                } else {
                    Duration::from_millis(8)
                };
                let Ok(recv) = timeout(wait, sock.recv_from(&mut buf)).await else {
                    if !reorder_buf.is_empty()
                        && let Some(client_addr) = *client_slot.lock().await
                    {
                        if reorder_buf.len() > 1 {
                            stats.lock().await.reordered_dgs += reorder_buf.len();
                        }
                        while let Some(held) = reorder_buf.pop() {
                            let _ = sock.send_to(&held, client_addr).await;
                        }
                        pending_len.store(0, Ordering::Release);
                    }
                    continue;
                };
                let Ok((len, from)) = recv else {
                    break;
                };
                let pkt = buf[..len].to_vec();
                if from == server_addr {
                    let Some(client_addr) = *client_slot.lock().await else {
                        continue;
                    };
                    if !impair.load(Ordering::Acquire) {
                        let _ = sock.send_to(&pkt, client_addr).await;
                        continue;
                    }
                    let Ok(dg) = DataDatagram::decode(&pkt) else {
                        let _ = sock.send_to(&pkt, client_addr).await;
                        continue;
                    };
                    let mut st = stats.lock().await;
                    st.total_data_dgs += 1;
                    if rng.next_u64() % 10 == 0 {
                        st.dropped_dgs += 1;
                        let mut has_rel = false;
                        let mut has_unrel = false;
                        for f in &dg.frames {
                            if f.reliability.is_reliable() {
                                has_rel = true;
                            } else {
                                has_unrel = true;
                                if f.payload.len() >= 5 && f.payload[2] == 0x41 {
                                    let seq = u16::from_be_bytes([f.payload[3], f.payload[4]]);
                                    st.dropped_unreliable_seqs.insert(seq);
                                }
                            }
                        }
                        if has_rel && has_unrel {
                            st.dropped_datagrams_with_mixed += 1;
                        }
                        continue;
                    }
                    if rng.next_u64() % 3 != 0 {
                        reorder_buf.push(pkt);
                        pending_len.store(reorder_buf.len(), Ordering::Release);
                        if reorder_buf.len() >= 4 {
                            st.reordered_dgs += reorder_buf.len();
                            drop(st);
                            while let Some(held) = reorder_buf.pop() {
                                let _ = sock.send_to(&held, client_addr).await;
                            }
                            pending_len.store(0, Ordering::Release);
                        }
                    } else {
                        drop(st);
                        let _ = sock.send_to(&pkt, client_addr).await;
                    }
                } else {
                    let mut slot = client_slot.lock().await;
                    *slot = Some(from);
                    drop(slot);
                    let _ = sock.send_to(&pkt, server_addr).await;
                }
            }
        })
    };

    let client = MiniClient::connect(relay_addr, 0xCA11_10CC, 1400).await;
    let peer_id = match timeout(Duration::from_secs(3), events.recv())
        .await
        .unwrap()
        .unwrap()
    {
        PeerEvent::Connected { peer, .. } => peer,
        other => panic!("expected Connected, got {other:?}"),
    };
    impair_enabled.store(true, Ordering::Release);

    // Send across 4 ReliableOrdered channels and 1 UnreliableSequenced filler channel concurrently
    // so ServerRuntime drains and coalesces mixed datagrams while keeping per-channel FIFO order.
    let mut send_tasks = Vec::with_capacity(CHANNELS + 1);
    for ch in 0u8..(CHANNELS as u8) {
        let h = handle.clone();
        send_tasks.push(tokio::spawn(async move {
            for seq in 0..MSGS_PER_CHANNEL {
                h.send(OutboundPacket {
                    peer: peer_id,
                    reliability: Reliability::ReliableOrdered,
                    channel: ChannelId(ch),
                    payload: make_reliable_payload(ch, seq),
                })
                .await
                .unwrap();
            }
        }));
    }
    {
        let h = handle.clone();
        send_tasks.push(tokio::spawn(async move {
            for fseq in 0..FILLER_COUNT {
                h.send(OutboundPacket {
                    peer: peer_id,
                    reliability: Reliability::UnreliableSequenced,
                    channel: ChannelId(5),
                    payload: make_unreliable_filler(fseq),
                })
                .await
                .unwrap();
            }
        }));
    }

    let mut delivered: [Vec<u16>; CHANNELS] = std::array::from_fn(|_| Vec::new());
    let mut next_order: [U24; CHANNELS] = [U24::ZERO; CHANNELS];
    next_order[0] = client.rx_ch0_next_order;
    let mut reorder_ch: [HashMap<U24, Bytes>; CHANNELS] = std::array::from_fn(|_| HashMap::new());
    let mut seen_reliable_idx: HashSet<U24> = HashSet::new();
    let mut seen_order_idx: [HashSet<U24>; CHANNELS] = std::array::from_fn(|_| HashSet::new());
    let mut rx_split = SplitReassembler::with_max_bytes(256 * 1024);
    let mut unreliable_seen = HashSet::new();
    let mut duplicate_reliable = 0usize;
    let mut coalesced_dgs = 0usize;
    let mut mixed_dgs = 0usize;
    let mut highest_seq: Option<U24> = None;
    let mut missing_seqs: HashMap<U24, u8> = HashMap::new();

    let recv_res = timeout(Duration::from_secs(5), async {
        let mut buf = vec![0u8; 4096];
        loop {
            let delivered_total: usize = delivered.iter().map(Vec::len).sum();
            if delivered_total == TOTAL_RELIABLE {
                break;
            }
            let Ok(Ok((len, _))) =
                timeout(Duration::from_millis(20), client.socket.recv_from(&mut buf)).await
            else {
                if !missing_seqs.is_empty() {
                    let nack_list: Vec<U24> = missing_seqs.keys().copied().collect();
                    missing_seqs.retain(|_, rounds| {
                        *rounds = rounds.saturating_add(1);
                        *rounds < 4
                    });
                    let ranges = coalesce_sequences(&nack_list);
                    if let Ok(nack) = encode_nack(&ranges) {
                        let _ = client.socket.send_to(&nack, relay_addr).await;
                    }
                }
                continue;
            };
            let raw = &buf[..len];
            assert!(
                raw.len() <= 1400 - 28,
                "datagram {} exceeded IPv4 MTU-28",
                raw.len()
            );
            let Ok(dg) = DataDatagram::decode(raw) else {
                continue;
            };
            if dg.frames.len() >= 2 {
                coalesced_dgs += 1;
            }
            let has_rel = dg.frames.iter().any(|f| f.reliability.is_reliable());
            let has_unrel = dg.frames.iter().any(|f| !f.reliability.is_reliable());
            if has_rel && has_unrel {
                mixed_dgs += 1;
            }
            client.send_ack(dg.sequence).await;
            missing_seqs.remove(&dg.sequence);
            match highest_seq {
                None => highest_seq = Some(dg.sequence),
                Some(prev) => {
                    let diff = dg.sequence.seq_diff(prev);
                    if diff > 1 {
                        for off in 1..diff.min(128) {
                            missing_seqs
                                .entry(prev.wrapping_add(off as u32))
                                .or_insert(0);
                        }
                    }
                    if diff > 0 {
                        highest_seq = Some(dg.sequence);
                    }
                }
            }
            if !missing_seqs.is_empty() {
                let nack_list: Vec<U24> = missing_seqs.keys().copied().collect();
                missing_seqs.retain(|_, rounds| {
                    *rounds = rounds.saturating_add(1);
                    *rounds < 4
                });
                let ranges = coalesce_sequences(&nack_list);
                if let Ok(nack) = encode_nack(&ranges) {
                    let _ = client.socket.send_to(&nack, relay_addr).await;
                }
            }

            for frame in dg.frames {
                if let Some(rel_idx) = frame.reliable_index
                    && !seen_reliable_idx.insert(rel_idx)
                {
                    duplicate_reliable += 1;
                    continue;
                }
                let payload = match frame.split {
                    Some(split_hdr) => {
                        match rx_split
                            .push(split_hdr, frame.payload, Duration::ZERO)
                            .unwrap()
                        {
                            Some(assembled) => assembled,
                            None => continue,
                        }
                    }
                    None => frame.payload,
                };
                if payload.len() >= 5 && payload[0] == ID_USER_PACKET_ENUM && payload[2] == 0x41 {
                    assert!(
                        !frame.reliability.is_reliable(),
                        "unreliable filler arrived as reliable: {:?}",
                        frame.reliability
                    );
                    let fseq = u16::from_be_bytes([payload[3], payload[4]]);
                    assert!(
                        unreliable_seen.insert(fseq),
                        "unreliable filler {fseq} arrived more than once (retransmitted)"
                    );
                    continue;
                }
                if payload.len() >= 6 && payload[0] == ID_USER_PACKET_ENUM && payload[2] == 0x40 {
                    let ch = usize::from(frame.ordering_channel.unwrap().0);
                    let ord = frame.ordering_index.unwrap();
                    assert!(
                        seen_order_idx[ch].insert(ord),
                        "duplicate ordering_index {ord:?} on channel {ch}"
                    );
                    if ord == next_order[ch] {
                        let seq_num = u16::from_be_bytes([payload[4], payload[5]]);
                        assert_eq!(payload, make_reliable_payload(ch as u8, seq_num));
                        delivered[ch].push(seq_num);
                        next_order[ch] = next_order[ch].next();
                        while let Some(queued) = reorder_ch[ch].remove(&next_order[ch]) {
                            let qseq = u16::from_be_bytes([queued[4], queued[5]]);
                            assert_eq!(queued, make_reliable_payload(ch as u8, qseq));
                            delivered[ch].push(qseq);
                            next_order[ch] = next_order[ch].next();
                        }
                    } else {
                        reorder_ch[ch].insert(ord, payload);
                    }
                }
            }
        }
    })
    .await;
    if recv_res.is_err() {
        let st = relay_stats.lock().await;
        let lens: Vec<usize> = delivered.iter().map(Vec::len).collect();
        let reord: Vec<usize> = reorder_ch.iter().map(HashMap::len).collect();
        panic!(
            "timed out: delivered={lens:?} reorder_ch={reord:?} dupes={duplicate_reliable} unrel_rx={} total_dgs={} dropped_dgs={} reordered_dgs={} coalesced_dgs={coalesced_dgs} mixed_dgs={mixed_dgs} missing_seqs={} split_stats={:?}",
            unreliable_seen.len(),
            st.total_data_dgs,
            st.dropped_dgs,
            st.reordered_dgs,
            missing_seqs.len(),
            rx_split.stats(),
        );
    }

    // Finish all sender tasks, disable relay drops, and ACK any previously-dropped duplicate
    // retries still awaiting RTO (verifying no dropped unreliable filler ever reappears).
    for task in send_tasks {
        task.await.unwrap();
    }
    impair_enabled.store(false, Ordering::Release);
    let _ = timeout(Duration::from_millis(1200), async {
        let mut buf = vec![0u8; 4096];
        loop {
            let Ok(Ok((len, _))) = timeout(
                Duration::from_millis(900),
                client.socket.recv_from(&mut buf),
            )
            .await
            else {
                break;
            };
            if let Ok(dg) = DataDatagram::decode(&buf[..len]) {
                client.send_ack(dg.sequence).await;
                for f in dg.frames {
                    if f.payload.len() >= 5
                        && f.payload[0] == ID_USER_PACKET_ENUM
                        && f.payload[2] == 0x41
                    {
                        assert!(!f.reliability.is_reliable());
                        let fseq = u16::from_be_bytes([f.payload[3], f.payload[4]]);
                        assert!(
                            unreliable_seen.insert(fseq),
                            "unreliable filler {fseq} arrived more than once in tail"
                        );
                    }
                }
            }
        }
    })
    .await;

    // Wait past BASE_RTO after draining and ACKing backed-off retries to prove 0 stray frames.
    let mut stray_retransmits = 0usize;
    let _ = timeout(Duration::from_millis(350), async {
        let mut buf = vec![0u8; 4096];
        loop {
            let (len, _) = client.socket.recv_from(&mut buf).await.unwrap();
            if let Ok(dg) = DataDatagram::decode(&buf[..len]) {
                stray_retransmits += dg
                    .frames
                    .iter()
                    .filter(|f| f.payload.first() == Some(&ID_USER_PACKET_ENUM))
                    .count();
            }
        }
    })
    .await;

    relay_stop.store(true, Ordering::Release);
    let _ = timeout(Duration::from_secs(1), relay_task).await;
    assert_eq!(pending_reorder_len.load(Ordering::Acquire), 0);

    let st = relay_stats.lock().await;
    assert!(st.total_data_dgs > 0);
    assert!(
        st.dropped_dgs > 0,
        "expected deterministic 10% loss to drop datagrams"
    );
    assert!(
        st.reordered_dgs > 0,
        "expected deterministic relay to reorder datagrams"
    );
    assert!(
        coalesced_dgs > 0,
        "expected coalesced multi-frame datagrams"
    );
    assert!(
        mixed_dgs > 0,
        "expected mixed reliable + unreliable datagrams (total_dgs={} dropped_dgs={} reordered_dgs={} coalesced_dgs={coalesced_dgs} mixed_dropped={})",
        st.total_data_dgs,
        st.dropped_dgs,
        st.reordered_dgs,
        st.dropped_datagrams_with_mixed,
    );

    for (ch, seqs) in delivered.iter().enumerate() {
        let expected: Vec<u16> = (0..MSGS_PER_CHANNEL).collect();
        assert_eq!(seqs, &expected, "channel {ch} delivered out of order");
        assert!(
            reorder_ch[ch].is_empty(),
            "channel {ch} reorder buffer leaked"
        );
    }
    assert_eq!(
        stray_retransmits, 0,
        "unexpected reliable retransmits after final ACKs"
    );
    assert_eq!(rx_split.in_flight_count(), 0);

    for dropped_seq in &st.dropped_unreliable_seqs {
        assert!(
            !unreliable_seen.contains(dropped_seq),
            "dropped unreliable filler {dropped_seq} was retransmitted"
        );
    }

    eprintln!(
        "WAN 10% UDP stats: total_dgs={} dropped_dgs={} ({:.1}%) mixed_dropped={} reordered_dgs={} coalesced_dgs={} mixed_dgs={} reliable={}/{} wire_dupes_filtered={} unrel_rx={} unrel_dropped={} split_inflight={}",
        st.total_data_dgs,
        st.dropped_dgs,
        (st.dropped_dgs as f64 * 100.0) / st.total_data_dgs as f64,
        st.dropped_datagrams_with_mixed,
        st.reordered_dgs,
        coalesced_dgs,
        mixed_dgs,
        delivered.iter().map(Vec::len).sum::<usize>(),
        TOTAL_RELIABLE,
        duplicate_reliable,
        unreliable_seen.len(),
        st.dropped_unreliable_seqs.len(),
        rx_split.in_flight_count(),
    );

    drop(st);
    assert!(handle.shutdown_and_wait(Duration::from_secs(2)).await);
}
