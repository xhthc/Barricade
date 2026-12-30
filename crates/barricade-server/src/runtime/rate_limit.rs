use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimitVerdict {
    Allow,
    Drop { strikes: u32 },
    Disconnect { strikes: u32 },
}

// Nanosecond units retain fractional tokens between checks without rounding.
const TOKEN: u128 = 1_000_000_000;

#[derive(Debug)]
pub struct PeerRateLimiter {
    rate: u32,
    capacity: u128,
    balance: u128,
    last_refill: Option<Instant>,
    disconnect_strikes: u32,
    strikes: u32,
}

impl PeerRateLimiter {
    pub fn new(
        rate: u32,
        burst: u32,
        disconnect_strikes: u32,
        now: impl Into<Option<Instant>>,
    ) -> Self {
        let capacity = u128::from(burst) * TOKEN;
        Self {
            rate,
            capacity,
            balance: capacity,
            last_refill: now.into(),
            disconnect_strikes,
            strikes: 0,
        }
    }

    pub fn check(&mut self, now: Instant, cost: u32) -> RateLimitVerdict {
        if let Some(elapsed) = now.checked_duration_since(*self.last_refill.get_or_insert(now)) {
            let refill = elapsed.as_nanos() * u128::from(self.rate);
            self.balance = (self.balance + refill).min(self.capacity);
            self.last_refill = Some(now);
        }
        let charge = u128::from(cost) * TOKEN;
        if self.balance >= charge {
            self.balance -= charge;
            return RateLimitVerdict::Allow;
        }
        self.strikes = self.strikes.saturating_add(1);
        let strikes = self.strikes;
        if strikes >= self.disconnect_strikes {
            RateLimitVerdict::Disconnect { strikes }
        } else {
            RateLimitVerdict::Drop { strikes }
        }
    }
}
