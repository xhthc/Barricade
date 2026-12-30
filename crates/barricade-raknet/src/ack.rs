//! Bounded RakNet 4.x ACK/NACK range-list codec.

use bytes::{BufMut, Bytes, BytesMut};

use crate::RakNetError;
use crate::datagram::{DATAGRAM_FLAG_ACK, DATAGRAM_FLAG_NACK, U24};
use crate::wire::read_u16_be;

/// Maximum range records allowed in a single ACK/NACK datagram.
pub const MAX_ACK_RECORDS: usize = 512;

/// Maximum total expanded sequence numbers allowed across all ranges in one ACK/NACK datagram.
pub const MAX_ACK_EXPANDED_SEQUENCES: usize = 4096;

/// Inclusive 24-bit sequence range `[start..=end]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AckRange {
    pub start: U24,
    pub end: U24,
}

impl AckRange {
    #[must_use]
    pub const fn single(seq: U24) -> Self {
        Self {
            start: seq,
            end: seq,
        }
    }

    #[must_use]
    pub const fn range(start: U24, end: U24) -> Self {
        Self { start, end }
    }

    /// Number of sequence numbers covered by this inclusive range (24-bit wrapping).
    #[must_use]
    pub const fn len(self) -> u32 {
        (self.end.value().wrapping_sub(self.start.value()) & U24::MASK) + 1
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        false
    }

    /// Returns `true` if `seq` falls inside `[start..=end]` in 24-bit wrapping order.
    #[must_use]
    pub const fn contains(self, seq: U24) -> bool {
        let span = self.end.value().wrapping_sub(self.start.value()) & U24::MASK;
        let offset = seq.value().wrapping_sub(self.start.value()) & U24::MASK;
        offset <= span
    }

    /// Iterates over every sequence number in this range (bounded by `MAX_ACK_EXPANDED_SEQUENCES`).
    pub fn iter(self) -> impl Iterator<Item = U24> {
        let count = (self.len() as usize).min(MAX_ACK_EXPANDED_SEQUENCES);
        let start = self.start;
        (0..count).map(move |i| start.wrapping_add(i as u32))
    }
}

/// Decodes ACK or NACK range records from the bytes immediately following the datagram flag byte.
///
/// Enforces strict upper bounds on both record count and total expanded sequence count so a
/// crafted range (e.g. `0..=0xFFFFFF`) cannot trigger OOM or CPU exhaustion.
pub fn decode_ack_ranges(bytes: &[u8]) -> Result<(Vec<AckRange>, usize), RakNetError> {
    if bytes.len() < 2 {
        return Err(RakNetError::MalformedPacket);
    }
    let record_count = usize::from(read_u16_be(bytes, 0)?);
    if record_count > MAX_ACK_RECORDS {
        return Err(RakNetError::PacketTooLarge);
    }
    // Each record is at least 4 bytes (1 flag + 3 start). Reject before allocating.
    let min_bytes = record_count
        .checked_mul(4)
        .and_then(|n| n.checked_add(2))
        .ok_or(RakNetError::PacketTooLarge)?;
    if min_bytes > bytes.len() {
        return Err(RakNetError::MalformedPacket);
    }

    let mut cursor = 2usize;
    let mut ranges = Vec::with_capacity(record_count);
    let mut expanded_total = 0usize;

    for _ in 0..record_count {
        let is_single = *bytes.get(cursor).ok_or(RakNetError::MalformedPacket)? != 0;
        cursor = cursor.checked_add(1).ok_or(RakNetError::MalformedPacket)?;
        let start = U24::decode(bytes, cursor)?;
        cursor = cursor.checked_add(3).ok_or(RakNetError::MalformedPacket)?;
        let range = if is_single {
            AckRange::single(start)
        } else {
            let end = U24::decode(bytes, cursor)?;
            cursor = cursor.checked_add(3).ok_or(RakNetError::MalformedPacket)?;
            AckRange::range(start, end)
        };
        let span = usize::try_from(range.len()).map_err(|_| RakNetError::PacketTooLarge)?;
        expanded_total = expanded_total
            .checked_add(span)
            .ok_or(RakNetError::PacketTooLarge)?;
        if expanded_total > MAX_ACK_EXPANDED_SEQUENCES {
            return Err(RakNetError::PacketTooLarge);
        }
        ranges.push(range);
    }

    Ok((ranges, expanded_total))
}

/// Encodes an ACK (`0xC0`) datagram from range records.
pub fn encode_ack(ranges: &[AckRange]) -> Result<Bytes, RakNetError> {
    encode_ack_ranges(DATAGRAM_FLAG_ACK, ranges)
}

/// Encodes a NACK (`0xA0`) datagram from range records.
pub fn encode_nack(ranges: &[AckRange]) -> Result<Bytes, RakNetError> {
    encode_ack_ranges(DATAGRAM_FLAG_NACK, ranges)
}

/// Encodes an ACK or NACK datagram with the specified header flag byte.
pub fn encode_ack_ranges(header: u8, ranges: &[AckRange]) -> Result<Bytes, RakNetError> {
    if ranges.len() > MAX_ACK_RECORDS {
        return Err(RakNetError::PacketTooLarge);
    }
    let count = u16::try_from(ranges.len()).map_err(|_| RakNetError::PacketTooLarge)?;
    let mut out = BytesMut::with_capacity(3 + ranges.len() * 7);
    out.put_u8(header);
    out.put_u16(count);
    for &range in ranges {
        if range.start == range.end {
            out.put_u8(1);
            range.start.encode(&mut out);
        } else {
            out.put_u8(0);
            range.start.encode(&mut out);
            range.end.encode(&mut out);
        }
    }
    Ok(out.freeze())
}

/// Coalesces a slice of sequence numbers into compact sorted `AckRange`s.
#[must_use]
pub fn coalesce_sequences(seqs: &[U24]) -> Vec<AckRange> {
    let Some(&anchor) = seqs.first() else {
        return Vec::new();
    };
    let mut sorted: Vec<U24> = seqs.to_vec();
    sorted.sort_by_key(|s| s.seq_diff(anchor));
    sorted.dedup();

    let mut ranges = Vec::new();
    let mut iter = sorted.into_iter();
    let Some(first) = iter.next() else {
        return ranges;
    };
    let mut start = first;
    let mut end = first;

    for seq in iter {
        if seq == end.next() {
            end = seq;
        } else {
            ranges.push(AckRange::range(start, end));
            start = seq;
            end = seq;
        }
    }
    ranges.push(AckRange::range(start, end));
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ack_single_contiguous_and_mixed_roundtrip() {
        let ranges = vec![
            AckRange::single(U24::new(5)),
            AckRange::range(U24::new(10), U24::new(14)),
            AckRange::single(U24::new(20)),
            AckRange::range(U24::new(U24::MASK), U24::new(2)),
        ];

        let wire = encode_ack(&ranges).unwrap();
        assert_eq!(wire[0], DATAGRAM_FLAG_ACK);
        let (decoded, total) = decode_ack_ranges(&wire[1..]).unwrap();
        assert_eq!(decoded, ranges);
        assert_eq!(total, 1 + 5 + 1 + 4);

        let nack_wire = encode_nack(&ranges).unwrap();
        assert_eq!(nack_wire[0], DATAGRAM_FLAG_NACK);
        let (decoded_nack, _) = decode_ack_ranges(&nack_wire[1..]).unwrap();
        assert_eq!(decoded_nack, ranges);
    }

    #[test]
    fn ack_rejects_dos_oversized_range_and_inverted_range() {
        // Range 0..=0xFFFFFF expands to 16M entries -> must reject!
        let mut huge = BytesMut::new();
        huge.put_u16(1);
        huge.put_u8(0); // range
        U24::new(0).encode(&mut huge);
        U24::new(U24::MASK).encode(&mut huge);
        assert!(matches!(
            decode_ack_ranges(&huge),
            Err(RakNetError::PacketTooLarge)
        ));

        // Inverted non-wrapping range (100..=50) wraps across ~16M entries -> must reject!
        let mut inverted = BytesMut::new();
        inverted.put_u16(1);
        inverted.put_u8(0);
        U24::new(100).encode(&mut inverted);
        U24::new(50).encode(&mut inverted);
        assert!(matches!(
            decode_ack_ranges(&inverted),
            Err(RakNetError::PacketTooLarge)
        ));

        // Declared record count exceeds payload bytes -> must reject without OOM!
        let forged_count = [0x01, 0x00, 0x01, 0x00, 0x00, 0x00];
        assert!(matches!(
            decode_ack_ranges(&forged_count),
            Err(RakNetError::MalformedPacket)
        ));
    }

    #[test]
    fn coalesce_sequences_merges_contiguous_and_wraparound() {
        let seqs = [
            U24::new(1),
            U24::new(U24::MASK),
            U24::new(0),
            U24::new(10),
            U24::new(0),
            U24::new(11),
        ];
        let ranges = coalesce_sequences(&seqs);
        assert_eq!(
            ranges,
            vec![
                AckRange::range(U24::new(U24::MASK), U24::new(1)),
                AckRange::range(U24::new(10), U24::new(11)),
            ]
        );
        assert!(ranges[0].contains(U24::ZERO));
        assert!(!ranges[0].contains(U24::new(2)));
    }
}
