//! Lightweight passive real-time milestone monitor for `barricade-proxy run --live`.

use std::time::{Duration, Instant};

use barricade_core::PacketDirection;
use barricade_raknet::{ConnectedControlPacket, DecodedDatagram, DecodedMessage, OfflinePacket};

use crate::capture::CaptureRecord;
use crate::decode::DirectionDecoders;
use crate::inspect::{dir_label, extract_pz_packet_id, format_delta};

const ZNET_RAKVOICE_OPEN: u8 = 0x2C;
const ZNET_RAKVOICE_CONFIG: u8 = 0x2D;

const PZ_LOGIN: u16 = 0x0001;
const PZ_CREATE_PLAYER: u16 = 0x0005;
const PZ_PLAYER_CONNECT: u16 = 0x0006;
const PZ_CONNECTED_PLAYER: u16 = 0x0007;
const PZ_ITEM_TRANSACTION: u16 = 0x0078;
const PZ_NET_TIMED_ACTION: u16 = 0x007A;
const PZ_ADD_ITEM_TO_CONTAINER: u16 = 0x007D;
const PZ_REMOVE_ITEM_FROM_CONTAINER: u16 = 0x007E;
const PZ_SYNC_ISO_OBJECT: u16 = 0x00C5;
const PZ_PLAYER_ROLE: u16 = 0x0130;

/// Passive, non-blocking live traffic monitor decoding forwarded UDP records off the relay path.
pub struct LiveMonitor {
    decoders: DirectionDecoders,
    base_instant: Instant,
}

impl LiveMonitor {
    /// Creates a new passive live monitor with bounded RakNet split-packet reassembly.
    #[must_use]
    pub fn new(max_split_packet_bytes: usize) -> Self {
        Self {
            decoders: DirectionDecoders::new(max_split_packet_bytes),
            base_instant: Instant::now(),
        }
    }

    /// Passively decodes one captured datagram and returns concise console lines for key
    /// RakNet / ZNet / Milestone 1 PZ `0x86` events.
    pub fn process_record(&mut self, record: &CaptureRecord) -> Vec<String> {
        let mut lines = Vec::new();
        let ts = format_delta(record.delta_us);
        let dir = dir_label(record.direction);
        let port = record.port_tag.label();
        let logical_now = self.base_instant + Duration::from_micros(record.delta_us);
        let decoder = self.decoders.get_mut(record.port_tag, record.direction);

        match decoder.decode_at(&record.payload, logical_now) {
            Ok(DecodedDatagram::Offline(pkt)) => match pkt {
                OfflinePacket::OpenConnectionRequest1(p) => {
                    lines.push(format!(
                        "{ts} {dir} [{port}] RakNet OpenConnectionRequest1 proto={} mtu={}",
                        p.protocol_version, p.mtu_size
                    ));
                }
                OfflinePacket::OpenConnectionReply2(p) => {
                    lines.push(format!(
                        "{ts} {dir} [{port}] RakNet OpenConnectionReply2 mtu={} enc={}",
                        p.mtu_size, p.use_encryption
                    ));
                }
                OfflinePacket::IncompatibleProtocolVersion(p) => {
                    lines.push(format!(
                        "{ts} {dir} [{port}] RakNet IncompatibleProtocolVersion proto={}",
                        p.protocol_version
                    ));
                }
                OfflinePacket::UnconnectedPing(_)
                | OfflinePacket::UnconnectedPong(_)
                | OfflinePacket::OpenConnectionReply1(_)
                | OfflinePacket::OpenConnectionRequest2(_) => {}
            },
            Ok(DecodedDatagram::Data { frames, .. }) => {
                for frame in frames {
                    match frame.message {
                        DecodedMessage::Control(ctrl) => match ctrl {
                            ConnectedControlPacket::ConnectionRequestAccepted {
                                system_index,
                                ..
                            } => {
                                lines.push(format!(
                                    "{ts} {dir} [{port}] RakNet ConnectionRequestAccepted idx={system_index}"
                                ));
                            }
                            ConnectedControlPacket::NewIncomingConnection { .. } => {
                                lines.push(format!(
                                    "{ts} {dir} [{port}] RakNet NewIncomingConnection (connected)"
                                ));
                            }
                            ConnectedControlPacket::DisconnectionNotification => {
                                lines.push(format!(
                                    "{ts} {dir} [{port}] RakNet DisconnectionNotification"
                                ));
                            }
                            ConnectedControlPacket::ConnectionRequest { .. }
                            | ConnectedControlPacket::ConnectedPing { .. }
                            | ConnectedControlPacket::ConnectedPong { .. }
                            | ConnectedControlPacket::DetectLostConnections => {}
                        },
                        DecodedMessage::Application(payload) => {
                            if let Some(line) = format_application_milestone(
                                &ts,
                                dir,
                                port,
                                record.direction,
                                frame.was_split,
                                frame.split_parts,
                                &payload,
                            ) {
                                lines.push(line);
                            }
                        }
                    }
                }
            }
            Ok(
                DecodedDatagram::Ack { .. }
                | DecodedDatagram::Nack { .. }
                | DecodedDatagram::Unknown { .. },
            ) => {}
            Err(err) => {
                lines.push(format!(
                    "{ts} {dir} [{port}] RakNet DecodeError len={} ({err})",
                    record.payload.len()
                ));
            }
        }

        lines
    }
}

fn format_application_milestone(
    ts: &str,
    dir: &str,
    port: &str,
    direction: PacketDirection,
    was_split: bool,
    split_parts: Option<u32>,
    payload: &[u8],
) -> Option<String> {
    let Some(pz_id) = extract_pz_packet_id(payload) else {
        return match payload.first().copied() {
            Some(ZNET_RAKVOICE_OPEN) => Some(format!(
                "{ts} {dir} [{port}] ZNet 0x2c RakVoiceOpen len={}",
                payload.len()
            )),
            Some(ZNET_RAKVOICE_CONFIG) => Some(format!(
                "{ts} {dir} [{port}] ZNet 0x2d RakVoiceConfig len={}",
                payload.len()
            )),
            _ => None,
        };
    };

    let split_note = if was_split {
        format!(" split={}", split_parts.unwrap_or(0))
    } else {
        String::new()
    };

    match pz_id {
        PZ_LOGIN => Some(format!(
            "{ts} {dir} [{port}] 0x0001 Login len={}{split_note}",
            payload.len()
        )),
        PZ_CREATE_PLAYER => Some(format!(
            "{ts} {dir} [{port}] 0x0005 CreatePlayer len={}{split_note}",
            payload.len()
        )),
        PZ_PLAYER_CONNECT => {
            if let (Some(&slot), Some(&grid_w)) = (payload.get(3), payload.get(4)) {
                Some(format!(
                    "{ts} {dir} [{port}] 0x0006 PlayerConnect slot={slot} grid={grid_w}x{grid_w} len={}{split_note}",
                    payload.len()
                ))
            } else {
                Some(format!(
                    "{ts} {dir} [{port}] 0x0006 PlayerConnect len={}{split_note}",
                    payload.len()
                ))
            }
        }
        PZ_CONNECTED_PLAYER => Some(format!(
            "{ts} {dir} [{port}] 0x0007 ConnectedPlayer len={}{split_note}",
            payload.len()
        )),
        PZ_PLAYER_ROLE => Some(format!(
            "{ts} {dir} [{port}] 0x0130 PlayerRole len={}{split_note}",
            payload.len()
        )),
        PZ_NET_TIMED_ACTION => Some(format!(
            "{ts} {dir} [{port}] 0x007A NetTimedAction len={}{split_note}",
            payload.len()
        )),
        PZ_SYNC_ISO_OBJECT => Some(format!(
            "{ts} {dir} [{port}] 0x00C5 SyncIsoObject len={}{split_note}",
            payload.len()
        )),
        PZ_ITEM_TRANSACTION => Some(format_item_tx_live(ts, dir, port, direction, payload)),
        PZ_ADD_ITEM_TO_CONTAINER => Some(format!(
            "{ts} {dir} [{port}] 0x007D AddInventoryItemToContainer len={}{split_note}",
            payload.len()
        )),
        PZ_REMOVE_ITEM_FROM_CONTAINER => Some(format!(
            "{ts} {dir} [{port}] 0x007E RemoveInventoryItemFromContainer len={}{split_note}",
            payload.len()
        )),
        _ => None,
    }
}

fn format_item_tx_live(
    ts: &str,
    dir: &str,
    port: &str,
    direction: PacketDirection,
    payload: &[u8],
) -> String {
    if let (Some(&tx_id), Some(&state), Some(p_hi), Some(p_lo)) = (
        payload.get(3),
        payload.get(4),
        payload.get(5).copied(),
        payload.get(6).copied(),
    ) {
        let player_id = i16::from_be_bytes([p_hi, p_lo]);
        let state_name = match state {
            0 => "Reject",
            1 => "Request",
            2 => "Accept",
            3 => "Done",
            _ => "Other",
        };
        if payload.get(10).copied() == Some(1)
            && let Some(item_bytes) = payload.get(11..15)
            && let Ok(arr) = <[u8; 4]>::try_from(item_bytes)
        {
            let item_id = i32::from_be_bytes(arr);
            return format!(
                "{ts} {dir} [{port}] 0x0078 ItemTransaction tx={tx_id} state={state_name}({state}) player={player_id} item=0x{item_id:08x} len={}",
                payload.len()
            );
        }
        return format!(
            "{ts} {dir} [{port}] 0x0078 ItemTransaction tx={tx_id} state={state_name}({state}) player={player_id} dir={} len={}",
            dir_label(direction),
            payload.len()
        );
    }
    format!(
        "{ts} {dir} [{port}] 0x0078 ItemTransaction len={}",
        payload.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use barricade_raknet::{
        DATAGRAM_FLAG_DATA_DEFAULT, DataDatagram, EncapsulatedFrame, ID_USER_PACKET_ENUM,
        OpenConnectionRequest1, U24, WireReliability,
    };
    use bytes::Bytes;

    use crate::capture::PortTag;

    fn wrap_unreliable(payload: Vec<u8>, seq: u32) -> Vec<u8> {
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

    #[test]
    fn emits_concise_live_lines_for_key_milestones_and_skips_noise() {
        let mut monitor = LiveMonitor::new(1024 * 1024);

        let req1 = OfflinePacket::OpenConnectionRequest1(OpenConnectionRequest1 {
            protocol_version: 6,
            mtu_size: 1464,
        })
        .encode()
        .unwrap()
        .to_vec();
        let lines = monitor.process_record(&CaptureRecord {
            delta_us: 100_000,
            port_tag: PortTag::Primary,
            direction: PacketDirection::ClientToServer,
            payload: req1,
        });
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("RakNet OpenConnectionRequest1 proto=6 mtu=1464"));

        // Key PZ milestone: 0x0078 ItemTransaction
        let mut tx = vec![
            ID_USER_PACKET_ENUM,
            0x00,
            0x78,
            1, // tx_id
            1, // state=Request
            0x00,
            0x02, // player=2
            0,
            0,
            0,
            1, // has_item_id
        ];
        tx.extend_from_slice(&0x1234_5678i32.to_be_bytes());
        let lines = monitor.process_record(&CaptureRecord {
            delta_us: 200_000,
            port_tag: PortTag::Primary,
            direction: PacketDirection::ClientToServer,
            payload: wrap_unreliable(tx, 0),
        });
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0]
                .contains("0x0078 ItemTransaction tx=1 state=Request(1) player=2 item=0x12345678")
        );

        // High-frequency movement packet 0x000D is intentionally silent in --live mode
        let lines = monitor.process_record(&CaptureRecord {
            delta_us: 250_000,
            port_tag: PortTag::Primary,
            direction: PacketDirection::ClientToServer,
            payload: wrap_unreliable(vec![ID_USER_PACKET_ENUM, 0x00, 0x0D, 0, 0], 1),
        });
        assert!(lines.is_empty());

        // Disconnect milestone
        let disconn = ConnectedControlPacket::DisconnectionNotification
            .encode()
            .unwrap()
            .to_vec();
        let lines = monitor.process_record(&CaptureRecord {
            delta_us: 300_000,
            port_tag: PortTag::Primary,
            direction: PacketDirection::ClientToServer,
            payload: wrap_unreliable(disconn, 2),
        });
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("RakNet DisconnectionNotification"));
    }
}
