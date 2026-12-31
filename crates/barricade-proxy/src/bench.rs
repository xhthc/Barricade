//! Headless RakNet 4 UDP load-benchmark driver (`barricade-proxy bench`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use barricade_core::{ChannelId, SquareCoord};
use barricade_raknet::{
    ConnectedControlPacket, DATAGRAM_FLAG_DATA_DEFAULT, DEFAULT_PROTOCOL_VERSION, DataDatagram,
    DecodedDatagram, DecodedMessage, EncapsulatedFrame, ID_NO_FREE_INCOMING_CONNECTIONS,
    ID_USER_PACKET_ENUM, OfflinePacket, OpenConnectionRequest1, OpenConnectionRequest2,
    PassiveRakNetDecoder, RakNetConfig, SplitHeader, U24, WireReliability, coalesce_sequences,
    default_internal_addresses, encode_ack,
};
use bytes::Bytes;
use tokio::net::UdpSocket;
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

use crate::capture::ProxyError;

const PZ_LOGIN: u16 = 0x0001;
const PZ_LOGIN_QUEUE_REQUEST: u16 = 0x0002;
const PZ_LOGIN_QUEUE_DONE: u16 = 0x0003;
const PZ_LOAD_PLAYER_PROFILE: u16 = 0x0004;
const PZ_CREATE_PLAYER: u16 = 0x0005;
const PZ_PLAYER_CONNECT: u16 = 0x0006;
const PZ_CONNECTED_PLAYER: u16 = 0x0007;
const PZ_PLAYER_UPDATE_RELIABLE: u16 = 0x000D;
const PZ_SENT_CHUNK: u16 = 0x0028;
const PZ_REQUEST_ZIP_LIST: u16 = 0x0029;
const PZ_REQUEST_DATA: u16 = 0x002B;
const PZ_ACCESS_DENIED: u16 = 0x0066;
const PZ_KICKED: u16 = 0x0073;

const ZNET_RAKVOICE_OPEN: u8 = 0x2C;
const ZNET_RAKVOICE_CONFIG: u8 = 0x2D;

const REQUEST_DATA_WINDOW_BYTES: usize = 200 * 1024;
const DEFAULT_MTU: u16 = 1464;
const DEFAULT_MOVE_HZ: u32 = 8;
const JOIN_TIMEOUT: Duration = Duration::from_secs(20);
const HANDSHAKE_RETRY_INTERVAL: Duration = Duration::from_millis(250);
const RTO_INTERVAL: Duration = Duration::from_millis(250);
const MAX_RTO_RETRIES: u8 = 24;
const ACK_FLUSH_THRESHOLD: usize = 16;
const ACK_FLUSH_INTERVAL: Duration = Duration::from_millis(10);
const MULDRAUGH_BENCH_SQUARE: SquareCoord = SquareCoord {
    x: 10695,
    y: 9383,
    z: 0,
};
const CHUNK_BURST_WIDTH: i32 = 13;

/// Configuration for `barricade-proxy bench`.
#[derive(Debug, Clone)]
pub struct BenchConfig {
    pub target: SocketAddr,
    pub clients: usize,
    pub duration: Duration,
    pub chunk_burst: bool,
}

/// Aggregated metrics collected by `barricade-proxy bench`.
#[derive(Debug, Clone)]
pub struct BenchReport {
    pub target: SocketAddr,
    pub requested_clients: usize,
    pub duration_secs: f64,
    pub chunk_burst: bool,
    pub admitted: usize,
    pub join_p50_ms: f64,
    pub join_p95_ms: f64,
    pub chunks_received: u64,
    pub rx_packets_per_sec: f64,
    pub tx_packets_per_sec: f64,
    pub disconnects: u64,
    pub timeouts: u64,
    pub errors: u64,
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub udp_datagrams_rx: u64,
    pub data_datagrams_rx: u64,
    pub app_frames_rx: u64,
    pub avg_frames_per_datagram: f64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

/// Runs `config.clients` concurrent headless RakNet 4 clients against `config.target`.
pub async fn run_bench(config: &BenchConfig) -> Result<BenchReport, ProxyError> {
    if config.clients == 0 {
        return Err(ProxyError::InvalidArgs(
            "--clients must be at least 1".to_owned(),
        ));
    }
    if config.duration.is_zero() {
        return Err(ProxyError::InvalidArgs(
            "--duration-secs must be at least 1".to_owned(),
        ));
    }

    let started = Instant::now();
    let mut set = JoinSet::new();
    for index in 0..config.clients {
        let cfg = config.clone();
        set.spawn(async move { run_single_client(index, cfg).await });
    }

    let mut join_latencies_ms = Vec::with_capacity(config.clients);
    let mut chunks_received = 0u64;
    let mut disconnects = 0u64;
    let mut timeouts = 0u64;
    let mut errors = 0u64;
    let mut rx_packets = 0u64;
    let mut tx_packets = 0u64;
    let mut udp_datagrams_rx = 0u64;
    let mut data_datagrams_rx = 0u64;
    let mut app_frames_rx = 0u64;
    let mut rx_bytes = 0u64;
    let mut tx_bytes = 0u64;

    while let Some(joined) = set.join_next().await {
        match joined {
            Ok(outcome) => {
                if let Some(ms) = outcome.join_ms {
                    join_latencies_ms.push(ms);
                }
                chunks_received = chunks_received.saturating_add(outcome.chunks_received);
                disconnects = disconnects.saturating_add(outcome.disconnects);
                timeouts = timeouts.saturating_add(outcome.timeouts);
                errors = errors.saturating_add(outcome.errors);
                rx_packets = rx_packets.saturating_add(outcome.rx_packets);
                tx_packets = tx_packets.saturating_add(outcome.tx_packets);
                udp_datagrams_rx = udp_datagrams_rx.saturating_add(outcome.udp_datagrams_rx);
                data_datagrams_rx = data_datagrams_rx.saturating_add(outcome.data_datagrams_rx);
                app_frames_rx = app_frames_rx.saturating_add(outcome.app_frames_rx);
                rx_bytes = rx_bytes.saturating_add(outcome.rx_bytes);
                tx_bytes = tx_bytes.saturating_add(outcome.tx_bytes);
            }
            Err(_) => {
                errors = errors.saturating_add(1);
            }
        }
    }

    let elapsed_secs = started.elapsed().as_secs_f64().max(1e-6);
    join_latencies_ms.sort_by(f64::total_cmp);
    let avg_frames_per_datagram = if data_datagrams_rx > 0 {
        app_frames_rx as f64 / data_datagrams_rx as f64
    } else {
        0.0
    };

    Ok(BenchReport {
        target: config.target,
        requested_clients: config.clients,
        duration_secs: elapsed_secs,
        chunk_burst: config.chunk_burst,
        admitted: join_latencies_ms.len(),
        join_p50_ms: percentile_ms(&join_latencies_ms, 50),
        join_p95_ms: percentile_ms(&join_latencies_ms, 95),
        chunks_received,
        rx_packets_per_sec: rx_packets as f64 / elapsed_secs,
        tx_packets_per_sec: tx_packets as f64 / elapsed_secs,
        disconnects,
        timeouts,
        errors,
        rx_packets,
        tx_packets,
        udp_datagrams_rx,
        data_datagrams_rx,
        app_frames_rx,
        avg_frames_per_datagram,
        rx_bytes,
        tx_bytes,
    })
}

/// Formats a [`BenchReport`] as concise human-readable text.
#[must_use]
pub fn format_bench_text(report: &BenchReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Barricade Headless Benchmark Report");
    let _ = writeln!(out, "  target              : {}", report.target);
    let _ = writeln!(
        out,
        "  clients             : {} requested / {} admitted",
        report.requested_clients, report.admitted
    );
    let _ = writeln!(out, "  chunk_burst         : {}", report.chunk_burst);
    let _ = writeln!(out, "  elapsed_secs        : {:.2}", report.duration_secs);
    let _ = writeln!(out, "  join_p50_ms         : {:.2}", report.join_p50_ms);
    let _ = writeln!(out, "  join_p95_ms         : {:.2}", report.join_p95_ms);
    let _ = writeln!(out, "  chunks_received     : {}", report.chunks_received);
    let _ = writeln!(
        out,
        "  rx_packets_per_sec  : {:.1} ({} pkts, {} B)",
        report.rx_packets_per_sec, report.rx_packets, report.rx_bytes
    );
    let _ = writeln!(
        out,
        "  tx_packets_per_sec  : {:.1} ({} pkts, {} B)",
        report.tx_packets_per_sec, report.tx_packets, report.tx_bytes
    );
    let _ = writeln!(
        out,
        "  udp_datagrams_rx    : {} ({:.1}/s, {} data datagrams)",
        report.udp_datagrams_rx,
        report.udp_datagrams_rx as f64 / report.duration_secs.max(1e-6),
        report.data_datagrams_rx
    );
    let _ = writeln!(
        out,
        "  app_frames_rx       : {} ({:.1}/s)",
        report.app_frames_rx,
        report.app_frames_rx as f64 / report.duration_secs.max(1e-6)
    );
    let _ = writeln!(
        out,
        "  avg_frames_per_dg   : {:.2}",
        report.avg_frames_per_datagram
    );
    let _ = writeln!(out, "  disconnects         : {}", report.disconnects);
    let _ = writeln!(out, "  timeouts            : {}", report.timeouts);
    let _ = writeln!(out, "  errors              : {}", report.errors);
    out
}

/// Formats a [`BenchReport`] as a machine-readable JSON object.
#[must_use]
pub fn format_bench_json(report: &BenchReport) -> String {
    format!(
        concat!(
            "{{\n",
            "  \"target\": \"{}\",\n",
            "  \"requested_clients\": {},\n",
            "  \"admitted\": {},\n",
            "  \"chunk_burst\": {},\n",
            "  \"elapsed_secs\": {:.3},\n",
            "  \"join_p50_ms\": {:.3},\n",
            "  \"join_p95_ms\": {:.3},\n",
            "  \"chunks_received\": {},\n",
            "  \"rx_packets_per_sec\": {:.2},\n",
            "  \"tx_packets_per_sec\": {:.2},\n",
            "  \"rx_packets\": {},\n",
            "  \"tx_packets\": {},\n",
            "  \"udp_datagrams_rx\": {},\n",
            "  \"data_datagrams_rx\": {},\n",
            "  \"app_frames_rx\": {},\n",
            "  \"avg_frames_per_datagram\": {:.3},\n",
            "  \"rx_bytes\": {},\n",
            "  \"tx_bytes\": {},\n",
            "  \"disconnects\": {},\n",
            "  \"timeouts\": {},\n",
            "  \"errors\": {}\n",
            "}}\n"
        ),
        report.target,
        report.requested_clients,
        report.admitted,
        report.chunk_burst,
        report.duration_secs,
        report.join_p50_ms,
        report.join_p95_ms,
        report.chunks_received,
        report.rx_packets_per_sec,
        report.tx_packets_per_sec,
        report.rx_packets,
        report.tx_packets,
        report.udp_datagrams_rx,
        report.data_datagrams_rx,
        report.app_frames_rx,
        report.avg_frames_per_datagram,
        report.rx_bytes,
        report.tx_bytes,
        report.disconnects,
        report.timeouts,
        report.errors,
    )
}

#[derive(Debug, Default)]
struct ClientOutcome {
    join_ms: Option<f64>,
    chunks_received: u64,
    disconnects: u64,
    timeouts: u64,
    errors: u64,
    rx_packets: u64,
    tx_packets: u64,
    udp_datagrams_rx: u64,
    data_datagrams_rx: u64,
    app_frames_rx: u64,
    rx_bytes: u64,
    tx_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientPhase {
    WaitReply1,
    WaitReply2,
    WaitAccepted,
    WaitRakVoice,
    WaitBootstrapSection(u8),
    WaitProfile0,
    WaitProfile1,
    WaitLoginQueue,
    WaitCreatePlayer,
    WaitLoginQueueDone,
    WaitConnectedPlayer,
    InWorld { until: Instant },
}

struct InFlightDatagram {
    wire: Bytes,
    last_sent: Instant,
    retries: u8,
}

#[derive(Debug, Default)]
struct WorldDataTracker {
    section: u8,
    received_offsets: HashSet<u32>,
    received_bytes: usize,
    total_size: Option<usize>,
    next_window_idx: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SectionProgress {
    InProgress,
    NeedWindowAck(u8),
    Complete,
}

impl WorldDataTracker {
    fn reset(&mut self, section: u8) {
        self.section = section;
        self.received_offsets.clear();
        self.received_bytes = 0;
        self.total_size = None;
        self.next_window_idx = 0;
    }

    fn ingest(&mut self, body: &[u8]) -> SectionProgress {
        let Some(&kind) = body.first() else {
            return SectionProgress::InProgress;
        };
        let Some(&section) = body.get(1) else {
            return SectionProgress::InProgress;
        };
        if section != self.section {
            return SectionProgress::InProgress;
        }
        match kind {
            2 => SectionProgress::Complete,
            3 => {
                let (Some(total), Some(offset), Some(len)) = (
                    read_u32_be(body, 2),
                    read_u32_be(body, 6),
                    read_u32_be(body, 10),
                ) else {
                    return SectionProgress::InProgress;
                };
                let total = total as usize;
                let len = len as usize;
                self.total_size = Some(total);
                if self.received_offsets.insert(offset) {
                    self.received_bytes = self.received_bytes.saturating_add(len);
                }
                if self.received_bytes >= total {
                    return SectionProgress::Complete;
                }
                let window_end = self
                    .next_window_idx
                    .saturating_add(1)
                    .saturating_mul(REQUEST_DATA_WINDOW_BYTES)
                    .min(total);
                if self.received_bytes >= window_end && window_end < total {
                    self.next_window_idx = self.next_window_idx.saturating_add(1);
                    return SectionProgress::NeedWindowAck(section);
                }
                SectionProgress::InProgress
            }
            _ => SectionProgress::InProgress,
        }
    }
}

#[derive(Debug, Default)]
struct ChunkAssembly {
    total_parts: u32,
    received_parts: HashSet<u32>,
    completed: bool,
}

struct BenchClient {
    index: usize,
    username: String,
    client_guid: u64,
    socket: UdpSocket,
    target: SocketAddr,
    decoder: PassiveRakNetDecoder,
    mtu: u16,
    next_dg_seq: U24,
    next_reliable: U24,
    next_order: [U24; 32],
    next_split_id: u16,
    in_flight: HashMap<U24, InFlightDatagram>,
    pending_acks: Vec<U24>,
    seen_reliable: HashSet<U24>,
    phase: ClientPhase,
    saved_player: bool,
    bootstrap: WorldDataTracker,
    spawn_x: f32,
    spawn_y: f32,
    move_step: u32,
    chunks: BTreeMap<i32, ChunkAssembly>,
    outcome: ClientOutcome,
    join_started: Instant,
    last_handshake_tx: Instant,
    stop: bool,
}

impl BenchClient {
    async fn bind(index: usize, target: SocketAddr) -> Result<Self, std::io::Error> {
        let bind_ip = match target.ip() {
            IpAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
        };
        let socket = UdpSocket::bind(SocketAddr::new(bind_ip, 0)).await?;
        let local_port = socket.local_addr().map_or(0, |a| a.port());
        let client_guid = 0x4241_5249_0000_0000u64
            ^ ((index as u64).wrapping_add(1) << 16)
            ^ u64::from(local_port);
        let now = Instant::now();
        Ok(Self {
            index,
            username: format!("bot{:03}", index.saturating_add(1)),
            client_guid,
            socket,
            target,
            decoder: PassiveRakNetDecoder::new(RakNetConfig::default().max_split_packet_bytes),
            mtu: DEFAULT_MTU,
            next_dg_seq: U24::ZERO,
            next_reliable: U24::ZERO,
            next_order: [U24::ZERO; 32],
            next_split_id: 0,
            in_flight: HashMap::new(),
            pending_acks: Vec::new(),
            seen_reliable: HashSet::new(),
            phase: ClientPhase::WaitReply1,
            saved_player: false,
            bootstrap: WorldDataTracker::default(),
            spawn_x: MULDRAUGH_BENCH_SQUARE.x as f32 + 0.5,
            spawn_y: MULDRAUGH_BENCH_SQUARE.y as f32 + 0.5,
            move_step: 0,
            chunks: BTreeMap::new(),
            outcome: ClientOutcome::default(),
            join_started: now,
            last_handshake_tx: now,
            stop: false,
        })
    }

    async fn send_raw(&mut self, bytes: &[u8]) {
        match self.socket.send_to(bytes, self.target).await {
            Ok(sent) => {
                self.outcome.tx_packets = self.outcome.tx_packets.saturating_add(1);
                self.outcome.tx_bytes = self.outcome.tx_bytes.saturating_add(sent as u64);
            }
            Err(_) => {
                self.outcome.errors = self.outcome.errors.saturating_add(1);
            }
        }
    }

    async fn send_offline(&mut self, packet: OfflinePacket) {
        if let Ok(wire) = packet.encode() {
            self.last_handshake_tx = Instant::now();
            self.send_raw(&wire).await;
        } else {
            self.outcome.errors = self.outcome.errors.saturating_add(1);
        }
    }

    async fn send_reliable_frame(
        &mut self,
        channel: ChannelId,
        order_idx: U24,
        split: Option<SplitHeader>,
        payload: Bytes,
        now: Instant,
    ) {
        let seq = self.next_dg_seq;
        let rel = self.next_reliable;
        self.next_dg_seq = seq.next();
        self.next_reliable = rel.next();
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: seq,
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::ReliableOrdered,
                reliable_index: Some(rel),
                sequencing_index: None,
                ordering_index: Some(order_idx),
                ordering_channel: Some(channel),
                split,
                payload,
            }],
        };
        if let Ok(wire) = dg.encode() {
            self.send_raw(&wire).await;
            self.in_flight.insert(
                seq,
                InFlightDatagram {
                    wire,
                    last_sent: now,
                    retries: 0,
                },
            );
        } else {
            self.outcome.errors = self.outcome.errors.saturating_add(1);
        }
    }

    async fn send_reliable_ordered(&mut self, channel: ChannelId, payload: Bytes) {
        let max_chunk = usize::from(self.mtu).saturating_sub(75).max(256);
        let ch_idx = usize::from(channel.0);
        let Some(order_slot) = self.next_order.get_mut(ch_idx) else {
            self.outcome.errors = self.outcome.errors.saturating_add(1);
            return;
        };
        let order_idx = *order_slot;
        *order_slot = order_idx.next();

        let now = Instant::now();
        if payload.len() <= max_chunk {
            self.send_reliable_frame(channel, order_idx, None, payload, now)
                .await;
            return;
        }

        let parts: Vec<Bytes> = payload
            .chunks(max_chunk)
            .map(Bytes::copy_from_slice)
            .collect();
        let count = parts.len() as u32;
        let split_id = self.next_split_id;
        self.next_split_id = self.next_split_id.wrapping_add(1);

        for (part_idx, part) in parts.into_iter().enumerate() {
            let split = Some(SplitHeader {
                count,
                id: split_id,
                index: part_idx as u32,
            });
            self.send_reliable_frame(channel, order_idx, split, part, now)
                .await;
        }
    }

    async fn send_unreliable(&mut self, payload: Bytes) {
        let seq = self.next_dg_seq;
        self.next_dg_seq = seq.next();
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: seq,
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
        if let Ok(wire) = dg.encode() {
            self.send_raw(&wire).await;
        }
    }

    async fn flush_acks(&mut self) {
        if self.pending_acks.is_empty() {
            return;
        }
        let seqs = std::mem::take(&mut self.pending_acks);
        let ranges = coalesce_sequences(&seqs);
        for chunk in ranges.chunks(128) {
            if let Ok(ack) = encode_ack(chunk) {
                self.send_raw(&ack).await;
            }
        }
    }

    async fn poll_timers(&mut self, now: Instant) {
        self.flush_acks().await;

        if matches!(
            self.phase,
            ClientPhase::WaitReply1 | ClientPhase::WaitReply2
        ) && now.saturating_duration_since(self.last_handshake_tx) >= HANDSHAKE_RETRY_INTERVAL
        {
            match self.phase {
                ClientPhase::WaitReply1 => {
                    self.send_offline(OfflinePacket::OpenConnectionRequest1(
                        OpenConnectionRequest1 {
                            protocol_version: DEFAULT_PROTOCOL_VERSION,
                            mtu_size: DEFAULT_MTU,
                        },
                    ))
                    .await;
                }
                ClientPhase::WaitReply2 => {
                    self.send_offline(OfflinePacket::OpenConnectionRequest2(
                        OpenConnectionRequest2 {
                            server_address: self.target,
                            mtu_size: self.mtu,
                            client_guid: self.client_guid,
                        },
                    ))
                    .await;
                }
                _ => {}
            }
        }

        let mut to_resend = Vec::new();
        let mut exhausted = false;
        for entry in self.in_flight.values_mut() {
            if now.saturating_duration_since(entry.last_sent) >= RTO_INTERVAL {
                if entry.retries >= MAX_RTO_RETRIES {
                    exhausted = true;
                    break;
                }
                entry.retries = entry.retries.saturating_add(1);
                entry.last_sent = now;
                to_resend.push(entry.wire.clone());
            }
        }
        if exhausted {
            self.outcome.timeouts = self.outcome.timeouts.saturating_add(1);
            self.stop = true;
            return;
        }
        for wire in to_resend {
            self.send_raw(&wire).await;
        }
    }

    async fn handle_datagram(&mut self, raw: &[u8], config: &BenchConfig) {
        self.outcome.rx_packets = self.outcome.rx_packets.saturating_add(1);
        self.outcome.udp_datagrams_rx = self.outcome.udp_datagrams_rx.saturating_add(1);
        self.outcome.rx_bytes = self.outcome.rx_bytes.saturating_add(raw.len() as u64);

        if raw.first().copied() == Some(ID_NO_FREE_INCOMING_CONNECTIONS) {
            self.outcome.disconnects = self.outcome.disconnects.saturating_add(1);
            self.stop = true;
            return;
        }

        let Ok(decoded) = self.decoder.decode(raw) else {
            self.outcome.errors = self.outcome.errors.saturating_add(1);
            return;
        };

        match decoded {
            DecodedDatagram::Ack { ranges, .. } => {
                self.in_flight
                    .retain(|seq, _| !ranges.iter().any(|range| range.contains(*seq)));
            }
            DecodedDatagram::Nack { ranges, .. } => {
                let mut resend = Vec::new();
                let now = Instant::now();
                for (seq, entry) in &mut self.in_flight {
                    if ranges.iter().any(|range| range.contains(*seq))
                        && entry.retries < MAX_RTO_RETRIES
                    {
                        entry.retries = entry.retries.saturating_add(1);
                        entry.last_sent = now;
                        resend.push(entry.wire.clone());
                    }
                }
                for wire in resend {
                    self.send_raw(&wire).await;
                }
            }
            DecodedDatagram::Offline(offline) => {
                self.handle_offline(offline).await;
            }
            DecodedDatagram::Data {
                sequence,
                raw_frame_count,
                frames,
                ..
            } => {
                self.outcome.data_datagrams_rx = self.outcome.data_datagrams_rx.saturating_add(1);
                self.outcome.app_frames_rx = self
                    .outcome
                    .app_frames_rx
                    .saturating_add(raw_frame_count as u64);
                self.pending_acks.push(sequence);
                if self.pending_acks.len() >= ACK_FLUSH_THRESHOLD {
                    self.flush_acks().await;
                }
                for frame in frames {
                    if let Some(rel_idx) = frame.reliable_index
                        && !self.seen_reliable.insert(rel_idx)
                    {
                        continue;
                    }
                    match frame.message {
                        DecodedMessage::Control(ctrl) => self.handle_control(ctrl).await,
                        DecodedMessage::Application(payload) => {
                            self.handle_application(&payload, config).await;
                        }
                    }
                    if self.stop {
                        break;
                    }
                }
            }
            DecodedDatagram::Unknown { .. } => {}
        }
    }

    async fn handle_offline(&mut self, offline: OfflinePacket) {
        match (self.phase, offline) {
            (ClientPhase::WaitReply1, OfflinePacket::OpenConnectionReply1(reply)) => {
                self.mtu = reply.mtu_size;
                self.phase = ClientPhase::WaitReply2;
                self.send_offline(OfflinePacket::OpenConnectionRequest2(
                    OpenConnectionRequest2 {
                        server_address: self.target,
                        mtu_size: self.mtu,
                        client_guid: self.client_guid,
                    },
                ))
                .await;
            }
            (ClientPhase::WaitReply2, OfflinePacket::OpenConnectionReply2(reply)) => {
                self.mtu = reply.mtu_size;
                self.phase = ClientPhase::WaitAccepted;
                if let Ok(req) = (ConnectedControlPacket::ConnectionRequest {
                    client_guid: self.client_guid,
                    request_time: 1_000,
                    use_security: false,
                })
                .encode()
                {
                    self.send_reliable_ordered(ChannelId(0), req).await;
                }
            }
            (_, OfflinePacket::IncompatibleProtocolVersion(_)) => {
                self.outcome.errors = self.outcome.errors.saturating_add(1);
                self.stop = true;
            }
            _ => {}
        }
    }

    async fn handle_control(&mut self, ctrl: ConnectedControlPacket) {
        match ctrl {
            ConnectedControlPacket::ConnectionRequestAccepted {
                request_time,
                reply_time,
                ..
            } if self.phase == ClientPhase::WaitAccepted => {
                if let Ok(incoming) = (ConnectedControlPacket::NewIncomingConnection {
                    server_address: self.target,
                    internal_addresses: default_internal_addresses(),
                    request_time,
                    reply_time,
                })
                .encode()
                {
                    self.send_reliable_ordered(ChannelId(0), incoming).await;
                }
                self.send_reliable_ordered(
                    ChannelId(0),
                    Bytes::from_static(&[ZNET_RAKVOICE_OPEN, 0, 0, 0, 0]),
                )
                .await;
                self.phase = ClientPhase::WaitRakVoice;
            }
            ConnectedControlPacket::ConnectedPing { ping_time } => {
                if let Ok(pong) = (ConnectedControlPacket::ConnectedPong {
                    ping_time,
                    pong_time: ping_time.saturating_add(1),
                })
                .encode()
                {
                    self.send_unreliable(pong).await;
                }
            }
            ConnectedControlPacket::DisconnectionNotification => {
                self.outcome.disconnects = self.outcome.disconnects.saturating_add(1);
                self.stop = true;
            }
            _ => {}
        }
    }

    async fn handle_application(&mut self, payload: &[u8], config: &BenchConfig) {
        if self.phase == ClientPhase::WaitRakVoice
            && payload.first().copied() == Some(ZNET_RAKVOICE_CONFIG)
        {
            self.bootstrap.reset(0);
            self.phase = ClientPhase::WaitBootstrapSection(0);
            let login = encode_login_request(&self.username);
            self.send_reliable_ordered(ChannelId(0), login).await;
            return;
        }

        let [ID_USER_PACKET_ENUM, hi, lo, body @ ..] = payload else {
            return;
        };
        let packet_id = u16::from_be_bytes([*hi, *lo]);

        if packet_id == PZ_ACCESS_DENIED || packet_id == PZ_KICKED {
            self.outcome.disconnects = self.outcome.disconnects.saturating_add(1);
            self.stop = true;
            return;
        }

        if packet_id == PZ_SENT_CHUNK {
            self.record_sent_chunk(body);
            return;
        }

        match (self.phase, packet_id) {
            (ClientPhase::WaitBootstrapSection(sec), PZ_REQUEST_DATA) => {
                match self.bootstrap.ingest(body) {
                    SectionProgress::InProgress => {}
                    SectionProgress::NeedWindowAck(section) => {
                        self.send_reliable_ordered(
                            ChannelId(0),
                            Bytes::from(vec![ID_USER_PACKET_ENUM, 0x00, 0x2B, 0x04, section]),
                        )
                        .await;
                    }
                    SectionProgress::Complete => {
                        if sec == 0 {
                            self.send_reliable_ordered(
                                ChannelId(0),
                                Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x2B, 0x03, 0x00]),
                            )
                            .await;
                            self.send_reliable_ordered(
                                ChannelId(0),
                                Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x04, 0x00]),
                            )
                            .await;
                            self.phase = ClientPhase::WaitProfile0;
                        } else if sec < 5 {
                            let next = sec + 1;
                            self.bootstrap.reset(next);
                            self.phase = ClientPhase::WaitBootstrapSection(next);
                            self.send_reliable_ordered(
                                ChannelId(0),
                                Bytes::from(vec![ID_USER_PACKET_ENUM, 0x00, 0x2B, 0x01, next]),
                            )
                            .await;
                        } else if self.saved_player {
                            self.phase = ClientPhase::WaitLoginQueueDone;
                            self.send_reliable_ordered(ChannelId(0), encode_login_queue_done())
                                .await;
                        } else {
                            self.phase = ClientPhase::WaitCreatePlayer;
                            let create = encode_create_player(&self.username);
                            self.send_reliable_ordered(ChannelId(0), create).await;
                        }
                    }
                }
            }
            (ClientPhase::WaitProfile0, PZ_LOAD_PLAYER_PROFILE) => {
                if body.first().copied() == Some(1) {
                    self.saved_player = true;
                    self.phase = ClientPhase::WaitProfile1;
                    self.send_reliable_ordered(
                        ChannelId(0),
                        Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x04, 0x01]),
                    )
                    .await;
                } else {
                    self.phase = ClientPhase::WaitLoginQueue;
                    self.send_reliable_ordered(
                        ChannelId(0),
                        Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x02]),
                    )
                    .await;
                }
            }
            (ClientPhase::WaitProfile1, PZ_LOAD_PLAYER_PROFILE) => {
                self.phase = ClientPhase::WaitLoginQueue;
                self.send_reliable_ordered(
                    ChannelId(0),
                    Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x02]),
                )
                .await;
            }
            (ClientPhase::WaitLoginQueue, PZ_LOGIN_QUEUE_REQUEST) => {
                self.bootstrap.reset(1);
                self.phase = ClientPhase::WaitBootstrapSection(1);
                self.send_reliable_ordered(
                    ChannelId(0),
                    Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x2B, 0x01, 0x01]),
                )
                .await;
            }
            (ClientPhase::WaitCreatePlayer, PZ_CREATE_PLAYER) => {
                if let (Some(x), Some(y)) = (read_f32_be(body, 11), read_f32_be(body, 15))
                    && x.is_finite()
                    && y.is_finite()
                {
                    self.spawn_x = x;
                    self.spawn_y = y;
                }
                self.phase = ClientPhase::WaitLoginQueueDone;
                self.send_reliable_ordered(ChannelId(0), encode_login_queue_done())
                    .await;
            }
            (ClientPhase::WaitLoginQueueDone, PZ_LOGIN_QUEUE_DONE) => {
                self.phase = ClientPhase::WaitConnectedPlayer;
                let mut connect = Vec::with_capacity(5);
                push_pz_header(&mut connect, PZ_PLAYER_CONNECT);
                connect.push(0x00);
                connect.push(CHUNK_BURST_WIDTH as u8);
                self.send_reliable_ordered(ChannelId(0), Bytes::from(connect))
                    .await;
            }
            (ClientPhase::WaitConnectedPlayer, PZ_CONNECTED_PLAYER)
                if body.get(..3) == Some(&[0xFF, 0xFF, 0x00]) =>
            {
                let join_ms = self.join_started.elapsed().as_secs_f64() * 1_000.0;
                self.outcome.join_ms = Some(join_ms);
                self.phase = ClientPhase::InWorld {
                    until: Instant::now() + config.duration,
                };
                if config.chunk_burst {
                    let burst = encode_chunk_burst(MULDRAUGH_BENCH_SQUARE);
                    self.send_reliable_ordered(ChannelId(0), burst).await;
                }
            }
            _ => {}
        }
    }

    fn record_sent_chunk(&mut self, body: &[u8]) {
        let (Some(req_id), Some(total_parts), Some(part_idx)) = (
            read_i32_be(body, 0),
            read_u32_be(body, 4),
            read_u32_be(body, 8),
        ) else {
            return;
        };
        if total_parts == 0 || part_idx >= total_parts {
            return;
        }
        let entry = self.chunks.entry(req_id).or_default();
        if entry.completed {
            return;
        }
        entry.total_parts = total_parts;
        entry.received_parts.insert(part_idx);
        if entry.received_parts.len() >= total_parts as usize {
            entry.completed = true;
            self.outcome.chunks_received = self.outcome.chunks_received.saturating_add(1);
        }
    }

    async fn send_movement_step(&mut self) {
        self.move_step = self.move_step.wrapping_add(1);
        let phase_offset = (self.index as f32) * 0.17;
        let angle = (self.move_step as f32) * 0.25 + phase_offset;
        let x = self.spawn_x + 1.5 * angle.cos();
        let y = self.spawn_y + 1.5 * angle.sin();
        let pkt = encode_movement_reliable(x, y, 0.0, angle);
        self.send_reliable_ordered(ChannelId(5), pkt).await;
    }

    async fn send_disconnect(&mut self) {
        self.flush_acks().await;
        if let Ok(disc) = ConnectedControlPacket::DisconnectionNotification.encode() {
            self.send_reliable_ordered(ChannelId(0), disc).await;
        }
    }

    async fn run(mut self, config: BenchConfig) -> ClientOutcome {
        self.send_offline(OfflinePacket::OpenConnectionRequest1(
            OpenConnectionRequest1 {
                protocol_version: DEFAULT_PROTOCOL_VERSION,
                mtu_size: DEFAULT_MTU,
            },
        ))
        .await;

        let mut ack_tick = tokio::time::interval(ACK_FLUSH_INTERVAL);
        ack_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

        let mut move_tick =
            tokio::time::interval(Duration::from_millis(1_000 / u64::from(DEFAULT_MOVE_HZ)));
        move_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

        let mut buf = vec![0u8; 4096];
        let join_deadline = self.join_started + JOIN_TIMEOUT;

        while !self.stop {
            let now = Instant::now();
            match self.phase {
                ClientPhase::InWorld { until } if now >= until => {
                    self.send_disconnect().await;
                    break;
                }
                ClientPhase::InWorld { .. } => {}
                _ if now >= join_deadline => {
                    self.outcome.timeouts = self.outcome.timeouts.saturating_add(1);
                    break;
                }
                _ => {}
            }

            tokio::select! {
                recv = self.socket.recv_from(&mut buf) => {
                    match recv {
                        Ok((len, src)) if src == self.target => {
                            if let Some(slice) = buf.get(..len) {
                                self.handle_datagram(slice, &config).await;
                            }
                        }
                        Ok(_) => {}
                        Err(err) if matches!(
                            err.kind(),
                            ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused
                        ) => {}
                        Err(_) => {
                            self.outcome.errors = self.outcome.errors.saturating_add(1);
                        }
                    }
                }
                _ = ack_tick.tick() => {
                    self.poll_timers(Instant::now()).await;
                }
                _ = move_tick.tick() => {
                    if matches!(self.phase, ClientPhase::InWorld { .. }) {
                        self.send_movement_step().await;
                    }
                }
            }
        }

        self.outcome
    }
}

async fn run_single_client(index: usize, config: BenchConfig) -> ClientOutcome {
    match BenchClient::bind(index, config.target).await {
        Ok(client) => client.run(config).await,
        Err(_) => ClientOutcome {
            errors: 1,
            ..ClientOutcome::default()
        },
    }
}

fn percentile_ms(sorted: &[f64], pct: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = sorted.len().saturating_mul(pct).div_ceil(100);
    let idx = rank.saturating_sub(1).min(sorted.len().saturating_sub(1));
    sorted.get(idx).copied().unwrap_or(0.0)
}

fn push_pz_header(buf: &mut Vec<u8>, packet_id: u16) {
    buf.push(ID_USER_PACKET_ENUM);
    buf.extend_from_slice(&packet_id.to_be_bytes());
}

fn push_pz_string(buf: &mut Vec<u8>, text: &str) {
    let bytes = text.as_bytes();
    let len = u16::try_from(bytes.len()).unwrap_or(u16::MAX);
    buf.extend_from_slice(&len.to_be_bytes());
    if let Some(slice) = bytes.get(..usize::from(len)) {
        buf.extend_from_slice(slice);
    }
}

fn encode_login_request(username: &str) -> Bytes {
    let mut buf = Vec::with_capacity(64);
    push_pz_header(&mut buf, PZ_LOGIN);
    push_pz_string(&mut buf, username);
    push_pz_string(&mut buf, "bench_password");
    push_pz_string(&mut buf, "42.23.0");
    buf.extend_from_slice(&1i32.to_be_bytes());
    Bytes::from(buf)
}

fn encode_login_queue_done() -> Bytes {
    let mut buf = Vec::with_capacity(11);
    push_pz_header(&mut buf, PZ_LOGIN_QUEUE_DONE);
    buf.extend_from_slice(&50i64.to_be_bytes());
    Bytes::from(buf)
}

fn encode_create_player(username: &str) -> Bytes {
    let mut buf = Vec::with_capacity(256);
    push_pz_header(&mut buf, PZ_CREATE_PLAYER);
    buf.push(0); // slot 0
    push_pz_string(&mut buf, "Muldraugh, KY");
    buf.extend_from_slice(&1i32.to_be_bytes()); // descriptor id
    for field in [username, "Bench", "Kate"] {
        push_pz_string(&mut buf, field);
    }
    buf.extend_from_slice(&1i32.to_be_bytes()); // gender
    push_pz_string(&mut buf, "base:unemployed");
    buf.extend_from_slice(&0i32.to_be_bytes()); // perks count
    buf.extend_from_slice(&0i32.to_be_bytes()); // traits count
    push_pz_string(&mut buf, "VoiceFemale");
    buf.extend_from_slice(&0.0f32.to_be_bytes()); // voice pitch
    buf.extend_from_slice(&0i32.to_be_bytes()); // voice type
    buf.extend_from_slice(&2i16.to_be_bytes()); // 2 vanilla worn items
    for (slot, item, texture) in [
        ("base:belt", "Belt2", "Item_Belt"),
        ("base:pants", "Trousers_Denim", "Item_TrousersDenimBlue"),
    ] {
        for field in [slot, item, texture] {
            push_pz_string(&mut buf, field);
        }
        for _ in 0..4 {
            buf.extend_from_slice(&1.0f32.to_be_bytes());
        }
        buf.extend_from_slice(&0i32.to_be_bytes());
        buf.extend_from_slice(&(-1i32).to_be_bytes());
        for _ in 0..4 {
            buf.extend_from_slice(&1.0f32.to_be_bytes());
        }
    }
    buf.extend_from_slice(&[0u8; 11]); // minimal HumanVisual
    buf.extend_from_slice(&0i16.to_be_bytes()); // trailer
    Bytes::from(buf)
}

fn encode_chunk_burst(center_square: SquareCoord) -> Bytes {
    let center = center_square.chunk_coord();
    let radius = CHUNK_BURST_WIDTH / 2;
    let total = CHUNK_BURST_WIDTH * CHUNK_BURST_WIDTH;
    let mut buf = Vec::with_capacity(7 + (total as usize) * 20);
    push_pz_header(&mut buf, PZ_REQUEST_ZIP_LIST);
    buf.extend_from_slice(&(total as u32).to_be_bytes());
    for i in 0..total {
        let cx = center.x - radius + (i % CHUNK_BURST_WIDTH);
        let cy = center.y - radius + (i / CHUNK_BURST_WIDTH);
        buf.extend_from_slice(&i.to_be_bytes());
        buf.extend_from_slice(&cx.to_be_bytes());
        buf.extend_from_slice(&cy.to_be_bytes());
        buf.extend_from_slice(&0i64.to_be_bytes());
    }
    Bytes::from(buf)
}

fn encode_movement_reliable(x: f32, y: f32, z: f32, dir: f32) -> Bytes {
    let mut buf = Vec::with_capacity(37);
    push_pz_header(&mut buf, PZ_PLAYER_UPDATE_RELIABLE);
    buf.extend_from_slice(&0i16.to_be_bytes()); // local player slot
    buf.push(0); // prediction_type = 0
    buf.extend_from_slice(&x.to_be_bytes());
    buf.extend_from_slice(&y.to_be_bytes());
    buf.extend_from_slice(&z.to_be_bytes());
    buf.extend_from_slice(&dir.to_be_bytes());
    buf.extend_from_slice(&dir.to_be_bytes());
    buf.extend_from_slice(&1.0f32.to_be_bytes());
    buf.push(0); // distance
    buf.extend_from_slice(&0x4000u16.to_be_bytes()); // state_flags
    buf.push(0); // variables count
    buf.push(0); // disconnected = false
    buf.extend_from_slice(&(-1i16).to_be_bytes()); // hit_vehicle_id
    Bytes::from(buf)
}

fn read_be_4(bytes: &[u8], offset: usize) -> Option<[u8; 4]> {
    let end = offset.checked_add(4)?;
    bytes.get(offset..end)?.try_into().ok()
}

fn read_u32_be(bytes: &[u8], offset: usize) -> Option<u32> {
    read_be_4(bytes, offset).map(u32::from_be_bytes)
}

fn read_i32_be(bytes: &[u8], offset: usize) -> Option<i32> {
    read_be_4(bytes, offset).map(i32::from_be_bytes)
}

fn read_f32_be(bytes: &[u8], offset: usize) -> Option<f32> {
    read_be_4(bytes, offset).map(f32::from_be_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_169_chunk_burst_around_muldraugh_spawn() {
        let burst = encode_chunk_burst(MULDRAUGH_BENCH_SQUARE);
        assert_eq!(&burst[..3], &[ID_USER_PACKET_ENUM, 0x00, 0x29]);
        assert_eq!(read_u32_be(&burst, 3), Some(169));
        assert_eq!(burst.len(), 7 + 169 * 20);
        let center = MULDRAUGH_BENCH_SQUARE.chunk_coord();
        assert_eq!(read_i32_be(&burst, 7), Some(0));
        assert_eq!(read_i32_be(&burst, 11), Some(center.x - 6));
        assert_eq!(read_i32_be(&burst, 15), Some(center.y - 6));
    }

    #[test]
    fn world_data_tracker_emits_window_ack_across_200k_boundary() {
        let mut tracker = WorldDataTracker::default();
        tracker.reset(0);
        let total = 250_000u32;
        let mut got_window_ack = false;
        let mut offset = 0u32;
        while offset < total {
            let len = 1024u32.min(total - offset);
            let mut body = vec![3u8, 0u8];
            body.extend_from_slice(&total.to_be_bytes());
            body.extend_from_slice(&offset.to_be_bytes());
            body.extend_from_slice(&len.to_be_bytes());
            match tracker.ingest(&body) {
                SectionProgress::NeedWindowAck(0) => got_window_ack = true,
                SectionProgress::Complete => {
                    assert_eq!(offset + len, total);
                }
                SectionProgress::InProgress => {}
                other => panic!("unexpected progress: {other:?}"),
            }
            offset += len;
        }
        assert!(got_window_ack);
    }

    #[test]
    fn movement_and_percentile_and_formatters_work() {
        let pkt = encode_movement_reliable(10695.5, 9383.5, 0.0, 1.0);
        assert_eq!(pkt.len(), 37);
        assert_eq!(&pkt[..3], &[ID_USER_PACKET_ENUM, 0x00, 0x0D]);

        assert_eq!(percentile_ms(&[], 50), 0.0);
        assert_eq!(percentile_ms(&[10.0, 20.0, 30.0, 40.0], 50), 20.0);
        assert_eq!(percentile_ms(&[10.0, 20.0, 30.0, 40.0], 95), 40.0);

        let report = BenchReport {
            target: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 16261),
            requested_clients: 2,
            duration_secs: 15.0,
            chunk_burst: true,
            admitted: 2,
            join_p50_ms: 12.5,
            join_p95_ms: 18.0,
            chunks_received: 338,
            rx_packets_per_sec: 120.0,
            tx_packets_per_sec: 40.0,
            disconnects: 0,
            timeouts: 0,
            errors: 0,
            rx_packets: 1800,
            tx_packets: 600,
            udp_datagrams_rx: 1800,
            data_datagrams_rx: 1200,
            app_frames_rx: 3600,
            avg_frames_per_datagram: 3.0,
            rx_bytes: 500_000,
            tx_bytes: 50_000,
        };
        let json = format_bench_json(&report);
        assert!(json.contains("\"admitted\": 2"));
        assert!(json.contains("\"chunks_received\": 338"));
        assert!(json.contains("\"udp_datagrams_rx\": 1800"));
        assert!(json.contains("\"data_datagrams_rx\": 1200"));
        assert!(json.contains("\"app_frames_rx\": 3600"));
        assert!(json.contains("\"avg_frames_per_datagram\": 3.000"));
        let text = format_bench_text(&report);
        assert!(text.contains("join_p50_ms"));
        assert!(text.contains("rx_packets_per_sec"));
        assert!(text.contains("udp_datagrams_rx"));
        assert!(text.contains("app_frames_rx"));
        assert!(text.contains("avg_frames_per_dg"));
    }
}
