//! Provider error taxonomy (contract 004 reliability semantics).

use thiserror::Error;

use crate::credential::CredentialError;

/// Errors surfaced by provider adapters.
#[derive(Debug, Error)]
pub enum ProviderError {
    /// Authentication failed (HTTP 401) — never retried.
    #[error("authentication failed: {0}")]
    Auth(String),
    /// Rate limited (HTTP 429) or service unavailable (HTTP 503) — retried with
    /// exponential backoff + jitter.
    #[error("rate limited (HTTP {status}): {message}")]
    RateLimited { status: u16, message: String },
    /// A non-retryable upstream HTTP error.
    #[error("upstream error (HTTP {status}): {message}")]
    Upstream { status: u16, message: String },
    /// The endpoint rejected one of the optional params shadow injects into
    /// the request body (HTTP 400 with the parameter named in the error
    /// text). The adapter has already recorded the (endpoint, model)
    /// capability and stripped the param from the wire shape — the caller
    /// retries the SAME request immediately, without spending the retry
    /// budget or the circuit breaker (a one-shot self-correction, not a
    /// capacity failure).
    #[error("endpoint rejected optional param {param} (HTTP 400)")]
    ParamRejected { param: String },
    /// The upstream rejected the request as prompt-too-long (HTTP 400 with a
    /// provider-specific message shape, contract 004 修订 2026-09-02):
    /// `used` / `limit` are parsed from the error body when the vendor shape
    /// is recognizable (`None` otherwise). Typed so the compaction layer can
    /// compute an exact drop size instead of string-matching error text.
    #[error("prompt too long: used {used:?} tokens over limit {limit:?}")]
    PromptTooLong {
        used: Option<u64>,
        limit: Option<u64>,
    },
    /// The upstream rejected the request PAYLOAD itself (HTTP 413 transport
    /// oversize, or a 400 media-size rejection — contract 198): `status`
    /// carries the HTTP verdict, `message` the provider's redacted body.
    /// Typed so the main loop's recovery arm can strip oversized media parts
    /// and retry, distinct from [`ProviderError::PromptTooLong`], whose
    /// recovery is a token compaction.
    #[error("request too large (HTTP {status}): {message}")]
    RequestTooLarge { status: u16, message: String },
    /// A transport / connection error; retried for idempotent requests.
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    /// The stream ended without delivering a usage chunk.
    #[error("stream ended without usage")]
    MissingUsage,
    /// A stream frame could not be parsed (e.g. a non-JSON data frame, invalid
    /// UTF-8, an oversized event, an upstream error object delivered over an
    /// HTTP 200, or a 200 body with no SSE data at all).
    ///
    /// Called out from [`ProviderError::TruncatedToolArguments`] because the
    /// two need different retry verdicts, NOT because every `BadFrame` is a
    /// model defect: tool-call arguments that are already invalid once the
    /// stream reported a COMPLETED call (via
    /// [`crate::tool_args::FlushCause::Completed`]) are the model's own
    /// output and a replay reproduces them, but the transport/protocol shapes
    /// above are not. Both are classified non-retryable today; a future
    /// retryable transport arm must NOT assume this variant means "model
    /// defect". Distinct from an upstream-reported error so callers can tell
    /// a broken stream apart from a server error payload.
    #[error("malformed stream frame: {0}")]
    BadFrame(String),
    /// The stream ended MID-WAY THROUGH a tool call's JSON arguments — the
    /// transport stopped (or the upstream truncated the frame) before the
    /// arguments were complete. This is NOT a model defect, so replaying the
    /// same request can succeed; it is therefore retryable, unlike
    /// [`ProviderError::BadFrame`].
    ///
    /// How the two are told apart (see `crate::tool_args`): a stream that
    /// completed with `finish_reason: "tool_calls"` but carried unparseable
    /// arguments is the model's bad output ([`ProviderError::BadFrame`]); a
    /// stream whose `finish_reason` is `"length"` or absent (a server that
    /// only sent `[DONE]` or closed) had its output cut, which is this
    /// variant. The termination signal is carried so the diagnostic says
    /// which arm fired instead of leaving the operator to guess.
    #[error(
        "tool `{tool}` arguments truncated mid-stream (finish_reason: {finish_reason}): {detail}"
    )]
    TruncatedToolArguments {
        /// The tool whose arguments were cut off.
        tool: String,
        /// The stream's termination signal: `"length"`, or `"<absent>"` when
        /// the server gave none.
        finish_reason: String,
        /// The underlying JSON parse error.
        detail: String,
    },
    /// The circuit breaker is open; the request was rejected before dispatch.
    #[error("circuit breaker open (cooling down)")]
    CircuitOpen,
    /// The request was malformed.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// Credential resolution failed.
    #[error("credential error: {0}")]
    Credential(#[from] CredentialError),
}
