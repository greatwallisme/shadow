//! OpenAI / OpenAI-compatible adapter (contract 021).
//!
//! Talks the OpenAI Chat Completions streaming API (`/chat/completions`); the
//! vendor `responses` transport is deliberately excluded (REQ-SHADOW-007).
//! Cache is controlled explicitly via `prompt_cache_key` (clamped to 64
//! characters) and `prompt_cache_retention` — sent to every endpoint the
//! operator points shadow at, and dropped per (endpoint, model) pair the
//! moment that pair rejects one by name (zero-config endpoint tolerance,
//! 2026-10-15; the 09-25 PR-7 unconditional-send decision superseded);
//! cache hits are read from `usage.prompt_tokens_details.cached_tokens`.
//!
//! Inference control maps shadow's Effort levels (`low`/`medium`/`high`/`max`),
//! `fast` mode and `thinking` to the provider's reasoning parameters. These are
//! session-latched settings: the request bytes change only when the caller
//! changes the latched value, so cache-break diagnostics can attribute the
//! change.

pub mod sse;

use std::str::FromStr;
use std::sync::Arc;
use std::sync::RwLock;
use std::time::Duration;

use serde_json::{Value, json};

use crate::backoff::{CircuitBreaker, ExponentialBackoff, is_retryable};
use crate::capability::ProviderCapability;
use crate::credential::{CredentialResolver, Secret};
use crate::error::ProviderError;
use crate::provider::{ChatRequest, Provider, Streaming};

/// Request timeout for a chat completion (shared reliability constant).
pub use crate::capability::REQUEST_TIMEOUT;
/// The `prompt_cache_key` length cap (contract 021).
pub const CACHE_KEY_MAX_CHARS: usize = 64;
/// Minimum cacheable prefix tokens for the exact full-auto cache (shared
/// reliability constant).
pub use crate::capability::MIN_CACHEABLE_TOKENS;

/// Shadow's reasoning effort levels (contract 021 inference control).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EffortLevel {
    Low,
    #[default]
    Medium,
    High,
    Max,
}

impl EffortLevel {
    /// The tier's canonical name (contract 190 single source): the session
    /// latch slot value, log lines and display surfaces share this spelling,
    /// so an effort flip hashes identically everywhere it is observed.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }

    /// The provider reasoning parameter value for this level. `Max` saturates
    /// to `high` — OpenAI chat-completions only accepts the low/medium/high
    /// family, so wiring `max` verbatim got every effort=max request
    /// rejected with a 400 (contract 080). `FromStr` still accepts `max`, so
    /// the CLI surface is unchanged; only the wire value is clamped.
    #[must_use]
    pub fn reasoning_effort(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High | Self::Max => "high",
        }
    }

    /// The verbatim wire value without the compatibility clamp (contract
    /// 135): endpoints whose thinking mode accepts `max` natively (DeepSeek)
    /// receive the configured tier as-is instead of the saturated `high`.
    /// Shares the one spelling table with [`Self::as_str`] so the wire face
    /// and the latch/display face can never drift apart (contract 190).
    #[must_use]
    pub fn reasoning_effort_verbatim(self) -> &'static str {
        self.as_str()
    }
}

impl FromStr for EffortLevel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "max" => Ok(Self::Max),
            other => Err(format!(
                "invalid effort level `{other}` (expected low/medium/high/max)"
            )),
        }
    }
}

/// OpenAI adapter configuration.
#[derive(Debug, Clone)]
pub struct OpenAIProviderConfig {
    /// Base URL of an OpenAI-compatible endpoint, e.g.
    /// `https://api.openai.com/v1`.
    pub base_url: String,
    /// The model name.
    pub model: String,
    /// API key resolved through env → auth file.
    pub api_key: Option<Secret>,
    /// Reasoning effort (session-latched).
    pub effort: EffortLevel,
    /// Fast mode (session-latched).
    pub fast: bool,
    /// Thinking mode (session-latched).
    pub thinking: bool,
    /// The workspace proxy decision (contract 234): `None` installs an
    /// explicit-direct client. The assembly sets it from `[proxy]`.
    pub proxy: Option<shadow_protocol::ProxyPlan>,
    /// Per-request timeout.
    pub request_timeout: Duration,
    /// Idle threshold after which a streaming response with no chunks is
    /// considered dead (crate-level single source, contract 084).
    pub stream_idle_timeout: Duration,
    /// Retry budget after the first attempt (PN-7, batch 4c2): the same
    /// public-config-field shape `DeepSeekConfig.max_retries` always had —
    /// an embedder or assembly overrides it, the default is the HLD
    /// constant.
    pub max_retries: u32,
}

impl OpenAIProviderConfig {
    /// Defaults for `model` against the public OpenAI endpoint.
    #[must_use]
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_owned(),
            model: model.into(),
            api_key: None,
            effort: EffortLevel::default(),
            fast: false,
            thinking: false,
            proxy: None,
            request_timeout: REQUEST_TIMEOUT,
            stream_idle_timeout: crate::STREAM_IDLE_TIMEOUT,
            max_retries: OPENAI_DEFAULT_MAX_RETRIES,
        }
    }

    /// Overrides the base URL (tests / self-hosted compatible endpoints).
    #[must_use]
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Sets the reasoning effort (CLI value overrides the configured default).
    #[must_use]
    pub fn effort(mut self, effort: EffortLevel) -> Self {
        self.effort = effort;
        self
    }

    /// Enables fast mode.
    #[must_use]
    pub fn fast(mut self) -> Self {
        self.fast = true;
        self
    }

    /// Enables thinking.
    #[must_use]
    pub fn thinking(mut self) -> Self {
        self.thinking = true;
        self
    }

    /// Overrides the stream idle timeout (tests / self-hosted endpoints).
    #[must_use]
    pub fn stream_idle_timeout(mut self, idle: Duration) -> Self {
        self.stream_idle_timeout = idle;
        self
    }
}

/// The DEFAULT retry budget after the first attempt (HLD §7 reliability
/// constants, matching the DeepSeek adapter; contract 080). PN-7 (batch
/// 4c2): it is the `OpenAIProviderConfig::max_retries` default, not a
/// private constant — the DeepSeek adapter's budget has always been a
/// public config field, and this one was a const no assembly could
/// override.
pub const OPENAI_DEFAULT_MAX_RETRIES: u32 = 3;

/// OpenAI / OpenAI-compatible chat provider.
#[derive(Debug)]
pub struct OpenAIProvider {
    config: Arc<OpenAIProviderConfig>,
    capability: ProviderCapability,
    client: reqwest::Client,
    /// Circuit breaker over consecutive capacity failures, mirroring the
    /// DeepSeek adapter (contract 080: both /chat/completions adapters share
    /// the same reliability constants from the crate-level single source).
    breaker: std::sync::Arc<std::sync::Mutex<CircuitBreaker>>,
    /// Runtime effort override (contract 182): `None` falls back to the
    /// constructor value. A TUI `/effort` swap lands here between turns and
    /// reaches the wire on the next request — the deliberate session-only
    /// semantics (config file untouched).
    effort_override: RwLock<Option<EffortLevel>>,
    /// Debug sink (contract 191): `None` unless the `--debug` assembly
    /// injected one; every report is a no-op while it stays `None`.
    debug_sink: Option<crate::debug::DebugSink>,
}

impl OpenAIProvider {
    /// Creates a provider from config.
    #[must_use]
    pub fn new(config: OpenAIProviderConfig) -> Self {
        // Connection establishment AND the wait for response headers are
        // bounded (a gateway that accepts the TCP connection but never sends
        // headers must fail at request_timeout, not stall the turn). The body
        // itself is not under a total deadline: a completion may legitimately
        // stream for minutes, and each read may take up to request_timeout,
        // so a flowing stream is never aborted mid-generation. The body
        // read-gap backstop is the request timeout PLUS the idle window, so
        // it always fires strictly AFTER `with_idle_timeout` — the provider
        // idle wrapper stays the sole idle authority at every config
        // (contract 091/216).
        let client = crate::proxy::apply(
            reqwest::Client::builder()
                .connect_timeout(config.request_timeout)
                .read_timeout(config.request_timeout + config.stream_idle_timeout),
            config.proxy.as_ref(),
        )
        .expect("the proxy URL passed the protocol parser")
        .build()
        .expect("reqwest client builds");
        Self {
            config: Arc::new(config),
            capability: ProviderCapability::openai(),
            client,
            breaker: std::sync::Arc::new(std::sync::Mutex::new(CircuitBreaker::new())),
            effort_override: RwLock::new(None),
            debug_sink: None,
        }
    }

    /// Attaches the `--debug` reporting sink (contract 191): constructor
    /// injection only, the `Provider` trait shape is unchanged.
    #[must_use]
    pub fn with_debug_sink(mut self, sink: crate::debug::DebugSink) -> Self {
        self.debug_sink = Some(sink);
        self
    }

    /// Swaps the reasoning effort for the rest of the session (contract 182):
    /// the TUI `/effort` command's single write path. The next request body
    /// carries the new level; the config file is never touched.
    pub fn set_effort(&self, effort: EffortLevel) {
        // Poisoned locks recover, never silently drop (the `PolicyGate`
        // convention): a silent no-op would report success while doing
        // nothing (review C6).
        *self
            .effort_override
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(effort);
    }

    /// The effort the NEXT request will carry: the runtime override when set,
    /// else the constructor value (contract 182 single read path).
    #[must_use]
    pub fn effort(&self) -> EffortLevel {
        match self.effort_override.read() {
            Ok(slot) => slot.unwrap_or(self.config.effort),
            Err(poisoned) => poisoned.into_inner().unwrap_or(self.config.effort),
        }
    }

    /// Creates a provider with an explicitly resolved key.
    #[must_use]
    pub fn with_credential(config: OpenAIProviderConfig, api_key: Secret) -> Self {
        Self::new(OpenAIProviderConfig {
            api_key: Some(api_key),
            ..config
        })
    }

    /// Resolves a key through env → auth file and builds a provider.
    ///
    /// # Errors
    ///
    /// Returns an error when the resolution chain fails.
    pub fn from_resolver(
        config: OpenAIProviderConfig,
        resolver: &CredentialResolver,
    ) -> Result<Self, ProviderError> {
        let key = resolver
            .resolve()
            .map_err(|e| ProviderError::Auth(e.to_string()))?;
        Ok(Self::with_credential(config, key))
    }

    /// Builds the `/chat/completions` request body for one chat request.
    #[must_use]
    pub(crate) fn build_body(&self, request: &ChatRequest) -> Value {
        let mut body = json!({
            "model": request.model,
            "messages": project_messages(&request.messages),
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if let Some(tools) = &request.tools {
            body["tools"] = json!(tools);
        }
        // The caller's output-token cap must reach the wire, or the endpoint
        // applies its (possibly unbounded) default budget instead.
        if let Some(max_tokens) = request.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        // Explicit cache control: exact full-auto cache prefix with a stable
        // key (clamped to 64 chars) and 24h retention, sent unconditionally
        // (review 2026-09-25 PR-7) — UNLESS this (endpoint, model) pair has
        // rejected the param by name: strict gateways (production 2026-10-15,
        // BytePlus GLM) answer every such request with a 400, so the learned
        // capability drops the param and the request bytes stay stable for
        // the cache-prefix law. No configuration knob: the capability is
        // discovered at runtime and remembered for the process lifetime.
        let rejected = rejected_params(&self.config.base_url, &request.model);
        if !rejected.contains("prompt_cache_key") {
            body["prompt_cache_key"] = json!(cache_key(&request.model));
        }
        if !rejected.contains("prompt_cache_retention") {
            body["prompt_cache_retention"] = json!("24h");
        }
        // Reasoning control (session-latched; flipping it changes request bytes
        // so the cache-break diagnostics can attribute the flip). The default
        // level is omitted so endpoints without a `reasoning_effort` parameter
        // are not rejected, while an explicit level is still sent. The value
        // read here is the runtime override when one is set (contract 182),
        // bound once (review C8): two reads could straddle a concurrent
        // swap and produce a check/value mismatch.
        let effort = self.effort();
        if effort != EffortLevel::default() {
            body["reasoning_effort"] = json!(effort.reasoning_effort());
        }
        if self.config.fast {
            body["reasoning"] = json!({ "fast": true });
        }
        if self.config.thinking {
            body["thinking"] = json!({ "type": "enabled" });
        }
        body
    }

    /// True when the circuit breaker is open (requests fail fast).
    fn breaker_is_open(&self) -> bool {
        // Poisoned-lock policy is family-unified on the DeepSeek form
        // (review 2026-09-25 PR-5): a poisoned lock fails CLOSED — the
        // breaker reads as tripped and the request is rejected with a
        // visible `CircuitOpen`, never a panic.
        self.breaker
            .lock()
            .map_or(true, |breaker| breaker.is_open())
    }

    /// Records a capacity failure toward the breaker threshold.
    fn record_failure(&self) {
        if let Ok(mut breaker) = self.breaker.lock() {
            breaker.record_failure();
        }
    }

    /// Records a success, resetting the failure streak. Called by the
    /// stream's completion wrapper (2026-10-22), never at dispatch time.
    #[expect(
        dead_code,
        reason = "the stream-completion wrapper records the outcome through the breaker handle directly; this method pins the family-uniform no-panic record shape the backoff guard checks"
    )]
    fn record_success(&self) {
        if let Ok(mut breaker) = self.breaker.lock() {
            breaker.record_success();
        }
    }

    /// Sends one request and maps the HTTP status to a provider error.
    /// Takes the PREBUILT request body — the body is fixed across retry
    /// attempts (the contract 191 dispatch-cycle note), so the caller
    /// serializes the whole message history once instead of per attempt.
    /// `retry_after_slot` receives a parsed `Retry-After` directive when the
    /// response carries one (contract 216): the caller's retry loop honors
    /// it for the next attempt instead of the exponential ladder.
    async fn attempt_once(
        &self,
        body: &Value,
        retry_after_slot: &mut Option<Duration>,
    ) -> Result<reqwest::Response, ProviderError> {
        let key = self
            .config
            .api_key
            .as_ref()
            .ok_or_else(|| ProviderError::Auth("no API key configured".to_owned()))?;
        // A trailing slash on the configured base URL must not produce a
        // double-slash path (`v1//chat/completions`) that strict endpoints
        // reject (contract 052).
        let url = format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        );
        let response = self
            .client
            .post(&url)
            .bearer_auth(key.expose())
            .json(body)
            .send()
            .await
            .map_err(ProviderError::Network)?;
        match response.status().as_u16() {
            200 => Ok(response),
            401 => Err(ProviderError::Auth("invalid API key".to_owned())),
            429 | 503 => {
                let status = response.status().as_u16();
                // Capture the directive BEFORE the body consumes the
                // response (contract 216).
                *retry_after_slot = crate::backoff::parse_retry_after(
                    response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()),
                );
                let message = response.text().await.unwrap_or_default();
                Err(ProviderError::RateLimited { status, message })
            }
            status => {
                let message = response.text().await.unwrap_or_default();
                // Zero-config endpoint tolerance: a 400 naming one of our
                // injected optional params is a capability discovery, not a
                // request defect. Record the (endpoint, model) capability
                // and hand back the typed signal — the dispatch loop strips
                // the param and retries immediately. The model key reads
                // the SAME source build_body keys on: the request's model
                // (the body's `model` field), never the config default —
                // a per-request model override must learn and reuse the
                // capability under ITS OWN name.
                if status == 400
                    && let Some(param) = named_rejected_param(&message, body)
                {
                    let request_model = body["model"].as_str().unwrap_or_default();
                    record_rejected_param(&self.config.base_url, request_model, param);
                    return Err(ProviderError::ParamRejected {
                        param: param.to_owned(),
                    });
                }
                Err(crate::reduce::reduce_upstream_error(status, &message))
            }
        }
    }
}

impl Provider for OpenAIProvider {
    /// Routes the trait-level effort swap to the inherent setter (contract 182):
    /// dynamic-dispatch callers reach the runtime override through here.
    fn set_effort(&self, effort: crate::openai::EffortLevel) {
        Self::set_effort(self, effort);
    }

    fn capability(&self) -> &ProviderCapability {
        &self.capability
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn name(&self) -> &'static str {
        "openai"
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
        Box::pin(async move {
            // Same reliability envelope as the DeepSeek adapter (contract
            // 080): breaker gate → bounded retries with backoff on transient
            // errors → success/failure recording. Auth and other permanent
            // client errors neither retry nor count toward the breaker.
            if self.breaker_is_open() {
                return Err(ProviderError::CircuitOpen);
            }
            let mut backoff = ExponentialBackoff::new();
            // `max_retries` is the number of RETRIES after the first attempt
            // (default 3 → 1 initial + 3 retries), matching DeepSeek.
            //
            // Loop shape (contract 095): both exits RETURN — `Ok` records the
            // success, builds and returns the stream, and the last attempt's
            // real error is returned as-is. Loop exhaustion therefore surfaces
            // the LAST REAL error; the `loop` form makes a synthetic
            // post-loop fallback branch structurally impossible (there is no
            // code after the loop).
            let attempts = self.config.max_retries + 1;
            let mut attempt = 0;
            // A server `Retry-After` directive from the latest 429/503
            // replaces the ladder for that one retry (contract 216).
            let mut retry_after: Option<Duration> = None;
            // Contract 191: one redacted request summary per dispatch cycle
            // (the body is fixed across retry attempts) — build it once
            // instead of re-serializing the message history per attempt.
            crate::debug::report(&self.debug_sink, || crate::debug::request_report(&request));
            let body = self.build_body(&request);
            loop {
                if self.breaker_is_open() {
                    return Err(ProviderError::CircuitOpen);
                }
                match self.attempt_once(&body, &mut retry_after).await {
                    Ok(resp) => {
                        // The breaker records this stream's outcome when the
                        // BODY finishes (2026-10-22 review fix): a 200 whose
                        // body then fails is a failed cycle, not a success.
                        let bytes = resp.bytes_stream();
                        let sse = sse::parse_sse(bytes);
                        let stream = crate::with_breaker_outcome(
                            crate::with_idle_timeout(sse, self.config.stream_idle_timeout),
                            std::sync::Arc::clone(&self.breaker),
                        );
                        let streaming = crate::debug::ReportingStream::box_stream(
                            Box::pin(stream),
                            self.debug_sink.clone(),
                        );
                        return Ok(streaming);
                    }
                    // Zero-config endpoint tolerance: the capability was just
                    // recorded, so the NEXT stream_chat call builds its body
                    // without the rejected param. The typed error hands the
                    // discovery to the dispatch layer — it retries the same
                    // request immediately (no retry budget spent) and emits
                    // the operator-facing provider_adapted record.
                    Err(ProviderError::ParamRejected { param }) => {
                        crate::debug::report(&self.debug_sink, || {
                            let message =
                                format!("endpoint rejected optional param {param}; stripped");
                            crate::debug::DebugTraceReport {
                                category: "param_adapted",
                                message,
                            }
                        });
                        return Err(ProviderError::ParamRejected { param });
                    }
                    Err(e) => {
                        if is_retryable(&e) && attempt + 1 < attempts {
                            // A retried attempt is not a breaker failure: the
                            // breaker counts failed dispatch CYCLES (see
                            // `CircuitBreaker`), recorded once below.
                            let wait = retry_after
                                .take()
                                .unwrap_or_else(|| backoff.next_interval());
                            crate::debug::report(&self.debug_sink, || {
                                crate::backoff::retry_backoff_report(attempt, wait, &e)
                            });
                            tracing::warn!(
                                provider = "openai",
                                attempt,
                                retry_in_ms = wait.as_millis(),
                                error = %e,
                                "retrying provider request"
                            );
                            tokio::time::sleep(wait).await;
                            attempt += 1;
                        } else {
                            // A permanent client error (auth, bad request,
                            // 404) is not a capacity failure and must not
                            // open the circuit (same discipline as DeepSeek /
                            // contract 045: only network / 5xx / 429 count).
                            if !crate::backoff::is_permanent_client_error(&e) {
                                self.record_failure();
                            }
                            return Err(e);
                        }
                    }
                }
            }
        })
    }
}

/// Builds a stable, model-scoped `prompt_cache_key` clamped to 64 characters.
///
/// The clamp is char-boundary safe: truncating at a fixed byte index would
/// panic when the index lands inside a multi-byte UTF-8 character of a
/// config-supplied model name.
#[must_use]
pub fn cache_key(model: &str) -> String {
    let key = format!("shadow:{model}");
    match key.char_indices().nth(CACHE_KEY_MAX_CHARS) {
        Some((byte_index, _)) => key[..byte_index].to_owned(),
        None => key,
    }
}

/// The (endpoint, model) → rejected-param ledger's inner type.
type ParamCapabilityLedger = std::sync::Mutex<
    std::collections::HashMap<(String, String), std::collections::BTreeSet<String>>,
>;

/// The optional cache params shadow injects into every `/chat/completions`
/// body. The names double as the 400-body markers: they are highly specific
/// tokens, so a rejection text containing one is unambiguous evidence the
/// ENDPOINT rejected that param — a genuine request defect never mentions
/// them. Public because the strip-and-retry bound in shadow-core's dispatch
/// helper derives from this list's length — the injection site is the single
/// source for how many corrections can ever converge.
pub const OPTIONAL_CACHE_PARAMS: [&str; 2] = ["prompt_cache_retention", "prompt_cache_key"];

/// The process-level (endpoint, model) → rejected-params ledger. Process
/// level because the pair survives adapter re-instantiation: a model swap
/// rebuilds the provider, and the learned capability must not be forgotten
/// (every forgetting is another 400 round trip). The pair key keeps one
/// model's rejection from stripping another model's params on the same
/// gateway (production topology: the endpoint served deepseek fine and
/// rejected glm), and isolates every test's random-port endpoint.
fn capability_ledger() -> &'static ParamCapabilityLedger {
    static LEDGER: std::sync::OnceLock<ParamCapabilityLedger> = std::sync::OnceLock::new();
    LEDGER.get_or_init(std::sync::Mutex::default)
}

/// Reads the params the (endpoint, model) pair has rejected by name.
fn rejected_params(endpoint: &str, model: &str) -> std::collections::BTreeSet<String> {
    // Poisoned locks recover, never silently drop (the `PolicyGate`
    // convention): the panic that poisoned it already recorded the fact.
    let guard = match capability_ledger().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    // The overwhelmingly common healthy-endpoint shape: an empty ledger must
    // not pay key construction plus a set clone on the per-request hot path.
    if guard.is_empty() {
        return std::collections::BTreeSet::new();
    }
    guard
        .get(&(endpoint.to_owned(), model.to_owned()))
        .cloned()
        .unwrap_or_default()
}

/// Records that the (endpoint, model) pair rejected `param` by name.
fn record_rejected_param(endpoint: &str, model: &str, param: &str) {
    let mut guard = match capability_ledger().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard
        .entry((endpoint.to_owned(), model.to_owned()))
        .or_default()
        .insert(param.to_owned());
}

/// Returns the injected param the 400 error text names, when that param is
/// actually present in the request body that was rejected. `None` for any
/// other 400 — a genuine request defect surfaces as the plain upstream
/// error and never triggers a strip-and-retry.
fn named_rejected_param(message: &str, body: &Value) -> Option<&'static str> {
    OPTIONAL_CACHE_PARAMS
        .into_iter()
        .find(|param| message.contains(param) && body.get(*param).is_some())
}

/// Projects the core messages onto the Chat Completions wire (contract 181).
///
/// The official schema makes a `tool` role message's content part TEXT-ONLY
/// (`ChatCompletionRequestToolMessageContentPart` is a oneOf with a single
/// text variant), so an image-bearing tool result is SPLIT: the tool message
/// keeps the text face and a user message carrying the image `image_url`
/// parts immediately follows it. Plain-text messages serialize through the
/// message's own `Serialize` impl exactly as before — byte-identical to
/// pre-181 requests.
#[must_use]
pub(crate) fn project_messages(messages: &[crate::provider::ChatMessage]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        let has_parts = message.content_parts.is_some();
        let has_images = message.content_parts.as_ref().is_some_and(|parts| {
            parts
                .iter()
                .any(|p| matches!(p, crate::provider::ContentPart::Image { .. }))
        });
        // Serialize the message itself, then strip the internal-representation
        // field: `content_parts` is the core model's carrier, not Chat
        // Completions schema — a parts message projects its wire content
        // below, and the residue must not ride the request (contract 181
        // revision: zero internal fields on the wire). The skeleton is the
        // crate-shared `wire_message_base` (review round 2, PN-1 reuse).
        let mut value = crate::provider::wire_message_base(message);
        if message.role == "tool" && has_parts {
            // The tool face: content parts reduce to their joined text —
            // the tool message itself NEVER carries an image.
            let text = message
                .content_parts
                .as_ref()
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|p| p.as_text())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            value["content"] = json!(text);
        } else if has_parts {
            // The user face: parts project to `{type:"text"}` /
            // `{type:"image_url", image_url:{url: data URL}}` objects.
            let content = message
                .content_parts
                .as_ref()
                .map(|parts| {
                    parts
                        .iter()
                        .map(|part| match part {
                            crate::provider::ContentPart::Text { text } => {
                                json!({ "type": "text", "text": text })
                            }
                            crate::provider::ContentPart::Image {
                                media_type, data, ..
                            } => json!({
                                "type": "image_url",
                                "image_url": {
                                    "url": format!("data:{media_type};base64,{data}"),
                                },
                            }),
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            value["content"] = json!(content);
        }
        out.push(value);
        // The split (contract 181): an image-bearing tool result is followed
        // by one user message carrying the images so the endpoint sees them.
        if message.role == "tool" && has_images {
            let images = message
                .content_parts
                .as_ref()
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|part| match part {
                            crate::provider::ContentPart::Image {
                                media_type, data, ..
                            } => Some(json!({
                                "type": "image_url",
                                "image_url": {
                                    "url": format!("data:{media_type};base64,{data}"),
                                },
                            })),
                            crate::provider::ContentPart::Text { .. } => None,
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            out.push(json!({
                "role": "user",
                "content": images,
            }));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use futures::StreamExt;

    use super::{EffortLevel, OpenAIProvider, OpenAIProviderConfig, cache_key};
    use crate::credential::{CredentialResolver, Secret};
    use crate::error::ProviderError;
    use crate::provider::{ChatMessage, ChatRequest, Provider, ProviderChunk};

    /// Reads a client request until the header terminator or EOF.
    fn read_request(stream: &mut TcpStream) -> Vec<u8> {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets timeout");
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return buf,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        return buf;
                    }
                    if buf.len() > 8192 {
                        return buf;
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return buf;
                }
                Err(_) => return buf,
            }
        }
    }

    /// Writes a well-framed HTTP/1.1 response and closes the connection.
    fn respond(stream: &mut TcpStream, status_line: &str, body: &str) {
        let response = format!(
            "{status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    }

    /// Serves a single SSE 200 response, returning the base URL.
    #[tokio::test]
    async fn test_max_retries_zero_still_attempts() {
        // Batch 4c2 (third-party review PN-7): the retry budget is a public
        // config field (the DeepSeek parity face) — `max_retries = 0` must
        // still make exactly one attempt and surface the real provider
        // error instead of a synthetic "retries exhausted".
        // A RETRYABLE failure (503) is the discriminating shape: with
        // max_retries = 0 the endpoint sees exactly ONE request; the old
        // private-constant budget would have retried it to exhaustion.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        // ONE accepted request, then the thread returns: a client with a
        // wrong (default) budget would retry against a CLOSED port — its
        // error changes shape and the `seen == 1` assert fails.
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let _ = read_request(&mut stream);
            respond(&mut stream, "HTTP/1.1 503 Service Unavailable", "");
            1_usize
        });
        let config = OpenAIProviderConfig {
            base_url: format!("http://{addr}"),
            api_key: Some(Secret::new("test-key".to_owned())),
            max_retries: 0,
            ..OpenAIProviderConfig::new("gpt-test")
        };
        let provider = OpenAIProvider::new(config);
        let Err(err) = provider.stream_chat(mock_request()).await else {
            panic!("a 503 endpoint must not produce a stream");
        };
        assert!(
            matches!(
                err,
                crate::error::ProviderError::RateLimited { .. }
                    | crate::error::ProviderError::Upstream { .. }
            ),
            "the real retryable error surfaces, got {err}"
        );
        let seen = thread.join().expect("server thread joins");
        assert_eq!(seen, 1, "max_retries = 0 makes exactly one attempt");
    }

    fn serve_sse(body: &'static str) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let _ = read_request(&mut stream);
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                body,
            );
        });
        (format!("http://{addr}"), handle)
    }

    /// Serves a single request and echoes the Authorization header back as the
    /// SSE body prefix, so the test can assert the resolved credential.
    fn serve_capturing_auth() -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let request = read_request(&mut stream);
            let text = String::from_utf8_lossy(&request);
            let auth = text
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("authorization:")
                        .map(|value| value.trim().to_owned())
                })
                .unwrap_or_default();
            let body = format!(
                "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{auth}\"}}}}]}}\n\n\
                 data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":10,\"prompt_tokens_details\":{{\"cached_tokens\":0}}}}}}\n\n\
                 data: [DONE]\n\n"
            );
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                &body,
            );
        });
        (format!("http://{addr}"), handle)
    }

    fn mock_request() -> ChatRequest {
        ChatRequest {
            model: "gpt-5".to_owned(),
            messages: vec![ChatMessage::text("user", "hi")],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
        }
    }

    /// Drives one `stream_chat` call and asserts its outcome shape: either
    /// it streams to completion (`expect_param = None`), or it surfaces the
    /// typed `ParamRejected` discovery naming exactly `expect_param` — the
    /// caller retries, the adapter has recorded the capability.
    async fn drive_stream(
        provider: &OpenAIProvider,
        request: ChatRequest,
        expect_param: Option<&str>,
    ) {
        match provider.stream_chat(request).await {
            Ok(mut stream) => {
                assert!(
                    expect_param.is_none(),
                    "expected a ParamRejected signal for {expect_param:?}"
                );
                while let Some(item) = stream.next().await {
                    item.expect("chunk ok");
                }
            }
            Err(ProviderError::ParamRejected { param }) => {
                assert_eq!(
                    Some(param.as_str()),
                    expect_param,
                    "the discovery names the rejected param"
                );
            }
            Err(error) => panic!("unexpected provider error: {error}"),
        }
    }

    /// The minimal ok SSE replay body shared by the adaptation fixtures: one
    /// text delta, a usage tail with cached tokens, DONE.
    const OK_SSE_BODY: &str = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"prompt_tokens_details\":{\"cached_tokens\":1}}}\n\n",
        "data: [DONE]\n\n"
    );

    /// A chat request over `model` — the ledger-isolation knob for the
    /// adaptation fixtures: distinct model names keep the process-global
    /// (endpoint, model) ledger from leaking a learned rejection across
    /// tests when ephemeral ports are reused.
    fn request_with_model(model: &str) -> ChatRequest {
        ChatRequest {
            model: model.to_owned(),
            ..mock_request()
        }
    }

    fn provider_at(base_url: String) -> OpenAIProvider {
        OpenAIProvider::with_credential(
            OpenAIProviderConfig::new("gpt-5")
                .base_url(base_url)
                .effort(EffortLevel::High),
            Secret::new("test-key".to_owned()),
        )
    }

    #[test]
    fn test_openai_no_responses_api() {
        // The Responses API transport is excluded from shadow (contract 021 /
        // REQ-SHADOW-007). The scan is the ONE shared implementation in the
        // crate's test_support (review 2026-09-25 PR-4); this binding keeps
        // the 021 scenario anchor.
        crate::test_support::assert_no_responses_api();
    }

    #[test]
    fn test_openai_capability_model() {
        let capability = crate::capability::ProviderCapability::openai();
        assert_eq!(
            capability.control_method,
            crate::capability::CacheControlMethod::Automatic
        );
        assert!(!capability.warm_up_supported);
        assert!(capability.min_cacheable_tokens >= 1024);
        assert_eq!(
            capability.usage_field_mapping.hit,
            "prompt_tokens_details.cached_tokens"
        );
    }

    #[test]
    fn test_prompt_cache_key_routing() {
        let provider = provider_at("http://127.0.0.1:1".to_owned());
        let body = provider.build_body(&mock_request());
        let key = body["prompt_cache_key"]
            .as_str()
            .expect("cache key present");
        assert!(key.len() <= super::CACHE_KEY_MAX_CHARS, "key clamped to 64");
        assert!(key.starts_with("shadow:"), "stable model-scoped key: {key}");
        assert_eq!(
            body["prompt_cache_retention"],
            serde_json::json!("24h"),
            "explicit 24h retention"
        );
        // Exact full-auto cache: the request also sets the include-usage stream
        // option so the hit metrics are measurable.
        assert_eq!(body["stream"], serde_json::json!(true));
    }

    #[test]
    fn test_usage_metric_mapping() {
        let body = concat!(
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3000,\"prompt_tokens_details\":{\"cached_tokens\":2500}}}\n\n",
            "data: [DONE]\n\n"
        );
        let (base_url, thread) = serve_sse(body);
        let provider = provider_at(base_url);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds");
        let usage = runtime.block_on(async {
            let mut stream = provider
                .stream_chat(mock_request())
                .await
                .expect("stream starts");
            let mut usage = None;
            while let Some(item) = stream.next().await {
                if let ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                    completion_tokens: _completion_tokens,
                } = item.expect("chunk ok")
                {
                    usage = Some((prompt_cache_hit_tokens, prompt_cache_miss_tokens));
                }
            }
            usage
        });
        assert_eq!(
            usage,
            Some((2500, 500)),
            "hit from cached_tokens, miss = prompt_tokens - cached"
        );
        thread.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_chat_completions_stream() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"prompt_tokens_details\":{\"cached_tokens\":6}}}\n\n",
            "data: [DONE]\n\n"
        );
        let (base_url, thread) = serve_sse(body);
        let provider = provider_at(base_url);
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts");
        let mut text = String::new();
        while let Some(item) = stream.next().await {
            if let ProviderChunk::Text { text: t } = item.expect("chunk ok") {
                text.push_str(&t);
            }
        }
        assert_eq!(text, "Hello world");
        thread.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_compat_api_key_auth() {
        // Credential resolution order: env wins over the auth file (the
        // OS-keyring leg was retired — review 2026-09-25 PR-1). The resolver
        // consults the injected env reader first and returns the env value
        // before any file source.
        let (base_url, thread) = serve_capturing_auth();
        let reader: crate::credential::EnvReader =
            std::sync::Arc::new(|_| Some("sk-env-resolved".to_owned()));
        let resolver = CredentialResolver::new("OPENAI_TEST_API_KEY", None).with_env_reader(reader);
        let provider = OpenAIProvider::from_resolver(
            OpenAIProviderConfig::new("gpt-5").base_url(base_url),
            &resolver,
        )
        .expect("key resolves");
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts");
        let mut text = String::new();
        while let Some(item) = stream.next().await {
            if let ProviderChunk::Text { text: t } = item.expect("chunk ok") {
                text.push_str(&t);
            }
        }
        // The mock echoes the Authorization header into the streamed text.
        assert!(
            text.contains("sk-env-resolved"),
            "resolved env credential sent as bearer: {text}"
        );
        thread.join().expect("server thread joins");
    }

    #[test]
    fn test_effort_level_mapping_135() {
        test_effort_level_mapping();
    }

    #[test]
    fn test_effort_level_mapping() {
        let provider = provider_at("http://127.0.0.1:1".to_owned());
        let body = provider.build_body(&mock_request());
        assert_eq!(body["reasoning_effort"], serde_json::json!("high"));
        // The default level is omitted from the wire so endpoints without a
        // `reasoning_effort` parameter are not rejected; an explicit level is
        // still sent (and flipping it still changes the request bytes).
        let default_provider = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5").base_url("http://127.0.0.1:1".to_owned()),
        );
        assert!(
            default_provider
                .build_body(&mock_request())
                .get("reasoning_effort")
                .is_none(),
            "the default effort is omitted from the request body"
        );
    }

    #[test]
    fn test_max_tokens_serialized() {
        let provider = provider_at("http://127.0.0.1:1".to_owned());
        let mut request = mock_request();
        assert!(
            provider.build_body(&request).get("max_tokens").is_none(),
            "absent cap is not serialized"
        );
        request.max_tokens = Some(200);
        assert_eq!(
            provider.build_body(&request)["max_tokens"],
            serde_json::json!(200),
            "a caller-specified cap reaches the wire"
        );
    }

    #[test]
    fn test_openai_runtime_effort_override_reaches_wire() {
        // Contract 182: a runtime effort swap after construction reaches the
        // next request body — the session-only semantics the TUI /effort
        // command relies on. The constructor value is replaced, not merged.
        let provider = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5").base_url("http://127.0.0.1:1".to_owned()),
        );
        assert!(
            provider
                .build_body(&mock_request())
                .get("reasoning_effort")
                .is_none()
        );
        provider.set_effort(EffortLevel::High);
        assert_eq!(provider.effort(), EffortLevel::High);
        assert_eq!(
            provider.build_body(&mock_request())["reasoning_effort"],
            serde_json::json!("high")
        );
    }

    #[test]
    fn test_fast_mode_latch() {
        let fast = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5")
                .base_url("http://127.0.0.1:1".to_owned())
                .fast(),
        );
        let plain = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5").base_url("http://127.0.0.1:1".to_owned()),
        );
        let fast_bytes = fast.build_body(&mock_request());
        let plain_bytes = plain.build_body(&mock_request());
        assert_eq!(fast_bytes["reasoning"]["fast"], serde_json::json!(true));
        assert!(plain_bytes.get("reasoning").is_none());
        // The flip changes the request bytes, so cache-break attribution can
        // detect it.
        assert_ne!(fast_bytes, plain_bytes);
    }

    #[test]
    fn test_thinking_latch() {
        let thinking = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5")
                .base_url("http://127.0.0.1:1".to_owned())
                .thinking(),
        );
        let plain = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5").base_url("http://127.0.0.1:1".to_owned()),
        );
        let thinking_body = thinking.build_body(&mock_request());
        let plain_body = plain.build_body(&mock_request());
        assert_eq!(
            thinking_body["thinking"]["type"],
            serde_json::json!("enabled")
        );
        assert!(plain_body.get("thinking").is_none());
        assert_ne!(thinking_body, plain_body);
    }

    #[test]
    fn test_openai_429_retries_with_backoff_95() {
        test_openai_429_retries_with_backoff();
    }

    #[test]
    fn test_openai_429_retries_with_backoff_91() {
        test_openai_429_retries_with_backoff();
    }

    #[tokio::test]
    async fn test_openai_429_retries_with_backoff() {
        // Two 429s then a 200 stream: the adapter must retry through the
        // shared backoff and succeed instead of failing the whole turn on the
        // first rate limit (contract 080).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for i in 0..3 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                if i < 2 {
                    respond(&mut stream, "HTTP/1.1 429 Too Many Requests", "");
                } else {
                    let body = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"prompt_tokens_details\":{\"cached_tokens\":1}}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    respond(
                        &mut stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                        body,
                    );
                }
            }
        });
        let provider = provider_at(format!("http://{addr}"));
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts after retries");
        let mut text = String::new();
        while let Some(item) = stream.next().await {
            if let ProviderChunk::Text { text: t } = item.expect("chunk ok") {
                text.push_str(&t);
            }
        }
        assert_eq!(text, "ok", "third attempt succeeds");
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_rejected_param_strips_retries_and_sticks() {
        // Zero-config endpoint tolerance (production 2026-10-15, BytePlus
        // GLM): a strict endpoint 400s on `prompt_cache_retention` with the
        // parameter named in the error body. The adapter strips the named
        // parameter and retries immediately (no backoff, no retry budget),
        // and the capability sticks: later requests on the same
        // endpoint-model pair never send it again, so the request bytes stay
        // stable for the cache-prefix law.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            // Attempt 1: both cache params ride the body; the endpoint
            // rejects retention by name.
            let (mut stream, _) = listener.accept().expect("accepts");
            let first = String::from_utf8_lossy(&read_request(&mut stream)).to_string();
            assert!(
                first.contains("\"prompt_cache_retention\""),
                "the first request sends the retention param"
            );
            respond(
                &mut stream,
                "HTTP/1.1 400 Bad Request",
                "{\"error\":{\"message\":\"[code=invalid_request_error] prompt_cache_retention is unsupported; omit it\",\"type\":\"invalid_request_error\"}}",
            );
            // Attempt 2 (the self-correction): retention gone, key kept.
            let (mut stream, _) = listener.accept().expect("accepts");
            let second = String::from_utf8_lossy(&read_request(&mut stream)).to_string();
            assert!(
                !second.contains("\"prompt_cache_retention\""),
                "the retry strips the rejected param: {second}"
            );
            assert!(
                second.contains("\"prompt_cache_key\""),
                "the retry keeps the accepted param"
            );
            let body = OK_SSE_BODY;
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                body,
            );
            // A later request never re-sends the stripped param.
            let (mut stream, _) = listener.accept().expect("accepts");
            let third = String::from_utf8_lossy(&read_request(&mut stream)).to_string();
            assert!(
                !third.contains("\"prompt_cache_retention\""),
                "the capability sticks across requests: {third}"
            );
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                body,
            );
        });
        let provider = provider_at(format!("http://{addr}"));
        drive_stream(
            &provider,
            request_with_model("gpt-5-adapt-retention"),
            Some("prompt_cache_retention"),
        )
        .await;
        drive_stream(&provider, request_with_model("gpt-5-adapt-retention"), None).await;
        // The third server segment: a later call on the same pair never
        // re-sends the stripped param (the learned capability sticks).
        drive_stream(&provider, request_with_model("gpt-5-adapt-retention"), None).await;
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_stripped_param_capability_is_model_scoped() {
        // The capability key is the (endpoint, model) pair, not the endpoint
        // alone: one model's rejection must not strip the parameter for a
        // different model on the SAME endpoint (production topology — the
        // gateway served deepseek fine and rejected glm).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            // Model A is rejected by name → strip → retry succeeds.
            let (mut stream, _) = listener.accept().expect("accepts");
            assert!(String::from_utf8_lossy(&read_request(&mut stream)).contains("model_a"));
            respond(
                &mut stream,
                "HTTP/1.1 400 Bad Request",
                "{\"error\":{\"message\":\"prompt_cache_key is unsupported\",\"type\":\"invalid_request_error\"}}",
            );
            let (mut stream, _) = listener.accept().expect("accepts");
            let retry = String::from_utf8_lossy(&read_request(&mut stream)).to_string();
            assert!(!retry.contains("\"prompt_cache_key\""), "stripped: {retry}");
            let body = OK_SSE_BODY;
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                body,
            );
            // Model B on the SAME endpoint keeps the param (fresh capability).
            let (mut stream, _) = listener.accept().expect("accepts");
            let other = String::from_utf8_lossy(&read_request(&mut stream)).to_string();
            assert!(
                other.contains("\"prompt_cache_key\""),
                "a different model starts clean: {other}"
            );
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                body,
            );
        });
        let provider = provider_at(format!("http://{addr}"));
        drive_stream(
            &provider,
            request_with_model("model_a"),
            Some("prompt_cache_key"),
        )
        .await;
        drive_stream(&provider, request_with_model("model_a"), None).await;
        drive_stream(&provider, request_with_model("model_b"), None).await;
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_unnamed_400_stays_upstream_error() {
        // A 400 whose body names NONE of our optional params is a genuine
        // request defect: it must surface as the plain upstream error, never
        // trigger a strip-and-retry (no blind parameter amputation).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let _ = read_request(&mut stream);
            respond(
                &mut stream,
                "HTTP/1.1 400 Bad Request",
                "{\"error\":{\"message\":\"messages is malformed\",\"type\":\"invalid_request_error\"}}",
            );
        });
        let provider = provider_at(format!("http://{addr}"));
        let error = match provider.stream_chat(mock_request()).await {
            Ok(_) => panic!("genuine 400 must surface as an error"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("upstream error (HTTP 400)"),
            "unnamed 400 stays an upstream error: {error}"
        );
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_double_rejection_converges_without_loop() {
        // A gateway that rejects BOTH optional params by name: the adapter
        // strips one per rejection and retries immediately — after at most
        // two corrections the request is bare and any further 400 surfaces
        // as the plain upstream error (the loop is bounded by the param
        // count, never spins).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let _ = read_request(&mut stream);
            respond(
                &mut stream,
                "HTTP/1.1 400 Bad Request",
                "{\"error\":{\"message\":\"prompt_cache_retention is unsupported\",\"type\":\"invalid_request_error\"}}",
            );
            let (mut stream, _) = listener.accept().expect("accepts");
            let second = String::from_utf8_lossy(&read_request(&mut stream)).to_string();
            assert!(!second.contains("\"prompt_cache_retention\""));
            respond(
                &mut stream,
                "HTTP/1.1 400 Bad Request",
                "{\"error\":{\"message\":\"prompt_cache_key is unsupported\",\"type\":\"invalid_request_error\"}}",
            );
            let (mut stream, _) = listener.accept().expect("accepts");
            let third = String::from_utf8_lossy(&read_request(&mut stream)).to_string();
            assert!(!third.contains("\"prompt_cache_key\""), "stripped: {third}");
            let body = OK_SSE_BODY;
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                body,
            );
        });
        let provider = provider_at(format!("http://{addr}"));
        drive_stream(
            &provider,
            request_with_model("gpt-5-adapt-double"),
            Some("prompt_cache_retention"),
        )
        .await;
        drive_stream(
            &provider,
            request_with_model("gpt-5-adapt-double"),
            Some("prompt_cache_key"),
        )
        .await;
        drive_stream(&provider, request_with_model("gpt-5-adapt-double"), None).await;
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_circuit_breaker_opens_on_sustained_5xx() {
        // Sustained 503s open the breaker; further calls fail fast with
        // CircuitOpen instead of hammering the endpoint every turn (contract
        // 080). The breaker counts failed dispatch cycles: with a zero retry
        // budget each call is one cycle, so five failed calls open it.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for _ in 0..5 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                respond(&mut stream, "HTTP/1.1 503 Service Unavailable", "");
            }
        });
        let mut config = OpenAIProviderConfig::new("gpt-5")
            .base_url(format!("http://{addr}"))
            .effort(EffortLevel::High);
        config.max_retries = 0;
        let provider = OpenAIProvider::with_credential(config, Secret::new("test-key".to_owned()));
        for call in 0..5 {
            let outcome = provider.stream_chat(mock_request()).await;
            assert!(
                matches!(
                    outcome,
                    Err(crate::error::ProviderError::RateLimited { .. })
                ),
                "call {call} surfaces the real 503"
            );
        }
        // The breaker is open now: the next call is rejected up front, before
        // any connection (the test server only serves 5 connections).
        let sixth = provider.stream_chat(mock_request()).await;
        assert!(
            matches!(sixth, Err(crate::error::ProviderError::CircuitOpen)),
            "open breaker fails fast"
        );
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_body_failure_after_200_counts_toward_the_breaker() {
        // 2026-10-22 review fix: the adapter recorded a breaker SUCCESS as
        // soon as `attempt_once` yielded a 200, before reading a single SSE
        // frame. A gateway that answers 200 and then resets the connection
        // therefore reset the streak on every request: the breaker never
        // opened, and the "5 genuinely failed cycles" contract was
        // unreachable for exactly the outage shape it exists for.
        //
        // Each call below gets a 200 whose body is a truncated SSE frame with
        // no terminating [DONE]; the stream surfaces a failure. Five such
        // cycles must open the circuit.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for _ in 0..5 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = read_request(&mut stream);
                // A 200 whose advertised body is truncated: the headers
                // promise N bytes and the connection closes early, so the
                // transport surfaces an error while the body is read — the
                // real "gateway answers then dies" shape.
                let partial = "data: {\"choices\":";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                     Content-Length: {}\r\n\r\n{partial}",
                    partial.len() + 512
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        let mut config = OpenAIProviderConfig::new("gpt-5")
            .base_url(format!("http://{addr}"))
            .effort(EffortLevel::High);
        config.max_retries = 0;
        let provider = OpenAIProvider::with_credential(config, Secret::new("test-key".to_owned()));
        for _call in 0..5 {
            let outcome = provider.stream_chat(mock_request()).await;
            if let Ok(mut stream) = outcome {
                // Drive the body: the failure is raised while reading it.
                while stream.next().await.is_some() {}
            }
        }
        assert!(
            provider.breaker_is_open(),
            "five failed bodies must open the circuit"
        );
        assert!(
            matches!(
                provider.stream_chat(mock_request()).await,
                Err(crate::error::ProviderError::CircuitOpen)
            ),
            "the open breaker fails fast"
        );
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_clean_body_still_resets_the_breaker() {
        // The other half: a body that ends cleanly must still count as a
        // success, or the new accounting would open the breaker on a healthy
        // endpoint.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let _ = read_request(&mut stream);
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                "data: [DONE]\n\n",
            );
        });
        let provider = provider_at(format!("http://{addr}"));
        let mut stream = provider.stream_chat(mock_request()).await.expect("streams");
        while stream.next().await.is_some() {}
        assert!(
            !provider.breaker_is_open(),
            "a clean body leaves the circuit closed"
        );
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_concurrent_transient_503_does_not_trip_breaker() {
        // 2026-10-22 field report: a parent plus three delegated children
        // share ONE adapter (one breaker). A short gateway 503 blip hit every
        // in-flight stream; counting each retried attempt reached the
        // threshold of 5 inside one backoff ladder and failed all of them
        // with CircuitOpen at once. Retried attempts must not count: four
        // concurrent streams whose first two attempts each draw a 503 (eight
        // failed attempts in total) all recover once the endpoint does.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for served in 0..12 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                if served < 8 {
                    respond(&mut stream, "HTTP/1.1 503 Service Unavailable", "");
                } else {
                    respond(
                        &mut stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                        "data: [DONE]\n\n",
                    );
                }
            }
        });
        let provider = provider_at(format!("http://{addr}"));
        let outcomes =
            futures::future::join_all((0..4).map(|_| provider.stream_chat(mock_request()))).await;
        // Assert before joining: a regressed breaker stops the streams short
        // of the server's twelve connections, and the join would block.
        for (index, outcome) in outcomes.iter().enumerate() {
            assert!(
                outcome.is_ok(),
                "stream {index} recovers after the blip: {:?}",
                outcome.as_ref().err()
            );
        }
        assert!(
            !provider.breaker_is_open(),
            "a recovered blip leaves the circuit closed"
        );
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_auth_and_404_do_not_trip_circuit() {
        // 401 errors surface immediately (no retry) and never count toward
        // the breaker; a 404 likewise leaves the circuit closed (contract
        // 080, aligned with the DeepSeek discipline).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                if i == 0 {
                    respond(&mut stream, "HTTP/1.1 401 Unauthorized", "");
                } else {
                    respond(&mut stream, "HTTP/1.1 404 Not Found", "");
                }
            }
        });
        let provider = provider_at(format!("http://{addr}"));
        let auth_error = provider.stream_chat(mock_request()).await;
        let Err(auth_error) = auth_error else {
            panic!("401 must not produce a stream")
        };
        assert!(
            matches!(auth_error, crate::error::ProviderError::Auth(_)),
            "auth error, no retry: {auth_error}"
        );
        let not_found = provider.stream_chat(mock_request()).await;
        let Err(not_found) = not_found else {
            panic!("404 must not produce a stream")
        };
        assert!(
            matches!(
                not_found,
                crate::error::ProviderError::Upstream { status: 404, .. }
            ),
            "404 surfaces: {not_found}"
        );
        handle.join().expect("server thread joins");
        assert!(
            !provider.breaker_is_open(),
            "auth/404 never open the capacity circuit"
        );
    }

    #[test]
    fn test_openai_effort_max_maps_to_high_84() {
        test_openai_effort_max_maps_to_high();
    }

    #[test]
    fn test_openai_effort_max_maps_to_high() {
        // `max` saturates to `high` on the wire: OpenAI chat-completions
        // accepts only the low/medium/high family (contract 080).
        assert_eq!(EffortLevel::Max.reasoning_effort(), "high");
        assert_eq!(EffortLevel::High.reasoning_effort(), "high");
        assert_eq!(EffortLevel::Medium.reasoning_effort(), "medium");
        assert_eq!(EffortLevel::Low.reasoning_effort(), "low");
        // FromStr still accepts `max` (the CLI surface is unchanged).
        assert_eq!(
            "max".parse::<EffortLevel>().expect("max parses"),
            EffortLevel::Max
        );
        let provider = OpenAIProvider::with_credential(
            OpenAIProviderConfig::new("gpt-5")
                .base_url("http://127.0.0.1:1")
                .effort(EffortLevel::Max),
            crate::credential::Secret::new("k".to_owned()),
        );
        assert_eq!(
            provider.build_body(&mock_request())["reasoning_effort"],
            serde_json::json!("high"),
            "the wire value is clamped to the legal maximum"
        );
    }

    #[test]
    fn test_invalid_effort_rejected() {
        let error = "turbo"
            .parse::<EffortLevel>()
            .expect_err("invalid rejected");
        assert!(error.contains("invalid effort level"), "{error}");
        assert_eq!("high".parse::<EffortLevel>(), Ok(EffortLevel::High));
    }

    #[test]
    fn test_cache_key_clamped() {
        let long_model = "very-long-model-name-".repeat(8);
        let key = cache_key(&long_model);
        assert!(key.len() <= super::CACHE_KEY_MAX_CHARS);
    }

    #[test]
    fn test_openai_tool_image_splits_to_user_message() {
        // Contract 181 (official schema: a tool message's content part is
        // TEXT-ONLY): an image-bearing tool result wires as the tool message
        // with its text, immediately followed by a user message carrying the
        // image as an image_url data-URL part.
        let provider = provider_at("http://127.0.0.1:1".to_owned());
        let request = ChatRequest {
            model: "gpt-5".to_owned(),
            messages: vec![
                ChatMessage::text("user", "look"),
                ChatMessage::tool_result_parts(
                    "call-i",
                    vec![
                        crate::provider::ContentPart::Text {
                            text: "[Image: logo.png]".to_owned(),
                        },
                        crate::provider::ContentPart::Image {
                            media_type: "image/png".to_owned(),
                            data: "aGVsbG8=".to_owned(),
                            width: None,
                            height: None,
                        },
                    ],
                ),
            ],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
        };
        let body = provider.build_body(&request);
        let messages = body["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 3, "tool + split user message");
        assert_eq!(messages[1]["role"], "tool");
        assert_eq!(
            messages[1]["content"],
            serde_json::json!("[Image: logo.png]"),
            "the tool message carries ONLY text"
        );
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(
            messages[2]["content"][0]["type"],
            serde_json::json!("image_url")
        );
        assert_eq!(
            messages[2]["content"][0]["image_url"]["url"],
            serde_json::json!("data:image/png;base64,aGVsbG8=")
        );
    }

    #[test]
    fn test_openai_user_parts_project_to_image_url() {
        // A parts-face user message (the upload entry) projects its image to
        // an image_url data-URL part; plain messages stay untouched.
        let request = ChatRequest {
            model: "gpt-5".to_owned(),
            messages: vec![ChatMessage::user_parts(vec![
                crate::provider::ContentPart::Text {
                    text: "what is this".to_owned(),
                },
                crate::provider::ContentPart::Image {
                    media_type: "image/jpeg".to_owned(),
                    data: "anM=".to_owned(),
                    width: None,
                    height: None,
                },
            ])],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
        };
        let projected = super::project_messages(&request.messages);
        assert_eq!(projected.len(), 1);
        assert_eq!(
            projected[0]["content"][1]["image_url"]["url"],
            serde_json::json!("data:image/jpeg;base64,anM=")
        );
        let plain = ChatMessage::text("user", "plain");
        let plain_projected = super::project_messages(std::slice::from_ref(&plain));
        // A plain message keeps its string-content serialization face.
        assert_eq!(plain_projected[0]["content"], serde_json::json!("plain"));
    }

    #[test]
    fn test_openai_projection_strips_internal_parts_field() {
        // Contract 181 revision: `content_parts` is the core model's
        // internal carrier, not Chat Completions schema — the projection
        // removes it from every parts message, so a strict endpoint never
        // sees an unknown field.
        let request = ChatRequest {
            model: "gpt-5".to_owned(),
            messages: vec![ChatMessage::tool_result_parts(
                "call-i",
                vec![
                    crate::provider::ContentPart::Text {
                        text: "[Image: logo.png]".to_owned(),
                    },
                    crate::provider::ContentPart::Image {
                        media_type: "image/png".to_owned(),
                        data: "aGVsbG8=".to_owned(),
                        width: None,
                        height: None,
                    },
                ],
            )],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
        };
        let projected = super::project_messages(&request.messages);
        let serialized = serde_json::to_string(&projected).unwrap_or_default();
        assert!(
            !serialized.contains("content_parts"),
            "the internal field never reaches the wire: {serialized}"
        );
        // A parts USER message gets the same strip.
        let user_parts = ChatRequest {
            model: "gpt-5".to_owned(),
            messages: vec![ChatMessage::user_parts(vec![
                crate::provider::ContentPart::Image {
                    media_type: "image/png".to_owned(),
                    data: "aGVsbG8=".to_owned(),
                    width: None,
                    height: None,
                },
            ])],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
        };
        let projected_user = super::project_messages(&user_parts.messages);
        let user_serialized = serde_json::to_string(&projected_user).unwrap_or_default();
        assert!(
            !user_serialized.contains("content_parts"),
            "the internal field never reaches the wire: {user_serialized}"
        );
    }
}
