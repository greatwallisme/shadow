//! Agent main loop and control plane (contract 002).
//!
//! The loop is a UI-free state machine: it consumes a provider abstraction and
//! a tool registry, and emits a typed [`Event`] stream. No terminal rendering
//! and no vendor-specific provider code lives here.

use std::sync::Arc;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::StreamExt;
use shadow_protocol::{Event, EventKind};
use shadow_provider::{
    ChatMessage, ChatRequest, Provider, ProviderCapability, ProviderChunk, ProviderError, Streaming,
};
use thiserror::Error;

use crate::context::{ContextManager, MessageStore};
use crate::diagnostics::{CacheDiagnostics, PrefixFingerprint};
use crate::toolkit::{ResultLimits, ToolCallRequest, ToolContext, ToolOrchestrator, ToolRegistry};
mod compaction;
mod events;
mod hooks;
mod title;
mod turn;

pub use self::events::DebugTraceTx;
pub(crate) use self::events::EventTap;
use self::events::OpenDelta;
// The isolation-audit surface (contract 201): the inventory constants and
// the guard helpers are the crate's public audit face — consumed by the
// guard tests and by future assembly-side checks.
pub use self::compaction::{
    AUDITED_SHARED_SURFACES, MAIN_COMPACT_RESET_SURFACES, audit_compactor_independence,
    crosscheck_audit_report, detect_shared_state_touch,
};
// The notice-shape single source (REQ-SHADOW-041): every exit face maps
// its drained completions through this one function.
pub use self::hooks::rewake_notice_kind;
use self::hooks::{HookEngine, HookVerdict};
pub use self::title::{clean_title, conversation_tail_text, generate_session_title};

// The reminder's lead sentence (contract 174) lives in the prompt texts
// single source; imported above.

/// A source of timestamps, injectable for deterministic tests.
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// The current time.
    fn now(&self) -> DateTime<Utc>;
}

/// The session-clock accessor for harness-internal event construction
/// (contract 160 revision): a caller extending the turn's event list (the
/// recall injection) stamps from the SAME clock the loop's own events use.
#[must_use]
pub fn session_clock() -> Arc<dyn Clock> {
    Arc::new(SystemClock)
}

/// Retries a provider stream past parameter-adaptation discoveries
/// (zero-config endpoint tolerance, 2026-10-15): the openai adapter has
/// already recorded the (endpoint, model) capability when it surfaces the
/// typed discovery, so the NEXT `stream_chat` call builds its request body
/// without the rejected param. Every discovery fires `on_adapted` exactly
/// once — the turn path emits the operator-facing `provider_adapted`
/// record; the internal paths (compaction summary generator, collapse
/// staging, session title) pass a no-op. Corrections are bounded by the
/// adapter's optional-param count — the single source lives with the
/// injection list itself (`OPTIONAL_CACHE_PARAMS`); a further discovery
/// means a diverging endpoint and surfaces as-is. The retry itself spends
/// NO retry budget and NO backoff — it is a one-shot wire-shape
/// self-correction, not a capacity failure. Crate-visible because the
/// compaction summary generator (`compaction::llm`) is a production
/// dispatch site in its own right and must not be able to forget the
/// tolerance.
pub(crate) async fn stream_with_param_tolerance(
    provider: &Arc<dyn Provider>,
    request: &ChatRequest,
    mut on_adapted: impl FnMut(&str),
) -> Result<shadow_provider::Streaming, ProviderError> {
    let mut corrections = 0usize;
    loop {
        match provider.stream_chat(request.clone()).await {
            Ok(stream) => return Ok(stream),
            Err(ProviderError::ParamRejected { param })
                if corrections < shadow_provider::openai::OPTIONAL_CACHE_PARAMS.len() =>
            {
                corrections += 1;
                on_adapted(&param);
            }
            Err(error) => return Err(error),
        }
    }
}

/// The system clock.
#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

// 2026-09-25 review revision AG-11: the former `ControlCommand` enum
// (contract 002's control-plane vocabulary: Start / Inject / Cancel /
// Steer) is RETIRED. The control face it named is implemented — and only
// ever consumed — through the `AgentLoop` methods (`inject` / `cancel` /
// `reset` / `steer`) and the wire faces above them (rpc / serve / SDK
// JSON-RPC); the enum had zero constructors and zero match sites workspace-
// wide, so per the dead-face discipline (093/118) it goes instead of
// lingering as a public-API fossil. Contract 002 carries the retirement
// note on its control-plane decision line.

/// Errors surfaced by the loop.
#[derive(Debug, Error)]
pub enum LoopError {
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),
    /// The main request overflowed the model's context and the reactive
    /// recovery chain (contract 198) exhausted every arm: the turn ends
    /// classified `context_overflow` instead of `provider`, and the Stop /
    /// StopFailure hook faces are suppressed for this finalization.
    #[error("context overflow: recovery exhausted")]
    ContextOverflow,
    #[error("invalid inject payload: {0}")]
    InvalidInject(String),
    #[error("session cancelled")]
    Cancelled,
    #[error("turn timed out")]
    TimedOut,
    #[error("provider returned an empty response (no text and no tool calls)")]
    EmptyResponse,
    #[error("latch key must not be empty")]
    EmptyLatchKey,
    #[error("compaction failed: {0}")]
    CompactionFailed(String),
}

/// Live context-usage pair (contract 176): the estimated tokens in the
/// message store and the effective window, published atomically so a
/// mid-turn reader (which cannot borrow the agent while `run_turn`'s pinned
/// future holds it mutably) still sees fresh values. Cloning shares the
/// same atomics — a handle taken before the turn keeps publishing.
#[derive(Clone)]
pub struct CtxSnapshot {
    inner: Arc<(std::sync::atomic::AtomicU64, std::sync::atomic::AtomicU64)>,
}

impl std::fmt::Debug for CtxSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CtxSnapshot")
            .field("used_window", &self.get())
            .finish()
    }
}

impl CtxSnapshot {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicU64::new(0),
            )),
        }
    }

    fn publish(&self, used: u64, window: u64) {
        self.inner.0.store(used, Ordering::Relaxed);
        self.inner.1.store(window, Ordering::Relaxed);
    }

    /// The `(used_tokens, window_tokens)` pair as of the last publication.
    #[must_use]
    pub fn get(&self) -> (u64, u64) {
        (
            self.inner.0.load(Ordering::Relaxed),
            self.inner.1.load(Ordering::Relaxed),
        )
    }
}

/// Live steady-state cache hit rate (2026-09-10 revision of contract 176):
/// the rate in TENTHS of a percent (0..=1000, round-half-up at the
/// publication point) or `None` while no steady-state usage exists,
/// published atomically after every diagnostics record so the mid-turn
/// reader (which cannot borrow the agent while `run_turn`'s pinned future
/// holds it mutably) still sees fresh values — the same shape as
/// [`CtxSnapshot`]. Cloning shares the same atomics — a handle taken before
/// the turn keeps publishing.
#[derive(Clone)]
pub struct HitRateSnapshot {
    inner: Arc<(std::sync::atomic::AtomicU64, std::sync::atomic::AtomicBool)>,
}

impl std::fmt::Debug for HitRateSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HitRateSnapshot")
            .field("hit_tenths", &self.get())
            .finish()
    }
}

impl HitRateSnapshot {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicBool::new(false),
            )),
        }
    }

    fn publish(&self, hit_tenths: Option<u32>) {
        let Some(tenths) = hit_tenths else {
            self.inner.1.store(false, Ordering::Relaxed);
            return;
        };
        self.inner.0.store(u64::from(tenths), Ordering::Relaxed);
        self.inner.1.store(true, Ordering::Relaxed);
    }

    /// The rate as of the last publication: tenths of a percent
    /// (0..=1000), `None` while no steady-state usage has been recorded.
    #[must_use]
    pub fn get(&self) -> Option<u32> {
        self.inner.1.load(Ordering::Relaxed).then(|| {
            // u32::MAX, not 0 (batch 4c2, third-party review DIAG-10):
            // the stored value is tenths-of-a-percent (0..=1000) and
            // cannot exceed u32; if it ever did, saturating high reads
            // as "cache is warm" — `unwrap_or(0)` would read as "no
            // cache at all", inverting the meaning on an impossible
            // path.
            u32::try_from(self.inner.0.load(Ordering::Relaxed)).unwrap_or(u32::MAX)
        })
    }
}

/// The loop's cancellation plane (contracts 048 / 153): the cancel flag and
/// its monotonic generation, owned by the component (C2 decomposition) so
/// `AgentLoop` reaches the pair only through these methods. The consistency
/// protocol lives here and only here: every `cancel` advances the epoch, so
/// a later `reset` can never undo a cancel the in-flight turn has not
/// observed, and the flag is the same `Arc` the tool layer parks against
/// (contract 153) and the drivers clone to interrupt an in-flight turn
/// (contract 048).
#[derive(Debug, Default)]
struct CancelFlag {
    /// Set when a cancellation was requested; cleared only by the
    /// generation-guarded `reset`.
    cancelled: Arc<AtomicBool>,
    /// Monotonic cancel generation; guards `reset` from undoing a newer
    /// `cancel` the in-flight turn has not yet observed.
    epoch: Arc<AtomicUsize>,
}

impl CancelFlag {
    /// Requests cancellation; the current turn aborts at the next checkpoint.
    /// Each cancel advances the epoch so a later `reset` can never undo a
    /// cancel the in-flight turn has not observed yet.
    fn cancel(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Clears a previous cancel so the loop can be driven again. The clear is
    /// generation-guarded: if another `cancel` arrived after the `reset`
    /// caller decided to clear, that newer cancel stands.
    fn reset(&self) {
        let observed = self.epoch.load(Ordering::SeqCst);
        let _ = self
            .cancelled
            .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst);
        // A cancel racing in between the load and the store still wins.
        if self.epoch.load(Ordering::SeqCst) != observed {
            self.cancelled.store(true, Ordering::SeqCst);
        }
    }

    /// Whether cancellation has been requested.
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// A clone of the flag, so a driver can interrupt an in-flight turn
    /// without borrowing the loop (contract 048) and the tool layer unwinds
    /// a parked approval on interrupt (contract 153).
    fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    /// A standalone cancel handle sharing this flag and epoch (contract
    /// 189): see [`CancelHandle`].
    fn handle(&self) -> CancelHandle {
        CancelHandle {
            cancelled: Arc::clone(&self.cancelled),
            epoch: Arc::clone(&self.epoch),
        }
    }
}

/// A cloneable cancel control for drivers that cannot borrow the loop
/// (contract 189 rpc concurrent dispatch): `agent.run` holds the loop's mutex
/// for a whole turn, so a concurrently dispatched `agent.cancel` must apply
/// the SAME epoch-advancing protocol as [`AgentLoop::cancel`] without
/// waiting for that mutex — a bare flag clone would let a racing `reset`
/// undo the cancel.
#[derive(Debug, Clone)]
pub struct CancelHandle {
    cancelled: Arc<AtomicBool>,
    epoch: Arc<AtomicUsize>,
}

impl CancelHandle {
    /// Requests cancellation; the identical consistency protocol to the
    /// loop's own cancel (epoch advance, then flag), over the shared flag —
    /// a cancel through the handle and one through the loop are
    /// indistinguishable to the in-flight turn.
    pub fn cancel(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// Whether cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// The session-frozen LOCAL calendar day slot (review round fix): one
/// `RwLock<Option<NaiveDate>>` shared by the parent [`AgentLoop`] and the
/// subagent runtime, so the prompt tail and every child prefix freeze the
/// SAME single clock read. Empty until the first reader freezes it; the
/// assembly wires the parent's slot into the runtime
/// (`SubagentRuntime::install_session_date_slot`).
pub type SessionDateSlot = Arc<std::sync::RwLock<Option<chrono::NaiveDate>>>;

/// The agent main loop.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the loop is a state machine whose feature faces (recovery budgets, projection flags, hook suppression, collapse gates) are genuinely independent booleans; packing them into bitflags would hide the per-contract fields the specs name"
)]
pub struct AgentLoop {
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    orchestrator: Arc<ToolOrchestrator>,
    context: Arc<ToolContext>,
    clock: Arc<dyn Clock>,
    /// Conversation storage enforcing assistant-message immutability after
    /// send (contract 005 / 039): once a turn's assistant reply is pushed, it
    /// is frozen and can no longer be mutated.
    messages: MessageStore,
    /// Prefix-stability manager: freezes the system prompt, caches the tool
    /// schema once per session and builds the byte-stable wire prefix. Every
    /// request and fingerprint is built through this single source (contract
    /// 005 / 039) — the loop never rebuilds the prefix independently.
    context_manager: Arc<ContextManager>,
    /// Memoized serialized tool table, so the schema is serialized once per
    /// session instead of once per request (contract 039).
    schema_memo: Arc<RwLock<Option<Vec<u8>>>>,
    /// The session-frozen environment snapshot (contract 158 review
    /// revision): collected on the first assembly and reused verbatim by
    /// every recomposition (the 062/159 fingerprint rebuild re-composes the
    /// prompt but must never re-collect — re-collection would let an
    /// on-disk change like a removed `.git` flip a session-stable field
    /// mid-session and break the frozen prefix). The ONE sanctioned
    /// overwrite is contract 230's `set_working_dir`: the operator moved
    /// the session, so the snapshot rebuilds for the new directory.
    environment_memo: Arc<RwLock<Option<crate::prompt::SessionPromptContext>>>,
    /// The session-frozen LOCAL calendar day (review fix PR-3): read once
    /// at the first prompt composition and reused verbatim — the prompt
    /// tail's date rides the environment snapshot under the Full profile
    /// and this memo directly under the Minimal profile (which skips
    /// environment collection, contract 206). `ContextManager::current_date`
    /// is the separate session-frozen UTC accessor — it enters neither the
    /// fingerprint nor the request body (contract 005 revision; CTX-10
    /// retirement, batch 4b).
    /// Production wiring shares this slot with the subagent runtime
    /// ([`Self::session_date_slot`]), so child prefixes freeze the SAME
    /// single clock read.
    date_memo: SessionDateSlot,
    /// The events of the most recent turn, retained after a terminal error so
    /// callers can inspect the error event a failed turn produced.
    last_events: Vec<Event>,
    /// The producer-side mirror of the RUNNING turn's events (contract 213
    /// revision): written at the emit anchor, readable through a shared
    /// handle while the turn future holds `&mut self`. The broadcast bus
    /// loses events to a slow consumer (`Lagged`); this mirror never does,
    /// so the presentation layer's persistence can re-baseline from it
    /// after a lag instead of freezing until turn end.
    events_mirror: Arc<std::sync::RwLock<Vec<Event>>>,
    /// The open delta run at the tail of the retained list (2026-10-21
    /// memory fix): the folded block's seq plus the latest text fragment
    /// index. See [`Self::emit_event_unhooked`].
    open_delta: Option<OpenDelta>,
    /// The emission tap (2026-10-21 memory fix): observes every event the
    /// anchor emits, fragment-granular, synchronously and in order. The
    /// subagent runtime installs one on each child loop to stream the
    /// child's records to the parent exactly once — replacing the 100ms
    /// mirror-scan relay, which re-offered a folded block on every tick.
    event_tap: Option<EventTap>,
    /// Control-plane events (steer instructions) emitted outside a turn and
    /// drained into the next turn's stream, so they are persisted and resumed
    /// (contract 044).
    pending_events: Vec<Event>,
    /// Queued post-dream stale notices (contract 180 2026-09-23): the
    /// background dream task cannot touch the live conversation, so it
    /// parks the composed notice here (through the recaller's observe) and
    /// the NEXT turn head drains it through the tail-reminder channel —
    /// tail-append growth, the cache-prefix law intact at every assembly
    /// point. Interior-mutable: the parking side holds only `&AgentLoop`.
    pending_memory_notices: std::sync::Mutex<Vec<crate::memory::MemoryStaleNotice>>,
    /// Cancellation plane (contracts 048/153): flag + generation, owned by
    /// the [`CancelFlag`] component — the consistency protocol (epoch-guarded
    /// reset) lives there, and the loop reaches it only through its methods.
    cancel: CancelFlag,
    /// Opt-in whole-turn wall clock (`None` by default — the reference
    /// harnesses bound a turn by provider idle timeouts and the context
    /// window, never a whole-turn deadline; shadow-143). When set, the turn
    /// ends as `TimedOut` with an `interrupted` error event.
    turn_timeout: Option<Duration>,
    /// Tool names whose successful call ENDS the turn's tool-round loop
    /// (2026-10-20). Empty by default: a plain loop keeps the shadow-143
    /// "no iteration ceiling" semantics. Armed by the delegation path, where
    /// the child is given a reporting tool precisely so that submitting its
    /// deliverable IS the terminal state — without it a finder has no way to
    /// signal completion and can only keep searching.
    round_terminating_tools: Vec<String>,
    /// Session output ceiling override (`[provider.<name>] max_output_tokens`
    /// config key). `None` keeps `ChatRequest::max_tokens` off the wire so
    /// DeepSeek/OpenAI endpoints apply their own default; Anthropic resolves
    /// its REQUIRED field from the capability table instead (shadow-144).
    max_output_tokens: Option<u64>,
    turn_counter: usize,
    /// The live-only debug trace seq counter (contract 191): one process-
    /// stable ordering source shared by every [`DebugTraceTx`] handle.
    debug_seq: Arc<AtomicU64>,
    /// Dedicated compaction id counter (contract 075): each compaction round
    /// allocates a `compact-<n>` turn id from this monotonic counter so the
    /// Compaction event never shares a turn id with the next real turn.
    compact_counter: usize,
    /// The length of the head-protected block a rebuild round installed
    /// (contract 173 review fix): `[file state]` + summary + keep region.
    /// `None` before the first rebuild and after `/clear`-class resets. This
    /// is the PRIMARY source for micro-compaction's head boundary — produced
    /// where the shape is known exactly — while compaction's own lexical
    /// walk (`rebuild_head_end`) stays as the resume/lost-provenance
    /// fallback. Deriving this boundary lexically is ambiguous (the first
    /// kept message may share the summary's role), which is why the loop
    /// records it instead of re-guessing it later.
    rebuild_head_len: Option<usize>,
    /// Per-turn request memoization (contract 068): the request messages built
    /// at the previous provider phase, so a multi-phase turn appends only the
    /// messages the store gained since instead of re-cloning the whole
    /// conversation every phase. Reset at the start of each turn; never shared
    /// across turns.
    request_cache: Option<RequestCache>,
    /// Per-session cache usage recorder (contract 020). Fed from the
    /// providers' terminal usage chunks; read via [`AgentLoop::cache_diagnostics`].
    cache_diagnostics: CacheDiagnostics,
    /// The provider's usage report from the most recent provider phase of the
    /// CURRENT turn (shadow-162 review fix): captured where the
    /// `TurnUsage` event is emitted and consumed by the turn's
    /// `TurnCompleted` terminal event, so the boundary is self-contained.
    /// `take`n at the turn end; a turn whose provider never reported usage
    /// carries `None`.
    last_turn_usage: Option<(u64, u64, u64)>,
    /// The durable usage anchor for the ctx snapshot (contract 181
    /// revision): the most recent provider report paired with the store
    /// length it covered, RETAINED across turns (`last_turn_usage` is
    /// `take`n at `TurnCompleted` — the anchor must survive it). Messages
    /// BEYOND the covered length (post-report tool rounds, compaction
    /// restore messages, new prompts) estimate locally on top.
    usage_anchor: Option<(u64, u64, u64, usize)>,
    /// The [`Self::collapse_savings`] snapshot taken when the anchor was
    /// last priced (contract 200 批3b修订, third-party review C-14): a
    /// collapse stage lands at TURN END — after the request the anchor
    /// prices — so the anchor's total still carries the newly staged spans
    /// at full size. The projected view sheds exactly the savings that
    /// appeared SINCE the anchor was set; the next usage chunk re-prices
    /// the projected face and re-snapshots. Kept in sync with the anchor:
    /// set at the pricing site, cleared where the anchor is dropped.
    anchor_savings_baseline: u64,
    /// The conversation node of the prefix fingerprint (contract 190 批3b
    /// 修订, third-party review DIAG-1, user verdict = stable tail): a
    /// STICKY hash of the stable conversation prefix, re-anchored only when
    /// the prefix is REWRITTEN. At every `run_turn` entry the stable
    /// prefix (the store minus this turn's just-injected prompt) is folded
    /// into a rolling digest; if the messages up to the anchored length
    /// still fold to the anchored hash the store has only APPENDED — the
    /// node stays (a provider prefix cache is append-tolerant, so
    /// TtlExpired / IdleGap / ServerSide stay attributable). A hash
    /// mismatch or a shorter prefix means a history rewrite (compact /
    /// rewind / resume reconstruction): the node re-derives and
    /// ConversationChanged fires. (The first cut hashed only the previous
    /// turn's tail message per turn — real replies differ turn over turn,
    /// so the node still moved and the causes stayed masked; the sticky
    /// prefix anchor is what actually pins append-invariance.)
    conversation_node: u64,
    /// The anchored stable-prefix length feeding [`Self::conversation_node`].
    conversation_anchor_len: usize,
    /// The rolling digest of `messages[..conversation_anchor_len]`.
    conversation_anchor_hash: u64,
    /// The production compaction driver (contract 102): when present, the turn
    /// start drives time-based micro-compaction and the auto-compaction
    /// threshold so `micro_compact` / `should_compact` are no longer
    /// test-only. `None` in tests that do not wire a compactor.
    compactor: Option<Arc<crate::compaction::Compactor>>,
    /// The file state carried into an auto-compaction round (tracks paths the
    /// session read/modified). Rebuilt by the CLI per session; empty in tests.
    file_state: crate::compaction::FileState,
    /// The session summary path consulted by the session-memory strategy
    /// during auto-compaction; `None` falls back to the full strategy.
    session_summary_path: Option<std::path::PathBuf>,
    /// When the most recent assistant message was produced; feeds the
    /// time-based micro-compaction idle check (contract 102). `None` until the
    /// first assistant reply lands.
    last_assistant_at: Option<chrono::DateTime<chrono::Utc>>,
    /// Live event bus (contract 149): every event a turn produces is
    /// broadcast here at the same instant it enters the turn's Vec, so
    /// presentation layers (interactive TUI) render deltas while the turn is
    /// still running instead of replaying `last_events` after completion.
    /// Capacity 256; `send` failures (no subscriber / lagged receivers) are
    /// non-fatal by design — the Vec remains the single source of truth for
    /// persistence and post-turn consumers.
    event_bus: tokio::sync::broadcast::Sender<Event>,
    /// Lazy module-level instruction channel (contract 172): records
    /// successful `read` hits below the cwd and injects the directory
    /// chain's instruction files as tail `<system-reminder>` user messages
    /// at the start of the next turn. `None` disables the channel entirely
    /// — the untrusted-project gate (zero reads, zero injections, absolute
    /// rule) and tests that predate the channel.
    lazy_instructions: Option<Arc<std::sync::Mutex<shadow_instructions::LazyTracker>>>,
    /// Successful task-tool actions this turn (contract 174): a touch resets
    /// the idle counter so a list the model is actively updating never earns a
    /// reminder. Drained at the turn boundary — an in-turn read, not state.
    todo_touched: bool,
    /// Whether the turn-boundary task reminder is enabled (contract 174
    /// revision: the `todo.reminder_enabled` config switch, read once at
    /// assembly by the CLI). Default on.
    task_reminder_enabled: bool,
    /// Turns since the last successful todo-tool action (contract 174). The
    /// session-memory counter behind the tail reminder; never persisted (the
    /// resume path starts at zero, the v1 decision).
    turns_since_todo_touch: u32,
    /// Consecutive failed AUTO-compaction rounds (contract 027 revision
    /// 2026-09-02): at [`crate::compaction::MAX_AUTO_COMPACTION_FAILURES`]
    /// the turn-start trigger stops dispatching provider calls. Reset by any
    /// successful auto round; never advanced by `Busy` (a concurrent round
    /// is not a failure) and never consulted by manual `/compact`. Session-
    /// scoped like the breaker it mirrors; not persisted (a resume starts
    /// with a fresh provider session, the same v1 reasoning as
    /// `turns_since_todo_touch`).
    auto_compact_failures: u32,
    /// True once the breaker-open notice has been emitted (contract 027
    /// revision 2026-09-02, b5a00b6 review C4): the give-up state must be
    /// OBSERVABLE, but one notice per session suffices — an Error event on
    /// every over-threshold turn would spam the timeline. Cleared by the same
    /// success that resets the counter, so a re-trip re-notices.
    auto_compact_breaker_notice_sent: bool,
    /// Whether the reactive overflow-recovery arm is installed (contract
    /// 198): only the main loop's assembly turns it on. A subagent child
    /// loop keeps it off — its truncating compactor has no recovery budget,
    /// and a nested recovery arm could recurse through the summary
    /// generator's own requests (those bypass the arm by construction, but
    /// the scope rule stays explicit).
    reactive_recovery_enabled: bool,
    /// One-shot budget for the full-session-compaction recovery action
    /// (contract 198): set when the arm runs one, so a retry that still
    /// overflows cannot recurse into a second. Shared by the PTL entry and
    /// the media escalation; reset at every turn start.
    reactive_recovery_attempted: bool,
    /// One-shot budget for the media-strip recovery action (contract 198):
    /// `RequestTooLarge` sheds the request's image parts at most once per
    /// turn before the compaction escalation is allowed. Reset at every
    /// turn start.
    media_strip_attempted: bool,
    /// Remaining mid-stream retry budget for the CURRENT DISPATCH ROUND
    /// (contract 216 revision): when the provider's `with_idle_timeout`
    /// kills a flowing stream, the SAME request is rebuilt from the message
    /// store and re-sent after a bounded exponential backoff — the codex
    /// `responses_retry.rs` structure. Identical bytes keep the warm cache
    /// prefix, so a transient gateway stall heals instead of killing the
    /// turn (the 2026-09-20 Ark incident: five healthy-but-stalled streams
    /// died at the 30s mark, every manual resubmit succeeded). Re-armed at
    /// every dispatch round in `drive_turn` — codex declares its retry
    /// state inside the per-sampling-step function, so one round's stalls
    /// never tax the next; the subagent loop inherits the same budget.
    stream_retry_remaining: u32,
    /// The configured mid-stream retry budget (contract 216): the
    /// `[provider.<name>] stream_max_retries` config value, defaulting to
    /// [`turn::STREAM_RETRY_BUDGET`]. Re-armed into
    /// `stream_retry_remaining` at every dispatch round; `0` keeps the
    /// single attempt with no re-sends.
    stream_retry_budget: u32,
    /// The request-view projection for the media-strip recovery (contract
    /// 198): while set, `build_request` replaces every image content part
    /// with a text placeholder. The message STORE is never rewritten — a
    /// later turn re-applies the strip on demand if the overflow recurs.
    /// Cleared at every turn start.
    strip_images_in_request: bool,
    /// Set when the recovery chain exhausts (contract 198): the
    /// finalization's Error and TurnCompleted events must NOT dispatch the
    /// Stop/StopFailure hook faces (the death-spiral guard — CC
    /// query.ts:1143-1147; hooks inject more tokens each cycle). Cleared
    /// right after the TurnCompleted emission consumes it.
    suppress_stop_hooks: bool,
    /// The context-collapse store (contract 200): staged spans over the
    /// live store's message ranges, MEMORY-ONLY — a restart loses every
    /// span and the 027 auto-compaction remains the fallback. Empty unless
    /// the collapse face is enabled on this loop.
    collapse_store: crate::compaction::collapse::CollapseStore,
    /// Whether the collapse face is installed (contract 200 scope rule):
    /// only the main loop's assembly enables it; subagent child loops never
    /// stage and never drain.
    collapse_enabled: bool,
    /// `compaction.collapse_model` (contract 200): the span summary
    /// request's model override. `None` keeps the main model through its
    /// single source.
    collapse_model: Option<String>,
    /// `compaction.collapse_stage_tokens` (contract 200): the staging
    /// threshold override. `None` derives 70% of the auto-compaction
    /// threshold from the ContextBudget.
    collapse_stage_tokens: Option<u64>,
    /// The LOCAL staging breaker (contract 200): consecutive span-summary
    /// failures; at [`crate::compaction::collapse::COLLAPSE_STAGE_FAILURE_LIMIT`]
    /// staging stops. Never counted into the 027 global breaker; one
    /// success clears it.
    collapse_summary_failures: u32,
    /// The one-shot drain transfer flag (contract 200): a real overflow
    /// drains the staged spans at most once per turn.
    collapse_drained_this_turn: bool,
    /// Lifecycle-hook runtime (contract 163): `None` keeps the loop on the
    /// zero-overhead bypass — no hook check ever runs. When present, the
    /// emit_event anchor dispatches every mapped event fire-and-forget and
    /// `pre_tool_use` deny decisions gate the tool approval path.
    ///
    /// C2 interface contract (decomposition note): this field is touched
    /// ONLY from `agent/hooks.rs`, alongside the [`HookEngine`] component
    /// that owns the hook-side shared locks. Contract 228: the slot is
    /// lock-wrapped so the reload apply face swaps the runner mid-session
    /// (`swap_hooks`) while every dispatch read takes the shared lock.
    hooks: hooks::HookSlot,
    /// The hook-side shared state (contract 163/184): the diagnostic trail
    /// and the background-failure queue, owned by the [`HookEngine`]
    /// component — the loop reaches neither lock directly.
    hook_engine: HookEngine,
    /// The tool arguments captured at each `pre_tool_use` dispatch, keyed by
    /// call id and replayed into the post faces' hook context: the result
    /// event kinds carry no arguments, so a `post_tool_use` hook would see a
    /// null `tool_input` forever — unreadable for every input-driven post
    /// hook (the code-quality gate reads `tool_input.path`). Entries are
    /// removed at their result dispatch; only an aborted batch can leave a
    /// leftover, and the FIFO pool drops its oldest entry past the capture
    /// cap (`agent/hooks.rs` owns the capture/replay mechanics and this
    /// field's every access — the same reach rule as the slot above).
    hook_tool_inputs: std::sync::Mutex<std::collections::VecDeque<(String, serde_json::Value)>>,
    /// The text submitted through [`Self::submit_prompt`] (contract 076's
    /// single entry) and not yet consumed by the prompt hook face (163
    /// review fix F6). `Some` ONLY for real submissions — `inject` /
    /// `inject_replay` / `steer` never touch it — so `user_prompt_submit`
    /// observes exactly what the operator submitted, never a replay or a
    /// steering instruction. Consumed (taken) at the next turn's prompt
    /// face; `None` after resume.
    pending_prompt_hook_text: Option<String>,
    /// Contract 229: set by `submit_expanded_prompt`, taken at the turn
    /// head — the expanded prompt fires the `user_prompt_expansion` face
    /// before the `user_prompt_submit` face, exactly once.
    pending_prompt_expansion: bool,
    /// Contract 229: consecutive stop-block count within the CURRENT turn,
    /// bounded by [`STOP_CONTINUATION_CAP`]; reset at every turn head.
    stop_continuation_count: usize,
    /// Contract 229 review fix: parent-facing subagent feedback injections
    /// this turn, bounded by [`STOP_CONTINUATION_CAP`] — the same runaway
    /// shape as the stop continuation (a batch of many blocked children must
    /// not balloon the context linearly). Reset at every turn head (in
    /// `run_turn`, BEFORE the head drain — a head-face injection must count).
    subagent_feedback_count: usize,
    /// Whether the feedback-cap warning already fired this turn: exactly one
    /// warning, not one per dropped injection.
    subagent_feedback_cap_warned: bool,
    /// Contract 229 review fix: the `compact-<n>` turn id a pending manual
    /// grade round already announced — `compact_session` consumes it so the
    /// `pre_compact` face and the round's `Compaction` event share ONE id
    /// (the pre-fix shape burned two ids per hooked round and split the
    /// audit grouping: a ghost compact-N with no Compaction event).
    pending_compaction_turn: Option<String>,
    /// True once the `session_start` hook face has fired in this session
    /// (163 review fix F7): the face is session-scoped, so it fires on the
    /// FIRST turn only, not on every `TurnStarted`. An atomic because the
    /// dispatch anchor takes `&self` across `Send` futures (`AgentLoop`
    /// must stay `Sync`); `Relaxed` suffices — the flag only gates a
    /// fire-once hook face, never a memory-ordering boundary.
    session_start_fired: std::sync::atomic::AtomicBool,
    /// Live ctx-usage snapshot (contract 176): `(used_tokens, window_tokens)`
    /// published after every message-store structural change so the
    /// presentation layer reads the current estimate mid-turn without
    /// borrowing the agent (the pinned `run_turn` future holds the `&mut`).
    /// `estimate_tokens_messages` stays the single estimation source — the
    /// snapshot is only its publication channel. Cheap: one u64 multiply/add
    /// per store mutation, no allocation.
    ctx_snapshot: CtxSnapshot,
    /// Live hit-rate snapshot (2026-09-10 revision of contract 176):
    /// tenths-of-a-percent steady-state rate published after every
    /// diagnostics record so the ticker refreshes the footer mid-turn
    /// without borrowing the agent. `CacheDiagnostics` stays the single
    /// computation source — the snapshot is only its publication channel.
    hit_rate_snapshot: HitRateSnapshot,
    /// Live compaction-round flag (contract 027 revision 2026-09-29b): set
    /// for the duration of an AUTO threshold round's summary request and
    /// cleared on both outcomes, so the TUI turn ticker lights the dedicated
    /// `compacting` word mid-turn without borrowing the agent (the same
    /// live-handle family as the ctx/hit snapshots — the pinned `run_turn`
    /// future holds the `&mut`). Manual faces keep their host-side flag;
    /// micro rounds are mechanical-instant and never set it.
    compaction_active: Arc<std::sync::atomic::AtomicBool>,
    /// Child records already live-forwarded during a tool segment (review
    /// fix 187-F7 / 188-F6; 2026-09-26 doc revision AG-2b): record-identity
    /// fingerprints ([`shadow_protocol::subagent_record_key`] — attribution
    /// id + emit timestamp + kind payload) recorded as the select loop
    /// emits each forwarded event. Insert-on-match, the same predicate
    /// every delivery face applies. The two drain faces (segment tail,
    /// turn head) skip exactly these — every child record reaches the
    /// session stream once no matter which face delivers it, and a record
    /// the interrupt cut out of the forwarding loop simply keeps its key
    /// absent, so the drain still lands it (the 188-F1 harvest guarantee).
    /// The set clears at each turn start (`run_turn`'s entry tail): spawns
    /// never outlive the turn that spawned them, so by the time a new turn
    /// begins every delivery face for the previous turn's spawns has run
    /// and the keys are dead weight.
    live_forwarded: std::collections::HashSet<u64>,
}

/// Result of one provider request phase.
struct ProviderPhase {
    tool_calls: Vec<ToolCallRequest>,
    assistant_text: Option<String>,
    /// Chain of thought accumulated from `ProviderChunk::Reasoning` frames
    /// (contract 136): replayed on the assistant tool-call message when the
    /// provider's capability declares the replay obligation.
    reasoning: String,
    /// True when this phase's usage chunk anchored the ctx total (contract
    /// 181 revision): the reply this phase streams is inside `completion`,
    /// so the assistant message it becomes must join the anchor's covered
    /// face instead of being estimated twice.
    covers_reply: bool,
}

/// A memoized request body for the current turn (contract 068/076). The
/// `messages` prefix holds the system prompt at index 0 followed by
/// `included_count` store messages, kept in a single [`Arc`] allocation so a
/// later phase with an unchanged store revision borrows it and appends only
/// the messages added since — no per-phase full-prefix `Vec::clone`
/// (contract 076).
#[derive(Debug)]
struct RequestCache {
    /// The store revision the cached prefix was built from.
    revision: u64,
    /// How many store messages are already included after the system message.
    included_count: usize,
    /// The request message prefix built so far this turn (system at index 0).
    messages: Arc<[ChatMessage]>,
}

/// The next append seq for `events`: contiguous, single-source allocation
/// shared by every event the loop constructs (contract 038). Also the
/// subagent runtime's allocation face (review fix 187-F20): the produced
/// vec holds child payloads next to the runtime's own lifecycle records,
/// so both faces MUST draw from the same counter — the child-local seqs
/// each child turn restarts from 1 collided with the len+1 series here
/// (start seq 1, first payload seq 1, …). The seq feeds ONLY the append
/// order: the live dedup key is the record-identity fingerprint
/// (2026-09-25 review revision AG-7 — the seq is deliberately not keyed,
/// see `renumber_tail`).
#[must_use]
pub(crate) fn next_seq(events: &[Event]) -> u64 {
    next_seq_at(events.len())
}

/// The same single-source seq rule over a raw count: the subagent runtime
/// normalizes a harvested tail against the produced vec's length without
/// materializing the vec slice (review fix 187-F20).
#[must_use]
pub(crate) fn next_seq_at(count: usize) -> u64 {
    count as u64 + 1
}

impl AgentLoop {
    /// Creates a loop over a provider and tool registry.
    #[must_use]
    pub fn new(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        context: Arc<ToolContext>,
    ) -> Self {
        let orchestrator = ToolOrchestrator::new(Arc::clone(&registry), ResultLimits::default());
        let cancel = CancelFlag::default();
        // The turn's cancel flag reaches the tool layer (contract 153): a
        // parked approval must unwind when the turn is interrupted.
        let _unused = context.cancel().set(cancel.flag());
        // The window/output pair comes from the provider's capability table
        // (the compiled-in published spec, config-overridable upstream —
        // shadow-144); core holds no constants of its own. The pair feeds the
        // budget single-source (CC-true reserve, 144 revision 2026-09-26).
        let capability = provider.capability();
        let capability_window = capability.context_window;
        let capability_max_output = capability.max_output_tokens;
        let loop_ = Self {
            provider,
            registry,
            // `Arc` (review fix 187-F7 live forwarding): the tool segment's
            // select loop clones the handle out so the running tools hold a
            // future that does NOT borrow `self`, while the loop still
            // emits live-forwarded child events through `emit_event` mid-
            // segment. Cheap — the orchestrator is an immutable registry +
            // limits pair.
            orchestrator: Arc::new(orchestrator),
            context,
            clock: Arc::new(SystemClock),
            messages: MessageStore::new(),
            context_manager: Arc::new(ContextManager::new(
                capability_window,
                capability_max_output,
            )),
            schema_memo: Arc::new(RwLock::new(None)),
            environment_memo: Arc::new(RwLock::new(None)),
            date_memo: Arc::new(RwLock::new(None)),
            last_events: Vec::new(),
            events_mirror: Arc::new(std::sync::RwLock::new(Vec::new())),
            open_delta: None,
            event_tap: None,
            pending_events: Vec::new(),
            pending_memory_notices: std::sync::Mutex::new(Vec::new()),
            cancel,
            turn_timeout: None,
            round_terminating_tools: Vec::new(),
            max_output_tokens: None,
            turn_counter: 0,
            debug_seq: Arc::new(AtomicU64::new(0)),
            compact_counter: 0,
            rebuild_head_len: None,
            request_cache: None,
            cache_diagnostics: CacheDiagnostics::new(),
            last_turn_usage: None,
            usage_anchor: None,
            anchor_savings_baseline: 0,
            conversation_node: 0,
            conversation_anchor_len: 0,
            conversation_anchor_hash: 0,
            compactor: None,
            file_state: crate::compaction::FileState::default(),
            session_summary_path: None,
            last_assistant_at: None,
            event_bus: tokio::sync::broadcast::channel(256).0,
            lazy_instructions: None,
            todo_touched: false,
            turns_since_todo_touch: 0,
            task_reminder_enabled: true,
            auto_compact_failures: 0,
            auto_compact_breaker_notice_sent: false,
            reactive_recovery_enabled: false,
            reactive_recovery_attempted: false,
            media_strip_attempted: false,
            stream_retry_budget: turn::STREAM_RETRY_BUDGET,
            stream_retry_remaining: turn::STREAM_RETRY_BUDGET,
            strip_images_in_request: false,
            suppress_stop_hooks: false,
            collapse_store: crate::compaction::collapse::CollapseStore::new(),
            collapse_enabled: false,
            collapse_model: None,
            collapse_stage_tokens: None,
            collapse_summary_failures: 0,
            collapse_drained_this_turn: false,
            hooks: hooks::new_slot(),
            hook_engine: HookEngine::default(),
            hook_tool_inputs: std::sync::Mutex::new(std::collections::VecDeque::new()),
            pending_prompt_hook_text: None,
            pending_prompt_expansion: false,
            stop_continuation_count: 0,
            subagent_feedback_count: 0,
            subagent_feedback_cap_warned: false,
            pending_compaction_turn: None,
            session_start_fired: std::sync::atomic::AtomicBool::new(false),
            ctx_snapshot: CtxSnapshot::new(),
            hit_rate_snapshot: HitRateSnapshot::new(),
            compaction_active: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            live_forwarded: std::collections::HashSet::new(),
        };
        // The window publishes at birth: a handle taken before the first
        // turn already reports the effective window (used stays 0).
        loop_.publish_ctx_snapshot();
        loop_
    }

    /// Installs the reactive overflow-recovery arm (contract 198): a typed
    /// `PromptTooLong` / `RequestTooLarge` on the MAIN request triggers the
    /// strip-then-compact recovery chain instead of failing the turn. Only
    /// the main loop's assembly calls this — subagent child loops keep the
    /// arm off (their truncating compactor has no recovery budget; the
    /// scope rule is contract-pinned, not incidental).
    #[must_use]
    pub fn with_reactive_recovery(mut self) -> Self {
        self.reactive_recovery_enabled = true;
        self
    }

    /// Installs the context-collapse face (contract 200) WITH its resolved
    /// configuration as one atomic face: turn-boundary staging, the
    /// request-view projection and the overflow drain, plus the
    /// `[compaction]` `collapse_model` / `collapse_stage_tokens` overrides
    /// (`None` fields keep the in-core derived defaults). Only the main
    /// loop's assembly calls this — a subagent child loop never stages (the
    /// scope rule is contract-pinned). Enable and configure are ONE call:
    /// the former split pair (`with_collapse_enabled` here,
    /// `set_collapse_config` per entry) is what let the rpc/serve/SDK
    /// entries stage on silent defaults (2026-10-13 batch-6 #6).
    #[must_use]
    pub fn with_collapse(mut self, settings: shadow_config::CollapseSettings) -> Self {
        self.collapse_enabled = true;
        self.collapse_model = settings.collapse_model;
        self.collapse_stage_tokens = settings.collapse_stage_tokens;
        self
    }

    /// The collapse settings this loop stages with, as
    /// `(model override, staging threshold)` — `None` entries ride the
    /// derived defaults. The assembly-level tests read this face to prove
    /// the resolved `[compaction]` settings reached the loop (the CLI
    /// entry-point guards pin the source text instead).
    #[must_use]
    pub fn collapse_settings(&self) -> (Option<&str>, Option<u64>) {
        (self.collapse_model.as_deref(), self.collapse_stage_tokens)
    }

    /// Installs a clock (deterministic tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Subscribes to the live event bus (contract 149): every event a turn
    /// produces is delivered here while the turn is still running. The
    /// receiver lags past the 256-slot ring it resyncs to the newest event
    /// (`RecvError::Lagged`); a returned `Closed` means the loop was dropped.
    #[must_use]
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.event_bus.subscribe()
    }

    /// Sets an opt-in per-turn timeout (shadow-143): unset by default, the
    /// whole turn is bounded only by the provider's idle wrapper and the
    /// context window.
    #[must_use]
    pub fn with_turn_timeout(mut self, timeout: Duration) -> Self {
        self.turn_timeout = Some(timeout);
        self
    }

    /// Overrides the mid-stream retry budget (contract 216) — the
    /// `[provider.<name>] stream_max_retries` config key. The budget
    /// re-arms at every dispatch round; `0` keeps the single attempt with
    /// no re-sends. Production wiring rides the `apply_session_limits`
    /// funnel (run / interactive / serve).
    #[must_use]
    pub fn with_stream_retry_budget(mut self, budget: u32) -> Self {
        self.stream_retry_budget = budget;
        self
    }

    /// The configured mid-stream retry budget (contract 216) — the value
    /// [`Self::with_stream_retry_budget`] installed, defaulting to the
    /// loop's built-in constant.
    #[must_use]
    pub fn stream_retry_budget(&self) -> u32 {
        self.stream_retry_budget
    }

    /// Overrides the session context window (the
    /// `[provider.<name>] context_window` config key — shadow-144). The
    /// prefix manager and the installed auto-compaction driver (shadow-147)
    /// are rebuilt around the resolved (window, output-ceiling) pair, whose
    /// output half resolves as the override already set on the loop ?? the
    /// capability table (CC-true reserve, contract 144 revision 2026-09-26).
    ///
    /// The rebuild replaces the manager wholesale, so call BEFORE seeding
    /// the system prompt or any latch state. Order relative to
    /// [`Self::with_max_output_tokens`] does not matter: both builders
    /// funnel through one rebuild point, so they commute and either final
    /// state is the same resolved pair (144 revision 2026-09-26 review
    /// fix F3).
    #[must_use]
    pub fn with_context_window(mut self, context_window: u64) -> Self {
        let max_output_tokens = self.resolved_max_output_tokens();
        self.rebuild_budget(context_window, max_output_tokens);
        self
    }

    /// Sets the session output ceiling override
    /// (`[provider.<name>] max_output_tokens` — shadow-144). `None` (the
    /// default) leaves `ChatRequest::max_tokens` unset. The prefix manager
    /// and the installed auto-compaction driver are rebuilt around the
    /// resolved (window, output-ceiling) pair — the builder COMMUTES with
    /// [`Self::with_context_window`] (one shared rebuild point), so setting
    /// the override alone still lands the new reserve on every budget
    /// consumer, including a child whose boundary overrides output without
    /// overriding the window (144 revision 2026-09-26 review fix F3).
    ///
    /// Like the window builder, the rebuild replaces the manager wholesale:
    /// call BEFORE seeding the system prompt or any latch state.
    #[must_use]
    pub fn with_max_output_tokens(mut self, max_output_tokens: Option<u64>) -> Self {
        self.max_output_tokens = max_output_tokens;
        let context_window = self.context_manager.budget().context_window;
        self.rebuild_budget(context_window, self.resolved_max_output_tokens());
        self
    }

    /// The SINGLE budget rebuild point behind the window and output
    /// builders: replaces the prefix manager AND resizes the installed
    /// auto-compaction driver around one resolved (window, output-ceiling)
    /// pair, then re-publishes the ctx snapshot. Centralized so the two
    /// builders cannot rebuild one consumer without the other — the stale
    /// half would run threshold judgements on the birth budget (shadow-147;
    /// contract 144 revision 2026-09-26 review fix F3).
    fn rebuild_budget(&mut self, context_window: u64, max_output_tokens: u64) {
        self.context_manager = Arc::new(ContextManager::new(context_window, max_output_tokens));
        if let Some(compactor) = self.compactor.take() {
            self.compactor = Some(Arc::new(
                compactor.resized_for_window(context_window, max_output_tokens),
            ));
        }
        self.publish_ctx_snapshot();
    }

    /// The resolved context window backing this session's budget.
    #[must_use]
    pub fn context_window(&self) -> u64 {
        self.context_manager.budget().context_window
    }

    /// The resolved output ceiling backing this session's budget: the config
    /// override ?? the capability table value (shadow-144). The partial-
    /// compact face builds its compactor from the resolved pair so every
    /// budget consumer shares one shape (144 revision 2026-09-26).
    #[must_use]
    pub fn resolved_max_output_tokens(&self) -> u64 {
        self.max_output_tokens
            .unwrap_or_else(|| self.provider.capability().max_output_tokens)
    }

    /// The opt-in whole-turn timeout (`None` when unbounded — shadow-143).
    #[must_use]
    pub fn turn_timeout(&self) -> Option<Duration> {
        self.turn_timeout
    }

    /// Arms the tools whose successful call terminates this loop's tool-round
    /// loop (2026-10-20). The delegation path passes the reporting tool here
    /// so a child's deliverable has a checkable terminal state; the default
    /// empty list keeps a bare loop's shadow-143 semantics (no ceiling).
    #[must_use]
    pub fn with_round_terminating_tools(mut self, tools: Vec<String>) -> Self {
        self.round_terminating_tools = tools;
        self
    }

    /// Installs the emission tap (see the `event_tap` field).
    #[must_use]
    pub(crate) fn with_event_tap(mut self, tap: EventTap) -> Self {
        self.event_tap = Some(tap);
        self
    }

    /// Whether a tool call ends the round loop (see
    /// [`Self::with_round_terminating_tools`]).
    #[must_use]
    pub fn terminates_round(&self, tool_name: &str) -> bool {
        self.round_terminating_tools
            .iter()
            .any(|armed| armed == tool_name)
    }

    /// The session output ceiling override feeding every outgoing request
    /// (`None` keeps `max_tokens` off the DeepSeek/OpenAI wire —
    /// shadow-144); embedders and tests inspect the applied limits.
    #[must_use]
    pub fn max_output_tokens(&self) -> Option<u64> {
        self.max_output_tokens
    }

    /// Installs a prefix-stability manager (contract 039). Tests wire a shared
    /// manager so the loop's wire prefix and fingerprint are observable.
    #[must_use]
    pub fn with_context_manager(mut self, manager: Arc<ContextManager>) -> Self {
        self.context_manager = manager;
        self.publish_ctx_snapshot();
        self
    }

    /// Enables the lazy module-level instruction channel (contract 172).
    /// The assembly calls this ONLY for trusted projects — an untrusted
    /// project never gets a tracker, so no instruction file below the cwd is
    /// ever read or injected (zero reads, zero injections, the absolute
    /// rule). The shared `Arc` lets observability surfaces read the
    /// tracker's diagnostics.
    #[must_use]
    pub fn with_lazy_instructions(
        mut self,
        tracker: Arc<std::sync::Mutex<shadow_instructions::LazyTracker>>,
    ) -> Self {
        self.lazy_instructions = Some(tracker);
        self
    }

    /// `set`-form of [`Self::with_lazy_instructions`] for the shared
    /// assembly point, which owns the loop as `&mut` (the same shape as
    /// `set_compaction_inputs`).
    pub fn enable_lazy_instructions(
        &mut self,
        tracker: Arc<std::sync::Mutex<shadow_instructions::LazyTracker>>,
    ) {
        self.lazy_instructions = Some(tracker);
    }

    /// The number of paths currently held in the lazy-injection dedup set
    /// (contract 172 observability): `None` when no tracker is armed (an
    /// untrusted project arms none). The assembly-order guard pins the
    /// resume seed against this — the seed must land AFTER the assembly
    /// armed the tracker (contract 205 review F1).
    #[must_use]
    pub fn lazy_injected_count(&self) -> Option<usize> {
        let tracker = self.lazy_instructions.as_ref()?;
        Some(shadow_protocol::lock::lock(tracker).injected_len())
    }

    /// The prefix-stability manager this loop builds requests through.
    #[must_use]
    pub fn context_manager(&self) -> &ContextManager {
        &self.context_manager
    }

    /// The tool registry this session runs with (contract 158): the shared
    /// assembly composes the system prompt's tool listing from the same
    /// registry the wire's tool table serializes, so the prompt and the
    /// table cannot drift.
    #[must_use]
    pub fn registry(&self) -> &Arc<ToolRegistry> {
        &self.registry
    }

    /// The session's tool context (contract 158): the shared assembly reads
    /// the frozen working directory for the prompt's environment tail from
    /// the same context the tools execute against.
    #[must_use]
    pub fn tool_context(&self) -> &Arc<ToolContext> {
        &self.context
    }

    /// The session-frozen prompt context (contract 158 review revision):
    /// the lossy cwd render plus the environment snapshot, collected once
    /// on the first call and reused verbatim afterwards. Prompt rebuilds
    /// (062/159 fingerprint path) ride this memo, so a mid-session on-disk
    /// change can never flip a session-stable environment field and break
    /// the frozen prefix. The snapshot's date is stamped from
    /// [`Self::frozen_session_date`] — one clock read per session feeds
    /// every date face (review fix PR-3).
    #[must_use]
    pub fn frozen_prompt_context(&self) -> crate::prompt::SessionPromptContext {
        let date = self.frozen_session_date();
        let mut memo = shadow_protocol::lock::write(&self.environment_memo);
        memo.get_or_insert_with(|| {
            let mut context = crate::prompt::collect_context(&self.context.cwd().get());
            // The date stamp lives INSIDE the insertion closure (review
            // round fix): the collect_context clock read is overwritten once
            // at insert and never again — the memo keeps write-once
            // semantics for every field instead of a per-call date rewrite.
            context.date = date;
            context
        })
        .clone()
    }

    /// The session-frozen LOCAL calendar day (review fix PR-3): read once
    /// and memoized — the prompt tail composes from this frozen value, and
    /// the Minimal profile (contract 206, no environment collection) reads
    /// it directly instead of paying the snapshot's discovery probes.
    #[must_use]
    pub fn frozen_session_date(&self) -> chrono::NaiveDate {
        let mut memo = shadow_protocol::lock::write(&self.date_memo);
        *memo.get_or_insert_with(crate::prompt::assembly_local_date)
    }

    /// Re-points the session working directory (contract 230, the core half
    /// of the `/cd` apply face): the shared cwd slot flips — every
    /// outstanding `ToolContext` clone sees the new directory at its next
    /// read — and the frozen environment memo RE-COLLECTS for the new
    /// directory. The re-collection is the one sanctioned exception to the
    /// write-once memo: the operator explicitly moved the session, so the
    /// prompt tail's session-stable facts (cwd render, git-repository flag,
    /// tool hints) are rebuilt on purpose and the next composed prompt
    /// re-stabilizes on the new prefix. The LOCAL date stays session-frozen
    /// (one clock read per session, review fix PR-3 — the memo is stamped
    /// from [`Self::frozen_session_date`], never a fresh read).
    ///
    /// Returns the old directory on success. The `cwd_changed` face fires
    /// awaited with the old/new payload and the hook process rooted at the
    /// NEW directory (CC `await onCwdChangedForHooks`); a hook failure or
    /// the 10s cap returns `Err` AFTER the swap is durable — the caller
    /// renders the warning, the directory change is never rolled back.
    pub async fn set_working_dir(
        &self,
        dir: std::path::PathBuf,
    ) -> Result<std::path::PathBuf, String> {
        let old = self.context.cwd().get();
        self.context.cwd().set(dir.clone());
        let mut context = crate::prompt::collect_context(&dir);
        context.date = self.frozen_session_date();
        *shadow_protocol::lock::write(&self.environment_memo) = Some(context);
        let hook_context = shadow_hooks::HookContext {
            payload: shadow_hooks::EventPayload::CwdChanged {
                from: old.clone(),
                to: dir.clone(),
            },
            ..self.hook_identity_context(dir)
        };
        self.fire_host_event(shadow_hooks::HookEvent::CwdChanged, hook_context)
            .await?;
        Ok(old)
    }

    /// Joins a canonicalized directory to the session's additional
    /// working-directory set (contract 232; the caller is the idle-only
    /// apply face, which owns validation, the prompt rebuild and the wire
    /// snapshot — the sandbox boundary reads the same slot, so the join
    /// alone extends it). The set append happens FIRST, then the
    /// `dir_added` face fires awaited with the full set — the same shape
    /// as [`Self::set_working_dir`]: the hook failure surfaces through the
    /// `Err` arm as a warning-line source while the join itself stands.
    pub async fn add_working_dir(
        &self,
        dir: std::path::PathBuf,
    ) -> Result<Vec<std::path::PathBuf>, String> {
        let dirs = self.context.additional_dirs().insert(dir.clone());
        let hook_context = shadow_hooks::HookContext {
            payload: shadow_hooks::EventPayload::DirAdded {
                dir,
                all: dirs
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
            },
            ..self.hook_identity_context(self.context.cwd().get())
        };
        self.fire_host_event(shadow_hooks::HookEvent::DirAdded, hook_context)
            .await?;
        Ok(dirs)
    }

    /// The session-date slot itself (review round fix): production wiring
    /// hands this SAME slot to the subagent runtime
    /// (`SubagentRuntime::install_session_date_slot`), so the parent prompt
    /// tail and every child prefix freeze ONE clock read — the "child date
    /// matches its parent for the whole session" invariant holds
    /// structurally, not by convention (two independent construction-moment
    /// reads could still straddle local midnight).
    #[must_use]
    pub fn session_date_slot(&self) -> SessionDateSlot {
        Arc::clone(&self.date_memo)
    }

    /// Freezes the session system prompt (contract 005). The CLI wires trusted
    /// project instructions here (contract 042); a second call is a no-op once
    /// the prompt is latched.
    pub fn set_system_prompt(&self, prompt: String) {
        self.context_manager.set_system_prompt(prompt);
    }

    /// Enables or disables the turn-boundary task reminder (contract 174
    /// revision): the CLI assembly reads `todo.reminder_enabled` once and
    /// installs it here. Default on.
    pub fn set_task_reminder_enabled(&mut self, enabled: bool) {
        self.task_reminder_enabled = enabled;
    }

    /// The live session id snapshot (contract 174 revision): the current
    /// value of the shared identity cell, read by the task reminder
    /// boundary and the snapshot emitter at call time — fork sites re-point
    /// the cell mid-session. Delegates to the context's single read face
    /// (the poison semantics live in one place).
    fn session_id_snapshot(&self) -> Option<String> {
        self.context.session_id_snapshot()
    }

    /// Latches a mutable session flag (contract 005 / 062). First write wins
    /// until the latches are reset; a flip between turns changes the prefix
    /// fingerprint's `latches` section so a cache break is attributed to
    /// `LatchFlipped` instead of `ServerSide`. An empty key is rejected — it
    /// would latch an unaddressable flag and poison the fingerprint.
    pub fn set_latch(&mut self, key: &str, value: &str) -> Result<String, LoopError> {
        if key.is_empty() {
            return Err(LoopError::EmptyLatchKey);
        }
        Ok(self.context_manager.latch(key, value))
    }

    /// The latched value for `key`, if any.
    #[must_use]
    pub fn latched(&self, key: &str) -> Option<String> {
        self.context_manager.latched(key)
    }

    /// Requests cancellation; the current turn aborts at the next checkpoint.
    /// Each cancel advances the epoch so a later `reset` can never undo a
    /// cancel the in-flight turn has not observed yet.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// A clone of the cancellation flag, so a driver can interrupt an in-flight
    /// [`Self::run_turn`] without borrowing the loop (contract 048): the rpc
    /// loop stores a `cancel` line while the run future is pinned and flips
    /// this signal, and the turn aborts at its next checkpoint.
    #[must_use]
    pub fn cancel_signal(&self) -> Arc<AtomicBool> {
        self.cancel.flag()
    }

    /// A cloneable cancel handle (contract 189): the concurrent rpc dispatch
    /// answers `agent.cancel` while an `agent.run` task still holds the loop,
    /// so the epoch-advancing cancel must be reachable without the loop
    /// borrow — same protocol as [`Self::cancel`], shared flag and epoch.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        self.cancel.handle()
    }

    /// Clears a previous cancel so the loop can be driven again. The clear is
    /// generation-guarded: if another `cancel` arrived after the `reset`
    /// caller decided to clear, that newer cancel stands.
    pub fn reset(&self) {
        self.cancel.reset();
    }

    /// Parks one post-dream stale notice (contract 180 2026-09-23): the
    /// NEXT turn head drains it through the tail-reminder channel (the
    /// 174/204 append face — tail-append growth, the cache-prefix law
    /// intact). Interior-mutable so the parking side (the memory
    /// recaller's observe, holding only `&AgentLoop`) needs no mutable
    /// access to the loop.
    pub fn queue_memory_notice(&self, notice: crate::memory::MemoryStaleNotice) {
        shadow_protocol::lock::lock(&self.pending_memory_notices).push(notice);
    }

    /// Applies a steering instruction to the conversation.
    ///
    /// The instruction enters as a `[system instruction]` user message and a
    /// [`EventKind::Steer`] event is queued into the next turn's stream, so a
    /// resumed session can reconstruct the message (contract 044).
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty payloads.
    pub fn steer(&mut self, instruction: &str) -> Result<(), LoopError> {
        if instruction.trim().is_empty() {
            return Err(LoopError::InvalidInject("instruction is empty".to_owned()));
        }
        self.messages.push(ChatMessage::text(
            "user",
            format!("[system instruction] {instruction}"),
        ));
        self.publish_ctx_snapshot();
        self.pending_events.push(Event {
            seq: 0,
            ts: self.clock.now(),
            turn_id: self.next_turn_id(),
            kind: EventKind::Steer {
                instruction: instruction.to_owned(),
            },
            origin: None,
        });
        Ok(())
    }

    /// The current conversation messages.
    #[must_use]
    pub fn messages(&self) -> &[ChatMessage] {
        self.messages.get()
    }

    /// Clears the live conversation entirely (`/clear`, contract 178): the
    /// message store resets to empty, the request memo and the rebuilt-head
    /// marker drop, the session latches reset (the `/clear` semantics
    /// contracts 005/062 pinned — the next turn re-derives the toolset, model
    /// and flag latches from the fresh state), the lazy-injection dedup set
    /// empties, and the turn/compaction counters restart so the ids of the
    /// cleared session never collide with the new one. Context is NOT sent to
    /// the provider here — there is no protocol event for a clear (the 173
    /// vocabulary line stands); the session-file continuation is the CALLER's
    /// fork (`SessionStore::fork(.., Some(0))`), and the operator-facing
    /// feedback is the CLI's timeline notice.
    pub fn clear_session(&mut self) {
        self.messages = crate::context::MessageStore::new();
        // The cleared conversation drops every derived surface with it
        // (contract 200 single finalization; 178 anchor rule) — the reset
        // arm of the shared tail: staged spans, request memo, head boundary
        // and priced anchor all die with the replaced store.
        self.finish_store_replacement(None, true);
        // Contract 204: the LSP diagnostics state (pending pushes, the
        // delivered dedup set and the document-open records) clears with
        // the conversation, so post-clear edits inject afresh.
        if let Some(source) = self.context.lsp_diagnostics() {
            source.reset_diagnostics();
        }
        self.end_session_compact(true);
        self.turn_counter = 0;
        self.compact_counter = 0;
        self.cache_diagnostics = CacheDiagnostics::new();
        self.publish_hit_rate_snapshot();
        self.publish_ctx_snapshot();
    }

    /// Rebuilds the frozen system prompt after a toolset change (contract 062):
    /// the next request's wire prefix reflects the new tool table and the
    /// fingerprint's `system_prompt` section changes accordingly. This is the
    /// only path that may replace the session prompt — `set_system_prompt`'s
    /// freeze semantics are untouched. The schema memo is dropped so the next
    /// request re-reads the (changed) tool table from the registry.
    pub fn toolset_changed_rebuild(&self, prompt: String) {
        self.context_manager.rebuild_system_prompt(prompt);
        *shadow_protocol::lock::write(&self.schema_memo) = None;
    }

    /// The conversation store; read for resume and immutability checks.
    #[must_use]
    pub fn message_store(&self) -> &MessageStore {
        &self.messages
    }

    /// A shared handle to the live ctx-usage snapshot (contract 176): clone
    /// it before pinning the turn future; the clone keeps observing every
    /// publication the loop makes mid-turn. The estimate comes from
    /// `estimate_tokens_messages` (the single source) at each publication.
    #[must_use]
    pub fn ctx_snapshot(&self) -> CtxSnapshot {
        self.ctx_snapshot.clone()
    }

    /// A shared handle to the live steady-state hit-rate snapshot (2026-09-10
    /// revision of contract 176): tenths-of-a-percent rate published after
    /// every provider usage record. The ticker reads this mid-turn — the
    /// pinned `run_turn` future makes a direct `cache_diagnostics()` borrow
    /// impossible while the turn runs, so the atomics are the only channel.
    #[must_use]
    pub fn hit_rate_snapshot(&self) -> HitRateSnapshot {
        self.hit_rate_snapshot.clone()
    }

    /// The live compaction-round handle (contract 027 revision 2026-09-29b):
    /// the same read-shape as the ctx/hit snapshots — the turn ticker holds
    /// this `Arc` across the pinned run future and lights the TUI's
    /// `compacting` word from the atomic while an AUTO threshold round's
    /// summary request is in flight.
    #[must_use]
    pub fn compaction_active_handle(&self) -> Arc<std::sync::atomic::AtomicBool> {
        Arc::clone(&self.compaction_active)
    }

    /// The per-session cache usage recorder, fed from every provider usage
    /// chunk this loop observes (contract 020). Callers read the steady-state
    /// hit rate and break attribution from here.
    #[must_use]
    pub fn cache_diagnostics(&self) -> &CacheDiagnostics {
        &self.cache_diagnostics
    }

    /// Rebuilds the cache-diagnostics window from a resumed session's
    /// replayed events (contract 190): the assembly itself lives in
    /// [`crate::diagnostics::restore_cache_diagnostics`] — the single source
    /// — so the steady rate, break attribution and a trailing uncompacted
    /// post-compaction pending all come back bit-identical to the
    /// pre-shutdown window. The CALLER gates on the session's original
    /// on-disk header version (the CLI resume assembly passes only
    /// v13-or-newer streams); feeding pre-v13 rows would default-fill fake
    /// exclusion flags and zero fingerprints that poison attribution. The
    /// replacement republishes the atomic hit-rate snapshot (the
    /// `clear_session` discipline: every window swap republishes) — the
    /// footer reads ONLY that channel, so skipping it would hide the
    /// restored rate until the first new turn settled.
    pub fn restore_cache_diagnostics(&mut self, events: &[shadow_protocol::Event]) {
        let mut restored = crate::diagnostics::restore_cache_diagnostics(events);
        // The persisted rows replay the FULL pre-fold history, but the live
        // session had already folded every detected break onto its post-break
        // tail (the 2026-10-14 display ruling). Re-applying the fold keeps
        // the restored window byte-shape identical to what the live session
        // held, so the footer resumes the same collapsed rate instead of
        // re-diluting a break the operator already watched.
        restored.fold_breaks();
        self.cache_diagnostics = restored;
        self.publish_hit_rate_snapshot();
    }

    /// Whether the loop has been cancelled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// The provider's model identifier, from the loop's own provider — the
    /// single source for any caller that needs to stamp the model on derived
    /// state (session headers, fork metadata) instead of hardcoding a name.
    #[must_use]
    pub fn model(&self) -> &str {
        self.provider.model()
    }

    /// The provider handle (contract 192): one clone point for host-side
    /// one-shot requests (the auto-title generator) — the SAME `Arc` the
    /// loop streams on, never a second provider instance.
    #[must_use]
    pub fn provider_handle(&self) -> Arc<dyn Provider> {
        Arc::clone(&self.provider)
    }

    /// Swaps the provider's reasoning effort for the rest of the session
    /// (contract 182): the TUI `/effort` command's controlled write path to
    /// the private provider handle. Session-only — the next request body
    /// carries the level, nothing is persisted. The flip is also tracked in
    /// the prefix fingerprint's `latches` section (contract 190): the
    /// override write changes the hash on every flip, so a post-flip cache
    /// break attributes to `LatchFlipped` instead of misreporting
    /// `ServerSide`. `/clear` resets the latch with every other session
    /// flag; `/compact` deliberately RETAINS it — the provider keeps sending
    /// the tier across compaction, so the fingerprint must keep it too:
    /// resetting would flip the hash back to the empty set and misattribute
    /// every later break against the pre-compaction baseline to
    /// `LatchFlipped`.
    pub fn set_effort(&self, effort: shadow_provider::EffortLevel) {
        self.provider.set_effort(effort);
        self.context_manager
            .latch_override("effort", effort.as_str());
        // The Bash-child export face (REQ-SHADOW-042-CORE): the same write
        // mirrors into the shared context cell, so the very next command
        // sees the flipped level. Three faces, ONE write function — the
        // faces cannot drift because they cannot be written apart.
        self.context
            .set_effort_level(Some(effort.as_str().to_owned()));
    }

    /// The turn id the next `run_turn` will produce.
    #[must_use]
    pub fn next_turn_id(&self) -> String {
        format!("turn-{}", self.turn_counter + 1)
    }

    /// The live-only debug forwarding handle (contract 191): the `--debug`
    /// assembly forwards provider / config-reload / usage reports through
    /// it onto the same live bus the TUI, run and rpc faces consume. The
    /// handle is inert unless something sends through it — gating lives at
    /// the assembly, no UI judgment sinks into core.
    #[must_use]
    pub fn debug_trace_tx(&self) -> DebugTraceTx {
        DebugTraceTx::new(
            self.event_bus.clone(),
            Arc::clone(&self.clock),
            Arc::clone(&self.debug_seq),
        )
    }

    /// The turn id of the turn that just completed (or is in flight): the
    /// counter's own form, the sibling of [`Self::next_turn_id`]. The single
    /// source for every caller-side parent-attributed envelope (review fix
    /// 187-F14): a completed turn's events, a drained subagent tail's tail
    /// record, or the session file's last line can all carry a CHILD turn id
    /// (the attribution stamp is `subagent_id`), so positional inference from
    /// those tails misattributes a parent-produced record to a subagent.
    /// Deriving the id from the loop's own counter instead is correct across
    /// the three call phases: after a completed `run_turn` (id = the turn that
    /// produced `events`), after a mid-turn drain (id = the in-flight turn's
    /// id, minted at the boundary), and on exit paths when the loop never ran
    /// (id falls back to `turn-0`'s empty face, which the positional
    /// inference also produced via `unwrap_or_default`).
    #[must_use]
    pub fn last_turn_id(&self) -> String {
        format!("turn-{}", self.turn_counter)
    }

    /// Seeds the per-turn counter (used when resuming a session so the new
    /// turn keeps a turn id that does not collide with the stored ones).
    pub fn set_turn_counter(&mut self, counter: usize) {
        self.turn_counter = counter;
    }

    /// Seeds the compaction counter on resume (contract 117): the resume
    /// assembly seeds it next to [`Self::set_turn_counter`] from
    /// [`crate::compaction::last_compact_index`], so a continued session
    /// never reuses a `compact-N` turn id a previous run already recorded
    /// (the `compact-*` id family lifecycle = create + resume seeding).
    pub fn set_compact_counter(&mut self, counter: usize) {
        self.compact_counter = counter;
    }
}

/// A scripted provider used to drive deterministic tests.
#[derive(Debug)]
pub struct ScriptedProvider {
    model: String,
    responses: Vec<Vec<ProviderChunk>>,
    calls: AtomicUsize,
    /// When set, every request fails with an upstream error.
    fail_message: Option<String>,
    /// Optional per-request delay to exercise timeouts.
    delay: Duration,
    /// Optional mid-stream hold: the stream parks AFTER the first chunk is
    /// yielded, resuming when the given future resolves (contract 149 live
    /// bus tests observe the broadcast inside the suspension window).
    hold_after_first: Option<std::sync::Arc<tokio::sync::Notify>>,
    /// The capability the tests pretend this provider has (contract 037):
    /// injectable so cache-behavior tests can simulate any adapter without
    /// the vendor name leaking into the loop. Defaults to DeepSeek.
    capability: ProviderCapability,
    /// Debug sink (contract 191): attached by the `run --fixture --debug`
    /// assembly; a replay reports the request face only — the usage counts
    /// ride the recorded data, not a live stream.
    debug_sink: Option<shadow_provider::DebugSink>,
}

impl ScriptedProvider {
    /// Creates a provider replaying `responses` in call order.
    #[must_use]
    pub fn new(model: impl Into<String>, responses: Vec<Vec<ProviderChunk>>) -> Self {
        Self {
            model: model.into(),
            responses,
            calls: AtomicUsize::new(0),
            fail_message: None,
            delay: Duration::ZERO,
            hold_after_first: None,
            capability: ProviderCapability::deepseek(),
            debug_sink: None,
        }
    }

    /// Attaches the `--debug` reporting sink (contract 191): constructor
    /// injection, the `Provider` trait shape is unchanged.
    #[must_use]
    pub fn with_debug_sink(mut self, sink: shadow_provider::DebugSink) -> Self {
        self.debug_sink = Some(sink);
        self
    }

    /// A provider that always fails with an in-band upstream refusal
    /// (HTTP 200 carrying an error object — terminal, so the stream-phase
    /// retry budget of contract 216 never opens for it).
    #[must_use]
    pub fn failing(model: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            model: model.into(),
            responses: vec![],
            calls: AtomicUsize::new(0),
            fail_message: Some(message.into()),
            delay: Duration::ZERO,
            hold_after_first: None,
            capability: ProviderCapability::deepseek(),
            debug_sink: None,
        }
    }

    /// A provider that sleeps `delay` before answering (timeout tests).
    #[must_use]
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Parks the stream after the first chunk until the shared notify fires
    /// (contract 149): lets tests observe mid-turn broadcasts inside a real
    /// suspension window and then release the tail.
    #[must_use]
    pub fn with_hold_after_first(mut self, notify: std::sync::Arc<tokio::sync::Notify>) -> Self {
        self.hold_after_first = Some(notify);
        self
    }

    /// Injects a capability (contract 037): a test simulating OpenAI /
    /// Anthropic cache behavior passes the adapter's capability instead of the
    /// static DeepSeek default.
    #[must_use]
    pub fn with_capability(mut self, capability: ProviderCapability) -> Self {
        self.capability = capability;
        self
    }

    fn next_response(&self) -> Result<Vec<ProviderChunk>, ProviderError> {
        if let Some(message) = &self.fail_message {
            return Err(ProviderError::Upstream {
                status: 200,
                message: message.clone(),
            });
        }
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.responses.get(idx).cloned().unwrap_or_default())
    }
}

impl Provider for ScriptedProvider {
    fn capability(&self) -> &ProviderCapability {
        &self.capability
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn name(&self) -> &'static str {
        "fixture"
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
        // Contract 191: the replay reports the redacted request face when
        // the `--debug` assembly attached a sink.
        shadow_provider::debug::report(&self.debug_sink, || {
            shadow_provider::debug::request_report(&request)
        });
        Box::pin(async move {
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            let chunks = self.next_response()?;
            let hold = self.hold_after_first.clone();
            let streaming: Streaming = match hold {
                None => Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))),
                Some(notify) => {
                    // Yield the first chunk, park until the notify fires,
                    // then stream the tail (contract 149 suspension window).
                    let mut iter = chunks.into_iter();
                    let head = iter.next().map(Ok);
                    let tail: Vec<Result<ProviderChunk, ProviderError>> = iter.map(Ok).collect();
                    let head_stream = futures::stream::iter(head);
                    let parked = futures::stream::once(async move {
                        notify.notified().await;
                        futures::stream::iter(tail)
                    })
                    .flatten();
                    Box::pin(head_stream.chain(parked))
                }
            };
            Ok(streaming)
        })
    }
}

/// A fixed clock for deterministic replay.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock {
    instant: DateTime<Utc>,
}

impl FixedClock {
    /// Creates a clock pinned to a fixed instant.
    #[must_use]
    pub fn new(instant: DateTime<Utc>) -> Self {
        Self { instant }
    }
}

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.instant
    }
}

/// A temporary working directory removed on drop, including panic unwind
/// (contract 040 `delete temp files immediately`).
#[cfg(test)]
pub(crate) mod testutil {
    use std::path::{Path, PathBuf};

    /// A guarded temporary directory that cleans itself up on drop.
    #[derive(Debug)]
    pub(crate) struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        /// Creates a unique temporary directory.
        #[must_use]
        pub(crate) fn new() -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("shadow-agent-tests-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&path).expect("dir creates");
            Self { path }
        }

        /// The guarded directory path.
        #[must_use]
        pub(crate) fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod contract_155_guards {
    // Contract 155: the live stream keeps its delta forms — the merge
    // happens only at the store's persistence boundary. A "simplify" that
    // makes the loop emit whole-block events would silently break the
    // 149 live-bus consumers, so the construction sites are pinned here.
    #[test]
    fn test_agent_live_stream_still_emits_deltas_structural() {
        // The C1 decomposition spread the faces across files: the scan covers
        // every face file's production text (needle follows the code).
        let mut prod = String::new();
        for face in [
            "mod.rs",
            "events.rs",
            "turn.rs",
            "compaction.rs",
            "hooks.rs",
        ] {
            let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("src/agent")
                .join(face);
            let text = std::fs::read_to_string(source).expect("agent source reads");
            prod.push_str(text.split("#[cfg(test)]").next().unwrap_or_default());
        }
        let prod = prod.as_str();
        assert!(
            prod.contains("EventKind::TextDelta {"),
            "TextDelta construction site must remain in the production turn driver"
        );
        assert!(
            prod.contains("EventKind::ReasoningDelta {"),
            "ReasoningDelta construction site must remain in the production turn driver"
        );
        // Construction sites carry payload field names (text: / index:);
        // the hook-face consumption arm matches with `..` and is a legal
        // consumer, so the guard pins the construction shapes only.
        assert!(
            !prod.contains("EventKind::ReasoningText { text")
                && !prod.contains("EventKind::AssistantText { index"),
            "the live loop must not construct the whole-block persistence forms"
        );
    }
}
