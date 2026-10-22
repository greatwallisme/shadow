//! Anthropic Messages adapter (contract 028).
//!
//! The last and most complex adapter: explicit cache breakpoints (at most 4),
//! a `max_tokens: 0` static-prefix warm-up, and the latch discipline that
//! keeps the request bytes stable while the prefix grows. All Anthropic
//! specifics stay here — the core keeps reading only the
//! `crate::capability::ProviderCapability` model.

pub mod sse;

use std::sync::Arc;
use std::sync::RwLock;
use std::time::Duration;

use serde_json::{Value, json};

use crate::capability::{CacheControlMethod, ProviderCapability, TtlPolicy, UsageFieldMapping};
use crate::credential::{AuthFileStore, Secret, SecretStore};
use crate::error::ProviderError;
use crate::openai::EffortLevel;
use crate::provider::{ChatRequest, Provider, Streaming};

/// Default stream idle timeout — re-export of the crate-level single source
/// (contract 084 family symmetry; review 2026-09-25 PR-6 removed the second
/// literal so "three adapters, one value" has no untracked copy).
pub use crate::STREAM_IDLE_TIMEOUT;
/// Minimum cacheable prefix (shared reliability constant).
pub use crate::capability::MIN_CACHEABLE_TOKENS;
/// Default request timeout for the Messages API (shared reliability constant).
pub use crate::capability::REQUEST_TIMEOUT;
/// The Anthropic cache allows at most 4 breakpoints per request.
pub const MAX_BREAKPOINTS: usize = 4;
// Requests with no explicit `max_tokens` resolve their output ceiling from
// the capability table (`max_output_tokens`, overridable via the
// `[provider.anthropic] max_output_tokens` config key — shadow-144). There
// is deliberately NO adapter-local fallback constant: the summary cap stays
// owned by core (`shadow_core::compaction::SUMMARY_CAP_TOKENS`) and the two
// knobs never share a source (contract 103 separation, shadow-144 landing).

/// Thinking budget kept for an UNSET effort (and for `Medium`): identical to
/// the pre-contract-135 hard-coded value, so an unconfigured upgrade emits
/// byte-identical thinking blocks and existing warmed prefixes stay valid.
const THINKING_BUDGET_DEFAULT_TOKENS: u64 = 10_000;
/// `Low` effort thinking budget: the smallest power-of-two tier that stays
/// comfortably above the Messages API extended-thinking minimum.
const THINKING_BUDGET_LOW_TOKENS: u64 = 4_096;
/// `High` effort thinking budget.
const THINKING_BUDGET_HIGH_TOKENS: u64 = 16_384;
/// `Max` effort thinking budget: the largest tier the ladder exposes; raising
/// it further trades latency without a quality step the API documents.
const THINKING_BUDGET_MAX_TOKENS: u64 = 32_768;

/// The Messages API's extended-thinking minimum budget; clamping never goes
/// below it.
const THINKING_MIN_BUDGET_TOKENS: u64 = 1_024;

/// The thinking budget for one effort configuration at the given output cap
/// (contract 138): the tier ladder (135) is table-driven here and nowhere
/// else, then clamped strictly below `max_tokens` — the API rejects a body
/// whose `budget_tokens` is not less than `max_tokens`. Returns `None` when
/// even the minimum legal budget cannot fit, so the caller omits the
/// thinking block instead of sending an illegal request.
#[must_use]
fn thinking_budget_tokens(effort: Option<EffortLevel>, max_tokens: u64) -> Option<u64> {
    let ladder = match effort {
        None | Some(EffortLevel::Medium) => THINKING_BUDGET_DEFAULT_TOKENS,
        Some(EffortLevel::Low) => THINKING_BUDGET_LOW_TOKENS,
        Some(EffortLevel::High) => THINKING_BUDGET_HIGH_TOKENS,
        Some(EffortLevel::Max) => THINKING_BUDGET_MAX_TOKENS,
    };
    let budget = ladder
        .min(max_tokens.saturating_sub(1))
        .max(THINKING_MIN_BUDGET_TOKENS);
    (budget < max_tokens).then_some(budget)
}

/// Anthropic adapter configuration.
#[derive(Debug, Clone)]
pub struct AnthropicConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<Secret>,
    pub max_retries: u32,
    pub request_timeout: Duration,
    pub stream_idle_timeout: Duration,
    /// The workspace proxy decision (contract 234): `None` installs an
    /// explicit-direct client. The assembly sets it from `[proxy]`.
    pub proxy: Option<shadow_protocol::ProxyPlan>,
    /// `anthropic-version` header value.
    pub api_version: String,
    /// thinking / effort configuration latched for the session; flipping it
    /// after the warm-up breaks the cache, so the adapter records the value
    /// the first request used and rejects an inconsistent follow-up.
    pub thinking: bool,
    /// Reasoning effort tier (contract 135): expressed solely through the
    /// thinking `budget_tokens` ladder — the Messages API has no independent
    /// effort parameter (contract 094).
    pub effort: Option<EffortLevel>,
}

impl AnthropicConfig {
    /// Defaults for the given model against the public API.
    #[must_use]
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            base_url: "https://api.anthropic.com".to_owned(),
            model: model.into(),
            api_key: None,
            max_retries: 3,
            request_timeout: REQUEST_TIMEOUT,
            stream_idle_timeout: STREAM_IDLE_TIMEOUT,
            proxy: None,
            api_version: "2023-06-01".to_owned(),
            thinking: false,
            effort: None,
        }
    }

    /// Creates a config for the default model.
    #[must_use]
    pub fn claude_sonnet() -> Self {
        Self::new("claude-sonnet-5")
    }
}

/// The request-level cache options the adapter places (contract 028).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheControlOptions {
    /// `skipCacheWrite`: the request places NO message-level marker, so the
    /// one-shot call writes nothing past the shared static prefix (contract
    /// 190; the marker used to move to the penultimate message and never
    /// produced a read hit — see `message_marker_placed`).
    pub skip_cache_write: bool,
}

/// The breakpoint layout the adapter produced for one request: the static
/// system core and the tool table, plus a message-level marker when
/// `message_marker_placed` — always within the API's 4-breakpoint cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointLayout {
    /// Cache-control placements in prefix order: `(section, ttl)`.
    pub breakpoints: Vec<BreakpointSection>,
}

/// One cache breakpoint placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointSection {
    /// Which section the marker lands on.
    pub section: SectionKind,
    /// The breakpoint TTL; `None` keeps the API default (5m, no `ttl` key).
    pub ttl: Option<CacheTtl>,
}

/// The TTL values the Messages API `cache_control.ephemeral.ttl` field
/// accepts. The wire format is exactly `"5m"` or `"1h"` — the ecosystem
/// (official API, AWS Bedrock, gateways) rejects anything else, so the enum
/// makes an illegal serialization unrepresentable (contract 090).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheTtl {
    /// Five minutes (the API default when `ttl` is omitted).
    FiveMinutes,
    /// One hour (the static system core breakpoint).
    OneHour,
}

impl CacheTtl {
    /// The wire string for the `ttl` field.
    #[must_use]
    pub fn as_wire(self) -> &'static str {
        match self {
            Self::FiveMinutes => "5m",
            Self::OneHour => "1h",
        }
    }
}

/// The sections a breakpoint can land on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionKind {
    /// The static core system prompt (identity header not cached).
    StaticCoreSystem,
    /// The tool table.
    Tools,
    /// The message-level marker on the last message.
    MessageMarker,
}

/// Whether a request carries a message-level marker: the single source of
/// truth shared by `plan_breakpoints` (the declared layout) and
/// `map_messages` (the actual wire placement) so the plan can never drift
/// from the placement. Two exclusions:
///
/// - `skip_cache_write` places NO message marker at all (contract 190 root
///   cause): the compaction one-shot drops the system prompt
///   (`keep_eligible`) and sends `tools: None`, and the Messages API
///   renders the prefix as tools → system → messages, so the request
///   diverges from the main cache entry at byte 0 — the old penultimate
///   marker never produced a single cache read, and every summary paid the
///   1.25x write premium for a dead entry. Uncached at 1x is strictly
///   cheaper than a dead 1.25x write.
/// - Fewer than two non-system messages: the only message IS the volatile
///   tail, so caching it would be the pollution the marker discipline
///   exists to avoid — no marker is declared or placed (contract 094).
fn message_marker_placed(messages: usize, options: CacheControlOptions) -> bool {
    !options.skip_cache_write && messages >= 2
}

/// Anthropic Messages provider.
#[derive(Debug)]
pub struct AnthropicProvider {
    config: Arc<AnthropicConfig>,
    capability: ProviderCapability,
    client: reqwest::Client,
    /// Consecutive-failure circuit breaker shared with the DeepSeek/OpenAI
    /// adapters (contract 100): a sustained failure streak fast-fails without
    /// burning network calls. Permanent client errors (auth / invalid
    /// request) never trip it, matching the sibling adapters' discipline.
    breaker: std::sync::Arc<std::sync::Mutex<crate::backoff::CircuitBreaker>>,
    /// Latch + warm-up state behind ONE mutex: the pair updates atomically
    /// (a warm-up failure flips to Failed and releases the latch in a single
    /// critical section — two locks could be observed half-updated).
    state: std::sync::Mutex<AdapterState>,
    /// Runtime effort override (contract 182): `None` falls back to the
    /// constructor value. Written by the TUI `/effort` command; the write
    /// also resets the latch/warm-up pair so the next request rebuilds the
    /// prefix at the new tier instead of tripping the consistency check.
    effort_override: RwLock<Option<EffortLevel>>,
    /// Debug sink (contract 191): `None` unless the `--debug` assembly
    /// injected one; every report is a no-op while it stays `None`.
    debug_sink: Option<crate::debug::DebugSink>,
}

/// The request-shape configuration a request was built with.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RequestConfigSnapshot {
    thinking: bool,
    effort: Option<EffortLevel>,
}

/// The combined latch + warm-up state (HLD §7.1 latch discipline).
#[derive(Debug, Default)]
struct AdapterState {
    /// The thinking/effort configuration the first request used. All later
    /// requests must match or the prefix cache is invalidated.
    latch: Option<RequestConfigSnapshot>,
    /// The static-prefix warm-up status.
    warmup: WarmupState,
}

/// Tracks the warm-up: not yet attempted, in-flight (a concurrent first
/// request holds the trigger), warmed (carrying the configuration subsequent
/// requests must match), failed (the adapter falls back to un-warmed
/// requests), or inapplicable (thinking sessions cannot use the zero-output
/// pre-warm at all).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum WarmupState {
    /// No warm-up has completed.
    #[default]
    NotWarmed,
    /// A warm-up request is in flight; only the call that transitioned
    /// `NotWarmed -> Warming` may send it. Others read this as "not done yet"
    /// and skip the trigger (contract 100 concurrent exclusion).
    Warming,
    /// A `max_tokens: 0` warm-up completed with this configuration.
    Warmed(RequestConfigSnapshot),
    /// A warm-up was attempted and failed.
    Failed,
    /// The configuration cannot use a zero-output warm-up: the official wire
    /// contract makes `max_tokens: 0` mutually exclusive with
    /// `thinking.type: "enabled"`, so no warm-up request is ever sent.
    /// Terminal like `Failed` (later requests do not retry the warm-up), but
    /// the meaning is "not applicable" rather than "attempt failed"
    /// (contract 094).
    Inapplicable,
}

/// The payload-free, user-observable mirror of `WarmupState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WarmupStatus {
    /// No warm-up has completed yet.
    NotWarmed,
    /// A warm-up request is in flight.
    Warming,
    /// The static prefix has been warmed.
    Warmed,
    /// A warm-up was attempted and failed; requests fall back to un-warmed.
    Failed,
    /// The configuration cannot use a zero-output warm-up (thinking enabled);
    /// no warm-up request is ever sent.
    Inapplicable,
}

impl AnthropicProvider {
    /// Creates a provider from config.
    #[must_use]
    pub fn new(config: AnthropicConfig) -> Self {
        // Connection + headers bounded; a flowing stream is never aborted
        // mid-generation (same policy as the OpenAI adapter). The body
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
            capability: anthropic_capability(),
            client,
            breaker: std::sync::Arc::new(std::sync::Mutex::new(
                crate::backoff::CircuitBreaker::new(),
            )),
            state: std::sync::Mutex::new(AdapterState::default()),
            effort_override: RwLock::new(None),
            debug_sink: None,
        }
    }

    /// Swaps the reasoning effort for the rest of the session (contract 182):
    /// the TUI `/effort` command's single write path. A change from the
    /// previously latched configuration resets the latch AND the warm-up
    /// state inside ONE critical section — the warmed prefix was written
    /// under the old budget, so the next request legitimately rebuilds the
    /// cache at the new tier (the KV-cache discard the user accepted) instead
    /// of being rejected by the consistency check.
    pub fn set_effort(&self, effort: EffortLevel) {
        let changed = self.effort() != Some(effort);
        *self
            .effort_override
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(effort);
        if changed {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.latch = None;
            state.warmup = WarmupState::NotWarmed;
        }
    }

    /// The effort the NEXT request will carry: the runtime override when set,
    /// else the constructor value (contract 182 single read path). Poisoned
    /// reads recover the slot instead of degrading to the config value.
    #[must_use]
    pub fn effort(&self) -> Option<EffortLevel> {
        match self.effort_override.read() {
            Ok(slot) => slot.or(self.config.effort),
            Err(poisoned) => poisoned.into_inner().or(self.config.effort),
        }
    }

    /// Attaches the `--debug` reporting sink (contract 191): constructor
    /// injection only, the `Provider` trait shape is unchanged.
    #[must_use]
    pub fn with_debug_sink(mut self, sink: crate::debug::DebugSink) -> Self {
        self.debug_sink = Some(sink);
        self
    }

    /// Creates a provider with an explicitly resolved key.
    #[must_use]
    pub fn with_credential(config: AnthropicConfig, api_key: Secret) -> Self {
        Self::new(AnthropicConfig {
            api_key: Some(api_key),
            ..config
        })
    }

    /// Reads the key from an auth file, surfacing configuration errors instead
    /// of silently degrading to "no key" (contract 052).
    ///
    /// # Errors
    ///
    /// Returns a credential error when the file is unreadable, malformed or
    /// lacks the expected key.
    pub fn from_auth_file(
        config: AnthropicConfig,
        auth_file: std::path::PathBuf,
    ) -> Result<Self, ProviderError> {
        let key = AuthFileStore::new(auth_file).get("anthropic-api-key")?;
        Ok(Self::new(AnthropicConfig {
            api_key: key,
            ..config
        }))
    }

    /// The warm-up status, payload-free for outside observers.
    #[must_use]
    pub fn warmup_status(&self) -> WarmupStatus {
        self.state
            .lock()
            .map_or(WarmupStatus::Failed, |state| match state.warmup {
                WarmupState::NotWarmed => WarmupStatus::NotWarmed,
                WarmupState::Warming => WarmupStatus::Warming,
                WarmupState::Warmed(_) => WarmupStatus::Warmed,
                WarmupState::Failed => WarmupStatus::Failed,
                WarmupState::Inapplicable => WarmupStatus::Inapplicable,
            })
    }

    /// True when the circuit breaker is open and cooling down.
    fn breaker_is_open(&self) -> bool {
        // Poisoned-lock policy is family-unified on the DeepSeek form
        // (review 2026-09-25 PR-5): a poisoned lock fails CLOSED — the
        // breaker reads as tripped and the request is rejected with a
        // visible `CircuitOpen`, never silently allowed through.
        self.breaker
            .lock()
            .map_or(true, |breaker| breaker.is_open())
    }

    /// Records a failure on the circuit breaker.
    fn record_breaker_failure(&self) {
        if let Ok(mut breaker) = self.breaker.lock() {
            breaker.record_failure();
        }
    }

    /// Records a success on the circuit breaker. Called by the stream's
    /// completion wrapper (2026-10-22), never at dispatch time.
    #[expect(
        dead_code,
        reason = "the stream-completion wrapper records the outcome through the breaker handle directly; this method pins the family-uniform no-panic record shape the backoff guard checks"
    )]
    fn record_breaker_success(&self) {
        if let Ok(mut breaker) = self.breaker.lock() {
            breaker.record_success();
        }
    }

    /// Latches the request configuration: the first value sticks; a later
    /// request with a different thinking/effort configuration is rejected
    /// because it would break the warmed prefix.
    fn latch_config(&self, snapshot: &RequestConfigSnapshot) -> Result<(), ProviderError> {
        let mut state = self
            .state
            .lock()
            .map_err(|e| ProviderError::InvalidRequest(e.to_string()))?;
        match &state.latch {
            None => {
                state.latch = Some(snapshot.clone());
                Ok(())
            }
            Some(existing) if existing == snapshot => Ok(()),
            Some(existing) => Err(ProviderError::InvalidRequest(format!(
                "request config changed after warm-up (thinking/effort flip breaks the cache): \
                 latched {existing:?}, requested {snapshot:?}"
            ))),
        }
    }

    /// Places the cache breakpoints for one request (contract 028).
    ///
    /// `mapped_messages` counts the messages AS THEY REACH THE WIRE — the
    /// post-merge population `map_messages` produces (adjacent plain users
    /// and parallel tool results collapse into single wire messages).
    /// `build_body` maps first and feeds that count here, so the declared
    /// layout and the wire placement share the placement predicate over the
    /// SAME population: a marker the wire does not place is never declared
    /// (contracts 094/190).
    ///
    /// Layout: breakpoint 1 on the static core system block (TTL 1h); the
    /// identity header prefix is never cached because it precedes the marker;
    /// breakpoint 2 on the tool table (or degenerates to the last tool's
    /// `cache_control`); breakpoint 3 is the message-level marker on the last
    /// message's final block, declared only when `message_marker_placed` —
    /// never under `skipCacheWrite` and never with fewer than two mapped
    /// messages (a lone message IS the volatile tail). The layout is 3
    /// sections at most — under the 4-breakpoint API cap — and `build_body`
    /// asserts the invariant.
    #[must_use]
    pub fn plan_breakpoints(
        &self,
        mapped_messages: usize,
        options: CacheControlOptions,
    ) -> BreakpointLayout {
        let mut breakpoints = Vec::new();
        breakpoints.push(BreakpointSection {
            section: SectionKind::StaticCoreSystem,
            ttl: Some(CacheTtl::OneHour),
        });
        if mapped_messages == 0 {
            return BreakpointLayout { breakpoints };
        }
        breakpoints.push(BreakpointSection {
            section: SectionKind::Tools,
            ttl: None,
        });
        // The declared layout and the wire placement share
        // `message_marker_placed` over the same mapped population
        // (`build_body` maps first and feeds `mapped.len()` here), so a
        // request with no message marker on the wire never declares one
        // (contracts 094/190).
        if message_marker_placed(mapped_messages, options) {
            breakpoints.push(BreakpointSection {
                section: SectionKind::MessageMarker,
                ttl: None,
            });
        }
        debug_assert!(
            breakpoints.len() <= MAX_BREAKPOINTS,
            "breakpoint layout must stay within the API cap"
        );
        BreakpointLayout { breakpoints }
    }

    /// Builds the Messages API request body.
    ///
    /// The identity header ("You are shadow...") is emitted before the static
    /// core without a cache marker; the core block carries `cache_control`
    /// with a 1h TTL. The message-level marker lands on the last message's
    /// final content block when `message_marker_placed` (never under
    /// `skipCacheWrite`, never with fewer than two mapped messages),
    /// never on a thinking block.
    #[must_use]
    pub fn build_body(
        &self,
        request: &ChatRequest,
        options: CacheControlOptions,
        effort: Option<EffortLevel>,
    ) -> Value {
        // Map FIRST: the marker placement and the declared layout both key
        // off the post-merge population (adjacent plain users / parallel
        // tool results collapse into single wire messages). Feeding
        // `plan_breakpoints` the raw input count instead would declare a
        // marker the wire never places whenever a merge shrinks the run
        // below the two-message threshold (contracts 094/190).
        let messages = map_messages(
            request
                .messages
                .iter()
                .skip(system_message_count(&request.messages)),
            options,
        );
        let layout = self.plan_breakpoints(messages.len(), options);
        debug_assert!(
            layout
                .breakpoints
                .iter()
                .position(|section| section.section == SectionKind::MessageMarker)
                .is_none_or(|pos| pos == layout.breakpoints.len() - 1),
            "a declared message-level marker must be the final planned breakpoint"
        );
        // Class-level guard: the declared layout and the wire placement must
        // agree on the message-level marker — a phantom declaration (or an
        // undeclared placement) is exactly the drift the shared predicate
        // exists to prevent (contracts 094/190 review-fix round).
        debug_assert_eq!(
            layout
                .breakpoints
                .iter()
                .any(|section| section.section == SectionKind::MessageMarker),
            messages.iter().any(|message| {
                message["content"].as_array().is_some_and(|blocks| {
                    blocks
                        .iter()
                        .any(|block| block.get("cache_control").is_some())
                })
            }),
            "declared layout and wire placement must agree on the message-level marker"
        );
        // Map ALL leading system messages into `system` blocks: the first is
        // split into identity header + cached static core; every subsequent
        // leading system message (e.g. the compacted-session summary and
        // file-state messages after `/compact`) appends as a plain uncached
        // text block, in order. Dropping them would silently lose the
        // compaction result on the wire (contract 090).
        let mut system_blocks: Vec<Value> = Vec::new();
        let mut tool_table: Vec<Value> = Vec::new();
        let leading_system = system_message_count(&request.messages);
        if let Some(first) = request.messages.first()
            && first.role == "system"
        {
            // Identity header: first line, not cached.
            let (header, core) = split_identity(first.content.as_deref().unwrap_or(""));
            system_blocks.push(json!({ "type": "text", "text": header }));
            let mut core_block = json!({ "type": "text", "text": core });
            apply_cache_control(&mut core_block, Some(CacheTtl::OneHour));
            system_blocks.push(core_block);
            for message in &request.messages[1..leading_system] {
                system_blocks.push(json!({
                    "type": "text",
                    "text": message.content.clone().unwrap_or_default(),
                }));
            }
        }
        if let Some(tools) = &request.tools {
            // Translate the core's OpenAI-shaped tool table into the Messages
            // API tool shape (`{name, description, input_schema}`), then place
            // the tools breakpoint marker on the LAST (translated) tool. The
            // marker is applied AFTER translation so it lands on an
            // Anthropic-shaped object, never on an OpenAI `{type,function}`
            // wrapper — forwarding that wrapper verbatim to the `tools` array
            // is a guaranteed 400 (contract 096).
            tool_table = translate_tools(tools);
            if let Some(last) = tool_table.last_mut() {
                apply_cache_control(last, None);
            }
        }
        // The Messages API requires `max_tokens`: an explicit caller value
        // passes through; otherwise the resolved session ceiling applies
        // (capability default, config-overridable — shadow-144). The
        // compaction summary cap is never consulted here (contract 103).
        let max_tokens = request
            .max_tokens
            .unwrap_or(self.capability.max_output_tokens);
        let mut body = json!({
            "model": request.model,
            "max_tokens": max_tokens,
            "stream": true,
        });
        if !system_blocks.is_empty() {
            body["system"] = json!(system_blocks);
        }
        if !tool_table.is_empty() {
            body["tools"] = json!(tool_table);
        }
        // Messages were mapped at the top of this function (the layout
        // depends on the post-merge count). The `skipCacheWrite`
        // anti-pollution semantics are the ABSENCE of the message-level
        // marker — the Messages API has no top-level cache_control
        // parameter, so the request body must not carry one (contract 090).
        body["messages"] = json!(messages);
        if self.config.thinking {
            // The clamp keeps the block legal against THIS request's output
            // cap (contract 138); a cap too tight for even the API-minimum
            // budget omits the block entirely instead of guaranteeing a 400.
            if let Some(budget) = thinking_budget_tokens(effort, max_tokens) {
                body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
            }
        }
        // `effort` deliberately never reaches the wire: the official Messages
        // API Body Parameters set has no top-level key for it (any extra
        // top-level key is a 400). The config field stays — it participates in
        // the warm-up latch consistency check — but Anthropic reasoning effort
        // is expressed solely through `thinking` (contract 094).
        body
    }

    /// Sends one request attempt. `retry_after_slot` receives a parsed
    /// `Retry-After` directive when the response carries one (contract
    /// 216): the caller's retry loop honors it for the next attempt instead
    /// of the exponential ladder.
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
        // double-slash path (`v1//v1/messages`) that strict endpoints reject
        // (contract 052).
        let url = format!("{}/v1/messages", self.config.base_url.trim_end_matches('/'));
        let response = self
            .client
            .post(&url)
            .header("x-api-key", key.expose())
            .header("anthropic-version", &self.config.api_version)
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
                Err(crate::reduce::reduce_upstream_error(status, &message))
            }
        }
    }

    /// Sends the `max_tokens: 0` static-prefix warm-up request (contract 028).
    ///
    /// The warm-up shares the system + tools prefix with subsequent requests
    /// and carries the same thinking/effort configuration; a mismatched
    /// follow-up is rejected by the latch. On failure the provider falls back
    /// to un-warmed requests, the failure is diagnosable (a `provider_warmup`
    /// debug report plus a tracing warning — review 2026-09-25 PR-2, never
    /// silent), and the latch is released — a failed attempt must not pin the
    /// configuration (the user correcting thinking/effort and retrying is the
    /// expected recovery, not a cache-breaking flip).
    ///
    /// # Errors
    ///
    /// Returns the provider error when the warm-up request fails, or
    /// [`ProviderError::InvalidRequest`] when no legal warm-up prefix exists
    /// (no user message to end on — zero dispatch, state `Failed`; review
    /// 2026-09-25 F-1: the degrade is a typed failure so the diagnostic face
    /// carries its cause).
    pub async fn warm_up(&self, request: &ChatRequest) -> Result<(), ProviderError> {
        let snapshot = RequestConfigSnapshot {
            thinking: self.config.thinking,
            effort: self.effort(),
        };
        self.latch_config(&snapshot)?;
        // Official wire constraint (Prompt Caching Limitations): `max_tokens: 0`
        // is mutually exclusive with `thinking.type: "enabled"`. A thinking
        // session has no legal zero-output pre-warm, so no request is sent at
        // all — the configuration is latched (consistency checks unchanged)
        // and the warm-up is terminally marked inapplicable (contract 094).
        if self.config.thinking {
            let mut state = self
                .state
                .lock()
                .map_err(|e| ProviderError::InvalidRequest(e.to_string()))?;
            state.warmup = WarmupState::Inapplicable;
            return Ok(());
        }
        let mut body = self.build_body(
            request,
            CacheControlOptions {
                skip_cache_write: request.skip_cache_write,
            },
            snapshot.effort,
        );
        // Official wire constraint: `max_tokens: 0` is mutually exclusive with
        // `stream: true`. The official default for `stream` is false, so
        // REMOVING the key (rather than writing `false`) keeps the
        // "never send a parameter the request does not need" discipline. The
        // 200 response is a plain JSON document the caller never reads, so
        // the non-streaming shape changes no consumer (contract 094).
        if let Some(object) = body.as_object_mut() {
            object.remove("stream");
        }
        body["max_tokens"] = json!(0);
        // The warm-up carries the shared prefix: system blocks plus a legal
        // non-system prefix that reaches the wire (`messages` must be
        // non-empty). The naive `truncate(1)` used to drop the message-level
        // marker (discarding the exact prefix the next real request reuses)
        // and, on a tool-first resume shaped `[assistant(tool_use), tool]`,
        // left a dangling `tool_use` with no `tool_result` — a guaranteed 400.
        // Instead keep everything up to and including the LAST user message:
        // the Messages API requires the conversation to END on a user message
        // (assistant prefill is unsupported), and that truncation keeps any
        // trailing tool_use/tool_result pairing plus the message-level marker
        // when the layout declares one (contract 100). If no user message
        // exists there is no legal prefix, so the warm-up degrades: no
        // illegal request is sent, the state is marked failed, and the
        // returned Err carries the reason (fallback to un-warmed, contract
        // 052; the Err is the 2026-09-25 F-1 closure — an Ok left the Failed
        // state unexplained on the diagnostic face).
        let prefix_end = body
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|messages| warmup_message_prefix(messages));
        if let Some(prefix_end) = prefix_end {
            if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
                messages.truncate(prefix_end);
            }
        } else {
            // No legal non-system prefix (no user message to end on): fall
            // back without dispatching an illegal request. The degrade IS a
            // failure — state `Failed` below and a typed Err — so the
            // stream_chat diagnostic face reports `status=Failed` WITH the
            // cause and the tracing warning fires (review 2026-09-25 F-1:
            // the former `Ok(())` left the PR-2 "never silent" guarantee
            // unfulfilled on this zero-dispatch arm).
            let mut state = self
                .state
                .lock()
                .map_err(|e| ProviderError::InvalidRequest(e.to_string()))?;
            state.warmup = WarmupState::Failed;
            // Release the latch: no warmed prefix exists.
            state.latch = None;
            return Err(ProviderError::InvalidRequest(
                "warm-up skipped: no user message to end a legal cacheable prefix on".to_owned(),
            ));
        }
        let mut warmup_retry_after: Option<Duration> = None;
        let result = self.attempt_once(&body, &mut warmup_retry_after).await;
        // One critical section flips the warm-up status and (on failure)
        // releases the latch atomically — no observer can catch the pair
        // half-updated.
        let mut state = self
            .state
            .lock()
            .map_err(|e| ProviderError::InvalidRequest(e.to_string()))?;
        match result {
            Ok(_) => {
                state.warmup = WarmupState::Warmed(snapshot);
                Ok(())
            }
            Err(error) => {
                state.warmup = WarmupState::Failed;
                // Release the latch: no warmed prefix exists to protect, and
                // keeping it would reject the corrected-config retry.
                state.latch = None;
                Err(error)
            }
        }
    }
}

impl Provider for AnthropicProvider {
    /// Contract 228: the reload face's warm-up capability gate — the
    /// concrete warm-up has shipped since contract 094; this is its first
    /// production caller.
    fn warm_up_supported(&self) -> bool {
        true
    }

    /// Delegates to the inherent warm-up (the same zero-output pre-warm
    /// request; the trait face exists so the reload face can hold the
    /// provider as `Arc<dyn Provider>`).
    fn warm_up<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ProviderError>> + Send + 'a>>
    {
        Box::pin(async move { AnthropicProvider::warm_up(self, request).await })
    }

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
        "anthropic"
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
        Box::pin(async move {
            let snapshot = RequestConfigSnapshot {
                thinking: self.config.thinking,
                effort: self.effort(),
            };
            // Warm the static prefix on the first real request so the follow-up
            // turn hits the cache instead of an inevitable all-miss first round
            // (contract 052). A failed warm-up falls back to un-warmed requests
            // and must not block the turn. The warm-up runs once, before the
            // retry loop: it is a best-effort prefix pre-write, not a turn.
            // The REQUEST trigger is `NotWarmed && !thinking`: a thinking
            // session's `warm_up` call short-circuits to the terminal
            // Inapplicable state without any network dispatch (the official
            // wire contract makes `max_tokens: 0` mutually exclusive with
            // enabled thinking, so a warm-up request would be a guaranteed
            // 400) while still latching the configuration (contract 094).
            // Concurrency (contract 100): the transition `NotWarmed -> Warming`
            // happens inside ONE critical section, so exactly one concurrent
            // first request wins the rights to dispatch the pre-warm; the
            // losers read `Warming` (or a later terminal state) and skip.
            let should_warm = self.state.lock().is_ok_and(|mut state| {
                if matches!(state.warmup, WarmupState::NotWarmed) {
                    state.warmup = WarmupState::Warming;
                    true
                } else {
                    false
                }
            });
            if should_warm {
                let warmup_result = self.warm_up(&request).await;
                // A failed warm-up is a diagnosable degradation (the first
                // turn pays an all-miss cache round), never a silent one
                // (review 2026-09-25 PR-2): the outcome goes out through the
                // debug sink — status sourced via the public `warmup_status()`
                // observability face, its production consumer (PR-10) — and
                // the tracing log, while the request proceeds un-warmed per
                // the contract 028 fallback.
                let status = self.warmup_status();
                crate::debug::report(&self.debug_sink, || {
                    crate::debug::warmup_report(status, warmup_result.as_ref().err())
                });
                if let Err(error) = &warmup_result {
                    tracing::warn!(
                        provider = "anthropic",
                        error = %error,
                        "warm-up failed; falling back to an un-warmed request"
                    );
                }
            }
            self.latch_config(&snapshot)?;
            // The circuit breaker rejection happens here, AFTER the warm-up
            // trigger: the warm-up is best-effort and deliberately not
            // breaker-gated (contract 100), but the real request fast-fails
            // on an open breaker instead of burning network calls.
            if self.breaker_is_open() {
                return Err(ProviderError::CircuitOpen);
            }
            let body = self.build_body(
                &request,
                CacheControlOptions {
                    skip_cache_write: request.skip_cache_write,
                },
                // The snapshot's tier, not a fresh read (review C12): the
                // body must match what latch_config just accepted, so a
                // concurrent set_effort lands on the NEXT request instead of
                // splitting the request across two tiers and tripping the
                // flip check on the follow-up.
                snapshot.effort,
            );
            // Bounded retries with backoff on transient errors — the same
            // reliability envelope as the DeepSeek/OpenAI adapters (HLD §7,
            // contract 091). `max_retries` is the number of RETRIES after the
            // first attempt, so `max_retries = 0` still dispatches once and
            // surfaces the real error. The warm-up path deliberately does not
            // retry (best-effort pre-write, contract 052 fallback semantics).
            // The circuit breaker is integrated like the sibling adapters: a
            // success resets the streak, a transient failure and any
            // non-permanent error count toward it, and permanent client errors
            // (auth / invalid request) never trip it (contract 100).
            // Loop shape (contract 095): both exits RETURN — `Ok` builds and
            // returns the stream, the last attempt's real error is returned
            // as-is. Loop exhaustion therefore surfaces the LAST REAL error;
            // the `loop` form makes a synthetic post-loop fallback branch
            // structurally impossible (there is no code after the loop).
            let mut backoff = crate::backoff::ExponentialBackoff::new();
            let attempts = self.config.max_retries + 1;
            let mut attempt = 0;
            // A server `Retry-After` directive from the latest 429/503
            // replaces the ladder for that one retry (contract 216).
            let mut retry_after: Option<Duration> = None;
            // Contract 191: one redacted request summary per dispatch cycle
            // (the body is fixed across retry attempts; the best-effort
            // warm-up pre-write carries its own `provider_warmup` trace).
            crate::debug::report(&self.debug_sink, || crate::debug::request_report(&request));
            loop {
                // Re-check the breaker before every dispatch so an open
                // breaker stops even in-flight retry loops.
                if self.breaker_is_open() {
                    return Err(ProviderError::CircuitOpen);
                }
                match self.attempt_once(&body, &mut retry_after).await {
                    Ok(response) => {
                        // The breaker records this stream's outcome when the
                        // BODY finishes (2026-10-22 review fix): a 200 whose
                        // body then fails is a failed cycle, not a success.
                        let bytes = response.bytes_stream();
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
                    Err(e) => {
                        if crate::backoff::is_retryable(&e) && attempt + 1 < attempts {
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
                                provider = "anthropic",
                                attempt,
                                retry_in_ms = wait.as_millis(),
                                error = %e,
                                "retrying provider request"
                            );
                            tokio::time::sleep(wait).await;
                            attempt += 1;
                        } else {
                            // A permanent client error (auth, invalid request)
                            // is not a capacity failure: recording it would
                            // open the circuit on a misconfiguration and hide
                            // the real error behind `CircuitOpen` (contract
                            // 045/100).
                            if !crate::backoff::is_permanent_client_error(&e) {
                                self.record_breaker_failure();
                            }
                            return Err(e);
                        }
                    }
                }
            }
        })
    }
}

/// The Anthropic capability model (contract 028).
#[must_use]
pub fn anthropic_capability() -> ProviderCapability {
    ProviderCapability {
        control_method: CacheControlMethod::Explicit,
        min_cacheable_tokens: MIN_CACHEABLE_TOKENS,
        ttl_policies: vec![TtlPolicy {
            min_tokens: MIN_CACHEABLE_TOKENS,
            max_age_seconds: Some(3600),
        }],
        warm_up_supported: true,
        usage_field_mapping: UsageFieldMapping {
            hit: "cache_read_input_tokens".to_owned(),
            miss: "cache_creation_input_tokens".to_owned(),
        },
        invalidation_causes: vec![
            "prompt modified".to_owned(),
            "tool table changed".to_owned(),
            "marker moved".to_owned(),
        ],
        // The Messages API has no reasoning_content replay obligation
        // (thinking reaches the wire as thinking blocks, contract 093), so
        // the core must never attach one (contract 136).
        reasoning_replay: false,
        // Official published specs (platform.claude.com migration guide):
        // Claude Sonnet 5 serves a 1M-token context window by default and
        // supports up to 128K output tokens. Other Claude models differ —
        // the `[provider.anthropic] context_window` config key is the
        // override path (shadow-144).
        context_window: 1_000_000,
        max_output_tokens: 128_000,
        // Vision-capable Claude models accept base64 image blocks (official
        // Messages API) — the read image branch and image tool results are
        // legal on this line (contract 181).
        input_modalities: vec![
            crate::capability::InputModality::Text,
            crate::capability::InputModality::Image,
        ],
    }
}

/// Chooses how many leading Anthropic-shaped messages the warm-up retains.
///
/// The warm-up must keep the message-level marker and the prefix it covers
/// (so the next real request hits the same cache entry) while never sending
/// an illegal Messages API shape (contract 100). The API requires the
/// conversation to END on a user message — assistant prefill is unsupported —
/// so the prefix is grown through the LAST user message, which also preserves
/// any trailing `tool_use`/`tool_result` pairing carried by that turn. A
/// conversation with no user message has no legal non-empty prefix, and
/// `None` signals the caller to degrade (no request).
///
/// Cost and hit alignment (contract 116): a resume of a LONG session warms
/// the FULL prefix up to the last user message — a one-time first-round cost
/// (the old `truncate(1)` sent a single message and primed almost nothing)
/// that buys cache hits for every subsequent round. Marker mechanics: the
/// message-level marker is placed on the LAST message of the full list
/// BEFORE this truncation runs, so the warm-up keeps it only when the last
/// user IS the last message (the tool-at-tail resume shape — the tool_result
/// turn). When a tail follows that user (e.g. a trailing assistant reply
/// after the tool pair), the truncation cuts the marker-bearing message and
/// the warm-up carries NO message-level marker — only the system/tools
/// breakpoints — while the real request's marker still lands on its last
/// message; that tail segment's first use misses the cache. The limitation
/// is accepted: cutting at the last user is the only legal truncation that
/// keeps the tool pairing intact.
fn warmup_message_prefix(messages: &[Value]) -> Option<usize> {
    let last_user = messages
        .iter()
        .rposition(|m| m.get("role").and_then(Value::as_str) == Some("user"))?;
    Some(last_user + 1)
}

/// Applies `cache_control` to a block. `None` keeps the API default TTL
/// (5m, no `ttl` key); `Some(ttl)` serializes the enum's wire string — the
/// only two values the Messages API accepts (contract 090).
fn apply_cache_control(block: &mut Value, ttl: Option<CacheTtl>) {
    let control = match ttl {
        Some(ttl) => json!({ "type": "ephemeral", "ttl": ttl.as_wire() }),
        None => json!({ "type": "ephemeral" }),
    };
    block["cache_control"] = control;
}

/// Translates the core's OpenAI-shaped tool table into the Messages API tool
/// shape, or passes through entries the caller already gave in Anthropic
/// shape. The `ToolRegistry::schema()` entries arrive as
/// `{ "type": "function", "function": { "name", "description", "parameters" } }`;
/// the Messages API `tools` array requires `{ name, description, input_schema }`
/// (contract 096). A malformed entry (missing `function.name`) is skipped,
/// never forwarded verbatim — shipping the OpenAI `{type,function}` wrapper
/// to the `tools` array is a guaranteed 400.
fn translate_tools(tools: &[Value]) -> Vec<Value> {
    let mut translated: Vec<Value> = Vec::new();
    for tool in tools {
        // A tool already in Anthropic wire shape (`{name, input_schema}`) is
        // passed through unchanged: the caller expressed it in Messages API
        // terms already, and re-wrapping would double-nest it.
        if tool.get("name").is_some() || tool.get("input_schema").is_some() {
            translated.push(tool.clone());
            continue;
        }
        let Some(function) = tool.get("function") else {
            // Neither shape: malformed, skip rather than forward verbatim.
            continue;
        };
        let Some(name) = function.get("name").and_then(Value::as_str) else {
            // Missing `function.name`: skip (contract 096 tolerance) — never
            // crash on an unknown tool.
            continue;
        };
        translated.push(json!({
            "name": name,
            "description": function.get("description").and_then(Value::as_str).unwrap_or(""),
            "input_schema": function.get("parameters").cloned().unwrap_or_else(|| json!({
                "type": "object",
                "properties": serde_json::Map::new(),
            })),
        }));
    }
    translated
}

/// Splits a system prompt into the uncached identity header (first line) and
/// the cacheable static core (rest).
fn split_identity(content: &str) -> (&str, &str) {
    match content.find('\n') {
        Some(pos) => content.split_at(pos),
        None => (content, ""),
    }
}

/// Counts leading system messages.
fn system_message_count(messages: &[crate::provider::ChatMessage]) -> usize {
    messages.iter().take_while(|m| m.role == "system").count()
}

/// Flushes a pending plain-user run, if any, as one merged user message.
/// Called before ANY later message enters `mapped`, so the merged run
/// always keeps its true position in the flow (the alternation contract
/// `map_messages` upholds).
fn flush_user_run(mapped: &mut Vec<Value>, pending: &mut Vec<Value>) {
    if !pending.is_empty() {
        mapped.push(json!({
            "role": "user",
            "content": std::mem::take(pending),
        }));
    }
}

/// Projects one tool result's content onto the wire (contract 181): the
/// plain-text face stays the string form — byte-identical to pre-181
/// requests — while the parts face appends an Anthropic base64 image source
/// block after each text segment (CC parity, FileReadTool.ts:656-668: the
/// image tool_result content carries the image block, never an empty text
/// block — the Messages API rejects empty text blocks).
fn tool_result_content(message: &crate::provider::ChatMessage) -> Value {
    match &message.content_parts {
        None => json!(message.content.clone().unwrap_or_default()),
        Some(parts) => {
            let mut content: Vec<Value> = Vec::new();
            let plain = message.content.clone().unwrap_or_default();
            if !plain.is_empty() {
                content.push(json!({
                    "type": "text",
                    "text": plain,
                }));
            }
            for part in parts {
                match part {
                    crate::provider::ContentPart::Text { text } => {
                        content.push(json!({ "type": "text", "text": text }));
                    }
                    crate::provider::ContentPart::Image {
                        media_type, data, ..
                    } => {
                        content.push(json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data,
                            },
                        }));
                    }
                }
            }
            json!(content)
        }
    }
}

/// Maps OpenAI-shaped messages to the Anthropic content-block shape, placing
/// the message-level marker on the final block of the target message.
/// Assistant tool calls become `tool_use` blocks and `role: "tool"` results
/// become `tool_result` blocks (the Messages API tool contract).
/// Consecutive PLAIN user messages (no tool parts) merge into one user
/// message with one text block each: the Messages API requires role
/// alternation (`roles must alternate`, 400), and the tail-append channels
/// (lazy instruction reminders, contract 172; steer's `[system
/// instruction]` follow-ons) legitimately land a user message adjacent to
/// the live user prompt. Merging at the adapter is the zero-prefix-mutation
/// answer — the wire prefix bytes of every earlier message are untouched.
fn map_messages<'a>(
    messages: impl Iterator<Item = &'a crate::provider::ChatMessage>,
    options: CacheControlOptions,
) -> Vec<Value> {
    let mut mapped: Vec<Value> = Vec::new();
    // Tool results for one assistant turn are merged into a single user
    // message (the Messages API tool contract): a parallel tool turn yields
    // consecutive `role: "tool"` messages that must become one message with
    // one `tool_result` block per call.
    let mut pending_tool_results: Vec<Value> = Vec::new();
    // Plain-text blocks of a run of consecutive user messages, merged into
    // ONE user message when the run ends (the alternation contract above).
    let mut pending_user_texts: Vec<Value> = Vec::new();
    for message in messages {
        if message.role == "tool" {
            // A tool result ends any open plain-user run first: the run's
            // message must precede the tool-result message in `mapped`
            // (order preservation for shapes like `[user, tool]` that a
            // pruned announcement can leave behind).
            flush_user_run(&mut mapped, &mut pending_user_texts);
            pending_tool_results.push(json!({
                "type": "tool_result",
                "tool_use_id": message.tool_call_id.clone().unwrap_or_default(),
                "content": tool_result_content(message),
            }));
            continue;
        }
        if !pending_tool_results.is_empty() {
            mapped.push(json!({
                "role": "user",
                "content": std::mem::take(&mut pending_tool_results),
            }));
        }
        // A plain user message (no tool parts on the message itself) joins
        // the pending user run instead of emitting its own message; any
        // other role ends (and flushes) the run below.
        if message.role == "user" && message.tool_calls.is_none() {
            // Contract 181: a parts-face user message (an uploaded image plus
            // text) JOINS the pending user run with its full block list —
            // emitting it as its own message would leave a following
            // tail-injected plain user (lazy / steer / memory / task-list
            // reminder)
            // adjacent, and the Messages API requires role alternation.
            if let Some(parts) = &message.content_parts {
                for part in parts {
                    match part {
                        crate::provider::ContentPart::Text { text } => {
                            pending_user_texts.push(json!({ "type": "text", "text": text }));
                        }
                        crate::provider::ContentPart::Image {
                            media_type, data, ..
                        } => {
                            pending_user_texts.push(json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": media_type,
                                    "data": data,
                                },
                            }));
                        }
                    }
                }
                continue;
            }
            pending_user_texts.push(json!({
                "type": "text",
                "text": message.content.clone().unwrap_or_default(),
            }));
            continue;
        }
        flush_user_run(&mut mapped, &mut pending_user_texts);
        if let Some(tool_calls) = &message.tool_calls {
            // An assistant message announcing tool invocations: optional text
            // block first, then one tool_use block per call.
            let mut blocks = Vec::new();
            if let Some(text) = &message.content
                && !text.is_empty()
            {
                blocks.push(json!({ "type": "text", "text": text }));
            }
            for call in tool_calls {
                blocks.push(json!({
                    "type": "tool_use",
                    "id": call.id,
                    "name": call.function.name,
                    "input": serde_json::from_str::<Value>(&call.function.arguments)
                        .unwrap_or_else(|_| json!({})),
                }));
            }
            mapped.push(json!({ "role": message.role.as_str(), "content": blocks }));
            continue;
        }
        mapped.push(json!({
            "role": message.role.as_str(),
            "content": [{ "type": "text", "text": message.content.clone().unwrap_or_default() }],
        }));
    }
    if !pending_tool_results.is_empty() {
        mapped.push(json!({
            "role": "user",
            "content": pending_tool_results,
        }));
    }
    // A conversation ending on a plain-user run (the live prompt with tail
    // reminders, contract 172) still owes its merged user message.
    flush_user_run(&mut mapped, &mut pending_user_texts);
    // Place the marker: the placement decision comes from
    // `message_marker_placed` — the same source `plan_breakpoints` declares
    // its layout from, so the planned layout and the wire placement cannot
    // drift apart. The marker lands on the last message's final block and
    // never on a thinking block (shadow emits text / tool_use / tool_result
    // blocks only). A `skip_cache_write` request places no marker at all
    // (its prefix diverges from the main cache entry at byte 0, so a marker
    // would only buy a dead 1.25x write), and fewer than two mapped
    // messages are nothing but volatile tail (contracts 094/190).
    if message_marker_placed(mapped.len(), options)
        && let Some(message) = mapped.last_mut()
        && let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut)
        && let Some(last) = blocks.last_mut()
    {
        apply_cache_control(last, None);
    }
    mapped
}

#[cfg(test)]
mod tests;
