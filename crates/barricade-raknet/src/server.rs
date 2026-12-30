//! Async UDP RakNet 4.x server transport with bounded per-peer reliability and DoS protection.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::net::SocketAddr;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use barricade_core::{ChannelId, PeerId};
use bytes::Bytes;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::MissedTickBehavior;
use tracing::{debug, trace, warn};

use crate::ack::{
    AckRange, MAX_ACK_RECORDS, coalesce_sequences, decode_ack_ranges, encode_ack, encode_nack,
};
use crate::datagram::{
    DATAGRAM_FLAG_DATA_DEFAULT, DataDatagram, DatagramHeaderKind, EncapsulatedFrame, SplitHeader,
    U24, WireReliability, classify_datagram_header,
};
use crate::split::{DEFAULT_MAX_INFLIGHT_SPLITS, MAX_SPLIT_FRAGMENTS, SplitReassembler};
use crate::wire::{
    ConnectedControlPacket, DEFAULT_PROTOCOL_VERSION, IncompatibleProtocolVersion, MAX_MTU,
    MIN_MTU, OfflinePacket, OpenConnectionReply1, OpenConnectionReply2, UnconnectedPong,
    default_internal_addresses, encode_no_free_incoming_connections,
};
use crate::{DisconnectReason, OutboundPacket, PeerEvent, RakNetConfig, RakNetError};

const CHANNEL_COUNT: usize = 32;
const COMMAND_CHANNEL_CAPACITY: usize = 4096;
const EVENT_CHANNEL_CAPACITY: usize = 4096;
const TICK_INTERVAL: Duration = Duration::from_millis(25);
const BASE_RTO: Duration = Duration::from_millis(200);
const MAX_RTO: Duration = Duration::from_secs(2);
const NACK_RETRY_COOLDOWN: Duration = Duration::from_millis(20);
const MAX_RETRIES: u8 = 12;
const MAX_TX_WINDOW: usize = 2048;
const MAX_PENDING_TX_PACKETS: usize = 2048;
const MAX_PENDING_TX_BYTES: usize = 16 * 1024 * 1024;
const MAX_RTO_RETRANSMITS_PER_TICK: usize = 64;
const MAX_RELIABLE_RX_WINDOW: usize = 4096;
const MAX_REORDER_PER_CHANNEL: usize = 256;
const MAX_REORDER_WINDOW: i32 = 256;
const MAX_PENDING_ACKS: usize = 2048;
const IMMEDIATE_ACK_FLUSH_THRESHOLD: usize = 16;
const MAX_MISSING_SEQS: usize = 512;
const MAX_GAP_PER_DATAGRAM: i32 = 128;
const MAX_NACK_ROUNDS: u8 = 4;
const RATE_ENTRY_STALE_TIMEOUT: Duration = Duration::from_secs(5);
const UDP_RECV_BUFFER_BYTES: usize = 65_535;
const IP_UDP_HEADER_RESERVE: usize = 48;
const DATAGRAM_HEADER_BYTES: usize = 4;
const MAX_NON_SPLIT_FRAME_HEADER_BYTES: usize = 13;
const SPLIT_HEADER_BYTES: usize = 10;

/// Async RakNet 4.x UDP server bound to a local socket.
pub struct RakNetServer {
    socket: UdpSocket,
    local_addr: SocketAddr,
    config: RakNetConfig,
    protocol_version: u8,
    motd: Bytes,
}

impl RakNetServer {
    /// Binds the UDP socket specified by `config.bind_addr`.
    pub async fn bind(config: RakNetConfig) -> Result<Self, RakNetError> {
        let socket = UdpSocket::bind(config.bind_addr).await?;
        let local_addr = socket.local_addr()?;
        Ok(Self {
            socket,
            local_addr,
            config,
            protocol_version: DEFAULT_PROTOCOL_VERSION,
            motd: Bytes::new(),
        })
    }

    /// Overrides the expected RakNet protocol version byte (defaults to `6`).
    #[must_use]
    pub fn with_protocol_version(mut self, protocol_version: u8) -> Self {
        self.protocol_version = protocol_version;
        self
    }

    /// Overrides the `UnconnectedPong` MOTD payload.
    #[must_use]
    pub fn with_motd(mut self, motd: Bytes) -> Self {
        self.motd = motd;
        self
    }

    /// Returns the actual bound local socket address (useful when binding `:0`).
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Spawns the transport loop on the active Tokio runtime and returns its handle and event stream.
    #[must_use]
    pub fn spawn(self) -> (RakNetHandle, mpsc::Receiver<PeerEvent>) {
        let (cmd_tx, cmd_rx) = mpsc::channel(COMMAND_CHANNEL_CAPACITY);
        let (event_tx, event_rx) = mpsc::channel(EVENT_CHANNEL_CAPACITY);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);

        let server_guid = if self.config.server_guid == 0 {
            derive_server_guid(self.local_addr)
        } else {
            self.config.server_guid
        };

        let runtime = ServerRuntime {
            socket: self.socket,
            config: self.config,
            started_at: Instant::now(),
            server_guid,
            protocol_version: self.protocol_version,
            motd: self.motd,
            next_peer_id: 1,
            peers: HashMap::new(),
            addr_to_peer: HashMap::new(),
            rate_limiter: RateLimiter::new(256),
            ack_rate_limiter: RateLimiter::new(256),
            cmd_rx,
            event_tx,
            shutdown_rx,
        };

        tokio::spawn(async move {
            let _done_guard = ShutdownDoneGuard(done_tx);
            runtime.run().await;
        });

        (
            RakNetHandle {
                cmd_tx,
                shutdown_tx,
                done_rx,
            },
            event_rx,
        )
    }
}

struct ShutdownDoneGuard(watch::Sender<bool>);

impl Drop for ShutdownDoneGuard {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

/// Cloneable control handle for sending packets to connected peers and shutting down the transport.
#[derive(Clone)]
pub struct RakNetHandle {
    cmd_tx: mpsc::Sender<ServerCommand>,
    shutdown_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
}

impl RakNetHandle {
    /// Queues an outbound payload for transmission to `packet.peer`.
    pub async fn send(&self, packet: OutboundPacket) -> Result<(), RakNetError> {
        if !packet.channel.is_valid() || packet.payload.is_empty() {
            return Err(RakNetError::MalformedPacket);
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(ServerCommand::Send {
                packet,
                reply: reply_tx,
            })
            .await
            .map_err(|_| RakNetError::ChannelClosed)?;
        reply_rx.await.map_err(|_| RakNetError::ChannelClosed)?
    }

    /// Disconnects `peer`, sending a best-effort `DisconnectionNotification` and emitting `PeerEvent::Disconnected`.
    pub async fn disconnect(
        &self,
        peer: PeerId,
        reason: DisconnectReason,
    ) -> Result<(), RakNetError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(ServerCommand::Disconnect {
                peer,
                reason,
                reply: reply_tx,
            })
            .await
            .map_err(|_| RakNetError::ChannelClosed)?;
        reply_rx.await.map_err(|_| RakNetError::ChannelClosed)?
    }

    /// Signals the spawned UDP transport task to stop gracefully.
    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Signals the transport task to stop after draining queued outbound disconnects/packets, and
    /// waits up to `timeout` for the socket task to exit and release its bound UDP port.
    ///
    /// Returns `true` if the transport task exited cleanly within `timeout`, or `false` on timeout.
    pub async fn shutdown_and_wait(&self, timeout: Duration) -> bool {
        self.shutdown();
        let mut done_rx = self.done_rx.clone();
        if *done_rx.borrow() {
            return true;
        }
        matches!(
            tokio::time::timeout(timeout, done_rx.wait_for(|&done| done)).await,
            Ok(Ok(_) | Err(_))
        )
    }
}

enum ServerCommand {
    Send {
        packet: OutboundPacket,
        reply: oneshot::Sender<Result<(), RakNetError>>,
    },
    Disconnect {
        peer: PeerId,
        reason: DisconnectReason,
        reply: oneshot::Sender<Result<(), RakNetError>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowMode {
    RespectWindow,
    BypassWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisconnectNotify {
    Silent,
    NotifyRemote,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeerState {
    Handshake,
    Connected,
}

#[derive(Debug)]
struct InFlightDatagram {
    bytes: Bytes,
    sent_at: Duration,
    last_nack_retry: Option<Duration>,
    retries: u8,
}

#[derive(Debug)]
struct PendingOutbound {
    reliability: WireReliability,
    channel: ChannelId,
    payload: Bytes,
}

#[derive(Debug, Default)]
struct ChannelRxState {
    next_order_index: U24,
    highest_seq_index: Option<U24>,
    reorder_buf: HashMap<U24, (WireReliability, Bytes)>,
    sequenced_reorder_buf: HashMap<U24, (U24, WireReliability, Bytes)>,
}

struct PeerSession {
    addr: SocketAddr,
    client_guid: u64,
    mtu: u16,
    state: PeerState,
    last_seen: Duration,
    highest_rx_seq: Option<U24>,
    pending_acks: Vec<U24>,
    missing_seqs: HashMap<U24, u8>,
    reliable_rx_base: U24,
    reliable_rx_seen: HashSet<U24>,
    split: SplitReassembler,
    rx_channels: [ChannelRxState; CHANNEL_COUNT],
    next_tx_datagram_seq: U24,
    next_tx_reliable_index: U24,
    next_tx_order_index: [U24; CHANNEL_COUNT],
    next_tx_seq_index: [U24; CHANNEL_COUNT],
    next_tx_split_id: u16,
    in_flight: HashMap<U24, InFlightDatagram>,
    retry_exhausted_count: u64,
    pending_tx: VecDeque<PendingOutbound>,
    pending_tx_bytes: usize,
}

impl PeerSession {
    fn new(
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
            retry_exhausted_count: 0,
            pending_tx: VecDeque::new(),
            pending_tx_bytes: 0,
        }
    }

    fn record_rx_datagram(&mut self, seq: U24) {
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
    fn accept_reliable_index(&mut self, idx: U24) -> bool {
        let diff = idx.seq_diff(self.reliable_rx_base);
        if diff < 0 {
            return false;
        }
        if diff >= MAX_RELIABLE_RX_WINDOW as i32 {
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

    fn deliver_ordered_frame(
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

    fn estimate_outbound_plan(
        &self,
        reliability: WireReliability,
        payload_len: usize,
    ) -> Result<(WireReliability, usize, usize, bool), RakNetError> {
        let mtu = usize::from(self.mtu.max(MIN_MTU));
        let max_single = mtu.saturating_sub(
            IP_UDP_HEADER_RESERVE + DATAGRAM_HEADER_BYTES + MAX_NON_SPLIT_FRAME_HEADER_BYTES,
        );
        let max_split_chunk = max_single.saturating_sub(SPLIT_HEADER_BYTES);
        if max_split_chunk == 0 {
            return Err(RakNetError::PacketTooLarge);
        }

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

    fn enqueue_or_build_outbound(
        &mut self,
        reliability: WireReliability,
        channel: ChannelId,
        payload: Bytes,
        max_split_packet_bytes: usize,
        now: Duration,
    ) -> Result<Vec<Bytes>, RakNetError> {
        validate_outbound_payload(channel, &payload, max_split_packet_bytes)?;

        let (effective_reliability, chunk_count, _, _) =
            self.estimate_outbound_plan(reliability, payload.len())?;

        let fits_window = !effective_reliability.is_reliable()
            || self.in_flight.len().saturating_add(chunk_count) <= MAX_TX_WINDOW;

        if self.pending_tx.is_empty() && fits_window {
            return self.build_outbound_datagrams(
                reliability,
                channel,
                payload,
                max_split_packet_bytes,
                now,
                WindowMode::RespectWindow,
            );
        }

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
        Ok(Vec::new())
    }

    fn drain_pending_tx(
        &mut self,
        max_split_packet_bytes: usize,
        now: Duration,
        window: WindowMode,
    ) -> Vec<Bytes> {
        let mut out = Vec::new();
        while let Some(front) = self.pending_tx.front() {
            let Ok((effective_rel, chunk_count, _, _)) =
                self.estimate_outbound_plan(front.reliability, front.payload.len())
            else {
                if let Some(dropped) = self.pending_tx.pop_front() {
                    self.pending_tx_bytes =
                        self.pending_tx_bytes.saturating_sub(dropped.payload.len());
                }
                continue;
            };

            if window == WindowMode::RespectWindow
                && effective_rel.is_reliable()
                && self.in_flight.len().saturating_add(chunk_count) > MAX_TX_WINDOW
                && !self.in_flight.is_empty()
            {
                break;
            }

            let Some(item) = self.pending_tx.pop_front() else {
                break;
            };
            self.pending_tx_bytes = self.pending_tx_bytes.saturating_sub(item.payload.len());
            let item_window = if window == WindowMode::BypassWindow || self.in_flight.is_empty() {
                WindowMode::BypassWindow
            } else {
                WindowMode::RespectWindow
            };
            if let Ok(dgs) = self.build_outbound_datagrams(
                item.reliability,
                item.channel,
                item.payload,
                max_split_packet_bytes,
                now,
                item_window,
            ) {
                out.extend(dgs);
            }
        }
        out
    }

    fn build_outbound_datagrams(
        &mut self,
        reliability: WireReliability,
        channel: ChannelId,
        payload: Bytes,
        max_split_packet_bytes: usize,
        now: Duration,
        window: WindowMode,
    ) -> Result<Vec<Bytes>, RakNetError> {
        validate_outbound_payload(channel, &payload, max_split_packet_bytes)?;

        let (effective_reliability, chunk_count, max_split_chunk, needs_split) =
            self.estimate_outbound_plan(reliability, payload.len())?;

        let ch_idx = usize::from(channel.0);
        if window == WindowMode::RespectWindow
            && effective_reliability.is_reliable()
            && self.in_flight.len().saturating_add(chunk_count) > MAX_TX_WINDOW
        {
            return Err(RakNetError::RateLimited);
        }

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

        let split_id = if needs_split {
            let id = self.next_tx_split_id;
            self.next_tx_split_id = self.next_tx_split_id.wrapping_add(1);
            Some(id)
        } else {
            None
        };

        let mut datagrams = Vec::with_capacity(chunk_count);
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

            let reliable_index = if effective_reliability.is_reliable() {
                let idx = self.next_tx_reliable_index;
                self.next_tx_reliable_index = idx.next();
                Some(idx)
            } else {
                None
            };

            let split = split_id.map(|id| SplitHeader {
                count: count_u32,
                id,
                index: part_idx as u32,
            });

            let frame = EncapsulatedFrame {
                reliability: effective_reliability,
                reliable_index,
                sequencing_index,
                ordering_index,
                ordering_channel: if effective_reliability.is_ordered() {
                    Some(channel)
                } else {
                    None
                },
                split,
                payload: chunk,
            };

            let dg_seq = self.next_tx_datagram_seq;
            self.next_tx_datagram_seq = dg_seq.next();

            let dg = DataDatagram {
                flags: DATAGRAM_FLAG_DATA_DEFAULT,
                sequence: dg_seq,
                frames: vec![frame],
            };
            let encoded = dg.encode()?;

            if effective_reliability.is_reliable() {
                self.in_flight.insert(
                    dg_seq,
                    InFlightDatagram {
                        bytes: encoded.clone(),
                        sent_at: now,
                        last_nack_retry: None,
                        retries: 0,
                    },
                );
            }
            datagrams.push(encoded);
        }

        Ok(datagrams)
    }

    fn apply_ack(&mut self, ranges: &[AckRange]) {
        for range in ranges {
            let span = range.end.seq_diff(range.start);
            if (0..=4096).contains(&span) {
                let mut cur = range.start;
                for _ in 0..=span {
                    self.in_flight.remove(&cur);
                    cur = cur.next();
                }
            } else {
                self.in_flight.retain(|seq, _| !range.contains(*seq));
            }
        }
    }

    fn collect_nack_retransmits(
        &mut self,
        ranges: &[AckRange],
        now: Duration,
    ) -> (Vec<Bytes>, usize) {
        let mut to_send = Vec::new();
        let mut exhausted = Vec::new();
        for (&seq, entry) in &mut self.in_flight {
            if !ranges.iter().any(|r| r.contains(seq)) {
                continue;
            }
            if let Some(prev) = entry.last_nack_retry
                && now.saturating_sub(prev) < NACK_RETRY_COOLDOWN
            {
                continue;
            }
            if entry.retries < MAX_RETRIES {
                entry.retries = entry.retries.saturating_add(1);
                entry.sent_at = now;
                entry.last_nack_retry = Some(now);
                to_send.push(entry.bytes.clone());
            } else {
                exhausted.push(seq);
            }
        }
        let evicted = exhausted.len();
        for seq in exhausted {
            self.in_flight.remove(&seq);
        }
        self.retry_exhausted_count = self.retry_exhausted_count.saturating_add(evicted as u64);
        (to_send, evicted)
    }

    fn collect_rto_retransmits(&mut self, now: Duration) -> (Vec<Bytes>, usize) {
        let mut to_send = Vec::new();
        let mut exhausted = Vec::new();
        for (&seq, entry) in &mut self.in_flight {
            let shift = u32::from(entry.retries.min(4));
            let rto = BASE_RTO.saturating_mul(1u32 << shift).min(MAX_RTO);
            if now.saturating_sub(entry.sent_at) < rto {
                continue;
            }
            if entry.retries >= MAX_RETRIES {
                exhausted.push(seq);
            } else if to_send.len() < MAX_RTO_RETRANSMITS_PER_TICK {
                entry.retries = entry.retries.saturating_add(1);
                entry.sent_at = now;
                to_send.push(entry.bytes.clone());
            }
        }
        let evicted = exhausted.len();
        for seq in exhausted {
            self.in_flight.remove(&seq);
        }
        self.retry_exhausted_count = self.retry_exhausted_count.saturating_add(evicted as u64);
        (to_send, evicted)
    }

    fn take_ack_datagrams(&mut self) -> Vec<Bytes> {
        if self.pending_acks.is_empty() {
            return Vec::new();
        }
        let ranges = coalesce_sequences(&self.pending_acks);
        self.pending_acks.clear();
        encode_range_chunks(&ranges, encode_ack)
    }

    fn take_nack_datagrams(&mut self) -> Vec<Bytes> {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RateDecision {
    Allow,
    Drop,
    Disconnect,
}

#[derive(Debug)]
struct RateEntry {
    window_start: Instant,
    last_seen: Instant,
    packets: u32,
    dropped: u32,
}

struct RateLimiter {
    max_entries: usize,
    entries: HashMap<SocketAddr, RateEntry>,
}

impl RateLimiter {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(64),
            entries: HashMap::new(),
        }
    }

    fn check(&mut self, addr: SocketAddr, max_pps: u32, now: Instant) -> RateDecision {
        if max_pps == 0 {
            return RateDecision::Allow;
        }
        if !self.entries.contains_key(&addr) && self.entries.len() >= self.max_entries {
            self.prune(now);
            if self.entries.len() >= self.max_entries
                && let Some(oldest_addr) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_seen)
                    .map(|(&a, _)| a)
            {
                self.entries.remove(&oldest_addr);
            }
        }

        let entry = self.entries.entry(addr).or_insert_with(|| RateEntry {
            window_start: now,
            last_seen: now,
            packets: 0,
            dropped: 0,
        });

        if now.saturating_duration_since(entry.window_start) >= Duration::from_secs(1) {
            entry.window_start = now;
            entry.packets = 0;
            entry.dropped = 0;
        }
        entry.last_seen = now;

        if entry.packets < max_pps {
            entry.packets = entry.packets.saturating_add(1);
            RateDecision::Allow
        } else {
            entry.dropped = entry.dropped.saturating_add(1);
            if entry.dropped >= max_pps {
                RateDecision::Disconnect
            } else {
                RateDecision::Drop
            }
        }
    }

    fn prune(&mut self, now: Instant) {
        self.entries
            .retain(|_, e| now.saturating_duration_since(e.last_seen) < RATE_ENTRY_STALE_TIMEOUT);
    }
}

struct ServerRuntime {
    socket: UdpSocket,
    config: RakNetConfig,
    started_at: Instant,
    server_guid: u64,
    protocol_version: u8,
    motd: Bytes,
    next_peer_id: u64,
    peers: HashMap<PeerId, PeerSession>,
    addr_to_peer: HashMap<SocketAddr, PeerId>,
    rate_limiter: RateLimiter,
    ack_rate_limiter: RateLimiter,
    cmd_rx: mpsc::Receiver<ServerCommand>,
    event_tx: mpsc::Sender<PeerEvent>,
    shutdown_rx: watch::Receiver<bool>,
}

impl ServerRuntime {
    async fn run(mut self) {
        let rate_cap = self.config.max_connections.saturating_mul(8);
        self.rate_limiter = RateLimiter::new(rate_cap);
        self.ack_rate_limiter = RateLimiter::new(rate_cap);
        let mut recv_buf = vec![0u8; UDP_RECV_BUFFER_BYTES];
        let mut tick = tokio::time::interval(TICK_INTERVAL);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                biased;
                changed = self.shutdown_rx.changed() => {
                    if changed.is_err() || *self.shutdown_rx.borrow() {
                        break;
                    }
                }
                recv_res = self.socket.recv_from(&mut recv_buf) => {
                    match recv_res {
                        Ok((len, src)) => {
                            let now = Instant::now();
                            if let Some(packet) = recv_buf.get(..len) {
                                self.handle_datagram(src, packet, now).await;
                            }
                        }
                        Err(err) => {
                            // On Windows, ICMP Port Unreachable surfaces as ConnectionReset on UDP sockets.
                            if err.kind() != std::io::ErrorKind::ConnectionReset {
                                warn!(error = %err, "UDP recv_from error");
                            }
                        }
                    }
                }
                maybe_cmd = self.cmd_rx.recv() => {
                    match maybe_cmd {
                        Some(cmd) => self.handle_command(cmd, Instant::now()).await,
                        None => break,
                    }
                }
                _ = tick.tick() => {
                    self.handle_tick(Instant::now()).await;
                }
            }
        }

        // Drain already-queued outbound commands (including Disconnect / DisconnectionNotification)
        // and flush pending ACKs / paced outbound frames before closing the UDP socket.
        let now = Instant::now();
        let elapsed = self.elapsed(now);
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            self.handle_command(cmd, now).await;
        }
        let mut flush_outbound: Vec<(SocketAddr, Bytes)> = Vec::new();
        for peer in self.peers.values_mut() {
            for ack in peer.take_ack_datagrams() {
                flush_outbound.push((peer.addr, ack));
            }
            for dg in peer.drain_pending_tx(
                self.config.max_split_packet_bytes,
                elapsed,
                WindowMode::BypassWindow,
            ) {
                flush_outbound.push((peer.addr, dg));
            }
        }
        for (addr, wire) in flush_outbound {
            self.send_raw(addr, &wire).await;
        }
    }

    async fn handle_command(&mut self, cmd: ServerCommand, now: Instant) {
        match cmd {
            ServerCommand::Send { packet, reply } => {
                let res = self.send_application_packet(packet, now).await;
                let _ = reply.send(res);
            }
            ServerCommand::Disconnect {
                peer,
                reason,
                reply,
            } => {
                let res = self
                    .disconnect_peer(peer, reason, DisconnectNotify::NotifyRemote, now)
                    .await;
                let _ = reply.send(res);
            }
        }
    }

    fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.started_at)
    }

    async fn send_application_packet(
        &mut self,
        packet: OutboundPacket,
        now: Instant,
    ) -> Result<(), RakNetError> {
        let elapsed = self.elapsed(now);
        let Some(peer) = self.peers.get_mut(&packet.peer) else {
            return Err(RakNetError::UnknownPeer(packet.peer));
        };
        if peer.state != PeerState::Connected {
            return Err(RakNetError::UnknownPeer(packet.peer));
        }
        let addr = peer.addr;
        let datagrams = peer.enqueue_or_build_outbound(
            WireReliability::from_core(packet.reliability),
            packet.channel,
            packet.payload,
            self.config.max_split_packet_bytes,
            elapsed,
        )?;
        for dg in datagrams {
            self.send_raw(addr, &dg).await;
        }
        Ok(())
    }

    async fn disconnect_peer(
        &mut self,
        peer_id: PeerId,
        reason: DisconnectReason,
        notify: DisconnectNotify,
        now: Instant,
    ) -> Result<(), RakNetError> {
        let Some(mut peer) = self.peers.remove(&peer_id) else {
            return Err(RakNetError::UnknownPeer(peer_id));
        };
        self.addr_to_peer.remove(&peer.addr);

        let acks = peer.take_ack_datagrams();
        for ack in acks {
            self.send_raw(peer.addr, &ack).await;
        }

        if notify == DisconnectNotify::NotifyRemote
            && let Ok(encoded_ctrl) = ConnectedControlPacket::DisconnectionNotification.encode()
            && let Ok(datagrams) = peer.build_outbound_datagrams(
                WireReliability::ReliableOrdered,
                ChannelId(0),
                encoded_ctrl,
                self.config.max_split_packet_bytes,
                self.elapsed(now),
                WindowMode::BypassWindow,
            )
        {
            for dg in datagrams {
                self.send_raw(peer.addr, &dg).await;
            }
        }

        if peer.state == PeerState::Connected {
            self.emit_event(PeerEvent::Disconnected {
                peer: peer_id,
                reason,
            })
            .await;
        }
        Ok(())
    }

    async fn handle_datagram(&mut self, src: SocketAddr, data: &[u8], now: Instant) {
        let Some(&header) = data.first() else {
            return;
        };

        let header_kind = classify_datagram_header(header);
        let is_expected_ack = matches!(header_kind, DatagramHeaderKind::Ack(_))
            && self.addr_to_peer.get(&src).is_some_and(|id| {
                self.peers
                    .get(id)
                    .is_some_and(|p| !p.in_flight.is_empty() || !p.pending_tx.is_empty())
            });

        let decision = if is_expected_ack {
            // Allow connected peers to ACK large outbound chunk bursts without hitting the
            // regular inbound packet rate limit, while still enforcing a strict upper bound.
            let ack_cap = if self.config.max_packets_per_sec_per_peer == 0 {
                0
            } else {
                self.config
                    .max_packets_per_sec_per_peer
                    .saturating_mul(16)
                    .max(MAX_TX_WINDOW as u32 * 2)
            };
            self.ack_rate_limiter.check(src, ack_cap, now)
        } else {
            self.rate_limiter
                .check(src, self.config.max_packets_per_sec_per_peer, now)
        };

        match decision {
            RateDecision::Allow => {}
            RateDecision::Drop => {
                trace!(%src, "rate-limited UDP datagram dropped");
                return;
            }
            RateDecision::Disconnect => {
                if let Some(&peer_id) = self.addr_to_peer.get(&src) {
                    warn!(%src, ?peer_id, "disconnecting peer for sustained rate limit violation");
                    if let Err(err) = self
                        .disconnect_peer(
                            peer_id,
                            DisconnectReason::RateLimited,
                            DisconnectNotify::NotifyRemote,
                            now,
                        )
                        .await
                    {
                        debug!(%src, ?peer_id, error = %err, "peer already removed before rate-limit disconnect");
                    }
                }
                return;
            }
        }

        match header_kind {
            DatagramHeaderKind::Offline(_) => self.handle_offline(src, data, now).await,
            DatagramHeaderKind::Ack(_) => self.handle_ack(src, data, now).await,
            DatagramHeaderKind::Nack(_) => self.handle_nack(src, data, now).await,
            DatagramHeaderKind::Data(_) => self.handle_data(src, data, now).await,
            DatagramHeaderKind::Unknown(_) => {
                trace!(%src, header, len = data.len(), "ignoring unrecognized datagram");
            }
        }
    }

    async fn handle_offline(&mut self, src: SocketAddr, data: &[u8], now: Instant) {
        let Ok(Some(packet)) = OfflinePacket::decode(data) else {
            trace!(%src, len = data.len(), "ignoring malformed or unknown offline packet");
            return;
        };

        match packet {
            OfflinePacket::UnconnectedPing(ping) => {
                if ping.open_connections_only
                    && self.connected_count() >= self.config.max_connections
                {
                    return;
                }
                let pong = OfflinePacket::UnconnectedPong(UnconnectedPong {
                    time_ms: ping.time_ms,
                    server_guid: self.server_guid,
                    motd: self.motd.clone(),
                });
                if let Ok(wire) = pong.encode() {
                    self.send_raw(src, &wire).await;
                }
            }
            OfflinePacket::OpenConnectionRequest1(req) => {
                if req.protocol_version != self.protocol_version {
                    let reply =
                        OfflinePacket::IncompatibleProtocolVersion(IncompatibleProtocolVersion {
                            protocol_version: self.protocol_version,
                            server_guid: self.server_guid,
                        });
                    if let Ok(wire) = reply.encode() {
                        self.send_raw(src, &wire).await;
                    }
                    return;
                }
                if !self.addr_to_peer.contains_key(&src)
                    && self.connected_count() >= self.config.max_connections
                {
                    let full = encode_no_free_incoming_connections(self.server_guid);
                    self.send_raw(src, &full).await;
                    return;
                }
                let mtu = self.negotiate_mtu(req.mtu_size);
                let reply = OfflinePacket::OpenConnectionReply1(OpenConnectionReply1 {
                    server_guid: self.server_guid,
                    use_security: false,
                    mtu_size: mtu,
                });
                if let Ok(wire) = reply.encode() {
                    self.send_raw(src, &wire).await;
                }
            }
            OfflinePacket::OpenConnectionRequest2(req) => {
                let mtu = self.negotiate_mtu(req.mtu_size);

                let elapsed = self.elapsed(now);
                if let Some(&existing_id) = self.addr_to_peer.get(&src) {
                    if let Some(peer) = self.peers.get_mut(&existing_id) {
                        peer.last_seen = elapsed;
                        peer.mtu = mtu;
                        peer.client_guid = req.client_guid;
                    }
                } else {
                    let max_pending = self.config.max_connections.saturating_mul(2).max(16);
                    if self.connected_count() >= self.config.max_connections
                        || self.pending_count() >= max_pending
                    {
                        let full = encode_no_free_incoming_connections(self.server_guid);
                        self.send_raw(src, &full).await;
                        return;
                    }
                    let peer_id = PeerId(self.next_peer_id);
                    self.next_peer_id = self.next_peer_id.wrapping_add(1).max(1);
                    let split_timeout = self.config.idle_timeout.max(Duration::from_secs(5));
                    let session = PeerSession::new(
                        src,
                        req.client_guid,
                        mtu,
                        elapsed,
                        self.config.max_split_packet_bytes,
                        split_timeout,
                    );
                    self.peers.insert(peer_id, session);
                    self.addr_to_peer.insert(src, peer_id);
                    debug!(%src, ?peer_id, mtu, "accepted OpenConnectionRequest2");
                }

                let reply = OfflinePacket::OpenConnectionReply2(OpenConnectionReply2 {
                    server_guid: self.server_guid,
                    client_address: src,
                    mtu_size: mtu,
                    use_encryption: false,
                });
                if let Ok(wire) = reply.encode() {
                    self.send_raw(src, &wire).await;
                }
            }
            OfflinePacket::UnconnectedPong(_)
            | OfflinePacket::OpenConnectionReply1(_)
            | OfflinePacket::OpenConnectionReply2(_)
            | OfflinePacket::IncompatibleProtocolVersion(_) => {}
        }
    }

    async fn handle_ack(&mut self, src: SocketAddr, data: &[u8], now: Instant) {
        let Some(&peer_id) = self.addr_to_peer.get(&src) else {
            return;
        };
        let Some(body) = data.get(1..) else {
            return;
        };
        let Ok((ranges, _)) = decode_ack_ranges(body) else {
            return;
        };
        let elapsed = self.elapsed(now);
        let unblocked = if let Some(peer) = self.peers.get_mut(&peer_id) {
            peer.last_seen = elapsed;
            peer.apply_ack(&ranges);
            peer.drain_pending_tx(
                self.config.max_split_packet_bytes,
                elapsed,
                WindowMode::RespectWindow,
            )
        } else {
            Vec::new()
        };
        for dg in unblocked {
            self.send_raw(src, &dg).await;
        }
    }

    async fn handle_nack(&mut self, src: SocketAddr, data: &[u8], now: Instant) {
        let Some(&peer_id) = self.addr_to_peer.get(&src) else {
            return;
        };
        let Some(body) = data.get(1..) else {
            return;
        };
        let Ok((ranges, _)) = decode_ack_ranges(body) else {
            return;
        };
        let elapsed = self.elapsed(now);
        let (retransmits, evicted, total_exhausted) =
            if let Some(peer) = self.peers.get_mut(&peer_id) {
                peer.last_seen = elapsed;
                let (to_send, evicted) = peer.collect_nack_retransmits(&ranges, elapsed);
                (to_send, evicted, peer.retry_exhausted_count)
            } else {
                (Vec::new(), 0, 0)
            };
        if evicted > 0 {
            warn!(
                %src,
                ?peer_id,
                evicted,
                total_exhausted,
                "reliable datagrams exhausted retry limit on NACK; disconnecting peer"
            );
            if let Err(err) = self
                .disconnect_peer(
                    peer_id,
                    DisconnectReason::TimedOut,
                    DisconnectNotify::NotifyRemote,
                    now,
                )
                .await
            {
                debug!(%src, ?peer_id, error = %err, "peer already removed before NACK exhaustion disconnect");
            }
            return;
        }
        for dg in retransmits {
            self.send_raw(src, &dg).await;
        }
    }

    async fn handle_data(&mut self, src: SocketAddr, data: &[u8], now: Instant) {
        let Some(&peer_id) = self.addr_to_peer.get(&src) else {
            return;
        };
        let Ok(dg) = DataDatagram::decode(data) else {
            trace!(%src, ?peer_id, "dropping malformed data datagram");
            return;
        };

        let mut delivered = Vec::new();
        let mut flush_acks_now = false;

        let elapsed = self.elapsed(now);
        if let Some(peer) = self.peers.get_mut(&peer_id) {
            peer.last_seen = elapsed;
            peer.record_rx_datagram(dg.sequence);
            if peer.pending_acks.len() >= IMMEDIATE_ACK_FLUSH_THRESHOLD {
                flush_acks_now = true;
            }

            for frame in dg.frames {
                if let Some(rel_idx) = frame.reliable_index
                    && !peer.accept_reliable_index(rel_idx)
                {
                    continue;
                }

                let payload = match frame.split {
                    Some(split_hdr) => match peer.split.push(split_hdr, frame.payload, now) {
                        Ok(Some(assembled)) => assembled,
                        Ok(None) => continue,
                        Err(err) => {
                            debug!(%src, ?peer_id, error = %err, "rejected invalid split fragment");
                            continue;
                        }
                    },
                    None => frame.payload,
                };

                let channel = frame.ordering_channel.unwrap_or(ChannelId(0));
                let ready = peer.deliver_ordered_frame(
                    frame.reliability,
                    frame.sequencing_index,
                    frame.ordering_index,
                    channel,
                    payload,
                );
                delivered.extend(ready);
            }
        }

        let mut disconnect_requested = false;
        for (reliability, channel, payload) in delivered {
            match ConnectedControlPacket::decode(&payload) {
                Ok(Some(control)) => {
                    if self
                        .handle_connected_control(peer_id, src, control, now)
                        .await
                    {
                        disconnect_requested = true;
                        break;
                    }
                    flush_acks_now = true;
                }
                Ok(None) => {
                    let is_connected = self
                        .peers
                        .get(&peer_id)
                        .is_some_and(|p| p.state == PeerState::Connected);
                    if is_connected {
                        self.emit_event(PeerEvent::Payload {
                            peer: peer_id,
                            reliability: reliability.to_core(),
                            channel,
                            payload,
                        })
                        .await;
                    }
                }
                Err(err) => {
                    debug!(%src, ?peer_id, error = %err, "ignoring malformed connected control packet");
                }
            }
        }

        if disconnect_requested {
            if let Err(err) = self
                .disconnect_peer(
                    peer_id,
                    DisconnectReason::ClientRequested,
                    DisconnectNotify::Silent,
                    now,
                )
                .await
            {
                debug!(%src, ?peer_id, error = %err, "peer already removed before client disconnect cleanup");
            }
            return;
        }

        if flush_acks_now && let Some(peer) = self.peers.get_mut(&peer_id) {
            let acks = peer.take_ack_datagrams();
            for ack in acks {
                self.send_raw(src, &ack).await;
            }
        }
    }

    /// Returns `true` if the peer requested disconnection.
    async fn handle_connected_control(
        &mut self,
        peer_id: PeerId,
        src: SocketAddr,
        control: ConnectedControlPacket,
        now: Instant,
    ) -> bool {
        match control {
            ConnectedControlPacket::ConnectionRequest {
                client_guid,
                request_time,
                ..
            } => {
                let elapsed = self.elapsed(now);
                let mut to_send = Vec::new();
                if let Some(peer) = self.peers.get_mut(&peer_id) {
                    if client_guid != 0 {
                        peer.client_guid = client_guid;
                    }
                    let accepted = ConnectedControlPacket::ConnectionRequestAccepted {
                        client_address: src,
                        system_index: (peer_id.0 & 0xFFFF) as u16,
                        internal_addresses: default_internal_addresses(),
                        request_time,
                        reply_time: current_time_ms(),
                    };
                    if let Ok(encoded) = accepted.encode()
                        && let Ok(dgs) = peer.build_outbound_datagrams(
                            WireReliability::ReliableOrdered,
                            ChannelId(0),
                            encoded,
                            self.config.max_split_packet_bytes,
                            elapsed,
                            WindowMode::BypassWindow,
                        )
                    {
                        to_send = dgs;
                    }
                }
                for dg in to_send {
                    self.send_raw(src, &dg).await;
                }
                false
            }
            ConnectedControlPacket::NewIncomingConnection { .. } => {
                let connected_now = self.connected_count();
                let mut promote = None;
                if let Some(peer) = self.peers.get_mut(&peer_id)
                    && peer.state == PeerState::Handshake
                {
                    if connected_now >= self.config.max_connections {
                        if let Err(err) = self
                            .disconnect_peer(
                                peer_id,
                                DisconnectReason::Kicked,
                                DisconnectNotify::NotifyRemote,
                                now,
                            )
                            .await
                        {
                            debug!(%src, ?peer_id, error = %err, "peer already removed before over-capacity disconnect");
                        }
                        return false;
                    }
                    peer.state = PeerState::Connected;
                    promote = Some((peer.addr, peer.client_guid, peer.mtu));
                }
                if let Some((addr, client_guid, mtu)) = promote {
                    debug!(%addr, ?peer_id, client_guid, mtu, "peer handshake completed");
                    self.emit_event(PeerEvent::Connected {
                        peer: peer_id,
                        addr,
                        client_guid,
                        mtu,
                    })
                    .await;
                }
                false
            }
            ConnectedControlPacket::ConnectedPing { ping_time } => {
                let pong = ConnectedControlPacket::ConnectedPong {
                    ping_time,
                    pong_time: current_time_ms(),
                };
                let elapsed = self.elapsed(now);
                let mut to_send = Vec::new();
                if let Some(peer) = self.peers.get_mut(&peer_id)
                    && let Ok(encoded) = pong.encode()
                    && let Ok(dgs) = peer.build_outbound_datagrams(
                        WireReliability::Unreliable,
                        ChannelId(0),
                        encoded,
                        self.config.max_split_packet_bytes,
                        elapsed,
                        WindowMode::BypassWindow,
                    )
                {
                    to_send = dgs;
                }
                for dg in to_send {
                    self.send_raw(src, &dg).await;
                }
                false
            }
            ConnectedControlPacket::ConnectedPong { .. }
            | ConnectedControlPacket::DetectLostConnections
            | ConnectedControlPacket::ConnectionRequestAccepted { .. } => false,
            ConnectedControlPacket::DisconnectionNotification => true,
        }
    }

    async fn handle_tick(&mut self, now: Instant) {
        self.rate_limiter.prune(now);
        self.ack_rate_limiter.prune(now);

        let elapsed = self.elapsed(now);
        let mut timed_out = Vec::new();
        let mut retry_exhausted = Vec::new();
        let mut outbound: Vec<(SocketAddr, Bytes)> = Vec::new();

        for (&peer_id, peer) in &mut self.peers {
            if elapsed.saturating_sub(peer.last_seen) >= self.config.idle_timeout {
                timed_out.push(peer_id);
                continue;
            }

            peer.split.expire(now);

            for ack in peer.take_ack_datagrams() {
                outbound.push((peer.addr, ack));
            }
            for nack in peer.take_nack_datagrams() {
                outbound.push((peer.addr, nack));
            }
            let (retries, evicted) = peer.collect_rto_retransmits(elapsed);
            if evicted > 0 {
                warn!(
                    addr = %peer.addr,
                    ?peer_id,
                    evicted,
                    total_exhausted = peer.retry_exhausted_count,
                    "reliable datagrams exhausted retry limit on RTO; disconnecting peer"
                );
                retry_exhausted.push(peer_id);
                continue;
            }
            for retry in retries {
                outbound.push((peer.addr, retry));
            }
            for dg in peer.drain_pending_tx(
                self.config.max_split_packet_bytes,
                elapsed,
                WindowMode::RespectWindow,
            ) {
                outbound.push((peer.addr, dg));
            }
        }

        for (addr, wire) in outbound {
            self.send_raw(addr, &wire).await;
        }

        for peer_id in timed_out {
            if let Err(err) = self
                .disconnect_peer(
                    peer_id,
                    DisconnectReason::TimedOut,
                    DisconnectNotify::Silent,
                    now,
                )
                .await
            {
                debug!(?peer_id, error = %err, "peer already removed before idle timeout disconnect");
            }
        }

        for peer_id in retry_exhausted {
            if let Err(err) = self
                .disconnect_peer(
                    peer_id,
                    DisconnectReason::TimedOut,
                    DisconnectNotify::NotifyRemote,
                    now,
                )
                .await
            {
                debug!(?peer_id, error = %err, "peer already removed before RTO exhaustion disconnect");
            }
        }
    }

    fn connected_count(&self) -> usize {
        self.peers
            .values()
            .filter(|p| p.state == PeerState::Connected)
            .count()
    }

    fn pending_count(&self) -> usize {
        self.peers
            .values()
            .filter(|p| p.state == PeerState::Handshake)
            .count()
    }

    fn negotiate_mtu(&self, requested: u16) -> u16 {
        let cap = self.config.max_mtu.clamp(MIN_MTU, MAX_MTU);
        requested.clamp(MIN_MTU, cap)
    }

    async fn send_raw(&self, addr: SocketAddr, bytes: &[u8]) {
        if let Err(err) = self.socket.send_to(bytes, addr).await {
            trace!(%addr, error = %err, "UDP send_to failed");
        }
    }

    async fn emit_event(&mut self, event: PeerEvent) {
        match self.event_tx.try_send(event) {
            Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
            Err(mpsc::error::TrySendError::Full(event)) => {
                tokio::select! {
                    biased;
                    _ = self.shutdown_rx.changed() => {}
                    _ = self.event_tx.send(event) => {}
                }
            }
        }
    }
}

fn derive_server_guid(local_addr: SocketAddr) -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let state = RandomState::new();
    let guid = state.hash_one((nanos, std::process::id(), local_addr));
    if guid == 0 { 1 } else { guid }
}

fn current_time_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests;
