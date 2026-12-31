//! Passive, socket-free RakNet 4.x decoder for proxy capture inspection.

use std::time::{Duration, Instant};

use barricade_core::ChannelId;
use bytes::Bytes;

use crate::ack::{AckRange, decode_ack_ranges};
use crate::datagram::{
    DataDatagram, DatagramHeaderKind, U24, WireReliability, classify_datagram_header,
};
use crate::split::{
    DEFAULT_MAX_INFLIGHT_SPLITS, DEFAULT_SPLIT_TIMEOUT, SplitReassembler, SplitStats,
};
use crate::wire::{ConnectedControlPacket, OfflinePacket};
use crate::{RakNetConfig, RakNetError};

/// Decoded inner payload of a reassembled connected frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedMessage {
    Control(ConnectedControlPacket),
    Application(Bytes),
}

/// One reassembled frame yielded from a connected RakNet data datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    pub reliability: WireReliability,
    pub reliable_index: Option<U24>,
    pub sequencing_index: Option<U24>,
    pub ordering_index: Option<U24>,
    pub ordering_channel: Option<ChannelId>,
    pub was_split: bool,
    pub split_parts: Option<u32>,
    pub message: DecodedMessage,
}

/// Structured result of passively decoding one raw UDP datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedDatagram {
    Offline(OfflinePacket),
    Ack {
        ranges: Vec<AckRange>,
        expanded_count: usize,
    },
    Nack {
        ranges: Vec<AckRange>,
        expanded_count: usize,
    },
    Data {
        flags: u8,
        sequence: U24,
        raw_frame_count: usize,
        frames: Vec<DecodedFrame>,
    },
    Unknown {
        header: u8,
        raw_len: usize,
    },
}

/// Cumulative counters reported by `PassiveRakNetDecoder`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PassiveDecoderStats {
    pub datagrams_decoded: u64,
    pub decode_errors: u64,
    pub ack_datagrams: u64,
    pub nack_datagrams: u64,
    pub unknown_datagrams: u64,
    pub split: SplitStats,
}

/// Stateless-socket passive RakNet decoder for one traffic direction (`C->S` or `S->C`).
///
/// Tracks bounded split-packet reassembly without sending ACKs or owning network state.
#[derive(Debug)]
pub struct PassiveRakNetDecoder {
    split: SplitReassembler,
    split_origin: Option<Instant>,
    datagrams_decoded: u64,
    decode_errors: u64,
    ack_datagrams: u64,
    nack_datagrams: u64,
    unknown_datagrams: u64,
}

impl Default for PassiveRakNetDecoder {
    fn default() -> Self {
        Self::new(RakNetConfig::default().max_split_packet_bytes)
    }
}

impl PassiveRakNetDecoder {
    #[must_use]
    pub fn new(max_split_packet_bytes: usize) -> Self {
        Self::with_split_limits(
            max_split_packet_bytes,
            DEFAULT_MAX_INFLIGHT_SPLITS,
            DEFAULT_SPLIT_TIMEOUT,
        )
    }

    #[must_use]
    pub fn with_split_limits(
        max_split_packet_bytes: usize,
        max_inflight: usize,
        split_timeout: Duration,
    ) -> Self {
        Self {
            split: SplitReassembler::new(max_split_packet_bytes, max_inflight, split_timeout),
            split_origin: None,
            datagrams_decoded: 0,
            decode_errors: 0,
            ack_datagrams: 0,
            nack_datagrams: 0,
            unknown_datagrams: 0,
        }
    }

    /// Decodes a raw UDP datagram using the current wall-clock instant for split expiration.
    pub fn decode(&mut self, datagram: &[u8]) -> Result<DecodedDatagram, RakNetError> {
        self.decode_at(datagram, Instant::now())
    }

    /// Decodes a raw UDP datagram at an explicit logical timestamp (ideal for offline captures).
    pub fn decode_at(
        &mut self,
        datagram: &[u8],
        now: Instant,
    ) -> Result<DecodedDatagram, RakNetError> {
        let result = self.decode_inner(datagram, now);
        match &result {
            Ok(decoded) => {
                self.datagrams_decoded = self.datagrams_decoded.saturating_add(1);
                match decoded {
                    DecodedDatagram::Ack { .. } => {
                        self.ack_datagrams = self.ack_datagrams.saturating_add(1);
                    }
                    DecodedDatagram::Nack { .. } => {
                        self.nack_datagrams = self.nack_datagrams.saturating_add(1);
                    }
                    DecodedDatagram::Unknown { .. } => {
                        self.unknown_datagrams = self.unknown_datagrams.saturating_add(1);
                    }
                    DecodedDatagram::Offline(_) | DecodedDatagram::Data { .. } => {}
                }
            }
            Err(_) => {
                self.decode_errors = self.decode_errors.saturating_add(1);
            }
        }
        result
    }

    fn split_elapsed(&mut self, now: Instant) -> Duration {
        let origin = *self.split_origin.get_or_insert(now);
        now.saturating_duration_since(origin)
    }

    /// Expires incomplete split groups older than the configured timeout.
    pub fn expire_splits(&mut self, now: Instant) -> usize {
        let elapsed = self.split_elapsed(now);
        self.split.expire(elapsed)
    }

    #[must_use]
    pub fn stats(&self) -> PassiveDecoderStats {
        PassiveDecoderStats {
            datagrams_decoded: self.datagrams_decoded,
            decode_errors: self.decode_errors,
            ack_datagrams: self.ack_datagrams,
            nack_datagrams: self.nack_datagrams,
            unknown_datagrams: self.unknown_datagrams,
            split: self.split.stats(),
        }
    }

    fn decode_inner(
        &mut self,
        datagram: &[u8],
        now: Instant,
    ) -> Result<DecodedDatagram, RakNetError> {
        let Some(&header) = datagram.first() else {
            return Err(RakNetError::MalformedPacket);
        };

        match classify_datagram_header(header) {
            DatagramHeaderKind::Offline(_) => match OfflinePacket::decode(datagram)? {
                Some(offline) => Ok(DecodedDatagram::Offline(offline)),
                None => Ok(DecodedDatagram::Unknown {
                    header,
                    raw_len: datagram.len(),
                }),
            },
            DatagramHeaderKind::Ack(_) => {
                let body = datagram.get(1..).ok_or(RakNetError::MalformedPacket)?;
                let (ranges, expanded_count) = decode_ack_ranges(body)?;
                Ok(DecodedDatagram::Ack {
                    ranges,
                    expanded_count,
                })
            }
            DatagramHeaderKind::Nack(_) => {
                let body = datagram.get(1..).ok_or(RakNetError::MalformedPacket)?;
                let (ranges, expanded_count) = decode_ack_ranges(body)?;
                Ok(DecodedDatagram::Nack {
                    ranges,
                    expanded_count,
                })
            }
            DatagramHeaderKind::Data(_) => {
                let parsed = DataDatagram::decode(datagram)?;
                let raw_frame_count = parsed.frames.len();
                let mut decoded_frames = Vec::with_capacity(raw_frame_count);

                for frame in parsed.frames {
                    let (payload, was_split, split_parts) = match frame.split {
                        Some(split_hdr) => {
                            let elapsed = self.split_elapsed(now);
                            let Some(assembled) =
                                self.split.push(split_hdr, frame.payload, elapsed)?
                            else {
                                continue;
                            };
                            (assembled, true, Some(split_hdr.count))
                        }
                        None => (frame.payload, false, None),
                    };

                    let message = match ConnectedControlPacket::decode(&payload)? {
                        Some(control) => DecodedMessage::Control(control),
                        None => DecodedMessage::Application(payload),
                    };

                    decoded_frames.push(DecodedFrame {
                        reliability: frame.reliability,
                        reliable_index: frame.reliable_index,
                        sequencing_index: frame.sequencing_index,
                        ordering_index: frame.ordering_index,
                        ordering_channel: frame.ordering_channel,
                        was_split,
                        split_parts,
                        message,
                    });
                }

                Ok(DecodedDatagram::Data {
                    flags: parsed.flags,
                    sequence: parsed.sequence,
                    raw_frame_count,
                    frames: decoded_frames,
                })
            }
            DatagramHeaderKind::Unknown(_) => Ok(DecodedDatagram::Unknown {
                header,
                raw_len: datagram.len(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datagram::{DATAGRAM_FLAG_DATA_DEFAULT, EncapsulatedFrame, SplitHeader};
    use crate::wire::ID_USER_PACKET_ENUM;

    #[test]
    fn passive_decoder_reassembles_split_application_payload() {
        let mut decoder = PassiveRakNetDecoder::new(65_536);
        let t0 = Instant::now();

        let dg0 = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: U24::new(0),
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::ReliableOrdered,
                reliable_index: Some(U24::new(0)),
                sequencing_index: None,
                ordering_index: Some(U24::new(0)),
                ordering_channel: Some(ChannelId(0)),
                split: Some(SplitHeader {
                    count: 2,
                    id: 7,
                    index: 0,
                }),
                payload: Bytes::from_static(&[ID_USER_PACKET_ENUM, 0x00, 0x01, 0xAA]),
            }],
        }
        .encode()
        .unwrap();

        let dg1 = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: U24::new(1),
            frames: vec![EncapsulatedFrame {
                reliability: WireReliability::ReliableOrdered,
                reliable_index: Some(U24::new(1)),
                sequencing_index: None,
                ordering_index: Some(U24::new(0)),
                ordering_channel: Some(ChannelId(0)),
                split: Some(SplitHeader {
                    count: 2,
                    id: 7,
                    index: 1,
                }),
                payload: Bytes::from_static(&[0xBB, 0xCC]),
            }],
        }
        .encode()
        .unwrap();

        let first = decoder.decode_at(&dg0, t0).unwrap();
        assert!(matches!(
            first,
            DecodedDatagram::Data {
                raw_frame_count: 1,
                ref frames,
                ..
            } if frames.is_empty()
        ));

        let second = decoder.decode_at(&dg1, t0).unwrap();
        match second {
            DecodedDatagram::Data { frames, .. } => {
                assert_eq!(frames.len(), 1);
                assert!(frames[0].was_split);
                assert_eq!(frames[0].split_parts, Some(2));
                assert_eq!(
                    frames[0].message,
                    DecodedMessage::Application(Bytes::from_static(&[
                        ID_USER_PACKET_ENUM,
                        0x00,
                        0x01,
                        0xAA,
                        0xBB,
                        0xCC
                    ]))
                );
            }
            other => panic!("unexpected decoded datagram: {other:?}"),
        }

        let stats = decoder.stats();
        assert_eq!(stats.datagrams_decoded, 2);
        assert_eq!(stats.decode_errors, 0);
        assert_eq!(stats.split.fragments_received, 2);
        assert_eq!(stats.split.packets_reassembled, 1);
    }
}
