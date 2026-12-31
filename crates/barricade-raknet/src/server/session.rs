//! Per-peer RakNet 4.x session state, MTU datagram coalescing, and reliability tracking.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::time::Duration;

use barricade_core::ChannelId;
use bytes::Bytes;
use tracing::warn;

use crate::RakNetError;
use crate::ack::{AckRange, MAX_ACK_RECORDS, coalesce_sequences, encode_ack, encode_nack};
use crate::datagram::{
    DATAGRAM_FLAG_DATA_DEFAULT, DataDatagram, EncapsulatedFrame, MAX_FRAMES_PER_DATAGRAM,
    SplitHeader, U24, WireReliability,
};
use crate::split::{DEFAULT_MAX_INFLIGHT_SPLITS, MAX_SPLIT_FRAGMENTS, SplitReassembler};
use crate::wire::MIN_MTU;

pub(super) const CHANNEL_COUNT: usize = 32;
pub(super) const BASE_RTO: Duration = Duration::from_millis(200);
pub(super) const MAX_RTO: Duration = Duration::from_secs(2);
pub(super) const NACK_RETRY_COOLDOWN: Duration = Duration::from_millis(20);
pub(super) const MAX_RETRIES: u8 = 12;
pub(super) const MAX_TX_WINDOW: usize = 2048;
pub(super) const MAX_PENDING_TX_PACKETS: usize = 2048;
pub(super) const MAX_PENDING_TX_BYTES: usize = 16 * 1024 * 1024;
pub(super) const MAX_RTO_RETRANSMITS_PER_TICK: usize = 64;
const MAX_RELIABLE_RX_WINDOW: usize = 4096;
const MAX_REORDER_PER_CHANNEL: usize = 256;
const MAX_REORDER_WINDOW: i32 = 256;
const MAX_PENDING_ACKS: usize = 2048;
pub(super) const IMMEDIATE_ACK_FLUSH_THRESHOLD: usize = 16;
const MAX_MISSING_SEQS: usize = 512;
const MAX_GAP_PER_DATAGRAM: i32 = 128;
const MAX_NACK_ROUNDS: u8 = 4;
pub(super) const IPV4_UDP_HEADER_BYTES: usize = 28;
pub(super) const IPV6_UDP_HEADER_BYTES: usize = 48;
pub(super) const DATAGRAM_HEADER_BYTES: usize = 4;
const SPLIT_HEADER_BYTES: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WindowMode {
    RespectWindow,
    BypassWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PeerState {
    Handshake,
    Connected,
}

#[derive(Debug, Clone)]
pub(super) struct TrackedFrame {
    pub(super) frame: EncapsulatedFrame,
    pub(super) retries: u8,
    pub(super) last_nack_retry: Option<Duration>,
}

#[derive(Debug)]
pub(super) struct InFlightDatagram {
    pub(super) sent_at: Duration,
    pub(super) reliable_frames: Vec<TrackedFrame>,
}

#[derive(Debug)]
pub(super) struct PendingOutbound {
    pub(super) reliability: WireReliability,
    pub(super) channel: ChannelId,
    pub(super) payload: Bytes,
}

#[derive(Debug, Default)]
pub(super) struct ChannelRxState {
    pub(super) next_order_index: U24,
    pub(super) highest_seq_index: Option<U24>,
    pub(super) reorder_buf: HashMap<U24, (WireReliability, Bytes)>,
    pub(super) sequenced_reorder_buf: HashMap<U24, (U24, WireReliability, Bytes)>,
}

pub(super) struct PeerSession {
    pub(super) addr: SocketAddr,
    pub(super) client_guid: u64,
    pub(super) mtu: u16,
    pub(super) state: PeerState,
    pub(super) last_seen: Duration,
    pub(super) highest_rx_seq: Option<U24>,
    pub(super) pending_acks: Vec<U24>,
    pub(super) missing_seqs: HashMap<U24, u8>,
    pub(super) reliable_rx_base: U24,
    pub(super) reliable_rx_seen: HashSet<U24>,
    pub(super) split: SplitReassembler,
    pub(super) rx_channels: [ChannelRxState; CHANNEL_COUNT],
    pub(super) next_tx_datagram_seq: U24,
    pub(super) next_tx_reliable_index: U24,
    pub(super) next_tx_order_index: [U24; CHANNEL_COUNT],
    pub(super) next_tx_seq_index: [U24; CHANNEL_COUNT],
    pub(super) next_tx_split_id: u16,
    pub(super) in_flight: HashMap<U24, InFlightDatagram>,
    pub(super) in_flight_reliable_frames: usize,
    pub(super) retransmit_tx: VecDeque<TrackedFrame>,
    pub(super) ready_frames: VecDeque<EncapsulatedFrame>,
    pub(super) ready_reliable_frames: usize,
    pub(super) retry_exhausted_count: u64,
    pub(super) pending_tx: VecDeque<PendingOutbound>,
    pub(super) pending_tx_bytes: usize,
}

impl PeerSession {
    pub(super) fn new(
        addr: SocketAddr,
        client_guid: u64,
        mtu: u16,
        now: Duration,
        max_split_packet_bytes: usize,
        split_timeout: Duration,
    ) -> Self {
        Self {
            addr,
            client_guid,
            mtu,
            state: PeerState::Handshake,
            last_seen: now,
            highest_rx_seq: None,
            pending_acks: Vec::new(),
            missing_seqs: HashMap::new(),
            reliable_rx_base: U24::ZERO,
            reliable_rx_seen: HashSet::new(),
            split: SplitReassembler::new(
                max_split_packet_bytes,
                DEFAULT_MAX_INFLIGHT_SPLITS,
                split_timeout,
            ),
            rx_channels: std::array::from_fn(|_| ChannelRxState::default()),
            next_tx_datagram_seq: U24::ZERO,
            next_tx_reliable_index: U24::ZERO,
            next_tx_order_index: [U24::ZERO; CHANNEL_COUNT],
            next_tx_seq_index: [U24::ZERO; CHANNEL_COUNT],
            next_tx_split_id: 0,
            in_flight: HashMap::new(),
            in_flight_reliable_frames: 0,
            retransmit_tx: VecDeque::new(),
            ready_frames: VecDeque::new(),
            ready_reliable_frames: 0,
            retry_exhausted_count: 0,
            pending_tx: VecDeque::new(),
            pending_tx_bytes: 0,
        }
    }

    pub(super) fn max_datagram_bytes(&self) -> usize {
        let ip_udp_overhead = if self.addr.is_ipv6() {
            IPV6_UDP_HEADER_BYTES
        } else {
            IPV4_UDP_HEADER_BYTES
        };
        usize::from(self.mtu.max(MIN_MTU)).saturating_sub(ip_udp_overhead)
    }

    pub(super) fn has_pending_outbound(&self) -> bool {
        !self.retransmit_tx.is_empty()
            || !self.ready_frames.is_empty()
            || !self.pending_tx.is_empty()
    }

    pub(super) fn record_rx_datagram(&mut self, seq: U24) {
        if self.pending_acks.len() < MAX_PENDING_ACKS {
            self.pending_acks.push(seq);
        }
        self.missing_seqs.remove(&seq);

        match self.highest_rx_seq {
            None => {
                self.highest_rx_seq = Some(seq);
            }
            Some(highest) => {
                let diff = seq.seq_diff(highest);
                if diff > 0 {
                    if diff > 1 {
                        let gap_limit = diff.min(MAX_GAP_PER_DATAGRAM);
                        for offset in 1..gap_limit {
                            if self.missing_seqs.len() >= MAX_MISSING_SEQS {
                                break;
                            }
                            let missing = highest.wrapping_add(offset as u32);
                            self.missing_seqs.entry(missing).or_insert(0);
                        }
                    }
                    self.highest_rx_seq = Some(seq);
                }
            }
        }
    }

    /// Returns `true` if this reliable index is unseen and within the receive window.
    pub(super) fn accept_reliable_index(&mut self, idx: U24) -> bool {
        let diff = idx.seq_diff(self.reliable_rx_base);
        if diff < 0 || diff >= MAX_RELIABLE_RX_WINDOW as i32 {
            return false;
        }
        if !self.reliable_rx_seen.insert(idx) {
            return false;
        }
        while self.reliable_rx_seen.remove(&self.reliable_rx_base) {
            self.reliable_rx_base = self.reliable_rx_base.next();
        }
        true
    }

    pub(super) fn deliver_ordered_frame(
        &mut self,
        reliability: WireReliability,
        sequencing_index: Option<U24>,
        ordering_index: Option<U24>,
        channel: ChannelId,
        payload: Bytes,
    ) -> Vec<(WireReliability, ChannelId, Bytes)> {
        let ch_idx = usize::from(channel.0);
        let Some(ch_state) = self.rx_channels.get_mut(ch_idx) else {
            return Vec::new();
        };

        if reliability.is_sequenced() {
            let seq = sequencing_index.unwrap_or(U24::ZERO);
            let ord = ordering_index.unwrap_or(ch_state.next_order_index);
            let ord_diff = ord.seq_diff(ch_state.next_order_index);
            if !(0..=MAX_REORDER_WINDOW).contains(&ord_diff) {
                return Vec::new();
            }
            if ord_diff == 0 {
                if let Some(prev) = ch_state.highest_seq_index
                    && seq.seq_le(prev)
                {
                    return Vec::new();
                }
                ch_state.highest_seq_index = Some(seq);
                return vec![(reliability, channel, payload)];
            }
            // Sequenced frame belongs to a future ordering epoch: retain only the newest
            // sequence number for that epoch until preceding ReliableOrdered frames arrive.
            if let Some(existing) = ch_state.sequenced_reorder_buf.get_mut(&ord) {
                if seq.seq_diff(existing.0) > 0 {
                    *existing = (seq, reliability, payload);
                }
            } else if ch_state.sequenced_reorder_buf.len() < MAX_REORDER_PER_CHANNEL {
                ch_state
                    .sequenced_reorder_buf
                    .insert(ord, (seq, reliability, payload));
            }
            return Vec::new();
        }

        if reliability.is_ordered() {
            let ord = ordering_index.unwrap_or(U24::ZERO);
            let diff = ord.seq_diff(ch_state.next_order_index);
            if !(0..=MAX_REORDER_WINDOW).contains(&diff) {
                return Vec::new();
            }
            if diff == 0 {
                let mut ready = vec![(reliability, channel, payload)];
                ch_state.next_order_index = ch_state.next_order_index.next();
                ch_state.highest_seq_index = None;
                loop {
                    if let Some((seq, rel, data)) = ch_state
                        .sequenced_reorder_buf
                        .remove(&ch_state.next_order_index)
                    {
                        ch_state.highest_seq_index = Some(seq);
                        ready.push((rel, channel, data));
                    }
                    if let Some((rel, data)) =
                        ch_state.reorder_buf.remove(&ch_state.next_order_index)
                    {
                        ready.push((rel, channel, data));
                        ch_state.next_order_index = ch_state.next_order_index.next();
                        ch_state.highest_seq_index = None;
                    } else {
                        break;
                    }
                }
                return ready;
            }
            if ch_state.reorder_buf.len() < MAX_REORDER_PER_CHANNEL {
                ch_state
                    .reorder_buf
                    .entry(ord)
                    .or_insert((reliability, payload));
            }
            return Vec::new();
        }

        vec![(reliability, channel, payload)]
    }

    pub(super) fn estimate_outbound_plan(
        &self,
        reliability: WireReliability,
        payload_len: usize,
    ) -> Result<(WireReliability, usize, usize, bool), RakNetError> {
        let max_dg = self.max_datagram_bytes();
        let max_single =
            max_dg.saturating_sub(DATAGRAM_HEADER_BYTES + frame_header_size(reliability));
        let needs_split = payload_len > max_single;
        let effective_reliability = if needs_split {
            match reliability {
                WireReliability::Unreliable | WireReliability::UnreliableWithAckReceipt => {
                    WireReliability::Reliable
                }
                WireReliability::UnreliableSequenced | WireReliability::ReliableSequenced => {
                    WireReliability::ReliableOrdered
                }
                other => other,
            }
        } else {
            reliability
        };

        let max_split_chunk = max_dg.saturating_sub(
            DATAGRAM_HEADER_BYTES + frame_header_size(effective_reliability) + SPLIT_HEADER_BYTES,
        );
        if max_split_chunk == 0 {
            return Err(RakNetError::PacketTooLarge);
        }

        let chunk_count = if needs_split {
            payload_len.div_ceil(max_split_chunk)
        } else {
            1
        };

        if chunk_count > MAX_SPLIT_FRAGMENTS as usize {
            return Err(RakNetError::PacketTooLarge);
        }

        Ok((
            effective_reliability,
            chunk_count,
            max_split_chunk,
            needs_split,
        ))
    }

    pub(super) fn enqueue_outbound(
        &mut self,
        reliability: WireReliability,
        channel: ChannelId,
        payload: Bytes,
        max_split_packet_bytes: usize,
    ) -> Result<(), RakNetError> {
        validate_outbound_payload(channel, &payload, max_split_packet_bytes)?;
        let _ = self.estimate_outbound_plan(reliability, payload.len())?;

        let next_bytes = self.pending_tx_bytes.saturating_add(payload.len());
        if self.pending_tx.len() >= MAX_PENDING_TX_PACKETS || next_bytes > MAX_PENDING_TX_BYTES {
            return Err(RakNetError::RateLimited);
        }
        self.pending_tx_bytes = next_bytes;
        self.pending_tx.push_back(PendingOutbound {
            reliability,
            channel,
            payload,
        });
        Ok(())
    }

    /// Packs as many retransmitted, split-continuation, and queued frames as fit inside one
    /// MTU-bounded RakNet `DataDatagram` (`peer.mtu - 28` for IPv4, `peer.mtu - 48` for IPv6).
    pub(super) fn pack_next_datagram(
        &mut self,
        max_split_packet_bytes: usize,
        now: Duration,
        window: WindowMode,
    ) -> Option<Bytes> {
        let max_dg = self.max_datagram_bytes();
        let mut datagram_len = DATAGRAM_HEADER_BYTES;
        let mut frames = Vec::new();
        let mut tracked_reliable = Vec::new();

        // 1. Retransmit ONLY reliable frames extracted from NACKed or RTO-expired datagrams.
        while frames.len() < MAX_FRAMES_PER_DATAGRAM
            && let Some(front) = self.retransmit_tx.front()
        {
            let frame_len = front
                .frame
                .header_size()
                .saturating_add(front.frame.payload.len());
            if datagram_len.saturating_add(frame_len) > max_dg {
                if frames.is_empty() {
                    let _ = self.retransmit_tx.pop_front();
                    warn!(
                        frame_len,
                        max_dg, "dropping oversized retransmit frame exceeding peer MTU"
                    );
                    continue;
                }
                break;
            }
            let Some(tracked) = self.retransmit_tx.pop_front() else {
                break;
            };
            datagram_len = datagram_len.saturating_add(frame_len);
            frames.push(tracked.frame.clone());
            tracked_reliable.push(tracked);
        }

        // 2. Continue any already-started split packet before materializing new messages.
        while frames.len() < MAX_FRAMES_PER_DATAGRAM
            && let Some(front) = self.ready_frames.front()
        {
            let frame_len = front.header_size().saturating_add(front.payload.len());
            if datagram_len.saturating_add(frame_len) > max_dg {
                if frames.is_empty() {
                    if let Some(dropped) = self.ready_frames.pop_front()
                        && dropped.reliability.is_reliable()
                    {
                        self.ready_reliable_frames = self.ready_reliable_frames.saturating_sub(1);
                    }
                    warn!(
                        frame_len,
                        max_dg, "dropping oversized split fragment exceeding peer MTU"
                    );
                    continue;
                }
                break;
            }
            let Some(frame) = self.ready_frames.pop_front() else {
                break;
            };
            if frame.reliability.is_reliable() {
                self.ready_reliable_frames = self.ready_reliable_frames.saturating_sub(1);
                tracked_reliable.push(TrackedFrame {
                    frame: frame.clone(),
                    retries: 0,
                    last_nack_retry: None,
                });
            }
            datagram_len = datagram_len.saturating_add(frame_len);
            frames.push(frame);
        }

        // 3. Materialize fresh outbound messages from `pending_tx` while they fit cleanly.
        while self.ready_frames.is_empty()
            && frames.len() < MAX_FRAMES_PER_DATAGRAM
            && let Some(front) = self.pending_tx.front()
        {
            let Ok((effective_rel, chunk_count, max_split_chunk, needs_split)) =
                self.estimate_outbound_plan(front.reliability, front.payload.len())
            else {
                if let Some(dropped) = self.pending_tx.pop_front() {
                    self.pending_tx_bytes =
                        self.pending_tx_bytes.saturating_sub(dropped.payload.len());
                }
                continue;
            };

            let first_payload_len = if needs_split {
                max_split_chunk.min(front.payload.len())
            } else {
                front.payload.len()
            };
            let first_frame_len = frame_header_size(effective_rel)
                .saturating_add(if needs_split { SPLIT_HEADER_BYTES } else { 0 })
                .saturating_add(first_payload_len);

            if !frames.is_empty() && datagram_len.saturating_add(first_frame_len) > max_dg {
                break;
            }

            if window == WindowMode::RespectWindow && effective_rel.is_reliable() {
                let committed = self
                    .in_flight_reliable_frames
                    .saturating_add(self.retransmit_tx.len())
                    .saturating_add(tracked_reliable.len())
                    .saturating_add(self.ready_reliable_frames);
                if committed.saturating_add(chunk_count) > MAX_TX_WINDOW && committed > 0 {
                    break;
                }
            }

            let Some(item) = self.pending_tx.pop_front() else {
                break;
            };
            self.pending_tx_bytes = self.pending_tx_bytes.saturating_sub(item.payload.len());

            let Ok(materialized) = self.materialize_frames(
                item.reliability,
                item.channel,
                item.payload,
                max_split_packet_bytes,
            ) else {
                continue;
            };

            let mut iter = materialized.into_iter();
            if let Some(first) = iter.next() {
                let frame_len = first.header_size().saturating_add(first.payload.len());
                if first.reliability.is_reliable() {
                    tracked_reliable.push(TrackedFrame {
                        frame: first.clone(),
                        retries: 0,
                        last_nack_retry: None,
                    });
                }
                datagram_len = datagram_len.saturating_add(frame_len);
                frames.push(first);
            }
            for rest in iter {
                if rest.reliability.is_reliable() {
                    self.ready_reliable_frames = self.ready_reliable_frames.saturating_add(1);
                }
                self.ready_frames.push_back(rest);
            }
        }

        if frames.is_empty() {
            return None;
        }

        let dg_seq = self.next_tx_datagram_seq;
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: dg_seq,
            frames,
        };
        let encoded = match dg.encode() {
            Ok(bytes) => bytes,
            Err(err) => {
                warn!(error = %err, "failed to encode outbound coalesced datagram");
                return None;
            }
        };
        self.next_tx_datagram_seq = dg_seq.next();

        if !tracked_reliable.is_empty() {
            self.insert_in_flight(
                dg_seq,
                InFlightDatagram {
                    sent_at: now,
                    reliable_frames: tracked_reliable,
                },
            );
        }

        Some(encoded)
    }

    pub(super) fn drain_pending_tx(
        &mut self,
        max_split_packet_bytes: usize,
        now: Duration,
        window: WindowMode,
    ) -> Vec<Bytes> {
        let mut out = Vec::new();
        while let Some(wire) = self.pack_next_datagram(max_split_packet_bytes, now, window) {
            out.push(wire);
        }
        out
    }

    pub(super) fn build_outbound_datagrams(
        &mut self,
        reliability: WireReliability,
        channel: ChannelId,
        payload: Bytes,
        max_split_packet_bytes: usize,
        now: Duration,
        window: WindowMode,
    ) -> Result<Vec<Bytes>, RakNetError> {
        validate_outbound_payload(channel, &payload, max_split_packet_bytes)?;
        let (effective_reliability, chunk_count, _, _) =
            self.estimate_outbound_plan(reliability, payload.len())?;

        if window == WindowMode::RespectWindow
            && effective_reliability.is_reliable()
            && self
                .in_flight_reliable_frames
                .saturating_add(self.retransmit_tx.len())
                .saturating_add(chunk_count)
                > MAX_TX_WINDOW
        {
            return Err(RakNetError::RateLimited);
        }

        let frames =
            self.materialize_frames(reliability, channel, payload, max_split_packet_bytes)?;
        let mut datagrams = Vec::with_capacity(frames.len());
        for frame in frames {
            let dg_seq = self.next_tx_datagram_seq;
            let tracked = frame.reliability.is_reliable().then(|| TrackedFrame {
                frame: frame.clone(),
                retries: 0,
                last_nack_retry: None,
            });
            let encoded = DataDatagram {
                flags: DATAGRAM_FLAG_DATA_DEFAULT,
                sequence: dg_seq,
                frames: vec![frame],
            }
            .encode()?;
            self.next_tx_datagram_seq = dg_seq.next();
            if let Some(tf) = tracked {
                self.insert_in_flight(
                    dg_seq,
                    InFlightDatagram {
                        sent_at: now,
                        reliable_frames: vec![tf],
                    },
                );
            }
            datagrams.push(encoded);
        }
        Ok(datagrams)
    }

    fn materialize_frames(
        &mut self,
        reliability: WireReliability,
        channel: ChannelId,
        payload: Bytes,
        max_split_packet_bytes: usize,
    ) -> Result<Vec<EncapsulatedFrame>, RakNetError> {
        validate_outbound_payload(channel, &payload, max_split_packet_bytes)?;
        let (effective_reliability, chunk_count, max_split_chunk, needs_split) =
            self.estimate_outbound_plan(reliability, payload.len())?;

        let ch_idx = usize::from(channel.0);
        let (ordering_index, sequencing_index) = if effective_reliability.is_sequenced() {
            // RakNet 4.x sequenced frames stamp the current ordering epoch without advancing it.
            let ord = self
                .next_tx_order_index
                .get(ch_idx)
                .copied()
                .ok_or(RakNetError::MalformedPacket)?;
            let seq_slot = self
                .next_tx_seq_index
                .get_mut(ch_idx)
                .ok_or(RakNetError::MalformedPacket)?;
            let seq = *seq_slot;
            *seq_slot = seq.next();
            (Some(ord), Some(seq))
        } else if effective_reliability.is_ordered() {
            let ord_slot = self
                .next_tx_order_index
                .get_mut(ch_idx)
                .ok_or(RakNetError::MalformedPacket)?;
            let ord = *ord_slot;
            *ord_slot = ord.next();
            if let Some(seq_slot) = self.next_tx_seq_index.get_mut(ch_idx) {
                *seq_slot = U24::ZERO;
            }
            (Some(ord), None)
        } else {
            (None, None)
        };

        let split_id = needs_split.then(|| {
            let id = self.next_tx_split_id;
            self.next_tx_split_id = self.next_tx_split_id.wrapping_add(1);
            id
        });

        let mut frames = Vec::with_capacity(chunk_count);
        let mut offset = 0usize;
        let count_u32 = u32::try_from(chunk_count).map_err(|_| RakNetError::PacketTooLarge)?;

        for part_idx in 0..chunk_count {
            let end = if needs_split {
                offset.saturating_add(max_split_chunk).min(payload.len())
            } else {
                payload.len()
            };
            let chunk = payload.slice(offset..end);
            offset = end;

            let reliable_index = effective_reliability.is_reliable().then(|| {
                let idx = self.next_tx_reliable_index;
                self.next_tx_reliable_index = idx.next();
                idx
            });

            let split = split_id.map(|id| SplitHeader {
                count: count_u32,
                id,
                index: part_idx as u32,
            });

            frames.push(EncapsulatedFrame {
                reliability: effective_reliability,
                reliable_index,
                sequencing_index,
                ordering_index,
                ordering_channel: effective_reliability.is_ordered().then_some(channel),
                split,
                payload: chunk,
            });
        }

        Ok(frames)
    }

    fn insert_in_flight(&mut self, seq: U24, entry: InFlightDatagram) {
        let added = entry.reliable_frames.len();
        if let Some(old) = self.in_flight.insert(seq, entry) {
            self.in_flight_reliable_frames = self
                .in_flight_reliable_frames
                .saturating_sub(old.reliable_frames.len());
        }
        self.in_flight_reliable_frames = self.in_flight_reliable_frames.saturating_add(added);
    }

    fn remove_in_flight(&mut self, seq: &U24) -> Option<InFlightDatagram> {
        let removed = self.in_flight.remove(seq)?;
        self.in_flight_reliable_frames = self
            .in_flight_reliable_frames
            .saturating_sub(removed.reliable_frames.len());
        Some(removed)
    }

    pub(super) fn apply_ack(&mut self, ranges: &[AckRange]) {
        for range in ranges {
            let span = range.end.seq_diff(range.start);
            if (0..=4096).contains(&span) {
                let mut cur = range.start;
                for _ in 0..=span {
                    let _ = self.remove_in_flight(&cur);
                    cur = cur.next();
                }
            } else {
                let mut removed = 0usize;
                self.in_flight.retain(|seq, entry| {
                    if range.contains(*seq) {
                        removed = removed.saturating_add(entry.reliable_frames.len());
                        false
                    } else {
                        true
                    }
                });
                self.in_flight_reliable_frames =
                    self.in_flight_reliable_frames.saturating_sub(removed);
            }
        }
    }

    /// Moves only NACKed reliable frames (respecting cooldown) into `retransmit_tx`.
    /// Returns `(requeued_frames, evicted_frames)`.
    pub(super) fn collect_nack_retransmits(
        &mut self,
        ranges: &[AckRange],
        now: Duration,
    ) -> (usize, usize) {
        let matched_seqs: Vec<U24> = self
            .in_flight
            .iter()
            .filter_map(|(&seq, entry)| {
                if !ranges.iter().any(|r| r.contains(seq)) {
                    return None;
                }
                let any_ready = entry.reliable_frames.iter().any(|tf| {
                    tf.last_nack_retry
                        .is_none_or(|prev| now.saturating_sub(prev) >= NACK_RETRY_COOLDOWN)
                });
                any_ready.then_some(seq)
            })
            .collect();

        let mut requeued = 0usize;
        let mut evicted = 0usize;
        for seq in matched_seqs {
            let Some(entry) = self.remove_in_flight(&seq) else {
                continue;
            };
            let mut remaining = Vec::new();
            for mut tf in entry.reliable_frames {
                let in_cooldown = tf
                    .last_nack_retry
                    .is_some_and(|prev| now.saturating_sub(prev) < NACK_RETRY_COOLDOWN);
                if in_cooldown {
                    remaining.push(tf);
                } else if tf.retries < MAX_RETRIES {
                    tf.retries = tf.retries.saturating_add(1);
                    tf.last_nack_retry = Some(now);
                    self.retransmit_tx.push_back(tf);
                    requeued = requeued.saturating_add(1);
                } else {
                    evicted = evicted.saturating_add(1);
                }
            }
            if !remaining.is_empty() {
                self.insert_in_flight(
                    seq,
                    InFlightDatagram {
                        sent_at: entry.sent_at,
                        reliable_frames: remaining,
                    },
                );
            }
        }
        self.retry_exhausted_count = self.retry_exhausted_count.saturating_add(evicted as u64);
        (requeued, evicted)
    }

    /// Moves only RTO-expired reliable frames into `retransmit_tx`.
    /// Returns `(requeued_frames, evicted_frames)`.
    pub(super) fn collect_rto_retransmits(&mut self, now: Duration) -> (usize, usize) {
        let candidate_seqs: Vec<U24> = self
            .in_flight
            .iter()
            .filter_map(|(&seq, entry)| {
                let elapsed = now.saturating_sub(entry.sent_at);
                let any_expired = entry
                    .reliable_frames
                    .iter()
                    .any(|tf| elapsed >= frame_rto(tf.retries));
                any_expired.then_some(seq)
            })
            .collect();

        let mut requeued_datagrams = 0usize;
        let mut requeued_frames = 0usize;
        let mut evicted = 0usize;
        for seq in candidate_seqs {
            let Some(entry) = self.remove_in_flight(&seq) else {
                continue;
            };
            let elapsed = now.saturating_sub(entry.sent_at);
            let mut remaining = Vec::new();
            let mut touched_retransmit = false;
            for mut tf in entry.reliable_frames {
                if elapsed < frame_rto(tf.retries) {
                    remaining.push(tf);
                } else if tf.retries >= MAX_RETRIES {
                    evicted = evicted.saturating_add(1);
                } else if requeued_datagrams < MAX_RTO_RETRANSMITS_PER_TICK {
                    tf.retries = tf.retries.saturating_add(1);
                    self.retransmit_tx.push_back(tf);
                    requeued_frames = requeued_frames.saturating_add(1);
                    touched_retransmit = true;
                } else {
                    remaining.push(tf);
                }
            }
            if touched_retransmit {
                requeued_datagrams = requeued_datagrams.saturating_add(1);
            }
            if !remaining.is_empty() {
                self.insert_in_flight(
                    seq,
                    InFlightDatagram {
                        sent_at: entry.sent_at,
                        reliable_frames: remaining,
                    },
                );
            }
        }
        self.retry_exhausted_count = self.retry_exhausted_count.saturating_add(evicted as u64);
        (requeued_frames, evicted)
    }

    pub(super) fn take_ack_datagrams(&mut self) -> Vec<Bytes> {
        if self.pending_acks.is_empty() {
            return Vec::new();
        }
        let ranges = coalesce_sequences(&self.pending_acks);
        self.pending_acks.clear();
        encode_range_chunks(&ranges, encode_ack)
    }

    pub(super) fn take_nack_datagrams(&mut self) -> Vec<Bytes> {
        if self.missing_seqs.is_empty() {
            return Vec::new();
        }
        let seqs: Vec<U24> = self.missing_seqs.keys().copied().collect();
        self.missing_seqs.retain(|_, rounds| {
            *rounds = rounds.saturating_add(1);
            *rounds < MAX_NACK_ROUNDS
        });
        let ranges = coalesce_sequences(&seqs);
        encode_range_chunks(&ranges, encode_nack)
    }
}

pub(super) const fn frame_header_size(reliability: WireReliability) -> usize {
    let mut size = 3;
    if reliability.is_reliable() {
        size += 3;
    }
    if reliability.is_sequenced() {
        size += 3;
    }
    if reliability.is_ordered() {
        size += 4;
    }
    size
}

fn frame_rto(retries: u8) -> Duration {
    let shift = u32::from(retries.min(4));
    BASE_RTO.saturating_mul(1u32 << shift).min(MAX_RTO)
}

fn validate_outbound_payload(
    channel: ChannelId,
    payload: &[u8],
    max_split_packet_bytes: usize,
) -> Result<(), RakNetError> {
    if !channel.is_valid() || payload.is_empty() {
        return Err(RakNetError::MalformedPacket);
    }
    if payload.len() > max_split_packet_bytes {
        return Err(RakNetError::PacketTooLarge);
    }
    Ok(())
}

fn encode_range_chunks(
    ranges: &[AckRange],
    encoder: fn(&[AckRange]) -> Result<Bytes, RakNetError>,
) -> Vec<Bytes> {
    let mut out = Vec::new();
    for chunk in ranges.chunks(MAX_ACK_RECORDS) {
        if let Ok(encoded) = encoder(chunk) {
            out.push(encoded);
        }
    }
    out
}
