//! Automated Milestone 1 capture checklist auditor (`barricade-proxy inspect --check-m1`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use barricade_core::PacketDirection;

use crate::capture::ProxyError;
use crate::inspect::{InspectOptions, InspectionReport, inspect_capture};

const ZNET_RAKVOICE_OPEN: u8 = 0x2C;
const ZNET_RAKVOICE_CONFIG: u8 = 0x2D;

const PZ_LOGIN: u16 = 0x0001;
const PZ_CREATE_PLAYER: u16 = 0x0005;
const PZ_PLAYER_CONNECT: u16 = 0x0006;
const PZ_CONNECTED_PLAYER: u16 = 0x0007;
const PZ_MOVEMENT_RELIABLE: u16 = 0x000D;
const PZ_SENT_CHUNK: u16 = 0x0028;
const PZ_REQUEST_DATA: u16 = 0x002B;
const PZ_ITEM_TRANSACTION: u16 = 0x0078;
const PZ_NET_TIMED_ACTION: u16 = 0x007A;
const PZ_ADD_ITEM_TO_CONTAINER: u16 = 0x007D;
const PZ_REMOVE_ITEM_FROM_CONTAINER: u16 = 0x007E;
const PZ_SYNC_ISO_OBJECT: u16 = 0x00C5;
const PZ_PLAYER_ROLE: u16 = 0x0130;

const PICKUP_LOOP_REPEAT_THRESHOLD: u32 = 3;
const MAX_TRACKED_PENDING_ITEMS: usize = 4_096;
// Bound the audit's work per sync packet, including extra IDs in Add stacks.
const MAX_CONTAINER_ITEM_IDS: usize = 1_024;

/// Outcome status for one Milestone 1 audit checklist row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Pass,
    Warn,
    Missing,
}

impl CheckStatus {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Warn => "WARN",
            Self::Missing => "MISSING",
        }
    }
}

/// One checklist row produced by `--check-m1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M1CheckItem {
    pub name: &'static str,
    pub status: CheckStatus,
    pub details: String,
}

/// Detected pickup-loop anomaly where `(player_id, item_id)` repeats `0x0078` more than 3 times
/// without receiving an intervening `S->C` `0x007E` or `0x007D`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickupLoopAnomaly {
    pub player_id: i16,
    pub item_id: i32,
    pub repeat_count: u32,
    pub first_delta_us: u64,
    pub last_delta_us: u64,
}

/// Structured result of `barricade-proxy inspect <FILE> --check-m1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct M1AuditReport {
    pub capture_path: PathBuf,
    pub checks: Vec<M1CheckItem>,
    pub pickup_loop_anomalies: Vec<PickupLoopAnomaly>,
}

impl M1AuditReport {
    /// Returns `true` when every check in the Milestone 1 checklist passed.
    #[must_use]
    pub fn all_passed(&self) -> bool {
        self.checks
            .iter()
            .all(|check| check.status == CheckStatus::Pass)
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingItemTx {
    count: u32,
    first_delta_us: u64,
    last_delta_us: u64,
}

/// Streaming collector invoked during `inspect_capture` to evaluate Milestone 1 invariants
/// without retaining full timeline payloads in memory.
#[derive(Debug, Default)]
pub(crate) struct M1AuditCollector {
    c2s_znet_2c: u64,
    s2c_znet_2d: u64,
    pending_item_txs: BTreeMap<(i16, i32), PendingItemTx>,
    anomalies: Vec<PickupLoopAnomaly>,
}

impl M1AuditCollector {
    pub(crate) fn record_app_other(&mut self, direction: PacketDirection, payload: &[u8]) {
        match (direction, payload.first().copied()) {
            (PacketDirection::ClientToServer, Some(ZNET_RAKVOICE_OPEN)) => {
                self.c2s_znet_2c = self.c2s_znet_2c.saturating_add(1);
            }
            (PacketDirection::ServerToClient, Some(ZNET_RAKVOICE_CONFIG)) => {
                self.s2c_znet_2d = self.s2c_znet_2d.saturating_add(1);
            }
            _ => {}
        }
    }

    pub(crate) fn record_pz_packet(
        &mut self,
        direction: PacketDirection,
        packet_id: u16,
        delta_us: u64,
        payload: &[u8],
    ) {
        match (direction, packet_id) {
            (PacketDirection::ClientToServer, PZ_ITEM_TRANSACTION) => {
                if let Some((state, player_id, item_id)) = parse_item_tx_request(payload)
                    && state == 1
                {
                    let key = (player_id, item_id);
                    if self.pending_item_txs.contains_key(&key)
                        || self.pending_item_txs.len() < MAX_TRACKED_PENDING_ITEMS
                    {
                        self.pending_item_txs
                            .entry(key)
                            .and_modify(|entry| {
                                entry.count = entry.count.saturating_add(1);
                                entry.last_delta_us = delta_us;
                            })
                            .or_insert(PendingItemTx {
                                count: 1,
                                first_delta_us: delta_us,
                                last_delta_us: delta_us,
                            });
                    }
                }
            }
            (PacketDirection::ServerToClient, PZ_REMOVE_ITEM_FROM_CONTAINER) => {
                if let Some(ids) = parse_remove_container_item_ids(payload) {
                    self.resolve_matching(ids);
                }
            }
            (PacketDirection::ServerToClient, PZ_ADD_ITEM_TO_CONTAINER) => {
                if let Some(ids) = parse_add_container_item_ids(payload) {
                    self.resolve_matching(ids);
                }
            }
            _ => {}
        }
    }

    fn resolve_matching(&mut self, mut ids: Vec<i32>) {
        ids.sort_unstable();
        let matched = self
            .pending_item_txs
            .extract_if(.., |&(_, id), _| ids.binary_search(&id).is_ok());
        for ((player_id, item_id), streak) in matched {
            if streak.count > PICKUP_LOOP_REPEAT_THRESHOLD {
                self.anomalies.push(PickupLoopAnomaly {
                    player_id,
                    item_id,
                    repeat_count: streak.count,
                    first_delta_us: streak.first_delta_us,
                    last_delta_us: streak.last_delta_us,
                });
            }
        }
    }

    pub(crate) fn finalize(mut self, report: &InspectionReport) -> M1AuditReport {
        for ((player_id, item_id), streak) in std::mem::take(&mut self.pending_item_txs) {
            if streak.count > PICKUP_LOOP_REPEAT_THRESHOLD {
                self.anomalies.push(PickupLoopAnomaly {
                    player_id,
                    item_id,
                    repeat_count: streak.count,
                    first_delta_us: streak.first_delta_us,
                    last_delta_us: streak.last_delta_us,
                });
            }
        }

        let checks = vec![
            check_decode_errors(report),
            check_handshake_and_znet(report, self.c2s_znet_2c, self.s2c_znet_2d),
            check_login_and_chunks(report),
            check_spawn_and_role(report),
            check_movement(report),
            check_door_toggle(report),
            check_item_transfer(report, &self.anomalies),
        ];

        M1AuditReport {
            capture_path: report.capture_path.clone(),
            checks,
            pickup_loop_anomalies: self.anomalies,
        }
    }
}

/// Passively inspects `path` and evaluates all Milestone 1 capture audit checks.
pub fn audit_m1_capture(path: &Path) -> Result<M1AuditReport, ProxyError> {
    let options = InspectOptions {
        summary: false,
        timeline: false,
        raw_udp: false,
        report: false,
        check_m1: true,
        ..InspectOptions::default()
    };
    let report = inspect_capture(path, &options)?;
    report.m1_audit.ok_or_else(|| {
        ProxyError::InvalidArgs("M1 audit was not populated during inspection".to_owned())
    })
}

/// Formats an `M1AuditReport` as a clean Markdown checklist (`PASS` / `WARN` / `MISSING`).
#[must_use]
pub fn format_m1_audit(audit: &M1AuditReport) -> String {
    let mut out = String::new();
    format_m1_audit_into(&mut out, audit);
    out
}

pub(crate) fn format_m1_audit_into(out: &mut String, audit: &M1AuditReport) {
    let pass_count = audit
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Pass)
        .count();
    let warn_count = audit
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Warn)
        .count();
    let missing_count = audit
        .checks
        .iter()
        .filter(|c| c.status == CheckStatus::Missing)
        .count();

    let _ = writeln!(out, "# Barricade Milestone 1 Capture Audit\n");
    let _ = writeln!(out, "- **File:** `{}`", audit.capture_path.display());
    let _ = writeln!(
        out,
        "- **Result:** `{pass_count} PASS` / `{warn_count} WARN` / `{missing_count} MISSING` (total `{}` checks)\n",
        audit.checks.len()
    );
    let _ = writeln!(out, "| Status | Check | Details |");
    let _ = writeln!(out, "| --- | --- | --- |");
    for check in &audit.checks {
        let _ = writeln!(
            out,
            "| `{}` | {} | {} |",
            check.status.label(),
            check.name,
            check.details
        );
    }

    if !audit.pickup_loop_anomalies.is_empty() {
        let _ = writeln!(out, "\n## Pickup-Loop Anomalies\n");
        for anomaly in &audit.pickup_loop_anomalies {
            let _ = writeln!(
                out,
                "- `player={}` `item_id=0x{:08x}` (`{}`) repeated `C->S 0x0078` **{}** times without `S->C 0x007E`/`0x007D` (`+{:.3}ms .. +{:.3}ms`)",
                anomaly.player_id,
                anomaly.item_id,
                anomaly.item_id,
                anomaly.repeat_count,
                anomaly.first_delta_us as f64 / 1_000.0,
                anomaly.last_delta_us as f64 / 1_000.0
            );
        }
    }
}

fn pkt_count(map: &BTreeMap<u16, crate::inspect::PzPacketStats>, id: u16) -> u64 {
    map.get(&id).map_or(0, |s| s.count)
}

fn check_decode_errors(report: &InspectionReport) -> M1CheckItem {
    let name = "Zero RakNet decode errors";
    if report.total_datagrams == 0 {
        return M1CheckItem {
            name,
            status: CheckStatus::Missing,
            details: "capture contains 0 datagrams".to_owned(),
        };
    }
    let status = if report.decode_errors == 0 && report.unknown_datagrams == 0 {
        CheckStatus::Pass
    } else {
        CheckStatus::Warn
    };
    M1CheckItem {
        name,
        status,
        details: format!(
            "`decode_errors={}`, `unknown_datagrams={}`, `split_reassembled={}`, `datagrams={}`",
            report.decode_errors,
            report.unknown_datagrams,
            report.split_packets_reassembled,
            report.total_datagrams
        ),
    }
}

fn check_handshake_and_znet(report: &InspectionReport, c2s_2c: u64, s2c_2d: u64) -> M1CheckItem {
    let name = "Handshake & 0x2c/0x2d RakVoice parity";
    let required_milestones = [
        "OpenConnectionRequest1",
        "OpenConnectionReply1",
        "OpenConnectionRequest2",
        "OpenConnectionReply2",
        "ConnectionRequest",
        "ConnectionRequestAccepted",
        "NewIncomingConnection",
    ];
    let present = required_milestones
        .iter()
        .filter(|&&m| report.milestones.contains_key(m))
        .count();
    let missing_hs: Vec<&str> = required_milestones
        .iter()
        .copied()
        .filter(|&m| !report.milestones.contains_key(m))
        .collect();

    let status = if present == 0 && c2s_2c == 0 && s2c_2d == 0 {
        CheckStatus::Missing
    } else if present == required_milestones.len() && c2s_2c > 0 && s2c_2d > 0 {
        CheckStatus::Pass
    } else {
        CheckStatus::Warn
    };

    let mut details = format!(
        "RakNet={present}/{}, `proto={:?}`, `0x2c C->S={c2s_2c}`, `0x2d S->C={s2c_2d}`",
        required_milestones.len(),
        report.handshake.protocol_versions
    );
    if !missing_hs.is_empty() {
        let _ = write!(details, "; missing handshake: `{}`", missing_hs.join(", "));
    }
    if c2s_2c == 0 || s2c_2d == 0 {
        let _ = write!(details, "; incomplete RakVoice `0x2c`/`0x2d` pair");
    }

    M1CheckItem {
        name,
        status,
        details,
    }
}

fn check_login_and_chunks(report: &InspectionReport) -> M1CheckItem {
    let name = "Login (0x0001) + RequestData (0x002B) + SentChunk (0x0028)";
    let login = pkt_count(&report.c2s_pz_packets, PZ_LOGIN);
    let req_s2c = pkt_count(&report.s2c_pz_packets, PZ_REQUEST_DATA);
    let req_c2s = pkt_count(&report.c2s_pz_packets, PZ_REQUEST_DATA);
    let chunks = pkt_count(&report.s2c_pz_packets, PZ_SENT_CHUNK);

    let status = if login == 0 && req_s2c == 0 && chunks == 0 {
        CheckStatus::Missing
    } else if login > 0 && req_s2c > 0 && chunks > 0 {
        CheckStatus::Pass
    } else {
        CheckStatus::Warn
    };

    M1CheckItem {
        name,
        status,
        details: format!(
            "`0x0001 C->S={login}`, `0x002B S->C={req_s2c}` (`C->S={req_c2s}`), `0x0028 S->C={chunks}`"
        ),
    }
}

fn check_spawn_and_role(report: &InspectionReport) -> M1CheckItem {
    let name = "CreatePlayer (0x0005) + PlayerConnect (0x0006) + ConnectedPlayer (0x0007) + PlayerRole (0x0130)";
    let cp_c2s = pkt_count(&report.c2s_pz_packets, PZ_CREATE_PLAYER);
    let cp_s2c = pkt_count(&report.s2c_pz_packets, PZ_CREATE_PLAYER);
    let pc_c2s = pkt_count(&report.c2s_pz_packets, PZ_PLAYER_CONNECT);
    let conn_s2c = pkt_count(&report.s2c_pz_packets, PZ_CONNECTED_PLAYER);
    let role_s2c = pkt_count(&report.s2c_pz_packets, PZ_PLAYER_ROLE);

    let status = if cp_c2s == 0 && cp_s2c == 0 && pc_c2s == 0 && conn_s2c == 0 && role_s2c == 0 {
        CheckStatus::Missing
    } else if cp_c2s > 0 && cp_s2c > 0 && pc_c2s > 0 && conn_s2c > 0 && role_s2c > 0 {
        CheckStatus::Pass
    } else {
        CheckStatus::Warn
    };

    M1CheckItem {
        name,
        status,
        details: format!(
            "`0x0005 C->S={cp_c2s}/S->C={cp_s2c}`, `0x0006 C->S={pc_c2s}`, `0x0007 S->C={conn_s2c}`, `0x0130 S->C={role_s2c}`"
        ),
    }
}

fn check_movement(report: &InspectionReport) -> M1CheckItem {
    let name = "Movement (0x000D) observed";
    let c2s = report.c2s_pz_packets.get(&PZ_MOVEMENT_RELIABLE);
    let s2c = pkt_count(&report.s2c_pz_packets, PZ_MOVEMENT_RELIABLE);
    match c2s {
        Some(stats) if stats.count > 0 => M1CheckItem {
            name,
            status: CheckStatus::Pass,
            details: format!(
                "`0x000D C->S={}` (`{}..{}B`), `S->C={s2c}`",
                stats.count, stats.min_len, stats.max_len
            ),
        },
        _ => M1CheckItem {
            name,
            status: CheckStatus::Missing,
            details: format!("`0x000D C->S=0`, `S->C={s2c}`"),
        },
    }
}

fn check_door_toggle(report: &InspectionReport) -> M1CheckItem {
    let name = "Door toggle (0x007A + 0x00C5) observed";
    let act_c2s = pkt_count(&report.c2s_pz_packets, PZ_NET_TIMED_ACTION);
    let act_s2c = pkt_count(&report.s2c_pz_packets, PZ_NET_TIMED_ACTION);
    let sync_s2c = pkt_count(&report.s2c_pz_packets, PZ_SYNC_ISO_OBJECT);
    let sync_c2s = pkt_count(&report.c2s_pz_packets, PZ_SYNC_ISO_OBJECT);

    let status = if act_c2s == 0 && act_s2c == 0 && sync_s2c == 0 && sync_c2s == 0 {
        CheckStatus::Missing
    } else if act_c2s > 0 && act_s2c > 0 && sync_s2c > 0 {
        CheckStatus::Pass
    } else {
        CheckStatus::Warn
    };

    M1CheckItem {
        name,
        status,
        details: format!(
            "`0x007A C->S={act_c2s}/S->C={act_s2c}`, `0x00C5 S->C={sync_s2c}/C->S={sync_c2s}`"
        ),
    }
}

fn check_item_transfer(report: &InspectionReport, anomalies: &[PickupLoopAnomaly]) -> M1CheckItem {
    let name = "Item transfer (0x0078 + 0x007E + 0x007D) & pickup-loop check";
    let tx_c2s = pkt_count(&report.c2s_pz_packets, PZ_ITEM_TRANSACTION);
    let tx_s2c = pkt_count(&report.s2c_pz_packets, PZ_ITEM_TRANSACTION);
    let rem_s2c = pkt_count(&report.s2c_pz_packets, PZ_REMOVE_ITEM_FROM_CONTAINER);
    let add_s2c = pkt_count(&report.s2c_pz_packets, PZ_ADD_ITEM_TO_CONTAINER);

    let status = if !anomalies.is_empty() {
        CheckStatus::Warn
    } else if tx_c2s == 0 && tx_s2c == 0 && rem_s2c == 0 && add_s2c == 0 {
        CheckStatus::Missing
    } else if tx_c2s > 0 && tx_s2c > 0 && rem_s2c > 0 && add_s2c > 0 {
        CheckStatus::Pass
    } else {
        CheckStatus::Warn
    };

    let mut details = format!(
        "`0x0078 C->S={tx_c2s}/S->C={tx_s2c}`, `0x007E S->C={rem_s2c}`, `0x007D S->C={add_s2c}`, `pickup_loops={}`",
        anomalies.len()
    );
    if !anomalies.is_empty() {
        let _ = write!(
            details,
            " (FLAGGED: repeated `0x0078` > {PICKUP_LOOP_REPEAT_THRESHOLD}x without `0x007E`/`0x007D`)"
        );
    }

    M1CheckItem {
        name,
        status,
        details,
    }
}

fn parse_item_tx_request(payload: &[u8]) -> Option<(u8, i16, i32)> {
    let state = *payload.get(4)?;
    let player_id = i16::from_be_bytes([*payload.get(5)?, *payload.get(6)?]);
    let has_item = *payload.get(10)?;
    if has_item == 0 {
        return None;
    }
    let item_slice = payload.get(11..15)?;
    let arr: [u8; 4] = item_slice.try_into().ok()?;
    Some((state, player_id, i32::from_be_bytes(arr)))
}

fn container_id_wire_len(payload: &[u8]) -> Option<usize> {
    let type_byte = *payload.get(3)?;
    let cid_len = match type_byte {
        0x00 => 1,
        0x01 | 0x03 => 12,
        0x02 | 0x04 | 0x06 => 14,
        0x05 => 18,
        0x07 => 3,
        0x08 => 7,
        0x09 => {
            let coordinate_count = usize::from(*payload.get(3 + 10)?);
            if coordinate_count > 127 {
                return None;
            }
            11usize.checked_add(coordinate_count.checked_mul(8)?)?
        }
        _ => return None,
    };
    let cid_end = 3usize.checked_add(cid_len)?;
    payload.get(3..cid_end)?;
    Some(cid_len)
}

fn container_entries(payload: &[u8]) -> Option<(usize, &[u8])> {
    let offset = 3 + container_id_wire_len(payload)?;
    let (count, entries) = payload.get(offset..)?.split_first_chunk::<2>()?;
    let count = usize::from(u16::from_be_bytes(*count));
    (1..=MAX_CONTAINER_ITEM_IDS)
        .contains(&count)
        .then_some((count, entries))
}

fn positive_i32(bytes: &[u8; 4]) -> Option<i32> {
    let value = i32::from_be_bytes(*bytes);
    (value > 0).then_some(value)
}

fn parse_remove_container_item_ids(payload: &[u8]) -> Option<Vec<i32>> {
    let (count, bytes) = container_entries(payload)?;
    let (ids, trailing) = bytes.as_chunks::<4>();
    if ids.len() != count || !trailing.is_empty() {
        return None;
    }
    ids.iter().map(positive_i32).collect()
}

fn take_positive_size(bytes: &mut &[u8]) -> Option<usize> {
    let (size, rest) = bytes.split_first_chunk()?;
    let size = usize::try_from(positive_i32(size)?).ok()?;
    *bytes = rest;
    Some(size)
}

fn parse_add_container_item_ids(payload: &[u8]) -> Option<Vec<i32>> {
    let (groups, mut bytes) = container_entries(payload)?;
    // Each group needs two i32 sizes and at least eight bytes of InventoryItem.
    if groups > bytes.len() / 16 {
        return None;
    }
    let mut ids = Vec::with_capacity(groups);
    for _ in 0..groups {
        let multiplicity = take_positive_size(&mut bytes)?;
        let item_len = take_positive_size(&mut bytes)?;
        if ids.len().checked_add(multiplicity)? > MAX_CONTAINER_ITEM_IDS || item_len < 8 {
            return None;
        }

        // Stack IDs follow the entire length-delimited item, including its class fields.
        let item = bytes.split_off(..item_len)?;
        let stack_ids = bytes.split_off(..(multiplicity - 1) * 4)?;
        let (registry_id, rest) = item.split_first_chunk::<2>()?;
        let (&reserved, rest) = rest.split_first()?;
        if i16::from_be_bytes(*registry_id) < 0 || reserved != 0xff {
            return None;
        }
        ids.push(positive_i32(rest.first_chunk()?)?);
        for id in stack_ids.as_chunks::<4>().0 {
            ids.push(positive_i32(id)?);
        }
    }
    bytes.is_empty().then_some(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::{
        BARRICADECAP_VERSION, CaptureHeader, CaptureRecord, CaptureWriter, PortTag,
    };
    use barricade_core::BuildVersion;
    use barricade_raknet::{
        ConnectedControlPacket, DATAGRAM_FLAG_DATA_DEFAULT, DataDatagram, EncapsulatedFrame,
        ID_USER_PACKET_ENUM, OfflinePacket, OpenConnectionReply1, OpenConnectionReply2,
        OpenConnectionRequest1, OpenConnectionRequest2, U24, WireReliability,
    };
    use bytes::Bytes;
    use std::fs;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn data_datagram(seq: u32, payload: Vec<u8>) -> Vec<u8> {
        DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: U24::new(seq),
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::Unreliable,
                reliable_index: None,
                sequencing_index: None,
                ordering_index: None,
                ordering_channel: None,
                split: None,
                payload: Bytes::from(payload),
            }],
        }
        .encode()
        .unwrap()
        .to_vec()
    }

    fn pz(id: u16, body: &[u8]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(3 + body.len());
        buf.push(ID_USER_PACKET_ENUM);
        buf.extend_from_slice(&id.to_be_bytes());
        buf.extend_from_slice(body);
        buf
    }

    fn item_tx_c2s(tx_id: u8, player_id: i16, item_id: i32) -> Vec<u8> {
        let mut body = Vec::new();
        body.push(tx_id);
        body.push(1); // Request
        body.extend_from_slice(&player_id.to_be_bytes());
        body.extend_from_slice(&[0, 0, 0]);
        body.push(1); // has_item_id
        body.extend_from_slice(&item_id.to_be_bytes());
        body.extend_from_slice(&[0x07, 0x00, 0x00, 0x07, 0x00, 0x00, 0x00]);
        pz(PZ_ITEM_TRANSACTION, &body)
    }

    fn remove_items_s2c(item_ids: &[i32]) -> Vec<u8> {
        let mut body = vec![0x07, 0, 0]; // PlayerInventory
        body.extend_from_slice(&(item_ids.len() as u16).to_be_bytes());
        for id in item_ids {
            body.extend_from_slice(&id.to_be_bytes());
        }
        pz(PZ_REMOVE_ITEM_FROM_CONTAINER, &body)
    }

    fn append_add_group(
        body: &mut Vec<u8>,
        registry_id: i16,
        item_id: i32,
        fields: &[u8],
        stack_ids: &[i32],
    ) {
        body.extend_from_slice(&(1 + stack_ids.len() as i32).to_be_bytes());
        body.extend_from_slice(&(7 + fields.len() as i32).to_be_bytes());
        body.extend_from_slice(&registry_id.to_be_bytes());
        body.push(0xff);
        body.extend_from_slice(&item_id.to_be_bytes());
        body.extend_from_slice(fields);
        for id in stack_ids {
            body.extend_from_slice(&id.to_be_bytes());
        }
    }

    fn add_item_s2c(item_id: i32) -> Vec<u8> {
        let mut body = vec![0x07, 0, 0, 0, 1]; // PlayerInventory, one group
        append_add_group(&mut body, 1, item_id, &[0], &[]);
        pz(PZ_ADD_ITEM_TO_CONTAINER, &body)
    }

    fn stacked_add_s2c() -> Vec<u8> {
        // Same two items as the protocol's stack_ids_follow_the_length_delimited_item.
        let mut body = vec![0x00, 0, 2]; // World sync, two groups
        let fields = [0x40, 2, 0, 0x20, 0, 0, 0, 0, 0];
        let with_condition = [0x44, 10, 2, 0, 0x20, 0, 0, 0, 0, 0];
        append_add_group(&mut body, 1, 25, &fields, &[26, 27]);
        append_add_group(&mut body, 2, 30, &with_condition, &[]);
        pz(PZ_ADD_ITEM_TO_CONTAINER, &body)
    }

    #[test]
    fn parses_fixed_and_variable_container_id_lengths_with_bounds_checks() {
        for (kind, len) in [
            (0x00, 1),
            (0x01, 12),
            (0x02, 14),
            (0x03, 12),
            (0x04, 14),
            (0x05, 18),
            (0x06, 14),
            (0x07, 3),
            (0x08, 7),
        ] {
            let mut packet = pz(PZ_REMOVE_ITEM_FROM_CONTAINER, &[kind]);
            packet.resize(3 + len, 0);
            assert_eq!(container_id_wire_len(&packet), Some(len), "kind {kind:#x}");
            packet.pop();
            assert_eq!(container_id_wire_len(&packet), None, "kind {kind:#x}");
        }

        let mut floor = vec![ID_USER_PACKET_ENUM, 0x00, 0x7E, 0x09];
        floor.resize(3 + 11, 0);
        floor[3 + 10] = 2;
        assert_eq!(container_id_wire_len(&floor), None);
        floor.resize(3 + 11 + 2 * 8, 0);
        assert_eq!(container_id_wire_len(&floor), Some(27));
        floor.truncate(3 + 11 + 2 * 8 - 1);
        assert_eq!(container_id_wire_len(&floor), None);
    }

    #[test]
    fn floor_accepts_127_coordinates_but_rejects_a_fully_present_128th() {
        for count in [127u8, 128] {
            let mut body = vec![0x09];
            body.resize(11 + usize::from(count) * 8, 0);
            body[10] = count;
            body.extend_from_slice(&1u16.to_be_bytes());
            body.extend_from_slice(&25i32.to_be_bytes());
            let packet = pz(PZ_REMOVE_ITEM_FROM_CONTAINER, &body);
            assert_eq!(
                parse_remove_container_item_ids(&packet),
                (count == 127).then_some(vec![25])
            );
        }
    }

    #[test]
    fn parses_item_ids_only_from_counted_container_item_records() {
        let item_id = 0x695B_F810i32;
        assert_eq!(
            parse_remove_container_item_ids(&remove_items_s2c(&[item_id, 25])),
            Some(vec![item_id, 25])
        );
        assert_eq!(
            parse_add_container_item_ids(&add_item_s2c(item_id)),
            Some(vec![item_id])
        );
    }

    #[test]
    fn stack_ids_follow_the_length_delimited_item() {
        assert_eq!(
            parse_add_container_item_ids(&stacked_add_s2c()),
            Some(vec![25, 26, 27, 30])
        );
    }

    #[test]
    fn rejects_empty_lists_and_flat_ids_in_add() {
        assert_eq!(
            parse_remove_container_item_ids(&remove_items_s2c(&[])),
            None
        );
        let empty = pz(PZ_ADD_ITEM_TO_CONTAINER, &[0, 0, 0]);
        assert_eq!(parse_add_container_item_ids(&empty), None);
        let flat = pz(PZ_ADD_ITEM_TO_CONTAINER, &[0, 0, 1, 0, 0, 0, 25]);
        assert_eq!(parse_add_container_item_ids(&flat), None);
    }

    #[test]
    fn rejects_negative_registry_ids_and_invalid_reserved_bytes() {
        for header in [[0xff, 0xff, 0xff], [0, 1, 0]] {
            let mut packet = add_item_s2c(25);
            packet[16..19].copy_from_slice(&header);
            assert_eq!(parse_add_container_item_ids(&packet), None);
        }
    }

    #[test]
    fn rejects_invalid_add_sizes_and_missing_stack_ids() {
        // The player container and group count end at byte 8 of the framed packet.
        for multiplicity in [-1i32, 0, 2, i32::MAX] {
            let mut packet = add_item_s2c(25);
            packet[8..12].copy_from_slice(&multiplicity.to_be_bytes());
            assert_eq!(
                parse_add_container_item_ids(&packet),
                None,
                "multiplicity {multiplicity}"
            );
        }
        for len in [-1i32, 0, 7, 9, i32::MAX] {
            let mut packet = add_item_s2c(25);
            packet[12..16].copy_from_slice(&len.to_be_bytes());
            assert_eq!(parse_add_container_item_ids(&packet), None, "length {len}");
        }
    }

    #[test]
    fn rejects_truncation_and_trailing_bytes_in_both_formats() {
        let mut add = stacked_add_s2c();
        for end in 0..add.len() {
            assert_eq!(
                parse_add_container_item_ids(&add[..end]),
                None,
                "Add at {end}"
            );
        }
        add.push(0);
        assert_eq!(parse_add_container_item_ids(&add), None);

        let mut remove = remove_items_s2c(&[25]);
        for end in 0..remove.len() {
            assert_eq!(
                parse_remove_container_item_ids(&remove[..end]),
                None,
                "Remove at {end}"
            );
        }
        remove.push(0);
        assert_eq!(parse_remove_container_item_ids(&remove), None);
    }

    #[test]
    fn rejects_nonpositive_primary_stack_and_removed_ids() {
        for id in [0, -1] {
            assert_eq!(parse_add_container_item_ids(&add_item_s2c(id)), None);
            let mut add = vec![0, 0, 1];
            append_add_group(&mut add, 1, 25, &[0], &[26, id]);
            assert_eq!(
                parse_add_container_item_ids(&pz(PZ_ADD_ITEM_TO_CONTAINER, &add)),
                None
            );

            let remove = remove_items_s2c(&[25, id]);
            assert_eq!(parse_remove_container_item_ids(&remove), None);
        }
    }

    #[test]
    fn limits_total_ids_across_add_groups_and_remove_entries() {
        for count in [MAX_CONTAINER_ITEM_IDS, MAX_CONTAINER_ITEM_IDS + 1] {
            let expected = (count == MAX_CONTAINER_ITEM_IDS).then_some(count);
            let mut add = vec![0, 0, 2];
            append_add_group(&mut add, 1, 25, &[0], &vec![26; count - 2]);
            append_add_group(&mut add, 2, 30, &[0], &[]);
            let added = parse_add_container_item_ids(&pz(PZ_ADD_ITEM_TO_CONTAINER, &add));
            assert_eq!(added.map(|ids| ids.len()), expected);

            let removed = parse_remove_container_item_ids(&remove_items_s2c(&vec![25; count]));
            assert_eq!(removed.map(|ids| ids.len()), expected);
        }
    }

    #[test]
    fn add_alone_resolves_only_primary_and_stack_ids() {
        let mut collector = M1AuditCollector::default();
        for id in [3, 16, 25, 26, 27, 30] {
            collector.record_pz_packet(
                PacketDirection::ClientToServer,
                PZ_ITEM_TRANSACTION,
                100,
                &item_tx_c2s(1, 7, id),
            );
        }
        collector.record_pz_packet(
            PacketDirection::ServerToClient,
            PZ_ADD_ITEM_TO_CONTAINER,
            200,
            &stacked_add_s2c(),
        );
        assert_eq!(
            collector
                .pending_item_txs
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            [(7, 3), (7, 16)]
        );
    }

    #[test]
    fn malformed_later_add_group_and_trailing_remove_leave_streak_pending() {
        let mut collector = M1AuditCollector::default();
        for tx in 1..=4 {
            collector.record_pz_packet(
                PacketDirection::ClientToServer,
                PZ_ITEM_TRANSACTION,
                u64::from(tx),
                &item_tx_c2s(tx, 7, 25),
            );
        }
        let mut add = vec![0, 0, 2];
        append_add_group(&mut add, 1, 25, &[0], &[26]);
        append_add_group(&mut add, 2, 30, &[], &[]); // Seven-byte item, missing flags.
        collector.record_pz_packet(
            PacketDirection::ServerToClient,
            PZ_ADD_ITEM_TO_CONTAINER,
            5,
            &pz(PZ_ADD_ITEM_TO_CONTAINER, &add),
        );
        let mut remove = remove_items_s2c(&[25]);
        remove.push(0);
        collector.record_pz_packet(
            PacketDirection::ServerToClient,
            PZ_REMOVE_ITEM_FROM_CONTAINER,
            6,
            &remove,
        );
        assert_eq!(
            collector.pending_item_txs.get(&(7, 25)).map(|tx| tx.count),
            Some(4)
        );
        assert!(collector.anomalies.is_empty());

        collector.record_pz_packet(
            PacketDirection::ServerToClient,
            PZ_REMOVE_ITEM_FROM_CONTAINER,
            7,
            &remove_items_s2c(&[42, 25]),
        );
        assert!(collector.pending_item_txs.is_empty());
        assert_eq!(collector.anomalies.len(), 1);
    }

    #[test]
    fn ignores_item_id_bytes_in_container_coordinates() {
        let remove_item_id = 0x1122_3344i32;
        let add_item_id = 0x5566_7788i32;
        let mut remove_body = vec![0x02];
        remove_body.extend_from_slice(&remove_item_id.to_be_bytes());
        remove_body.extend_from_slice(&[0; 9]); // Remaining WorldObject ContainerID bytes.
        remove_body.extend_from_slice(&1u16.to_be_bytes());
        remove_body.extend_from_slice(&25i32.to_be_bytes());
        let mut add_body = vec![0x02];
        add_body.extend_from_slice(&add_item_id.to_be_bytes());
        add_body.extend_from_slice(&[0; 9]); // Remaining WorldObject ContainerID bytes.
        add_body.extend_from_slice(&1u16.to_be_bytes());
        append_add_group(&mut add_body, 1, 30, &[0], &[]);

        let mut collector = M1AuditCollector::default();
        collector.record_pz_packet(
            PacketDirection::ClientToServer,
            PZ_ITEM_TRANSACTION,
            100,
            &item_tx_c2s(1, 7, remove_item_id),
        );
        collector.record_pz_packet(
            PacketDirection::ServerToClient,
            PZ_REMOVE_ITEM_FROM_CONTAINER,
            200,
            &pz(PZ_REMOVE_ITEM_FROM_CONTAINER, &remove_body),
        );
        collector.record_pz_packet(
            PacketDirection::ClientToServer,
            PZ_ITEM_TRANSACTION,
            300,
            &item_tx_c2s(2, 8, add_item_id),
        );
        collector.record_pz_packet(
            PacketDirection::ServerToClient,
            PZ_ADD_ITEM_TO_CONTAINER,
            400,
            &pz(PZ_ADD_ITEM_TO_CONTAINER, &add_body),
        );

        assert!(
            collector
                .pending_item_txs
                .contains_key(&(7, remove_item_id))
        );
        assert!(collector.pending_item_txs.contains_key(&(8, add_item_id)));
    }

    fn write_test_capture(tag: &str, records: &[(u64, PacketDirection, Vec<u8>)]) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "barricade_m1_audit_{tag}_{}_{}.barricadecap",
            std::process::id(),
            unique
        ));
        let header = CaptureHeader {
            format_version: BARRICADECAP_VERSION,
            target_build: BuildVersion::PZ_42_23,
            start_unix_us: 1_700_000_000_000_000,
            primary_listen_port: 16265,
            primary_upstream_port: 16261,
            aux_listen_port: 0,
            aux_upstream_port: 0,
        };
        let mut writer = CaptureWriter::create(&path, &header).unwrap();
        for (delta_us, direction, payload) in records {
            writer
                .write_record(&CaptureRecord {
                    delta_us: *delta_us,
                    port_tag: PortTag::Primary,
                    direction: *direction,
                    payload: payload.clone(),
                })
                .unwrap();
        }
        writer.finish().unwrap();
        path
    }

    #[test]
    fn passes_all_m1_checks_on_complete_clean_session_capture() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 16261);
        let mut c_seq = 0u32;
        let mut s_seq = 0u32;
        let mut next_c = |p: Vec<u8>| {
            let d = data_datagram(c_seq, p);
            c_seq += 1;
            d
        };
        let mut next_s = |p: Vec<u8>| {
            let d = data_datagram(s_seq, p);
            s_seq += 1;
            d
        };

        let item_id = 0x695B_F810i32;

        let records = vec![
            (
                10,
                PacketDirection::ClientToServer,
                OfflinePacket::OpenConnectionRequest1(OpenConnectionRequest1 {
                    protocol_version: 6,
                    mtu_size: 1464,
                })
                .encode()
                .unwrap()
                .to_vec(),
            ),
            (
                20,
                PacketDirection::ServerToClient,
                OfflinePacket::OpenConnectionReply1(OpenConnectionReply1 {
                    server_guid: 1,
                    use_security: false,
                    mtu_size: 1492,
                })
                .encode()
                .unwrap()
                .to_vec(),
            ),
            (
                30,
                PacketDirection::ClientToServer,
                OfflinePacket::OpenConnectionRequest2(OpenConnectionRequest2 {
                    server_address: addr,
                    mtu_size: 1492,
                    client_guid: 2,
                })
                .encode()
                .unwrap()
                .to_vec(),
            ),
            (
                40,
                PacketDirection::ServerToClient,
                OfflinePacket::OpenConnectionReply2(OpenConnectionReply2 {
                    server_guid: 1,
                    client_address: addr,
                    mtu_size: 1492,
                    use_encryption: false,
                })
                .encode()
                .unwrap()
                .to_vec(),
            ),
            (
                50,
                PacketDirection::ClientToServer,
                next_c(
                    ConnectedControlPacket::ConnectionRequest {
                        client_guid: 2,
                        request_time: 1,
                        use_security: false,
                    }
                    .encode()
                    .unwrap()
                    .to_vec(),
                ),
            ),
            (
                60,
                PacketDirection::ServerToClient,
                next_s(
                    ConnectedControlPacket::ConnectionRequestAccepted {
                        client_address: addr,
                        system_index: 0,
                        internal_addresses: vec![addr; 10],
                        request_time: 1,
                        reply_time: 2,
                    }
                    .encode()
                    .unwrap()
                    .to_vec(),
                ),
            ),
            (
                70,
                PacketDirection::ClientToServer,
                next_c(
                    ConnectedControlPacket::NewIncomingConnection {
                        server_address: addr,
                        internal_addresses: vec![addr; 10],
                        request_time: 2,
                        reply_time: 3,
                    }
                    .encode()
                    .unwrap()
                    .to_vec(),
                ),
            ),
            (
                80,
                PacketDirection::ClientToServer,
                next_c(vec![0x2C, 0, 0, 0, 0]),
            ),
            (90, PacketDirection::ServerToClient, next_s(vec![0x2D; 33])),
            (
                100,
                PacketDirection::ClientToServer,
                next_c(pz(PZ_LOGIN, b"login")),
            ),
            (
                110,
                PacketDirection::ServerToClient,
                next_s(pz(PZ_REQUEST_DATA, &[0x03, 0x00])),
            ),
            (
                120,
                PacketDirection::ServerToClient,
                next_s(pz(PZ_SENT_CHUNK, &[0x00; 32])),
            ),
            (
                130,
                PacketDirection::ClientToServer,
                next_c(pz(PZ_CREATE_PLAYER, &[0x00; 8])),
            ),
            (
                140,
                PacketDirection::ServerToClient,
                next_s(pz(PZ_CREATE_PLAYER, &[0x00; 8])),
            ),
            (
                150,
                PacketDirection::ClientToServer,
                next_c(pz(PZ_PLAYER_CONNECT, &[0x00, 0x0D])),
            ),
            (
                160,
                PacketDirection::ServerToClient,
                next_s(pz(PZ_CONNECTED_PLAYER, &[0x00; 16])),
            ),
            (
                170,
                PacketDirection::ServerToClient,
                next_s(pz(PZ_PLAYER_ROLE, &[0x00; 16])),
            ),
            (
                180,
                PacketDirection::ClientToServer,
                next_c(pz(PZ_MOVEMENT_RELIABLE, &[0x00; 39])),
            ),
            (
                190,
                PacketDirection::ClientToServer,
                next_c(pz(PZ_NET_TIMED_ACTION, &[0x00; 8])),
            ),
            (
                200,
                PacketDirection::ServerToClient,
                next_s(pz(PZ_NET_TIMED_ACTION, &[0x00; 8])),
            ),
            (
                210,
                PacketDirection::ServerToClient,
                next_s(pz(PZ_SYNC_ISO_OBJECT, &[0x00; 16])),
            ),
            (
                220,
                PacketDirection::ClientToServer,
                next_c(item_tx_c2s(1, 0, item_id)),
            ),
            (
                230,
                PacketDirection::ServerToClient,
                next_s(pz(PZ_ITEM_TRANSACTION, &[1, 2, 0, 0])),
            ),
            (
                240,
                PacketDirection::ServerToClient,
                next_s(remove_items_s2c(&[item_id])),
            ),
            (
                250,
                PacketDirection::ServerToClient,
                next_s(add_item_s2c(item_id)),
            ),
        ];

        let path = write_test_capture("clean_pass", &records);
        let audit = audit_m1_capture(&path).unwrap();
        assert!(audit.all_passed(), "audit: {audit:?}");
        assert!(audit.pickup_loop_anomalies.is_empty());

        let md = format_m1_audit(&audit);
        assert!(md.contains("`7 PASS` / `0 WARN` / `0 MISSING`"));
        assert!(!md.contains("Pickup-Loop Anomalies"));

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn flags_pickup_loop_when_same_player_and_item_repeat_over_three_times_without_sync() {
        let stuck_item = 0x55AA_1234i32;
        let records: Vec<(u64, PacketDirection, Vec<u8>)> = (0u8..4)
            .map(|i| {
                (
                    1_000 + u64::from(i) * 500,
                    PacketDirection::ClientToServer,
                    data_datagram(u32::from(i), item_tx_c2s(i + 1, 7, stuck_item)),
                )
            })
            .collect();

        let path = write_test_capture("pickup_loop", &records);
        let audit = audit_m1_capture(&path).unwrap();
        assert_eq!(audit.pickup_loop_anomalies.len(), 1);
        assert_eq!(audit.pickup_loop_anomalies[0].player_id, 7);
        assert_eq!(audit.pickup_loop_anomalies[0].item_id, stuck_item);
        assert_eq!(audit.pickup_loop_anomalies[0].repeat_count, 4);

        let item_check = audit
            .checks
            .iter()
            .find(|c| c.name.contains("Item transfer"))
            .unwrap();
        assert_eq!(item_check.status, CheckStatus::Warn);
        assert!(item_check.details.contains("pickup_loops=1"));

        let md = format_m1_audit(&audit);
        assert!(md.contains("## Pickup-Loop Anomalies"));
        assert!(md.contains("`player=7` `item_id=0x55aa1234`"));

        let _ = fs::remove_file(&path);
    }
}
