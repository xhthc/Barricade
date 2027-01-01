//! Periodic target-server RAM and CPU telemetry sampling for `barricade-proxy bench`.

use std::net::SocketAddr;

const BYTES_PER_MIB: f64 = 1_048_576.0;

/// One periodic server resource sample captured during a soak benchmark.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessSample {
    pub elapsed_secs: f64,
    pub private_ram_mib: f64,
    pub working_set_mib: f64,
    pub cpu_pct: f64,
}

/// Aggregated periodic RAM and CPU telemetry over a soak run.
#[derive(Debug, Clone, PartialEq)]
pub struct SoakTelemetry {
    pub server_pid: u32,
    pub sample_interval_secs: u64,
    pub ram_start_mib: f64,
    pub ram_end_mib: f64,
    pub ram_delta_mib: f64,
    pub ram_peak_mib: f64,
    pub working_set_peak_mib: f64,
    pub avg_cpu_pct: f64,
    pub peak_cpu_pct: f64,
    pub samples: Vec<ProcessSample>,
}

/// Raw OS process counters sampled at a single timestamp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct RawProcessSnapshot {
    pub pid: u32,
    pub elapsed_secs: f64,
    pub private_bytes: u64,
    pub working_set_bytes: u64,
    pub cpu_total_secs: f64,
}

/// Pure, time-source-independent aggregator that turns raw process snapshots into [`SoakTelemetry`].
#[derive(Debug, Clone)]
pub(super) struct TelemetryAggregator {
    sample_interval_secs: u64,
    server_pid: Option<u32>,
    first: Option<RawProcessSnapshot>,
    prev: Option<RawProcessSnapshot>,
    samples: Vec<ProcessSample>,
    ram_peak_mib: f64,
    working_set_peak_mib: f64,
    peak_cpu_pct: f64,
}

impl TelemetryAggregator {
    pub(super) fn new(sample_interval_secs: u64) -> Self {
        Self {
            sample_interval_secs,
            server_pid: None,
            first: None,
            prev: None,
            samples: Vec::new(),
            ram_peak_mib: 0.0,
            working_set_peak_mib: 0.0,
            peak_cpu_pct: 0.0,
        }
    }

    /// Records one snapshot and computes interval CPU% from the previous snapshot.
    pub(super) fn record(&mut self, snap: RawProcessSnapshot) {
        let private_ram_mib = snap.private_bytes as f64 / BYTES_PER_MIB;
        let working_set_mib = snap.working_set_bytes as f64 / BYTES_PER_MIB;
        let cpu_pct = match self.prev {
            Some(prev) if snap.elapsed_secs > prev.elapsed_secs => {
                let dt = snap.elapsed_secs - prev.elapsed_secs;
                let dcpu = (snap.cpu_total_secs - prev.cpu_total_secs).max(0.0);
                (dcpu / dt) * 100.0
            }
            _ => 0.0,
        };

        if self.server_pid.is_none() {
            self.server_pid = Some(snap.pid);
        }
        if self.first.is_none() {
            self.first = Some(snap);
        }
        self.prev = Some(snap);
        self.ram_peak_mib = self.ram_peak_mib.max(private_ram_mib);
        self.working_set_peak_mib = self.working_set_peak_mib.max(working_set_mib);
        self.peak_cpu_pct = self.peak_cpu_pct.max(cpu_pct);
        self.samples.push(ProcessSample {
            elapsed_secs: snap.elapsed_secs,
            private_ram_mib,
            working_set_mib,
            cpu_pct,
        });
    }

    /// Returns the discovered server PID once at least one sample has been recorded.
    pub(super) fn discovered_pid(&self) -> Option<u32> {
        self.server_pid
    }

    /// Returns the elapsed timestamp of the most recent recorded sample.
    pub(super) fn last_elapsed_secs(&self) -> Option<f64> {
        self.prev.map(|p| p.elapsed_secs)
    }

    /// Finalizes collected snapshots into a [`SoakTelemetry`] summary.
    pub(super) fn finish(self) -> Option<SoakTelemetry> {
        let first_sample = self.samples.first()?;
        let last_sample = self.samples.last()?;
        let server_pid = self.server_pid?;
        let avg_cpu_pct = match (self.first, self.prev) {
            (Some(first), Some(last)) if last.elapsed_secs > first.elapsed_secs => {
                let dt = last.elapsed_secs - first.elapsed_secs;
                let dcpu = (last.cpu_total_secs - first.cpu_total_secs).max(0.0);
                (dcpu / dt) * 100.0
            }
            _ => 0.0,
        };

        Some(SoakTelemetry {
            server_pid,
            sample_interval_secs: self.sample_interval_secs,
            ram_start_mib: first_sample.private_ram_mib,
            ram_end_mib: last_sample.private_ram_mib,
            ram_delta_mib: last_sample.private_ram_mib - first_sample.private_ram_mib,
            ram_peak_mib: self.ram_peak_mib,
            working_set_peak_mib: self.working_set_peak_mib,
            avg_cpu_pct,
            peak_cpu_pct: self.peak_cpu_pct,
            samples: self.samples,
        })
    }
}

/// Parses one pipe-delimited Windows sampler line: `<pid>|<private_bytes>|<ws_bytes>|<cpu_secs>`.
#[cfg(any(windows, test))]
pub(super) fn parse_sampler_line(line: &str, elapsed_secs: f64) -> Option<RawProcessSnapshot> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('|');
    let pid = parts.next()?.trim().parse::<u32>().ok()?;
    let private_bytes = parts.next()?.trim().parse::<u64>().ok()?;
    let working_set_bytes = parts.next()?.trim().parse::<u64>().ok()?;
    let cpu_total_secs = parts.next()?.trim().parse::<f64>().ok()?;
    if !cpu_total_secs.is_finite() || cpu_total_secs < 0.0 {
        return None;
    }
    Some(RawProcessSnapshot {
        pid,
        elapsed_secs,
        private_bytes,
        working_set_bytes,
        cpu_total_secs,
    })
}

/// Samples Private RAM, Working Set, and cumulative CPU seconds for the local target server.
#[cfg(windows)]
pub(super) async fn sample_server_process(
    target: SocketAddr,
    known_pid: Option<u32>,
    elapsed_secs: f64,
) -> Option<RawProcessSnapshot> {
    let script = match known_pid {
        Some(pid) => format!(
            concat!(
                "$p = Get-Process -Id {pid} -ErrorAction SilentlyContinue; ",
                "if ($p) {{ ",
                "$cpu = $p.TotalProcessorTime.TotalSeconds.ToString('R', [Globalization.CultureInfo]::InvariantCulture); ",
                "Write-Output ($p.Id.ToString() + '|' + $p.PrivateMemorySize64.ToString() + '|' + ",
                "$p.WorkingSet64.ToString() + '|' + $cpu) }}"
            ),
            pid = pid
        ),
        None => {
            let port = target.port();
            format!(
                concat!(
                    "$pidVal = $null; ",
                    "$ep = Get-NetUDPEndpoint -LocalPort {port} -ErrorAction SilentlyContinue | Select-Object -First 1; ",
                    "if ($ep) {{ $pidVal = $ep.OwningProcess }}; ",
                    "if (-not $pidVal) {{ ",
                    "  $cand = Get-Process -Name 'barricade-server' -ErrorAction SilentlyContinue | ",
                    "    Sort-Object StartTime -Descending | Select-Object -First 1; ",
                    "  if ($cand) {{ $pidVal = $cand.Id }} ",
                    "}}; ",
                    "if ($pidVal) {{ ",
                    "  $p = Get-Process -Id $pidVal -ErrorAction SilentlyContinue; ",
                    "  if ($p) {{ ",
                    "    $cpu = $p.TotalProcessorTime.TotalSeconds.ToString('R', [Globalization.CultureInfo]::InvariantCulture); ",
                    "    Write-Output ($p.Id.ToString() + '|' + $p.PrivateMemorySize64.ToString() + '|' + ",
                    "    $p.WorkingSet64.ToString() + '|' + $cpu) }} ",
                    "}}"
                ),
                port = port
            )
        }
    };

    let output = tokio::task::spawn_blocking(move || {
        std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
    })
    .await
    .ok()?
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = std::str::from_utf8(&output.stdout).ok()?;
    stdout
        .lines()
        .find_map(|line| parse_sampler_line(line, elapsed_secs))
}

#[cfg(target_os = "linux")]
pub(super) async fn sample_server_process(
    _target: SocketAddr,
    known_pid: Option<u32>,
    elapsed_secs: f64,
) -> Option<RawProcessSnapshot> {
    let pid = match known_pid {
        Some(p) => p,
        None => find_linux_server_pid()?,
    };
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rss_kb = parse_proc_status_kb(&status, "VmRSS:")?;
    let anon_kb = parse_proc_status_kb(&status, "RssAnon:").unwrap_or(rss_kb);
    let cpu_total_secs = parse_proc_stat_cpu_secs(&stat)?;
    Some(RawProcessSnapshot {
        pid,
        elapsed_secs,
        private_bytes: anon_kb.saturating_mul(1024),
        working_set_bytes: rss_kb.saturating_mul(1024),
        cpu_total_secs,
    })
}

#[cfg(target_os = "linux")]
fn find_linux_server_pid() -> Option<u32> {
    let mut best: Option<u32> = None;
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Ok(comm) = std::fs::read_to_string(entry.path().join("comm"))
            && comm.trim() == "barricade-server"
        {
            best = Some(best.map_or(pid, |cur| cur.max(pid)));
        }
    }
    best
}

#[cfg(target_os = "linux")]
fn parse_proc_status_kb(status: &str, prefix: &str) -> Option<u64> {
    status.lines().find_map(|line| {
        let rest = line.strip_prefix(prefix)?.trim();
        rest.split_whitespace().next()?.parse::<u64>().ok()
    })
}

#[cfg(target_os = "linux")]
fn parse_proc_stat_cpu_secs(stat: &str) -> Option<f64> {
    let after_comm = stat.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    let utime = fields.nth(11)?.parse::<u64>().ok()?;
    let stime = fields.next()?.parse::<u64>().ok()?;
    Some((utime.saturating_add(stime)) as f64 / 100.0)
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) async fn sample_server_process(
    _target: SocketAddr,
    _known_pid: Option<u32>,
    _elapsed_secs: f64,
) -> Option<RawProcessSnapshot> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_aggregator_tracks_flat_ram_delta_and_cpu_intervals() {
        let mut agg = TelemetryAggregator::new(10);
        assert_eq!(agg.discovered_pid(), None);
        assert_eq!(agg.last_elapsed_secs(), None);

        agg.record(RawProcessSnapshot {
            pid: 4242,
            elapsed_secs: 0.0,
            private_bytes: 80 * 1_048_576,
            working_set_bytes: 84 * 1_048_576,
            cpu_total_secs: 1.0,
        });
        agg.record(RawProcessSnapshot {
            pid: 4242,
            elapsed_secs: 10.0,
            private_bytes: 81 * 1_048_576,
            working_set_bytes: 86 * 1_048_576,
            cpu_total_secs: 3.0, // +2.0s over 10s = 20%
        });
        agg.record(RawProcessSnapshot {
            pid: 4242,
            elapsed_secs: 20.0,
            private_bytes: 80_500 * 1024,
            working_set_bytes: 85 * 1_048_576,
            cpu_total_secs: 4.0, // +1.0s over 10s = 10%
        });

        assert_eq!(agg.discovered_pid(), Some(4242));
        assert_eq!(agg.last_elapsed_secs(), Some(20.0));

        let soak = agg.finish().unwrap();
        assert_eq!(soak.server_pid, 4242);
        assert_eq!(soak.sample_interval_secs, 10);
        assert_eq!(soak.samples.len(), 3);
        assert!((soak.ram_start_mib - 80.0).abs() < 1e-6);
        assert!((soak.ram_peak_mib - 81.0).abs() < 1e-6);
        assert!((soak.working_set_peak_mib - 86.0).abs() < 1e-6);
        assert!((soak.ram_delta_mib - (soak.ram_end_mib - 80.0)).abs() < 1e-6);
        assert!((soak.samples[0].cpu_pct - 0.0).abs() < 1e-6);
        assert!((soak.samples[1].cpu_pct - 20.0).abs() < 1e-6);
        assert!((soak.samples[2].cpu_pct - 10.0).abs() < 1e-6);
        assert!((soak.avg_cpu_pct - 15.0).abs() < 1e-6);
        assert!((soak.peak_cpu_pct - 20.0).abs() < 1e-6);
    }

    #[test]
    fn sampler_line_parser_accepts_valid_lines_and_rejects_malformed() {
        let parsed = parse_sampler_line("9123|83886080|88080384|12.75\r\n", 10.0).unwrap();
        assert_eq!(parsed.pid, 9123);
        assert_eq!(parsed.private_bytes, 83_886_080);
        assert_eq!(parsed.working_set_bytes, 88_080_384);
        assert!((parsed.cpu_total_secs - 12.75).abs() < 1e-9);

        assert!(parse_sampler_line("", 0.0).is_none());
        assert!(parse_sampler_line("notapid|1|2|3.0", 0.0).is_none());
        assert!(parse_sampler_line("1|2|3|NaN", 0.0).is_none());
        assert!(parse_sampler_line("1|2|3|-1.0", 0.0).is_none());
    }
}
