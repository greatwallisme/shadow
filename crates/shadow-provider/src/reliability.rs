//! The shared reliability envelope every chat adapter runs (contracts 045 /
//! 052 / 080 / 091 / 095 / 100 / 216).
//!
//! The envelope is one algorithm with vendor-shaped holes in it:
//!
//! 1. breaker gate at entry and before every dispatch,
//! 2. a bounded retry loop (`max_retries` counts RETRIES, so `0` dispatches
//!    once) with exponential backoff, honoring a server `Retry-After` for
//!    that one retry,
//! 3. the breaker records the dispatch CYCLE's outcome when the response BODY
//!    finishes — never at dispatch time, because a 200 whose body then fails
//!    is a failed cycle,
//! 4. permanent client errors (auth / invalid request / 4xx) neither retry
//!    nor count toward the breaker: recording one would open the circuit on a
//!    misconfiguration and hide the real error behind `CircuitOpen`,
//! 5. both loop exits RETURN, so a synthetic post-loop fallback branch is
//!    structurally impossible and exhaustion surfaces the LAST REAL error.
//!
//! Every adapter used to carry its own copy of that loop. The copies drifted
//! (only OpenAI grew the `ParamRejected` discovery arm), and the 2026-10-22
//! breaker fan-out fix had to be applied three times. This module owns the
//! algorithm once; an adapter supplies [`ReliableAdapter`] — the five
//! vendor-shaped pieces — and gets the envelope for free.
//!
//! The pieces are genuinely vendor-specific and stay so: they are the holes,
//! not the algorithm.

use std::sync::Arc;
use std::time::Duration;

use crate::backoff::{CircuitBreaker, ExponentialBackoff, is_permanent_client_error, is_retryable};
use crate::error::ProviderError;
use crate::provider::{ProviderChunk, Streaming};

/// The raw chunk stream an adapter's parser yields.
///
/// Boxed rather than generic so the envelope carries one concrete stream type
/// across every adapter: the parse functions already return `impl Stream`, and
/// naming the erased shape is what lets `DispatchOutcome` stay independent of
/// each adapter's parser type.
pub type RawChunkStream =
    std::pin::Pin<Box<dyn futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send>>;

/// The vendor-shaped pieces of one adapter's dispatch, consumed by
/// [`run_reliable_dispatch`].
///
/// Implementors keep everything that actually differs between vendors (the
/// wire endpoint, auth header, body shape, status reduction, chunk parsing)
/// and hand only those over; the retry/breaker algorithm itself lives in this
/// module.
///
/// The methods take `&self` and borrow for one attempt, so the envelope can
/// call them in a loop without boxing a `'static` future.
pub trait ReliableAdapter {
    /// The adapter's stable identity, used in the retry log lines
    /// (`provider = "deepseek"`). Contract 044's `name()` is the same string.
    fn name(&self) -> &'static str;

    /// The number of RETRIES after the first attempt (`max_retries`): `0`
    /// still dispatches once and surfaces the real provider error (contract
    /// 052).
    fn max_retries(&self) -> u32;

    /// The configured stream-idle window the returned stream is wrapped in.
    fn stream_idle_timeout(&self) -> Duration;

    /// The breaker the gate and the recorded outcome share.
    fn breaker(&self) -> &Arc<std::sync::Mutex<CircuitBreaker>>;

    /// The debug sink the dispatch-cycle trace goes to.
    fn debug_sink(&self) -> &Option<crate::debug::DebugSink>;

    /// Performs ONE network dispatch.
    ///
    /// The adapter owns its `Retry-After` capture (writing into `retry_after`)
    /// because only it knows where the header lives; the envelope consumes the
    /// slot before sleeping so a server directive replaces the ladder for
    /// exactly one retry (contract 216).
    fn attempt<'a>(
        &'a self,
        body: &'a serde_json::Value,
        retry_after: &'a mut Option<Duration>,
        session_id: Option<&'a str>,
    ) -> futures::future::BoxFuture<'a, Result<reqwest::Response, ProviderError>>;

    /// Parses an accepted response's body into the raw chunk stream.
    fn parse_stream(&self, response: reqwest::Response) -> RawChunkStream;
}

/// One dispatch cycle's outcome, as the envelope observed it.
pub enum DispatchOutcome {
    /// The endpoint accepted the request and its body parses into chunks.
    Success(RawChunkStream),
    /// An optional request param was rejected by name (OpenAI-family
    /// discovery). Recorded by the adapter and surfaced to the dispatch layer,
    /// which retries the same request immediately without spending retry
    /// budget.
    Rejected(&'static str),
}

// Hand-written: the success arm carries a stream, which has no `Debug` bound.
impl std::fmt::Debug for DispatchOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Success(_) => f.write_str("DispatchOutcome::Success(<stream>)"),
            Self::Rejected(param) => write!(f, "DispatchOutcome::Rejected({param})"),
        }
    }
}

/// Runs the reliability envelope around one adapter's dispatch.
///
/// `body` is the request body the adapter built ONCE for this dispatch cycle
/// (contract 191: the body is fixed across retry attempts, so re-serializing
/// the whole message history per attempt is pure waste).
///
/// `session_id` is the conversation identity the adapter may put into its
/// configured session header (REQ-SHADOW-050). The envelope forwards the SAME
/// value to every retry so one dispatch cycle keeps one routing identity.
///
/// The returned stream is the success arm wrapped in, in order: the idle
/// window, the breaker-outcome recorder and the debug reporting stream. A
/// stream that yields an error records a breaker FAILURE, and a stream that
/// finishes cleanly records a success — the 2026-10-22 fix that made a shared
/// breaker stop counting every retry of every concurrent stream.
///
/// # Errors
///
/// Returns [`ProviderError::CircuitOpen`] when the breaker is (or becomes)
/// open, the last real error once retries are exhausted, or the adapter's
/// permanent error verbatim.
pub async fn run_reliable_dispatch<A>(
    adapter: &A,
    body: &serde_json::Value,
    rejected: Option<&'static str>,
    session_id: Option<&str>,
) -> Result<Streaming, ProviderError>
where
    A: ReliableAdapter,
{
    let breaker = adapter.breaker();
    // Entry gate: an already-open breaker fast-fails instead of burning a
    // network round trip.
    if !breaker_allows_dispatch(breaker) {
        return Err(ProviderError::CircuitOpen);
    }
    // A zero-config endpoint-tolerance discovery that the CALLER already made
    // (the body builder found a recorded rejection): no dispatch at all.
    if let Some(param) = rejected {
        return Err(ProviderError::ParamRejected {
            param: param.to_owned(),
        });
    }
    let mut backoff = ExponentialBackoff::new();
    let attempts = adapter.max_retries().saturating_add(1);
    let mut attempt_index = 0u32;
    let mut retry_after: Option<Duration> = None;
    loop {
        // Re-check before every dispatch so an open breaker stops even an
        // in-flight retry loop. This arm also admits the half-open probe:
        // the FIRST re-check after the cooldown arms it, later iterations
        // of the same dispatch see `probing == true` and are refused, so a
        // retry loop cannot stack multiple probes into a broken upstream.
        if !breaker_allows_dispatch(breaker) {
            return Err(ProviderError::CircuitOpen);
        }
        match adapter.attempt(body, &mut retry_after, session_id).await {
            Ok(response) => {
                let stream = adapter.parse_stream(response);
                let wrapped = crate::with_breaker_outcome(
                    crate::with_idle_timeout(stream, adapter.stream_idle_timeout()),
                    Arc::clone(breaker),
                );
                return Ok(crate::debug::ReportingStream::box_stream(
                    Box::pin(wrapped),
                    adapter.debug_sink().clone(),
                ));
            }
            // A capability discovery is not a dispatch failure at all: the
            // adapter learned something about the endpoint and hands the typed
            // signal to the dispatch layer, which re-sends the corrected
            // request immediately. It must NOT advance the breaker — a strict
            // gateway would otherwise open the circuit on a request that the
            // very next attempt fixes with a 200.
            Err(ProviderError::ParamRejected { param }) => {
                return Err(ProviderError::ParamRejected { param });
            }
            Err(error) => {
                if is_retryable(&error) && attempt_index + 1 < attempts {
                    // A retried attempt is NOT a breaker failure: the breaker
                    // counts failed dispatch CYCLES (see `CircuitBreaker`),
                    // recorded once, by the stream wrapper.
                    let wait = wait_for(&mut retry_after, &mut backoff);
                    crate::debug::report(adapter.debug_sink(), |_level| {
                        crate::backoff::retry_backoff_report(attempt_index, wait, &error)
                    });
                    tracing::warn!(
                        provider = adapter.name(),
                        attempt = attempt_index,
                        retry_in_ms = wait.as_millis(),
                        error = %error,
                        "retrying provider request"
                    );
                    tokio::time::sleep(wait).await;
                    attempt_index += 1;
                } else {
                    // A permanent client error (auth, invalid model, bad
                    // request) is not a capacity failure and must not open the
                    // circuit (contract 045/052): only network / 5xx / 429
                    // count.
                    if !is_permanent_client_error(&error) {
                        record_failure(breaker);
                    }
                    return Err(error);
                }
            }
        }
    }
}

/// Records the cycle outcome for a dispatch that never reached a body (the
/// adapter's `attempt` refused before any network call). Kept public so an
/// adapter's own pre-flight failure joins the same accounting.
pub fn record_dispatch_failure<A: ReliableAdapter>(adapter: &A) {
    record_failure(adapter.breaker());
}

/// Reads the breaker fail-CLOSED on a poisoned lock (review 2026-09-25 PR-5):
/// a poisoned lock reads as tripped, so a request is rejected with a visible
/// `CircuitOpen` instead of either panicking or slipping through.
pub fn breaker_is_open(breaker: &Arc<std::sync::Mutex<CircuitBreaker>>) -> bool {
    breaker.lock().map_or(true, |breaker| breaker.is_open())
}

/// The dispatch gate: admits the request (returns false) or refuses it
/// (returns true), AND arms the half-open probe when the cooldown has lapsed
/// — the first caller through a lapsed breaker becomes the single in-flight
/// probe; every concurrent caller is refused until that probe reports. A
/// poisoned lock reads fail-closed (tripped), same as [`breaker_is_open`].
pub fn breaker_allows_dispatch(breaker: &Arc<std::sync::Mutex<CircuitBreaker>>) -> bool {
    match breaker.lock() {
        Ok(mut breaker) => breaker.admit_or_refuse(),
        Err(_) => false,
    }
}

/// Records a breaker failure without panicking on a poisoned lock (review
/// 2026-09-25 F-2): the panic that poisoned the lock already recorded the fact.
pub fn record_failure(breaker: &Arc<std::sync::Mutex<CircuitBreaker>>) {
    if let Ok(mut breaker) = breaker.lock() {
        breaker.record_failure();
    }
}

/// Consumes a `Retry-After` directive captured by an adapter's attempt, or
/// falls back to the ladder.
///
/// Kept here rather than in the adapters so the "a server directive replaces
/// the ladder for exactly ONE retry" rule (contract 216) has one home.
pub fn wait_for(retry_after: &mut Option<Duration>, backoff: &mut ExponentialBackoff) -> Duration {
    retry_after
        .take()
        .unwrap_or_else(|| backoff.next_interval())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt as _;

    /// A scripted adapter: each call hands back the next queued result.
    struct Scripted {
        breaker: Arc<std::sync::Mutex<CircuitBreaker>>,
        max_retries: u32,
        results: std::sync::Mutex<std::collections::VecDeque<Result<(), ProviderError>>>,
        calls: std::sync::atomic::AtomicU32,
    }

    impl Scripted {
        fn new(max_retries: u32, results: Vec<Result<(), ProviderError>>) -> Self {
            Self {
                breaker: Arc::new(std::sync::Mutex::new(CircuitBreaker::default())),
                max_retries,
                results: std::sync::Mutex::new(results.into()),
                calls: std::sync::atomic::AtomicU32::new(0),
            }
        }

        fn calls(&self) -> u32 {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl ReliableAdapter for Scripted {
        fn name(&self) -> &'static str {
            "scripted"
        }
        fn max_retries(&self) -> u32 {
            self.max_retries
        }
        fn stream_idle_timeout(&self) -> Duration {
            Duration::from_secs(30)
        }
        fn breaker(&self) -> &Arc<std::sync::Mutex<CircuitBreaker>> {
            &self.breaker
        }
        fn debug_sink(&self) -> &Option<crate::debug::DebugSink> {
            &None
        }
        fn attempt<'a>(
            &'a self,
            _body: &'a serde_json::Value,
            _retry_after: &'a mut Option<Duration>,
            _session_id: Option<&'a str>,
        ) -> futures::future::BoxFuture<'a, Result<reqwest::Response, ProviderError>> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let next = self
                .results
                .lock()
                .expect("results")
                .pop_front()
                .unwrap_or(Err(ProviderError::Auth("exhausted script".to_owned())));
            Box::pin(async move {
                match next {
                    Ok(()) => Err(ProviderError::InvalidRequest(
                        "scripted adapters never reach a real response; the success arm is \
                         exercised through `parse_stream` separately"
                            .to_owned(),
                    )),
                    Err(error) => Err(error),
                }
            })
        }
        fn parse_stream(&self, _response: reqwest::Response) -> RawChunkStream {
            Box::pin(futures::stream::empty())
        }
    }

    fn body() -> serde_json::Value {
        serde_json::json!({})
    }

    #[tokio::test]
    async fn test_retries_exhausted_returns_last_real_error() {
        // Contract 095's loop shape: exhaustion surfaces the LAST REAL error,
        // never a synthetic fallback.
        let adapter = Scripted::new(
            2,
            vec![
                Err(ProviderError::RateLimited {
                    status: 503,
                    message: "boom".to_owned(),
                }),
                Err(ProviderError::RateLimited {
                    status: 503,
                    message: "boom".to_owned(),
                }),
                Err(ProviderError::RateLimited {
                    status: 503,
                    message: "boom".to_owned(),
                }),
            ],
        );
        let result = run_reliable_dispatch(&adapter, &body(), None, None).await;
        assert_eq!(adapter.calls(), 3, "one initial attempt plus two retries");
        match result.err() {
            Some(ProviderError::RateLimited { status, message }) => {
                assert_eq!(status, 503);
                assert_eq!(message, "boom");
            }
            other => panic!("the real error must surface: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_permanent_error_does_not_retry_or_count() {
        // A permanent client error is never a capacity failure (contract 045):
        // it neither consumes retry budget nor advances the breaker.
        let adapter = Scripted::new(3, vec![Err(ProviderError::Auth("bad key".to_owned()))]);
        let result = run_reliable_dispatch(&adapter, &body(), None, None).await;
        assert_eq!(adapter.calls(), 1, "auth never retries");
        assert!(matches!(result, Err(ProviderError::Auth(_))));
        assert!(
            !adapter.breaker.lock().expect("breaker").is_open(),
            "auth must not advance the breaker"
        );
    }

    #[tokio::test]
    async fn test_rejected_param_spends_no_retry_budget() {
        // A discovery the caller already recorded dispatches nothing at all.
        let adapter = Scripted::new(3, vec![]);
        let result = run_reliable_dispatch(&adapter, &body(), Some("prompt_cache_key"), None).await;
        assert_eq!(
            adapter.calls(),
            0,
            "a recorded rejection dispatches nothing"
        );
        match result.err() {
            Some(ProviderError::ParamRejected { param }) => {
                assert_eq!(param, "prompt_cache_key");
            }
            other => panic!("the typed discovery error must surface: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_open_breaker_fast_fails_before_dispatch() {
        let adapter = Scripted::new(3, vec![]);
        {
            let mut breaker = adapter.breaker.lock().expect("breaker");
            for _ in 0..64 {
                breaker.record_failure();
            }
        }
        let result = run_reliable_dispatch(&adapter, &body(), None, None).await;
        assert_eq!(adapter.calls(), 0, "an open breaker dispatches nothing");
        assert!(matches!(result, Err(ProviderError::CircuitOpen)));
    }

    #[tokio::test]
    async fn test_success_stream_is_drainable() {
        // The success arm is wrapped (idle window + breaker outcome +
        // reporting) and drains normally.
        let stream = crate::with_breaker_outcome(
            crate::with_idle_timeout(
                futures::stream::empty::<Result<ProviderChunk, ProviderError>>(),
                Duration::from_secs(30),
            ),
            Arc::new(std::sync::Mutex::new(CircuitBreaker::default())),
        );
        let mut boxed: Streaming = Box::pin(stream);
        assert!(boxed.next().await.is_none(), "the wrapper drains");
    }

    #[tokio::test]
    async fn test_retry_after_replaces_the_ladder_once() {
        // Contract 216: a server directive replaces the ladder for exactly one
        // retry, then the ladder resumes.
        let mut slot = Some(Duration::from_millis(7));
        let mut backoff = ExponentialBackoff::new();
        assert_eq!(
            wait_for(&mut slot, &mut backoff),
            Duration::from_millis(7),
            "the server directive wins"
        );
        assert!(slot.is_none(), "the directive is consumed");
        let ladder = wait_for(&mut slot, &mut backoff);
        assert!(
            ladder > Duration::ZERO,
            "the ladder resumes on the next retry: {ladder:?}"
        );
    }
}
