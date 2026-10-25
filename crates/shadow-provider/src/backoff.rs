//! Retry backoff and circuit breaker (HLD §7 reliability constants).
//!
//! - Rate-limit retry: initial 500 ms, exponential factor 2, ±20% jitter,
//!   max interval 30 s, at most 3 attempts.
//! - Circuit breaker: 5 consecutive failures → open, cool down 30 s; while
//!   open, requests are rejected before dispatch.
//! - Retryability: [`is_retryable`] is the single adapter-shared source for
//!   which provider errors a bounded retry can plausibly fix (contract 091).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::error::ProviderError;

/// True for transient errors a bounded retry can plausibly fix: rate limiting
/// (429 / 503) and transport failures. Permanent client errors (auth, invalid
/// request, malformed frames) return false — retrying those only delays the
/// inevitable failure. The three adapters share this single source; no
/// adapter may keep a private copy (contract 091).
#[must_use]
pub fn is_retryable(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::RateLimited { .. } | ProviderError::Network(_)
    )
}

/// True for permanent client errors a retry or circuit breaker can never fix:
/// authentication failures, invalid requests, and 4xx upstream statuses. Such
/// errors must NOT count toward the circuit breaker — recording one would
/// open the circuit on a misconfiguration and hide the real error behind a
/// misleading `CircuitOpen` (contract 045/100). Adapter-shared single source:
/// the DeepSeek/OpenAI/Anthropic adapters all consult this to decide whether
/// to record a breaker failure.
#[must_use]
pub fn is_permanent_client_error(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::Auth(_) | ProviderError::InvalidRequest(_)
    ) || matches!(
        error,
        ProviderError::Upstream { status, .. } if (400..500).contains(status)
    )
    // The typed prompt-too-long reduction (contract 004 revision
    // 2026-09-02) carries the SAME 400 verdict its `Upstream { 400 }`
    // ancestor always had (b5a00b6 review C1): a full-window rejection is a
    // permanent client error — a retry or the circuit breaker can never fix
    // it, and recording it would open the circuit on an oversized context
    // and hide the real condition behind a misleading `CircuitOpen`.
    || matches!(error, ProviderError::PromptTooLong { .. })
    // The typed payload-oversize reduction (contract 198) carries the same
    // 4xx verdict its `Upstream { 4xx }` ancestor always had, for the same
    // reason: the main loop's strip/compact recovery — not a transport
    // retry — is what can fix it.
    || matches!(error, ProviderError::RequestTooLarge { .. })
}

/// Parses a `Retry-After` seconds directive into the wait for the NEXT
/// attempt (contract 216): a server directive replaces the exponential
/// ladder for that attempt (CC `getRetryAfter` / codex `retry_delay`
/// semantics). The HTTP-date form returns `None` (rare on streaming
/// gateways; the ladder applies) and the value is bounded at 120s so a
/// pathological header cannot park the turn.
#[must_use]
pub fn parse_retry_after(value: Option<&str>) -> Option<Duration> {
    let text = value?.trim();
    text.parse::<u64>()
        .ok()
        .map(|seconds| Duration::from_secs(seconds.min(120)))
}

/// Exponential backoff with bounded jitter for rate-limit retries.
///
/// Each instance carries its own jitter seed so concurrent clients do not
/// retry in lockstep (contract 045); the seed is injectable for deterministic
/// tests.
#[derive(Debug, Clone)]
pub struct ExponentialBackoff {
    base: Duration,
    factor: f64,
    max: Duration,
    attempts: u32,
    seed: u64,
}

impl ExponentialBackoff {
    /// Creates a backoff with the HLD §7 defaults and a per-instance jitter
    /// seed (process-varying, so concurrent clients desynchronize).
    #[must_use]
    pub fn new() -> Self {
        Self {
            base: Duration::from_millis(500),
            factor: 2.0,
            max: Duration::from_secs(30),
            attempts: 0,
            seed: default_seed(),
        }
    }

    /// Overrides the per-instance jitter seed (deterministic tests).
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// The next backoff interval, with ±20% uniform jitter.
    ///
    /// Jitter is derived from the instance seed plus the attempt counter so
    /// behavior is deterministic for a given seed and distinct across
    /// instances. The returned interval never exceeds `max`, even after jitter.
    #[must_use]
    pub fn next_interval(&mut self) -> Duration {
        self.attempts += 1;
        let exponent = self.attempts.saturating_sub(1);
        let raw_ms = self.base.as_millis() as f64 * self.factor.powi(exponent as i32);
        let capped = raw_ms.min(self.max.as_millis() as f64);
        let low = capped * 0.8;
        let high = capped * 1.2;
        let jitter = Self::jitter_unit(self.seed, self.attempts) * (high - low) + low;
        let value = jitter.min(self.max.as_millis() as f64).max(0.0);
        Duration::from_millis(value.round() as u64)
    }

    /// Deterministic [0,1) jitter unit derived from the instance seed and the
    /// attempt counter. A different seed at the same attempt count yields a
    /// different offset, so concurrent clients do not retry in lockstep.
    fn jitter_unit(seed: u64, attempts: u32) -> f64 {
        const MODULUS: u64 = 1_000_003;
        const MULTIPLIER: u64 = 31_415_921;
        const INCREMENT: u64 = 27_182_821;
        let x = seed
            .wrapping_add(u64::from(attempts))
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

/// A per-instance jitter seed that varies across instances within one process:
/// process id combined with a monotonic counter and the current time.
fn default_seed() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    nanos ^ (counter << 16) ^ u64::from(std::process::id())
}

impl Default for ExponentialBackoff {
    fn default() -> Self {
        Self::new()
    }
}

/// The shared retry-decision report (contract 191): attempt number, backoff
/// delay in milliseconds and the error classification, built by ONE message
/// builder that all three adapters' retry decision points call — the retry
/// loops are per-adapter, the message is single-sourced here.
#[must_use]
pub fn retry_backoff_report(
    attempt: u32,
    wait: Duration,
    error: &crate::ProviderError,
) -> crate::debug::DebugTraceReport {
    crate::debug::DebugTraceReport {
        category: shadow_protocol::DEBUG_CATEGORY_RETRY_BACKOFF,
        message: format!(
            "retry attempt={} wait_ms={} class={} error={error}",
            attempt,
            wait.as_millis(),
            retry_error_class(error),
        ),
    }
}

/// The retryable-error family of `error` (contract 191 debug face): the
/// coarse label a `retry_backoff` trace carries alongside the raw error
/// text.
fn retry_error_class(error: &crate::ProviderError) -> &'static str {
    match error {
        crate::ProviderError::RateLimited { .. } => "rate_limited",
        crate::ProviderError::Upstream { status, .. } if *status >= 500 => "upstream_server",
        // The typed payload-oversize reduction keeps its ancestor's 4xx
        // class (contract 198: new variants enumerate into every existing
        // match face — the 027 review C1 discipline).
        crate::ProviderError::RequestTooLarge { .. } | crate::ProviderError::Upstream { .. } => {
            "upstream_client"
        }
        crate::ProviderError::Network(_) => "network",
        _ => "other",
    }
}

/// Consecutive-failure circuit breaker with a cooling period.
///
/// The unit of failure is one failed dispatch CYCLE (a `stream_chat` call
/// whose retry budget is exhausted, or whose error is not retryable), never
/// a single retried attempt. One adapter instance — and so one breaker — is
/// shared by the parent loop and every delegated child; counting attempts
/// let N concurrent streams riding the same short upstream blip reach the
/// threshold within one backoff ladder and open the circuit under all of
/// them at once (2026-10-22 field report: a ~10s gateway 503 killed three
/// parallel subagents together). Counting cycles keeps the HLD §7 rule
/// "5 consecutive failures → open" meaning 5 requests that genuinely failed.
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
    ///
    /// If the breaker was open but its cooldown has lapsed, the streak is
    /// reset first: a single failure in a fresh window must not immediately
    /// reopen the circuit (which would degrade the threshold to 1, contract
    /// 045).
    pub fn record_failure(&mut self) {
        if self.opened_at.is_some() && !self.is_open() {
            self.consecutive_failures = 0;
            self.opened_at = None;
        }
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

    /// Backdates the cooldown so it has already lapsed (tests only).
    #[cfg(test)]
    fn expire_cooldown(&mut self) {
        self.opened_at = Some(
            Instant::now()
                .checked_sub(self.cool_down + Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
        );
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

    use super::{CircuitBreaker, ExponentialBackoff, is_permanent_client_error, parse_retry_after};
    use crate::error::ProviderError;

    #[test]
    fn test_parse_retry_after_seconds_directive() {
        // Contract 216: a server seconds directive replaces the ladder for
        // one attempt; HTTP-date and garbage fall back; pathological values
        // are bounded.
        assert_eq!(parse_retry_after(Some("30")), Some(Duration::from_secs(30)));
        assert_eq!(parse_retry_after(Some(" 5 ")), Some(Duration::from_secs(5)));
        assert_eq!(
            parse_retry_after(Some("999999")),
            Some(Duration::from_mins(2)),
            "a pathological header is bounded at 120s"
        );
        assert_eq!(
            parse_retry_after(Some("Fri, 31 Dec 1999 23:59:59 GMT")),
            None,
            "the HTTP-date form falls back to the ladder"
        );
        assert_eq!(parse_retry_after(None), None);
        assert_eq!(parse_retry_after(Some("soon")), None);
    }

    #[test]
    fn test_backoff_is_permanent_client_error_verdicts_108() {
        test_backoff_is_permanent_client_error_verdicts();
    }

    #[test]
    fn test_backoff_is_permanent_client_error_verdicts() {
        // The single-source predicate's verdict table (contract 108): auth /
        // invalid request / 4xx upstream / typed prompt-too-long are permanent
        // (never trip the
        // breaker); rate limits, network errors and 5xx are not.
        let permanent = [
            ProviderError::Auth("bad key".to_owned()),
            ProviderError::InvalidRequest("bad body".to_owned()),
            ProviderError::Upstream {
                status: 400,
                message: "bad request".to_owned(),
            },
            ProviderError::Upstream {
                status: 429,
                message: "rate limited".to_owned(),
            },
            ProviderError::Upstream {
                status: 499,
                message: "client closed".to_owned(),
            },
            // The typed PTL reduction keeps the 400 verdict of its
            // Upstream ancestor (b5a00b6 review C1): PTL never trips the
            // breaker, parsed numbers or not.
            ProviderError::PromptTooLong {
                used: Some(130_000),
                limit: Some(127_872),
            },
            ProviderError::PromptTooLong {
                used: None,
                limit: None,
            },
            // The typed payload-oversize reduction keeps the 4xx verdict of
            // its Upstream ancestor (contract 198, same C1 discipline):
            // RequestTooLarge never trips the breaker — the main loop's
            // strip/compact recovery owns it.
            ProviderError::RequestTooLarge {
                status: 413,
                message: "request_too_large".to_owned(),
            },
            ProviderError::RequestTooLarge {
                status: 400,
                message: "image exceeds 5 MB maximum".to_owned(),
            },
        ];
        for error in &permanent {
            assert!(
                is_permanent_client_error(error),
                "expected permanent verdict for {error:?}"
            );
        }
        let transient = [
            ProviderError::RateLimited {
                status: 429,
                message: "rate limited".to_owned(),
            },
            ProviderError::Upstream {
                status: 500,
                message: "server error".to_owned(),
            },
            ProviderError::Upstream {
                status: 503,
                message: "unavailable".to_owned(),
            },
        ];
        for error in &transient {
            assert!(
                !is_permanent_client_error(error),
                "expected transient verdict for {error:?}"
            );
        }
    }

    #[test]
    fn test_breaker_predicate_single_source() {
        // The permanent-client-error predicate is ONE source in backoff.rs:
        // no adapter may keep a private copy (contract 108 — reintroducing one
        // makes this red).
        //
        // The shape of this guard FLIPPED with the B1/B3 reliability work. It
        // used to assert that EACH of the three adapters consulted the shared
        // predicate and carried its own fail-closed breaker reads; the envelope
        // then lived three times, once per adapter, and that was the invariant.
        // It is now one algorithm in `reliability.rs`, so the invariant is the
        // opposite: the adapters must NOT consult or re-implement any of it —
        // only the envelope may. Asserting per-adapter copies again would pin
        // the triplication this work removed.
        let reliability = include_str!("reliability.rs");
        let adapters = [
            ("deepseek/mod.rs", include_str!("deepseek/mod.rs")),
            ("openai/mod.rs", include_str!("openai/mod.rs")),
            ("anthropic/mod.rs", include_str!("anthropic/mod.rs")),
        ];

        // 1. The predicate has exactly one definition, and it lives here.
        assert!(
            include_str!("backoff.rs").contains("pub fn is_permanent_client_error"),
            "the shared predicate stays defined in backoff.rs"
        );
        for (name, source) in adapters {
            let production = source.split("#[cfg(test)]").next().unwrap_or(source);
            assert!(
                !production.contains("fn is_permanent_client_error"),
                "{name} must not define a private predicate"
            );
            // 2. No adapter consults the predicate any more: only the envelope
            //    decides whether an error counts toward the breaker. A hit here
            //    means the adapter grew a second copy of the accounting.
            assert!(
                !production.contains("crate::backoff::is_permanent_client_error"),
                "{name} must not re-implement the breaker accounting the envelope owns"
            );
            // 3. The fail-closed poisoned-lock policy is the envelope's, once.
            let collapsed: String = production.split_whitespace().collect();
            assert!(
                !collapsed.contains("breaker.lock().map_or(true,"),
                "{name} must not read the breaker itself — that livelock is the envelope's"
            );
        }

        // The envelope carries the family-uniform poisoned-lock policy: reads
        // fail CLOSED, writes use the no-panic `if let Ok` form. Both appear
        // exactly once, which is the whole point of the consolidation.
        let envelope: String = reliability
            .split("#[cfg(test)]")
            .next()
            .unwrap_or(reliability)
            .split_whitespace()
            .collect();
        assert!(
            envelope.contains("breaker.lock().map_or(true,|breaker|breaker.is_open())"),
            "the envelope reads the breaker fail-closed on a poisoned lock"
        );
        assert_eq!(
            envelope
                .matches("ifletOk(mutbreaker)=breaker.lock(){")
                .count(),
            1,
            "the envelope records the FAILURE arm with the no-panic `if let Ok` shape"
        );
        // The SUCCESS arm is the stream-completion wrapper's (`lib.rs`,
        // `with_breaker_outcome`): the breaker counts a cycle when its body
        // finishes, which is a different place from the dispatch loop. Both
        // arms must keep the no-panic shape — the guard checks each where it
        // actually lives rather than assuming they sit together.
        let wrapper: String = include_str!("lib.rs")
            .split("#[cfg(test)]")
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .collect();
        assert!(
            wrapper.contains("letOk(mutguard)=breaker.lock(){"),
            "the success arm keeps the no-panic `if let Ok` shape: {wrapper}"
        );
        // 4. Every adapter implements the envelope rather than its own loop.
        for (name, source) in adapters {
            let production = source.split("#[cfg(test)]").next().unwrap_or(source);
            assert!(
                production.contains("crate::reliability::ReliableAdapter"),
                "{name} must hand its dispatch to the shared envelope"
            );
            assert!(
                production.contains("crate::reliability::run_reliable_dispatch("),
                "{name} must run the shared envelope"
            );
        }
    }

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

    #[test]
    fn test_breaker_resets_after_cooldown() {
        // Once the cooldown lapses, a single failure must not immediately
        // reopen the circuit: the streak resets for the fresh window (contract
        // 045), instead of the threshold degrading to 1.
        let mut breaker = CircuitBreaker::new();
        for _ in 0..5 {
            breaker.record_failure();
        }
        assert!(breaker.is_open(), "threshold reached");
        breaker.expire_cooldown();
        assert!(!breaker.is_open(), "cooldown lapsed");
        breaker.record_failure();
        assert!(
            !breaker.is_open(),
            "one failure after cooldown does not reopen the circuit"
        );
        assert_eq!(
            breaker.consecutive_failures(),
            1,
            "streak reset for the fresh window"
        );
    }

    #[test]
    fn test_jitter_differs_across_instances() {
        // Two backoff instances with different injected seeds produce
        // different jitter offsets at the same attempt count, so concurrent
        // clients do not retry in lockstep (contract 045).
        let mut a = ExponentialBackoff::new().with_seed(1);
        let mut b = ExponentialBackoff::new().with_seed(2);
        let first_a = a.next_interval();
        let first_b = b.next_interval();
        assert_ne!(
            first_a, first_b,
            "distinct seeds desynchronize jitter: {first_a:?} vs {first_b:?}"
        );
        // Identical seeds stay deterministic (same offset).
        let mut c = ExponentialBackoff::new().with_seed(42);
        let mut d = ExponentialBackoff::new().with_seed(42);
        assert_eq!(c.next_interval(), d.next_interval());
    }
}

#[test]
fn test_new_error_variants_in_permanent_predicate() {
    // Contract 198 scenario binding: the two typed overflow variants and
    // their PERMANENT predicate verdicts agree — both keep the 4xx verdict
    // of their Upstream ancestors, so neither can ever trip the circuit
    // breaker behind the recovery arm's back.
    let prompt_too_long = ProviderError::PromptTooLong {
        used: Some(90_000),
        limit: Some(80_000),
    };
    let request_too_large = ProviderError::RequestTooLarge {
        status: 413,
        message: "request too large".to_owned(),
    };
    let upstream_400 = ProviderError::Upstream {
        status: 400,
        message: "bad request".to_owned(),
    };
    let upstream_413 = ProviderError::Upstream {
        status: 413,
        message: "request too large".to_owned(),
    };
    assert!(is_permanent_client_error(&prompt_too_long));
    assert!(is_permanent_client_error(&request_too_large));
    assert_eq!(
        is_permanent_client_error(&prompt_too_long),
        is_permanent_client_error(&upstream_400),
        "the typed variant matches its ancestor's verdict"
    );
    assert_eq!(
        is_permanent_client_error(&request_too_large),
        is_permanent_client_error(&upstream_413),
        "the typed variant matches its ancestor's verdict"
    );
    // Neither is retryable: a bounded transport retry cannot fix an
    // oversized payload.
    assert!(!super::is_retryable(&prompt_too_long));
    assert!(!super::is_retryable(&request_too_large));
}
