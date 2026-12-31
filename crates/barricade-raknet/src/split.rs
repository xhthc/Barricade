//! Bounded split-packet reassembler for RakNet 4.x fragmented frames.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use bytes::{Bytes, BytesMut};

use crate::RakNetError;
use crate::datagram::SplitHeader;

/// Default maximum concurrent incomplete split groups tracked per peer.
pub const DEFAULT_MAX_INFLIGHT_SPLITS: usize = 64;

/// Hard upper bound on fragment count per split packet.
pub const MAX_SPLIT_FRAGMENTS: u32 = 4096;

/// Default timeout after which an incomplete split group is expired.
pub const DEFAULT_SPLIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Cumulative diagnostics for a `SplitReassembler`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SplitStats {
    pub fragments_received: u64,
    pub packets_reassembled: u64,
    pub duplicates_ignored: u64,
    pub expired: u64,
    pub evicted: u64,
    pub in_flight: usize,
}

#[derive(Debug)]
struct SplitGroup {
    count: u32,
    created_at: Duration,
    order_seq: u64,
    total_bytes: usize,
    fragments: BTreeMap<u32, Bytes>,
}

/// Reassembles fragmented RakNet frames with strict byte, group count, and age limits.
#[derive(Debug)]
pub struct SplitReassembler {
    max_split_packet_bytes: usize,
    max_inflight: usize,
    split_timeout: Duration,
    next_order_seq: u64,
    groups: HashMap<u16, SplitGroup>,
    stats: SplitStats,
}

impl SplitReassembler {
    #[must_use]
    pub fn new(
        max_split_packet_bytes: usize,
        max_inflight: usize,
        split_timeout: Duration,
    ) -> Self {
        Self {
            max_split_packet_bytes,
            max_inflight: max_inflight.max(1),
            split_timeout,
            next_order_seq: 0,
            groups: HashMap::new(),
            stats: SplitStats::default(),
        }
    }

    #[must_use]
    pub fn with_max_bytes(max_split_packet_bytes: usize) -> Self {
        Self::new(
            max_split_packet_bytes,
            DEFAULT_MAX_INFLIGHT_SPLITS,
            DEFAULT_SPLIT_TIMEOUT,
        )
    }

    /// Expires incomplete split groups older than `split_timeout` relative to `now`.
    pub fn expire(&mut self, now: Duration) -> usize {
        let timeout = self.split_timeout;
        let before = self.groups.len();
        self.groups
            .retain(|_, group| now.saturating_sub(group.created_at) < timeout);
        let removed = before.saturating_sub(self.groups.len());
        self.stats.expired = self.stats.expired.saturating_add(removed as u64);
        self.stats.in_flight = self.groups.len();
        removed
    }

    /// Feeds one split fragment and returns the reassembled payload once all parts arrive.
    pub fn push(
        &mut self,
        header: SplitHeader,
        payload: Bytes,
        now: Duration,
    ) -> Result<Option<Bytes>, RakNetError> {
        if header.count == 0 || header.index >= header.count || payload.is_empty() {
            return Err(RakNetError::MalformedPacket);
        }
        let count_usize =
            usize::try_from(header.count).map_err(|_| RakNetError::SplitBufferOverflow)?;
        if header.count > MAX_SPLIT_FRAGMENTS || count_usize > self.max_split_packet_bytes {
            return Err(RakNetError::SplitBufferOverflow);
        }
        if payload.len() > self.max_split_packet_bytes {
            return Err(RakNetError::SplitBufferOverflow);
        }

        self.expire(now);
        self.stats.fragments_received = self.stats.fragments_received.saturating_add(1);

        if header.count == 1 {
            self.stats.packets_reassembled = self.stats.packets_reassembled.saturating_add(1);
            return Ok(Some(payload));
        }

        if !self.groups.contains_key(&header.id) {
            if self.groups.len() >= self.max_inflight {
                self.evict_oldest();
            }
            let order_seq = self.next_order_seq;
            self.next_order_seq = self.next_order_seq.wrapping_add(1);
            self.groups.insert(
                header.id,
                SplitGroup {
                    count: header.count,
                    created_at: now,
                    order_seq,
                    total_bytes: 0,
                    fragments: BTreeMap::new(),
                },
            );
            self.stats.in_flight = self.groups.len();
        }

        let Some(group) = self.groups.get_mut(&header.id) else {
            return Err(RakNetError::MalformedPacket);
        };

        if group.count != header.count {
            self.groups.remove(&header.id);
            self.stats.in_flight = self.groups.len();
            return Err(RakNetError::MalformedPacket);
        }

        if group.fragments.contains_key(&header.index) {
            self.stats.duplicates_ignored = self.stats.duplicates_ignored.saturating_add(1);
            return Ok(None);
        }

        let new_total = group
            .total_bytes
            .checked_add(payload.len())
            .ok_or(RakNetError::SplitBufferOverflow)?;
        if new_total > self.max_split_packet_bytes {
            self.groups.remove(&header.id);
            self.stats.in_flight = self.groups.len();
            return Err(RakNetError::SplitBufferOverflow);
        }

        group.total_bytes = new_total;
        group.fragments.insert(header.index, payload);

        if group.fragments.len() == count_usize {
            let Some(completed) = self.groups.remove(&header.id) else {
                return Err(RakNetError::MalformedPacket);
            };
            self.stats.in_flight = self.groups.len();
            let mut merged = BytesMut::with_capacity(completed.total_bytes);
            for (_, part) in completed.fragments {
                merged.extend_from_slice(&part);
            }
            self.stats.packets_reassembled = self.stats.packets_reassembled.saturating_add(1);
            return Ok(Some(merged.freeze()));
        }

        Ok(None)
    }

    #[must_use]
    pub fn in_flight_count(&self) -> usize {
        self.groups.len()
    }

    #[must_use]
    pub fn stats(&self) -> SplitStats {
        let mut stats = self.stats;
        stats.in_flight = self.groups.len();
        stats
    }

    fn evict_oldest(&mut self) {
        let oldest = self
            .groups
            .iter()
            .min_by_key(|(_, group)| (group.created_at, group.order_seq))
            .map(|(&id, _)| id);
        if let Some(id) = oldest {
            self.groups.remove(&id);
            self.stats.evicted = self.stats.evicted.saturating_add(1);
            self.stats.in_flight = self.groups.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr(id: u16, count: u32, index: u32) -> SplitHeader {
        SplitHeader { count, id, index }
    }

    #[test]
    fn reassembles_in_order_and_out_of_order_and_ignores_duplicates() {
        let mut asm = SplitReassembler::new(1024, 4, Duration::from_secs(5));
        let t0 = Duration::ZERO;

        // In-order
        assert_eq!(
            asm.push(hdr(1, 2, 0), Bytes::from_static(b"abc"), t0)
                .unwrap(),
            None
        );
        assert_eq!(
            asm.push(hdr(1, 2, 1), Bytes::from_static(b"def"), t0)
                .unwrap(),
            Some(Bytes::from_static(b"abcdef"))
        );

        // Out-of-order + duplicate
        assert_eq!(
            asm.push(hdr(2, 3, 2), Bytes::from_static(b"world"), t0)
                .unwrap(),
            None
        );
        assert_eq!(
            asm.push(hdr(2, 3, 2), Bytes::from_static(b"world"), t0)
                .unwrap(),
            None
        );
        assert_eq!(
            asm.push(hdr(2, 3, 0), Bytes::from_static(b"hello"), t0)
                .unwrap(),
            None
        );
        assert_eq!(
            asm.push(hdr(2, 3, 1), Bytes::from_static(b" "), t0)
                .unwrap(),
            Some(Bytes::from_static(b"hello world"))
        );

        let stats = asm.stats();
        assert_eq!(stats.packets_reassembled, 2);
        assert_eq!(stats.duplicates_ignored, 1);
        assert_eq!(stats.in_flight, 0);
    }

    #[test]
    fn rejects_invalid_and_oversized_splits() {
        let mut asm = SplitReassembler::new(16, 4, Duration::from_secs(5));
        let t0 = Duration::ZERO;

        assert!(matches!(
            asm.push(hdr(1, 0, 0), Bytes::from_static(b"a"), t0),
            Err(RakNetError::MalformedPacket)
        ));
        assert!(matches!(
            asm.push(hdr(1, 2, 2), Bytes::from_static(b"a"), t0),
            Err(RakNetError::MalformedPacket)
        ));

        // Exceeds max_split_packet_bytes (16)
        assert_eq!(
            asm.push(hdr(5, 2, 0), Bytes::from_static(b"0123456789"), t0)
                .unwrap(),
            None
        );
        assert!(matches!(
            asm.push(hdr(5, 2, 1), Bytes::from_static(b"0123456789"), t0),
            Err(RakNetError::SplitBufferOverflow)
        ));
        assert_eq!(asm.in_flight_count(), 0);
    }

    #[test]
    fn evicts_oldest_on_max_inflight_and_expires_timed_out_groups() {
        let mut asm = SplitReassembler::new(1024, 2, Duration::from_secs(2));
        let t0 = Duration::ZERO;

        asm.push(hdr(10, 2, 0), Bytes::from_static(b"a"), t0)
            .unwrap();
        asm.push(hdr(11, 2, 0), Bytes::from_static(b"b"), t0)
            .unwrap();
        assert_eq!(asm.in_flight_count(), 2);

        // Third group evicts oldest (id=10).
        asm.push(hdr(12, 2, 0), Bytes::from_static(b"c"), t0)
            .unwrap();
        assert_eq!(asm.in_flight_count(), 2);
        assert_eq!(asm.stats().evicted, 1);

        // Finishing id=10 now starts a fresh incomplete group rather than completing old data.
        assert_eq!(
            asm.push(hdr(10, 2, 1), Bytes::from_static(b"z"), t0)
                .unwrap(),
            None
        );
        assert_eq!(asm.stats().evicted, 2);

        // Expiration after timeout.
        let t_later = t0 + Duration::from_secs(3);
        let expired = asm.expire(t_later);
        assert_eq!(expired, 2);
        assert_eq!(asm.in_flight_count(), 0);
    }
}
