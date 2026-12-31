//! Transparent UDP traffic recorder and passive `.barricadecap` analyzer for Project Zomboid 42.23.

pub mod audit;
pub mod bench;
pub mod capture;
mod decode;
pub mod diff;
pub mod inspect;
pub mod live;
pub mod relay;

pub use audit::{
    CheckStatus, M1AuditReport, M1CheckItem, PickupLoopAnomaly, audit_m1_capture, format_m1_audit,
};
pub use bench::{
    BenchConfig, BenchReport, ProcessSample, SoakTelemetry, format_bench_json, format_bench_text,
    run_bench,
};
pub use capture::{
    BARRICADECAP_HEADER_BYTES, BARRICADECAP_MAGIC, BARRICADECAP_RECORD_HEADER_BYTES,
    BARRICADECAP_VERSION, CaptureHeader, CaptureReader, CaptureRecord, CaptureWriter,
    MAX_CAPTURE_DATAGRAM_BYTES, PortTag, ProxyError,
};
pub use diff::{
    DEFAULT_DIFF_LIMIT, DiffOptions, DiffReport, HandshakeParity, MissingOrExtraPacket,
    SequenceDivergence, SharedPacketDiff, diff_captures, format_diff_report,
};
pub use inspect::{
    DEFAULT_MAX_HEX_BYTES, DEFAULT_REPORT_LIMIT, DirectionFilter, HandshakeFindings,
    InspectOptions, InspectionReport, MAX_FULL_HEX_BYTES, MilestoneStat, PzPacketStats,
    REPORT_PREVIEW_BYTES, RawUdpEntry, Reply1Finding, Reply2Finding, TimelineEntry, TimelineKind,
    UnknownUdpFinding, extract_pz_packet_id, format_markdown_report, format_report,
    inspect_capture, parse_event_index, parse_packet_id,
};
pub use live::LiveMonitor;
pub use relay::{RelayConfig, RelayShutdown, RelaySummary, RunningRelay, start_relay};
