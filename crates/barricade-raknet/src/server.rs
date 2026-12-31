//! Async UDP RakNet 4.x server transport with MTU datagram coalescing and fair peer flushing.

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

use crate::ack::decode_ack_ranges;
use crate::datagram::{
    DataDatagram, DatagramHeaderKind, WireReliability, classify_datagram_header,
};
use crate::wire::{
    ConnectedControlPacket, DEFAULT_PROTOCOL_VERSION, IncompatibleProtocolVersion, MAX_MTU,
    MIN_MTU, OfflinePacket, OpenConnectionReply1, OpenConnectionReply2, UnconnectedPong,
    default_internal_addresses, encode_no_free_incoming_connections,
};
use crate::{DisconnectReason, OutboundPacket, PeerEvent, RakNetConfig, RakNetError};

mod session;
use session::{IMMEDIATE_ACK_FLUSH_THRESHOLD, MAX_TX_WINDOW, PeerSession, PeerState, WindowMode};
#[cfg(test)]
use session::{MAX_RETRIES, MAX_RTO, NACK_RETRY_COOLDOWN, frame_header_size};

const COMMAND_CHANNEL_CAPACITY: usize = 4096;
const EVENT_CHANNEL_CAPACITY: usize = 4096;
const TICK_INTERVAL: Duration = Duration::from_millis(25);
const MAX_CMD_DRAIN_PER_CYCLE: usize = 1024;
const MAX_DATAGRAMS_PER_PEER_PER_FLUSH: usize = 4;
const MAX_DATAGRAMS_PER_LOOP_TURN: usize = 256;
const RATE_ENTRY_STALE_TIMEOUT: Duration = Duration::from_secs(5);
const UDP_RECV_BUFFER_BYTES: usize = 65_535;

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
            flush_queue: VecDeque::new(),
            flush_scheduled: HashSet::new(),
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
enum DisconnectNotify {
    Silent,
    NotifyRemote,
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
    flush_queue: VecDeque<PeerId>,
    flush_scheduled: HashSet<PeerId>,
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
                            if !self.flush_queue.is_empty() {
                                self.flush_outbound_fair(now, MAX_DATAGRAMS_PER_LOOP_TURN).await;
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
                        Some(cmd) => {
                            let now = Instant::now();
                            self.handle_command(cmd, now).await;
                            for _ in 0..MAX_CMD_DRAIN_PER_CYCLE {
                                match self.cmd_rx.try_recv() {
                                    Ok(next_cmd) => self.handle_command(next_cmd, now).await,
                                    Err(_) => break,
                                }
                            }
                            if !self.flush_queue.is_empty() {
                                self.flush_outbound_fair(now, MAX_DATAGRAMS_PER_LOOP_TURN).await;
                            }
                        }
                        None => break,
                    }
                }
                _ = tick.tick() => {
                    self.handle_tick(Instant::now()).await;
                }
                () = std::future::ready(()), if !self.flush_queue.is_empty() => {
                    self.flush_outbound_fair(Instant::now(), MAX_DATAGRAMS_PER_LOOP_TURN).await;
                }
            }
        }

        // Drain already-queued outbound commands (including Disconnect / DisconnectionNotification)
        // and flush pending ACKs / coalesced outbound frames before closing the UDP socket.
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

    fn schedule_flush(&mut self, peer_id: PeerId) {
        if self.flush_scheduled.insert(peer_id) {
            self.flush_queue.push_back(peer_id);
        }
    }

    async fn flush_outbound_fair(&mut self, now: Instant, max_total_datagrams: usize) {
        let elapsed = self.elapsed(now);
        let mut sent_total = 0usize;
        while sent_total < max_total_datagrams {
            let Some(peer_id) = self.flush_queue.pop_front() else {
                break;
            };
            self.flush_scheduled.remove(&peer_id);
            let Some(peer) = self.peers.get_mut(&peer_id) else {
                continue;
            };
            let addr = peer.addr;
            let mut batch = Vec::with_capacity(MAX_DATAGRAMS_PER_PEER_PER_FLUSH);
            for _ in 0..MAX_DATAGRAMS_PER_PEER_PER_FLUSH {
                if sent_total.saturating_add(batch.len()) >= max_total_datagrams {
                    break;
                }
                let Some(wire) = peer.pack_next_datagram(
                    self.config.max_split_packet_bytes,
                    elapsed,
                    WindowMode::RespectWindow,
                ) else {
                    break;
                };
                batch.push(wire);
            }
            let emitted = batch.len();
            let hit_budget = emitted == MAX_DATAGRAMS_PER_PEER_PER_FLUSH
                || sent_total.saturating_add(emitted) >= max_total_datagrams;
            if hit_budget
                && emitted > 0
                && peer.has_pending_outbound()
                && self.flush_scheduled.insert(peer_id)
            {
                self.flush_queue.push_back(peer_id);
            }
            for wire in batch {
                self.send_raw(addr, &wire).await;
            }
            sent_total = sent_total.saturating_add(emitted);
        }
    }

    async fn handle_command(&mut self, cmd: ServerCommand, now: Instant) {
        match cmd {
            ServerCommand::Send { packet, reply } => {
                let res = self.queue_application_packet(packet);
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

    fn queue_application_packet(&mut self, packet: OutboundPacket) -> Result<(), RakNetError> {
        let peer_id = packet.peer;
        let Some(peer) = self.peers.get_mut(&peer_id) else {
            return Err(RakNetError::UnknownPeer(peer_id));
        };
        if peer.state != PeerState::Connected {
            return Err(RakNetError::UnknownPeer(peer_id));
        }
        peer.enqueue_outbound(
            WireReliability::from_core(packet.reliability),
            packet.channel,
            packet.payload,
            self.config.max_split_packet_bytes,
        )?;
        self.schedule_flush(peer_id);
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
        self.flush_scheduled.remove(&peer_id);

        let acks = peer.take_ack_datagrams();
        for ack in acks {
            self.send_raw(peer.addr, &ack).await;
        }

        if notify == DisconnectNotify::NotifyRemote {
            let elapsed = self.elapsed(now);
            let pending = peer.drain_pending_tx(
                self.config.max_split_packet_bytes,
                elapsed,
                WindowMode::BypassWindow,
            );
            for dg in pending {
                self.send_raw(peer.addr, &dg).await;
            }
            if let Ok(encoded_ctrl) = ConnectedControlPacket::DisconnectionNotification.encode()
                && let Ok(datagrams) = peer.build_outbound_datagrams(
                    WireReliability::ReliableOrdered,
                    ChannelId(0),
                    encoded_ctrl,
                    self.config.max_split_packet_bytes,
                    elapsed,
                    WindowMode::BypassWindow,
                )
            {
                for dg in datagrams {
                    self.send_raw(peer.addr, &dg).await;
                }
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
                    .is_some_and(|p| !p.in_flight.is_empty() || p.has_pending_outbound())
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
                        // Never shrink or mutate MTU/GUID once a peer has completed handshake.
                        if peer.state == PeerState::Handshake {
                            peer.mtu = mtu;
                            peer.client_guid = req.client_guid;
                        }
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
        let should_flush = if let Some(peer) = self.peers.get_mut(&peer_id) {
            peer.last_seen = elapsed;
            peer.apply_ack(&ranges);
            peer.has_pending_outbound()
        } else {
            false
        };
        if should_flush {
            self.schedule_flush(peer_id);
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
        let (requeued, evicted, total_exhausted) = if let Some(peer) = self.peers.get_mut(&peer_id)
        {
            peer.last_seen = elapsed;
            let (requeued, evicted) = peer.collect_nack_retransmits(&ranges, elapsed);
            (requeued, evicted, peer.retry_exhausted_count)
        } else {
            (0, 0, 0)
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
        if requeued > 0 {
            self.schedule_flush(peer_id);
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
                    Some(split_hdr) => match peer.split.push(split_hdr, frame.payload, elapsed) {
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
        let mut to_flush = Vec::new();
        let mut control_outbound: Vec<(SocketAddr, Bytes)> = Vec::new();

        for (&peer_id, peer) in &mut self.peers {
            if elapsed.saturating_sub(peer.last_seen) >= self.config.idle_timeout {
                timed_out.push(peer_id);
                continue;
            }

            peer.split.expire(elapsed);

            for ack in peer.take_ack_datagrams() {
                control_outbound.push((peer.addr, ack));
            }
            for nack in peer.take_nack_datagrams() {
                control_outbound.push((peer.addr, nack));
            }
            let (requeued, evicted) = peer.collect_rto_retransmits(elapsed);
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
            if requeued > 0 || peer.has_pending_outbound() {
                to_flush.push(peer_id);
            }
        }

        for (addr, wire) in control_outbound {
            self.send_raw(addr, &wire).await;
        }
        for peer_id in to_flush {
            self.schedule_flush(peer_id);
        }
        if !self.flush_queue.is_empty() {
            self.flush_outbound_fair(now, MAX_DATAGRAMS_PER_LOOP_TURN)
                .await;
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
