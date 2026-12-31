//! Command-line interface for transparent 42.23 UDP capture and `.barricadecap` inspection.

use std::error::Error;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use barricade_proxy::bench::{BenchConfig, format_bench_json, format_bench_text, run_bench};
use barricade_proxy::diff::{DEFAULT_DIFF_LIMIT, DiffOptions, diff_captures, format_diff_report};
use barricade_proxy::inspect::{
    DEFAULT_MAX_HEX_BYTES, DirectionFilter, InspectOptions, MAX_FULL_HEX_BYTES, format_report,
    inspect_capture, parse_event_index, parse_packet_id,
};
use barricade_proxy::relay::{RelayConfig, start_relay};
use clap::{Parser, Subcommand};
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    version,
    about = "Barricade transparent UDP capture proxy and .barricadecap inspector for PZ 42.23"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a zero-interference transparent UDP relay and stream traffic to `.barricadecap`.
    Run {
        /// Primary listen address for client traffic.
        #[arg(long, default_value = "127.0.0.1:16265")]
        listen: SocketAddr,
        /// Primary upstream PZ server address.
        #[arg(long, default_value = "127.0.0.1:16261")]
        upstream: SocketAddr,
        /// Optional auxiliary listen address (e.g. secondary UDP port 16262).
        #[arg(long, requires = "aux_upstream")]
        aux_listen: Option<SocketAddr>,
        /// Optional auxiliary upstream address (required when --aux-listen is set).
        #[arg(long, requires = "aux_listen")]
        aux_upstream: Option<SocketAddr>,
        /// Directory where `.barricadecap` files are written (created if missing).
        #[arg(long, default_value = ".captures")]
        capture_dir: PathBuf,
        /// Label included in the capture filename (`<unix_secs>_<name>.barricadecap`).
        #[arg(long, default_value = "session")]
        name: String,
        /// Passively decode forwarded packets off the UDP hot path and print live milestone events.
        #[arg(long)]
        live: bool,
    },
    /// Passively decode and inspect a recorded `.barricadecap` file.
    Inspect {
        /// Path to the `.barricadecap` file to analyze.
        capture_file: PathBuf,
        /// Show capture summary and PZ `0x86` packet frequency table (default mode).
        #[arg(long)]
        summary: bool,
        /// Show chronological log of decoded offline, control, and PZ `0x86` packets.
        #[arg(long)]
        timeline: bool,
        /// Filter timeline/hex output to a specific PZ `0x86` packet ID (decimal or 0x hex).
        #[arg(long, value_parser = parse_packet_id)]
        packet_id: Option<u16>,
        /// Filter output by traffic direction.
        #[arg(long, value_enum, default_value_t = DirectionFilter::Both)]
        direction: DirectionFilter,
        /// Include formatted hex + ASCII payload dumps (with raw 3-byte `0x86` header).
        #[arg(long)]
        hex: bool,
        /// Dump full reassembled payload hex without the 64-byte truncation clamp (bounded at 1 MiB or `--max-hex-bytes`).
        #[arg(long)]
        full_hex: bool,
        /// Maximum payload bytes dumped per packet when `--hex` or `--full-hex` is active (default: 64, or 1 MiB with `--full-hex`).
        #[arg(long)]
        max_hex_bytes: Option<usize>,
        /// List raw UDP datagrams prior to RakNet reassembly.
        #[arg(long)]
        raw_udp: bool,
        /// Output a copy-pasteable Markdown protocol analysis report.
        #[arg(long)]
        report: bool,
        /// Run the automated Milestone 1 capture checklist audit (`PASS` / `WARN` / `MISSING`).
        #[arg(long)]
        check_m1: bool,
        /// Inspect a single 1-based significant event index (matches `--report` and `--timeline` numbering).
        #[arg(long, value_parser = parse_event_index)]
        event: Option<u64>,
        /// Skip the first N matching entries in `--timeline`, `--report`, or `--raw-udp`.
        #[arg(long, default_value_t = 0)]
        offset: usize,
        /// Maximum number of matching events shown (defaults to 40 in `--report`, unbounded in `--timeline`/`--raw-udp` unless set).
        #[arg(long)]
        limit: Option<usize>,
        /// Mask printable ASCII runs of length >= 4 in hex/ASCII previews.
        #[arg(long)]
        redact: bool,
    },
    /// Compare a Reference `.barricadecap` (e.g. vanilla Java) against a Candidate `.barricadecap` (e.g. Rust).
    Diff {
        /// Path to the reference `.barricadecap` file.
        reference: PathBuf,
        /// Path to the candidate `.barricadecap` file.
        candidate: PathBuf,
        /// Filter comparison by traffic direction.
        #[arg(long, value_enum, default_value_t = DirectionFilter::Both)]
        direction: DirectionFilter,
        /// Maximum number of chronological events compared when searching for first divergence.
        #[arg(long, default_value_t = DEFAULT_DIFF_LIMIT)]
        limit: usize,
        /// Mask printable ASCII runs of length >= 4 in divergence previews.
        #[arg(long)]
        redact: bool,
    },
    /// Drive concurrent headless RakNet 4 clients to benchmark join latency, chunk streaming, and movement.
    Bench {
        /// Target server UDP address.
        #[arg(long, default_value = "127.0.0.1:16261")]
        target: SocketAddr,
        /// Number of concurrent headless clients.
        #[arg(long, default_value_t = 2)]
        clients: usize,
        /// Steady-state in-world duration in seconds per admitted client.
        #[arg(long, default_value_t = 15)]
        duration_secs: u64,
        /// Request 169 Muldraugh chunks (13x13 around 10695, 9383) per client.
        #[arg(long)]
        chunk_burst: bool,
        /// Periodically sample server Private RAM, Working Set, and CPU% every N seconds (0 = disabled).
        #[arg(long, default_value_t = 0)]
        sample_interval_secs: u64,
        /// Deterministic client-side UDP packet loss percentage (0.0..=50.0, 0.0 = disabled).
        #[arg(long, default_value_t = 0.0)]
        wan_loss_pct: f64,
        /// Deterministic client-side UDP jitter bound in milliseconds (0..=500, 0 = disabled).
        #[arg(long, default_value_t = 0)]
        wan_jitter_ms: u64,
        /// Print metrics as JSON instead of plain text.
        #[arg(long)]
        json: bool,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let cli = Cli::parse();

    match cli.command {
        Command::Run {
            listen,
            upstream,
            aux_listen,
            aux_upstream,
            capture_dir,
            name,
            live,
        } => {
            tracing_subscriber::fmt()
                .with_env_filter(
                    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
                )
                .try_init()?;

            let config = RelayConfig {
                listen,
                upstream,
                aux_listen,
                aux_upstream,
                capture_dir,
                name,
                live,
            };
            let (relay, shutdown) = start_relay(config).await?;
            tokio::signal::ctrl_c().await?;
            info!("Ctrl+C received; flushing capture and stopping relay");
            shutdown.shutdown();
            let summary = relay.finish().await?;
            info!(
                capture = %summary.capture_path.display(),
                duration_secs = format_args!("{:.3}", summary.duration.as_secs_f64()),
                c2s_datagrams = summary.c2s_datagrams,
                s2c_datagrams = summary.s2c_datagrams,
                total_bytes = summary.total_bytes(),
                dropped_records = summary.dropped_records,
                "barricade-proxy capture complete"
            );
        }
        Command::Inspect {
            capture_file,
            summary,
            timeline,
            packet_id,
            direction,
            hex,
            full_hex,
            max_hex_bytes,
            raw_udp,
            report,
            check_m1,
            event,
            offset,
            limit,
            redact,
        } => {
            let resolved_max_hex = match (max_hex_bytes, full_hex) {
                (Some(explicit), true) => explicit.min(MAX_FULL_HEX_BYTES),
                (Some(explicit), false) => explicit,
                (None, true) => MAX_FULL_HEX_BYTES,
                (None, false) => DEFAULT_MAX_HEX_BYTES,
            };
            let options = InspectOptions {
                summary,
                timeline,
                raw_udp,
                report,
                check_m1,
                limit,
                offset,
                event,
                redact,
                packet_id,
                direction,
                hex: hex || full_hex,
                full_hex: full_hex && max_hex_bytes.is_none(),
                max_hex_bytes: resolved_max_hex,
            };
            let report = inspect_capture(&capture_file, &options)?;
            let rendered = format_report(&report, &options);
            let mut stdout = io::stdout().lock();
            stdout.write_all(rendered.as_bytes())?;
            stdout.flush()?;
        }
        Command::Diff {
            reference,
            candidate,
            direction,
            limit,
            redact,
        } => {
            let options = DiffOptions {
                direction,
                limit,
                redact,
            };
            let report = diff_captures(&reference, &candidate, &options)?;
            let rendered = format_diff_report(&report, &options);
            let mut stdout = io::stdout().lock();
            stdout.write_all(rendered.as_bytes())?;
            stdout.flush()?;
        }
        Command::Bench {
            target,
            clients,
            duration_secs,
            chunk_burst,
            sample_interval_secs,
            wan_loss_pct,
            wan_jitter_ms,
            json,
        } => {
            let config = BenchConfig {
                target,
                clients,
                duration: Duration::from_secs(duration_secs),
                chunk_burst,
                sample_interval_secs,
                wan_loss_pct,
                wan_jitter_ms,
            };
            let report = run_bench(&config).await?;
            let rendered = if json {
                format_bench_json(&report)
            } else {
                format_bench_text(&report)
            };
            let mut stdout = io::stdout().lock();
            stdout.write_all(rendered.as_bytes())?;
            stdout.flush()?;
        }
    }

    Ok(())
}
