//! `.barricadecap` v1 passive RakNet analyzer and report formatter.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use barricade_core::PacketDirection;
use barricade_raknet::{
    ConnectedControlPacket, DecodedDatagram, DecodedMessage, ID_USER_PACKET_ENUM, OfflinePacket,
};
use bytes::Bytes;
use clap::ValueEnum;

use crate::audit::{M1AuditCollector, M1AuditReport, format_m1_audit_into};
use crate::capture::{CaptureHeader, PortTag, ProxyError};
use crate::decode::CaptureDecoder;

/// Default maximum payload bytes dumped per packet when `--hex` is active.
pub const DEFAULT_MAX_HEX_BYTES: usize = 64;

/// Upper bound on payload bytes dumped when `--full-hex` is active (matches max split size).
pub const MAX_FULL_HEX_BYTES: usize = 1024 * 1024;

/// Maximum payload bytes included in `--report` hex previews.
pub const REPORT_PREVIEW_BYTES: usize = 24;

/// Default maximum number of chronological events shown in `--report` sequence section.
pub const DEFAULT_REPORT_LIMIT: usize = 40;

const REDACT_MIN_ASCII_RUN: usize = 4;
const MAX_UNKNOWN_REPORT_SAMPLES: usize = 32;

/// Direction filter for `barricade-proxy inspect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum DirectionFilter {
    #[default]
    Both,
    C2s,
    S2c,
}

impl DirectionFilter {
    #[must_use]
    pub const fn matches(self, dir: PacketDirection) -> bool {
        match self {
            Self::Both => true,
            Self::C2s => matches!(dir, PacketDirection::ClientToServer),
            Self::S2c => matches!(dir, PacketDirection::ServerToClient),
        }
    }
}

/// CLI / API options controlling capture inspection output.
#[derive(Debug, Clone)]
pub struct InspectOptions {
    pub summary: bool,
    pub timeline: bool,
    pub raw_udp: bool,
    pub report: bool,
    pub check_m1: bool,
    pub limit: Option<usize>,
    pub offset: usize,
    pub event: Option<u64>,
    pub redact: bool,
    pub packet_id: Option<u16>,
    pub direction: DirectionFilter,
    pub hex: bool,
    pub full_hex: bool,
    pub max_hex_bytes: usize,
}

impl Default for InspectOptions {
    fn default() -> Self {
        Self {
            summary: true,
            timeline: false,
            raw_udp: false,
            report: false,
            check_m1: false,
            limit: None,
            offset: 0,
            event: None,
            redact: false,
            packet_id: None,
            direction: DirectionFilter::Both,
            hex: false,
            full_hex: false,
            max_hex_bytes: DEFAULT_MAX_HEX_BYTES,
        }
    }
}

impl InspectOptions {
    /// Summary is shown if explicitly requested or when no other output mode is selected.
    #[must_use]
    pub const fn show_summary(&self) -> bool {
        self.summary
            || (!self.timeline
                && !self.raw_udp
                && !self.report
                && !self.check_m1
                && self.event.is_none())
    }

    /// Timeline is shown when explicitly requested or when targeting a specific `--event`.
    #[must_use]
    pub const fn show_timeline(&self) -> bool {
        self.timeline || self.event.is_some()
    }

    /// Hex dump is active whenever `--hex` or `--full-hex` is enabled.
    #[must_use]
    pub const fn show_hex(&self) -> bool {
        self.hex || self.full_hex
    }

    /// Effective byte limit for hex dumps, lifting the 64-byte clamp under `--full-hex`.
    #[must_use]
    pub const fn effective_max_hex_bytes(&self) -> usize {
        if self.full_hex {
            if self.max_hex_bytes == DEFAULT_MAX_HEX_BYTES
                || self.max_hex_bytes > MAX_FULL_HEX_BYTES
            {
                MAX_FULL_HEX_BYTES
            } else {
                self.max_hex_bytes
            }
        } else {
            self.max_hex_bytes
        }
    }

    /// Effective event limit for `--report` sequence rendering.
    #[must_use]
    pub const fn report_limit(&self) -> usize {
        match self.limit {
            Some(limit) => limit,
            None => DEFAULT_REPORT_LIMIT,
        }
    }
}

/// Per-ID frequency and payload size statistics for Project Zomboid `0x86` user packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PzPacketStats {
    pub count: u64,
    pub min_len: usize,
    pub max_len: usize,
    pub total_len: u64,
    pub first_delta_us: u64,
    pub first_seen_seq: u64,
    pub first_sample: [u8; REPORT_PREVIEW_BYTES],
    pub first_sample_len: u8,
    pub first_sample_full_len: usize,
    pub first_sample_redact_mask: u32,
}

impl PzPacketStats {
    fn record(&mut self, len: usize) {
        self.count = self.count.saturating_add(1);
        self.min_len = self.min_len.min(len);
        self.max_len = self.max_len.max(len);
        self.total_len = self.total_len.saturating_add(len as u64);
    }

    fn first(delta_us: u64, first_seen_seq: u64, payload: &[u8]) -> Self {
        let mut first_sample = [0u8; REPORT_PREVIEW_BYTES];
        let copy_len = payload.len().min(REPORT_PREVIEW_BYTES);
        if let (Some(dst), Some(src)) = (first_sample.get_mut(..copy_len), payload.get(..copy_len))
        {
            dst.copy_from_slice(src);
        }
        Self {
            count: 1,
            min_len: payload.len(),
            max_len: payload.len(),
            total_len: payload.len() as u64,
            first_delta_us: delta_us,
            first_seen_seq,
            first_sample,
            first_sample_len: copy_len as u8,
            first_sample_full_len: payload.len(),
            // Preserve the 3-byte 0x86 header; redact ASCII runs inside the packet body.
            first_sample_redact_mask: compute_preview_redact_mask(payload, 3),
        }
    }

    /// Returns the recorded prefix bytes (up to 24 bytes) of the first seen sample.
    #[must_use]
    pub fn first_sample_bytes(&self) -> &[u8] {
        let len = usize::from(self.first_sample_len).min(REPORT_PREVIEW_BYTES);
        self.first_sample.get(..len).unwrap_or(&[])
    }

    #[must_use]
    pub fn avg_len(self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.total_len as f64 / self.count as f64
        }
    }
}

/// Observed `OpenConnectionReply1` negotiation parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply1Finding {
    pub mtu_size: u16,
    pub use_security: bool,
}

/// Observed `OpenConnectionReply2` negotiation parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply2Finding {
    pub mtu_size: u16,
    pub use_encryption: bool,
}

/// Sample of an unknown / non-RakNet UDP datagram captured in the trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownUdpFinding {
    pub delta_us: u64,
    pub port_tag: PortTag,
    pub direction: PacketDirection,
    pub header: u8,
    pub raw_len: usize,
    pub preview: Vec<u8>,
    pub preview_redact_mask: u32,
}

/// Summary of RakNet handshake parameters observed during capture inspection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandshakeFindings {
    pub protocol_versions: Vec<u8>,
    pub incompatible_protocol_versions: Vec<u8>,
    pub reply1: Vec<Reply1Finding>,
    pub reply2: Vec<Reply2Finding>,
    pub new_incoming_address_counts: Vec<usize>,
    pub unknown_samples: Vec<UnknownUdpFinding>,
}

/// Occurrence summary for one RakNet handshake or control milestone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MilestoneStat {
    pub count: u64,
    pub first_delta_us: u64,
    pub last_delta_us: u64,
}

/// Structured decoded event emitted for `--timeline`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineKind {
    Offline(OfflinePacket),
    Control(ConnectedControlPacket),
    PzPacket {
        packet_id: u16,
        was_split: bool,
        split_parts: Option<u32>,
        payload: Bytes,
    },
    ApplicationOther {
        was_split: bool,
        split_parts: Option<u32>,
        payload: Bytes,
    },
    Unknown {
        header: u8,
        raw_len: usize,
    },
    DecodeError {
        message: String,
        raw_len: usize,
    },
}

/// One chronological entry collected for `--timeline`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    /// 1-based significant event index across the capture (matches `--report` numbering).
    pub event_index: u64,
    pub delta_us: u64,
    pub port_tag: PortTag,
    pub direction: PacketDirection,
    pub kind: TimelineKind,
}

/// One raw UDP datagram entry collected for `--raw-udp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawUdpEntry {
    /// 1-based raw datagram index across the capture.
    pub datagram_index: u64,
    pub delta_us: u64,
    pub port_tag: PortTag,
    pub direction: PacketDirection,
    pub payload: Vec<u8>,
}

/// Full inspection report produced from a `.barricadecap` file.
#[derive(Debug, Clone)]
pub struct InspectionReport {
    pub capture_path: PathBuf,
    pub header: CaptureHeader,
    pub duration_us: u64,
    pub total_datagrams: u64,
    pub c2s_datagrams: u64,
    pub s2c_datagrams: u64,
    pub primary_datagrams: u64,
    pub aux_datagrams: u64,
    pub total_bytes: u64,
    pub ack_datagrams: u64,
    pub nack_datagrams: u64,
    pub unknown_datagrams: u64,
    pub decode_errors: u64,
    pub split_fragments_received: u64,
    pub split_packets_reassembled: u64,
    pub split_duplicates_ignored: u64,
    pub split_expired: u64,
    pub split_evicted: u64,
    pub split_in_flight: usize,
    pub milestones: BTreeMap<&'static str, MilestoneStat>,
    pub handshake: HandshakeFindings,
    pub c2s_pz_packets: BTreeMap<u16, PzPacketStats>,
    pub s2c_pz_packets: BTreeMap<u16, PzPacketStats>,
    pub total_significant_events: u64,
    pub timeline: Vec<TimelineEntry>,
    pub timeline_total_matched: u64,
    pub report_events: Vec<TimelineEntry>,
    pub report_total_events: u64,
    pub raw_udp: Vec<RawUdpEntry>,
    pub raw_udp_total_matched: u64,
    pub m1_audit: Option<M1AuditReport>,
}

/// Reads a `.barricadecap` capture and passively decodes every datagram through `barricade-raknet`.
pub fn inspect_capture(
    path: &Path,
    options: &InspectOptions,
) -> Result<InspectionReport, ProxyError> {
    let mut decoder = CaptureDecoder::open(path)?;
    let header = decoder.header();
    let mut m1_collector = options.check_m1.then(M1AuditCollector::default);
    let mut next_pz_seq = 0u64;

    let mut report = InspectionReport {
        capture_path: path.to_path_buf(),
        header,
        duration_us: 0,
        total_datagrams: 0,
        c2s_datagrams: 0,
        s2c_datagrams: 0,
        primary_datagrams: 0,
        aux_datagrams: 0,
        total_bytes: 0,
        ack_datagrams: 0,
        nack_datagrams: 0,
        unknown_datagrams: 0,
        decode_errors: 0,
        split_fragments_received: 0,
        split_packets_reassembled: 0,
        split_duplicates_ignored: 0,
        split_expired: 0,
        split_evicted: 0,
        split_in_flight: 0,
        milestones: BTreeMap::new(),
        handshake: HandshakeFindings::default(),
        c2s_pz_packets: BTreeMap::new(),
        s2c_pz_packets: BTreeMap::new(),
        total_significant_events: 0,
        timeline: Vec::new(),
        timeline_total_matched: 0,
        report_events: Vec::new(),
        report_total_events: 0,
        raw_udp: Vec::new(),
        raw_udp_total_matched: 0,
        m1_audit: None,
    };

    while let Some(item) = decoder.next_record()? {
        let record = item.record;
        report.duration_us = report.duration_us.max(record.delta_us);
        report.total_datagrams = report.total_datagrams.saturating_add(1);
        report.total_bytes = report
            .total_bytes
            .saturating_add(record.payload.len() as u64);

        match record.direction {
            PacketDirection::ClientToServer => {
                report.c2s_datagrams = report.c2s_datagrams.saturating_add(1);
            }
            PacketDirection::ServerToClient => {
                report.s2c_datagrams = report.s2c_datagrams.saturating_add(1);
            }
        }
        match record.port_tag {
            PortTag::Primary => {
                report.primary_datagrams = report.primary_datagrams.saturating_add(1);
            }
            PortTag::Aux => {
                report.aux_datagrams = report.aux_datagrams.saturating_add(1);
            }
        }

        if options.raw_udp && options.direction.matches(record.direction) {
            let matched_idx = report.raw_udp_total_matched;
            report.raw_udp_total_matched = report.raw_udp_total_matched.saturating_add(1);
            let within_offset = matched_idx >= options.offset as u64;
            let within_limit = options.limit.is_none_or(|lim| report.raw_udp.len() < lim);
            if within_offset && within_limit {
                report.raw_udp.push(RawUdpEntry {
                    datagram_index: report.total_datagrams,
                    delta_us: record.delta_us,
                    port_tag: record.port_tag,
                    direction: record.direction,
                    payload: record.payload.clone(),
                });
            }
        }

        if let Some(collector) = m1_collector.as_mut() {
            collector.record_datagram(
                record.direction,
                record.delta_us,
                item.decoded.as_ref().ok(),
            );
        }

        match item.decoded {
            Ok(DecodedDatagram::Offline(offline)) => {
                record_milestone(&mut report.milestones, offline.name(), record.delta_us);
                record_offline_finding(&mut report.handshake, &offline);
                let event_index = next_significant_event_index(&mut report);
                if options.packet_id.is_none() && options.direction.matches(record.direction) {
                    push_event(
                        &mut report,
                        options,
                        event_index,
                        record.delta_us,
                        record.port_tag,
                        record.direction,
                        TimelineKind::Offline(offline),
                    );
                }
            }
            Ok(DecodedDatagram::Ack { .. } | DecodedDatagram::Nack { .. }) => {}
            Ok(DecodedDatagram::Unknown { header, raw_len }) => {
                if report.handshake.unknown_samples.len() < MAX_UNKNOWN_REPORT_SAMPLES {
                    let preview_len = record.payload.len().min(REPORT_PREVIEW_BYTES);
                    let preview = record.payload.get(..preview_len).unwrap_or(&[]).to_vec();
                    let preview_redact_mask = compute_preview_redact_mask(&record.payload, 0);
                    report.handshake.unknown_samples.push(UnknownUdpFinding {
                        delta_us: record.delta_us,
                        port_tag: record.port_tag,
                        direction: record.direction,
                        header,
                        raw_len,
                        preview,
                        preview_redact_mask,
                    });
                }
                let event_index = next_significant_event_index(&mut report);
                if options.packet_id.is_none() && options.direction.matches(record.direction) {
                    push_event(
                        &mut report,
                        options,
                        event_index,
                        record.delta_us,
                        record.port_tag,
                        record.direction,
                        TimelineKind::Unknown { header, raw_len },
                    );
                }
            }
            Ok(DecodedDatagram::Data { frames, .. }) => {
                for frame in frames {
                    match frame.message {
                        DecodedMessage::Control(ctrl) => {
                            record_milestone(&mut report.milestones, ctrl.name(), record.delta_us);
                            record_control_finding(&mut report.handshake, &ctrl);
                            let event_index = next_significant_event_index(&mut report);
                            if options.packet_id.is_none()
                                && options.direction.matches(record.direction)
                            {
                                push_event(
                                    &mut report,
                                    options,
                                    event_index,
                                    record.delta_us,
                                    record.port_tag,
                                    record.direction,
                                    TimelineKind::Control(ctrl),
                                );
                            }
                        }
                        DecodedMessage::Application(payload) => {
                            let event_index = next_significant_event_index(&mut report);
                            if let Some(pz_id) = extract_pz_packet_id(&payload) {
                                let seq = next_pz_seq;
                                next_pz_seq = next_pz_seq.saturating_add(1);
                                let table = match record.direction {
                                    PacketDirection::ClientToServer => &mut report.c2s_pz_packets,
                                    PacketDirection::ServerToClient => &mut report.s2c_pz_packets,
                                };
                                table
                                    .entry(pz_id)
                                    .and_modify(|s| s.record(payload.len()))
                                    .or_insert_with(|| {
                                        PzPacketStats::first(record.delta_us, seq, &payload)
                                    });

                                let id_matches = options.packet_id.is_none_or(|want| want == pz_id);
                                if id_matches && options.direction.matches(record.direction) {
                                    push_event(
                                        &mut report,
                                        options,
                                        event_index,
                                        record.delta_us,
                                        record.port_tag,
                                        record.direction,
                                        TimelineKind::PzPacket {
                                            packet_id: pz_id,
                                            was_split: frame.was_split,
                                            split_parts: frame.split_parts,
                                            payload,
                                        },
                                    );
                                }
                            } else if options.packet_id.is_none()
                                && options.direction.matches(record.direction)
                            {
                                push_event(
                                    &mut report,
                                    options,
                                    event_index,
                                    record.delta_us,
                                    record.port_tag,
                                    record.direction,
                                    TimelineKind::ApplicationOther {
                                        was_split: frame.was_split,
                                        split_parts: frame.split_parts,
                                        payload,
                                    },
                                );
                            }
                        }
                    }
                }
            }
            Err(err) => {
                let event_index = next_significant_event_index(&mut report);
                if options.packet_id.is_none() && options.direction.matches(record.direction) {
                    push_event(
                        &mut report,
                        options,
                        event_index,
                        record.delta_us,
                        record.port_tag,
                        record.direction,
                        TimelineKind::DecodeError {
                            message: err.to_string(),
                            raw_len: record.payload.len(),
                        },
                    );
                }
            }
        }
    }

    let agg = decoder.stats();
    report.ack_datagrams = agg.ack_datagrams;
    report.nack_datagrams = agg.nack_datagrams;
    report.unknown_datagrams = agg.unknown_datagrams;
    report.decode_errors = agg.decode_errors;
    report.split_fragments_received = agg.split.fragments_received;
    report.split_packets_reassembled = agg.split.packets_reassembled;
    report.split_duplicates_ignored = agg.split.duplicates_ignored;
    report.split_expired = agg.split.expired;
    report.split_evicted = agg.split.evicted;
    report.split_in_flight = agg.split.in_flight;

    if let Some(collector) = m1_collector {
        report.m1_audit = Some(collector.finalize(path.to_path_buf(), agg));
    }

    Ok(report)
}

/// Extracts the Big-Endian `u16` Project Zomboid packet ID following marker `0x86`.
#[must_use]
pub fn extract_pz_packet_id(payload: &[u8]) -> Option<u16> {
    if payload.len() < 3 || payload.first().copied() != Some(ID_USER_PACKET_ENUM) {
        return None;
    }
    let hi = *payload.get(1)?;
    let lo = *payload.get(2)?;
    Some(u16::from_be_bytes([hi, lo]))
}

/// Formats an `InspectionReport` into human-readable CLI output according to `options`.
#[must_use]
pub fn format_report(report: &InspectionReport, options: &InspectOptions) -> String {
    let mut out = String::new();

    if options.check_m1
        && let Some(audit) = report.m1_audit.as_ref()
    {
        format_m1_audit_into(&mut out, audit);
    }

    if options.report {
        if !out.is_empty() {
            out.push('\n');
        }
        format_markdown_report_into(&mut out, report, options);
    }

    if options.show_summary() {
        if !out.is_empty() {
            out.push('\n');
        }
        format_summary(&mut out, report, options);
    }

    if options.show_timeline() {
        if !out.is_empty() {
            out.push('\n');
        }
        format_timeline(&mut out, report, options);
    }

    if options.raw_udp {
        if !out.is_empty() {
            out.push('\n');
        }
        format_raw_udp(&mut out, report, options);
    }

    out
}

/// Formats an `InspectionReport` as a copy-pasteable Markdown analysis report.
#[must_use]
pub fn format_markdown_report(report: &InspectionReport, options: &InspectOptions) -> String {
    let mut out = String::new();
    format_markdown_report_into(&mut out, report, options);
    out
}

fn format_markdown_report_into(
    out: &mut String,
    report: &InspectionReport,
    options: &InspectOptions,
) {
    let h = &report.header;
    let _ = writeln!(out, "# Barricade Capture Report\n");

    let _ = writeln!(out, "## 1. Capture Overview\n");
    let _ = writeln!(out, "- **File:** `{}`", report.capture_path.display());
    let _ = writeln!(
        out,
        "- **Format / Build Version:** `.barricadecap v{}` / PZ `{}`",
        h.format_version, h.target_build
    );
    let _ = writeln!(
        out,
        "- **Ports:** primary `{} -> {}`{}",
        h.primary_listen_port,
        h.primary_upstream_port,
        if h.aux_listen_port != 0 || h.aux_upstream_port != 0 {
            format!(", aux `{} -> {}`", h.aux_listen_port, h.aux_upstream_port)
        } else {
            String::new()
        }
    );
    let _ = writeln!(
        out,
        "- **Duration:** `{:.3} ms` (`{:.6} s`)",
        report.duration_us as f64 / 1_000.0,
        report.duration_us as f64 / 1_000_000.0
    );
    let _ = writeln!(
        out,
        "- **UDP Datagrams:** `total={}` (`C->S={}`, `S->C={}`, `pri={}`, `aux={}`, `bytes={}`)",
        report.total_datagrams,
        report.c2s_datagrams,
        report.s2c_datagrams,
        report.primary_datagrams,
        report.aux_datagrams,
        report.total_bytes
    );
    let _ = writeln!(
        out,
        "- **Split Reassembly:** `fragments={}`, `reassembled={}`, `duplicates={}`, `expired={}`, `evicted={}`, `in_flight={}`",
        report.split_fragments_received,
        report.split_packets_reassembled,
        report.split_duplicates_ignored,
        report.split_expired,
        report.split_evicted,
        report.split_in_flight
    );
    let _ = writeln!(
        out,
        "- **Reliability / Decode Errors:** `ACK={}`, `NACK={}`, `unknown={}`, `decode_errors={}`",
        report.ack_datagrams, report.nack_datagrams, report.unknown_datagrams, report.decode_errors
    );
    if options.redact {
        let _ = writeln!(
            out,
            "- **Redaction:** enabled (printable ASCII runs of length >= {REDACT_MIN_ASCII_RUN} masked)"
        );
    }

    let _ = writeln!(out, "\n## 2. RakNet Handshake Findings\n");
    let hs = &report.handshake;
    let proto_str = if hs.protocol_versions.is_empty() {
        "not observed".to_owned()
    } else {
        hs.protocol_versions
            .iter()
            .map(|v| format!("`{v}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(out, "- **Observed `protocol_version`:** {proto_str}");
    if !hs.incompatible_protocol_versions.is_empty() {
        let incompat = hs
            .incompatible_protocol_versions
            .iter()
            .map(|v| format!("`{v}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(out, "- **`IncompatibleProtocolVersion`:** {incompat}");
    }

    let reply1_str = if hs.reply1.is_empty() {
        "not observed".to_owned()
    } else {
        hs.reply1
            .iter()
            .map(|r| format!("`mtu={}, use_security={}`", r.mtu_size, r.use_security))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(out, "- **`OpenConnectionReply1`:** {reply1_str}");

    let reply2_str = if hs.reply2.is_empty() {
        "not observed".to_owned()
    } else {
        hs.reply2
            .iter()
            .map(|r| format!("`mtu={}, use_encryption={}`", r.mtu_size, r.use_encryption))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(out, "- **`OpenConnectionReply2`:** {reply2_str}");

    let nic_str = if hs.new_incoming_address_counts.is_empty() {
        "not observed".to_owned()
    } else {
        hs.new_incoming_address_counts
            .iter()
            .map(|n| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(
        out,
        "- **`NewIncomingConnection` address count:** {nic_str}"
    );

    if report.unknown_datagrams == 0 {
        let _ = writeln!(out, "- **Unknown / Non-RakNet UDP Packets:** `0`");
    } else {
        let _ = writeln!(
            out,
            "- **Unknown / Non-RakNet UDP Packets:** `{}` (showing {} sample(s))",
            report.unknown_datagrams,
            hs.unknown_samples.len()
        );
        for sample in &hs.unknown_samples {
            let preview = format_hex_preview(
                &sample.preview,
                sample.raw_len,
                options.redact,
                sample.preview_redact_mask,
            );
            let _ = writeln!(
                out,
                "  - `+{:.3}ms` `{}` `[{}]` header=`0x{:02x}` len=`{}` preview=`{}`",
                sample.delta_us as f64 / 1_000.0,
                dir_label(sample.direction),
                sample.port_tag.label(),
                sample.header,
                sample.raw_len,
                preview
            );
        }
    }

    let _ = writeln!(out, "\n## 3. Observed `0x86` Packet Table\n");
    let mut rows: Vec<(PacketDirection, u16, PzPacketStats)> = Vec::new();
    if options.direction.matches(PacketDirection::ClientToServer) {
        for (&id, &stat) in &report.c2s_pz_packets {
            if options.packet_id.is_none_or(|want| want == id) {
                rows.push((PacketDirection::ClientToServer, id, stat));
            }
        }
    }
    if options.direction.matches(PacketDirection::ServerToClient) {
        for (&id, &stat) in &report.s2c_pz_packets {
            if options.packet_id.is_none_or(|want| want == id) {
                rows.push((PacketDirection::ServerToClient, id, stat));
            }
        }
    }
    rows.sort_by_key(|(dir, id, stat)| {
        let dir_ord = match dir {
            PacketDirection::ClientToServer => 0u8,
            PacketDirection::ServerToClient => 1u8,
        };
        (stat.first_delta_us, stat.first_seen_seq, dir_ord, *id)
    });

    if rows.is_empty() {
        let _ = writeln!(out, "_No `0x86` game packets observed._");
    } else {
        let _ = writeln!(
            out,
            "| Dir | Packet ID (hex/dec) | Count | First Seen (ms) | Min..Max Len | First Sample Preview (up to 24 bytes hex) |"
        );
        let _ = writeln!(out, "| --- | --- | ---: | ---: | --- | --- |");
        for (dir, id, stat) in rows {
            let preview = format_hex_preview(
                stat.first_sample_bytes(),
                stat.first_sample_full_len,
                options.redact,
                stat.first_sample_redact_mask,
            );
            let _ = writeln!(
                out,
                "| `{}` | `0x{:04x}` ({}) | {} | {:.3} | {}..{} | `{}` |",
                dir_label(dir),
                id,
                id,
                stat.count,
                stat.first_delta_us as f64 / 1_000.0,
                stat.min_len,
                stat.max_len,
                preview
            );
        }
    }

    let _ = writeln!(out, "\n## 4. Initial Handshake & Login Sequence\n");
    let seq_events: &[TimelineEntry] =
        if !report.report_events.is_empty() || !options.show_timeline() {
            &report.report_events
        } else {
            let take = report.timeline.len().min(options.report_limit());
            report.timeline.get(..take).unwrap_or(&[])
        };

    if seq_events.is_empty() {
        let _ = writeln!(out, "_No significant protocol events captured._");
    } else {
        for entry in seq_events {
            let num = entry.event_index;
            let ms = entry.delta_us as f64 / 1_000.0;
            let dir = dir_label(entry.direction);
            let port = entry.port_tag.label();
            match &entry.kind {
                TimelineKind::Offline(pkt) => {
                    let _ = writeln!(
                        out,
                        "{num}. `+{ms:.3}ms` `{dir}` `[{port}]` **Offline** `{}`",
                        format_offline(pkt)
                    );
                }
                TimelineKind::Control(ctrl) => {
                    let _ = writeln!(
                        out,
                        "{num}. `+{ms:.3}ms` `{dir}` `[{port}]` **Control** `{}`",
                        format_control(ctrl)
                    );
                }
                TimelineKind::PzPacket {
                    packet_id,
                    was_split,
                    split_parts,
                    payload,
                } => {
                    let split_note = if *was_split {
                        format!(" `split={}`", split_parts.unwrap_or(0))
                    } else {
                        String::new()
                    };
                    let preview_len = payload.len().min(REPORT_PREVIEW_BYTES);
                    let mask = compute_preview_redact_mask(payload, 3);
                    let preview = format_hex_preview(
                        payload.get(..preview_len).unwrap_or(&[]),
                        payload.len(),
                        options.redact,
                        mask,
                    );
                    let _ = writeln!(
                        out,
                        "{num}. `+{ms:.3}ms` `{dir}` `[{port}]` **PZ `0x86`** `0x{packet_id:04x}` ({packet_id}) `len={}`{split_note} preview=`{preview}`",
                        payload.len()
                    );
                }
                TimelineKind::ApplicationOther {
                    was_split,
                    split_parts,
                    payload,
                } => {
                    let first = payload.first().copied().unwrap_or(0);
                    let split_note = if *was_split {
                        format!(" `split={}`", split_parts.unwrap_or(0))
                    } else {
                        String::new()
                    };
                    let preview_len = payload.len().min(REPORT_PREVIEW_BYTES);
                    let mask = compute_preview_redact_mask(payload, 0);
                    let preview = format_hex_preview(
                        payload.get(..preview_len).unwrap_or(&[]),
                        payload.len(),
                        options.redact,
                        mask,
                    );
                    let _ = writeln!(
                        out,
                        "{num}. `+{ms:.3}ms` `{dir}` `[{port}]` **App** `first=0x{first:02x}` `len={}`{split_note} preview=`{preview}`",
                        payload.len()
                    );
                }
                TimelineKind::Unknown { header, raw_len } => {
                    let _ = writeln!(
                        out,
                        "{num}. `+{ms:.3}ms` `{dir}` `[{port}]` **Unknown UDP** `header=0x{header:02x}` `len={raw_len}`"
                    );
                }
                TimelineKind::DecodeError { message, raw_len } => {
                    let _ = writeln!(
                        out,
                        "{num}. `+{ms:.3}ms` `{dir}` `[{port}]` **DecodeError** `len={raw_len}` `{message}`"
                    );
                }
            }
        }
        if report.report_total_events > seq_events.len() as u64 {
            if options.offset == 0 && options.event.is_none() {
                let _ = writeln!(
                    out,
                    "\n_Showing first {} of {} significant events (adjust with `--limit`)._",
                    seq_events.len(),
                    report.report_total_events
                );
            } else {
                let _ = writeln!(
                    out,
                    "\n_Showing {} of {} matching significant events (offset={})._",
                    seq_events.len(),
                    report.report_total_events,
                    options.offset
                );
            }
        }
    }
}

fn format_summary(out: &mut String, report: &InspectionReport, options: &InspectOptions) {
    let h = &report.header;
    let _ = writeln!(out, "=== Capture Summary ===");
    let _ = writeln!(out, "File:           {}", report.capture_path.display());
    let _ = writeln!(
        out,
        "Format / Build: .barricadecap v{} / PZ {}",
        h.format_version, h.target_build
    );
    let _ = writeln!(out, "Start Unix us:  {}", h.start_unix_us);
    let _ = writeln!(
        out,
        "Duration:       {:.6}s",
        report.duration_us as f64 / 1_000_000.0
    );
    let _ = writeln!(
        out,
        "Primary ports:  listen={} -> upstream={}",
        h.primary_listen_port, h.primary_upstream_port
    );
    if h.aux_listen_port != 0 || h.aux_upstream_port != 0 {
        let _ = writeln!(
            out,
            "Aux ports:      listen={} -> upstream={}",
            h.aux_listen_port, h.aux_upstream_port
        );
    }
    let _ = writeln!(
        out,
        "Datagrams:      total={} (C->S={}, S->C={}, pri={}, aux={}) bytes={}",
        report.total_datagrams,
        report.c2s_datagrams,
        report.s2c_datagrams,
        report.primary_datagrams,
        report.aux_datagrams,
        report.total_bytes
    );
    let _ = writeln!(
        out,
        "Reliability:    ACK={} NACK={} unknown={} decode_errors={}",
        report.ack_datagrams, report.nack_datagrams, report.unknown_datagrams, report.decode_errors
    );
    let _ = writeln!(
        out,
        "Split reasm:    fragments={} reassembled={} duplicates={} expired={} evicted={} in_flight={}",
        report.split_fragments_received,
        report.split_packets_reassembled,
        report.split_duplicates_ignored,
        report.split_expired,
        report.split_evicted,
        report.split_in_flight
    );

    let _ = writeln!(out, "\n--- Handshake & Control Milestones ---");
    if report.milestones.is_empty() {
        let _ = writeln!(out, "  (none)");
    } else {
        let mut ordered: Vec<(&&'static str, &MilestoneStat)> = report.milestones.iter().collect();
        ordered.sort_by_key(|(name, stat)| (stat.first_delta_us, **name));
        for (name, stat) in ordered {
            let _ = writeln!(
                out,
                "  {:<28} count={:<6} first={}",
                name,
                stat.count,
                format_delta(stat.first_delta_us)
            );
        }
    }

    if options.direction.matches(PacketDirection::ClientToServer) {
        format_pz_table(
            out,
            "PZ 0x86 Packets (C->S)",
            &report.c2s_pz_packets,
            options.packet_id,
        );
    }
    if options.direction.matches(PacketDirection::ServerToClient) {
        format_pz_table(
            out,
            "PZ 0x86 Packets (S->C)",
            &report.s2c_pz_packets,
            options.packet_id,
        );
    }
}

fn format_pz_table(
    out: &mut String,
    title: &str,
    table: &BTreeMap<u16, PzPacketStats>,
    packet_id_filter: Option<u16>,
) {
    let _ = writeln!(out, "\n--- {title} ---");
    let mut rows: Vec<(u16, PzPacketStats)> = table
        .iter()
        .filter(|&(&id, _)| packet_id_filter.is_none_or(|want| want == id))
        .map(|(&id, &stats)| (id, stats))
        .collect();
    if rows.is_empty() {
        let _ = writeln!(out, "  (none)");
        return;
    }
    rows.sort_by(|(id_a, a), (id_b, b)| b.count.cmp(&a.count).then_with(|| id_a.cmp(id_b)));
    let _ = writeln!(
        out,
        "  {:<14} {:>8} {:>8} {:>8} {:>9}",
        "Packet ID", "Count", "Min", "Max", "Avg"
    );
    for (id, stat) in rows {
        let label = format!("0x{id:04x} ({id})");
        let _ = writeln!(
            out,
            "  {:<14} {:>8} {:>8} {:>8} {:>9.1}",
            label,
            stat.count,
            stat.min_len,
            stat.max_len,
            stat.avg_len()
        );
    }
}

fn format_timeline(out: &mut String, report: &InspectionReport, options: &InspectOptions) {
    let _ = writeln!(out, "=== Decoded Timeline ===");
    if report.timeline.is_empty() {
        if let Some(want) = options.event {
            let _ = writeln!(
                out,
                "(event #{want} not found; total significant events: {})",
                report.total_significant_events
            );
        } else {
            let _ = writeln!(out, "(no matching timeline events)");
        }
        return;
    }

    let dump_hex = options.show_hex();
    let max_hex = options.effective_max_hex_bytes();

    for entry in &report.timeline {
        let num = entry.event_index;
        let ts = format_delta(entry.delta_us);
        let dir = dir_label(entry.direction);
        let port = entry.port_tag.label();
        match &entry.kind {
            TimelineKind::Offline(pkt) => {
                let _ = writeln!(
                    out,
                    "#{num} {ts} {dir} [{port}] Offline {}",
                    format_offline(pkt)
                );
            }
            TimelineKind::Control(ctrl) => {
                let _ = writeln!(
                    out,
                    "#{num} {ts} {dir} [{port}] Control {}",
                    format_control(ctrl)
                );
            }
            TimelineKind::PzPacket {
                packet_id,
                was_split,
                split_parts,
                payload,
            } => {
                let split_note = if *was_split {
                    format!(" split={}", split_parts.unwrap_or(0))
                } else {
                    String::new()
                };
                let _ = writeln!(
                    out,
                    "#{num} {ts} {dir} [{port}] PZ id=0x{packet_id:04x} ({packet_id}) len={}{split_note}",
                    payload.len()
                );
                if dump_hex {
                    if let (Some(&b0), Some(&b1), Some(&b2)) =
                        (payload.first(), payload.get(1), payload.get(2))
                    {
                        let _ = writeln!(out, "    hdr=[{b0:02x} {b1:02x} {b2:02x}]");
                    }
                    format_hex_dump(out, payload, max_hex, options.redact, 3);
                }
            }
            TimelineKind::ApplicationOther {
                was_split,
                split_parts,
                payload,
            } => {
                let first = payload.first().copied().unwrap_or(0);
                let split_note = if *was_split {
                    format!(" split={}", split_parts.unwrap_or(0))
                } else {
                    String::new()
                };
                let _ = writeln!(
                    out,
                    "#{num} {ts} {dir} [{port}] App first=0x{first:02x} len={}{split_note}",
                    payload.len()
                );
                if dump_hex {
                    format_hex_dump(out, payload, max_hex, options.redact, 0);
                }
            }
            TimelineKind::Unknown { header, raw_len } => {
                let _ = writeln!(
                    out,
                    "#{num} {ts} {dir} [{port}] Unknown header=0x{header:02x} len={raw_len}"
                );
            }
            TimelineKind::DecodeError { message, raw_len } => {
                let _ = writeln!(
                    out,
                    "#{num} {ts} {dir} [{port}] DecodeError len={raw_len} err={message}"
                );
            }
        }
    }

    if report.timeline_total_matched > report.timeline.len() as u64 {
        let _ = writeln!(
            out,
            "... showing {} of {} matching timeline events (offset={}, total_events={})",
            report.timeline.len(),
            report.timeline_total_matched,
            options.offset,
            report.total_significant_events
        );
    }
}

fn format_raw_udp(out: &mut String, report: &InspectionReport, options: &InspectOptions) {
    let _ = writeln!(out, "=== Raw UDP Datagrams ===");
    let dump_hex = options.show_hex();
    let max_hex = options.effective_max_hex_bytes();

    for entry in &report.raw_udp {
        let num = entry.datagram_index;
        let ts = format_delta(entry.delta_us);
        let dir = dir_label(entry.direction);
        let port = entry.port_tag.label();
        let first = entry.payload.first().copied().unwrap_or(0);
        let _ = writeln!(
            out,
            "#{num} {ts} {dir} [{port}] RAW len={} first=0x{first:02x}",
            entry.payload.len()
        );
        if dump_hex {
            format_hex_dump(out, &entry.payload, max_hex, options.redact, 0);
        }
    }

    if report.raw_udp_total_matched > report.raw_udp.len() as u64 {
        let _ = writeln!(
            out,
            "... showing {} of {} matching raw datagrams (offset={})",
            report.raw_udp.len(),
            report.raw_udp_total_matched,
            options.offset
        );
    }
}

pub(crate) fn format_offline(pkt: &OfflinePacket) -> String {
    match pkt {
        OfflinePacket::UnconnectedPing(p) => {
            format!(
                "UnconnectedPing time={} guid=0x{:016x}",
                p.time_ms, p.client_guid
            )
        }
        OfflinePacket::UnconnectedPong(p) => {
            format!(
                "UnconnectedPong time={} guid=0x{:016x} motd_len={}",
                p.time_ms,
                p.server_guid,
                p.motd.len()
            )
        }
        OfflinePacket::OpenConnectionRequest1(p) => {
            format!(
                "OpenConnectionRequest1 proto={} mtu={}",
                p.protocol_version, p.mtu_size
            )
        }
        OfflinePacket::OpenConnectionReply1(p) => {
            format!(
                "OpenConnectionReply1 guid=0x{:016x} security={} mtu={}",
                p.server_guid, p.use_security, p.mtu_size
            )
        }
        OfflinePacket::OpenConnectionRequest2(p) => {
            format!(
                "OpenConnectionRequest2 server={} mtu={} guid=0x{:016x}",
                p.server_address, p.mtu_size, p.client_guid
            )
        }
        OfflinePacket::OpenConnectionReply2(p) => {
            format!(
                "OpenConnectionReply2 guid=0x{:016x} client={} mtu={} enc={}",
                p.server_guid, p.client_address, p.mtu_size, p.use_encryption
            )
        }
        OfflinePacket::IncompatibleProtocolVersion(p) => {
            format!(
                "IncompatibleProtocolVersion proto={} guid=0x{:016x}",
                p.protocol_version, p.server_guid
            )
        }
    }
}

pub(crate) fn format_control(ctrl: &ConnectedControlPacket) -> String {
    match ctrl {
        ConnectedControlPacket::ConnectedPing { ping_time } => {
            format!("ConnectedPing time={ping_time}")
        }
        ConnectedControlPacket::ConnectedPong {
            ping_time,
            pong_time,
        } => format!("ConnectedPong ping={ping_time} pong={pong_time}"),
        ConnectedControlPacket::DetectLostConnections => "DetectLostConnections".to_owned(),
        ConnectedControlPacket::ConnectionRequest {
            client_guid,
            request_time,
            use_security,
        } => format!(
            "ConnectionRequest guid=0x{client_guid:016x} time={request_time} security={use_security}"
        ),
        ConnectedControlPacket::ConnectionRequestAccepted {
            client_address,
            system_index,
            internal_addresses,
            ..
        } => format!(
            "ConnectionRequestAccepted client={client_address} idx={system_index} internals={}",
            internal_addresses.len()
        ),
        ConnectedControlPacket::NewIncomingConnection {
            server_address,
            internal_addresses,
            ..
        } => format!(
            "NewIncomingConnection server={server_address} internals={}",
            internal_addresses.len()
        ),
        ConnectedControlPacket::DisconnectionNotification => "DisconnectionNotification".to_owned(),
    }
}

fn format_hex_dump(
    out: &mut String,
    payload: &[u8],
    max_bytes: usize,
    redact: bool,
    redact_start_offset: usize,
) {
    let shown_len = payload.len().min(max_bytes);
    let slice = payload.get(..shown_len).unwrap_or(&[]);
    let redact_mask = if redact {
        compute_redact_mask_vec(payload, shown_len, redact_start_offset)
    } else {
        Vec::new()
    };

    for (row_idx, chunk) in slice.chunks(16).enumerate() {
        let offset = row_idx * 16;
        let _ = write!(out, "    {offset:04x}: ");
        for i in 0..16 {
            if let Some(&b) = chunk.get(i) {
                if redact && redact_mask.get(offset + i).copied().unwrap_or(false) {
                    out.push_str("XX ");
                } else {
                    let _ = write!(out, "{b:02x} ");
                }
            } else {
                out.push_str("   ");
            }
        }
        out.push('|');
        for (i, &b) in chunk.iter().enumerate() {
            if redact && redact_mask.get(offset + i).copied().unwrap_or(false) {
                out.push('*');
            } else if is_printable_ascii(b) {
                out.push(char::from(b));
            } else {
                out.push('.');
            }
        }
        out.push_str("|\n");
    }
    if payload.len() > shown_len {
        let _ = writeln!(
            out,
            "    ... ({} more bytes omitted)",
            payload.len() - shown_len
        );
    }
}

#[inline]
const fn is_printable_ascii(b: u8) -> bool {
    b.is_ascii_graphic() || b == b' '
}

fn compute_redact_mask_vec(payload: &[u8], shown_len: usize, start_offset: usize) -> Vec<bool> {
    let shown = shown_len.min(payload.len());
    let mut mask = vec![false; shown];
    if start_offset >= shown {
        return mask;
    }

    // Scan up to REDACT_MIN_ASCII_RUN - 1 bytes past `shown` so runs straddling the preview
    // boundary are still detected and masked.
    let scan_end = payload
        .len()
        .min(shown.saturating_add(REDACT_MIN_ASCII_RUN - 1));
    let mut idx = start_offset;
    while idx < scan_end {
        if !payload.get(idx).copied().is_some_and(is_printable_ascii) {
            idx += 1;
            continue;
        }
        let run_start = idx;
        while idx < scan_end && payload.get(idx).copied().is_some_and(is_printable_ascii) {
            idx += 1;
        }
        if idx - run_start >= REDACT_MIN_ASCII_RUN {
            let mark_end = idx.min(shown);
            if let Some(target) = mask.get_mut(run_start..mark_end) {
                target.fill(true);
            }
        }
    }
    mask
}

pub(crate) fn compute_preview_redact_mask(payload: &[u8], start_offset: usize) -> u32 {
    let mask = compute_redact_mask_vec(payload, REPORT_PREVIEW_BYTES, start_offset);
    let mut bits = 0u32;
    for (idx, &redacted) in mask.iter().enumerate() {
        if redacted && idx < 32 {
            bits |= 1u32 << idx;
        }
    }
    bits
}

pub(crate) fn format_hex_preview(
    sample: &[u8],
    full_len: usize,
    redact: bool,
    redact_mask: u32,
) -> String {
    let mut out = String::with_capacity(sample.len().saturating_mul(3) + 4);
    for (idx, &b) in sample.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        if redact && idx < 32 && ((redact_mask >> idx) & 1) != 0 {
            out.push_str("XX");
        } else {
            let _ = write!(out, "{b:02x}");
        }
    }
    if full_len > sample.len() {
        out.push_str(" ...");
    }
    out
}

fn next_significant_event_index(report: &mut InspectionReport) -> u64 {
    report.total_significant_events = report.total_significant_events.saturating_add(1);
    report.total_significant_events
}

fn push_event(
    report: &mut InspectionReport,
    options: &InspectOptions,
    event_index: u64,
    delta_us: u64,
    port_tag: PortTag,
    direction: PacketDirection,
    kind: TimelineKind,
) {
    if options.event.is_some_and(|want| want != event_index) {
        return;
    }

    let matched_idx = report.timeline_total_matched;
    report.timeline_total_matched = report.timeline_total_matched.saturating_add(1);

    let want_report = options.report;
    if want_report {
        report.report_total_events = report.report_total_events.saturating_add(1);
    }

    let within_offset = matched_idx >= options.offset as u64;
    let store_timeline = options.show_timeline()
        && within_offset
        && options.limit.is_none_or(|lim| report.timeline.len() < lim);
    let store_report =
        want_report && within_offset && report.report_events.len() < options.report_limit();

    match (store_timeline, store_report) {
        (true, true) => {
            let entry = TimelineEntry {
                event_index,
                delta_us,
                port_tag,
                direction,
                kind,
            };
            report.report_events.push(entry.clone());
            report.timeline.push(entry);
        }
        (true, false) => {
            report.timeline.push(TimelineEntry {
                event_index,
                delta_us,
                port_tag,
                direction,
                kind,
            });
        }
        (false, true) => {
            report.report_events.push(TimelineEntry {
                event_index,
                delta_us,
                port_tag,
                direction,
                kind,
            });
        }
        (false, false) => {}
    }
}

fn push_unique<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn record_offline_finding(findings: &mut HandshakeFindings, pkt: &OfflinePacket) {
    match pkt {
        OfflinePacket::OpenConnectionRequest1(p) => {
            push_unique(&mut findings.protocol_versions, p.protocol_version);
        }
        OfflinePacket::IncompatibleProtocolVersion(p) => {
            push_unique(
                &mut findings.incompatible_protocol_versions,
                p.protocol_version,
            );
        }
        OfflinePacket::OpenConnectionReply1(p) => {
            push_unique(
                &mut findings.reply1,
                Reply1Finding {
                    mtu_size: p.mtu_size,
                    use_security: p.use_security,
                },
            );
        }
        OfflinePacket::OpenConnectionReply2(p) => {
            push_unique(
                &mut findings.reply2,
                Reply2Finding {
                    mtu_size: p.mtu_size,
                    use_encryption: p.use_encryption,
                },
            );
        }
        OfflinePacket::UnconnectedPing(_)
        | OfflinePacket::UnconnectedPong(_)
        | OfflinePacket::OpenConnectionRequest2(_) => {}
    }
}

fn record_control_finding(findings: &mut HandshakeFindings, ctrl: &ConnectedControlPacket) {
    if let ConnectedControlPacket::NewIncomingConnection {
        internal_addresses, ..
    } = ctrl
    {
        push_unique(
            &mut findings.new_incoming_address_counts,
            internal_addresses.len(),
        );
    }
}

pub(crate) fn format_delta(delta_us: u64) -> String {
    let secs = delta_us / 1_000_000;
    let rem_us = delta_us % 1_000_000;
    format!("[+{secs:02}.{rem_us:06}s]")
}

pub(crate) const fn dir_label(dir: PacketDirection) -> &'static str {
    match dir {
        PacketDirection::ClientToServer => "C->S",
        PacketDirection::ServerToClient => "S->C",
    }
}

fn record_milestone(
    milestones: &mut BTreeMap<&'static str, MilestoneStat>,
    name: &'static str,
    delta_us: u64,
) {
    milestones
        .entry(name)
        .and_modify(|m| {
            m.count = m.count.saturating_add(1);
            m.last_delta_us = delta_us;
        })
        .or_insert(MilestoneStat {
            count: 1,
            first_delta_us: delta_us,
            last_delta_us: delta_us,
        });
}

/// Parses a 1-based significant event index (`>= 1`).
pub fn parse_event_index(raw: &str) -> Result<u64, String> {
    let idx = raw
        .trim()
        .parse::<u64>()
        .map_err(|err| format!("invalid event index '{raw}': {err}"))?;
    if idx == 0 {
        return Err("event index is 1-based and must be >= 1".to_owned());
    }
    Ok(idx)
}

/// Parses a `u16` packet ID from decimal (`1`) or hexadecimal (`0x0001`).
pub fn parse_packet_id(raw: &str) -> Result<u16, String> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16).map_err(|err| format!("invalid hex packet id '{raw}': {err}"))
    } else {
        trimmed
            .parse::<u16>()
            .map_err(|err| format!("invalid decimal packet id '{raw}': {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_big_endian_pz_packet_id_after_0x86_marker() {
        assert_eq!(extract_pz_packet_id(&[0x86, 0x00, 0x01]), Some(1));
        assert_eq!(
            extract_pz_packet_id(&[0x86, 0x01, 0x02, 0xFF]),
            Some(0x0102)
        );
        assert_eq!(extract_pz_packet_id(&[0x86, 0x00]), None);
        assert_eq!(extract_pz_packet_id(&[0x85, 0x00, 0x01]), None);
    }

    #[test]
    fn parses_decimal_and_hex_packet_id_cli_values() {
        assert_eq!(parse_packet_id("1").unwrap(), 1);
        assert_eq!(parse_packet_id("0x002B").unwrap(), 43);
        assert_eq!(parse_packet_id("0X0007").unwrap(), 7);
        assert!(parse_packet_id("0x10000").is_err());
        assert!(parse_packet_id("abc").is_err());
    }

    #[test]
    fn parses_one_based_event_index_and_full_hex_limit() {
        assert_eq!(parse_event_index("1").unwrap(), 1);
        assert_eq!(parse_event_index("25").unwrap(), 25);
        assert!(parse_event_index("0").is_err());
        assert!(parse_event_index("abc").is_err());

        let default_opts = InspectOptions::default();
        assert_eq!(
            default_opts.effective_max_hex_bytes(),
            DEFAULT_MAX_HEX_BYTES
        );
        assert!(!default_opts.show_hex());

        let full_opts = InspectOptions {
            full_hex: true,
            ..InspectOptions::default()
        };
        assert!(full_opts.show_hex());
        assert_eq!(full_opts.effective_max_hex_bytes(), MAX_FULL_HEX_BYTES);

        let bounded_full = InspectOptions {
            full_hex: true,
            max_hex_bytes: 512,
            ..InspectOptions::default()
        };
        assert_eq!(bounded_full.effective_max_hex_bytes(), 512);
    }

    #[test]
    fn redacts_printable_ascii_runs_of_len_4_or_more_in_hex_and_ascii() {
        let mut payload = vec![0x86, 0x00, 0x01, 0x00, 0x05];
        payload.extend_from_slice(b"Alice");
        payload.extend_from_slice(&[0x00, b'O', b'K', 0x00]);

        let mask = compute_preview_redact_mask(&payload, 3);
        let preview = format_hex_preview(&payload, payload.len(), true, mask);
        assert_eq!(preview, "86 00 01 00 05 XX XX XX XX XX 00 4f 4b 00");

        let mut dump = String::new();
        format_hex_dump(&mut dump, &payload, 32, true, 3);
        assert!(dump.contains("86 00 01 00 05 XX XX XX XX XX 00 4f 4b 00"));
        assert!(dump.contains("|.....*****.OK.|"));
        assert!(!dump.contains("Alice"));
    }

    #[test]
    fn redaction_detects_ascii_runs_straddling_24_byte_preview_boundary() {
        let mut payload = vec![0x86, 0x00, 0x02];
        payload.extend_from_slice(&[0x00; 19]); // indices 3..22
        payload.extend_from_slice(b"SecretPath"); // indices 22..32 (straddles byte 24)

        let mask = compute_preview_redact_mask(&payload, 3);
        let preview = format_hex_preview(&payload[..24], payload.len(), true, mask);
        assert!(preview.ends_with("00 XX XX ..."));
        assert!(!preview.contains("53 65"));
    }
}
