//! Deterministic client-side UDP packet-loss and jitter simulation for `barricade-proxy bench`.

use std::cmp::Ordering;
use std::collections::BinaryHeap;

use bytes::Bytes;

/// Maximum supported simulated one-way packet loss percentage (`50.0%`).
pub const MAX_WAN_LOSS_PCT: f64 = 50.0;
/// Maximum supported simulated one-way jitter in milliseconds (`500 ms`).
pub const MAX_WAN_JITTER_MS: u64 = 500;
/// Maximum queued delayed datagrams per direction to keep memory bounded under burst traffic.
const MAX_QUEUED_DATAGRAMS: usize = 8_192;

const TX_SEED_SALT: u64 = 0xD6E8_FEB8_6659_FD93;
const RX_SEED_SALT: u64 = 0xA5A3_564E_27F8_862D;
const LOSS_PPM_SCALE: f64 = 10_000.0;
const LOSS_PPM_DENOM: u64 = 1_000_000;

/// Outcome of passing one datagram through the simulated WAN link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WanDecision {
    Drop,
    Deliver { delay_ms: u64 },
}

/// Cumulative WAN impairment counters recorded by one benchmark client.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct WanStats {
    pub dropped_tx: u64,
    pub dropped_rx: u64,
    pub delayed_tx: u64,
    pub delayed_rx: u64,
}

/// Deterministic Xorshift64* PRNG for repeatable loss and jitter schedules.
#[derive(Debug, Clone)]
struct Xorshift64Star {
    state: u64,
}

impl Xorshift64Star {
    fn new(seed: u64) -> Self {
        let initial = seed ^ 0x9E37_79B9_7F4A_7C15;
        let mut rng = Self {
            state: if initial == 0 { 1 } else { initial },
        };
        let _ = rng.next_u64();
        rng
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

/// Deterministic per-client WAN packet loss and jitter simulator.
#[derive(Debug, Clone)]
pub(super) struct WanImpairment {
    loss_ppm: u64,
    jitter_ms: u64,
    tx_rng: Xorshift64Star,
    rx_rng: Xorshift64Star,
    stats: WanStats,
}

impl WanImpairment {
    /// Creates a deterministic impairment schedule for `client_index`.
    pub(super) fn new(client_index: usize, loss_pct: f64, jitter_ms: u64) -> Self {
        let clamped_loss = if loss_pct.is_finite() {
            loss_pct.clamp(0.0, MAX_WAN_LOSS_PCT)
        } else {
            0.0
        };
        let loss_ppm = (clamped_loss * LOSS_PPM_SCALE).round() as u64;
        let idx = (client_index as u64).wrapping_add(1);
        Self {
            loss_ppm,
            jitter_ms: jitter_ms.min(MAX_WAN_JITTER_MS),
            tx_rng: Xorshift64Star::new(idx.wrapping_mul(TX_SEED_SALT)),
            rx_rng: Xorshift64Star::new(idx.wrapping_mul(RX_SEED_SALT)),
            stats: WanStats::default(),
        }
    }

    /// Returns `true` when neither packet loss nor jitter is enabled.
    pub(super) fn is_disabled(&self) -> bool {
        self.loss_ppm == 0 && self.jitter_ms == 0
    }

    /// Evaluates one outbound datagram.
    pub(super) fn decide_tx(&mut self) -> WanDecision {
        let decision = decide_with_rng(self.loss_ppm, self.jitter_ms, &mut self.tx_rng);
        match decision {
            WanDecision::Drop => {
                self.stats.dropped_tx = self.stats.dropped_tx.saturating_add(1);
            }
            WanDecision::Deliver { delay_ms } if delay_ms > 0 => {
                self.stats.delayed_tx = self.stats.delayed_tx.saturating_add(1);
            }
            WanDecision::Deliver { .. } => {}
        }
        decision
    }

    /// Evaluates one inbound datagram.
    pub(super) fn decide_rx(&mut self) -> WanDecision {
        let decision = decide_with_rng(self.loss_ppm, self.jitter_ms, &mut self.rx_rng);
        match decision {
            WanDecision::Drop => {
                self.stats.dropped_rx = self.stats.dropped_rx.saturating_add(1);
            }
            WanDecision::Deliver { delay_ms } if delay_ms > 0 => {
                self.stats.delayed_rx = self.stats.delayed_rx.saturating_add(1);
            }
            WanDecision::Deliver { .. } => {}
        }
        decision
    }

    /// Returns cumulative drop/delay statistics for this client.
    pub(super) fn stats(&self) -> WanStats {
        self.stats
    }
}

fn decide_with_rng(loss_ppm: u64, jitter_ms: u64, rng: &mut Xorshift64Star) -> WanDecision {
    if loss_ppm > 0 && (rng.next_u64() % LOSS_PPM_DENOM) < loss_ppm {
        return WanDecision::Drop;
    }
    if jitter_ms == 0 {
        return WanDecision::Deliver { delay_ms: 0 };
    }
    let span = jitter_ms.saturating_add(1);
    let delay_ms = rng.next_u64() % span;
    WanDecision::Deliver { delay_ms }
}

/// One datagram queued for delayed delivery at `due_ms` relative to client start.
#[derive(Debug, Clone, Eq, PartialEq)]
struct DelayedEntry {
    due_ms: u64,
    seq: u64,
    payload: Bytes,
}

impl Ord for DelayedEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reverse ordering so BinaryHeap yields the earliest due_ms first.
        other
            .due_ms
            .cmp(&self.due_ms)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for DelayedEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Bounded min-heap queue of jitter-delayed datagrams keyed by relative millisecond timestamps.
#[derive(Debug, Default)]
pub(super) struct DelayQueue {
    heap: BinaryHeap<DelayedEntry>,
    next_seq: u64,
}

impl DelayQueue {
    /// Schedules `payload` for delivery at `due_ms`. Returns `false` if the queue is at capacity.
    pub(super) fn push(&mut self, due_ms: u64, payload: Bytes) -> bool {
        if self.heap.len() >= MAX_QUEUED_DATAGRAMS {
            return false;
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.heap.push(DelayedEntry {
            due_ms,
            seq,
            payload,
        });
        true
    }

    /// Returns the earliest scheduled delivery timestamp in milliseconds, if any.
    pub(super) fn next_due_ms(&self) -> Option<u64> {
        self.heap.peek().map(|entry| entry.due_ms)
    }

    /// Pops the next payload whose `due_ms <= now_ms`.
    pub(super) fn pop_due(&mut self, now_ms: u64) -> Option<Bytes> {
        if self.heap.peek().is_some_and(|e| e.due_ms <= now_ms) {
            self.heap.pop().map(|e| e.payload)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impairment_schedule_is_deterministic_and_hits_target_loss_and_jitter_bounds() {
        let mut a = WanImpairment::new(7, 5.0, 40);
        let mut b = WanImpairment::new(7, 5.0, 40);
        assert!(!a.is_disabled());

        let mut tx_drops = 0u64;
        let mut rx_drops = 0u64;
        let mut max_tx_delay = 0u64;
        let mut max_rx_delay = 0u64;
        for _ in 0..10_000 {
            let dt = a.decide_tx();
            assert_eq!(dt, b.decide_tx());
            match dt {
                WanDecision::Drop => tx_drops += 1,
                WanDecision::Deliver { delay_ms } => max_tx_delay = max_tx_delay.max(delay_ms),
            }

            let dr = a.decide_rx();
            assert_eq!(dr, b.decide_rx());
            match dr {
                WanDecision::Drop => rx_drops += 1,
                WanDecision::Deliver { delay_ms } => max_rx_delay = max_rx_delay.max(delay_ms),
            }
        }

        // 5% of 10,000 is 500; deterministic PRNG stays tightly around 400..=600.
        assert!((400..=600).contains(&tx_drops), "tx_drops={tx_drops}");
        assert!((400..=600).contains(&rx_drops), "rx_drops={rx_drops}");
        assert_eq!(a.stats().dropped_tx, tx_drops);
        assert_eq!(a.stats().dropped_rx, rx_drops);
        assert!((35..=40).contains(&max_tx_delay));
        assert!((35..=40).contains(&max_rx_delay));
        assert!(a.stats().delayed_tx > 8_000);
        assert!(a.stats().delayed_rx > 8_000);

        let zero = WanImpairment::new(0, 0.0, 0);
        assert!(zero.is_disabled());
    }

    #[test]
    fn delay_queue_orders_by_due_timestamp_and_breaks_ties_fifo() {
        let mut q = DelayQueue::default();
        assert_eq!(q.next_due_ms(), None);

        assert!(q.push(40, Bytes::from_static(b"late")));
        assert!(q.push(15, Bytes::from_static(b"first")));
        assert!(q.push(15, Bytes::from_static(b"second")));
        assert!(q.push(5, Bytes::from_static(b"earliest")));

        assert_eq!(q.next_due_ms(), Some(5));
        assert_eq!(q.pop_due(4), None);
        assert_eq!(q.pop_due(5), Some(Bytes::from_static(b"earliest")));
        assert_eq!(q.pop_due(15), Some(Bytes::from_static(b"first")));
        assert_eq!(q.pop_due(15), Some(Bytes::from_static(b"second")));
        assert_eq!(q.pop_due(39), None);
        assert_eq!(q.pop_due(40), Some(Bytes::from_static(b"late")));
        assert_eq!(q.next_due_ms(), None);
    }
}
