//! Headless RakNet 4 UDP load-benchmark driver (`barricade-proxy bench`).

mod client;
mod impairment;
mod telemetry;

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

use crate::capture::ProxyError;
use client::run_single_client;
use impairment::{MAX_WAN_JITTER_MS, MAX_WAN_LOSS_PCT};
pub use telemetry::{ProcessSample, SoakTelemetry};
use telemetry::{TelemetryAggregator, sample_server_process};

/// Configuration for `barricade-proxy bench`.
#[derive(Debug, Clone)]
pub struct BenchConfig {
    pub target: SocketAddr,
    pub clients: usize,
    pub duration: Duration,
    pub chunk_burst: bool,
    pub sample_interval_secs: u64,
    pub wan_loss_pct: f64,
    pub wan_jitter_ms: u64,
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
    pub wan_loss_pct: f64,
    pub wan_jitter_ms: u64,
    pub wan_dropped_tx: u64,
    pub wan_dropped_rx: u64,
    pub wan_delayed_tx: u64,
    pub wan_delayed_rx: u64,
    pub soak: Option<SoakTelemetry>,
}

/// Runs `config.clients` concurrent headless RakNet 4 clients against `config.target`.
///
/// # Errors
///
/// Returns [`ProxyError::InvalidArgs`] when client count, duration, or WAN impairment bounds are
/// outside valid ranges.
pub async fn run_bench(config: &BenchConfig) -> Result<BenchReport, ProxyError> {
    validate_config(config)?;

    let started = Instant::now();
    let (stop_tx, stop_rx) = watch::channel(false);
    let sampler_handle = if config.sample_interval_secs > 0 {
        let target = config.target;
        let interval_secs = config.sample_interval_secs;
        let mut initial_agg = TelemetryAggregator::new(interval_secs);
        if let Some(snap) = sample_server_process(target, None, 0.0).await {
            initial_agg.record(snap);
        }
        Some(tokio::spawn(run_sampler_loop(
            target,
            interval_secs,
            started,
            initial_agg,
            stop_rx,
        )))
    } else {
        None
    };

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
    let mut wan_dropped_tx = 0u64;
    let mut wan_dropped_rx = 0u64;
    let mut wan_delayed_tx = 0u64;
    let mut wan_delayed_rx = 0u64;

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
                wan_dropped_tx = wan_dropped_tx.saturating_add(outcome.wan_dropped_tx);
                wan_dropped_rx = wan_dropped_rx.saturating_add(outcome.wan_dropped_rx);
                wan_delayed_tx = wan_delayed_tx.saturating_add(outcome.wan_delayed_tx);
                wan_delayed_rx = wan_delayed_rx.saturating_add(outcome.wan_delayed_rx);
            }
            Err(_) => {
                errors = errors.saturating_add(1);
            }
        }
    }

    let _ = stop_tx.send(true);
    let soak = match sampler_handle {
        Some(handle) => handle.await.ok().flatten(),
        None => None,
    };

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
        wan_loss_pct: config.wan_loss_pct,
        wan_jitter_ms: config.wan_jitter_ms,
        wan_dropped_tx,
        wan_dropped_rx,
        wan_delayed_tx,
        wan_delayed_rx,
        soak,
    })
}

fn validate_config(config: &BenchConfig) -> Result<(), ProxyError> {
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
    if !config.wan_loss_pct.is_finite()
        || config.wan_loss_pct < 0.0
        || config.wan_loss_pct > MAX_WAN_LOSS_PCT
    {
        return Err(ProxyError::InvalidArgs(format!(
            "--wan-loss-pct must be within 0.0..={MAX_WAN_LOSS_PCT}"
        )));
    }
    if config.wan_jitter_ms > MAX_WAN_JITTER_MS {
        return Err(ProxyError::InvalidArgs(format!(
            "--wan-jitter-ms must be within 0..={MAX_WAN_JITTER_MS}"
        )));
    }
    Ok(())
}

async fn run_sampler_loop(
    target: SocketAddr,
    interval_secs: u64,
    started: Instant,
    mut agg: TelemetryAggregator,
    mut stop_rx: watch::Receiver<bool>,
) -> Option<SoakTelemetry> {
    let mut tick = tokio::time::interval(Duration::from_secs(interval_secs));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    // First tick fires immediately; initial t=0 sample was already captured before client spawn.
    let _ = tick.tick().await;

    loop {
        tokio::select! {
            _ = tick.tick() => {
                let elapsed = started.elapsed().as_secs_f64();
                let pid = agg.discovered_pid();
                if let Some(snap) = sample_server_process(target, pid, elapsed).await {
                    agg.record(snap);
                }
            }
            changed = stop_rx.changed() => {
                if changed.is_err() || *stop_rx.borrow() {
                    break;
                }
            }
        }
    }

    let final_elapsed = started.elapsed().as_secs_f64();
    let needs_final = agg
        .last_elapsed_secs()
        .is_none_or(|prev| final_elapsed - prev >= 0.5);
    if needs_final {
        let pid = agg.discovered_pid();
        if let Some(snap) = sample_server_process(target, pid, final_elapsed).await {
            agg.record(snap);
        }
    }

    agg.finish()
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
    if report.wan_loss_pct > 0.0 || report.wan_jitter_ms > 0 {
        let _ = writeln!(
            out,
            "  wan_impairment      : loss={:.2}% jitter={}ms (dropped tx={}, rx={}; delayed tx={}, rx={})",
            report.wan_loss_pct,
            report.wan_jitter_ms,
            report.wan_dropped_tx,
            report.wan_dropped_rx,
            report.wan_delayed_tx,
            report.wan_delayed_rx
        );
    }
    if let Some(soak) = &report.soak {
        let _ = writeln!(
            out,
            "  server_pid          : {} (interval={}s, {} samples)",
            soak.server_pid,
            soak.sample_interval_secs,
            soak.samples.len()
        );
        let _ = writeln!(out, "  ram_start_mib       : {:.2}", soak.ram_start_mib);
        let _ = writeln!(out, "  ram_end_mib         : {:.2}", soak.ram_end_mib);
        let _ = writeln!(out, "  ram_delta_mib       : {:+.2}", soak.ram_delta_mib);
        let _ = writeln!(
            out,
            "  ram_peak_mib        : {:.2} (working_set_peak={:.2} MiB)",
            soak.ram_peak_mib, soak.working_set_peak_mib
        );
        let _ = writeln!(
            out,
            "  server_cpu_pct      : avg={:.2}% peak={:.2}%",
            soak.avg_cpu_pct, soak.peak_cpu_pct
        );
        let _ = writeln!(out, "  samples             :");
        for sample in &soak.samples {
            let _ = writeln!(
                out,
                "    t={:5.1}s  private={:6.2} MiB  ws={:6.2} MiB  cpu={:6.2}%",
                sample.elapsed_secs, sample.private_ram_mib, sample.working_set_mib, sample.cpu_pct
            );
        }
    }
    let _ = writeln!(out, "  disconnects         : {}", report.disconnects);
    let _ = writeln!(out, "  timeouts            : {}", report.timeouts);
    let _ = writeln!(out, "  errors              : {}", report.errors);
    out
}

/// Formats a [`BenchReport`] as a machine-readable JSON object.
#[must_use]
pub fn format_bench_json(report: &BenchReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{{");
    let _ = writeln!(out, "  \"target\": \"{}\",", report.target);
    let _ = writeln!(
        out,
        "  \"requested_clients\": {},",
        report.requested_clients
    );
    let _ = writeln!(out, "  \"admitted\": {},", report.admitted);
    let _ = writeln!(out, "  \"chunk_burst\": {},", report.chunk_burst);
    let _ = writeln!(out, "  \"elapsed_secs\": {:.3},", report.duration_secs);
    let _ = writeln!(out, "  \"join_p50_ms\": {:.3},", report.join_p50_ms);
    let _ = writeln!(out, "  \"join_p95_ms\": {:.3},", report.join_p95_ms);
    let _ = writeln!(out, "  \"chunks_received\": {},", report.chunks_received);
    let _ = writeln!(
        out,
        "  \"rx_packets_per_sec\": {:.2},",
        report.rx_packets_per_sec
    );
    let _ = writeln!(
        out,
        "  \"tx_packets_per_sec\": {:.2},",
        report.tx_packets_per_sec
    );
    let _ = writeln!(out, "  \"rx_packets\": {},", report.rx_packets);
    let _ = writeln!(out, "  \"tx_packets\": {},", report.tx_packets);
    let _ = writeln!(out, "  \"udp_datagrams_rx\": {},", report.udp_datagrams_rx);
    let _ = writeln!(
        out,
        "  \"data_datagrams_rx\": {},",
        report.data_datagrams_rx
    );
    let _ = writeln!(out, "  \"app_frames_rx\": {},", report.app_frames_rx);
    let _ = writeln!(
        out,
        "  \"avg_frames_per_datagram\": {:.3},",
        report.avg_frames_per_datagram
    );
    let _ = writeln!(out, "  \"rx_bytes\": {},", report.rx_bytes);
    let _ = writeln!(out, "  \"tx_bytes\": {},", report.tx_bytes);
    let _ = writeln!(out, "  \"wan_loss_pct\": {:.2},", report.wan_loss_pct);
    let _ = writeln!(out, "  \"wan_jitter_ms\": {},", report.wan_jitter_ms);
    let _ = writeln!(out, "  \"wan_dropped_tx\": {},", report.wan_dropped_tx);
    let _ = writeln!(out, "  \"wan_dropped_rx\": {},", report.wan_dropped_rx);
    let _ = writeln!(out, "  \"wan_delayed_tx\": {},", report.wan_delayed_tx);
    let _ = writeln!(out, "  \"wan_delayed_rx\": {},", report.wan_delayed_rx);
    if let Some(soak) = &report.soak {
        let _ = writeln!(out, "  \"server_pid\": {},", soak.server_pid);
        let _ = writeln!(
            out,
            "  \"sample_interval_secs\": {},",
            soak.sample_interval_secs
        );
        let _ = writeln!(out, "  \"ram_start_mib\": {:.3},", soak.ram_start_mib);
        let _ = writeln!(out, "  \"ram_end_mib\": {:.3},", soak.ram_end_mib);
        let _ = writeln!(out, "  \"ram_delta_mib\": {:.3},", soak.ram_delta_mib);
        let _ = writeln!(out, "  \"ram_peak_mib\": {:.3},", soak.ram_peak_mib);
        let _ = writeln!(
            out,
            "  \"working_set_peak_mib\": {:.3},",
            soak.working_set_peak_mib
        );
        let _ = writeln!(out, "  \"avg_cpu_pct\": {:.2},", soak.avg_cpu_pct);
        let _ = writeln!(out, "  \"peak_cpu_pct\": {:.2},", soak.peak_cpu_pct);
        let _ = writeln!(out, "  \"samples\": [");
        for (idx, sample) in soak.samples.iter().enumerate() {
            let comma = if idx + 1 < soak.samples.len() {
                ","
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "    {{\"elapsed_secs\": {:.3}, \"private_ram_mib\": {:.3}, \"working_set_mib\": {:.3}, \"cpu_pct\": {:.2}}}{}",
                sample.elapsed_secs,
                sample.private_ram_mib,
                sample.working_set_mib,
                sample.cpu_pct,
                comma
            );
        }
        let _ = writeln!(out, "  ],");
    }
    let _ = writeln!(out, "  \"disconnects\": {},", report.disconnects);
    let _ = writeln!(out, "  \"timeouts\": {},", report.timeouts);
    let _ = writeln!(out, "  \"errors\": {}", report.errors);
    let _ = writeln!(out, "}}");
    out
}

fn percentile_ms(sorted: &[f64], pct: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = sorted.len().saturating_mul(pct).div_ceil(100);
    let idx = rank.saturating_sub(1).min(sorted.len().saturating_sub(1));
    sorted.get(idx).copied().unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;

    #[test]
    fn validates_bench_config_bounds() {
        let base = BenchConfig {
            target: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 16261),
            clients: 2,
            duration: Duration::from_secs(10),
            chunk_burst: false,
            sample_interval_secs: 0,
            wan_loss_pct: 5.0,
            wan_jitter_ms: 40,
        };
        assert!(validate_config(&base).is_ok());

        let mut bad_loss = base.clone();
        bad_loss.wan_loss_pct = 50.1;
        assert!(validate_config(&bad_loss).is_err());

        let mut nan_loss = base.clone();
        nan_loss.wan_loss_pct = f64::NAN;
        assert!(validate_config(&nan_loss).is_err());

        let mut bad_jitter = base.clone();
        bad_jitter.wan_jitter_ms = 501;
        assert!(validate_config(&bad_jitter).is_err());

        let mut zero_clients = base;
        zero_clients.clients = 0;
        assert!(validate_config(&zero_clients).is_err());
    }

    #[test]
    fn percentile_and_formatters_render_soak_and_wan_metrics() {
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
            wan_loss_pct: 5.0,
            wan_jitter_ms: 40,
            wan_dropped_tx: 30,
            wan_dropped_rx: 90,
            wan_delayed_tx: 570,
            wan_delayed_rx: 1710,
            soak: Some(SoakTelemetry {
                server_pid: 4242,
                sample_interval_secs: 10,
                ram_start_mib: 78.0,
                ram_end_mib: 78.25,
                ram_delta_mib: 0.25,
                ram_peak_mib: 78.5,
                working_set_peak_mib: 82.0,
                avg_cpu_pct: 12.5,
                peak_cpu_pct: 15.0,
                samples: vec![
                    ProcessSample {
                        elapsed_secs: 0.0,
                        private_ram_mib: 78.0,
                        working_set_mib: 81.5,
                        cpu_pct: 0.0,
                    },
                    ProcessSample {
                        elapsed_secs: 10.0,
                        private_ram_mib: 78.25,
                        working_set_mib: 82.0,
                        cpu_pct: 15.0,
                    },
                ],
            }),
        };

        let json = format_bench_json(&report);
        assert!(json.contains("\"admitted\": 2"));
        assert!(json.contains("\"chunks_received\": 338"));
        assert!(json.contains("\"wan_loss_pct\": 5.00"));
        assert!(json.contains("\"wan_jitter_ms\": 40"));
        assert!(json.contains("\"ram_start_mib\": 78.000"));
        assert!(json.contains("\"ram_end_mib\": 78.250"));
        assert!(json.contains("\"ram_delta_mib\": 0.250"));
        assert!(json.contains("\"samples\": ["));

        let text = format_bench_text(&report);
        assert!(text.contains("wan_impairment"));
        assert!(text.contains("ram_start_mib"));
        assert!(text.contains("ram_end_mib"));
        assert!(text.contains("ram_delta_mib"));
        assert!(text.contains("samples"));
    }
}
