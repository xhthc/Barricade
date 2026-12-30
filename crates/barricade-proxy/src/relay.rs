//! Transparent zero-interference UDP relay with streaming `.barricadecap` recording.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use barricade_core::{BuildVersion, PacketDirection};
use barricade_raknet::RakNetConfig;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tracing::{debug, info, trace, warn};

use crate::capture::{
    BARRICADECAP_VERSION, CaptureHeader, CaptureRecord, CaptureWriter, MAX_CAPTURE_DATAGRAM_BYTES,
    PortTag, ProxyError,
};
use crate::live::LiveMonitor;

const RECORD_CHANNEL_CAPACITY: usize = 8192;
const LIVE_CHANNEL_CAPACITY: usize = 4096;
const FLUSH_INTERVAL: Duration = Duration::from_millis(250);
const CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_ACTIVE_CLIENTS_PER_PORT: usize = 256;

/// Configuration for `barricade-proxy run`.
#[derive(Debug, Clone)]
pub struct RelayConfig {
    pub listen: SocketAddr,
    pub upstream: SocketAddr,
    pub aux_listen: Option<SocketAddr>,
    pub aux_upstream: Option<SocketAddr>,
    pub capture_dir: PathBuf,
    pub name: String,
    /// When `true`, passively decodes forwarded packets off the UDP hot path and prints concise
    /// milestone lines to stdout without delaying or mutating relayed datagrams.
    pub live: bool,
}

/// Summary reported after the relay stops and the capture file is flushed and synced.
#[derive(Debug, Clone)]
pub struct RelaySummary {
    pub capture_path: PathBuf,
    pub duration: Duration,
    pub c2s_datagrams: u64,
    pub s2c_datagrams: u64,
    pub c2s_bytes: u64,
    pub s2c_bytes: u64,
    pub dropped_records: u64,
}

impl RelaySummary {
    #[must_use]
    pub const fn total_bytes(&self) -> u64 {
        self.c2s_bytes.saturating_add(self.s2c_bytes)
    }
}

/// Handle used to trigger a graceful shutdown of a running relay.
#[derive(Clone)]
pub struct RelayShutdown {
    tx: watch::Sender<bool>,
}

impl RelayShutdown {
    pub fn shutdown(&self) {
        let _ = self.tx.send(true);
    }
}

/// Active relay tasks bound to primary (and optional auxiliary) UDP sockets.
pub struct RunningRelay {
    primary_listen_addr: SocketAddr,
    aux_listen_addr: Option<SocketAddr>,
    capture_path: PathBuf,
    started_at: Instant,
    stats: Arc<RelayCounters>,
    port_tasks: Vec<JoinHandle<()>>,
    writer_task: JoinHandle<Result<(), ProxyError>>,
    live_task: Option<JoinHandle<()>>,
}

impl RunningRelay {
    #[must_use]
    pub const fn primary_listen_addr(&self) -> SocketAddr {
        self.primary_listen_addr
    }

    #[must_use]
    pub const fn aux_listen_addr(&self) -> Option<SocketAddr> {
        self.aux_listen_addr
    }

    #[must_use]
    pub fn capture_path(&self) -> &Path {
        &self.capture_path
    }

    /// Waits for all relay tasks to stop and guarantees the capture file is flushed and synced.
    pub async fn finish(self) -> Result<RelaySummary, ProxyError> {
        for task in self.port_tasks {
            if let Err(err) = task.await {
                warn!(error = %err, "port relay task exited abnormally");
            }
        }
        match self.writer_task.await {
            Ok(writer_res) => writer_res?,
            Err(join_err) => {
                return Err(ProxyError::Io(std::io::Error::other(join_err)));
            }
        }
        if let Some(live_task) = self.live_task
            && let Err(err) = live_task.await
        {
            warn!(error = %err, "live monitor task exited abnormally");
        }

        let summary = RelaySummary {
            capture_path: self.capture_path,
            duration: self.started_at.elapsed(),
            c2s_datagrams: self.stats.c2s_datagrams.load(Ordering::Relaxed),
            s2c_datagrams: self.stats.s2c_datagrams.load(Ordering::Relaxed),
            c2s_bytes: self.stats.c2s_bytes.load(Ordering::Relaxed),
            s2c_bytes: self.stats.s2c_bytes.load(Ordering::Relaxed),
            dropped_records: self.stats.dropped_records.load(Ordering::Relaxed),
        };
        Ok(summary)
    }
}

#[derive(Default)]
struct RelayCounters {
    c2s_datagrams: AtomicU64,
    s2c_datagrams: AtomicU64,
    c2s_bytes: AtomicU64,
    s2c_bytes: AtomicU64,
    dropped_records: AtomicU64,
}

impl RelayCounters {
    fn record(&self, direction: PacketDirection, len: usize) {
        let len_u64 = len as u64;
        match direction {
            PacketDirection::ClientToServer => {
                self.c2s_datagrams.fetch_add(1, Ordering::Relaxed);
                self.c2s_bytes.fetch_add(len_u64, Ordering::Relaxed);
            }
            PacketDirection::ServerToClient => {
                self.s2c_datagrams.fetch_add(1, Ordering::Relaxed);
                self.s2c_bytes.fetch_add(len_u64, Ordering::Relaxed);
            }
        }
    }
}

/// Validates config, binds UDP sockets, opens the `.barricadecap` file, and starts forwarding.
pub async fn start_relay(config: RelayConfig) -> Result<(RunningRelay, RelayShutdown), ProxyError> {
    let aux_pair = match (config.aux_listen, config.aux_upstream) {
        (Some(listen), Some(upstream)) => Some((listen, upstream)),
        (Some(_), None) => {
            return Err(ProxyError::InvalidArgs(
                "--aux-upstream is required when --aux-listen is set".to_owned(),
            ));
        }
        (None, Some(_)) => {
            return Err(ProxyError::InvalidArgs(
                "--aux-listen is required when --aux-upstream is set".to_owned(),
            ));
        }
        (None, None) => None,
    };

    let primary_sock = Arc::new(UdpSocket::bind(config.listen).await?);
    let primary_listen_addr = primary_sock.local_addr()?;

    let aux_bound = match aux_pair {
        Some((aux_listen, aux_upstream)) => {
            let sock = Arc::new(UdpSocket::bind(aux_listen).await?);
            let local = sock.local_addr()?;
            Some((sock, local, aux_upstream))
        }
        None => None,
    };

    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let start_unix_secs = now_unix.as_secs();
    let start_unix_us = u64::try_from(now_unix.as_micros()).unwrap_or(u64::MAX);
    let started_at = Instant::now();

    let safe_label = sanitize_label(&config.name);
    let filename = format!("{start_unix_secs}_{safe_label}.barricadecap");
    let capture_path = config.capture_dir.join(filename);

    let header = CaptureHeader {
        format_version: BARRICADECAP_VERSION,
        target_build: BuildVersion::PZ_42_23,
        start_unix_us,
        primary_listen_port: primary_listen_addr.port(),
        primary_upstream_port: config.upstream.port(),
        aux_listen_port: aux_bound.as_ref().map_or(0, |(_, local, _)| local.port()),
        aux_upstream_port: aux_bound.as_ref().map_or(0, |(_, _, up)| up.port()),
    };

    let create_path = capture_path.clone();
    let writer = tokio::task::spawn_blocking(move || CaptureWriter::create(&create_path, &header))
        .await
        .map_err(|join_err| ProxyError::Io(std::io::Error::other(join_err)))??;

    let (record_tx, record_rx) = mpsc::channel::<CaptureRecord>(RECORD_CHANNEL_CAPACITY);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let stats = Arc::new(RelayCounters::default());

    let writer_task = tokio::task::spawn_blocking(move || run_capture_writer(writer, record_rx));

    let (live_tx, live_task) = if config.live {
        let (tx, rx) = mpsc::channel::<CaptureRecord>(LIVE_CHANNEL_CAPACITY);
        let task = tokio::spawn(run_live_monitor(rx));
        (Some(tx), Some(task))
    } else {
        (None, None)
    };

    let mut port_tasks = Vec::with_capacity(2);
    port_tasks.push(tokio::spawn(run_port_relay(PortRelayParams {
        port_tag: PortTag::Primary,
        listen_sock: primary_sock,
        upstream_addr: config.upstream,
        started_at,
        record_tx: record_tx.clone(),
        live_tx: live_tx.clone(),
        stats: Arc::clone(&stats),
        shutdown_rx: shutdown_rx.clone(),
    })));

    let aux_listen_addr = if let Some((aux_sock, local, aux_upstream)) = aux_bound {
        port_tasks.push(tokio::spawn(run_port_relay(PortRelayParams {
            port_tag: PortTag::Aux,
            listen_sock: aux_sock,
            upstream_addr: aux_upstream,
            started_at,
            record_tx: record_tx.clone(),
            live_tx: live_tx.clone(),
            stats: Arc::clone(&stats),
            shutdown_rx,
        })));
        Some(local)
    } else {
        None
    };

    // Drop the coordinator's sender clones so closing all port tasks cleanly closes the writer/live monitor.
    drop(record_tx);
    drop(live_tx);

    info!(
        primary_listen = %primary_listen_addr,
        primary_upstream = %config.upstream,
        aux_listen = ?aux_listen_addr,
        live = config.live,
        capture = %capture_path.display(),
        "barricade-proxy transparent UDP relay started"
    );

    Ok((
        RunningRelay {
            primary_listen_addr,
            aux_listen_addr,
            capture_path,
            started_at,
            stats,
            port_tasks,
            writer_task,
            live_task,
        },
        RelayShutdown { tx: shutdown_tx },
    ))
}

struct PortRelayParams {
    port_tag: PortTag,
    listen_sock: Arc<UdpSocket>,
    upstream_addr: SocketAddr,
    started_at: Instant,
    record_tx: mpsc::Sender<CaptureRecord>,
    live_tx: Option<mpsc::Sender<CaptureRecord>>,
    stats: Arc<RelayCounters>,
    shutdown_rx: watch::Receiver<bool>,
}

struct ClientBinding {
    upstream_sock: Arc<UdpSocket>,
    last_active: Instant,
    stop_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
}

async fn run_port_relay(mut params: PortRelayParams) {
    let mut clients: HashMap<SocketAddr, ClientBinding> = HashMap::new();
    let mut buf = vec![0u8; MAX_CAPTURE_DATAGRAM_BYTES];
    let mut prune_tick = tokio::time::interval(Duration::from_secs(10));
    prune_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            biased;
            changed = params.shutdown_rx.changed() => {
                if changed.is_err() || *params.shutdown_rx.borrow() {
                    break;
                }
            }
            recv_res = params.listen_sock.recv_from(&mut buf) => {
                match recv_res {
                    Ok((len, client_addr)) => {
                        let now = Instant::now();
                        let Some(payload) = buf.get(..len) else {
                            continue;
                        };

                        if !clients.contains_key(&client_addr) {
                            if clients.len() >= MAX_ACTIVE_CLIENTS_PER_PORT {
                                prune_idle_clients(&mut clients, now);
                            }
                            if clients.len() >= MAX_ACTIVE_CLIENTS_PER_PORT {
                                warn!(%client_addr, "dropping datagram: active client map full");
                                continue;
                            }
                            match bind_client_upstream(
                                &params,
                                client_addr,
                                now,
                            ).await {
                                Ok(binding) => {
                                    debug!(%client_addr, upstream = %params.upstream_addr, port = params.port_tag.label(), "created ephemeral upstream socket");
                                    clients.insert(client_addr, binding);
                                }
                                Err(err) => {
                                    warn!(%client_addr, error = %err, "failed to bind ephemeral upstream socket");
                                    continue;
                                }
                            }
                        }

                        if let Some(binding) = clients.get_mut(&client_addr) {
                            binding.last_active = now;
                            if let Err(err) = binding.upstream_sock.send(payload).await {
                                trace!(%client_addr, error = %err, "upstream send error");
                            }
                        }

                        params.stats.record(PacketDirection::ClientToServer, len);
                        enqueue_record(
                            &params.record_tx,
                            params.live_tx.as_ref(),
                            &params.stats,
                            params.started_at,
                            params.port_tag,
                            PacketDirection::ClientToServer,
                            payload,
                        );
                    }
                    Err(err) => {
                        if err.kind() != ErrorKind::ConnectionReset {
                            warn!(error = %err, port = params.port_tag.label(), "listen socket recv_from error");
                        }
                    }
                }
            }
            _ = prune_tick.tick() => {
                prune_idle_clients(&mut clients, Instant::now());
            }
        }
    }

    // Stop and join all per-client reverse tasks before returning so all senders drop cleanly.
    for (client_addr, binding) in clients {
        let _ = binding.stop_tx.send(true);
        if let Err(err) = binding.task.await {
            warn!(%client_addr, error = %err, "client reverse relay task exited abnormally");
        }
    }
}

async fn bind_client_upstream(
    params: &PortRelayParams,
    client_addr: SocketAddr,
    now: Instant,
) -> Result<ClientBinding, ProxyError> {
    let bind_addr: SocketAddr = match params.upstream_addr {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    };
    let upstream_sock = Arc::new(UdpSocket::bind(bind_addr).await?);
    upstream_sock.connect(params.upstream_addr).await?;

    let (stop_tx, mut stop_rx) = watch::channel(false);
    let mut global_shutdown = params.shutdown_rx.clone();
    let listen_sock = Arc::clone(&params.listen_sock);
    let rx_sock = Arc::clone(&upstream_sock);
    let record_tx = params.record_tx.clone();
    let live_tx = params.live_tx.clone();
    let stats = Arc::clone(&params.stats);
    let started_at = params.started_at;
    let port_tag = params.port_tag;

    let task = tokio::spawn(async move {
        let mut buf = vec![0u8; MAX_CAPTURE_DATAGRAM_BYTES];
        loop {
            tokio::select! {
                biased;
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                changed = global_shutdown.changed() => {
                    if changed.is_err() || *global_shutdown.borrow() {
                        break;
                    }
                }
                recv_res = rx_sock.recv(&mut buf) => {
                    match recv_res {
                        Ok(len) => {
                            let Some(payload) = buf.get(..len) else {
                                continue;
                            };
                            if let Err(err) = listen_sock.send_to(payload, client_addr).await {
                                trace!(%client_addr, error = %err, "client send_to error");
                            }
                            stats.record(PacketDirection::ServerToClient, len);
                            enqueue_record(
                                &record_tx,
                                live_tx.as_ref(),
                                &stats,
                                started_at,
                                port_tag,
                                PacketDirection::ServerToClient,
                                payload,
                            );
                        }
                        Err(err) => {
                            if err.kind() != ErrorKind::ConnectionReset {
                                trace!(%client_addr, error = %err, "upstream recv error");
                            }
                        }
                    }
                }
            }
        }
    });

    Ok(ClientBinding {
        upstream_sock,
        last_active: now,
        stop_tx,
        task,
    })
}

fn prune_idle_clients(clients: &mut HashMap<SocketAddr, ClientBinding>, now: Instant) {
    let stale: Vec<SocketAddr> = clients
        .iter()
        .filter(|(_, binding)| {
            now.saturating_duration_since(binding.last_active) >= CLIENT_IDLE_TIMEOUT
        })
        .map(|(&addr, _)| addr)
        .collect();
    for addr in stale {
        if let Some(binding) = clients.remove(&addr) {
            let _ = binding.stop_tx.send(true);
            binding.task.abort();
        }
    }
}

fn enqueue_record(
    tx: &mpsc::Sender<CaptureRecord>,
    live_tx: Option<&mpsc::Sender<CaptureRecord>>,
    stats: &RelayCounters,
    started_at: Instant,
    port_tag: PortTag,
    direction: PacketDirection,
    payload: &[u8],
) {
    let delta_us = u64::try_from(started_at.elapsed().as_micros()).unwrap_or(u64::MAX);
    let record = CaptureRecord {
        delta_us,
        port_tag,
        direction,
        payload: payload.to_vec(),
    };
    if let Some(live) = live_tx {
        let _ = live.try_send(record.clone());
    }
    if tx.try_send(record).is_err() {
        stats.dropped_records.fetch_add(1, Ordering::Relaxed);
    }
}

async fn run_live_monitor(mut rx: mpsc::Receiver<CaptureRecord>) {
    let mut monitor = LiveMonitor::new(RakNetConfig::default().max_split_packet_bytes);
    while let Some(record) = rx.recv().await {
        for line in monitor.process_record(&record) {
            println!("{line}");
        }
    }
}

fn run_capture_writer(
    mut writer: CaptureWriter,
    mut rx: mpsc::Receiver<CaptureRecord>,
) -> Result<(), ProxyError> {
    let mut last_flush = Instant::now();

    while let Some(record) = rx.blocking_recv() {
        writer.write_record(&record)?;
        let mut dirty = true;

        while let Ok(next_record) = rx.try_recv() {
            writer.write_record(&next_record)?;
            dirty = true;
            if last_flush.elapsed() >= FLUSH_INTERVAL {
                writer.flush()?;
                last_flush = Instant::now();
                dirty = false;
            }
        }

        if dirty {
            writer.flush()?;
            last_flush = Instant::now();
        }
    }

    writer.finish()
}

fn sanitize_label(label: &str) -> String {
    let cleaned: String = label
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "session".to_owned()
    } else {
        trimmed.chars().take(64).collect()
    }
}
