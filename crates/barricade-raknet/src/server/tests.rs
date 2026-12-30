use super::*;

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
    // 1. RTO exhaustion path
    let t0 = Duration::ZERO;
    let mut rto_peer = test_session(t0);
    let dgs = rto_peer
        .build_outbound_datagrams(
            WireReliability::ReliableOrdered,
            ChannelId(0),
            Bytes::from_static(b"rto-loss"),
            1024 * 1024,
            t0,
            WindowMode::RespectWindow,
        )
        .unwrap();
    assert_eq!(dgs.len(), 1);
    assert_eq!(rto_peer.in_flight.len(), 1);

    let mut now = t0;
    for attempt in 1..=MAX_RETRIES {
        now += MAX_RTO;
        let (retransmits, evicted) = rto_peer.collect_rto_retransmits(now);
        assert_eq!(retransmits.len(), 1, "expected retry #{attempt}");
        assert_eq!(evicted, 0);
        assert_eq!(rto_peer.in_flight.len(), 1);
    }
    now += MAX_RTO;
    let (retransmits, evicted) = rto_peer.collect_rto_retransmits(now);
    assert!(retransmits.is_empty());
    assert_eq!(evicted, 1);
    assert!(rto_peer.in_flight.is_empty());
    assert_eq!(rto_peer.retry_exhausted_count, 1);

    // 2. NACK exhaustion path
    let mut nack_peer = test_session(t0);
    let dgs = nack_peer
        .build_outbound_datagrams(
            WireReliability::ReliableOrdered,
            ChannelId(0),
            Bytes::from_static(b"nack-loss"),
            1024 * 1024,
            t0,
            WindowMode::RespectWindow,
        )
        .unwrap();
    let seq = DataDatagram::decode(&dgs[0]).unwrap().sequence;
    let ranges = [AckRange::single(seq)];
    let mut nack_now = t0;
    for attempt in 1..=MAX_RETRIES {
        nack_now += NACK_RETRY_COOLDOWN;
        let (retransmits, evicted) = nack_peer.collect_nack_retransmits(&ranges, nack_now);
        assert_eq!(retransmits.len(), 1, "expected NACK retry #{attempt}");
        assert_eq!(evicted, 0);
        assert_eq!(nack_peer.in_flight.len(), 1);
    }
    nack_now += NACK_RETRY_COOLDOWN;
    let (retransmits, evicted) = nack_peer.collect_nack_retransmits(&ranges, nack_now);
    assert!(retransmits.is_empty());
    assert_eq!(evicted, 1);
    assert!(nack_peer.in_flight.is_empty());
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
    // Ordering epoch must remain unchanged at 0x00FF_FFFE.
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
    // Stale wrapped sequenced index (0x00FF_FFFF < 1) must be dropped.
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

    // Deliver out of order: #2 (0), #1 (0xFFFFFF), #3 (1), then #0 (0xFFFFFE).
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

    // 3. Wrapping ACK range clears in-flight across 0x00FF_FFFF -> 0.
    let ack_range = AckRange::range(ord_dgs[0].sequence, ord_dgs[3].sequence);
    tx.apply_ack(&[ack_range]);
    assert!(tx.in_flight.is_empty());
}
