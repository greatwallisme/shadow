//! Retry backoff and circuit breaker (HLD §7 reliability constants).
//!
//! - Rate-limit retry: initial 500 ms, exponential factor 2, ±20% jitter,
//!   max interval 30 s, at most 3 attempts.
//! - Circuit breaker: 5 consecutive failures → open, cool down 30 s; while
//!   open, requests are rejected before dispatch.

use std::time::{Duration, Instant};

/// Exponential backoff with bounded jitter for rate-limit retries.
#[derive(Debug, Clone)]
pub struct ExponentialBackoff {
    base: Duration,
    factor: f64,
    max: Duration,
    attempts: u32,
}

impl ExponentialBackoff {
    /// Creates a backoff with the HLD §7 defaults.
    #[must_use]
    pub fn new() -> Self {
        Self {
            base: Duration::from_millis(500),
            factor: 2.0,
            max: Duration::from_secs(30),
            attempts: 0,
        }
    }

    /// The next backoff interval, with ±20% uniform jitter.
    ///
    /// Jitter is derived from a fixed counter so behavior is deterministic
    /// under test when desired. The returned interval never exceeds `max`,
    /// even after jitter.
    #[must_use]
    pub fn next_interval(&mut self) -> Duration {
        self.attempts += 1;
        let exponent = self.attempts.saturating_sub(1);
        let raw_ms = self.base.as_millis() as f64 * self.factor.powi(exponent as i32);
        let capped = raw_ms.min(self.max.as_millis() as f64);
        let low = capped * 0.8;
        let high = capped * 1.2;
        let jitter = Self::jitter_unit(self.attempts) * (high - low) + low;
        let value = jitter.min(self.max.as_millis() as f64).max(0.0);
        Duration::from_millis(value.round() as u64)
    }

    /// Deterministic [0,1) jitter unit derived from the attempt counter.
    fn jitter_unit(seed: u32) -> f64 {
        // LCG with a fixed modulus; avoids depending on global RNG for tests.
        const MODULUS: u64 = 1_000_003;
        const MULTIPLIER: u64 = 31_415_921;
        const INCREMENT: u64 = 27_182_821;
        let x = u64::from(seed)
            .wrapping_mul(MULTIPLIER)
            .wrapping_add(INCREMENT)
            % MODULUS;
        x as f64 / MODULUS as f64
    }

    /// Resets the attempt counter.
    pub fn reset(&mut self) {
        self.attempts = 0;
    }
}

impl Default for ExponentialBackoff {
    fn default() -> Self {
        Self::new()
    }
}

/// Consecutive-failure circuit breaker with a cooling period.
#[derive(Debug)]
pub struct CircuitBreaker {
    /// Failures after which the breaker opens.
    threshold: u32,
    /// How long the breaker stays open.
    cool_down: Duration,
    /// Optional instant at which the breaker opened.
    opened_at: Option<Instant>,
    consecutive_failures: u32,
}

impl CircuitBreaker {
    /// Creates a breaker with the HLD §7 defaults (5 failures / 30 s).
    #[must_use]
    pub fn new() -> Self {
        Self {
            threshold: 5,
            cool_down: Duration::from_secs(30),
            opened_at: None,
            consecutive_failures: 0,
        }
    }

    /// True when the breaker is open and still cooling down.
    #[must_use]
    pub fn is_open(&self) -> bool {
        match self.opened_at {
            Some(opened) => opened.elapsed() < self.cool_down,
            None => false,
        }
    }

    /// Records a failure; opens the breaker at the threshold.
    pub fn record_failure(&mut self) {
        self.consecutive_failures += 1;
        if self.consecutive_failures >= self.threshold {
            self.opened_at = Some(Instant::now());
        }
    }

    /// Records a success and resets the failure streak.
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.opened_at = None;
    }

    /// Current consecutive failure count.
    #[must_use]
    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }
}

impl Default for CircuitBreaker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{CircuitBreaker, ExponentialBackoff};

    #[test]
    fn test_backoff_grows_and_caps() {
        let mut backoff = ExponentialBackoff::new();
        let first = backoff.next_interval();
        let second = backoff.next_interval();
        assert!(second > first, "second interval exceeds first");
        // 30 s cap
        for _ in 0..20 {
            let _ = backoff.next_interval();
        }
        assert!(backoff.next_interval() <= Duration::from_secs(30));
    }

    #[test]
    fn test_backoff_within_jitter_bounds() {
        let mut backoff = ExponentialBackoff::new();
        let first = backoff.next_interval();
        // base 500ms * [0.8, 1.2]
        assert!(first >= Duration::from_millis(400));
        assert!(first <= Duration::from_millis(600));
    }

    #[test]
    fn test_breaker_opens_at_threshold() {
        let mut breaker = CircuitBreaker::new();
        for _ in 0..4 {
            breaker.record_failure();
        }
        assert!(!breaker.is_open());
        breaker.record_failure();
        assert!(breaker.is_open(), "5th failure opens the breaker");
    }

    #[test]
    fn test_breaker_resets_on_success() {
        let mut breaker = CircuitBreaker::new();
        for _ in 0..5 {
            breaker.record_failure();
        }
        assert!(breaker.is_open());
        breaker.record_success();
        assert!(!breaker.is_open());
        assert_eq!(breaker.consecutive_failures(), 0);
    }
}
