use super::*;
use crate::ack::{AckRange, coalesce_sequences, decode_ack_ranges, encode_ack, encode_nack};
use crate::datagram::U24;
use crate::split::SplitReassembler;

fn test_session(base_time: Duration) -> PeerSession {
    let mut peer = PeerSession::new(
        "127.0.0.1:40000".parse().unwrap(),
        0xABCD_EF01,
        1200,
        base_time,
        1024 * 1024,
        Duration::from_secs(5),
    );
    peer.state = PeerState::Connected;
    peer
}

fn assert_in_flight_accounting(peer: &PeerSession) {
    let actual: usize = peer
        .in_flight
        .values()
        .map(|entry| entry.reliable_frames.len())
        .sum();
    assert_eq!(peer.in_flight_reliable_frames, actual);
}

#[test]
fn mixed_sequenced_and_ordered_indices_never_collide_on_channel_5() {
    let t0 = Duration::ZERO;
    let mut tx = test_session(t0);
    let mut rx = test_session(t0);
    let ch = ChannelId(5);

    let frames_to_send = [
        (
            WireReliability::ReliableOrdered,
            Bytes::from_static(b"ord-0"),
        ),
        (
            WireReliability::UnreliableSequenced,
            Bytes::from_static(b"seq-0a"),
        ),
        (
            WireReliability::UnreliableSequenced,
            Bytes::from_static(b"seq-0b"),
        ),
        (
            WireReliability::ReliableOrdered,
            Bytes::from_static(b"ord-1"),
        ),
        (
            WireReliability::UnreliableSequenced,
            Bytes::from_static(b"seq-1a"),
        ),
        (
            WireReliability::ReliableOrdered,
            Bytes::from_static(b"ord-2"),
        ),
    ];

    let mut decoded_frames = Vec::new();
    for (rel, payload) in frames_to_send {
        let dgs = tx
            .build_outbound_datagrams(rel, ch, payload, 1024 * 1024, t0, WindowMode::RespectWindow)
            .unwrap();
        assert_eq!(dgs.len(), 1);
        let dg = DataDatagram::decode(&dgs[0]).unwrap();
        assert_eq!(dg.frames.len(), 1);
        decoded_frames.push(dg.frames.into_iter().next().unwrap());
    }

    // Verify TX wire indices match RakNet 4.x: sequenced stamps current order epoch without advancing it.
    assert_eq!(decoded_frames[0].ordering_index, Some(U24::new(0)));
    assert_eq!(decoded_frames[0].sequencing_index, None);

    assert_eq!(decoded_frames[1].ordering_index, Some(U24::new(1)));
    assert_eq!(decoded_frames[1].sequencing_index, Some(U24::new(0)));

    assert_eq!(decoded_frames[2].ordering_index, Some(U24::new(1)));
    assert_eq!(decoded_frames[2].sequencing_index, Some(U24::new(1)));

    assert_eq!(decoded_frames[3].ordering_index, Some(U24::new(1)));
    assert_eq!(decoded_frames[3].sequencing_index, None);

    assert_eq!(decoded_frames[4].ordering_index, Some(U24::new(2)));
    assert_eq!(decoded_frames[4].sequencing_index, Some(U24::new(0)));

    assert_eq!(decoded_frames[5].ordering_index, Some(U24::new(2)));
    assert_eq!(decoded_frames[5].sequencing_index, None);

    // Simulate UDP loss of `seq-0a` (index 1) and out-of-order arrival of `ord-2` before `ord-1`.
    let delivery_order = [0usize, 2, 5, 4, 3];
    let mut received = Vec::new();
    for idx in delivery_order {
        let f = &decoded_frames[idx];
        let ready = rx.deliver_ordered_frame(
            f.reliability,
            f.sequencing_index,
            f.ordering_index,
            f.ordering_channel.unwrap(),
            f.payload.clone(),
        );
        for (_, got_ch, data) in ready {
            assert_eq!(got_ch, ch);
            received.push(data);
        }
    }
    assert_eq!(
        received,
        vec![
            Bytes::from_static(b"ord-0"),
            Bytes::from_static(b"seq-0b"),
            Bytes::from_static(b"ord-1"),
            Bytes::from_static(b"seq-1a"),
            Bytes::from_static(b"ord-2"),
        ]
    );
    // Late/stale sequenced frame from epoch 1 must be dropped now that order index is 3.
    let stale = rx.deliver_ordered_frame(
        decoded_frames[1].reliability,
        decoded_frames[1].sequencing_index,
        decoded_frames[1].ordering_index,
        ch,
        decoded_frames[1].payload.clone(),
    );
    assert!(stale.is_empty());
}

#[test]
fn retry_exhaustion_evicts_in_flight_via_rto_and_nack() {
    // 1. RTO exhaustion path through coalescing packer + retransmit queue.
    let t0 = Duration::ZERO;
    let mut rto_peer = test_session(t0);
    rto_peer
        .enqueue_outbound(
            WireReliability::ReliableOrdered,
            ChannelId(0),
            Bytes::from_static(b"rto-loss"),
            1024 * 1024,
        )
        .unwrap();
    let wire = rto_peer
        .pack_next_datagram(1024 * 1024, t0, WindowMode::RespectWindow)
        .unwrap();
    assert!(!wire.is_empty());
    assert_eq!(rto_peer.in_flight.len(), 1);
    assert_in_flight_accounting(&rto_peer);

    let mut now = t0;
    for attempt in 1..=MAX_RETRIES {
        now += MAX_RTO;
        let (requeued, evicted) = rto_peer.collect_rto_retransmits(now);
        assert_eq!(requeued, 1, "expected RTO retry #{attempt}");
        assert_eq!(evicted, 0);
        let resent = rto_peer
            .pack_next_datagram(1024 * 1024, now, WindowMode::RespectWindow)
            .expect("requeued RTO frame must re-pack");
        assert!(!resent.is_empty());
        assert_eq!(rto_peer.in_flight.len(), 1);
        assert_in_flight_accounting(&rto_peer);
    }
    now += MAX_RTO;
    let (requeued, evicted) = rto_peer.collect_rto_retransmits(now);
    assert_eq!(requeued, 0);
    assert_eq!(evicted, 1);
    assert!(rto_peer.in_flight.is_empty());
    assert!(rto_peer.retransmit_tx.is_empty());
    assert_in_flight_accounting(&rto_peer);
    assert_eq!(rto_peer.retry_exhausted_count, 1);

    // 2. NACK exhaustion path preserving retry counter across re-packed datagram sequences.
    let mut nack_peer = test_session(t0);
    nack_peer
        .enqueue_outbound(
            WireReliability::ReliableOrdered,
            ChannelId(0),
            Bytes::from_static(b"nack-loss"),
            1024 * 1024,
        )
        .unwrap();
    let wire = nack_peer
        .pack_next_datagram(1024 * 1024, t0, WindowMode::RespectWindow)
        .unwrap();
    let mut seq = DataDatagram::decode(&wire).unwrap().sequence;
    let mut nack_now = t0;
    for attempt in 1..=MAX_RETRIES {
        nack_now += NACK_RETRY_COOLDOWN;
        let ranges = [AckRange::single(seq)];
        let (requeued, evicted) = nack_peer.collect_nack_retransmits(&ranges, nack_now);
        assert_eq!(requeued, 1, "expected NACK retry #{attempt}");
        assert_eq!(evicted, 0);
        let resent = nack_peer
            .pack_next_datagram(1024 * 1024, nack_now, WindowMode::RespectWindow)
            .expect("requeued NACK frame must re-pack");
        let new_seq = DataDatagram::decode(&resent).unwrap().sequence;
        assert_eq!(new_seq, seq.next());
        seq = new_seq;
        assert_eq!(nack_peer.in_flight.len(), 1);
        assert_in_flight_accounting(&nack_peer);
    }
    nack_now += NACK_RETRY_COOLDOWN;
    let (requeued, evicted) =
        nack_peer.collect_nack_retransmits(&[AckRange::single(seq)], nack_now);
    assert_eq!(requeued, 0);
    assert_eq!(evicted, 1);
    assert!(nack_peer.in_flight.is_empty());
    assert!(nack_peer.retransmit_tx.is_empty());
    assert_in_flight_accounting(&nack_peer);
    assert_eq!(nack_peer.retry_exhausted_count, 1);
}

#[test]
fn u24_wraparound_across_datagram_reliable_ordered_and_sequenced_indices() {
    let t0 = Duration::ZERO;
    let start = U24::new(U24::MASK - 1); // 0x00FF_FFFE
    let ch = ChannelId(5);
    let mut tx = test_session(t0);
    let mut rx = test_session(t0);

    tx.next_tx_datagram_seq = start;
    tx.next_tx_reliable_index = start;
    tx.next_tx_order_index[usize::from(ch.0)] = start;
    tx.next_tx_seq_index[usize::from(ch.0)] = start;
    tx.next_tx_split_id = 0xFFFE;

    rx.highest_rx_seq = Some(start.wrapping_sub(1));
    rx.reliable_rx_base = start;
    rx.rx_channels[usize::from(ch.0)].next_order_index = start;

    // 1. Sequenced wraparound within the starting ordering epoch (0xFFFFFE -> 0xFFFFFF -> 0 -> 1).
    let mut seq_frames = Vec::new();
    for i in 0u8..4 {
        let wire = tx
            .build_outbound_datagrams(
                WireReliability::UnreliableSequenced,
                ch,
                Bytes::from(vec![0xE0, i]),
                1024 * 1024,
                t0,
                WindowMode::RespectWindow,
            )
            .unwrap();
        seq_frames.push(DataDatagram::decode(&wire[0]).unwrap());
    }
    assert_eq!(seq_frames[0].sequence, U24::new(0x00FF_FFFE));
    assert_eq!(seq_frames[1].sequence, U24::new(0x00FF_FFFF));
    assert_eq!(seq_frames[2].sequence, U24::new(0));
    assert_eq!(seq_frames[3].sequence, U24::new(1));
    assert_eq!(
        seq_frames[0].frames[0].sequencing_index,
        Some(U24::new(0x00FF_FFFE))
    );
    assert_eq!(
        seq_frames[1].frames[0].sequencing_index,
        Some(U24::new(0x00FF_FFFF))
    );
    assert_eq!(seq_frames[2].frames[0].sequencing_index, Some(U24::new(0)));
    assert_eq!(seq_frames[3].frames[0].sequencing_index, Some(U24::new(1)));
    assert_eq!(tx.next_tx_order_index[usize::from(ch.0)], start);

    for dg in &seq_frames {
        rx.record_rx_datagram(dg.sequence);
        let f = &dg.frames[0];
        let out = rx.deliver_ordered_frame(
            f.reliability,
            f.sequencing_index,
            f.ordering_index,
            ch,
            f.payload.clone(),
        );
        assert_eq!(out.len(), 1);
    }
    let stale_seq = rx.deliver_ordered_frame(
        WireReliability::UnreliableSequenced,
        Some(U24::new(0x00FF_FFFF)),
        Some(start),
        ch,
        Bytes::from_static(b"stale"),
    );
    assert!(stale_seq.is_empty());

    // 2. ReliableOrdered wraparound (0xFFFFFE -> 0xFFFFFF -> 0 -> 1), delivered out of order.
    let mut ord_dgs = Vec::new();
    for i in 0u8..4 {
        let wire = tx
            .build_outbound_datagrams(
                WireReliability::ReliableOrdered,
                ch,
                Bytes::from(vec![0xD0, i]),
                1024 * 1024,
                t0,
                WindowMode::RespectWindow,
            )
            .unwrap();
        ord_dgs.push(DataDatagram::decode(&wire[0]).unwrap());
    }
    assert_eq!(
        ord_dgs[0].frames[0].reliable_index,
        Some(U24::new(0x00FF_FFFE))
    );
    assert_eq!(
        ord_dgs[1].frames[0].reliable_index,
        Some(U24::new(0x00FF_FFFF))
    );
    assert_eq!(ord_dgs[2].frames[0].reliable_index, Some(U24::new(0)));
    assert_eq!(ord_dgs[3].frames[0].reliable_index, Some(U24::new(1)));
    assert_eq!(
        ord_dgs[0].frames[0].ordering_index,
        Some(U24::new(0x00FF_FFFE))
    );
    assert_eq!(ord_dgs[2].frames[0].ordering_index, Some(U24::new(0)));

    let mut delivered = Vec::new();
    for idx in [2usize, 1, 3, 0] {
        let dg = &ord_dgs[idx];
        rx.record_rx_datagram(dg.sequence);
        let f = &dg.frames[0];
        assert!(rx.accept_reliable_index(f.reliable_index.unwrap()));
        let out = rx.deliver_ordered_frame(
            f.reliability,
            f.sequencing_index,
            f.ordering_index,
            ch,
            f.payload.clone(),
        );
        delivered.extend(out.into_iter().map(|(_, _, p)| p));
    }
    assert_eq!(
        delivered,
        vec![
            Bytes::from_static(&[0xD0, 0]),
            Bytes::from_static(&[0xD0, 1]),
            Bytes::from_static(&[0xD0, 2]),
            Bytes::from_static(&[0xD0, 3]),
        ]
    );
    assert_eq!(rx.reliable_rx_base, U24::new(2));
    assert_eq!(
        rx.rx_channels[usize::from(ch.0)].next_order_index,
        U24::new(2)
    );

    // 3. Wrapping ACK and NACK round-trips across 0xFFFFFE..=0x000001.
    let ranges = coalesce_sequences(&[
        U24::new(0x00FF_FFFE),
        U24::new(0x00FF_FFFF),
        U24::new(0),
        U24::new(1),
    ]);
    assert_eq!(
        ranges,
        vec![AckRange::range(U24::new(0x00FF_FFFE), U24::new(1))]
    );
    let nack_wire = encode_nack(&ranges).unwrap();
    let (decoded_nack, nack_total) = decode_ack_ranges(&nack_wire[1..]).unwrap();
    assert_eq!(decoded_nack, ranges);
    assert_eq!(nack_total, 4);

    let ack_wire =
        encode_ack(&[AckRange::range(ord_dgs[0].sequence, ord_dgs[3].sequence)]).unwrap();
    let (decoded_ack, ack_total) = decode_ack_ranges(&ack_wire[1..]).unwrap();
    assert_eq!(ack_total, 4);
    tx.apply_ack(&decoded_ack);
    assert!(tx.in_flight.is_empty());
    assert_in_flight_accounting(&tx);

    // 4. Split ID wraparound across 0xFFFE -> 0xFFFF -> 0x0000 -> 0x0001.
    let mut split_ids = Vec::new();
    let mut asm = SplitReassembler::with_max_bytes(64 * 1024);
    let now = Duration::ZERO;
    for i in 0u8..4 {
        let payload = Bytes::from(vec![i; 2000]);
        let dgs = tx
            .build_outbound_datagrams(
                WireReliability::ReliableOrdered,
                ChannelId(0),
                payload.clone(),
                64 * 1024,
                t0,
                WindowMode::RespectWindow,
            )
            .unwrap();
        let mut reassembled = None;
        for (part_idx, wire) in dgs.iter().enumerate() {
            let dg = DataDatagram::decode(wire).unwrap();
            let frame = &dg.frames[0];
            let split = frame.split.expect("payload > MTU must split");
            if part_idx == 0 {
                split_ids.push(split.id);
            }
            if let Some(done) = asm.push(split, frame.payload.clone(), now).unwrap() {
                reassembled = Some(done);
            }
        }
        assert_eq!(reassembled, Some(payload));
    }
    assert_eq!(split_ids, vec![0xFFFE, 0xFFFF, 0x0000, 0x0001]);
}

#[test]
fn coalesced_mixed_datagram_nack_and_rto_retransmit_only_reliable_frames() {
    let t0 = Duration::ZERO;
    let mut tx = test_session(t0);

    // Queue mixed ReliableOrdered, Unreliable, UnreliableSequenced, and Reliable frames.
    tx.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(2),
        Bytes::from_static(b"rel-ord"),
        64 * 1024,
    )
    .unwrap();
    tx.enqueue_outbound(
        WireReliability::Unreliable,
        ChannelId(0),
        Bytes::from_static(b"unrel-drop"),
        64 * 1024,
    )
    .unwrap();
    tx.enqueue_outbound(
        WireReliability::UnreliableSequenced,
        ChannelId(5),
        Bytes::from_static(b"seq-drop"),
        64 * 1024,
    )
    .unwrap();
    tx.enqueue_outbound(
        WireReliability::Reliable,
        ChannelId(1),
        Bytes::from_static(b"rel-only"),
        64 * 1024,
    )
    .unwrap();

    let packed = tx
        .pack_next_datagram(64 * 1024, t0, WindowMode::RespectWindow)
        .expect("should pack all 4 mixed frames");
    assert!(packed.len() <= tx.max_datagram_bytes());
    let dg = DataDatagram::decode(&packed).unwrap();
    assert_eq!(dg.frames.len(), 4);
    assert_eq!(tx.in_flight.len(), 1);
    assert_eq!(tx.in_flight_reliable_frames, 2);

    // NACK the coalesced datagram: ONLY the 2 reliable frames may retransmit.
    let t1 = t0 + NACK_RETRY_COOLDOWN;
    let (requeued, evicted) = tx.collect_nack_retransmits(&[AckRange::single(dg.sequence)], t1);
    assert_eq!(requeued, 2);
    assert_eq!(evicted, 0);
    assert_eq!(tx.in_flight_reliable_frames, 0);

    let resent_wire = tx
        .pack_next_datagram(64 * 1024, t1, WindowMode::RespectWindow)
        .expect("should re-pack reliable frames");
    let resent_dg = DataDatagram::decode(&resent_wire).unwrap();
    assert_eq!(resent_dg.frames.len(), 2);
    let payloads: Vec<Bytes> = resent_dg.frames.into_iter().map(|f| f.payload).collect();
    assert_eq!(
        payloads,
        vec![
            Bytes::from_static(b"rel-ord"),
            Bytes::from_static(b"rel-only"),
        ]
    );
    assert_in_flight_accounting(&tx);

    // Add a fresh unreliable frame merged into a new datagram with a retransmitted frame,
    // verify RTO also drops ONLY the unreliable frame and keeps the reliable frame's retry count.
    let t2 = t1 + MAX_RTO;
    let (rto_requeued, rto_evicted) = tx.collect_rto_retransmits(t2);
    assert_eq!(rto_requeued, 2);
    assert_eq!(rto_evicted, 0);

    tx.enqueue_outbound(
        WireReliability::Unreliable,
        ChannelId(0),
        Bytes::from_static(b"fresh-unrel"),
        64 * 1024,
    )
    .unwrap();
    let mixed_retry_wire = tx
        .pack_next_datagram(64 * 1024, t2, WindowMode::RespectWindow)
        .unwrap();
    let mixed_retry_dg = DataDatagram::decode(&mixed_retry_wire).unwrap();
    assert_eq!(mixed_retry_dg.frames.len(), 3);
    assert_eq!(tx.in_flight_reliable_frames, 2);

    let t3 = t2 + MAX_RTO;
    let (rto2, _) = tx.collect_rto_retransmits(t3);
    assert_eq!(rto2, 2);
    let final_retry = DataDatagram::decode(
        &tx.pack_next_datagram(64 * 1024, t3, WindowMode::RespectWindow)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(final_retry.frames.len(), 2);
    assert!(
        final_retry
            .frames
            .iter()
            .all(|f| f.reliability.is_reliable())
    );
    // Both reliable frames have now retried 3 times (1 NACK + 2 RTO).
    let entry = tx.in_flight.get(&final_retry.sequence).unwrap();
    assert!(entry.reliable_frames.iter().all(|tf| tf.retries == 3));
    assert_in_flight_accounting(&tx);
}

#[test]
fn nack_cooldown_preserved_per_frame_when_repacked_with_fresh_frame() {
    let t0 = Duration::ZERO;
    let mut tx = test_session(t0);

    tx.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(0),
        Bytes::from_static(b"old-frame"),
        64 * 1024,
    )
    .unwrap();
    let dg0 = DataDatagram::decode(
        &tx.pack_next_datagram(64 * 1024, t0, WindowMode::RespectWindow)
            .unwrap(),
    )
    .unwrap();

    // Trigger first NACK at t1 -> old-frame gets retries=1, last_nack_retry=Some(t1).
    let t1 = t0 + NACK_RETRY_COOLDOWN;
    let (requeued, _) = tx.collect_nack_retransmits(&[AckRange::single(dg0.sequence)], t1);
    assert_eq!(requeued, 1);

    // Enqueue a brand-new reliable frame so both coalesce into dg1.
    tx.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(0),
        Bytes::from_static(b"new-frame"),
        64 * 1024,
    )
    .unwrap();
    let dg1 = DataDatagram::decode(
        &tx.pack_next_datagram(64 * 1024, t1, WindowMode::RespectWindow)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(dg1.frames.len(), 2);

    // Immediate NACK at t1 + 1ms: only new-frame may retransmit; old-frame stays in cooldown.
    let t_soon = t1 + Duration::from_millis(1);
    let (requeued_soon, evicted_soon) =
        tx.collect_nack_retransmits(&[AckRange::single(dg1.sequence)], t_soon);
    assert_eq!(requeued_soon, 1);
    assert_eq!(evicted_soon, 0);
    assert_eq!(tx.in_flight_reliable_frames, 1);
    assert_in_flight_accounting(&tx);

    let resent = DataDatagram::decode(
        &tx.pack_next_datagram(64 * 1024, t_soon, WindowMode::RespectWindow)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(resent.frames.len(), 1);
    assert_eq!(resent.frames[0].payload, Bytes::from_static(b"new-frame"));
    assert_in_flight_accounting(&tx);
}

#[test]
fn exact_mtu_fit_vs_one_byte_spill_and_split_tail_coalescing() {
    let t0 = Duration::ZERO;
    let mut peer = test_session(t0);
    peer.mtu = 1400; // IPv4 max_dg = 1400 - 28 = 1372.
    let max_dg = peer.max_datagram_bytes();
    assert_eq!(max_dg, 1372);

    // 1. Two coalesced ReliableOrdered frames filling exactly 1372 bytes.
    let hdr = frame_header_size(WireReliability::ReliableOrdered);
    assert_eq!(hdr, 10);
    let p1_len = 600usize;
    let p2_exact_len = max_dg - 4 - (hdr + p1_len) - hdr; // 748 bytes.
    peer.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(0),
        Bytes::from(vec![0x11; p1_len]),
        64 * 1024,
    )
    .unwrap();
    peer.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(0),
        Bytes::from(vec![0x22; p2_exact_len]),
        64 * 1024,
    )
    .unwrap();
    let dgs = peer.drain_pending_tx(64 * 1024, t0, WindowMode::RespectWindow);
    assert_eq!(dgs.len(), 1);
    assert_eq!(dgs[0].len(), max_dg);
    assert_eq!(DataDatagram::decode(&dgs[0]).unwrap().frames.len(), 2);

    // 2. Adding 1 byte (749 bytes) must spill frame 2 cleanly to a second datagram.
    peer.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(0),
        Bytes::from(vec![0x11; p1_len]),
        64 * 1024,
    )
    .unwrap();
    peer.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(0),
        Bytes::from(vec![0x22; p2_exact_len + 1]),
        64 * 1024,
    )
    .unwrap();
    let spilled = peer.drain_pending_tx(64 * 1024, t0, WindowMode::RespectWindow);
    assert_eq!(spilled.len(), 2);
    assert_eq!(spilled[0].len(), 4 + hdr + p1_len);
    assert_eq!(spilled[1].len(), 4 + hdr + p2_exact_len + 1);
    assert_eq!(DataDatagram::decode(&spilled[0]).unwrap().frames.len(), 1);
    assert_eq!(DataDatagram::decode(&spilled[1]).unwrap().frames.len(), 1);

    // 3. Single payload at exact max single size stays unsplit; +1 byte splits <= max_dg.
    let max_single = max_dg - 4 - hdr;
    peer.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(0),
        Bytes::from(vec![0x33; max_single]),
        64 * 1024,
    )
    .unwrap();
    let exact_single = peer.drain_pending_tx(64 * 1024, t0, WindowMode::RespectWindow);
    assert_eq!(exact_single.len(), 1);
    assert_eq!(exact_single[0].len(), max_dg);
    assert!(
        DataDatagram::decode(&exact_single[0]).unwrap().frames[0]
            .split
            .is_none()
    );

    // Split packet + trailing small frame: trailing frame coalesces into the split tail datagram.
    peer.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(0),
        Bytes::from(vec![0x44; max_single + 1]),
        64 * 1024,
    )
    .unwrap();
    peer.enqueue_outbound(
        WireReliability::Unreliable,
        ChannelId(0),
        Bytes::from_static(b"piggyback"),
        64 * 1024,
    )
    .unwrap();
    let split_and_tail = peer.drain_pending_tx(64 * 1024, t0, WindowMode::RespectWindow);
    assert_eq!(split_and_tail.len(), 2);
    assert!(split_and_tail.iter().all(|dg| dg.len() <= max_dg));
    assert_eq!(split_and_tail[0].len(), max_dg);
    let tail_dg = DataDatagram::decode(&split_and_tail[1]).unwrap();
    assert_eq!(tail_dg.frames.len(), 2);
    assert!(tail_dg.frames[0].split.is_some());
    assert_eq!(tail_dg.frames[1].payload, Bytes::from_static(b"piggyback"));

    // 4. IPv6 header reserve (48 bytes) never exceeds IPv6 MTU.
    let mut v6 = PeerSession::new(
        "[::1]:40000".parse().unwrap(),
        0x1234,
        1280,
        t0,
        64 * 1024,
        Duration::from_secs(5),
    );
    v6.state = PeerState::Connected;
    assert_eq!(v6.max_datagram_bytes(), 1280 - 48);
    v6.enqueue_outbound(
        WireReliability::ReliableOrdered,
        ChannelId(0),
        Bytes::from(vec![0x55; 3000]),
        64 * 1024,
    )
    .unwrap();
    let v6_dgs = v6.drain_pending_tx(64 * 1024, t0, WindowMode::RespectWindow);
    assert!(v6_dgs.len() >= 3);
    assert!(v6_dgs.iter().all(|dg| dg.len() <= 1280 - 48));
}

#[test]
fn wan_10pct_loss_and_reorder_drains_in_flight_and_reassembly_to_zero() {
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

    const CHANNELS: usize = 4;
    const MSGS_PER_CHANNEL: u16 = 60;
    const TOTAL_RELIABLE: usize = CHANNELS * MSGS_PER_CHANNEL as usize;
    const FILLER_COUNT: u16 = 120;

    let mut now = Duration::ZERO;
    let mut tx = test_session(now);
    let mut rx = test_session(now);
    tx.mtu = 1400;
    rx.mtu = 1400;

    let mut filler_idx = 0u16;
    for seq in 0..MSGS_PER_CHANNEL {
        for ch in 0u8..(CHANNELS as u8) {
            let len = if ch == 0 && seq % 12 == 0 { 2400 } else { 52 };
            let mut body = vec![seq as u8 ^ ch.wrapping_mul(31); len];
            body[0] = 0x86;
            body[1] = 0x40;
            body[2] = ch;
            let [hi, lo] = seq.to_be_bytes();
            body[3] = hi;
            body[4] = lo;
            tx.enqueue_outbound(
                WireReliability::ReliableOrdered,
                ChannelId(ch),
                Bytes::from(body),
                64 * 1024,
            )
            .unwrap();
        }
        for _ in 0..2 {
            if filler_idx < FILLER_COUNT {
                let mut filler = vec![0xA5; 48];
                filler[0] = 0x86;
                filler[1] = 0x41;
                let [hi, lo] = filler_idx.to_be_bytes();
                filler[2] = hi;
                filler[3] = lo;
                tx.enqueue_outbound(
                    WireReliability::UnreliableSequenced,
                    ChannelId(5),
                    Bytes::from(filler),
                    64 * 1024,
                )
                .unwrap();
                filler_idx += 1;
            }
        }
    }

    let mut rng = Xorshift64(0xD1B5_4A32_D192_ED03);
    let mut reorder_queue: Vec<Bytes> = Vec::new();
    let mut dropped_unreliable = std::collections::HashSet::new();
    let mut delivered_unreliable = std::collections::HashSet::new();
    let mut delivered_reliable: [Vec<u16>; CHANNELS] = std::array::from_fn(|_| Vec::new());
    let mut duplicate_reliable = 0usize;
    let mut total_dgs = 0usize;
    let mut dropped_dgs = 0usize;
    let mut reordered_dgs = 0usize;
    let mut coalesced_dgs = 0usize;
    let mut mixed_dgs = 0usize;

    for _round in 0..64 {
        let mut outbound = tx.drain_pending_tx(64 * 1024, now, WindowMode::RespectWindow);
        if outbound.is_empty() && reorder_queue.is_empty() && tx.in_flight.is_empty() {
            break;
        }
        for wire in outbound.drain(..) {
            assert!(wire.len() <= tx.max_datagram_bytes());
            let dg = DataDatagram::decode(&wire).unwrap();
            total_dgs += 1;
            if dg.frames.len() >= 2 {
                coalesced_dgs += 1;
            }
            let has_rel = dg.frames.iter().any(|f| f.reliability.is_reliable());
            let has_unrel = dg.frames.iter().any(|f| !f.reliability.is_reliable());
            if has_rel && has_unrel {
                mixed_dgs += 1;
            }
            if rng.next_u64() % 10 == 0 {
                dropped_dgs += 1;
                for f in &dg.frames {
                    if !f.reliability.is_reliable() && f.payload.len() >= 4 && f.payload[1] == 0x41
                    {
                        dropped_unreliable.insert(u16::from_be_bytes([f.payload[2], f.payload[3]]));
                    }
                }
                continue;
            }
            reorder_queue.push(wire);
        }

        // Reverse delivery order to simulate jitter/reordering before draining.
        if reorder_queue.len() > 1 {
            reordered_dgs += reorder_queue.len();
            reorder_queue.reverse();
        }
        let batch = std::mem::take(&mut reorder_queue);
        for wire in batch {
            let dg = DataDatagram::decode(&wire).unwrap();
            rx.record_rx_datagram(dg.sequence);
            for frame in dg.frames {
                if let Some(rel_idx) = frame.reliable_index
                    && !rx.accept_reliable_index(rel_idx)
                {
                    duplicate_reliable += 1;
                    continue;
                }
                let payload = match frame.split {
                    Some(split_hdr) => {
                        match rx.split.push(split_hdr, frame.payload, now).unwrap() {
                            Some(full) => full,
                            None => continue,
                        }
                    }
                    None => frame.payload,
                };
                let ch = frame.ordering_channel.unwrap_or(ChannelId(0));
                for (_, out_ch, msg) in rx.deliver_ordered_frame(
                    frame.reliability,
                    frame.sequencing_index,
                    frame.ordering_index,
                    ch,
                    payload,
                ) {
                    if msg.len() >= 4 && msg[1] == 0x41 {
                        let fseq = u16::from_be_bytes([msg[2], msg[3]]);
                        assert!(
                            delivered_unreliable.insert(fseq),
                            "unreliable filler {fseq} delivered twice"
                        );
                    } else if msg.len() >= 5 && msg[1] == 0x40 {
                        let rseq = u16::from_be_bytes([msg[3], msg[4]]);
                        delivered_reliable[usize::from(out_ch.0)].push(rseq);
                    }
                }
            }
        }

        // Exchange ACK and NACK datagrams using the same wire codecs.
        for ack_wire in rx.take_ack_datagrams() {
            let (ranges, _) = decode_ack_ranges(&ack_wire[1..]).unwrap();
            tx.apply_ack(&ranges);
        }
        now += NACK_RETRY_COOLDOWN;
        for nack_wire in rx.take_nack_datagrams() {
            let (ranges, _) = decode_ack_ranges(&nack_wire[1..]).unwrap();
            tx.collect_nack_retransmits(&ranges, now);
        }
        now += MAX_RTO;
        tx.collect_rto_retransmits(now);
        assert_in_flight_accounting(&tx);
    }

    assert!(total_dgs > 0);
    assert!(dropped_dgs > 0);
    assert!(reordered_dgs > 0);
    assert!(coalesced_dgs > 0);
    assert!(mixed_dgs > 0);
    assert_eq!(duplicate_reliable, 0);
    assert_eq!(
        delivered_reliable.iter().map(Vec::len).sum::<usize>(),
        TOTAL_RELIABLE
    );
    for (ch, seqs) in delivered_reliable.iter().enumerate() {
        let expected: Vec<u16> = (0..MSGS_PER_CHANNEL).collect();
        assert_eq!(seqs, &expected, "channel {ch} order mismatch");
    }
    for dropped_seq in &dropped_unreliable {
        assert!(
            !delivered_unreliable.contains(dropped_seq),
            "dropped unreliable filler {dropped_seq} was retransmitted"
        );
    }
    assert!(tx.in_flight.is_empty());
    assert_eq!(tx.in_flight_reliable_frames, 0);
    assert!(tx.retransmit_tx.is_empty());
    assert!(tx.ready_frames.is_empty());
    assert!(tx.pending_tx.is_empty());
    assert_eq!(rx.split.in_flight_count(), 0);
    assert!(rx.reliable_rx_seen.is_empty());
    for ch in &rx.rx_channels {
        assert!(ch.reorder_buf.is_empty());
        assert!(ch.sequenced_reorder_buf.is_empty());
    }
}
