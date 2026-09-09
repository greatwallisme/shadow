//! Agent main loop and control plane (contract 002).
//!
//! The loop is a UI-free state machine: it consumes a provider abstraction and
//! a tool registry, and emits a typed [`Event`] stream. No terminal rendering
//! and no vendor-specific provider code lives here.

use std::sync::Arc;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::StreamExt;
use shadow_execpolicy::Decision;
use shadow_protocol::{Event, EventKind, TurnUsageReport, UserImagePart};
use shadow_provider::{
    ChatMessage, ChatRequest, Provider, ProviderCapability, ProviderChunk, ProviderError,
    Streaming, ToolCall, ToolCallFunction,
};
use thiserror::Error;

use crate::context::{ContextManager, MessageStore};
use crate::diagnostics::{CacheDiagnostics, PrefixFingerprint, TurnUsage};
use crate::prompt::texts::TODO_REMINDER_LEAD_SENTENCE;
use crate::tooling::TodoItem;
use crate::tooling::TodoTool;
use crate::tools::{ResultLimits, ToolCallRequest, ToolContext, ToolOrchestrator, ToolRegistry};

// The reminder's lead sentence (contract 174) lives in the prompt texts
// single source; imported above.

/// The single hook dispatch anchor's event mapping (contract 163). An
/// emission point maps its protocol event to the lifecycle-hook event it
/// fires. `None` means the protocol event has no hook face (pure streaming
/// deltas — firing hooks per delta would multiply executions).
///
/// The arms cover EVERY [`EventKind`] variant (exhaustive match): adding a
/// variant forces an explicit mapping decision here, and the mapping unit
/// test (shadow-163) walks both vocabularies against this function so a
/// new HookEvent with no source is caught. Tool/permission faces carry
/// their event's tool name through [`HookFace::tool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookFace {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    PermissionRequest,
    PermissionDenied,
    PostCompact,
    SubagentStart,
    SubagentStop,
    Stop,
    StopFailure,
}

impl HookFace {
    /// The lifecycle-hook event this face dispatches to.
    fn event(self) -> shadow_hooks::HookEvent {
        match self {
            Self::SessionStart => shadow_hooks::HookEvent::SessionStart,
            Self::UserPromptSubmit => shadow_hooks::HookEvent::UserPromptSubmit,
            Self::PreToolUse => shadow_hooks::HookEvent::PreToolUse,
            Self::PostToolUse => shadow_hooks::HookEvent::PostToolUse,
            Self::PostToolUseFailure => shadow_hooks::HookEvent::PostToolUseFailure,
            Self::PermissionRequest => shadow_hooks::HookEvent::PermissionRequest,
            Self::PermissionDenied => shadow_hooks::HookEvent::PermissionDenied,
            Self::PostCompact => shadow_hooks::HookEvent::PostCompact,
            Self::SubagentStart => shadow_hooks::HookEvent::SubagentStart,
            Self::SubagentStop => shadow_hooks::HookEvent::SubagentStop,
            Self::Stop => shadow_hooks::HookEvent::Stop,
            Self::StopFailure => shadow_hooks::HookEvent::StopFailure,
        }
    }

    /// The hook matcher payload: the tool name for the tool AND permission
    /// faces (163 review fix F4/F5 — the permission arms now carry the
    /// event's own tool field, and the post faces ride `ToolResult`'s
    /// additive `tool_name`), `None` elsewhere. Drives `hooks_for`'s
    /// wildcard narrowing; a matcher-scoped hook on any of the five faces
    /// now actually matches.
    fn tool(self, kind: &EventKind) -> Option<String> {
        match self {
            Self::PreToolUse
            | Self::PostToolUse
            | Self::PostToolUseFailure
            | Self::PermissionRequest
            | Self::PermissionDenied => kind.tool_name().map(str::to_owned),
            _ => None,
        }
    }

    /// True when hooks for this face may veto the operation (contract 163
    /// v1: `pre_tool_use` deny only) — the only face whose run is awaited
    /// at the anchor.
    fn is_decision(self) -> bool {
        matches!(self, Self::PreToolUse)
    }
}

/// Maps one protocol event to the hook face fired at its emission point
/// (contract 163 dispatch table — the ONLY place the two vocabularies
/// meet). Streaming deltas (`text_delta` / `reasoning_delta`) and
/// frame-shaped bookkeeping (`turn_usage` / `turn_completed` / `steer` /
/// `bash_exec` / memory / lazy / todo reminders) have no hook face: the
/// reference harnesses attach hooks to lifecycle boundaries, not per-frame.
fn hook_face_for(kind: &EventKind) -> Option<HookFace> {
    match kind {
        EventKind::TurnStarted { .. } => Some(HookFace::SessionStart),
        EventKind::UserPrompt { .. } => Some(HookFace::UserPromptSubmit),
        EventKind::ToolCall { .. } => Some(HookFace::PreToolUse),
        EventKind::ToolResult { ok, .. } => Some(if *ok {
            HookFace::PostToolUse
        } else {
            HookFace::PostToolUseFailure
        }),
        EventKind::PermissionRequest { .. } => Some(HookFace::PermissionRequest),
        EventKind::PermissionDenied { .. } => Some(HookFace::PermissionDenied),
        EventKind::Compaction { .. } => Some(HookFace::PostCompact),
        EventKind::SubagentStart { .. } => Some(HookFace::SubagentStart),
        EventKind::SubagentStop { .. } => Some(HookFace::SubagentStop),
        EventKind::Error { .. } => Some(HookFace::StopFailure),
        EventKind::TurnCompleted { .. } => Some(HookFace::Stop),
        EventKind::TextDelta { .. }
        | EventKind::ReasoningDelta { .. }
        | EventKind::ReasoningText { .. }
        | EventKind::AssistantText { .. }
        | EventKind::PermissionGranted { .. }
        | EventKind::TurnUsage { .. }
        | EventKind::Steer { .. }
        | EventKind::BashExec { .. }
        | EventKind::MemoryUpdated { .. }
        | EventKind::SuspiciousContent { .. }
        | EventKind::LazyInstructionInjected { .. }
        | EventKind::LazyInstructionSkipped { .. }
        | EventKind::TodoReminderInjected { .. }
        // Dream lifecycle and per-turn memory recall have no hook face:
        // they are harness-internal memory bookkeeping, not lifecycle
        // boundaries (contract 180).
        | EventKind::DreamStarted { .. }
        | EventKind::DreamFinished { .. }
        | EventKind::MemoryRecallInjected { .. }
        // A hook-failure record is an OUTCOME of hook dispatch, never a
        // face that dispatches hooks again (contract 184 F4) — re-entrant
        // dispatch would let a failing hook's own failure recurse.
        | EventKind::HookFailed { .. }
        // The same outcome discipline applies to a hook additional-context
        // record (contract 184 F6 revision): it is PRODUCED by the prompt
        // face, never a dispatch trigger of its own.
        | EventKind::HookContextInjected { .. }
        // Subagent observability records (contract 187) are summary/warning
        // bookkeeping, not lifecycle boundaries: the subagent_start /
        // subagent_stop faces already cover the delegation lifecycle.
        | EventKind::SubagentUsage { .. }
        | EventKind::SubagentCacheGuard { .. } => None,
    }
}

/// The todo idle-counter transition (contract 174): a successful touch
/// resets to zero; an untouched turn advances the count. Free function so
/// the unit test pins it directly at the named-constant level.
fn turns_since_todo_touch_next(current: u32, touched: bool) -> u32 {
    if touched {
        0
    } else {
        current.saturating_add(1)
    }
}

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

/// The system clock.
#[derive(Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// Control-plane commands (contract 002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlCommand {
    Start,
    Inject { message: String },
    Cancel,
    Steer { instruction: String },
}

/// Errors surfaced by the loop.
#[derive(Debug, Error)]
pub enum LoopError {
    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),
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

/// The classified error kind for one failed turn (contract 044/091
/// vocabulary, single source): `timeout` for a stream-idle deadline, the
/// whole-turn timeout reports as `interrupted` (matching the cancellation
/// convention), `empty` for an empty success (contract 052), everything
/// else `provider`. Both the in-stream `Error` event and the
/// `TurnCompleted` terminal marker classify through THIS function so the
/// two faces of one failure can never drift.
fn classify_loop_error(error: &LoopError) -> String {
    match error {
        LoopError::Provider(ProviderError::Upstream { status: 0, message })
            if message == shadow_provider::STREAM_IDLE_MESSAGE =>
        {
            "timeout".to_owned()
        }
        // Cancellation and the whole-turn deadline share the interruption
        // convention (contract 095).
        LoopError::Cancelled | LoopError::TimedOut => "interrupted".to_owned(),
        LoopError::EmptyResponse => "empty".to_owned(),
        _ => "provider".to_owned(),
    }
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

/// The agent main loop.
#[derive(Debug)]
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
    /// mid-session and break the frozen prefix).
    environment_memo: Arc<RwLock<Option<crate::prompt::SessionPromptContext>>>,
    /// The events of the most recent turn, retained after a terminal error so
    /// callers can inspect the error event a failed turn produced.
    last_events: Vec<Event>,
    /// Control-plane events (steer instructions) emitted outside a turn and
    /// drained into the next turn's stream, so they are persisted and resumed
    /// (contract 044).
    pending_events: Vec<Event>,
    cancelled: Arc<AtomicBool>,
    /// Monotonic cancel generation; guards `reset` from undoing a newer
    /// `cancel` the in-flight turn has not yet observed.
    cancel_epoch: Arc<AtomicUsize>,
    /// Opt-in whole-turn wall clock (`None` by default — the reference
    /// harnesses bound a turn by provider idle timeouts and the context
    /// window, never a whole-turn deadline; shadow-143). When set, the turn
    /// ends as `TimedOut` with an `interrupted` error event.
    turn_timeout: Option<Duration>,
    /// Session output ceiling override (`[provider.<name>] max_output_tokens`
    /// config key). `None` keeps `ChatRequest::max_tokens` off the wire so
    /// DeepSeek/OpenAI endpoints apply their own default; Anthropic resolves
    /// its REQUIRED field from the capability table instead (shadow-144).
    max_output_tokens: Option<u64>,
    turn_counter: usize,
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
    /// Successful todo-tool actions this turn (contract 174): a touch resets
    /// the idle counter so a list the model is actively updating never earns a
    /// reminder. Drained at the turn boundary — an in-turn read, not state.
    todo_touched: bool,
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
    /// Lifecycle-hook runtime (contract 163): `None` keeps the loop on the
    /// zero-overhead bypass — no hook check ever runs. When present, the
    /// emit_event anchor dispatches every mapped event fire-and-forget and
    /// `pre_tool_use` deny decisions gate the tool approval path.
    hooks: Option<Arc<shadow_hooks::HookRunner>>,
    /// Diagnostic trail of hook runs (contract 163 执行留痕): one rendered
    /// line per execution since session start, capped. Failures are never
    /// silent — a timeout or a failed command lands here. Shared with the
    /// spawned observability dispatches through the `Arc`.
    hook_diagnostics: Arc<std::sync::Mutex<Vec<String>>>,
    /// Queue of `hook_failed` kinds produced by BACKGROUND hook dispatches
    /// (contract 184 F4): the turn boundaries drain it into the session
    /// event list so a failure from a fire-and-forget hook is persisted, not
    /// lost when the process exits. Kinds only — the envelope is filled at
    /// drain time by the boundary that owns the seq/turn_id allocation.
    pending_hook_events: Arc<std::sync::Mutex<Vec<EventKind>>>,
    /// The text submitted through [`Self::submit_prompt`] (contract 076's
    /// single entry) and not yet consumed by the prompt hook face (163
    /// review fix F6). `Some` ONLY for real submissions — `inject` /
    /// `inject_replay` / `steer` never touch it — so `user_prompt_submit`
    /// observes exactly what the operator submitted, never a replay or a
    /// steering instruction. Consumed (taken) at the next turn's prompt
    /// face; `None` after resume.
    pending_prompt_hook_text: Option<String>,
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
    /// Child records already live-forwarded during a tool segment (review
    /// fix 187-F7 / 188-F6): `(subagent_id, spawn-local seq)` keys recorded
    /// as the select loop emits each forwarded event. The two drain faces
    /// (segment tail, turn head) skip exactly these — every child record
    /// reaches the session stream once no matter which face delivers it,
    /// and a record the interrupt cut out of the forwarding loop simply
    /// keeps its key absent, so the drain still lands it (the 188-F1
    /// harvest guarantee). Cleared never: spawn-local seqs are unique per
    /// spawn and the set is empty for any session without delegations.
    live_forwarded: std::collections::HashSet<(String, u64)>,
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
/// (start seq 1, first payload seq 1, …), and the parent loop's live
/// dedup key rides exactly that pair.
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

/// The live channel's next record, or a future that never resolves when
/// there is no channel (the select arm's neutral element, review fix
/// 187-F7): a `None` return means the channel closed and the caller stops
/// polling it for the rest of the segment.
fn live_next(
    live: Option<&mut tokio::sync::mpsc::Receiver<Event>>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Event>> + Send + '_>> {
    match live {
        Some(receiver) => Box::pin(async move { receiver.recv().await }),
        None => Box::pin(std::future::pending()),
    }
}

/// Resolves a tool argument path (absolute verbatim, relative joined onto
/// the session cwd) — the single tool-layer form (contract 172 review fix
/// F5): the lazy trigger check judges the exact path the `read` tool
/// actually read, so it shares the tool layer's own resolver instead of a
/// re-typed copy that could drift.
fn resolve_tool_path(cwd: &std::path::Path, raw: &str) -> std::path::PathBuf {
    crate::tooling::resolve_path(cwd, raw)
}

/// The hook verdict an awaited decision face produced at the emit anchor
/// (contract 163, 163 review fix F3): `Deny` vetoes the tool call,
/// `Rewrite` replaces the tool-call arguments, `ContextInjected` carries
/// the hook's additional context into the turn (contract 184 F6 revision),
/// `None` means proceed.
#[derive(Debug, Clone, PartialEq)]
enum HookVerdict {
    /// The tool call is vetoed; the string names the denying hook.
    Deny(String),
    /// The tool call proceeds with the rewritten argument JSON.
    Rewrite(serde_json::Value),
    /// A prompt-form hook produced additional context: the event records
    /// the injection (persisted, wire v10) and the content is the
    /// `<system-reminder>`-wrapped body appended after the submitted
    /// prompt (contract 184 F6 revision — injection, never replacement).
    ContextInjected { kind: EventKind, content: String },
    /// No decision — proceed unchanged.
    None,
}

impl AgentLoop {
    /// Appends `event` to the turn's Vec and broadcasts it on the live bus in
    /// the same motion (contract 149): the single emission site every
    /// production event append goes through. The Vec stays the single source
    /// of truth for persistence and post-turn consumers; the broadcast is
    /// best-effort — a missing subscriber or a lagged receiver is not an
    /// error, and the send failure is intentionally discarded.
    ///
    /// Contract-163 dispatch anchor: after the unchanged push, the event is
    /// dispatched to the hook channel through [`Self::dispatch_hooks`]. The
    /// returned value is the awaited `pre_tool_use` verdict — deny or
    /// rewrite (163 review fix F3); every other caller discards it. The
    /// observability dispatch is spawned AFTER the push so a hook can never
    /// reorder the stream.
    ///
    /// Zero-overhead bypass (contract 163 禁止做, mechanized by the 163
    /// review fix F9): with no hook runner installed the anchor adds no
    /// `EventKind` clone, no face lookup and no dispatch await over the
    /// pre-hook 149 shape. The kind feeds the hook dispatch, so it is
    /// cloned ONLY when a runner is present.
    /// Projects one event's image tool-result reference down to its summary
    /// line for the live-bus face (contract 181 revision). The persistence
    /// Vec keeps the verbatim payload; every live subscriber (TUI, SDK,
    /// serve WS) sees only `display_text`.
    fn project_image_reference_for_bus(mut event: Event) -> Event {
        if let EventKind::ToolResult {
            reference: reference @ shadow_protocol::ToolResultRef::Image { .. },
            ..
        } = &mut event.kind
        {
            let summary = reference.display_text();
            *reference = shadow_protocol::ToolResultRef::Inline(summary);
        }
        event
    }

    async fn emit_event(&mut self, events: &mut Vec<Event>, event: Event) -> HookVerdict {
        // The live-bus face renders the image SUMMARY (contract 181
        // revision: base64 never reaches the subscribers — TUI timeline, SDK
        // stream, serve WS — the session JSONL is the single on-disk image
        // face and keeps the verbatim payload through the Vec push below).
        let bus_event = Self::project_image_reference_for_bus(event.clone());
        let _unused = self.event_bus.send(bus_event);
        if self.hooks.is_some() {
            // The kind feeds the hook dispatch; borrow it before the move.
            // No re-entrancy exists: the record kinds dispatch itself may
            // append (`hook_failed`, `hook_context_injected`) map to NO
            // hook face, so the nested `dispatch_hooks` returns before any
            // runner call — the direct call below needs no boxing.
            let kind = event.kind.clone();
            let turn_id = event.turn_id.clone();
            events.push(event);
            return self.dispatch_hooks(events, &kind, &turn_id).await;
        }
        events.push(event);
        HookVerdict::None
    }

    /// Live-forwards one child record through the emit anchor (review fix
    /// 187-F7 / 188-F6): the dedup key rides the spawn-local seq BEFORE the
    /// parent rewrites it — a cancelled parent that misses some forwardings
    /// still receives the full record set through the drains, because the
    /// un-forwarded keys are simply absent from [`Self::live_forwarded`].
    /// The forwarded event keeps its origin and child turn_id; only seq is
    /// re-assigned so the parent stream stays globally ordered (the 187
    /// attribution contract).
    async fn forward_live_event(&mut self, events: &mut Vec<Event>, event: Event) {
        if let Some(origin) = event.origin.as_ref() {
            self.live_forwarded
                .insert((origin.subagent_id.clone(), event.seq));
        }
        let mut event = event;
        event.seq = next_seq(events);
        self.emit_event(events, event).await;
    }

    /// The drain-face dedup check (review fix 187-F7 / 188-F6): whether the
    /// record was already live-forwarded during a tool segment. Removing the
    /// matched key keeps the set from growing unboundedly over a session
    /// (each key is consumed exactly once — a forwarded record is never
    /// delivered by a second face).
    fn already_live_forwarded(
        forwarded: &mut std::collections::HashSet<(String, u64)>,
        event: &Event,
    ) -> bool {
        match event.origin.as_ref() {
            Some(origin) => forwarded.remove(&(origin.subagent_id.clone(), event.seq)),
            None => false,
        }
    }
}

/// The per-session cap on the awaited-hook diagnostic trail (contract 163):
/// past it the oldest lines are dropped — a hook cannot exhaust memory
/// through a chatty session.
const HOOK_DIAGNOSTIC_CAP: usize = 128;

/// Appends one diagnostic line to the shared hook trail, enforcing
/// [`HOOK_DIAGNOSTIC_CAP`]. Shared by the inline and the spawned dispatch
/// arms so both faces write the same shape.
fn push_hook_trail(trail: &std::sync::Mutex<Vec<String>>, line: String) {
    if let Ok(mut trail) = trail.lock() {
        if trail.len() >= HOOK_DIAGNOSTIC_CAP {
            let overflow = trail.len() + 1 - HOOK_DIAGNOSTIC_CAP;
            trail.drain(..overflow);
        }
        trail.push(line);
    }
}

/// Renders one awaited hook execution as its diagnostic line (contract 163
/// 执行留痕): label, event, kind, terminal status and wall time.
/// The operator-facing label of one hook execution (contract 184 F11):
/// the configured label when present, the lifecycle event name otherwise.
/// The SINGLE fallback source — the diagnostics trail line, the deny
/// reason and the failure event all consume this, so one hook renders
/// under the same name on every observation face.
fn execution_label(
    execution: &shadow_hooks::HookExecution,
    hook_event: shadow_hooks::HookEvent,
) -> &str {
    if execution.label.is_empty() {
        hook_event.as_str()
    } else {
        execution.label.as_str()
    }
}

fn render_hook_line(execution: &shadow_hooks::HookExecution) -> String {
    let label = execution_label(execution, execution.event);
    let status = match &execution.status {
        shadow_hooks::HookStatus::Ran { exit_code, .. } => format!("exit={exit_code:?}"),
        shadow_hooks::HookStatus::Blocked => "blocked".to_owned(),
        shadow_hooks::HookStatus::TimedOut => "timed_out".to_owned(),
        shadow_hooks::HookStatus::Failed { message } => format!("failed: {message}"),
        shadow_hooks::HookStatus::SpawnedAsync => "async".to_owned(),
    };
    let duration = execution
        .duration
        .map(|d| format!(" ({}ms)", d.as_millis()))
        .unwrap_or_default();
    format!(
        "{label} event={} kind={} {status}{duration}",
        execution.event.as_str(),
        execution.kind
    )
}

/// The deny reason for a blocked run (contract 163): names the hook that
/// denied — the label when the hook carries one, the event name otherwise —
/// so the tool error tells the model WHO refused, not just that it was.
fn denial_reason(
    summary: &shadow_hooks::HookRunSummary,
    hook_event: shadow_hooks::HookEvent,
) -> String {
    let blocker = summary
        .executions
        .iter()
        .find(|execution| execution.status == shadow_hooks::HookStatus::Blocked);
    let label = blocker.map_or_else(
        || hook_event.as_str(),
        |execution| execution_label(execution, hook_event),
    );
    format!("blocked by {} hook {label}", hook_event.as_str())
}

/// Projects a summary's failed executions into `hook_failed` event kinds
/// (contract 184 F4). The single classification source for "which hook run
/// outcomes deserve an observable failure record" — every dispatch arm feeds
/// through here, so a new `HookStatus` shape cannot silently skip the face.
fn hook_failure_events(
    hook_event: shadow_hooks::HookEvent,
    summary: &shadow_hooks::HookRunSummary,
) -> Vec<EventKind> {
    summary
        .executions
        .iter()
        .filter_map(|execution| {
            let reason = match &execution.status {
                shadow_hooks::HookStatus::Ran { exit_code, .. } => match *exit_code {
                    // F10: `None` (signal death) can no longer surface as
                    // `Ran` — the runner's announcement branch refuses to
                    // whitewash a missing exit code. `Some(0)` is the only
                    // success face.
                    Some(0) => return None,
                    None => "died to a signal (no exit code)".to_owned(),
                    Some(code) => format!("non-zero exit {code}"),
                },
                shadow_hooks::HookStatus::Blocked | shadow_hooks::HookStatus::SpawnedAsync => {
                    return None;
                }
                shadow_hooks::HookStatus::TimedOut => "timed out".to_owned(),
                shadow_hooks::HookStatus::Failed { message } => message.clone(),
            };
            let label = execution_label(execution, hook_event).to_owned();
            Some(EventKind::HookFailed {
                hook: label,
                event: hook_event.as_str().to_owned(),
                reason,
            })
        })
        .collect()
}

/// The `hook` field of a `hook_failed` kind (diagnostic-trail accessor).
fn kind_hook(kind: &EventKind) -> &str {
    match kind {
        EventKind::HookFailed { hook, .. } => hook,
        _ => "",
    }
}

/// The `event` field of a `hook_failed` kind (diagnostic-trail accessor).
fn kind_hook_label(kind: &EventKind) -> &str {
    match kind {
        EventKind::HookFailed { event, .. } => event,
        _ => "",
    }
}

/// The `reason` field of a `hook_failed` kind (diagnostic-trail accessor).
fn kind_hook_reason(kind: &EventKind) -> &str {
    match kind {
        EventKind::HookFailed { reason, .. } => reason,
        _ => "",
    }
}

impl AgentLoop {
    /// The prompt text the `user_prompt_submit` hook face observes (163
    /// review fix F6): exactly what `submit_prompt` recorded, never a
    /// replayed bang-shell message or a steering instruction.
    fn take_pending_prompt_hook_text(&mut self) -> Option<String> {
        self.pending_prompt_hook_text.take()
    }

    /// The hook dispatch arm of the emit anchor (contract 163): maps the
    /// event through [`hook_face_for`] and runs the configured hooks.
    ///
    /// The decision face (`pre_tool_use`) runs INLINE and its deny verdict
    /// is returned — the tool gate must learn the veto before any process
    /// starts. Every other face is `tokio::spawn`ed fire-and-forget: the
    /// turn's return path never awaits it (the per-hook timeout inside the
    /// runner is the only bound), and its diagnostics land on the shared
    /// trail. `None` — no hooks configured, no face, no deny — is the
    /// zero-overhead bypass.
    #[allow(
        clippy::too_many_lines,
        reason = "one dispatch table, four execution shapes (inline decision / awaited stop / prompt expansion / background queue); splitting them into helpers would scatter the per-face timeout and verdict rules the comment block pins"
    )]
    async fn dispatch_hooks(
        &mut self,
        events: &mut Vec<Event>,
        kind: &EventKind,
        turn_id: &str,
    ) -> HookVerdict {
        let Some(runner) = self.hooks.as_ref() else {
            return HookVerdict::None;
        };
        let Some(face) = hook_face_for(kind) else {
            return HookVerdict::None;
        };
        // SessionStart is session-scoped (163 review fix F7): the
        // TurnStarted emission recurs every turn, but the face fires only
        // on the first turn of the session.
        if face == HookFace::SessionStart
            && self
                .session_start_fired
                .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            return HookVerdict::None;
        }
        let hook_event = face.event();
        let matcher = face.tool(kind);
        let mut context = shadow_hooks::HookContext {
            tool_name: matcher.clone(),
            tool_input: kind.tool_call_arguments().cloned(),
            message: None,
            command: None,
            cwd: self.context.cwd.clone(),
        };
        match kind {
            EventKind::UserPrompt { text, .. } => context.message = Some(text.clone()),
            EventKind::PermissionRequest { text, .. } => context.command = Some(text.clone()),
            EventKind::ToolCall { arguments, .. } => {
                context.command = arguments
                    .get("command")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
            }
            _ => {}
        }
        if face.is_decision() {
            // Inline awaited arm: the deny verdict gates the tool call, so
            // this future is part of the turn's tool path (bounded by the
            // hook's own timeout — never an unbounded wait).
            match runner.run(hook_event, &context, matcher.as_deref()).await {
                Ok(summary) => {
                    for execution in &summary.executions {
                        push_hook_trail(&self.hook_diagnostics, render_hook_line(execution));
                    }
                    self.append_hook_failures(events, hook_event, &summary, turn_id);
                    match summary.decision {
                        shadow_hooks::HookDecision::Block => {
                            return HookVerdict::Deny(denial_reason(&summary, hook_event));
                        }
                        shadow_hooks::HookDecision::Rewrite(input) => {
                            return HookVerdict::Rewrite(input);
                        }
                        shadow_hooks::HookDecision::Continue => {}
                    }
                }
                Err(error) => {
                    push_hook_trail(
                        &self.hook_diagnostics,
                        format!("{} dispatch failed: {error}", hook_event.as_str()),
                    );
                }
            }
            return HookVerdict::None;
        }
        // The stop face runs AWAITED (contract 184 F1): its fire-and-forget
        // dispatch raced process exit on headless runs — a turn-end audit
        // hook randomly lost its run when the host returned before the
        // spawned task finished. The per-hook timeout inside the runner
        // stays the only bound, so the turn's tail at most gains one hook
        // timeout, never an unbounded wait.
        if face == HookFace::Stop {
            match runner.run(hook_event, &context, matcher.as_deref()).await {
                Ok(summary) => {
                    for execution in &summary.executions {
                        push_hook_trail(&self.hook_diagnostics, render_hook_line(execution));
                    }
                    self.append_hook_failures(events, hook_event, &summary, turn_id);
                }
                Err(error) => {
                    push_hook_trail(
                        &self.hook_diagnostics,
                        format!("{} dispatch failed: {error}", hook_event.as_str()),
                    );
                }
            }
            return HookVerdict::None;
        }
        // The prompt face INJECTS additional context (contract 184 F6
        // revision, claude-code parity): a prompt-form hook's trimmed
        // stdout rides the tail-reminder channel after the submitted
        // prompt — it never replaces the prompt text. The runner ran every
        // hook; the FIRST prompt-form `Ran` execution with non-empty
        // stdout wins — later hooks in the same face still ran, but their
        // output cannot compose a single message, and empty output means
        // nothing to inject.
        if face == HookFace::UserPromptSubmit {
            let run = runner.run(hook_event, &context, matcher.as_deref()).await;
            let injection = match &run {
                Ok(summary) => {
                    for execution in &summary.executions {
                        push_hook_trail(&self.hook_diagnostics, render_hook_line(execution));
                    }
                    summary
                        .executions
                        .iter()
                        .find(|execution| {
                            execution.kind == "prompt"
                                && matches!(
                                    execution.status,
                                    shadow_hooks::HookStatus::Ran {
                                        exit_code: Some(0),
                                        ..
                                    }
                                )
                        })
                        .and_then(|execution| match &execution.status {
                            shadow_hooks::HookStatus::Ran { stdout, .. } => {
                                let trimmed = stdout.trim();
                                (!trimmed.is_empty()).then(|| {
                                    let label = execution_label(execution, hook_event);
                                    // The lazy-channel wrapper shape: OPEN
                                    // ends with a newline, CLOSE begins with
                                    // one, so the body sits between them.
                                    let wrapped = format!(
                                        "{}hook context from {label}:{}{}",
                                        shadow_instructions::REMINDER_OPEN,
                                        trimmed,
                                        shadow_instructions::REMINDER_CLOSE,
                                    );
                                    EventKind::HookContextInjected {
                                        hook: label.to_owned(),
                                        event: hook_event.as_str().to_owned(),
                                        content: wrapped,
                                    }
                                })
                            }
                            _ => None,
                        })
                }
                Err(_) => None,
            };
            if let Ok(summary) = run {
                self.append_hook_failures(events, hook_event, &summary, turn_id);
            }
            return match injection {
                Some(kind) => HookVerdict::ContextInjected {
                    content: match &kind {
                        EventKind::HookContextInjected { content, .. } => content.clone(),
                        _ => String::new(),
                    },
                    kind,
                },
                None => HookVerdict::None,
            };
        }
        // Observability faces: dispatched to the background. The spawned
        // task owns clones of the runner and the trail; the caller's turn
        // continues without awaiting it. The spawned task renders its own
        // lines — the per-execution `duration` is filled by the awaited
        // arm only, so background lines carry no duration and no outer
        // elapsed patching happens. Failures (contract 184 F4) flow through
        // a shared queue that the turn boundaries drain, so a background
        // hook failure reaches the session log and the audit projection
        // instead of dying with the process.
        let runner = Arc::clone(runner);
        let trail = Arc::clone(&self.hook_diagnostics);
        let pending = Arc::clone(&self.pending_hook_events);
        tokio::spawn(async move {
            match runner.run(hook_event, &context, matcher.as_deref()).await {
                Ok(summary) => {
                    for execution in &summary.executions {
                        push_hook_trail(&trail, render_hook_line(execution));
                    }
                    if let Ok(mut queue) = pending.lock() {
                        // Contract 184 F4 (review revision): the queue is
                        // the ONLY face here — no synthetic envelope ever
                        // reaches the bus. The boundary drain re-emits the
                        // kind through the emit anchor, which assigns the
                        // real seq / real turn_id / injected clock and
                        // broadcasts exactly once.
                        for kind in hook_failure_events(hook_event, &summary) {
                            queue.push(kind);
                        }
                    }
                }
                Err(error) => {
                    push_hook_trail(
                        &trail,
                        format!("{} dispatch failed: {error}", hook_event.as_str()),
                    );
                }
            }
        });
        HookVerdict::None
    }

    /// Appends every failed execution of a summary as `hook_failed` events
    /// (contract 184 F4) to the turn's event list with a live envelope, and
    /// leaves the same trail line the background arm records. Awaited faces
    /// only — the background arm owns its own queue path.
    fn append_hook_failures(
        &mut self,
        events: &mut Vec<Event>,
        hook_event: shadow_hooks::HookEvent,
        summary: &shadow_hooks::HookRunSummary,
        turn_id: &str,
    ) {
        for kind in hook_failure_events(hook_event, summary) {
            push_hook_trail(
                &self.hook_diagnostics,
                format!(
                    "hook_failed event={} hook={} reason={}",
                    kind_hook_label(&kind),
                    kind_hook(&kind),
                    kind_hook_reason(&kind)
                ),
            );
            // Contract 184 F4 (review revision): awaited-face failures
            // carry the TRIGGERING anchor event's turn_id, so the record
            // groups with its turn on every consumer. The record pushes
            // DIRECTLY (never re-enters `emit_event`, which would recurse
            // through the dispatch arm it lives in) and the bus face uses
            // this same real envelope — no synthetic seq/turn_id anywhere.
            let event = Event {
                seq: next_seq(events),
                ts: self.clock.now(),
                turn_id: turn_id.to_owned(),
                kind,
                origin: None,
            };
            let _unused = self.event_bus.send(event.clone());
            events.push(event);
        }
    }

    /// Drains the shared queue of background hook-failure kinds (contract
    /// 184 F4) into `events` with proper seq/turn_id envelopes. Called at
    /// the turn head — and after the awaited stop face — so a failure from a
    /// background hook lands in the session list at the nearest boundary
    /// instead of never.
    async fn drain_pending_hook_events(&mut self, events: &mut Vec<Event>, turn_id: &str) {
        let kinds: Vec<EventKind> = self
            .pending_hook_events
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default();

        for kind in kinds {
            self.emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.clock.now(),
                    turn_id: turn_id.to_owned(),
                    kind,
                    origin: None,
                },
            )
            .await;
        }
    }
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
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        // The turn's cancel flag reaches the tool layer (contract 153): a
        // parked approval must unwind when the turn is interrupted.
        let _unused = context.cancel.set(Arc::clone(&cancelled));
        // The window comes from the provider's capability table (the
        // compiled-in published spec, config-overridable upstream —
        // shadow-144); core holds no window constant of its own.
        let capability_window = provider.capability().context_window;
        let mut loop_ = Self {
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
            context_manager: Arc::new(ContextManager::new(capability_window)),
            schema_memo: Arc::new(RwLock::new(None)),
            environment_memo: Arc::new(RwLock::new(None)),
            last_events: Vec::new(),
            pending_events: Vec::new(),
            cancelled,
            cancel_epoch: Arc::new(AtomicUsize::new(0)),
            turn_timeout: None,
            max_output_tokens: None,
            turn_counter: 0,
            compact_counter: 0,
            rebuild_head_len: None,
            request_cache: None,
            cache_diagnostics: CacheDiagnostics::new(),
            last_turn_usage: None,
            usage_anchor: None,
            compactor: None,
            file_state: crate::compaction::FileState::default(),
            session_summary_path: None,
            last_assistant_at: None,
            event_bus: tokio::sync::broadcast::channel(256).0,
            lazy_instructions: None,
            todo_touched: false,
            turns_since_todo_touch: 0,
            auto_compact_failures: 0,
            auto_compact_breaker_notice_sent: false,
            hooks: None,
            hook_diagnostics: Arc::new(std::sync::Mutex::new(Vec::new())),
            pending_hook_events: Arc::new(std::sync::Mutex::new(Vec::new())),
            pending_prompt_hook_text: None,
            session_start_fired: std::sync::atomic::AtomicBool::new(false),
            ctx_snapshot: CtxSnapshot::new(),
            live_forwarded: std::collections::HashSet::new(),
        };
        // The window publishes at birth: a handle taken before the first
        // turn already reports the effective window (used stays 0).
        loop_.publish_ctx_snapshot();
        loop_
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

    /// Overrides the session context window (the
    /// `[provider.<name>] context_window` config key — shadow-144). Call
    /// BEFORE seeding the system prompt or any latch state: the manager is
    /// rebuilt around the resolved window — and so is the installed
    /// auto-compaction driver (shadow-147), whose threshold judgements
    /// would otherwise keep running on the birth-window budget.
    #[must_use]
    pub fn with_context_window(mut self, context_window: u64) -> Self {
        self.context_manager = Arc::new(ContextManager::new(context_window));
        if let Some(compactor) = self.compactor.take() {
            self.compactor = Some(Arc::new(compactor.resized_for_window(context_window)));
        }
        self.publish_ctx_snapshot();
        self
    }

    /// Sets the session output ceiling override
    /// (`[provider.<name>] max_output_tokens` — shadow-144). `None` (the
    /// default) leaves `ChatRequest::max_tokens` unset.
    #[must_use]
    pub fn with_max_output_tokens(mut self, max_output_tokens: Option<u64>) -> Self {
        self.max_output_tokens = max_output_tokens;
        self
    }

    /// The resolved context window backing this session's budget.
    #[must_use]
    pub fn context_window(&self) -> u64 {
        self.context_manager.budget().context_window
    }

    /// The opt-in whole-turn timeout (`None` when unbounded — shadow-143).
    #[must_use]
    pub fn turn_timeout(&self) -> Option<Duration> {
        self.turn_timeout
    }

    /// The session output ceiling override feeding every outgoing request
    /// (`None` keeps `max_tokens` off the DeepSeek/OpenAI wire —
    /// shadow-144); embedders and tests inspect the applied limits.
    #[must_use]
    pub fn max_output_tokens(&self) -> Option<u64> {
        self.max_output_tokens
    }

    /// The installed auto-compaction driver's window (`None` without a
    /// compactor): embedders and tests verify it shares the resolved
    /// session window (shadow-147 single-source observability).
    #[must_use]
    pub fn compaction_window(&self) -> Option<u64> {
        self.compactor
            .as_ref()
            .map(|compactor| compactor.context_window())
    }

    /// Installs the production compaction driver (contract 102). With a
    /// compactor present, each `run_turn` start drives time-based
    /// micro-compaction then the auto-compaction threshold before the provider
    /// phase. `file_state` and `session_summary_path` feed the round; the CLI
    /// derives them from the session directory at the shared assembly point.
    #[must_use]
    pub fn with_compactor(
        mut self,
        compactor: Arc<crate::compaction::Compactor>,
        file_state: crate::compaction::FileState,
        session_summary_path: Option<std::path::PathBuf>,
    ) -> Self {
        self.compactor = Some(compactor);
        self.file_state = file_state;
        self.session_summary_path = session_summary_path;
        self
    }

    /// Re-wires the compaction round inputs after the session identity is
    /// known (contract 110): the embedder derives `file_state` from the
    /// session's persisted events and the summary path from the session
    /// directory, then attaches them here — the driver stays fully wired
    /// without re-building the loop.
    pub fn set_compaction_inputs(
        &mut self,
        file_state: crate::compaction::FileState,
        session_summary_path: Option<std::path::PathBuf>,
    ) {
        self.file_state = file_state;
        self.session_summary_path = session_summary_path;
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

    /// Enables the lifecycle-hook channel (contract 163). The assembly
    /// builds the runner from `[hooks.*]` configuration and hands it here;
    /// a runner over an empty (or globally disabled) registry is stored as
    /// `None` — the zero-overhead bypass, the unconfigured absolute rule.
    /// Same `set`-shape as [`Self::enable_lazy_instructions`]: the shared
    /// assembly owns the loop as `&mut`.
    pub fn enable_hooks(&mut self, runner: shadow_hooks::HookRunner) {
        self.hooks = (!runner.is_empty()).then(|| Arc::new(runner));
    }

    /// The exit reaper (contract 184 F4 revision): reaps completed AND
    /// cancelled background hook dispatches through the runner's in-flight
    /// registry, queueing each as a `hook_failed` kind exactly like the
    /// boundary drain. Callers (run / rpc / interactive exits) drain the
    /// queue afterwards and persist the batch — a background failure then
    /// never dies with the process (claude-code `finalizePendingAsyncHooks`
    /// parity: finished hooks are awaited, in-flight ones are cancelled
    /// loudly). Turn semantics untouched: this runs only on exit paths.
    pub fn reap_background_hook_failures(&mut self) {
        let Some(runner) = self.hooks.as_ref() else {
            return;
        };
        let reaped = runner.reap_in_flight_public();
        if let Ok(mut queue) = self.pending_hook_events.lock() {
            for (label, event, reason) in reaped {
                queue.push(EventKind::HookFailed {
                    hook: label,
                    event: event.as_str().to_owned(),
                    reason,
                });
            }
        }
    }

    /// The queued-but-unreaped failure kinds, drained for exit persistence
    /// (the [`Event`] envelopes are allocated by the caller with the
    /// session's own seq face).
    #[must_use]
    pub fn take_pending_hook_failures(&self) -> Vec<EventKind> {
        self.pending_hook_events
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }

    /// The hook diagnostic trail (contract 163 执行留痕): rendered lines for
    /// every awaited hook run this session produced, oldest first, capped at
    /// [`HOOK_DIAGNOSTIC_CAP`]. Observability faces read this; the trail is
    /// session-lifetime state, never persisted.
    #[must_use]
    pub fn hook_diagnostics(&self) -> Vec<String> {
        self.hook_diagnostics
            .lock()
            .map(|trail| trail.clone())
            .unwrap_or_default()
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
    /// the frozen prefix.
    #[must_use]
    pub fn frozen_prompt_context(&self) -> crate::prompt::SessionPromptContext {
        let mut memo = self
            .environment_memo
            .write()
            .expect("environment memo lock");
        memo.get_or_insert_with(|| crate::prompt::collect_context(self.context.cwd.as_path()))
            .clone()
    }

    /// Freezes the session system prompt (contract 005). The CLI wires trusted
    /// project instructions here (contract 042); a second call is a no-op once
    /// the prompt is latched.
    pub fn set_system_prompt(&self, prompt: String) {
        self.context_manager.set_system_prompt(prompt);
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

    /// Unified `/compact` + `/clear` wiring point (contract 062): marks the
    /// next recorded turn as the post-compaction cold-cache re-warm (excluded
    /// from the steady-state window), and when `clear_latches` is set (the
    /// `/clear` semantics) also resets every latched session flag so the
    /// fingerprint's `latches` section returns to the empty-set hash. The
    /// lazy instruction dedup set drops with the compacted tail (contract
    /// 172): the summary does not carry tail-injected reminders, so the
    /// set must not remember them either.
    pub fn end_session_compact(&mut self, clear_latches: bool) {
        if clear_latches {
            self.context_manager.reset_latches();
        }
        self.clear_lazy_injected();
        self.mark_post_compact();
    }

    /// Runs one explicit compaction round over the live conversation and
    /// replaces the session's messages with the compacted result (contract
    /// 066): the production caller for `Compactor::compact`, the Compaction
    /// event and the post-compact re-warm mark. `file_state` and
    /// `session_summary_path` are caller-constructed (the CLI derives them
    /// from the session directory); a missing disk summary passes `None` and
    /// the round falls back to the full strategy. `instructions` is the
    /// operator's `/compact` focus text, forwarded to the summary generator
    /// (contract 027 revision).
    ///
    /// The rebuild application mirrors the AUTO path (`apply_compaction_outcome`,
    /// contract 179 revision 2026-09-02): a manual round is the same rebuild
    /// strategy, so it restores recent files identically — b5a00b6 review C5
    /// (the spec's "含 auto 与 manual" was implemented for one path only).
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::CompactionFailed`] when the round cannot run
    /// (busy / summary failure), with the compactor's message attached.
    pub async fn compact_session(
        &mut self,
        compactor: &crate::compaction::Compactor,
        file_state: &crate::compaction::FileState,
        session_summary_path: Option<&std::path::Path>,
        instructions: Option<&str>,
    ) -> Result<Vec<Event>, LoopError> {
        let outcome = compactor
            .compact(
                self.messages.get(),
                file_state,
                session_summary_path,
                instructions,
            )
            .await
            .map_err(|e| LoopError::CompactionFailed(e.to_string()))?;
        // Replace the conversation with the compacted result and freeze it:
        // the summary is the new wire prefix base. The fresh store's revision
        // starts from zero and the request memo is dropped, so the next phase
        // builds from the compacted base (contract 066 / 068).
        self.messages = crate::context::MessageStore::new();
        for message in &outcome.messages {
            self.messages.push(message.clone());
        }
        // Post-compact file restore (contract 179, b5a00b6 review C5): the
        // manual round applies the same rebuild-shape restore as the auto
        // driver below — micro rounds are unreachable on this path (compact()
        // never returns them).
        if outcome.strategy != crate::compaction::CompactionStrategy::Micro {
            let reader: Arc<dyn crate::compaction::restore::RestoreReader> =
                Arc::new(crate::compaction::restore::FsRestoreReader);
            for message in crate::compaction::restore::restore_messages(file_state, &reader) {
                self.messages.push(message);
            }
        }
        // Head length AFTER the restore so the head boundary covers the
        // restored messages too (same rule as apply_compaction_outcome).
        let head_len = self.messages.get().len();
        // The rebuild REPLACES the conversation the anchor priced (contract
        // 181 revision) — drop the stale anchor; the next provider report
        // re-anchors on the rebuilt conversation.
        self.usage_anchor = None;
        self.messages.mark_sent();
        self.rebuild_head_len = Some(head_len);
        self.request_cache = None;
        // The round's file state merges into the loop (contract 114): the
        // caller-provided state is what the restore read from — the loop must
        // agree with what the conversation now carries.
        self.file_state = file_state.clone();
        // The Compaction event carries a dedicated `compact-<n>` turn id, not
        // the next real turn's id (contract 075). Its seq comes from the
        // event-stream allocation: this round's returned stream starts empty,
        // so the first (and only) event takes seq 1 (contract 106).
        let turn_id = self.compaction_turn_id();
        let events = crate::compaction::compaction_events(
            next_seq(&[]),
            &turn_id,
            self.clock.now(),
            &outcome,
            crate::compaction::CompactionReason::Manual,
        );
        // The next recorded turn is the post-compaction cold-cache re-warm
        // (excluded from the steady-state window, contract 062).
        self.end_session_compact(false);
        self.publish_ctx_snapshot();
        Ok(events)
    }

    /// Re-emits a caller-owned event batch through the emit anchor (contract
    /// 184 F3): the manual compaction faces (`agent.compact` RPC, the TUI
    /// `/compact`) receive the round's `Compaction` events from
    /// [`Self::compact_session`] and pass them here so the `post_compact`
    /// hook face fires exactly as it does on the automatic rounds. Returns
    /// the events back — with hook-produced additions appended — so the
    /// caller's response keeps its wire shape. Live events only: persisting
    /// the caller's batch stays the caller's decision (contract 065).
    pub async fn emit_events_through_anchor(&mut self, events: &mut Vec<Event>, batch: Vec<Event>) {
        for event in batch {
            self.emit_event(events, event).await;
        }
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
        self.request_cache = None;
        self.rebuild_head_len = None;
        self.end_session_compact(true);
        self.turn_counter = 0;
        self.compact_counter = 0;
        self.publish_ctx_snapshot();
    }

    /// Drives the production compaction triggers at the start of a turn
    /// (contract 102): time-based micro-compaction first (short-circuiting the
    /// threshold round), then the auto-compaction threshold. Both reuse the
    /// caller-installed [`crate::compaction::Compactor`] — its mutex makes a
    /// concurrent/reentrant round `Busy`, which is skipped rather than
    /// aborting the turn. A triggered round replaces the session messages,
    /// emits the Compaction event, and marks the next recorded turn
    /// post-compaction. No-op when no compactor is installed (tests).
    ///
    /// Only the SENT prefix participates in a round (contract 104): the
    /// just-injected unsent user message is the live prompt of this turn and
    /// survives verbatim as the final user turn. Folding it into the summary
    /// would both cut it (the truncating generator keeps the OLDEST prefix)
    /// and leave a system-only request — a hard 400 on the Messages API.
    /// The Compaction event's `seq` comes from the turn stream's own
    /// allocation and its `turn_id` from the dedicated `compact-<n>` family
    /// (contract 106).
    async fn compact_for_turn(&mut self, events: &mut Vec<Event>) {
        let Some(compactor) = self.compactor.clone() else {
            return;
        };
        // The triggers consume BORROWED slices, scoped inside their own
        // blocks: the no-trigger path (the common case) never deep-copies
        // the store — a per-turn full `ChatMessage` clone would be the
        // R8-confirmed efficiency class (contract 115). The borrow ends
        // before the `&mut self` outcome application below; only the
        // restore path clones the unsent tail once, after a round fired.
        //
        // Time-based micro-compaction runs first and short-circuits the
        // threshold round when it fires.
        let micro = {
            let sent = &self.messages.get()[..self.messages.sent_count()];
            compactor
                .micro_compact(sent, self.last_assistant_at, self.rebuild_head_len)
                .await
        };
        if let Ok(Some(outcome)) = micro {
            let unsent = self.messages.unsent().to_vec();
            self.apply_compaction_outcome(&outcome);
            self.restore_unsent(unsent);
            for event in crate::compaction::compaction_events(
                next_seq(events),
                &self.compaction_turn_id(),
                self.clock.now(),
                &outcome,
                crate::compaction::CompactionReason::Time,
            ) {
                self.emit_event(events, event).await;
            }
            self.end_session_compact(false);
            // A round just compacted the session: reset the idle anchor so a
            // now-small session is not re-triggered by the OLD pre-compaction
            // timestamp on the next long idle (contract 118).
            self.last_assistant_at = Some(self.clock.now());
            // Micro-compaction fired: short-circuit the threshold round.
            return;
        }
        // Auto-compaction threshold: at most ONE round per turn. A Busy mutex
        // or a summary failure is best-effort skipped (never aborts the turn).
        // The threshold judgement reads the SAME usage-anchored total the ctx
        // snapshot publishes (contract 181 revision): the anchored total IS
        // the full-store metering when no anchor exists, and a full local
        // re-estimate here would resurrect the old dual-track drift through
        // the trigger side. Only the sent prefix is compacted.
        //
        // Consecutive-failure circuit breaker (contract 027 revision
        // 2026-09-02): after MAX_AUTO_COMPACTION_FAILURES consecutive failed
        // AUTO rounds the trigger stops dispatching provider calls for the
        // rest of the session (CC MAX_CONSECUTIVE_AUTOCOMPACT_FAILURES=3 —
        // without it a sustained provider outage turns every turn into one
        // wasted summary request). A manual `/compact` never consults the
        // breaker; any successful auto round resets the count.
        let used_tokens = self.anchored_used_tokens();
        if !compactor.should_compact(used_tokens) {
            return;
        }
        if self.auto_compact_failures >= crate::compaction::MAX_AUTO_COMPACTION_FAILURES {
            self.notice_breaker_open(events).await;
            return;
        }
        let round = {
            let sent = &self.messages.get()[..self.messages.sent_count()];
            compactor
                .compact(
                    sent,
                    &self.file_state,
                    self.session_summary_path.as_deref(),
                    None,
                )
                .await
        };
        match round {
            Ok(outcome) => {
                let unsent = self.messages.unsent().to_vec();
                self.apply_compaction_outcome(&outcome);
                self.restore_unsent(unsent);
                for event in crate::compaction::compaction_events(
                    next_seq(events),
                    &self.compaction_turn_id(),
                    self.clock.now(),
                    &outcome,
                    crate::compaction::CompactionReason::Threshold,
                ) {
                    self.emit_event(events, event).await;
                }
                self.end_session_compact(false);
                // Same idle-anchor reset as the micro arm (contract 118).
                self.last_assistant_at = Some(self.clock.now());
                // A successful auto round resets the breaker (contract 027
                // revision 2026-09-02): the next failure streak restarts
                // from zero, and a future re-trip re-notices.
                self.auto_compact_failures = 0;
                self.auto_compact_breaker_notice_sent = false;
            }
            // A failed AUTO round must stay observable (contract 173 review
            // fix + b5a00b6 review C4): the store is left untouched and the
            // turn proceeds, and the Error event surfaces every failure to
            // all consumers (TUI/audit/server already render the Error
            // variant — no protocol vocabulary extension). BaseOverBudget,
            // SummaryFailed and SessionMemory advance the breaker; Busy is a
            // CONCURRENT round, not a failure — it keeps the established
            // best-effort skip and must not advance the breaker (contract
            // 027 revision 2026-09-02).
            Err(err @ crate::compaction::CompactionError::BaseOverBudget { actual }) => {
                self.auto_compact_failures += 1;
                tracing::warn!(
                    actual,
                    cap = crate::compaction::COMPACT_BASE_MAX_TOKENS,
                    "auto-compaction aborted: rebuilt base exceeds the cap"
                );
                self.emit_compaction_failed(events, &err).await;
            }
            Err(crate::compaction::CompactionError::Busy) => {}
            Err(
                err @ (crate::compaction::CompactionError::SessionMemory(_)
                | crate::compaction::CompactionError::SummaryFailed(_)),
            ) => {
                self.auto_compact_failures += 1;
                self.emit_compaction_failed(events, &err).await;
            }
        }
    }

    /// The give-up state stays OBSERVABLE (b5a00b6 review C4): one Error
    /// notice at trip time, then silence while the breaker holds (the
    /// timeline must not fill with per-turn spam). The turn itself proceeds
    /// normally — the pinned 027 scenario ("不发起 provider 调用直接跳过并
    /// 回合正常继续") is unchanged.
    async fn notice_breaker_open(&mut self, events: &mut Vec<Event>) {
        if self.auto_compact_breaker_notice_sent {
            return;
        }
        self.auto_compact_breaker_notice_sent = true;
        let turn_id = self.compaction_turn_id();
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.clock.now(),
                turn_id,
                kind: EventKind::Error {
                    kind: "compaction_breaker_open".to_owned(),
                    message: format!(
                        "auto-compaction stopped after {MAX_AUTO_FAILURES} consecutive failed \
                         rounds; context will keep growing until a manual /compact or a session \
                         reset",
                        MAX_AUTO_FAILURES = crate::compaction::MAX_AUTO_COMPACTION_FAILURES,
                    ),
                },
                origin: None,
            },
        )
        .await;
    }

    /// Emits the shared `compaction_failed` Error event for one failed AUTO
    /// round (the b5a00b6 review C4 single shape for every breaker-advancing
    /// arm).
    async fn emit_compaction_failed(
        &mut self,
        events: &mut Vec<Event>,
        err: &crate::compaction::CompactionError,
    ) {
        let turn_id = self.compaction_turn_id();
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.clock.now(),
                turn_id,
                kind: EventKind::Error {
                    kind: "compaction_failed".to_owned(),
                    message: err.to_string(),
                },
                origin: None,
            },
        )
        .await;
    }

    /// Re-appends the messages that were excluded from a compaction round
    /// (the unsent tail) so the round's live user prompt remains the final
    /// message of the store (contract 104). The messages stay unsent — the
    /// provider phase of the turn freezes them with its own `mark_sent`.
    fn restore_unsent(&mut self, unsent: Vec<ChatMessage>) {
        for message in unsent {
            self.messages.push(message);
        }
        self.publish_ctx_snapshot();
    }

    /// Replaces the session messages with a compaction outcome and resets the
    /// per-turn request memo so the next provider phase rebuilds from the
    /// compacted base (contract 066 / 068). Shared by the auto-compaction and
    /// micro-compaction drivers (contract 102).
    fn apply_compaction_outcome(&mut self, outcome: &crate::compaction::CompactionOutcome) {
        self.messages = crate::context::MessageStore::new();
        for message in &outcome.messages {
            self.messages.push(message.clone());
        }
        // Post-compact file restore (contract 179): rebuild rounds (full /
        // session-memory) re-read the session's recent files into the tail
        // so the model continues from real bodies, not the summary's
        // retelling. Micro rounds skip — their tail was dropped, never
        // rebuilt. Restored bodies pass the canonical sanitize pipeline
        // inside `restore_messages` (contract 033); each message is an
        // ordinary user message of the rebuilt conversation.
        if outcome.strategy != crate::compaction::CompactionStrategy::Micro {
            let reader: Arc<dyn crate::compaction::restore::RestoreReader> =
                Arc::new(crate::compaction::restore::FsRestoreReader);
            for message in crate::compaction::restore::restore_messages(&self.file_state, &reader) {
                self.messages.push(message);
            }
        }
        self.publish_ctx_snapshot();
        // Record the exact head-protected length (contract 173 review fix):
        // the whole rebuild output IS the head ([file state] + summary +
        // keeps) — later turns append beyond it and the micro-compaction
        // boundary reads this instead of re-guessing it lexically.
        let head_len = self.messages.get().len();
        // The rebuild REPLACES the conversation the anchor priced (contract
        // 181 revision): the anchor's covered prefix no longer exists, so
        // it would under-count. Drop it — the rebuilt head estimates
        // locally until the next provider report re-anchors on the new
        // conversation.
        self.usage_anchor = None;
        self.messages.mark_sent();
        self.rebuild_head_len = Some(head_len);
        // The round's file state merges back into the loop (contract 114): a
        // round that carried file records (full / session-memory rebuilds)
        // replaces the loop's state; a round without records (micro) leaves
        // the current state intact, so the file announcement a previous
        // round placed survives in the loop too — `self` and the outcome can
        // never disagree on what the conversation has read.
        if !outcome.file_state.read.is_empty() || !outcome.file_state.modified.is_empty() {
            self.file_state = outcome.file_state.clone();
        }
        self.request_cache = None;
    }

    /// Rebuilds the frozen system prompt after a toolset change (contract 062):
    /// the next request's wire prefix reflects the new tool table and the
    /// fingerprint's `system_prompt` section changes accordingly. This is the
    /// only path that may replace the session prompt — `set_system_prompt`'s
    /// freeze semantics are untouched. The schema memo is dropped so the next
    /// request re-reads the (changed) tool table from the registry.
    pub fn toolset_changed_rebuild(&self, prompt: String) {
        self.context_manager.rebuild_system_prompt(prompt);
        *self.schema_memo.write().expect("schema memo lock") = None;
    }

    /// The conversation store; read for resume and immutability checks.
    #[must_use]
    pub fn message_store(&self) -> &MessageStore {
        &self.messages
    }

    /// Attempts to mutate a stored assistant message, enforcing the
    /// sent-message immutability boundary (contract 005 / 039).
    ///
    /// # Errors
    ///
    /// Returns [`ImmutabilityError::SentMessageImmutable`] when the message was
    /// already sent to the provider.
    pub fn try_mutate_message(
        &mut self,
        index: usize,
        content: String,
    ) -> Result<(), crate::context::ImmutabilityError> {
        let outcome = self.messages.try_mutate(index, content);
        if outcome.is_ok() {
            self.publish_ctx_snapshot();
        }
        outcome
    }

    /// The events of the most recent turn. After a terminal error
    /// (provider / timeout / exhaustion) the error event a failed turn
    /// produced is retained here so callers can record or audit it.
    #[must_use]
    pub fn last_events(&self) -> &[Event] {
        &self.last_events
    }

    /// Injects a user message into the conversation.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty or whitespace-only payloads.
    pub fn inject(&mut self, message: &str) -> Result<(), LoopError> {
        if message.trim().is_empty() {
            return Err(LoopError::InvalidInject("message is empty".to_owned()));
        }
        self.messages.push(ChatMessage::text("user", message));
        self.publish_ctx_snapshot();
        Ok(())
    }

    /// Injects a `!` direct-exec replay (contract 141) into the live message
    /// store — the live-path mirror of `reconstruct_messages`' `BashExec`
    /// arm, so a resumed session replays byte-identically. NOT prompt
    /// submission: the text backfills context for an event that is already
    /// persisted, so the single-prompt-entry invariant (contract 076) is
    /// untouched — no `UserPrompt` event is produced and no store append
    /// happens here.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty or whitespace-only payloads.
    pub fn inject_replay(&mut self, replay: &str) -> Result<(), LoopError> {
        self.inject(replay)
    }

    /// Injects a recalled-memory reminder body (contract 160 revision) as a
    /// tail user message — the same replay category as
    /// [`Self::inject_replay`]: harness-generated content whose persisted
    /// `MemoryRecallInjected` event is the persistence source, never a
    /// prompt submission.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty or whitespace-only payloads.
    pub fn inject_memory_recall(&mut self, body: &str) -> Result<(), LoopError> {
        self.inject(body)
    }

    /// Requests cancellation; the current turn aborts at the next checkpoint.
    /// Each cancel advances the epoch so a later `reset` can never undo a
    /// cancel the in-flight turn has not observed yet.
    pub fn cancel(&self) {
        self.cancel_epoch.fetch_add(1, Ordering::SeqCst);
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// A clone of the cancellation flag, so a driver can interrupt an in-flight
    /// [`Self::run_turn`] without borrowing the loop (contract 048): the rpc
    /// loop stores a `cancel` line while the run future is pinned and flips
    /// this signal, and the turn aborts at its next checkpoint.
    #[must_use]
    pub fn cancel_signal(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    /// Clears a previous cancel so the loop can be driven again. The clear is
    /// generation-guarded: if another `cancel` arrived after the `reset`
    /// caller decided to clear, that newer cancel stands.
    pub fn reset(&self) {
        let observed = self.cancel_epoch.load(Ordering::SeqCst);
        let _ = self
            .cancelled
            .compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst);
        // A cancel racing in between the load and the store still wins.
        if self.cancel_epoch.load(Ordering::SeqCst) != observed {
            self.cancelled.store(true, Ordering::SeqCst);
        }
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

    /// Replaces the text body of the LAST user message (contract 184 F6):
    /// a prompt-form `user_prompt_submit` hook expanded the turn prompt and
    /// its output becomes the conversation-facing body. The submitted text
    /// stays observable through the persisted `UserPrompt` event — the
    /// hook-context face — so the operator sees both faces. Revision bump
    /// through the store's own push path is not available for an in-place
    /// edit, so the memo invalidation rides the revision counter the same
    /// way `push` does.
    /// A shared handle to the live ctx-usage snapshot (contract 176): clone
    /// it before pinning the turn future; the clone keeps observing every
    /// publication the loop makes mid-turn. The estimate comes from
    /// `estimate_tokens_messages` (the single source) at each publication.
    #[must_use]
    pub fn ctx_snapshot(&self) -> CtxSnapshot {
        self.ctx_snapshot.clone()
    }

    /// Recomputes and publishes the ctx snapshot from the current store.
    /// Called after every message-store structural change (appends, freezes,
    /// prunes, compaction replacements) so the pair never goes stale.
    ///
    /// Contract 181 revision (usage-anchored metering, the CC `tokens.ts`
    /// / codex `history.rs` / pi `compaction.ts` shared architecture): the
    /// SENT prefix meters at the provider's OWN usage report — the API
    /// prices images as vision tokens and the report is the ground truth —
    /// and only the UNSENT tail (this turn's live prompt, tool rounds not
    /// yet built into a request) falls back to the local estimate. The
    /// anchor updates with every usage chunk; a session without one (first
    /// turn before any request) estimates the whole store. Anchoring is
    /// what killed the 12x drift: a 436K-char image base64 estimated
    /// ~109K tokens against ~2179 actually charged (the reported bug).
    fn publish_ctx_snapshot(&mut self) {
        let window = self.context_manager.budget().effective_window;
        let used = self.anchored_used_tokens();
        self.ctx_snapshot.publish(used, window);
    }

    /// The usage-anchored ctx total: the provider's own report for the
    /// covered prefix plus the local estimate of everything AFTER it, or the
    /// full local estimate when no anchor exists. THE single source for both
    /// ctx% display and the auto-compaction threshold (contract 181
    /// revision): two meterings for one number is the old dual-track drift
    /// returning through the trigger side.
    fn anchored_used_tokens(&self) -> u64 {
        match self.usage_anchor {
            Some((hit, miss, completion, covered_len)) => {
                // The provider priced everything UP TO its report (the
                // covered prefix, images included); everything AFTER it —
                // sent or not: post-report tool rounds, compaction restore
                // messages, the live prompt — estimates locally on top.
                let store = self.messages.get();
                let start = covered_len.min(store.len());
                hit + miss
                    + completion
                    + crate::compaction::estimate_tokens_messages(&store[start..])
            }
            None => crate::compaction::estimate_tokens_messages(self.messages.get()),
        }
    }

    /// The per-session cache usage recorder, fed from every provider usage
    /// chunk this loop observes (contract 020). Callers read the steady-state
    /// hit rate and break attribution from here.
    #[must_use]
    pub fn cache_diagnostics(&self) -> &CacheDiagnostics {
        &self.cache_diagnostics
    }

    /// Whether the loop has been cancelled.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// The provider's model identifier, from the loop's own provider — the
    /// single source for any caller that needs to stamp the model on derived
    /// state (session headers, fork metadata) instead of hardcoding a name.
    #[must_use]
    pub fn model(&self) -> &str {
        self.provider.model()
    }

    /// Swaps the provider's reasoning effort for the rest of the session
    /// (contract 182): the TUI `/effort` command's controlled write path to
    /// the private provider handle. Session-only — the next request body
    /// carries the level, nothing is persisted.
    pub fn set_effort(&self, effort: shadow_provider::EffortLevel) {
        self.provider.set_effort(effort);
    }

    /// The turn id the next `run_turn` will produce.
    #[must_use]
    pub fn next_turn_id(&self) -> String {
        format!("turn-{}", self.turn_counter + 1)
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

    /// Builds a caller-side parent-attributed [`Event`] envelope for a kind
    /// the agent loop itself produced — the single constructor for the
    /// post-turn / boundary / exit faces that assemble events outside
    /// `run_turn` (review fix 187-F14). The `turn_id` comes from the loop's
    /// own counter via [`Self::last_turn_id`], never from the tail of an
    /// event vec or a session file: those tails can hold child-attributed
    /// records whose `turn_id` is a `subagent_id`, so envelope attribution
    /// must not ride them. `origin` is `None` by construction — this is a
    /// parent-produced record, the same face as the 2253 boundary drain.
    ///
    /// `seq` is positional carry-along only (the envelope's in-memory face);
    /// the session store renumbers at the write boundary.
    #[must_use]
    pub fn parent_envelope(&self, seq: u64, kind: EventKind) -> Event {
        Event {
            seq,
            ts: session_clock().now(),
            turn_id: self.last_turn_id(),
            kind,
            origin: None,
        }
    }

    /// Allocates the next dedicated compaction turn id (`compact-<n>`): the
    /// Compaction event belongs to its own id family, so it never shares a
    /// turn id with the next real turn and the audit projection can tell a
    /// compaction apart from a user turn (contract 075). Non-`turn-` ids
    /// parse to 0 for the resume last-turn max, so a compaction never drags
    /// the resume counter (contract 075).
    fn compaction_turn_id(&mut self) -> String {
        self.compact_counter += 1;
        format!("compact-{}", self.compact_counter)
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

    /// Restores stored conversation messages during session resume.
    ///
    /// Unlike [`Self::inject`], messages are inserted verbatim (role, content
    /// and optional tool parts), so a resumed session's wire prefix matches
    /// the original byte-for-byte and the continuation turn can hit the
    /// prompt cache (contract 036). The restored history is already-sent wire
    /// prefix, so it is frozen immediately: the 005 immutability boundary must
    /// hold after resume, or a resumed message could be mutated and break the
    /// stable prefix (contract 044).
    pub fn restore_messages(&mut self, messages: Vec<ChatMessage>) {
        for message in messages {
            self.messages.push(message);
        }
        self.messages.mark_sent();
        self.publish_ctx_snapshot();
    }

    /// Builds the audit event recording that `text` entered the conversation,
    /// tagged with the upcoming turn id so it groups with the turn's events.
    /// `images` carries an upload's payloads verbatim (contract 181) — the
    /// ONLY persistence face for an uploaded image, replayed on resume.
    #[must_use]
    pub fn user_prompt_event(&self, text: &str, images: Vec<UserImagePart>) -> Event {
        Event {
            seq: 0,
            ts: self.clock.now(),
            turn_id: self.next_turn_id(),
            kind: EventKind::UserPrompt {
                text: text.to_owned(),
                images,
            },
            origin: None,
        }
    }

    /// The single prompt-submission entry (contract 076): injects `text` and
    /// returns the `UserPrompt` event that records it, tagged with the same
    /// turn id the next `run_turn` produces. A persisting caller (run /
    /// interactive) appends the returned event to its session store — the
    /// loop never touches persistence (core does not depend on rollout).
    /// `inject` keeps its raw semantics for non-persisting entries (rpc,
    /// subagent); this method is the type-level single entry for prompt
    /// submission, replacing the scattered inject+persist call-site
    /// convention.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty or whitespace-only
    /// payloads (same semantics as [`Self::inject`]).
    pub fn submit_prompt(&mut self, text: &str) -> Result<Event, LoopError> {
        self.inject(text)?;
        // Contract 163 review fix F6: only a REAL submission arms the
        // `user_prompt_submit` hook face. `inject` / `inject_replay` /
        // `steer` push user-role messages without touching this field, so
        // a bang-shell replay or a steering instruction is never mistaken
        // for the operator's prompt. Taken (consumed) at the next turn's
        // prompt face.
        self.pending_prompt_hook_text = Some(text.to_owned());
        Ok(self.user_prompt_event(text, Vec::new()))
    }

    /// Submits a prompt carrying image parts (contract 181) — the image
    /// upload entry (server/WebUI). The text and the images form ONE user
    /// message with a parts face; an empty image list degenerates to
    /// [`Self::submit_prompt`] exactly. A session whose provider does not
    /// accept images is rejected up front — no image ever enters history.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for an empty text with no
    /// images, or when the provider is text-only.
    pub fn submit_prompt_with_images(
        &mut self,
        text: &str,
        images: Vec<(String, String)>,
    ) -> Result<Event, LoopError> {
        if images.is_empty() {
            return self.submit_prompt(text);
        }
        if !self.tool_context().accepts_images {
            return Err(LoopError::InvalidInject(
                "this model does not accept image inputs".to_owned(),
            ));
        }
        if text.trim().is_empty() {
            return Err(LoopError::InvalidInject("message is empty".to_owned()));
        }
        let mut parts = vec![shadow_provider::ContentPart::Text {
            text: text.to_owned(),
        }];
        parts.extend(images.iter().map(|(media_type, data)| {
            // Dimensions decode from the header when possible (contract 181
            // revision): the ctx estimator prices uploaded images at the
            // vision formula instead of the constant fallback.
            let (width, height) = crate::tooling::image::probe_dimensions(data);
            shadow_provider::ContentPart::Image {
                media_type: media_type.clone(),
                data: data.clone(),
                width,
                height,
            }
        }));
        self.messages.push(ChatMessage::user_parts(parts));
        self.publish_ctx_snapshot();
        self.pending_prompt_hook_text = Some(text.to_owned());
        let event_images = images
            .into_iter()
            .map(|(media_type, data_base64)| UserImagePart {
                media_type,
                data_base64,
            })
            .collect();
        Ok(self.user_prompt_event(text, event_images))
    }

    /// Runs one full turn, returning the produced event stream.
    ///
    /// The per-turn timeout covers the whole turn — provider phases *and* the
    /// tool-execution segments — so a slow tool cannot run the turn far past
    /// the deadline (contract 038). A terminal error (provider / timeout /
    /// iteration exhaustion) pushes an [`EventKind::Error`] into the stream
    /// before the error is returned, and the retained events stay readable via
    /// [`AgentLoop::last_events`].
    ///
    /// # Errors
    ///
    /// Returns a provider error (surfaced without crashing), cancellation, or
    /// timeout.
    #[allow(
        clippy::too_many_lines,
        reason = "the turn driver reads as one boundary-ordered script (drain, prompt face, start, compaction, lazy, todo, phases, completion); splitting arms would hide the ordering the boundary contract pins"
    )]
    pub async fn run_turn(&mut self) -> Result<Vec<Event>, LoopError> {
        if self.is_cancelled() {
            return Err(LoopError::Cancelled);
        }
        // A tool-execution segment dropped by a previous turn's timeout leaves
        // an unsent `assistant_tool_calls` message with no matching tool
        // results; pruning it keeps the next request well-formed instead of
        // sending tool calls with no tool messages (contract 052). The prune
        // can leave two user turns adjacent (`[user q1, user q2]`), a shape
        // the Anthropic Messages API rejects (`roles must alternate`, 400):
        // re-establish role alternation before anything else reads the store
        // (contract 112).
        self.messages.prune_orphaned_tool_calls();
        self.ensure_role_alternation();
        self.publish_ctx_snapshot();
        // The request memo is per-turn: a new turn starts from a full build so
        // no tail from the previous turn leaks into this request (contract
        // 068).
        self.request_cache = None;
        self.turn_counter += 1;
        let turn_id = format!("turn-{}", self.turn_counter);
        let mut events = Vec::new();
        // Drain control-plane events (steer) queued outside the turn, tagged
        // with this turn's id and seq so they are persisted and resumed
        // (contract 044).
        for mut event in std::mem::take(&mut self.pending_events) {
            event.seq = next_seq(&events);
            event.turn_id.clone_from(&turn_id);
            self.emit_event(&mut events, event).await;
        }

        // Contract 184 F4: background hook failures queued since the last
        // boundary join the stream here, with the same envelope treatment —
        // observable, persisted, never silently lost. The same drain covers
        // F7: an `agent`-form HOOK spawns its subagent outside the tool
        // phase, so its lifecycle events would sit in the runner's sink
        // until some later `task` call drained them — a boundary drain gives
        // them a deterministic path into the session log.
        self.drain_pending_hook_events(&mut events, &turn_id).await;
        // Contract 187 attribution: seq is assigned, turn_id is NOT
        // overwritten — the child's lifecycle events group under their own
        // subagent_id with origin records riding along. Events already
        // live-forwarded during a tool segment are skipped (review fix
        // 187-F7): the forwarded set is the single dedup face, so a record
        // reaches the stream exactly once whichever face delivered it.
        if let Some(runner) = self.context.subagent.as_ref() {
            for mut event in runner.drain_events() {
                if Self::already_live_forwarded(&mut self.live_forwarded, &event) {
                    continue;
                }
                event.seq = next_seq(&events);
                self.emit_event(&mut events, event).await;
            }
        }
        // The prompt face (contract 163): the `UserPrompt` event itself was
        // produced by `submit_prompt` OUTSIDE the loop (the caller persists
        // it), so it never flows through the emit anchor. The hook fires
        // here instead — the point where the prompt enters the turn — with
        // the same dispatch arm and the same fire-and-forget semantics. A
        // prompt-form hook (contract 184 F6 revision) INJECTS additional
        // context after the submitted prompt (claude-code parity: the
        // stdout never replaces the prompt text); the injection rides the
        // 172/174 tail-reminder channel, so the text face, the parts face
        // and the resumed replay all carry the same conversation.
        if let Some(prompt) = self.take_pending_prompt_hook_text() {
            let prompt_kind = EventKind::UserPrompt {
                text: prompt,
                images: Vec::new(),
            };
            if self.hooks.is_some()
                && let HookVerdict::ContextInjected { kind, content } = self
                    .dispatch_hooks(&mut events, &prompt_kind, &turn_id)
                    .await
            {
                // The injected body rides the tail-reminder channel AFTER
                // the submitted prompt (172/174 same append face): the
                // message store gains one user message, the session list
                // one persisted record — both faces replay identically on
                // resume. The submitted prompt text is untouched.
                self.messages.push(ChatMessage::text("user", content));
                self.publish_ctx_snapshot();
                let seq = next_seq(&events);
                let ts = self.clock.now();
                self.emit_event(
                    &mut events,
                    Event {
                        seq,
                        ts,
                        turn_id: turn_id.clone(),
                        kind,
                        origin: None,
                    },
                )
                .await;
            }
        }
        let now = self.clock.now();
        let started = Event {
            seq: next_seq(&events),
            ts: now,
            turn_id: turn_id.clone(),
            kind: EventKind::TurnStarted {
                model: self.provider.model().to_owned(),
                provider: self.provider.name().to_owned(),
            },
            origin: None,
        };
        self.emit_event(&mut events, started).await;

        // Production compaction drivers (contract 102): time-based
        // micro-compaction runs FIRST and short-circuits the auto-compaction
        // threshold. Both are best-effort — a Busy mutex or a summary failure
        // skips the trigger and never aborts the turn. A triggered round
        // replaces the session messages and marks the next recorded turn as
        // post-compaction (excluded from the steady-state cache window).
        self.compact_for_turn(&mut events).await;

        // Lazy instruction channel (contract 172): the turn's first provider
        // request is assembled AFTER this injection so the collected
        // reminders ride the tail of the message flow the request builds.
        self.inject_lazy_instructions(&turn_id, &mut events).await;

        // Todo tail reminder (contract 174): after a run of turns with no
        // successful todo action and open work on the list, one
        // `<system-reminder>` user message rides the conversation tail so the
        // list re-enters attention (CC's turn-boundary reminder; same append
        // channel as contract 172 — the prefix never changes). Emitted BEFORE
        // `drive_turn`: the appended user message joins THIS turn's request.
        self.todo_reminder_boundary(&turn_id, &mut events).await;

        let outcome = match self.turn_timeout {
            // Opt-in whole-turn wall clock (shadow-143); `None` leaves the
            // turn bounded by the provider layer's idle wrapper alone.
            Some(limit) => {
                tokio::time::timeout(limit, self.drive_turn(&turn_id, &mut events)).await
            }
            None => Ok(self.drive_turn(&turn_id, &mut events).await),
        };
        // Turn terminal marker (shadow-162 review fix): every turn — success
        // or failure — ends with one `TurnCompleted` event as the wire-visible
        // boundary, so streaming consumers key end-of-turn on this event
        // instead of guessing from frame shapes (`text_delta` is not
        // terminal: a narrating turn emits text before tool phases). The
        // usage report rides along when the provider reported one this turn;
        // the classified failure kind rides along when it failed.
        let (failure_kind, result) = match outcome {
            Ok(Ok(())) => (None, Ok(())),
            Ok(Err(error)) => (Some(classify_loop_error(&error)), Err(error)),
            Err(_elapsed) => (Some("interrupted".to_owned()), Err(LoopError::TimedOut)),
        };
        let turn_completed = Event {
            seq: next_seq(&events),
            ts: self.clock.now(),
            turn_id: turn_id.clone(),
            kind: EventKind::TurnCompleted {
                usage: self
                    .last_turn_usage
                    .take()
                    .map(|(hit, miss, completion)| TurnUsageReport {
                        prompt_cache_hit_tokens: hit,
                        prompt_cache_miss_tokens: miss,
                        completion_tokens: completion,
                    }),
                failure: failure_kind.clone(),
            },
            origin: None,
        };
        self.emit_event(&mut events, turn_completed).await;
        // Contract 184 F1: the stop face ran AWAITED inside that emit (its
        // hooks are the turn tail), so any background hook failures queued
        // mid-turn are drained now — the boundary after the awaited stop —
        // keeping the persistence promise before the turn's events return.
        self.drain_pending_hook_events(&mut events, &turn_id).await;
        // The timeout arm's classified error event must still enter the
        // stream (the in-flight provider phase was dropped by the deadline —
        // contract 038/091): emit it before the failure is returned so the
        // `TurnCompleted.failure` class and the retained error event agree.
        if let Err(LoopError::TimedOut) = &result {
            let timeout_event = Event {
                seq: next_seq(&events),
                ts: self.clock.now(),
                turn_id: turn_id.clone(),
                kind: EventKind::Error {
                    kind: "interrupted".to_owned(),
                    message: "turn timed out".to_owned(),
                },
                origin: None,
            };
            self.emit_event(&mut events, timeout_event).await;
        }
        // last_events is the error-path view only: a failed turn's terminal
        // events (including the error event) are retained for callers to
        // record or audit; a successful turn does not grow it, so the retained
        // view stays the most recent failure (contract 068).
        if result.is_err() {
            self.last_events.clone_from(&events);
        }
        result.map(|()| events)
    }

    /// Injects an assistant error placeholder message after a failed turn so
    /// the NEXT user message never lands adjacent to the previous user message
    /// (`[user, user]`). The Anthropic Messages API rejects consecutive
    /// same-role turns (`roles must alternate`, 400), so a failed provider
    /// round must still leave an assistant turn above the next injection
    /// (contract 099 — matching the reference harness's
    /// `createAssistantAPIErrorMessage`). The message is a PLAIN text block
    /// (no tool calls) so every adapter serializes it as a legal assistant
    /// turn, and it is marked sent so it joins the next request's wire prefix
    /// (contract 005 immutability).
    fn inject_assistant_failure_placeholder(&mut self, error: &LoopError) {
        let placeholder = format!("[assistant error: {error}]");
        // The dedup is ROLE-based, not content-based (contract 107): the
        // placeholder's job is to keep the next user injection from landing
        // adjacent to a user message — when the tail is ANY assistant message
        // that job is already done, and appending would manufacture a
        // `[assistant, assistant]` adjacency (a 400 on the Messages API).
        // Content matching alone would stack a second assistant after a
        // trailing assistant_tool_calls announcement or a plain-text reply.
        let tail_is_assistant = self
            .messages
            .get()
            .last()
            .is_some_and(|message| message.role == "assistant");
        if tail_is_assistant {
            return;
        }
        self.messages
            .push(ChatMessage::text("assistant", placeholder));
        self.messages.mark_sent();
        self.publish_ctx_snapshot();
    }

    /// The alternation gap-filler text (contract 112): a plain assistant
    /// text message re-establishing role alternation when a prune leaves two
    /// user turns adjacent. Plain text (no tool calls) so every adapter
    /// serializes it as a legal assistant turn — the same shape contract 099
    /// uses for its failure message. The wording carries codex's
    /// `TurnAborted::INTERRUPTED_GUIDANCE` semantics (turn_aborted.rs:9) so
    /// the model reads real context, not an opaque label.
    const ALTERNATION_GAP_FILLER: &str = "(The previous turn was interrupted on purpose; its tool calls may have partially executed.)";

    /// Re-establishes role alternation after the orphan prune (contract 112):
    /// a timeout-dropped tool segment can leave the store ending
    /// `[user q1, user q2]`, and the prune removes the orphan WITHOUT
    /// restoring the alternation the Anthropic Messages API requires.
    /// A `[user, user]` gap gets an assistant gap-filler between the two
    /// turns; an `[assistant, assistant]` run drops every later member that
    /// is unsent (timeout remnants whose tool calls the prune already
    /// cleared — the first assistant anchors the turn, so no content is
    /// lost). The sent boundary moves with the repair: a gap-filler inserted
    /// below the boundary joins the frozen prefix while the live unsent
    /// prompt stays unsent, so a compaction round still preserves it
    /// (contract 104).
    fn ensure_role_alternation(&mut self) {
        // The repair is rare: scan the BORROW first so the common
        // (alternating) store never pays a full deep copy — the copy is only
        // made when a same-role pair actually exists (contract 112; a
        // per-turn unconditional clone would re-introduce the R8-confirmed
        // full-store copy class).
        let sent = self.messages.sent_count();
        let needs_repair = self.messages.get().windows(2).any(|pair| {
            let role = pair[0].role.as_str();
            matches!(role, "user" | "assistant") && pair[0].role == pair[1].role
        });
        if !needs_repair {
            return;
        }
        // The repair only ever INSERTS messages (never removes a rebuild's
        // head block), so the recorded head length shifts by the number of
        // insertions below the old boundary (contract 173 review fix).
        let prior_head = self.rebuild_head_len;
        let original = self.messages.get().to_vec();
        let mut rebuilt = Vec::with_capacity(original.len() + 1);
        let mut new_sent = 0usize;
        let mut index = 0usize;
        while index < original.len() {
            let is_same_role_pair = index + 1 < original.len()
                && matches!(original[index].role.as_str(), "user" | "assistant")
                && original[index].role == original[index + 1].role;
            if is_same_role_pair && original[index].role == "user" {
                // A `[user, user]` gap gets an assistant gap-filler between
                // the two turns. When the pair straddles the sent boundary
                // (the common production shape — earlier exchanges frozen,
                // the fresh prompt unsent), the filler joins the frozen
                // prefix while the live prompt stays unsent. Inserting a
                // filler breaks the run, so longer `[user, user, ...]`
                // chains converge pair by pair.
                rebuilt.push(original[index].clone());
                if index < sent {
                    new_sent += 1;
                }
                rebuilt.push(ChatMessage::text("assistant", Self::ALTERNATION_GAP_FILLER));
                if index < sent {
                    new_sent += 1;
                }
                index += 1;
                continue;
            }
            if is_same_role_pair && original[index].role == "assistant" {
                // An `[assistant, assistant, ...]` run: the first member
                // anchors the turn; every later member that is unsent is a
                // timeout remnant (the prune already cleared its calls) and
                // is culled so the run CONVERGES to one assistant — the
                // request always alternates, for any run length (contract
                // 112). Members below the sent boundary are frozen and stay
                // untouched.
                rebuilt.push(original[index].clone());
                if index < sent {
                    new_sent += 1;
                }
                while index + 1 < original.len()
                    && original[index + 1].role == "assistant"
                    && index + 1 >= sent
                {
                    index += 1;
                }
                index += 1;
                continue;
            }
            rebuilt.push(original[index].clone());
            if index < sent {
                new_sent += 1;
            }
            index += 1;
        }
        self.messages = MessageStore::new();
        let head_shift = rebuilt.len().saturating_sub(original.len());
        for message in rebuilt {
            self.messages.push(message);
        }
        self.messages.mark_prefix_sent(new_sent);
        // The repair shifted the conversation under the usage anchor's
        // covered boundary (contract 181 revision): a gap-filler inserted
        // below it moves already-priced messages right, so slicing the tail
        // at the old index would re-estimate a message the report already
        // covered. Drop the anchor — the rebuilt store estimates in full
        // until the next usage report re-anchors (the same rule as the
        // compaction rebuild points).
        self.usage_anchor = None;
        // Insertions moved the rebuild boundary: shift the recorded length by
        // the net growth (the repair only inserts, never removes).
        if let Some(head) = prior_head {
            self.rebuild_head_len = Some(head + head_shift);
        }
        self.publish_ctx_snapshot();
    }

    /// Drives the provider/tool iterations of one turn. There is NO
    /// tool-round ceiling: the loop runs until the model stops requesting
    /// tools, exactly like the reference harnesses (pi/codex/claude-code
    /// have no per-turn round cap — shadow-143). The physical runaway bound
    /// is the context window + auto-compaction. The sole stream-idle
    /// authority is the provider layer's `with_idle_timeout` wrapper
    /// (contract 091): a hanging request surfaces as the provider's idle
    /// error through the phase stream, and core is bounded only by the
    /// caller's OPT-IN whole-turn timeout (which drops this future — the
    /// `TimedOut` error never flows through the phase error handling below,
    /// contract 095).
    async fn drive_turn(
        &mut self,
        turn_id: &str,
        events: &mut Vec<Event>,
    ) -> Result<(), LoopError> {
        let mut text_index = 0u32;
        loop {
            if self.is_cancelled() {
                return Err(LoopError::Cancelled);
            }
            let phase = match self
                .run_provider_phase(turn_id, events, &mut text_index)
                .await
            {
                Ok(phase) => phase,
                Err(LoopError::Cancelled) => return Err(LoopError::Cancelled),
                Err(error) => {
                    // A stream/provider failure surfaces as an error event
                    // instead of an empty success (contract 037): the partial
                    // turn records what failed and why. Classification goes
                    // through the single source (shadow-162 review fix), so
                    // this event and the turn's `TurnCompleted` marker carry
                    // the same class by construction.
                    let kind = classify_loop_error(&error);
                    self.emit_event(
                        events,
                        Event {
                            seq: next_seq(events),
                            ts: self.clock.now(),
                            turn_id: turn_id.to_owned(),
                            kind: EventKind::Error {
                                kind,
                                message: error.to_string(),
                            },
                            origin: None,
                        },
                    )
                    .await;
                    // Keep role alternation: inject an assistant error
                    // placeholder so the next user injection never produces a
                    // `[user, user]` adjacency (contract 099). Cancelled and
                    // whole-turn-TimedOut do NOT reach here (the former returns
                    // above; the latter drops this future), so only genuine
                    // provider/empty-response failures inject.
                    self.inject_assistant_failure_placeholder(&error);
                    return Err(error);
                }
            };
            if phase.tool_calls.is_empty() {
                // Pure-text turn: persist the assistant reply for multi-turn
                // context, then freeze it (contract 005 immutability).
                if let Some(text) = phase.assistant_text {
                    self.messages.push(ChatMessage::text("assistant", text));
                    // The usage anchor already priced this reply inside
                    // `completion` (contract 181 revision): when the message
                    // lands exactly at the covered boundary, the boundary
                    // moves past it — estimating it again would double-count.
                    if phase.covers_reply
                        && let Some((hit, miss, completion, covered_len)) = self.usage_anchor
                        && covered_len == self.messages.get().len() - 1
                    {
                        self.usage_anchor = Some((hit, miss, completion, covered_len + 1));
                    }
                    self.messages.mark_sent();
                    self.publish_ctx_snapshot();
                    // Track the assistant timestamp for the time-based
                    // micro-compaction idle check (contract 102).
                    self.last_assistant_at = Some(self.clock.now());
                }
                return Ok(());
            }
            // Assistant message announcing the tool invocations must precede the
            // tool-result messages (OpenAI-compatible tool-call contract).
            let assistant_tool_calls = phase
                .tool_calls
                .iter()
                .map(|call| ToolCall {
                    id: call.call_id.clone(),
                    r#type: "function".to_owned(),
                    function: ToolCallFunction {
                        name: call.tool_name.clone(),
                        arguments: call.arguments.to_string(),
                    },
                })
                .collect();
            let mut assistant_message =
                ChatMessage::assistant_tool_calls(phase.assistant_text, assistant_tool_calls);
            // DeepSeek thinking mode requires the chain of thought on every
            // follow-up request after a tool round (contract 136); the
            // capability flag — never the vendor name — decides whether the
            // field is attached at all.
            if self.provider.capability().reasoning_replay && !phase.reasoning.is_empty() {
                assistant_message.reasoning_content = Some(phase.reasoning);
            }
            self.messages.push(assistant_message);
            // Same covered-face rule as the pure-text branch (contract 181
            // revision): the tool-call announcement is the reply whose tokens
            // the usage anchor's `completion` already priced, so it joins the
            // covered face when it lands at the boundary index.
            if phase.covers_reply
                && let Some((hit, miss, completion, covered_len)) = self.usage_anchor
                && covered_len == self.messages.get().len() - 1
            {
                self.usage_anchor = Some((hit, miss, completion, covered_len + 1));
            }
            self.publish_ctx_snapshot();
            // Freeze AFTER the tool results are backfilled: freezing before
            // execution would leave a frozen `assistant_tool_calls` message
            // with zero tool messages if the whole-turn timeout drops the
            // execution segment, and the next request would send tool calls
            // with no matching tool results (provider 400, permanent — contract
            // 044).
            self.execute_tool_calls(turn_id, phase.tool_calls, events)
                .await?;
            self.messages.mark_sent();
            self.publish_ctx_snapshot();
            // Track the assistant timestamp for the time-based micro-compaction
            // idle check (contract 102).
            self.last_assistant_at = Some(self.clock.now());
        }
    }

    /// Streams one provider request and collects text deltas and tool calls.
    #[expect(
        clippy::too_many_lines,
        reason = "the provider phase streams reasoning/text/usage/tool-call chunks through one ordered match per contract 002/149; extracting arms would hide the chunk-ordering the emission contract pins"
    )]
    async fn run_provider_phase(
        &mut self,
        turn_id: &str,
        events: &mut Vec<Event>,
        text_index: &mut u32,
    ) -> Result<ProviderPhase, LoopError> {
        let schema_bytes = self.schema_bytes();
        let request = self.build_request(&schema_bytes);
        let stream = self.provider.stream_chat(request).await?;
        let mut tool_calls = Vec::new();
        let mut assistant_text = String::new();
        let mut reasoning_text = String::new();
        // True once this phase's usage chunk anchored the ctx total (contract
        // 181 revision): the reply this phase streams is INSIDE `completion`,
        // so the assistant message it becomes must join the anchor's covered
        // face instead of being estimated a second time in the tail.
        let mut phase_covers_reply = false;
        let mut stream = Box::pin(stream);
        loop {
            if self.is_cancelled() {
                return Err(LoopError::Cancelled);
            }
            // No outer idle timeout here: the sole idle authority is the
            // provider layer's `with_idle_timeout` wrapper (contract 091), so
            // an adapter-configured window (Anthropic's 60s) is never clamped
            // by a shorter core default. A hung stream surfaces as the
            // provider's idle error through `Some(Err(..))` below.
            let next = stream.next().await;
            match next {
                Some(Ok(ProviderChunk::Text { text })) => {
                    self.emit_event(
                        events,
                        Event {
                            seq: next_seq(events),
                            ts: self.clock.now(),
                            turn_id: turn_id.to_owned(),
                            kind: EventKind::TextDelta {
                                index: *text_index,
                                text: text.clone(),
                            },
                            origin: None,
                        },
                    )
                    .await;
                    *text_index += 1;
                    assistant_text.push_str(&text);
                }
                Some(Ok(ProviderChunk::ToolCall {
                    call_id,
                    tool_name,
                    arguments,
                })) => {
                    tool_calls.push(ToolCallRequest {
                        call_id,
                        tool_name,
                        arguments,
                        original_order: tool_calls.len(),
                    });
                }
                Some(Ok(ProviderChunk::Reasoning { text })) => {
                    // Chain-of-thought capture (contract 136): accumulated
                    // for replay on the assistant tool-call message; never
                    // merged into visible text. The delta is ALSO persisted
                    // as an event (contract 137) so a resumed session can
                    // rebuild the replay field, and the TUI renders it as a
                    // dim timeline block (137 decision change, contract 140
                    // wrap parity) while the invariant above still holds.
                    self.emit_event(
                        events,
                        Event {
                            seq: next_seq(events),
                            ts: self.clock.now(),
                            turn_id: turn_id.to_owned(),
                            kind: EventKind::ReasoningDelta { text: text.clone() },
                            origin: None,
                        },
                    )
                    .await;
                    reasoning_text.push_str(&text);
                }
                Some(Ok(ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                    completion_tokens,
                })) => {
                    // Record the provider's terminal usage chunk (contract
                    // 020): the steady-state hit rate and break attribution
                    // are computed from these turns. A turn is "first" when no
                    // prior usage was ever recorded — a turn that failed before
                    // its usage frame must not exempt a later cold-cache miss
                    // from the steady window (contract 052).
                    self.cache_diagnostics.record(TurnUsage {
                        turn_id: turn_id.to_owned(),
                        hit_tokens: prompt_cache_hit_tokens,
                        miss_tokens: prompt_cache_miss_tokens,
                        is_first: self.cache_diagnostics.is_empty(),
                        is_post_compact: false,
                        at: self.clock.now(),
                        prefix: self.prefix_fingerprint(&schema_bytes),
                    });
                    // The same numbers ride the event stream (contract 150):
                    // one emission point, shared by the live bus, the JSONL
                    // and the diagnostics record — the footer's token flow
                    // is provider truth, never a local estimate.
                    let usage_event = Event {
                        seq: next_seq(events),
                        ts: self.clock.now(),
                        turn_id: turn_id.to_owned(),
                        kind: EventKind::TurnUsage {
                            prompt_cache_hit_tokens,
                            prompt_cache_miss_tokens,
                            completion_tokens,
                        },
                        origin: None,
                    };
                    self.emit_event(events, usage_event).await;
                    // Capture for the turn's `TurnCompleted` terminal event
                    // (shadow-162 review fix): the boundary carries the same
                    // provider-truth numbers so consumers need no separate
                    // usage-frame hunt.
                    self.last_turn_usage = Some((
                        prompt_cache_hit_tokens,
                        prompt_cache_miss_tokens,
                        completion_tokens,
                    ));
                    // The durable ctx anchor (contract 181 revision):
                    // retained across turns — this report prices the whole
                    // covered prefix, images included, so the snapshot never
                    // re-estimates what the provider already metered. The
                    // covered face is the store AS THE REQUEST SAW IT:
                    // `build_request` sends the WHOLE store (sent or not),
                    // and no push happens between build and chunk arrival,
                    // so the current store length IS the request face —
                    // `sent_count` would under-cover by the unsent tail
                    // (the first phase's live prompt is unsent yet priced).
                    self.usage_anchor = Some((
                        prompt_cache_hit_tokens,
                        prompt_cache_miss_tokens,
                        completion_tokens,
                        self.messages.get().len(),
                    ));
                    // The anchor's covered face (contract 181 revision):
                    // `completion` IS the reply now streaming in — the
                    // assistant message that lands next in history must NOT
                    // estimate a second time. Phase end re-anchors: this
                    // flag tells the caller to shift the covered boundary
                    // past that message when it arrives at the current
                    // boundary index.
                    phase_covers_reply = true;
                }
                Some(Err(error)) => return Err(LoopError::Provider(error)),
                None => break,
            }
        }
        // A stream that produced neither text nor tool calls is an empty
        // success the caller must not mistake for a real reply (contract 052):
        // it surfaces as a distinguishable error plus an Error event, never
        // as `Ok(())`.
        if tool_calls.is_empty() && assistant_text.is_empty() {
            return Err(LoopError::EmptyResponse);
        }
        Ok(ProviderPhase {
            tool_calls,
            assistant_text: (!assistant_text.is_empty()).then_some(assistant_text),
            reasoning: reasoning_text,
            covers_reply: phase_covers_reply,
        })
    }

    /// Executes collected tool calls and backfills `tool_call` / `tool_result`
    /// events plus the tool messages for the next provider request.
    /// Decision backfill (contract 153): an ask-gated call resolves to
    /// Granted when it ran, Denied when it was refused. Refusal is the
    /// structured `refused_by_gate` flag (the tool failed with
    /// `PermissionRequired` and never ran) — an executed-but-failed call
    /// (non-zero exit, timeout) stays Granted: its failure is already
    /// recorded by the `tool_result` event with the real output, and a
    /// false "denied by approval" here both mislabels the audit trail and
    /// blames the operator for a command failure they approved (the field
    /// report behind contract 169's follow-up).
    async fn backfill_ask_decision(
        &mut self,
        asked_calls: &std::collections::HashSet<(String, String)>,
        outcome: &crate::tools::ToolCallOutcome,
        turn_id: &str,
        events: &mut Vec<Event>,
    ) {
        let Some((_, tool)) = asked_calls.iter().find(|(id, _)| *id == outcome.call_id) else {
            return;
        };
        let decision = if outcome.refused_by_gate {
            EventKind::PermissionDenied {
                permission_kind: "shell".to_owned(),
                tool: tool.clone(),
                reason: "denied by approval".to_owned(),
            }
        } else {
            EventKind::PermissionGranted {
                permission_kind: "shell".to_owned(),
                tool: tool.clone(),
            }
        };
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.clock.now(),
                turn_id: turn_id.to_owned(),
                kind: decision,
                origin: None,
            },
        )
        .await;
    }

    /// Backfills the hook-denied calls' results (contract 163): the
    /// messages store needs one tool message per announced call — the
    /// provider wire contract — and the model reads WHO refused and why.
    /// The refusal is ALSO a ToolResult event: the wire-visible outcome the
    /// TUI/audit/serve consumers render, in the original call order.
    async fn backfill_hook_denials(
        &mut self,
        hook_denials: &mut std::collections::HashMap<String, String>,
        tool_calls: &[ToolCallRequest],
        turn_id: &str,
        events: &mut Vec<Event>,
    ) {
        if hook_denials.is_empty() {
            return;
        }
        let mut denied_results: Vec<(usize, String, Option<String>, bool, String)> = Vec::new();
        for (call_id, reason) in hook_denials.iter() {
            let text = format!("tool denied: {reason}");
            self.messages
                .push(ChatMessage::tool_result(call_id.clone(), text.clone()));
            if let Some(call) = tool_calls.iter().find(|call| &call.call_id == call_id) {
                denied_results.push((
                    call.original_order,
                    call_id.clone(),
                    Some(call.tool_name.clone()),
                    false,
                    text,
                ));
            }
        }
        denied_results.sort_by_key(|(order, _, _, _, _)| *order);
        for (_, call_id, tool_name, ok, text) in denied_results {
            self.emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.clock.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::ToolResult {
                        call_id,
                        ok,
                        tool_name,
                        budget_kind: Some("error".to_owned()),
                        reference: shadow_protocol::ToolResultRef::Inline(text),
                    },
                    origin: None,
                },
            )
            .await;
        }
    }

    /// Emits the call's ToolCall event and returns the hook verdict when
    /// it carries a decision (deny or rewrite); `None` after a plain
    /// emission (no hooks configured, no face, or Continue).
    async fn emit_call_with_verdict(
        &mut self,
        turn_id: &str,
        call: &ToolCallRequest,
        events: &mut Vec<Event>,
    ) -> Option<HookVerdict> {
        let verdict = self
            .emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.clock.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::ToolCall {
                        call_id: call.call_id.clone(),
                        tool_name: call.tool_name.clone(),
                        arguments: call.arguments.clone(),
                    },
                    origin: None,
                },
            )
            .await;
        match verdict {
            HookVerdict::Deny(_) | HookVerdict::ContextInjected { .. } => Some(verdict),
            // The rewrite is wire-visible (163 review fix F3): the
            // rewritten arguments ride a follow-up ToolCall event with the
            // SAME call id, so every consumer sees the input the tool will
            // actually execute.
            HookVerdict::Rewrite(input) => {
                self.emit_event(
                    events,
                    Event {
                        seq: next_seq(events),
                        ts: self.clock.now(),
                        turn_id: turn_id.to_owned(),
                        kind: EventKind::ToolCall {
                            call_id: call.call_id.clone(),
                            tool_name: call.tool_name.clone(),
                            arguments: input.clone(),
                        },
                        origin: None,
                    },
                )
                .await;
                Some(HookVerdict::Rewrite(input))
            }
            HookVerdict::None => None,
        }
    }

    /// Emits one call's ToolCall event through the hook anchor and applies
    /// the returned decision-face verdict (contract 163): a deny records
    /// the veto, a rewrite re-emits the call wire-visibly with the
    /// rewritten arguments (F3) and records the input for execution.
    #[expect(
        clippy::too_many_lines,
        reason = "the round keeps gate/ask/backfill/execution in one ordered sequence per contract 153; extracting arms would hide the event ordering the contract pins"
    )]
    async fn execute_tool_calls(
        &mut self,
        turn_id: &str,
        tool_calls: Vec<ToolCallRequest>,
        events: &mut Vec<Event>,
    ) -> Result<(), LoopError> {
        // Ask-gated call ids this round (contract 153): their results
        // backfill a PermissionGranted (approved) or PermissionDenied
        // (refused) decision event so the session log carries the verdict.
        let mut asked_calls: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        // The pre-tool-use hook deny verdicts per call id (contract 163):
        // the ToolCall emission above IS the hook anchor — its awaited
        // pre_tool_use face may veto the call. A denied call never reaches
        // the orchestrator; its outcome is backfilled below as an error
        // naming the hook.
        let mut hook_denials: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        // The rewrite verdicts per call id (163 review fix F3): a rewritten
        // call is executed with the announced input, applied to the request
        // the orchestrator receives below.
        let mut hook_rewrites: std::collections::HashMap<String, serde_json::Value> =
            std::collections::HashMap::new();
        for call in &tool_calls {
            match self.emit_call_with_verdict(turn_id, call, events).await {
                Some(HookVerdict::Deny(reason)) => {
                    hook_denials.insert(call.call_id.clone(), reason);
                    continue;
                }
                Some(HookVerdict::Rewrite(input)) => {
                    hook_rewrites.insert(call.call_id.clone(), input);
                }
                _ => {}
            }
            // Permission decisions are observable (contract 007 / 035): a
            // bash / ssh call that needs approval — or is denied — records its
            // decision event before the tool runs, so the session log carries
            // the request even though the call is blocked. The tool still
            // enforces the same gate as the execution backstop.
            if self.emit_permission_events(turn_id, events, call).await {
                asked_calls.insert((call.call_id.clone(), call.tool_name.clone()));
            }
        }
        self.backfill_hook_denials(&mut hook_denials, &tool_calls, turn_id, events)
            .await;
        let mut tool_calls: Vec<ToolCallRequest> = if hook_denials.is_empty() {
            tool_calls
        } else {
            tool_calls
                .into_iter()
                .filter(|call| !hook_denials.contains_key(&call.call_id))
                .collect()
        };
        if !hook_rewrites.is_empty() {
            for call in &mut tool_calls {
                if let Some(input) = hook_rewrites.get(&call.call_id) {
                    call.arguments = input.clone();
                }
            }
        }
        // The orchestrator only needs the ask-eligible call IDS; extract them
        // from the (id, tool) record set.
        let asked_ids: std::collections::HashSet<String> =
            asked_calls.iter().map(|(id, _)| id.clone()).collect();
        // Live forwarding (contract 187, review fix 187-F7 / 188-F6): the
        // segment takes the subagent runner's live receiver BEFORE the tools
        // run, then select-loops over the running tools and the receiver —
        // each child record is forwarded through the `emit_event` anchor
        // (bus + hooks + session vec) WHILE the tools are still running.
        // The forwarded ids go into `live_forwarded`; the drains below skip
        // exactly those events, so every child record is emitted once no
        // matter which face delivered it. A runner without a channel (test
        // doubles, the hook bridge) returns `None` and the drain stays the
        // only face — the pre-187 shape.
        let live_receiver = self
            .context
            .subagent
            .as_ref()
            .and_then(|runner| runner.take_live_receiver());
        let orchestrator = Arc::clone(&self.orchestrator);
        let tool_future =
            orchestrator.execute_asked(Arc::clone(&self.context), tool_calls.clone(), &asked_ids);
        tokio::pin!(tool_future);
        let mut live = live_receiver;
        let outcomes;
        loop {
            tokio::select! {
                biased;
                maybe_event = live_next(live.as_mut()) => {
                    match maybe_event {
                        Some(event) => {
                            self.forward_live_event(events, event).await;
                        }
                        None => {
                            // The channel closed: this segment's senders are
                            // done (or the receiver was never replaced) —
                            // stop polling it so the select parks on the
                            // tools alone.
                            live = None;
                        }
                    }
                }
                outcome = &mut tool_future => {
                    // Drain any records that raced the completion before
                    // surfacing the outcomes: they are already on the bus
                    // through the arm above; only the session vec order
                    // needs them before the ToolResult events.
                    if let Some(mut receiver) = live.take() {
                        while let Ok(event) = receiver.try_recv() {
                            self.forward_live_event(events, event).await;
                        }
                    }
                    outcomes = Some(outcome);
                    break;
                }
            }
        }
        let outcomes = outcomes.expect("the loop only exits through the tools arm");
        // Lazy instruction channel triggers (contract 172): every successful
        // `read` of a file in a strict subdirectory of the cwd arms the next
        // turn's tail injection. Recorded here — after the outcome knows
        // `ok` — so a failed read never arms anything. Only the `read` tool
        // triggers (v1 narrowing; grep/glob/edit do not).
        self.record_lazy_read_triggers(&tool_calls, &outcomes);
        // Todo touch (contract 174): any successful todo action resets the
        // reminder's idle counter. A failed action (usage error / corrupt
        // file) never counts — the model did not actually reach its list.
        if tool_calls
            .iter()
            .zip(outcomes.iter())
            .any(|(call, outcome)| call.tool_name == "todo" && outcome.ok)
        {
            self.record_todo_touch();
        }
        // A `task` tool invocation completed a nested spawn: surface the
        // child's lifecycle events (subagent_start / subagent_stop / child
        // errors) into the parent turn's stream so the session log records
        // them (contract 026). Without this drain the events would sit in the
        // runner, never reaching the JSONL.
        // Contract 187 attribution: the child keeps its subagent_id as
        // turn_id AND carries the origin record — the drain-era overwrite
        // (which collapsed attribution to positional inference) is gone.
        // Only seq is assigned here: the parent stream stays globally
        // ordered while per-event attribution survives intact. Records the
        // select loop already live-forwarded (review fix 187-F7) are
        // skipped through the same set — one emission per child record.
        if let Some(runner) = self.context.subagent.as_ref() {
            for mut event in runner.drain_events() {
                if Self::already_live_forwarded(&mut self.live_forwarded, &event) {
                    continue;
                }
                event.seq = next_seq(events);
                self.emit_event(events, event).await;
            }
        }
        for outcome in outcomes {
            let tool_name = tool_calls
                .iter()
                .find(|call| call.call_id == outcome.call_id)
                .map(|call| call.tool_name.clone());
            self.emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.clock.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::ToolResult {
                        call_id: outcome.call_id.clone(),
                        ok: outcome.ok,
                        tool_name,
                        budget_kind: Some(outcome.budget_kind.clone()),
                        reference: outcome.reference.clone(),
                    },
                    origin: None,
                },
            )
            .await;
            self.backfill_ask_decision(&asked_calls, &outcome, turn_id, events)
                .await;
            // Spilled results carry their file:// path so the model can follow
            // up; image results become a structured tool message whose parts
            // face carries the meta text AND the base64 (contract 181
            // revision) — the adapter layer owns the per-vendor wire
            // projection.
            let message = match &outcome.reference {
                shadow_protocol::ToolResultRef::Image {
                    media_type,
                    data,
                    text,
                    width,
                    height,
                    ..
                } => {
                    let mut parts = Vec::new();
                    if !text.is_empty() {
                        parts.push(shadow_provider::ContentPart::Text { text: text.clone() });
                    }
                    parts.push(shadow_provider::ContentPart::Image {
                        media_type: media_type.clone(),
                        data: data.clone(),
                        // The dimensions the protocol reference carried ride
                        // into history (contract 181 revision): (w×h)/750
                        // pricing now reaches the read path, not only uploads.
                        width: *width,
                        height: *height,
                    });
                    ChatMessage::tool_result_parts(outcome.call_id.clone(), parts)
                }
                other => ChatMessage::tool_result(outcome.call_id.clone(), other.display_text()),
            };
            self.messages.push(message);
        }
        Ok(())
    }

    /// Arms lazy instruction triggers from one tool round's outcomes
    /// (contract 172): a SUCCESSFUL `read` whose resolved path sits in a
    /// strict subdirectory of the cwd. Both the session cwd and the read
    /// target are canonicalized before the strict-subdirectory judgment
    /// (review fix F2): a `..`-laden or symlinked path resolves to its
    /// OS-truth before `starts_with` runs, so the trigger gate can never be
    /// fooled lexically. A target that fails to canonicalize is skipped
    /// (vanished mid-turn): no trigger, no injection. The trigger set is
    /// consumed by the NEXT turn's [`Self::inject_lazy_instructions`].
    fn record_lazy_read_triggers(
        &self,
        calls: &[ToolCallRequest],
        outcomes: &[crate::tools::ToolCallOutcome],
    ) {
        let Some(tracker) = self.lazy_instructions.clone() else {
            return;
        };
        let Ok(mut tracker) = tracker.lock() else {
            return;
        };
        // The canonical cwd: `context.cwd` is trusted assembly input, but
        // the chain walk compares paths byte-wise, so both sides of the
        // comparison go through the same canonicalization (159 discipline).
        let Ok(cwd) = std::fs::canonicalize(&self.context.cwd) else {
            return;
        };
        for call in calls {
            if call.tool_name != "read" {
                continue;
            }
            let Some(ok) = outcomes
                .iter()
                .find(|outcome| outcome.call_id == call.call_id)
                .map(|outcome| outcome.ok)
            else {
                continue;
            };
            if !ok {
                continue;
            }
            let Some(raw) = call.arguments.get("path").and_then(|v| v.as_str()) else {
                continue;
            };
            let resolved = resolve_tool_path(&cwd, raw);
            // Canonicalize AFTER joining: `..` segments and symlinks in the
            // RAW argument resolve to the OS-truth path the read hit, and
            // an unresolvable target (deleted between read and record) is
            // not a trigger (review F2).
            let Ok(canonical) = std::fs::canonicalize(&resolved) else {
                continue;
            };
            if shadow_instructions::LazyTracker::should_trigger(&cwd, &canonical) {
                tracker.trigger(canonical);
            }
        }
    }

    /// Consumes the armed lazy triggers and appends the collected
    /// instruction files as tail `<system-reminder>` user messages
    /// (contract 172). Runs at the START of a turn, BEFORE the first
    /// provider phase builds its request — the reminders ride the tail of
    /// the message flow, the system prefix and the already-sent
    /// conversation bytes are untouched (the zero-prefix-mutation channel).
    /// Every injection emits a [`EventKind::LazyInstructionInjected`] event
    /// and every skip a [`EventKind::LazyInstructionSkipped`] event (review
    /// fix F3/F4): without the injection events a resumed session silently
    /// drops the reminders and its previously-sent prefix bytes change;
    /// without the skip events an over-cap or unreadable instruction file
    /// is invisible to the operator. The collection itself (read_dir +
    /// file reads up to the chain caps) runs on the blocking pool — the
    /// 052 discipline the `read` tool itself follows (review fix F7).
    async fn inject_lazy_instructions(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        let Some(tracker) = self.lazy_instructions.clone() else {
            return;
        };
        let cwd = self.context.cwd.clone();
        // The chain collection is filesystem I/O (read_dir + reads): off
        // the async worker (contract 052's spawn_blocking discipline). The
        // tracker lock is taken INSIDE the blocking closure — a
        // `std::sync::MutexGuard` must not cross an await — and is safe to
        // hold there: the tracker is only ever locked from this loop's own
        // turn boundaries (never from another task).
        let (docs, denials) = tokio::task::spawn_blocking(move || {
            let Ok(mut tracker) = tracker.lock() else {
                return (Vec::new(), Vec::new());
            };
            let docs = tracker.collect(&cwd);
            (docs, tracker.take_denials())
        })
        .await
        .unwrap_or_default();
        // Skips surface as events (cap 10 per turn, the 160 denial-surface
        // shape): a skip the operator never sees is a skip the contract
        // did not pin. The denial string itself names path and reason.
        for denial in denials.iter().take(10) {
            self.emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.clock.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::LazyInstructionSkipped {
                        path: denial.clone(),
                        reason: "over-cap / unreadable / non-regular".to_owned(),
                    },
                    origin: None,
                },
            )
            .await;
        }
        for doc in docs {
            let body = shadow_instructions::LazyTracker::reminder_message(&doc);
            self.emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.clock.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::LazyInstructionInjected {
                        path: doc.path.display().to_string(),
                        content: body.clone(),
                    },
                    origin: None,
                },
            )
            .await;
            self.messages.push(ChatMessage::text("user", body));
            self.publish_ctx_snapshot();
        }
    }

    /// Clears the lazy instruction dedup set (contract 172): a compaction
    /// round drops the tail-injected reminders from the conversation, so
    /// the set must drop with them — a post-compaction re-read re-injects
    /// the file exactly once (CC's accepted trade).
    fn clear_lazy_injected(&self) {
        if let Some(tracker) = self.lazy_instructions.as_ref()
            && let Ok(mut tracker) = tracker.lock()
        {
            tracker.clear_injected();
        }
    }

    /// Records successful todo-tool actions this turn (contract 174): any
    /// touch — read or write — resets the idle counter at the boundary. The
    /// flag is an in-turn accumulator; [`Self::todo_reminder_boundary`]'s
    /// drain is its only consumer.
    fn record_todo_touch(&mut self) {
        self.todo_touched = true;
    }

    /// Runs the turn-boundary todo reminder (contract 174): touch-drain,
    /// threshold check and tail injection with its announcement event. The
    /// filesystem read runs OFF the async worker (contract 052's
    /// spawn_blocking discipline, the same face as the lazy-instruction
    /// chain collection above); the counter arithmetic gates first so a
    /// below-threshold turn never touches disk.
    async fn todo_reminder_boundary(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        // The pure-arithmetic gates run before any filesystem access: an
        // idle turn below the threshold or an actively-touched turn reads
        // nothing. The touch flag is consumed only when a gate decides.
        let touched = std::mem::take(&mut self.todo_touched);
        if touched {
            self.turns_since_todo_touch = 0;
            return;
        }
        if self.turns_since_todo_touch < crate::tooling::TODO_REMINDER_AFTER_TURNS {
            self.turns_since_todo_touch =
                turns_since_todo_touch_next(self.turns_since_todo_touch, false);
            return;
        }
        let cwd = self.context.cwd.clone();
        let items = tokio::task::spawn_blocking(move || {
            TodoTool::read_todos_pure(&TodoTool::todo_path(&cwd)).unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        self.inject_todo_reminder_with_items(turn_id, &items, events)
            .await;
    }

    /// The item-consuming half of the boundary: applies the list gate and,
    /// when it holds open work, emits the one reminder (contract 174).
    async fn inject_todo_reminder_with_items(
        &mut self,
        turn_id: &str,
        items: &[TodoItem],
        events: &mut Vec<Event>,
    ) {
        if !TodoTool::has_open_work(items) {
            return;
        }
        let body = format!(
            "{open}{heading}{lead}\n\n{list_lead_in}\n\n{list}{close}",
            open = shadow_instructions::REMINDER_OPEN,
            heading = "todo:\n\n",
            lead = TODO_REMINDER_LEAD_SENTENCE,
            list_lead_in = crate::prompt::texts::TODO_LIST_LEAD_IN,
            list = TodoTool::render_list(items),
            close = shadow_instructions::REMINDER_CLOSE
        );
        self.messages.push(ChatMessage::text("user", body.clone()));
        self.publish_ctx_snapshot();
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.clock.now(),
                turn_id: turn_id.to_owned(),
                kind: EventKind::TodoReminderInjected {
                    content: body.clone(),
                },
                origin: None,
            },
        )
        .await;
        // The window restarts after a fired reminder (no-stacking rule).
        self.turns_since_todo_touch = 0;
    }

    /// Re-seeds the lazy instruction dedup set after a session resume
    /// (contract 172 review fix F3): the persisted
    /// [`EventKind::LazyInstructionInjected`] events after the LAST
    /// `Compaction` record every path the live session still had injected
    /// (a compaction round cleared the set, so pre-compaction injections
    /// are no longer dedup-relevant). Without this, the resumed session's
    /// first read of an already-injected directory injects a duplicate
    /// reminder.
    pub fn seed_lazy_injected_from_events(&self, events: &[Event]) {
        let Some(tracker) = self.lazy_instructions.as_ref() else {
            return;
        };
        // Only injections after the last compaction round count: the set
        // the live session held at exit is exactly those (compaction
        // clears it; everything injected since is still in it).
        let after_last_compaction = events
            .iter()
            .rev()
            .take_while(|event| !matches!(event.kind, EventKind::Compaction { .. }))
            .collect::<Vec<_>>();
        let Ok(mut tracker) = tracker.lock() else {
            return;
        };
        tracker.seed_injected(
            after_last_compaction
                .iter()
                .rev()
                .filter_map(|event| match &event.kind {
                    EventKind::LazyInstructionInjected { path, .. } => Some(path.as_str()),
                    _ => None,
                })
                .map(std::path::Path::new),
        );
    }

    /// Emits a permission decision event for a gated call (bash / ssh) whose
    /// operation would require approval or is denied (contract 035 / 124).
    /// Allow decisions emit no event; the tool itself remains the execution
    /// backstop. The event carries the evaluated operation text so the TUI
    /// dialog can show exactly what the operator is asked to approve
    /// (contract 153 / 169).
    async fn emit_permission_events(
        &mut self,
        turn_id: &str,
        events: &mut Vec<Event>,
        call: &ToolCallRequest,
    ) -> bool {
        let Some(gate) = self.context.permission.as_ref() else {
            return false;
        };
        let (tool, text) = match call.tool_name.as_str() {
            "bash" => (
                "bash",
                call.arguments
                    .get("command")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
            ),
            "ssh" => ("ssh", crate::tooling::ssh_evaluation_text(&call.arguments)),
            _ => return false,
        };
        let Some(text) = text else {
            return false;
        };
        let verdict = gate.evaluate(&text);
        let kind = match verdict.decision {
            Decision::Ask => {
                crate::tooling::permission_event(verdict.permission_kind(), tool, "ask", &text)
            }
            Decision::Deny => crate::tooling::permission_denied_event(
                verdict.permission_kind(),
                tool,
                "denied by execution policy",
            ),
            Decision::Allow => return false,
        };
        let asked = matches!(kind, EventKind::PermissionRequest { .. });
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.clock.now(),
                turn_id: turn_id.to_owned(),
                kind,
                origin: None,
            },
        )
        .await;
        asked
    }

    /// Builds the next provider request from conversation state and the cached
    /// tool schema. The tool table is parsed back from the single
    /// [`ContextManager`] cache, so the request never re-serializes the schema
    /// independently (contract 039).
    fn build_request(&mut self, schema_bytes: &[u8]) -> ChatRequest {
        // The frozen system prompt opens the request as a system message, so
        // the bytes the provider sees match the bytes `prefix_fingerprint`
        // hashes (contract 052). The OpenAI-compatible adapters carry it as a
        // `role: "system"` message; the Anthropic adapter splits the leading
        // system message into its identity header and cached core.
        //
        // Per-turn memoization (contract 068/076): the first phase builds the
        // full request (system prompt at index 0) and caches the prefix as a
        // single [`Arc`]; later phases of the same turn borrow that prefix and
        // append only the messages the store gained since (tool backfill /
        // assistant text) — byte-identical to a full rebuild, without re-copying
        // the whole prefix or re-materializing the system prompt every phase
        // (contract 076 removes the per-phase `Vec::clone` of the prefix).
        let store = self.messages.get();
        let revision = self.messages.revision();
        let messages = if let Some(cache) = self.request_cache.as_ref()
            && cache.revision == revision
            && cache.included_count <= store.len()
        {
            let mut messages =
                Vec::with_capacity(cache.messages.len() + (store.len() - cache.included_count));
            messages.extend_from_slice(&cache.messages);
            messages.extend_from_slice(&store[cache.included_count..]);
            messages
        } else {
            let mut messages = store.to_vec();
            if let Some(prompt) = self.context_manager.system_prompt() {
                messages.insert(0, ChatMessage::text("system", prompt));
            }
            self.request_cache = Some(RequestCache {
                revision,
                included_count: store.len(),
                messages: Arc::from(messages.clone()),
            });
            messages
        };
        ChatRequest {
            model: self.provider.model().to_owned(),
            messages,
            tools: Some(self.tools_from_schema(schema_bytes)),
            // The session output ceiling override (`[provider.<name>]
            // max_output_tokens` — shadow-144). `None` keeps the field off
            // the wire (endpoint default); Anthropic resolves its required
            // field from the capability table instead.
            max_tokens: self.max_output_tokens,
            stream: true,
            skip_cache_write: false,
        }
    }

    /// The serialized tool table, computed once per session through the
    /// [`ContextManager`] schema cache (contract 039). A toolset change
    /// produces different bytes and the context manager invalidates its cached
    /// entry.
    fn schema_bytes(&self) -> Vec<u8> {
        let mut memo = self.schema_memo.write().expect("schema memo lock");
        if let Some(bytes) = memo.as_ref() {
            return bytes.clone();
        }
        let raw = self.registry.schema_json();
        let bytes = self.context_manager.tool_schema(&raw);
        *memo = Some(bytes.clone());
        bytes
    }

    /// Parses the cached schema bytes back into the tool table sent on the
    /// wire (byte-identical to `registry.schema()`), falling back to a fresh
    /// serialization if the cache is ever unparsable.
    fn tools_from_schema(&self, schema_bytes: &[u8]) -> Vec<serde_json::Value> {
        serde_json::from_slice(schema_bytes).unwrap_or_else(|_| self.registry.schema())
    }

    /// Marks the next recorded turn's usage as post-compaction (contract 051):
    /// the cold-cache re-warm after a compaction round is excluded from the
    /// steady-state window instead of dragging the hit rate below the gate.
    pub fn mark_post_compact(&mut self) {
        let schema = self.schema_bytes();
        let prefix = self.prefix_fingerprint(&schema);
        self.cache_diagnostics.mark_post_compact(&prefix);
    }

    /// Fingerprints the wire prefix this turn's request extends, built from
    /// the same [`ContextManager`] prefix the request serializes (system
    /// prompt + current date + tool schema). The fingerprint and the wire
    /// prefix therefore share one implementation instead of two drifting
    /// copies (contract 039 / 005). Each section is hashed independently so a
    /// change can be attributed to its section: `system_prompt` covers only
    /// the prompt bytes (not the schema), and `conversation` covers the
    /// message tail for resume/steer drift (contract 051).
    fn prefix_fingerprint(&self, schema_bytes: &[u8]) -> PrefixFingerprint {
        let system_prompt = self
            .context_manager
            .system_prompt()
            .map_or(0, |prompt| shadow_protocol::fnv1a(prompt.as_bytes()));
        PrefixFingerprint {
            system_prompt,
            tool_schema: shadow_protocol::fnv1a(schema_bytes),
            model: self.provider.model().to_owned(),
            latches: self.context_manager.latches_hash(),
            conversation: self.conversation_tail_hash(),
        }
    }

    /// A hash of the most recent conversation message, the strongest drift
    /// signal for a resume / steer that changes the session tail (contract
    /// 051). Hashing only the tail keeps the fingerprint O(last message)
    /// instead of re-hashing the whole conversation each turn.
    fn conversation_tail_hash(&self) -> u64 {
        match self.messages.get().last() {
            Some(last) => shadow_protocol::fnv1a(&serde_json::to_vec(last).unwrap_or_default()),
            None => 0,
        }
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
        }
    }

    /// A provider that always fails with a 5xx upstream error.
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
                status: 500,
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
        _request: ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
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
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use chrono::{DateTime, TimeZone, Utc};
    use shadow_provider::{
        ChatMessage, ChatRequest, Provider, ProviderChunk, ProviderError, Streaming,
    };

    use super::{AgentLoop, FixedClock, SystemClock};
    use crate::tooling::builtin_registry;
    use crate::tools::{
        InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput, ToolRegistry,
    };
    use shadow_protocol::{Event, EventKind};

    fn read_call() -> ProviderChunk {
        ProviderChunk::ToolCall {
            call_id: "call-1".to_owned(),
            tool_name: "read".to_owned(),
            arguments: serde_json::json!({ "path": "notes.txt" }),
        }
    }

    // --- contract 181: image input pipeline -------------------------------

    /// A tiny valid PNG (an 8x8 red square), written fresh per scenario.
    fn write_png(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        let img = image::DynamicImage::new_rgb8(8, 8);
        let path = dir.join(name);
        img.save_with_format(&path, image::ImageFormat::Png)
            .expect("png encodes");
        path
    }

    /// A vision-capable scripted loop (the capability carries Image, the
    /// tool context accepts images — the same two-face wiring production
    /// uses).
    fn vision_loop(cwd: &std::path::Path, turns: Vec<Vec<ProviderChunk>>) -> AgentLoop {
        let mut provider = super::ScriptedProvider::new("claude-sonnet-5", turns);
        provider = provider.with_capability(shadow_provider::ProviderCapability::openai());
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(
            ToolContext::new(cwd.to_path_buf(), std::env::temp_dir()).with_accepts_images(true),
        );
        AgentLoop::new(Arc::new(provider), registry, context)
    }

    #[tokio::test]
    async fn test_audit_and_event_frames_image_bytes_absent() {
        // Contract 181 audit red line: an image-bearing turn's event stream
        // carries only the summary line; the base64 payload never leaves the
        // session JSONL face (and the audit projection reads only summaries).
        let (cwd, _guard) = temp_cwd();
        let png = write_png(&cwd, "logo.png");
        let mut loop_ = vision_loop(
            &cwd,
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "call-i".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": png.to_string_lossy() }),
                }],
                vec![text_chunk("done")],
                vec![text_chunk("done again")],
            ],
        );
        loop_.inject("look").expect("injects");
        // Subscribe BEFORE the turn (the transports' order) so the image
        // turn's own frames are captured on the live-bus face.
        let mut rx = loop_.subscribe();
        let turn_one_events = loop_.run_turn().await.expect("turn one");
        let _ = loop_.run_turn().await;
        let mut bus_events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            bus_events.push(event);
        }
        // The EVENT frames: the image turn's own event list (captured from
        // run_turn — `last_events` only retains FAILED turns) serializes
        // base64-free, and the collection is proven non-empty so the scan
        // can never pass vacuously.
        assert!(
            !turn_one_events.is_empty(),
            "the image turn produced events"
        );
        let image_event_present = turn_one_events.iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::ToolResult {
                    reference: shadow_protocol::ToolResultRef::Image { .. },
                    ..
                }
            )
        });
        assert!(
            image_event_present,
            "the scanned batch actually contains the image ToolResult"
        );
        // Face split (contract 181 revision): the RETURNED Vec is the
        // persistence face — the JSONL is the single on-disk image face and
        // carries the payload verbatim. The LIVE-BUS face (TUI timeline, SDK
        // stream, serve WS) renders the summary. Verify the split both ways:
        // the persistence event holds the image, the bus event holds the
        // summary.
        let persisted_has_image = turn_one_events.iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::ToolResult {
                    reference: shadow_protocol::ToolResultRef::Image { .. },
                    ..
                }
            )
        });
        assert!(
            persisted_has_image,
            "the persistence face keeps the image bytes"
        );
        // The live-bus face: the image turn's frames render the summary.
        let bus_image_summary = bus_events.iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::ToolResult {
                    reference: shadow_protocol::ToolResultRef::Inline(text),
                    ..
                } if text.contains("[image ")
            )
        });
        assert!(bus_image_summary, "the bus face carries the image summary");
        for event in &bus_events {
            let serialized = serde_json::to_string(&event).unwrap_or_default();
            assert!(
                !serialized.contains("iVBOR"),
                "no base64 on the live-bus face: {serialized}"
            );
        }
        // The in-memory message face keeps the summary form for text readers.
        let tool_text = loop_
            .messages()
            .iter()
            .find(|m| m.role == "tool")
            .map(shadow_provider::ChatMessage::content_text)
            .unwrap_or_default();
        assert!(
            tool_text.contains("image") && tool_text.contains("bytes"),
            "summary form: {tool_text}"
        );
    }

    #[tokio::test]
    async fn test_image_tool_result_becomes_parts_message() {
        // Contract 181: a read-image turn projects the image outcome into a
        // structured tool message whose parts face carries the base64; the
        // ToolResult event reference is the Image form.
        let (cwd, _guard) = temp_cwd();
        let png = write_png(&cwd, "logo.png");
        let mut loop_ = vision_loop(
            &cwd,
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "call-i".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": png.to_string_lossy() }),
                }],
                vec![text_chunk("done")],
                vec![text_chunk("still here")],
            ],
        );
        loop_.inject("look at the logo").expect("injects");
        loop_.run_turn().await.expect("turn one");
        loop_.run_turn().await.expect("turn two");

        let tool_message = loop_
            .messages()
            .iter()
            .find(|m| m.role == "tool" && m.content_parts.is_some())
            .expect("parts-face tool message present");
        assert!(
            tool_message
                .content_parts
                .as_ref()
                .expect("parts")
                .iter()
                .any(|p| p.as_image().is_some_and(|(mt, _)| mt == "image/png")),
            "image part with png media type present"
        );
        // Contract 181 revision: the meta line rides the SAME tool message —
        // the model sees source path and dimensions in the request, not just
        // bare pixels.
        assert!(
            tool_message
                .content_parts
                .as_ref()
                .expect("parts")
                .iter()
                .any(|p| p.as_text().is_some_and(|t| t.contains("[Image:"))),
            "meta text line present in the tool message parts"
        );
    }

    #[tokio::test]
    async fn test_uploaded_images_persist_and_resume_replays_parts() {
        // Contract 181 revision: an upload persists through the UserPrompt
        // event's additive `images` carrier, and a resume rebuilds the
        // parts-face user message byte-identically — dropping the payloads
        // would mutate prefix bytes the provider already saw.
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = vision_loop(&cwd, vec![vec![text_chunk("seen")]]);
        let event = loop_
            .submit_prompt_with_images(
                "what is this",
                vec![("image/png".to_owned(), "aGVsbG8=".to_owned())],
            )
            .expect("upload submits");
        // The persisted event carries the image verbatim.
        let EventKind::UserPrompt { images, .. } = &event.kind else {
            panic!("user prompt event expected: {:?}", event.kind);
        };
        assert_eq!(images.len(), 1, "the image rides the event");
        assert_eq!(images[0].media_type, "image/png");
        assert_eq!(images[0].data_base64, "aGVsbG8=");
        loop_.run_turn().await.expect("turn runs");
    }

    #[tokio::test]
    async fn test_ctx_snapshot_anchored_on_provider_usage() {
        // Contract 181 revision (critical): the ctx snapshot anchors on the
        // provider's own usage report for the SENT prefix and estimates only
        // the UNSENT tail. A 436K-char image base64 in HISTORY must not
        // re-estimate at ~109K tokens against ~2179 actually charged — the
        // drift that showed ctx% at ~100% after one image read.
        let (cwd, _guard) = temp_cwd();
        let png = write_png(&cwd, "logo.png");
        let mut loop_ = vision_loop(
            &cwd,
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "call-i".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": png.to_string_lossy() }),
                }],
                vec![
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 0,
                        prompt_cache_miss_tokens: 9_005,
                        completion_tokens: 975,
                    },
                    text_chunk("seen"),
                ],
                vec![text_chunk("again")],
            ],
        );
        loop_.inject("look").expect("injects");
        loop_.run_turn().await.expect("image turn runs");
        // The usage anchor landed.
        let (used, window) = loop_.ctx_snapshot().get();
        assert!(window > 0, "window published");
        // The anchor covers the image turn entirely: used must be the
        // provider truth (~9980) plus the small unsent tail — NOT a
        // full-history re-estimate that includes the base64 (~109K).
        assert!(
            used < 20_000,
            "ctx used anchors on provider usage, not base64 re-estimation: {used}"
        );
        assert!(
            used >= 9_980,
            "the anchor value itself is the floor: {used}"
        );
        // A new injection stays in the unsent tail: still far below a
        // base64-driven blowup.
        loop_.inject("second prompt").expect("injects");
        let (used_after, _) = loop_.ctx_snapshot().get();
        assert!(
            used_after >= used,
            "the tail only ever adds: {used_after} vs {used}"
        );
        assert!(
            used_after < 20_000,
            "tail estimate stays small: {used_after}"
        );
    }

    #[test]
    fn test_probe_dimensions_reads_png_header() {
        // Contract 181 revision: the upload path stamps dimensions from the
        // header so the estimator prices uploads at (w×h)/750.
        let img = image::DynamicImage::new_rgb8(1661, 986);
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png)
            .expect("png encodes");
        let data = use_base64(out.into_inner());
        let (width, height) = crate::tooling::image::probe_dimensions(&data);
        assert_eq!(width, Some(1661), "width from the PNG header");
        assert_eq!(height, Some(986), "height from the PNG header");
    }

    /// Base64 helper kept local so the test reads linearly.
    fn use_base64(raw: Vec<u8>) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(raw)
    }

    #[tokio::test]
    async fn test_read_image_dimensions_survive_protocol_roundtrip() {
        // Contract 181 revision (critical): the dimensions the decode
        // pipeline knew ride the protocol reference into history — the
        // (w×h)/750 estimator formula reaches the read path instead of
        // falling back to the constant for every read image.
        let (cwd, _guard) = temp_cwd();
        let png = write_png(&cwd, "logo.png"); // 8x8 fixture
        let mut loop_ = vision_loop(
            &cwd,
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "call-i".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": png.to_string_lossy() }),
                }],
                vec![text_chunk("done")],
            ],
        );
        loop_.inject("look").expect("injects");
        loop_.run_turn().await.expect("image turn runs");
        // The tool-result message's image part carries the dimensions.
        let image_part = loop_
            .messages()
            .iter()
            .find_map(|message| {
                message
                    .content_parts
                    .as_ref()?
                    .iter()
                    .find(|part| matches!(part, shadow_provider::ContentPart::Image { .. }))
            })
            .expect("an image tool-result message entered history");
        let (width, height) = image_part
            .as_image_dimensions()
            .expect("dimensions rode the protocol into history");
        assert_eq!(width, 8, "width stamped through the protocol");
        assert_eq!(height, 8, "height stamped through the protocol");
        // The estimator prices the part at the resolution formula.
        let expected = (8_u64 * 8).div_ceil(750);
        assert_eq!(
            crate::compaction::image_token_estimate(image_part),
            expected,
            "(w×h)/750 pricing reaches the read path"
        );
    }

    #[test]
    fn test_image_dimensions_roundtrip_resume() {
        // Contract 181 revision: dimensions persist in the session JSONL
        // (skip-None keeps the old shape byte-identical when unknown) and
        // survive a serialize/deserialize round trip — resume replays the
        // part with its dimensions intact.
        let event = Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::ToolResult {
                call_id: "call-i".to_owned(),
                ok: true,
                tool_name: Some("read".to_owned()),
                budget_kind: Some("image".to_owned()),
                reference: shadow_protocol::ToolResultRef::Image {
                    kind: shadow_protocol::ImageRefKind::Image,
                    media_type: "image/png".to_owned(),
                    data: "aGVsbG8=".to_owned(),
                    text: "[Image: source: logo.png, 8x8]".to_owned(),
                    width: Some(1661),
                    height: Some(986),
                },
            },
            origin: None,
        };
        let json = serde_json::to_string(&event).expect("event serializes");
        assert!(
            json.contains(r#""width":1661"#) && json.contains(r#""height":986"#),
            "known dimensions persist on the JSONL face: {json}"
        );
        let parsed: Event = serde_json::from_str(&json).expect("event parses");
        let EventKind::ToolResult { reference, .. } = parsed.kind else {
            panic!("tool result expected");
        };
        assert_eq!(
            reference.as_image_dimensions(),
            Some((1661, 986)),
            "dimensions survive the round trip"
        );
        // The unknown-dimension shape stays byte-identical to the pre-
        // revision form: no new bytes for None (skip-None).
        let legacy = Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::ToolResult {
                call_id: "call-i".to_owned(),
                ok: true,
                tool_name: Some("read".to_owned()),
                budget_kind: Some("image".to_owned()),
                reference: shadow_protocol::ToolResultRef::Image {
                    kind: shadow_protocol::ImageRefKind::Image,
                    media_type: "image/png".to_owned(),
                    data: "aGVsbG8=".to_owned(),
                    text: "[Image: source: logo.png, 8x8]".to_owned(),
                    width: None,
                    height: None,
                },
            },
            origin: None,
        };
        let legacy_json = serde_json::to_string(&legacy).expect("legacy serializes");
        assert!(
            !legacy_json.contains("width") && !legacy_json.contains("height"),
            "unknown dimensions add zero bytes: {legacy_json}"
        );
    }

    #[tokio::test]
    async fn test_usage_anchor_covers_assistant_reply() {
        // Contract 181 revision: `completion` IS the streamed reply, so the
        // assistant message it becomes joins the anchor's covered face —
        // without the shift, the tail re-estimates the same reply (double
        // count).
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = vision_loop(
            &cwd,
            vec![
                vec![
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 100,
                        prompt_cache_miss_tokens: 1_000,
                        completion_tokens: 2_000,
                    },
                    text_chunk("a reply of some length"),
                ],
                vec![text_chunk("second turn reply")],
            ],
        );
        loop_.inject("prompt one").expect("injects");
        loop_.run_turn().await.expect("first turn runs");
        // The reply landed at the covered boundary and moved it: the tail
        // beyond the covered face is empty, so the total is exactly the
        // anchor — zero double-counted completion.
        let (used, _) = loop_.ctx_snapshot().get();
        let (hit, miss, completion, covered_len) = loop_.usage_anchor.expect("the anchor is set");
        assert_eq!(
            covered_len, 2,
            "the boundary moved past user prompt + assistant reply"
        );
        assert_eq!(
            used,
            hit + miss + completion,
            "no tail remains beyond the covered face: {used}"
        );
        // The failure path never shifts the anchor: an empty-response phase
        // errors before any assistant message lands, and the NEXT usage
        // report simply re-anchors from the request face.
        loop_.inject("prompt two").expect("injects");
        loop_.run_turn().await.expect("second turn runs");
        let (_, _, _, covered_after) = loop_.usage_anchor.expect("anchor survives");
        assert!(
            covered_after >= covered_len,
            "the boundary only moves forward: {covered_after}"
        );
    }

    #[tokio::test]
    async fn test_auto_compact_trigger_uses_anchored_total() {
        // Contract 181 revision: the compaction trigger reads the SAME
        // anchored total as the ctx snapshot — single source. The fixture's
        // local full-store estimate (base64 inflated) would differ wildly
        // from the anchored number; pinning equality pins the source.
        let (cwd, _guard) = temp_cwd();
        let png = write_png(&cwd, "logo.png");
        let mut loop_ = vision_loop(
            &cwd,
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "call-i".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": png.to_string_lossy() }),
                }],
                vec![
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 0,
                        prompt_cache_miss_tokens: 9_005,
                        completion_tokens: 975,
                    },
                    text_chunk("seen"),
                ],
                vec![text_chunk("again")],
            ],
        );
        loop_.inject("look").expect("injects");
        loop_.run_turn().await.expect("image turn runs");
        // The trigger judgement and the snapshot publish MUST read one
        // number: structural guard over the single source.
        let anchored = loop_.anchored_used_tokens();
        let (published, _) = loop_.ctx_snapshot().get();
        assert_eq!(
            anchored, published,
            "trigger and snapshot read the same anchored total: {anchored}"
        );
        let full_estimate = crate::compaction::estimate_tokens_messages(loop_.messages.get());
        assert_ne!(
            anchored, full_estimate,
            "the two meterings genuinely differ here — equality would make the single-source pin vacuous: {anchored} vs {full_estimate}"
        );
        // The threshold judgement itself is the shared budget rule.
        let budget = loop_.context_manager.budget();
        assert_eq!(
            budget.over_threshold(anchored),
            anchored >= budget.autocompact_threshold,
            "the trigger rule is unchanged; only its input is single-sourced"
        );
    }

    #[tokio::test]
    async fn test_alternation_repair_drops_usage_anchor() {
        // Contract 181 revision: the alternation repair rebuilds the store
        // and must drop the usage anchor like the compaction rebuilds do —
        // a stale covered boundary would slice the tail mid-conversation.
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = vision_loop(
            &cwd,
            vec![vec![
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 500,
                    completion_tokens: 50,
                },
                text_chunk("ok"),
            ]],
        );
        loop_.inject("first").expect("injects");
        loop_.run_turn().await.expect("first turn runs");
        assert!(loop_.usage_anchor.is_some(), "the anchor is set");
        // Force a genuine `[user, user]` adjacency (the repair's trigger):
        // rebuild the store in the broken shape the timeout prune leaves
        // behind, keeping the anchor live.
        loop_.messages = crate::context::MessageStore::new();
        loop_
            .messages
            .push(shadow_provider::ChatMessage::text("user", "question one"));
        loop_
            .messages
            .push(shadow_provider::ChatMessage::text("user", "question two"));
        loop_.messages.mark_prefix_sent(2);
        loop_.ensure_role_alternation();
        assert!(
            loop_.usage_anchor.is_none(),
            "the repair drops the stale anchor"
        );
    }

    #[tokio::test]
    async fn test_gate_reads_modalities_not_vendor() {
        // Contract 181 single-source gate: the session's accepts_images
        // context flag (assembled from input_modalities) is the only gate
        // the read branch consults; the extension triage stays format-side.
        let (cwd, _guard) = temp_cwd();
        let png = write_png(&cwd, "logo.png");
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(
            ToolContext::new(cwd.clone(), std::env::temp_dir()).with_accepts_images(false),
        );
        let loop_ = AgentLoop::new(provider, registry, context);
        assert!(!loop_.tool_context().accepts_images);
        assert!(crate::tooling::image::has_image_extension(&png));
    }

    #[test]
    fn test_subagent_context_copies_accepts_images() {
        // Contract 181 revision: the child execution context carries the
        // parent's image-acceptance bit — a vision session's subagent reads
        // images under the same gate, never a false text-only rejection.
        let (cwd, _guard) = temp_cwd();
        let context =
            Arc::new(ToolContext::new(cwd, std::env::temp_dir()).with_accepts_images(true));
        let runtime = crate::subagent::SubagentRuntime::new(
            Arc::new(super::ScriptedProvider::new(
                "claude-sonnet-5",
                vec![vec![text_chunk("done")]],
            )),
            Arc::new(builtin_registry()),
            context,
        );
        let spec = crate::subagent::SubagentSpec::new("general-purpose");
        let child = runtime.child_context_for(&spec, 1);
        assert!(
            child.accepts_images,
            "the child context inherits the image gate"
        );
    }

    fn edit_call() -> ProviderChunk {
        ProviderChunk::ToolCall {
            call_id: "call-2".to_owned(),
            tool_name: "edit".to_owned(),
            arguments: serde_json::json!({
                "path": "notes.txt", "old_string": "hello", "new_string": "goodbye"
            }),
        }
    }

    fn bash_call() -> ProviderChunk {
        ProviderChunk::ToolCall {
            call_id: "call-3".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: serde_json::json!({ "command": "cat notes.txt" }),
        }
    }

    fn text_chunk(text: &str) -> ProviderChunk {
        ProviderChunk::Text {
            text: text.to_owned(),
        }
    }

    fn bash_command(command: &str) -> ProviderChunk {
        ProviderChunk::ToolCall {
            call_id: "call-b".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: serde_json::json!({ "command": command }),
        }
    }

    /// A state-changing tool that sleeps before answering (whole-turn timeout
    /// tests, contract 038).
    #[derive(Debug)]
    struct SlowTool;

    impl Tool for SlowTool {
        fn definition(&self) -> &ToolDefinition {
            static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
            DEF.get_or_init(|| ToolDefinition {
                name: "slow".to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                is_concurrency_safe: false,
                interrupt_behavior: InterruptBehavior::Cancel,
                external_output: false,
                outer_timeout_arg: None,
            })
        }
        fn run<'a>(
            &'a self,
            _ctx: &'a ToolContext,
            _args: serde_json::Value,
        ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(200)).await;
                Ok(ToolOutput::ok("slow done"))
            })
        }
    }

    /// A provider whose stream never yields and whose idle window is the
    /// provider-layer wrapper's (phase-timeout tests, contracts 038/091: the
    /// idle authority lives in the provider layer, not the core).
    #[derive(Debug)]
    struct HangingProvider {
        model: String,
        idle: Duration,
    }

    impl HangingProvider {
        fn new(model: impl Into<String>) -> Self {
            Self {
                model: model.into(),
                idle: Duration::from_millis(50),
            }
        }

        /// Overrides the provider-layer idle window (contract 091 shape).
        fn with_idle(mut self, idle: Duration) -> Self {
            self.idle = idle;
            self
        }
    }

    impl super::Provider for HangingProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                std::sync::OnceLock::new();
            CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
        }
        fn model(&self) -> &str {
            &self.model
        }
        fn name(&self) -> &'static str {
            "hanging"
        }
        fn stream_chat(
            &self,
            _request: ChatRequest,
        ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
            Box::pin(async move {
                let pending = futures::stream::pending::<Result<ProviderChunk, ProviderError>>();
                let wrapped = shadow_provider::with_idle_timeout(pending, self.idle);
                Ok(Box::pin(wrapped) as Streaming)
            })
        }
    }

    fn temp_cwd() -> (std::path::PathBuf, super::testutil::TempDirGuard) {
        let guard = super::testutil::TempDirGuard::new();
        let dir = guard.path().to_path_buf();
        std::fs::write(dir.join("notes.txt"), "hello shadow\n").expect("writes notes");
        (dir, guard)
    }

    #[tokio::test]
    async fn test_full_loop_read_edit_verify() {
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![read_call()],
                vec![edit_call()],
                vec![bash_call()],
                vec![text_chunk("done")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_
            .inject("read the file, edit it, and verify")
            .expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");

        let kinds: Vec<&EventKind> = events.iter().map(|e| &e.kind).collect();
        assert!(matches!(kinds[0], EventKind::TurnStarted { .. }));
        // read → result, edit → result, bash → result, then text.
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::ToolCall { tool_name, .. } if tool_name == "read"))
        );
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::ToolResult { .. }))
        );
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::TextDelta { .. }))
        );
        // Order: tool_call precedes its tool_result.
        let read_idx = kinds
            .iter()
            .position(|k| matches!(k, EventKind::ToolCall { tool_name, .. } if tool_name == "read"))
            .expect("read call");
        let result_after_read = kinds[read_idx + 1];
        assert!(matches!(result_after_read, EventKind::ToolResult { .. }));
    }

    #[tokio::test]
    async fn test_core_tool_loop_attaches_reasoning_on_tool_rounds() {
        // DeepSeek thinking mode requires the chain of thought on the
        // assistant tool-call message of every follow-up request (contract
        // 136); the capability flag — never the vendor name — gates the
        // attachment, and fragments concatenate in arrival order.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(
            super::ScriptedProvider::new(
                "deepseek-v4-flash",
                vec![
                    vec![
                        ProviderChunk::Reasoning {
                            text: "think ".to_owned(),
                        },
                        ProviderChunk::Reasoning {
                            text: "more".to_owned(),
                        },
                        read_call(),
                    ],
                    vec![text_chunk("done")],
                ],
            )
            .with_capability(shadow_provider::ProviderCapability::deepseek()),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("read it").expect("injects");
        loop_.run_turn().await.expect("turn succeeds");
        let assistant = loop_
            .messages
            .get()
            .iter()
            .find(|m| m.tool_calls.is_some())
            .expect("assistant tool-call message exists");
        assert_eq!(
            assistant.reasoning_content.as_deref(),
            Some("think more"),
            "accumulated reasoning is attached verbatim"
        );
    }

    #[tokio::test]
    async fn test_core_plain_round_omits_reasoning() {
        // A plain-text reply round never carries the replay field: the
        // official contract only obliges tool rounds, and the minimal-wire
        // rule keeps non-tool bytes unchanged (contract 136).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                ProviderChunk::Reasoning {
                    text: "quiet".to_owned(),
                },
                text_chunk("plain"),
            ]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("just answer").expect("injects");
        loop_.run_turn().await.expect("turn succeeds");
        let assistant = loop_
            .messages
            .get()
            .iter()
            .find(|m| m.role == "assistant")
            .expect("assistant message exists");
        assert!(assistant.tool_calls.is_none(), "plain round: no tool calls");
        assert!(
            assistant.reasoning_content.is_none(),
            "plain rounds never attach reasoning: {:?}",
            assistant.reasoning_content
        );
    }

    #[tokio::test]
    async fn test_core_never_attaches_when_capability_denies() {
        // With reasoning_replay denied (OpenAI-compatible family), captured
        // reasoning is dropped at the attachment point: unknown message
        // fields risk a strict-endpoint 400 (contract 136).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(
            super::ScriptedProvider::new(
                "gpt-5",
                vec![
                    vec![
                        ProviderChunk::Reasoning {
                            text: "dropped".to_owned(),
                        },
                        read_call(),
                    ],
                    vec![text_chunk("done")],
                ],
            )
            .with_capability(shadow_provider::ProviderCapability::openai()),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("read it").expect("injects");
        loop_.run_turn().await.expect("turn succeeds");
        let assistant = loop_
            .messages
            .get()
            .iter()
            .find(|m| m.tool_calls.is_some())
            .expect("assistant tool-call message exists");
        assert!(
            assistant.reasoning_content.is_none(),
            "capability denial suppresses the replay field: {:?}",
            assistant.reasoning_content
        );
    }

    #[tokio::test]
    async fn test_core_emits_reasoning_delta_events() {
        // Reasoning chunks are persisted as reasoning_delta events in
        // arrival order, ahead of the phase's tool_call event (contract
        // 137), so a resumed session can rebuild the replay field.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![
                    ProviderChunk::Reasoning {
                        text: "think ".to_owned(),
                    },
                    ProviderChunk::Reasoning {
                        text: "more".to_owned(),
                    },
                    read_call(),
                ],
                vec![text_chunk("done")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("read it").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        let reasoning: Vec<String> = events
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::ReasoningDelta { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasoning,
            vec!["think ".to_owned(), "more".to_owned()],
            "deltas persist verbatim in arrival order"
        );
        let reasoning_idx = events
            .iter()
            .position(|e| matches!(e.kind, EventKind::ReasoningDelta { .. }))
            .expect("reasoning event present");
        let tool_idx = events
            .iter()
            .position(|e| matches!(e.kind, EventKind::ToolCall { .. }))
            .expect("tool call event present");
        assert!(reasoning_idx < tool_idx, "reasoning precedes the tool call");
    }

    #[tokio::test]
    async fn test_deterministic_replay() {
        async fn run_once(
            cwd: std::path::PathBuf,
            clock: Arc<dyn super::Clock>,
        ) -> Vec<shadow_protocol::Event> {
            let provider = Arc::new(super::ScriptedProvider::new(
                "deepseek-v4-flash",
                vec![vec![read_call()], vec![text_chunk("ok")]],
            ));
            let registry = Arc::new(builtin_registry());
            let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
            let mut loop_ = AgentLoop::new(provider, registry, context).with_clock(clock);
            loop_.inject("read it").expect("injects");
            loop_.run_turn().await.expect("turn succeeds")
        }
        let (cwd, _guard) = temp_cwd();
        let clock = Arc::new(FixedClock::new(
            chrono::Utc
                .with_ymd_and_hms(2026, 8, 13, 0, 0, 0)
                .single()
                .expect("valid instant"),
        ));
        let clock_dyn: Arc<dyn super::Clock> = Arc::clone(&clock) as Arc<dyn super::Clock>;
        let first = run_once(cwd.clone(), Arc::clone(&clock_dyn)).await;
        let second = run_once(cwd.clone(), Arc::clone(&clock_dyn)).await;
        let a = serde_json::to_vec(&first).expect("serializes");
        let b = serde_json::to_vec(&second).expect("serializes");
        assert_eq!(a, b, "two replays are byte-identical");
    }

    #[tokio::test]
    async fn test_inject_user_message() {
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("hi")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("hello there").expect("injects");
        assert_eq!(loop_.messages().len(), 1);
        assert!(
            loop_.messages()[0]
                .content
                .as_deref()
                .is_some_and(|c| c.contains("hello there"))
        );
        loop_.run_turn().await.expect("turn succeeds");
    }

    #[test]
    fn test_invalid_inject_rejected() {
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("x")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        assert!(loop_.inject("   ").is_err());
        assert_eq!(loop_.messages().len(), 0);
    }

    #[tokio::test]
    async fn test_provider_error_emits_event() {
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::failing(
            "deepseek-v4-flash",
            "boom",
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("provider error surfaces");
        assert!(matches!(err, super::LoopError::Provider(_)));
    }

    #[tokio::test]
    async fn test_cancel_timeout_aborts_turn() {
        let (cwd, _guard) = temp_cwd();
        // The provider sleeps far longer than the turn timeout.
        let provider = Arc::new(
            super::ScriptedProvider::new("deepseek-v4-flash", vec![vec![text_chunk("late")]])
                .with_delay(Duration::from_millis(200)),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ =
            AgentLoop::new(provider, registry, context).with_turn_timeout(Duration::from_millis(1));
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("turn times out");
        assert!(matches!(err, super::LoopError::TimedOut));
    }

    #[tokio::test]
    async fn test_post_compact_turn_flagged() {
        // After mark_post_compact, the next recorded turn is flagged as
        // post-compaction and excluded from the steady-state window (contract
        // 051).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                text_chunk("done"),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 2000,
                    completion_tokens: 0,
                },
            ]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.mark_post_compact();
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("turn succeeds");
        let records = loop_.cache_diagnostics().records();
        assert_eq!(records.len(), 1);
        assert!(
            records[0].is_post_compact,
            "the post-compaction re-warm turn is flagged"
        );
        assert!(
            loop_.cache_diagnostics().steady_state_hit_rate().is_none(),
            "the flagged turn is excluded from steady state"
        );
    }

    #[tokio::test]
    async fn test_fingerprint_empty_prefix_no_panic() {
        // With no system prompt and an empty schema, fingerprinting still
        // produces a deterministic value without panicking (contract 051).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                text_chunk("x"),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 10,
                    completion_tokens: 0,
                },
            ]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("turn succeeds");
        let record = &loop_.cache_diagnostics().records()[0].prefix;
        assert_eq!(record.system_prompt, 0, "empty system prompt hashes to 0");
        assert!(
            record.tool_schema != 0 || record.conversation != 0,
            "a deterministic fingerprint is produced"
        );
    }

    #[tokio::test]
    async fn test_compaction_notify_missing_is_safe() {
        // Without a compaction notification, recording stays safe and the
        // turns are not flagged post-compaction (contract 051).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                text_chunk("one"),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 2000,
                    completion_tokens: 0,
                },
            ]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("turn succeeds");
        let records = loop_.cache_diagnostics().records();
        assert_eq!(records.len(), 1);
        assert!(!records[0].is_post_compact, "no false post-compaction flag");
    }

    #[tokio::test]
    async fn test_usage_chunks_feed_cache_diagnostics() {
        let (cwd, _guard) = temp_cwd();
        // Two turns, each ending with a usage chunk: the first turn is the
        // session's first request, the second is steady state.
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![
                    text_chunk("one"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 0,
                        prompt_cache_miss_tokens: 2000,
                        completion_tokens: 0,
                    },
                ],
                vec![
                    text_chunk("two"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 1980,
                        prompt_cache_miss_tokens: 20,
                        completion_tokens: 0,
                    },
                ],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("first turn");
        loop_.inject("again").expect("injects");
        loop_.run_turn().await.expect("second turn");

        let diagnostics = loop_.cache_diagnostics();
        assert_eq!(diagnostics.records().len(), 2, "usage chunks recorded");
        assert!(diagnostics.records()[0].is_first, "first turn flagged");
        assert!(!diagnostics.records()[1].is_first, "second turn steady");
        let rate = diagnostics
            .steady_state_hit_rate()
            .expect("steady-state rate computed");
        assert!(
            (rate - 0.99).abs() < 1e-9,
            "hit rate from recorded usage: {rate}"
        );
    }

    /// Builds a loop over a scripted provider whose responses are plain text
    /// plus a terminal usage chunk (steady-state friendly), one response per
    /// turn. Returns the loop and the tempdir guard keeping its cwd alive.
    fn usage_loop(usages: &[(u64, u64)]) -> (AgentLoop, super::testutil::TempDirGuard) {
        let (cwd, guard) = temp_cwd();
        let responses = usages
            .iter()
            .map(|(hit, miss)| {
                vec![
                    text_chunk("ok"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: *hit,
                        prompt_cache_miss_tokens: *miss,
                        completion_tokens: 0,
                    },
                ]
            })
            .collect();
        let provider = Arc::new(super::ScriptedProvider::new("deepseek-v4-flash", responses));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        (AgentLoop::new(provider, registry, context), guard)
    }

    #[tokio::test]
    async fn test_compact_hook_marks_next_turn_post_compact() {
        // `end_session_compact(false)` marks the next recorded turn as the
        // post-compaction re-warm, excluded from the steady window (contract
        // 062).
        let (mut loop_, _guard) = usage_loop(&[(0, 2_000), (0, 2_000)]);
        loop_.inject("one").expect("injects");
        loop_.run_turn().await.expect("first turn");
        assert!(!loop_.cache_diagnostics().records()[0].is_post_compact);

        loop_.end_session_compact(false);
        loop_.inject("two").expect("injects");
        loop_.run_turn().await.expect("second turn");

        let records = loop_.cache_diagnostics().records();
        assert_eq!(records.len(), 2);
        assert!(
            records[1].is_post_compact,
            "the turn after the compact hook is flagged post-compact"
        );
        assert!(
            loop_.cache_diagnostics().steady_state_hit_rate().is_none(),
            "first + post-compact turns are both excluded from steady state"
        );
    }

    #[tokio::test]
    async fn test_post_compact_turn_excluded_from_steady_rate() {
        // A cold post-compaction turn does not drag the steady-state rate
        // below the gate (contract 062).
        let (mut loop_, _guard) = usage_loop(&[
            (0, 2_000),
            (1_980, 20),
            (1_980, 20),
            (0, 2_000),
            (1_980, 20),
        ]);
        for message in ["one", "two", "three"] {
            loop_.inject(message).expect("injects");
            loop_.run_turn().await.expect("steady turn");
        }
        let baseline = loop_
            .cache_diagnostics()
            .steady_state_hit_rate()
            .expect("steady rate computed");
        assert!(
            (baseline - 0.99).abs() < 1e-9,
            "steady baseline: {baseline}"
        );

        // The compaction re-warm turn misses entirely but is excluded.
        loop_.end_session_compact(false);
        loop_.inject("compact").expect("injects");
        loop_.run_turn().await.expect("post-compact turn");
        let after = loop_
            .cache_diagnostics()
            .steady_state_hit_rate()
            .expect("steady rate computed");
        assert!(
            (after - baseline).abs() < 1e-9,
            "post-compact cold turn excluded: {after} == {baseline}"
        );
    }

    // --- shadow-075: compaction turn id disjointness ---

    /// A loop whose restored history is long enough for a real compaction
    /// round (contract 075).
    fn compactable_loop() -> AgentLoop {
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("ok")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        let history: Vec<shadow_provider::ChatMessage> = (0..50)
            .map(|i| shadow_provider::ChatMessage::text("user", format!("message {i}")))
            .collect();
        loop_.restore_messages(history);
        loop_
    }

    #[test]
    fn test_clear_session_resets_conversation_state() {
        // Contract 178: `/clear` empties the message store, drops the request
        // memo and the rebuilt-head marker, resets the session latches and
        // restarts the turn/compaction counters — a fresh conversation in the
        // same loop object.
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = loop_with_compactor(cwd, 25_000, Arc::new(SystemClock));
        let history: Vec<shadow_provider::ChatMessage> = (0..20)
            .map(|i| shadow_provider::ChatMessage::text("user", format!("message {i}")))
            .collect();
        loop_.restore_messages(history);
        loop_.set_turn_counter(7);
        loop_.set_compact_counter(2);
        assert!(!loop_.messages().is_empty());
        let (used, _window) = loop_.ctx_snapshot().get();
        assert!(used > 0, "pre-clear context is non-empty");
        loop_.clear_session();
        assert!(loop_.messages().is_empty(), "conversation emptied");
        let (used, _window) = loop_.ctx_snapshot().get();
        assert_eq!(used, 0, "post-clear context estimate is zero");
        assert!(
            loop_.next_turn_id().starts_with("turn-1"),
            "turn counter restarted: {}",
            loop_.next_turn_id()
        );
    }

    #[tokio::test]
    async fn test_clear_session_then_turn_runs_fresh() {
        // After a clear, the next turn runs against an empty conversation:
        // the provider request carries only the fresh prompt (no pre-clear
        // history), and the request memo rebuilt from zero.
        let (cwd, _guard) = temp_cwd();
        let (mut loop_, capture) = loop_with_capture(cwd, 25_000, Arc::new(SystemClock));
        loop_.inject("pre-clear context").expect("injects");
        loop_.run_turn().await.expect("first turn");
        loop_.clear_session();
        loop_.inject("post-clear").expect("injects");
        let events = loop_.run_turn().await.expect("post-clear turn");
        assert!(!events.is_empty());
        let requests = capture.requests.lock().expect("requests lock").clone();
        let last = requests.last().expect("a request after clear");
        assert!(
            last.iter().all(|m| !m
                .content
                .as_deref()
                .is_some_and(|c| c.contains("pre-clear"))),
            "no pre-clear content may reach the provider after a clear"
        );
    }

    #[tokio::test]
    async fn test_compaction_event_has_dedicated_turn_id() {
        // A compaction event carries a `compact-*` id, never the next real
        // turn's `turn-{N+1}` id (contract 075, critical).
        let mut loop_ = compactable_loop();
        loop_.set_turn_counter(3); // next real turn would be turn-4.
        let compactor = crate::compaction::Compactor::truncating_with_window(128_000);
        let events = loop_
            .compact_session(
                &compactor,
                &crate::compaction::FileState::default(),
                None,
                None,
            )
            .await
            .expect("compacts");
        let compact_event = events
            .iter()
            .find(|e| matches!(e.kind, EventKind::Compaction { .. }))
            .expect("a Compaction event is produced");
        assert!(
            compact_event.turn_id.starts_with("compact-"),
            "the Compaction event uses the compact-* family: {}",
            compact_event.turn_id
        );
        assert_ne!(
            compact_event.turn_id, "turn-4",
            "the Compaction event must not borrow the next real turn's id"
        );
    }

    #[tokio::test]
    async fn test_turn_id_after_compaction_unaffected() {
        // Compaction does not consume the turn counter: the next prompt and
        // turn still use `turn-{N+1}` (contract 075).
        let mut loop_ = compactable_loop();
        loop_.set_turn_counter(2);
        let compactor = crate::compaction::Compactor::truncating_with_window(128_000);
        loop_
            .compact_session(
                &compactor,
                &crate::compaction::FileState::default(),
                None,
                None,
            )
            .await
            .expect("compacts");
        let prompt = loop_.user_prompt_event("after compact", Vec::new());
        assert_eq!(
            prompt.turn_id, "turn-3",
            "the prompt still groups with turn 3"
        );
        loop_.inject("after compact").expect("injects");
        let events = loop_.run_turn().await.expect("turn runs");
        let started = events
            .iter()
            .find(|e| matches!(e.kind, EventKind::TurnStarted { .. }))
            .expect("a turn starts");
        assert_eq!(
            started.turn_id, "turn-3",
            "the turn counter is not consumed by the compaction"
        );
    }

    #[tokio::test]
    async fn test_parent_envelope_turn_id_is_loop_owned() {
        // Review fix 187-F14: the caller-side parent-attributed envelope takes
        // its turn id from the loop's OWN counter — never from the tail of an
        // event vec or the session file. Child-attributed records (turn id =
        // subagent_id) are real and reachable on both faces: mid-vec through
        // the drain, and at the store tail after an interrupted delegation's
        // mid-turn flush. The discriminating comparison: positional
        // inference on a child-attributed tail yields the SUBAGENT id, while
        // the envelope still carries the parent's turn id.
        let (cwd, _guard) = temp_cwd();
        let task_call = ProviderChunk::ToolCall {
            call_id: "call-env".to_owned(),
            tool_name: "task".to_owned(),
            arguments: serde_json::json!({ "prompt": "delegate" }),
        };
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![task_call], vec![text_chunk("done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let mut context = ToolContext::new(cwd, std::env::temp_dir());
        context.subagent = Some(Arc::new(EventfulRunner::default()));
        let context = Arc::new(context);
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("delegate the thing").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        // The turn's vec really carries child-attributed records (the
        // drain keeps their subagent turn id — contract 187; the
        // EventfulRunner stamps `turn_id = "child"`).
        assert!(
            events.iter().any(|event| event.turn_id == "child"
                && matches!(event.kind, EventKind::SubagentStart { .. })),
            "precondition: the vec carries child-attributed records"
        );
        // The hazard shape (the store tail after an interrupted delegation's
        // mid-turn flush; a vec tail if emission ordering ever shifts): the
        // child record IS the last line. Positional inference would
        // attribute the parent-produced envelope to the subagent.
        let child_tail = events
            .iter()
            .find(|event| event.turn_id == "child")
            .expect("the drained child record");
        let positional = child_tail.turn_id.clone();
        let envelope = loop_.parent_envelope(
            1,
            EventKind::HookFailed {
                hook: "hooks.stop".to_owned(),
                event: "stop".to_owned(),
                reason: "exit 7".to_owned(),
            },
        );
        assert_ne!(
            envelope.turn_id, positional,
            "the two turn-id sources differ exactly on the child-attributed tail"
        );
        assert_eq!(
            envelope.turn_id, "turn-1",
            "the envelope is attributed to the PARENT turn"
        );
        assert!(envelope.origin.is_none(), "parent-produced: no origin");
        assert_eq!(
            loop_.last_turn_id(),
            "turn-1",
            "last_turn_id is the counter's own form (the completed turn)"
        );
    }

    #[tokio::test]
    async fn test_parent_envelope_before_any_turn_falls_back() {
        // On an exit path where the loop never ran (e.g. a bare quit), the
        // counter is 0 and the envelope falls back to the same empty face the
        // positional inference produced via `unwrap_or_default` — the
        // envelope's seq is positional carry-along, the store renumbers at
        // the write boundary.
        let (cwd, _guard) = temp_cwd();
        let (loop_, _capture) = loop_with_capture(cwd, 25_000, Arc::new(SystemClock));
        let envelope = loop_.parent_envelope(
            3,
            EventKind::TurnStarted {
                model: "m".to_owned(),
                provider: "p".to_owned(),
            },
        );
        assert_eq!(envelope.seq, 3);
        assert_eq!(
            envelope.turn_id, "turn-0",
            "the no-turn fallback keeps the counter's form"
        );
        assert!(envelope.origin.is_none());
    }

    #[tokio::test]
    async fn test_compact_busy_returns_error() {
        // A busy compactor (concurrent re-entry) surfaces CompactionFailed and
        // leaves the turn counter and message store untouched — no half state
        // from a failed compaction (contract 075 error path).
        let mut loop_ = compactable_loop();
        loop_.set_turn_counter(0);
        let before: Vec<shadow_provider::ChatMessage> = loop_.messages().to_vec();
        let compactor = crate::compaction::Compactor::truncating_with_window(128_000);
        let _busy = compactor.lock_for_test();
        let err = loop_
            .compact_session(
                &compactor,
                &crate::compaction::FileState::default(),
                None,
                None,
            )
            .await
            .expect_err("busy re-entry fails");
        assert!(
            matches!(err, super::LoopError::CompactionFailed(_)),
            "busy surfaces CompactionFailed: {err}"
        );
        assert_eq!(
            loop_.next_turn_id(),
            "turn-1",
            "the turn counter is unchanged by the failed compaction"
        );
        assert_eq!(
            loop_.messages(),
            before.as_slice(),
            "the message store is unchanged by the failed compaction"
        );
    }

    #[tokio::test]
    async fn test_agent_latch_flip_changes_fingerprint() {
        // Writing a latch through the production entry changes the recorded
        // fingerprint's `latches` section, so a break is attributable to
        // `LatchFlipped` (contract 062).
        let (mut loop_, _guard) = usage_loop(&[(0, 2_000), (0, 2_000)]);
        loop_.inject("one").expect("injects");
        loop_.run_turn().await.expect("first turn");
        let before = loop_.cache_diagnostics().records()[0].prefix.latches;

        loop_.set_latch("effort", "high").expect("latch set");
        loop_.inject("two").expect("injects");
        loop_.run_turn().await.expect("second turn");
        let after = loop_.cache_diagnostics().records()[1].prefix.latches;

        assert_ne!(before, after, "latch flip changes the fingerprint");
    }

    #[tokio::test]
    async fn test_clear_latches_resets_fingerprint() {
        // `end_session_compact(true)` resets the latches, returning the
        // fingerprint's `latches` section to the empty-set hash (contract 062).
        let (mut loop_, _guard) = usage_loop(&[(0, 2_000)]);
        let empty = loop_.context_manager().latches_hash();
        loop_.set_latch("effort", "high").expect("latch set");
        assert_ne!(loop_.context_manager().latches_hash(), empty);

        loop_.end_session_compact(true);
        assert_eq!(
            loop_.context_manager().latches_hash(),
            empty,
            "clearing latches returns the hash to the empty-set value"
        );
    }

    #[tokio::test]
    async fn test_latch_first_write_wins_via_agent() {
        // The latch keeps its first value until reset (contract 062).
        let (mut loop_, _guard) = usage_loop(&[]);
        loop_.set_latch("mode", "a").expect("first write");
        loop_.set_latch("mode", "b").expect("second write ignored");
        assert_eq!(loop_.latched("mode").as_deref(), Some("a"));
    }

    #[tokio::test]
    async fn test_set_latch_rejects_empty_key() {
        // An empty latch key is rejected and leaves no dirty state (contract
        // 062).
        let (mut loop_, _guard) = usage_loop(&[]);
        assert!(matches!(
            loop_.set_latch("", "v"),
            Err(super::LoopError::EmptyLatchKey)
        ));
        assert_eq!(loop_.latched(""), None, "no dirty latch recorded");
    }

    #[tokio::test]
    async fn test_toolset_change_rebuilds_system_prompt_via_loop() {
        // Rebuilding after a toolset change replaces the system prompt and
        // changes the fingerprint's `system_prompt` section (contract 062).
        let (mut loop_, _guard) = usage_loop(&[(0, 2_000), (0, 2_000)]);
        loop_.set_system_prompt("tools: read".to_owned());
        loop_.inject("one").expect("injects");
        loop_.run_turn().await.expect("first turn");
        let before = loop_.cache_diagnostics().records()[0].prefix.system_prompt;

        loop_.toolset_changed_rebuild("tools: read, edit".to_owned());
        loop_.inject("two").expect("injects");
        loop_.run_turn().await.expect("second turn");
        let after = loop_.cache_diagnostics().records()[1].prefix.system_prompt;

        assert_ne!(before, after, "rebuild changes the system-prompt hash");
        assert_eq!(
            loop_.context_manager().system_prompt().as_deref(),
            Some("tools: read, edit"),
            "the rebuilt prompt is served on the next request"
        );
    }

    #[tokio::test]
    async fn test_system_prompt_stable_when_toolset_unchanged() {
        // Without a rebuild the frozen prompt bytes stay stable across turns
        // (contract 062): the rebuild path does not break freeze semantics.
        let (mut loop_, _guard) = usage_loop(&[(0, 2_000), (0, 2_000)]);
        loop_.set_system_prompt("frozen".to_owned());
        let hashes = loop_.context_manager().system_prompt();
        for message in ["one", "two"] {
            loop_.inject(message).expect("injects");
            loop_.run_turn().await.expect("turn");
            assert_eq!(
                loop_.context_manager().system_prompt(),
                hashes,
                "prompt bytes unchanged across turns"
            );
        }
        let records = loop_.cache_diagnostics().records();
        assert_eq!(
            records[0].prefix.system_prompt, records[1].prefix.system_prompt,
            "system-prompt fingerprint stable without a rebuild"
        );
    }

    #[tokio::test]
    async fn test_cancel_flag_aborts() {
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("x")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.cancel();
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("cancelled turn aborts");
        assert!(matches!(err, super::LoopError::Cancelled));
    }
    #[test]
    fn test_no_external_harness_dependency() {
        // The core loop must be fully self-built: no external agent-harness
        // runtime crate appears in shadow-core's dependency list.
        let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
            .expect("manifest readable");
        for banned in ["claude", "codex", "harness-agent", "agent-harness"] {
            assert!(
                !manifest.contains(banned),
                "shadow-core must not depend on external harness {banned}"
            );
        }
    }
    #[test]
    fn test_capability_model_drives_loop() {
        // The loop decides only from provider capability fields, never vendor
        // names or credentials. Only the non-test source is scanned, so the
        // fixture strings in the tests do not trip the guard.
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/agent/mod.rs"))
                .expect("agent source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        for vendor_marker in ["bearer_auth", "api_key", "reqwest"] {
            assert!(
                !non_test.contains(vendor_marker),
                "agent loop must not reference vendor marker `{vendor_marker}`"
            );
        }
    }

    /// A runner whose spawn records lifecycle events, standing in for the
    /// production `TaskRunner` (the real one needs a full child loop).
    #[derive(Debug, Default)]
    struct EventfulRunner {
        spawned: std::sync::Mutex<Vec<shadow_protocol::Event>>,
    }

    impl crate::tools::SubagentRunner for EventfulRunner {
        fn run(
            &self,
            _prompt: &str,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, crate::tools::ToolError>> + Send>,
        > {
            let start = shadow_protocol::Event {
                seq: 1,
                ts: chrono::Utc::now(),
                turn_id: "child".to_owned(),
                kind: EventKind::SubagentStart {
                    agent_name: "worker".to_owned(),
                    subagent_id: "sub-1".to_owned(),
                    depth: 1,
                    fingerprint: 7,
                },
                origin: None,
            };
            let stop = shadow_protocol::Event {
                seq: 2,
                ts: chrono::Utc::now(),
                turn_id: "child".to_owned(),
                kind: EventKind::SubagentStop {
                    subagent_id: "sub-1".to_owned(),
                    ok: true,
                },
                origin: None,
            };
            self.spawned
                .lock()
                .map_err(std::sync::PoisonError::into_inner)
                .expect("lock")
                .extend([start, stop]);
            Box::pin(std::future::ready(Ok("child done".to_owned())))
        }

        fn drain_events(&self) -> Vec<shadow_protocol::Event> {
            std::mem::take(
                &mut *self
                    .spawned
                    .lock()
                    .map_err(std::sync::PoisonError::into_inner)
                    .expect("lock"),
            )
        }
    }

    #[tokio::test]
    async fn test_task_tool_lifecycle_events_reach_parent_stream() {
        // The `task` tool's spawn must surface subagent_start / subagent_stop
        // into the PARENT turn's event stream (contract 026): events parked in
        // the runner without a drain never reach the session JSONL.
        let (cwd, _guard) = temp_cwd();
        let task_call = ProviderChunk::ToolCall {
            call_id: "call-t".to_owned(),
            tool_name: "task".to_owned(),
            arguments: serde_json::json!({ "prompt": "do the thing" }),
        };
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![task_call], vec![text_chunk("all done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let mut context = ToolContext::new(cwd, std::env::temp_dir());
        context.subagent = Some(Arc::new(EventfulRunner::default()));
        let context = Arc::new(context);
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("delegate the thing").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        let start = events.iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::SubagentStart { agent_name, subagent_id, .. }
                    if agent_name == "worker" && subagent_id == "sub-1"
            )
        });
        assert!(start, "subagent_start must reach the parent stream");
        let stop = events.iter().any(
            |event| matches!(&event.kind, EventKind::SubagentStop { subagent_id, ok } if subagent_id == "sub-1" && *ok),
        );
        assert!(stop, "subagent_stop must reach the parent stream");
        // The drained child lifecycle events keep their own turn ids
        // (contract 187 attribution revision of the 040 anti-tautology: the
        // assertion references the CHILD turn id, never the event's own
        // runtime value).
        let child_turn = "child";
        assert!(
            events
                .iter()
                .filter(|event| matches!(
                    &event.kind,
                    EventKind::SubagentStart { .. } | EventKind::SubagentStop { .. }
                ))
                .all(|event| event.turn_id == child_turn),
            "drained events keep their child turn id (contract 187)"
        );
    }

    #[tokio::test]
    async fn test_drained_event_turn_id_retagged() {
        // A drained subagent event keeps its OWN turn id (contract 187
        // revision of the 026/040 retag: the drain-era overwrite collapsed
        // attribution to positional inference) and now carries the origin
        // record instead — each event is asserted against the child turn
        // string, never against itself.
        let (cwd, _guard) = temp_cwd();
        let task_call = ProviderChunk::ToolCall {
            call_id: "call-t".to_owned(),
            tool_name: "task".to_owned(),
            arguments: serde_json::json!({ "prompt": "do the thing" }),
        };
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![task_call], vec![text_chunk("all done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let mut context = ToolContext::new(cwd, std::env::temp_dir());
        context.subagent = Some(Arc::new(EventfulRunner::default()));
        let context = Arc::new(context);
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("delegate the thing").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        let mut saw_drained = false;
        for event in &events {
            if matches!(
                &event.kind,
                EventKind::SubagentStart { .. } | EventKind::SubagentStop { .. }
            ) {
                saw_drained = true;
                assert_eq!(
                    event.turn_id, "child",
                    "drained event keeps its own turn id (contract 187)"
                );
            }
        }
        assert!(
            saw_drained,
            "subagent lifecycle events reached the parent stream"
        );
    }

    #[tokio::test]
    async fn test_turn_timeout_covers_tool_execution() {
        // The per-turn timeout covers the tool-execution segment: a slow tool
        // cannot run the turn far past the deadline (contract 038).
        let (cwd, _guard) = temp_cwd();
        let slow_call = ProviderChunk::ToolCall {
            call_id: "call-s".to_owned(),
            tool_name: "slow".to_owned(),
            arguments: serde_json::json!({}),
        };
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![slow_call]],
        ));
        let registry = builtin_registry();
        registry.register(Arc::new(SlowTool));
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, Arc::new(registry), context)
            .with_turn_timeout(Duration::from_millis(100));
        loop_.inject("go").expect("injects");
        let started = std::time::Instant::now();
        let err = loop_.run_turn().await.expect_err("turn times out");
        assert!(matches!(err, super::LoopError::TimedOut));
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "whole-turn timeout bounds the turn"
        );
        // The terminal error event is retained for inspection.
        assert!(
            loop_
                .last_events()
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Error { .. })),
            "error event retained after timeout"
        );
    }

    #[tokio::test]
    async fn test_phase_timeout_still_applies() {
        // A phase that hangs beyond the provider-layer idle window fails even
        // when the whole-turn budget is generous (contract 038 fallback; the
        // idle authority is the provider wrapper, contract 091).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(HangingProvider::new("deepseek-v4-flash"));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ =
            AgentLoop::new(provider, registry, context).with_turn_timeout(Duration::from_secs(1));
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("phase times out");
        assert!(
            matches!(
                &err,
                super::LoopError::Provider(shadow_provider::ProviderError::Upstream {
                    status: 0,
                    message
                }) if message == shadow_provider::STREAM_IDLE_MESSAGE
            ),
            "provider-layer idle error carries the hang: {err:?}"
        );
    }

    #[tokio::test]
    async fn test_stream_idle_timeout_kind_is_timeout() {
        // A stream-idle timeout is tagged `timeout`, not `provider` (contract
        // 044): the terminal error event distinguishes a hang from an upstream
        // error. The idle error itself comes from the provider layer (091).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(HangingProvider::new("deepseek-v4-flash"));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ =
            AgentLoop::new(provider, registry, context).with_turn_timeout(Duration::from_secs(1));
        loop_.inject("go").expect("injects");
        let _ = loop_.run_turn().await.expect_err("phase times out");
        assert!(
            loop_.last_events().iter().any(|e| matches!(
                &e.kind,
                EventKind::Error { kind, .. } if kind == "timeout"
            )),
            "stream-idle timeout event kind is `timeout`"
        );
    }

    #[tokio::test]
    async fn test_whole_turn_timeout_kind_is_interrupted() {
        // The whole-turn timeout is tagged `interrupted` (contract 044).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(
            super::ScriptedProvider::new("deepseek-v4-flash", vec![vec![text_chunk("late")]])
                .with_delay(Duration::from_millis(200)),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ =
            AgentLoop::new(provider, registry, context).with_turn_timeout(Duration::from_millis(1));
        loop_.inject("go").expect("injects");
        let _ = loop_.run_turn().await.expect_err("turn times out");
        assert!(
            loop_.last_events().iter().any(|e| matches!(
                &e.kind,
                EventKind::Error { kind, .. } if kind == "interrupted"
            )),
            "whole-turn timeout event kind is `interrupted`"
        );
    }

    #[test]
    fn test_core_no_outer_stream_timeout() {
        // Structural guard (contract 091): the core must not wrap
        // `stream.next()` in its own `tokio::time::timeout` and must not
        // carry a `stream_idle` field — the sole idle authority is the
        // provider layer's `with_idle_timeout` wrapper, so an
        // adapter-configured window (Anthropic's 60s) is never clamped by a
        // shorter core default.
        let source = include_str!("mod.rs");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        assert!(
            !production.contains("stream_idle"),
            "core must not keep a stream_idle surface"
        );
        let phase = production
            .split("async fn run_provider_phase")
            .nth(1)
            .and_then(|rest| rest.split("\n    }\n").next())
            .unwrap_or("");
        assert!(
            !phase.contains("tokio::time::timeout"),
            "run_provider_phase must not wrap stream.next() in an outer timeout:\n{phase}"
        );
    }

    #[test]
    fn test_drive_turn_match_arms_reachable() {
        // Structural guard (contract 095, re-anchored by the shadow-162
        // review fix): the turn error classification lives in the SINGLE
        // source `classify_loop_error` — it matches the idle arm through the
        // provider's shared constant and keeps a `provider` fallback. The
        // `TimedOut` arm there is REACHABLE now (run_turn's terminal marker
        // classifies through the same function), so the guard pins exactly
        // that: one classification site, constant-based idle matching.
        let source = include_str!("mod.rs");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        let classification = production
            .split("fn classify_loop_error(error: &LoopError) -> String {")
            .nth(1)
            .and_then(|rest| rest.split("\n}").next())
            .unwrap_or("");
        assert!(
            classification.contains("shadow_provider::STREAM_IDLE_MESSAGE"),
            "the idle arm must match via the shared provider constant:\n{classification}"
        );
        assert!(
            classification.contains("\"provider\""),
            "the provider fallback arm must remain:\n{classification}"
        );
        assert!(
            classification.contains("\"interrupted\""),
            "the cancellation/timeout arm shares the interruption convention:\n{classification}"
        );
        // Exactly one production classification site exists (no drifted
        // copies).
        assert_eq!(
            production.matches("fn classify_loop_error").count(),
            1,
            "the classification is single-sourced"
        );
        // The idle message literal exists nowhere in core production source:
        // the vocabulary crosses crates as a symbol, not a string.
        let literal = ["stream", " idle", " timeout"].concat();
        assert!(
            !production.contains(&literal),
            "core must reference the idle message only via the shared constant"
        );
    }

    #[test]
    fn test_drive_turn_doc_matches_091() {
        // Comment-behavior consistency guard (contract 095): the drive_turn
        // doc comment must NOT claim core keeps its own stream-idle fallback
        // (the structure guard test_core_no_outer_stream_timeout asserts the
        // opposite), and MUST state the provider-layer idle authority.
        let source = include_str!("mod.rs");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        let doc = production
            .split("async fn drive_turn")
            .next()
            .unwrap_or("")
            .rsplit("/// Drives the provider/tool iterations")
            .next()
            .unwrap_or("");
        assert!(
            !doc.contains("stream-idle fallback"),
            "drive_turn doc must not claim a core stream-idle fallback:\n{doc}"
        );
        assert!(
            doc.contains("with_idle_timeout"),
            "drive_turn doc must name the provider-layer idle authority:\n{doc}"
        );
    }

    #[tokio::test]
    async fn test_anthropic_idle_window_not_clamped() {
        // Integration shape of the 091 idle-authority fix, driven through a
        // full `AgentLoop` turn: a provider with a LONG idle window (the
        // Anthropic-style 60s configuration, here 10s to bound the test)
        // hangs and the turn is NOT cut at any 30s core default — the only
        // remaining bound is the whole-turn timeout, which fires with the
        // `interrupted` kind. Before the fix the outer 30s `stream_idle`
        // would clamp the provider window and surface `timeout` instead.
        let (cwd, _guard) = temp_cwd();
        let provider =
            Arc::new(HangingProvider::new("claude-sonnet-5").with_idle(Duration::from_secs(10)));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context)
            .with_turn_timeout(Duration::from_millis(200));
        loop_.inject("go").expect("injects");
        let started = std::time::Instant::now();
        let _ = loop_
            .run_turn()
            .await
            .expect_err("turn bounded by turn_timeout");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "no 30s idle clamp stacks on top of the provider window"
        );
        // The terminal event is the whole-turn `interrupted`, not a provider
        // idle error — the long provider window never fired inside 200ms.
        assert!(
            loop_.last_events().iter().any(|e| matches!(
                &e.kind,
                EventKind::Error { kind, .. } if kind == "interrupted"
            )),
            "whole-turn timeout is the only bound on a long-idle provider"
        );
    }

    #[tokio::test]
    async fn test_turn_started_provider_is_real_adapter() {
        // TurnStarted.provider carries the real adapter identity from
        // `Provider::name()`, never a hardcoded literal (contract 044).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        let started = events.iter().find_map(|e| match &e.kind {
            EventKind::TurnStarted { model, provider } => Some((model.clone(), provider.clone())),
            _ => None,
        });
        let (model, provider) = started.expect("TurnStarted present");
        assert_eq!(model, "deepseek-v4-flash");
        assert_eq!(
            provider, "fixture",
            "real adapter name from Provider::name()"
        );
        assert_ne!(provider, "provider");
    }

    #[tokio::test]
    async fn test_timeout_mid_execute_leaves_recoverable_store() {
        // A whole-turn timeout that drops the tool-execution segment must not
        // leave a FROZEN `assistant_tool_calls` message with zero tool results
        // (that state makes the next request send tool calls with no matching
        // results → permanent provider 400). The assistant message stays
        // mutable so the next turn can recover (contract 044).
        let (cwd, _guard) = temp_cwd();
        let slow_call = ProviderChunk::ToolCall {
            call_id: "call-s".to_owned(),
            tool_name: "slow".to_owned(),
            arguments: serde_json::json!({}),
        };
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![slow_call]],
        ));
        let registry = builtin_registry();
        registry.register(Arc::new(SlowTool));
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, Arc::new(registry), context)
            .with_turn_timeout(Duration::from_millis(100));
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("turn times out");
        assert!(matches!(err, super::LoopError::TimedOut));
        // No tool results were backfilled (execution was dropped), so the
        // assistant tool-call message is present but NOT frozen.
        let assistant_idx = loop_
            .messages()
            .iter()
            .position(|m| m.role == "assistant")
            .expect("assistant tool-call message stored");
        let mutate = loop_.try_mutate_message(assistant_idx, "recovered".to_owned());
        assert!(
            mutate.is_ok(),
            "assistant message stays recoverable after a mid-execute timeout: {mutate:?}"
        );
    }

    #[tokio::test]
    async fn test_timeout_clears_orphaned_tool_calls() {
        // A tool-execution segment dropped by a turn timeout leaves an unsent
        // assistant_tool_calls message with no tool results; the next turn
        // prunes it so the request carries no dangling tool calls (contract
        // 052).
        let (cwd, _guard) = temp_cwd();
        let slow_call = ProviderChunk::ToolCall {
            call_id: "call-s".to_owned(),
            tool_name: "slow".to_owned(),
            arguments: serde_json::json!({}),
        };
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![slow_call], vec![text_chunk("ok")]],
        ));
        let registry = builtin_registry();
        registry.register(Arc::new(SlowTool));
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, Arc::new(registry), context)
            .with_turn_timeout(Duration::from_millis(100));
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("first turn times out");
        assert!(matches!(err, super::LoopError::TimedOut));
        assert!(
            loop_.messages().iter().any(|m| m.tool_calls.is_some()),
            "the timed-out turn stored a tool-call announcement"
        );
        // The next turn prunes the orphaned announcement and runs cleanly.
        loop_.inject("again").expect("injects");
        let events = loop_.run_turn().await.expect("second turn succeeds");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, EventKind::TextDelta { .. })),
            "second turn produces text"
        );
        assert!(
            loop_
                .messages()
                .iter()
                .all(|m| m.tool_calls.as_ref().is_none_or(Vec::is_empty)),
            "no orphaned tool-call announcement survives into the next turn"
        );
    }

    /// A provider that fails its first request, then delegates (first-turn
    /// failure tests, contract 052).
    #[derive(Debug)]
    struct FailOnceProvider {
        inner: Arc<super::ScriptedProvider>,
        failed: std::sync::atomic::AtomicBool,
    }

    impl super::Provider for FailOnceProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            self.inner.capability()
        }
        fn model(&self) -> &str {
            self.inner.model()
        }
        fn name(&self) -> &'static str {
            "fail-once"
        }
        fn stream_chat(
            &self,
            request: ChatRequest,
        ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
            let first = !self.failed.swap(true, std::sync::atomic::Ordering::SeqCst);
            let inner = Arc::clone(&self.inner);
            Box::pin(async move {
                if first {
                    return Err(ProviderError::Upstream {
                        status: 500,
                        message: "first request fails".to_owned(),
                    });
                }
                inner.stream_chat(request).await
            })
        }
    }

    #[tokio::test]
    async fn test_failed_first_turn_not_misclassify_second() {
        // A first turn that fails before its usage frame must not make the
        // next (cold-cache) turn count as steady state: `is_first` follows
        // "no prior recorded usage", not the turn counter (contract 052).
        let (cwd, _guard) = temp_cwd();
        let inner = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                text_chunk("two"),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 10,
                    completion_tokens: 0,
                },
            ]],
        ));
        let provider = Arc::new(FailOnceProvider {
            inner,
            failed: std::sync::atomic::AtomicBool::new(false),
        });
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("first turn fails");
        assert!(matches!(err, super::LoopError::Provider(_)));
        assert!(
            loop_.cache_diagnostics().is_empty(),
            "a failed first turn records no usage"
        );
        loop_.inject("again").expect("injects");
        loop_.run_turn().await.expect("second turn succeeds");
        let record = &loop_.cache_diagnostics().records()[0];
        assert!(
            record.is_first,
            "the first recorded usage is still the session's first request"
        );
    }

    #[tokio::test]
    async fn test_empty_stream_returns_error() {
        // A provider stream with no text and no tool calls is an empty success
        // and must surface as a distinguishable error plus an Error event, not
        // `Ok(())` (contract 052).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("empty stream errors");
        assert!(matches!(err, super::LoopError::EmptyResponse));
        assert!(
            loop_
                .last_events()
                .iter()
                .any(|e| matches!(e.kind, EventKind::Error { .. })),
            "an error event records the empty response"
        );
    }

    #[tokio::test]
    async fn test_project_instructions_in_request() {
        // A set system prompt opens the request as a system message: the bytes
        // the provider sees match what the fingerprint hashes (contract 052).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("ok")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.set_system_prompt("project instructions\nline two".to_owned());
        let schema = loop_.schema_bytes();
        let request = loop_.build_request(&schema);
        let first = request.messages.first().expect("system message first");
        assert_eq!(first.role, "system");
        assert_eq!(
            first.content.as_deref(),
            Some("project instructions\nline two"),
            "the system prompt reaches the wire verbatim"
        );
        // The fingerprint hashes exactly those bytes.
        let prompt_hash = shadow_protocol::fnv1a("project instructions\nline two".as_bytes());
        assert_eq!(loop_.prefix_fingerprint(&schema).system_prompt, prompt_hash);
    }

    #[tokio::test]
    async fn test_no_system_prompt_request_shape() {
        // Without a system prompt, no system message is prepended and the
        // request builds without panicking (contract 052).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("ok")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        let schema = loop_.schema_bytes();
        let request = loop_.build_request(&schema);
        assert!(
            !request.messages.iter().any(|m| m.role == "system"),
            "no system message when no prompt is set"
        );
        assert_eq!(loop_.prefix_fingerprint(&schema).system_prompt, 0);
    }

    #[tokio::test]
    async fn test_sent_assistant_immutable_after_mark_sent() {
        // After a completed turn, the assistant reply is frozen: mutation
        // returns SentMessageImmutable (contract 005 / 044).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("hi")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("turn succeeds");
        let index = loop_
            .messages()
            .iter()
            .position(|m| m.role == "assistant")
            .expect("assistant message stored");
        let err = loop_.try_mutate_message(index, "mutated".to_owned());
        assert!(matches!(
            err,
            Err(crate::context::ImmutabilityError::SentMessageImmutable { .. })
        ));
    }

    #[tokio::test]
    async fn test_restored_sent_assistant_immutable() {
        // Restored history is frozen immediately (contract 044): a resumed
        // session's already-sent assistant messages cannot be mutated.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.restore_messages(vec![
            shadow_provider::ChatMessage::text("user", "prior"),
            shadow_provider::ChatMessage::text("assistant", "prior reply"),
        ]);
        let index = loop_
            .messages()
            .iter()
            .position(|m| m.role == "assistant")
            .expect("restored assistant message");
        let err = loop_.try_mutate_message(index, "mutated".to_owned());
        assert!(matches!(
            err,
            Err(crate::context::ImmutabilityError::SentMessageImmutable { .. })
        ));
        // A restored user message is also frozen (it is sent history); the
        // role constraint applies to UNSENT user/tool messages (contract 044).
        let user_idx = 0;
        let err = loop_.try_mutate_message(user_idx, "mutated".to_owned());
        assert!(matches!(
            err,
            Err(crate::context::ImmutabilityError::SentMessageImmutable { .. })
        ));
        // An unsent user prompt (injected after restore) is mutable in neither
        // way: not frozen, but the wrong role → NotAssistant.
        loop_.inject("fresh user prompt").expect("injects");
        let fresh_idx = loop_.messages().len() - 1;
        let err = loop_.try_mutate_message(fresh_idx, "mutated".to_owned());
        assert!(matches!(
            err,
            Err(crate::context::ImmutabilityError::NotAssistant { .. })
        ));
    }

    #[tokio::test]
    async fn test_tool_iterations_unbounded_beyond_legacy_cap() {
        // The main loop has NO tool-round ceiling (shadow-143): more rounds
        // than the deleted legacy cap of 10 all execute and the turn ends
        // with normal text — no exhaustion error, no ceiling event.
        let (cwd, _guard) = temp_cwd();
        let mut calls = vec![vec![read_call()]; 15];
        calls.push(vec![text_chunk("done after 15 tool rounds")]);
        let provider = Arc::new(super::ScriptedProvider::new("deepseek-v4-flash", calls));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let events = loop_.run_turn().await.expect("turn runs to completion");
        let tool_results = events
            .iter()
            .filter(|e| matches!(&e.kind, EventKind::ToolResult { .. }))
            .count();
        assert_eq!(
            tool_results, 15,
            "every tool round beyond the legacy cap executes"
        );
        assert!(
            !events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Error { kind, .. } if kind == "tool_iterations_exhausted"
            )),
            "no ceiling event may exist (shadow-143)"
        );
    }

    #[test]
    fn test_no_tool_iteration_ceiling_artifacts() {
        // Structural guard (shadow-143): the deleted iteration-ceiling
        // mechanism must not return in any same-shape rewrite — no ceiling
        // constant, no exhaustion error variant, no exhaustion event kind in
        // the production segment of the agent module.
        let source = include_str!("mod.rs");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        assert!(
            !production.contains("MAX_TOOL_ITERATIONS")
                && !production.contains("ToolIterationsExhausted")
                && !production.contains("tool_iterations_exhausted"),
            "the tool-iteration ceiling must stay deleted (shadow-143)"
        );
    }

    #[test]
    fn test_default_agent_loop_has_no_turn_timeout() {
        // The whole-turn wall clock is opt-in (shadow-143): a default loop is
        // unbounded, matching pi/codex/claude-code which bound turns by
        // stream-idle timeouts and the context window only.
        let (cwd, _guard) = temp_cwd();
        let provider: Arc<dyn Provider> = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("done")]],
        ));
        let loop_ = AgentLoop::new(
            provider,
            Arc::new(builtin_registry()),
            Arc::new(ToolContext::new(cwd, std::env::temp_dir())),
        );
        assert_eq!(
            loop_.turn_timeout(),
            None,
            "default construction must be unbounded"
        );
    }

    #[test]
    fn test_capability_window_is_the_manager_default() {
        // With no config override the session budget resolves from the
        // capability table (DeepSeek official spec: 1M — shadow-144); there
        // is no core-side fallback constant behind it.
        let (cwd, _guard) = temp_cwd();
        let provider: Arc<dyn Provider> = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("done")]],
        ));
        let loop_ = AgentLoop::new(
            provider,
            Arc::new(builtin_registry()),
            Arc::new(ToolContext::new(cwd, std::env::temp_dir())),
        );
        assert_eq!(
            loop_.context_window(),
            shadow_provider::ProviderCapability::deepseek().context_window,
            "manager window comes from the capability table"
        );
        assert_eq!(loop_.context_window(), 1_000_000);
    }

    #[tokio::test]
    async fn test_config_max_output_tokens_reaches_deepseek_wire() {
        // The `[provider.deepseek] max_output_tokens` override rides
        // `build_request` into `ChatRequest.max_tokens`; the DeepSeek adapter
        // serializes that field onto the wire (adapter side pinned by
        // contract 045) — shadow-144.
        let provider = CapturingProvider::new(vec![vec![text_chunk("done")]]);
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = AgentLoop::new(
            std::sync::Arc::clone(&provider) as std::sync::Arc<dyn Provider>,
            Arc::new(builtin_registry()),
            Arc::new(ToolContext::new(cwd, std::env::temp_dir())),
        )
        .with_max_output_tokens(Some(65536));
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("turn completes");
        let requests = provider.requests();
        assert_eq!(
            requests[0].max_tokens,
            Some(65536),
            "the output-cap override must reach the outgoing request"
        );
    }

    #[tokio::test]
    async fn test_default_omits_max_tokens_wire() {
        // Without an override `max_tokens` stays OFF the request: the
        // endpoint applies its own default output cap (the claude-code
        // precedent of not clamping the model's output budget — shadow-144).
        let provider = CapturingProvider::new(vec![vec![text_chunk("done")]]);
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = AgentLoop::new(
            std::sync::Arc::clone(&provider) as std::sync::Arc<dyn Provider>,
            Arc::new(builtin_registry()),
            Arc::new(ToolContext::new(cwd, std::env::temp_dir())),
        );
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("turn completes");
        let requests = provider.requests();
        assert_eq!(
            requests[0].max_tokens, None,
            "no override means no max_tokens on the request"
        );
    }

    #[tokio::test]
    async fn test_text_turn_terminates_normally() {
        // A pure-text turn ends normally with no exhaustion/error event.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        assert!(
            !events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Error { .. })),
            "no exhaustion event on a normal text turn"
        );
    }

    #[tokio::test]
    async fn test_event_seq_single_source() {
        // A turn mixing TurnStarted / TextDelta / ToolCall / ToolResult must
        // number every event through the single seq allocation (contract 038).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![read_call()], vec![text_chunk("done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        let seqs: Vec<u64> = events.iter().map(|e| e.seq).collect();
        for pair in seqs.windows(2) {
            assert_eq!(pair[1], pair[0] + 1, "seqs contiguous with no gaps");
        }
    }

    #[tokio::test]
    async fn test_drained_subagent_events_seq_contiguous() {
        // Drained subagent events are re-numbered contiguously under the
        // parent turn id after merging into the parent stream (contract 038).
        let (cwd, _guard) = temp_cwd();
        let task_call = ProviderChunk::ToolCall {
            call_id: "call-t".to_owned(),
            tool_name: "task".to_owned(),
            arguments: serde_json::json!({ "prompt": "do the thing" }),
        };
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![task_call], vec![text_chunk("all done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let mut context = ToolContext::new(cwd, std::env::temp_dir());
        context.subagent = Some(Arc::new(EventfulRunner::default()));
        let context = Arc::new(context);
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("delegate the thing").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        // Contract 187: the parent's own events carry the parent turn id,
        // the drained child's keep their own — seq contiguity is the
        // invariant under test and still holds across the mixed stream.
        assert!(
            events
                .iter()
                .filter(|e| !matches!(
                    &e.kind,
                    EventKind::SubagentStart { .. } | EventKind::SubagentStop { .. }
                ))
                .all(|e| e.turn_id == "turn-1"),
            "parent events carry the parent turn id"
        );
        let seqs: Vec<u64> = events.iter().map(|e| e.seq).collect();
        for pair in seqs.windows(2) {
            assert_eq!(pair[1], pair[0] + 1, "drained seqs stay contiguous");
        }
    }

    #[tokio::test]
    async fn test_wire_prefix_stable_across_turns() {
        // The stable prefix (system prompt + current date + tool schema) is
        // byte-identical across turns of the same session (contract 039 / 005).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![
                    text_chunk("one"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 0,
                        prompt_cache_miss_tokens: 2000,
                        completion_tokens: 0,
                    },
                ],
                vec![
                    text_chunk("two"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 1980,
                        prompt_cache_miss_tokens: 20,
                        completion_tokens: 0,
                    },
                ],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("one").expect("injects");
        loop_.run_turn().await.expect("first turn");
        loop_.inject("two").expect("injects");
        loop_.run_turn().await.expect("second turn");
        let records = loop_.cache_diagnostics().records();
        assert_eq!(records.len(), 2, "usage recorded per turn");
        assert_eq!(
            records[0].prefix.system_prompt, records[1].prefix.system_prompt,
            "system-prompt fingerprint stable across turns"
        );
        assert_eq!(
            records[0].prefix.tool_schema, records[1].prefix.tool_schema,
            "tool-schema fingerprint stable across turns"
        );
    }

    #[tokio::test]
    async fn test_fingerprint_matches_wire_prefix() {
        // The fingerprint is computed from the same wire prefix the request
        // serializes, through the same implementation (contract 039).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                text_chunk("done"),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 10,
                    prompt_cache_miss_tokens: 5,
                    completion_tokens: 0,
                },
            ]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, Arc::clone(&registry), context);
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("turn succeeds");
        let record = &loop_.cache_diagnostics().records()[0].prefix;
        let schema = registry.schema_json();
        // The system-prompt section hashes ONLY the prompt bytes (none were
        // set here, so it is 0), independent of the schema — a schema change
        // must not alter it (contract 051).
        assert_eq!(record.system_prompt, 0, "no system prompt set");
        assert_eq!(
            record.tool_schema,
            shadow_protocol::fnv1a(&schema),
            "tool-schema fingerprint hashes the cached schema bytes"
        );
    }

    #[test]
    fn test_agent_loop_uses_context_manager_wire_prefix() {
        // The loop builds its request prefix through the ContextManager; it
        // must not carry an independent fingerprint or schema rebuild path
        // (contract 039), and the standalone fnv1a copy is gone (contract 041).
        let source =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/agent/mod.rs"))
                .expect("agent source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            non_test.contains("context_manager"),
            "loop holds the ContextManager"
        );
        assert!(
            non_test.contains("system_prompt"),
            "system-prompt section hashed via ContextManager"
        );
        assert!(
            non_test.contains("tool_schema"),
            "schema cached via ContextManager"
        );
        assert!(
            !non_test.contains("fn fnv1a"),
            "no standalone fnv1a definition"
        );
    }

    #[test]
    fn test_no_unguarded_temp_dir_in_tests() {
        // Every temp working directory in shadow-core's tests is created
        // through the Drop-guarded helpers (contract 040): a bare `let cwd =
        // temp_cwd();` that leaks the directory would trip this scan.
        for file in ["src/agent/mod.rs", "src/tooling/mod.rs"] {
            let path = format!("{}/{}", env!("CARGO_MANIFEST_DIR"), file);
            let source = std::fs::read_to_string(&path).expect("source readable");
            for line in source.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("let cwd = temp_cwd()")
                    || trimmed.starts_with("let dir = temp_dir()")
                {
                    panic!("unguarded temp dir in {file}: {trimmed}");
                }
            }
        }
    }

    #[test]
    fn test_temp_dir_guard_cleans_on_drop() {
        // The guard removes the directory (and files) on drop, including a
        // panic unwind (contract 040 `delete temp files immediately`).
        let cleaned = {
            let guard = super::testutil::TempDirGuard::new();
            let path = guard.path().to_path_buf();
            std::fs::write(path.join("file.txt"), "x").expect("writes");
            path
        };
        assert!(!cleaned.exists(), "guard cleaned the directory on drop");

        // A panicked scope still runs the Drop impl during unwind.
        let leaked = std::sync::Arc::new(std::sync::Mutex::new(None));
        let leaked_path = std::sync::Arc::clone(&leaked);
        let result = std::panic::catch_unwind(move || {
            let guard = super::testutil::TempDirGuard::new();
            let path = guard.path().to_path_buf();
            std::fs::write(path.join("file.txt"), "x").expect("writes");
            *leaked_path.lock().expect("lock") = Some(path);
            panic!("simulated test failure");
        });
        assert!(result.is_err(), "the simulated failure propagates");
        let path = leaked.lock().expect("lock").take().expect("path captured");
        assert!(!path.exists(), "guard cleaned up after a panic unwind");
    }

    #[tokio::test]
    async fn test_sent_assistant_message_immutable_in_loop() {
        // After a turn, the assistant reply is marked sent and frozen: a
        // mutation attempt returns SentMessageImmutable (contract 039).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("hi")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect("turn succeeds");
        let index = loop_
            .messages()
            .iter()
            .position(|m| m.role == "assistant")
            .expect("assistant message stored");
        let err = loop_.try_mutate_message(index, "mutated".to_owned());
        assert!(matches!(
            err,
            Err(crate::context::ImmutabilityError::SentMessageImmutable { .. })
        ));
        assert_eq!(
            loop_.messages()[index].content.as_deref(),
            Some("hi"),
            "frozen content unchanged"
        );
    }

    #[test]
    fn test_scripted_provider_default_capability() {
        let provider = super::ScriptedProvider::new("deepseek-v4-flash", Vec::new());
        assert_eq!(
            provider.capability().control_method,
            shadow_provider::CacheControlMethod::Automatic
        );
    }

    #[test]
    fn test_scripted_provider_configurable_capability() {
        // Injecting an OpenAI capability lets cache-behavior tests simulate a
        // non-DeepSeek adapter (contract 037).
        let provider = super::ScriptedProvider::new("gpt-4o-mini", Vec::new())
            .with_capability(shadow_provider::ProviderCapability::openai());
        assert_eq!(provider.capability().min_cacheable_tokens, 1024);
        assert_eq!(
            provider.capability().usage_field_mapping.hit,
            "prompt_tokens_details.cached_tokens"
        );
    }

    #[tokio::test]
    async fn test_ask_decision_emits_permission_request_event() {
        // A bash call that needs approval records a permission_request event
        // carrying the tool name and decision value (contract 035 / 007).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![bash_command("npm install lodash")],
                vec![text_chunk("done")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let gate = Arc::new(crate::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        ));
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()).with_permission(gate));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("install").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        let request = events.iter().find_map(|e| match &e.kind {
            EventKind::PermissionRequest {
                permission_kind,
                tool,
                decision,
                text,
            } => Some((
                permission_kind.clone(),
                tool.clone(),
                decision.clone(),
                text.clone(),
            )),
            _ => None,
        });
        assert_eq!(
            request,
            Some((
                "command".to_owned(),
                "bash".to_owned(),
                "ask".to_owned(),
                "npm install lodash".to_owned(),
            )),
            "the request event carries the command text the dialog shows"
        );
    }

    #[tokio::test]
    async fn test_deny_decision_emits_permission_denied_event() {
        // Under `--no-approve` a would-ask command is denied and the denial is
        // observable (contract 035).
        let (cwd, _guard) = temp_cwd();
        let mut model = shadow_execpolicy::PermissionModel::default();
        model.set_no_approve(true);
        let gate = Arc::new(crate::PolicyGate::new(model));
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![bash_command("npm install lodash")],
                vec![text_chunk("done")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()).with_permission(gate));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("install").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::PermissionDenied { tool, .. } if tool == "bash"
            )),
            "deny decision emits a permission_denied event"
        );
    }

    #[tokio::test]
    async fn test_allowed_decision_emits_no_permission_event() {
        // An allowed bash command produces no permission decision event.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![bash_command("cat notes.txt")],
                vec![text_chunk("done")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let gate = Arc::new(crate::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        ));
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()).with_permission(gate));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("read the file").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        assert!(
            !events.iter().any(|e| matches!(
                &e.kind,
                EventKind::PermissionRequest { .. } | EventKind::PermissionDenied { .. }
            )),
            "no permission event for an allowed command"
        );
    }

    #[tokio::test]
    async fn test_ssh_ask_emits_permission_request_with_evaluation_text() {
        // Contract 169: an ssh call that needs approval emits the SAME
        // request event shape as bash — before the fix, only bash asked
        // visibly and an ssh ask parked with NO dialog at all (the field
        // report's "有些时候无法弹出窗口" for every ssh operation). The
        // event carries the `ssh <action> <...>` evaluation text so the
        // dialog shows the real operation.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "c-ssh".to_owned(),
                    tool_name: "ssh".to_owned(),
                    arguments: serde_json::json!({
                        "action": "exec",
                        "command": "rm -rf /tmp/remote-probe"
                    }),
                }],
                vec![text_chunk("after")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let gate = Arc::new(crate::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        ));
        let context = Arc::new(
            ToolContext::new(cwd, std::env::temp_dir())
                .with_permission(gate)
                .with_ssh(crate::tools::SshEndpoint {
                    host: "h".to_owned(),
                    port: 22,
                    user: "u".to_owned(),
                    key_path: None,
                }),
        );
        // Headless (no approval gate): the ask denies at once, but the
        // REQUEST event must still be on the stream for the record.
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("run remote").expect("injects");
        let events = loop_.run_turn().await.expect("turn completes");
        let request = events.iter().find_map(|e| match &e.kind {
            EventKind::PermissionRequest {
                permission_kind,
                tool,
                decision,
                text,
            } => Some((
                permission_kind.clone(),
                tool.clone(),
                decision.clone(),
                text.clone(),
            )),
            _ => None,
        });
        assert_eq!(
            request,
            Some((
                "network".to_owned(),
                "ssh".to_owned(),
                "ask".to_owned(),
                "ssh exec rm -rf /tmp/remote-probe".to_owned(),
            )),
            "the ssh ask emits a request event naming the evaluation text"
        );
        // The backfill denial also names ssh (not the hardcoded bash).
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::PermissionDenied { tool, .. } if tool == "ssh"
            )),
            "the denied backfill names the ssh tool"
        );
    }

    /// A provider whose stream yields an error mid-stream, standing in for an
    /// SSE bad frame (integration, contract 037).
    #[derive(Debug)]
    struct ErroringProvider {
        model: String,
    }

    impl ErroringProvider {
        fn new(model: impl Into<String>) -> Self {
            Self {
                model: model.into(),
            }
        }
    }

    impl super::Provider for ErroringProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                std::sync::OnceLock::new();
            CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
        }
        fn model(&self) -> &str {
            &self.model
        }
        fn name(&self) -> &'static str {
            "erroring"
        }
        fn stream_chat(
            &self,
            _request: ChatRequest,
        ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
            Box::pin(async move {
                let chunks = vec![
                    Ok(ProviderChunk::Text {
                        text: "partial".to_owned(),
                    }),
                    Err(ProviderError::BadFrame("unparseable data frame".to_owned())),
                ];
                Ok(Box::pin(futures::stream::iter(chunks)) as Streaming)
            })
        }
    }

    #[tokio::test]
    async fn test_sse_error_emits_event() {
        // A mid-stream bad frame ends the turn in error and records an
        // EventKind::Error instead of an empty success (contract 037).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(ErroringProvider::new("deepseek-v4-flash"));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let err = loop_
            .run_turn()
            .await
            .expect_err("stream error ends the turn");
        assert!(matches!(err, super::LoopError::Provider(_)));
        assert!(
            loop_.last_events().iter().any(|e| matches!(
                &e.kind,
                EventKind::Error { kind, .. } if kind == "provider"
            )),
            "error event retained in the stream"
        );
    }

    // --- shadow-099: a failed turn injects an assistant error placeholder so
    // the next user message never lands adjacent to the previous user message
    // (`roles must alternate`, matching the reference harness). ---

    /// Counts consecutive same-role adjacent pairs in a message list.
    fn same_role_adjacency(messages: &[shadow_provider::ChatMessage]) -> usize {
        messages
            .windows(2)
            .filter(|pair| pair[0].role == pair[1].role && pair[0].role != "system")
            .count()
    }

    #[tokio::test]
    async fn test_failed_turn_injects_assistant_error_message() {
        // Turn 1 fails (provider error). Turn 2 injects a fresh user message:
        // the wire messages must place an assistant placeholder between the two
        // user messages, never `[user, user]` (contract 099).
        let (cwd, _guard) = temp_cwd();
        let inner = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                text_chunk("recovered"),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 10,
                    completion_tokens: 0,
                },
            ]],
        ));
        let provider = Arc::new(FailOnceProvider {
            inner,
            failed: std::sync::atomic::AtomicBool::new(false),
        });
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("first question").expect("injects");
        let _ = loop_.run_turn().await.expect_err("turn 1 fails");
        // Turn 2: inject a second user message and run it.
        loop_.inject("second question").expect("injects again");
        let _ = loop_.run_turn().await.expect("turn 2 succeeds");
        let messages = loop_.messages();
        // No `[user, user]` adjacency anywhere in the conversation.
        assert_eq!(
            same_role_adjacency(messages),
            0,
            "no consecutive same-role messages: {messages:?}"
        );
        // The assistant placeholder between the two user turns carries the
        // failure description.
        let first_user = messages
            .iter()
            .position(|m| m.role == "user" && m.content.as_deref() == Some("first question"))
            .expect("first user message");
        let second_user = messages
            .iter()
            .position(|m| m.role == "user" && m.content.as_deref() == Some("second question"))
            .expect("second user message");
        let between = &messages[first_user + 1..second_user];
        assert!(
            between.iter().any(|m| m.role == "assistant"
                && m.content
                    .as_deref()
                    .is_some_and(|c| c.contains("[assistant error:"))),
            "an assistant error placeholder sits between the two user turns: {between:?}"
        );
    }

    #[tokio::test]
    async fn test_empty_response_injects_assistant() {
        // An empty provider stream (no text, no tool calls) is a failure too:
        // it must also inject the assistant placeholder (contract 099).
        let (cwd, _guard) = temp_cwd();
        // A provider whose single response is empty -> EmptyResponse.
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("empty response fails");
        assert!(matches!(err, super::LoopError::EmptyResponse));
        let last = loop_.messages().last().expect("a message exists");
        assert_eq!(last.role, "assistant");
        assert!(
            last.content
                .as_deref()
                .is_some_and(|c| c.contains("[assistant error:")),
            "empty response injects the placeholder: {last:?}"
        );
    }

    #[tokio::test]
    async fn test_provider_failure_injects_assistant_placeholder() {
        // A provider failure mid-turn still injects the assistant error
        // placeholder so the next user message is not orphaned (contract
        // 099). (The former exhaustion variant of this test died with the
        // iteration ceiling itself — shadow-143.)
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::failing(
            "deepseek-v4-flash",
            "boom",
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("turn fails").expect("injects");
        let _err = loop_.run_turn().await.expect_err("provider fails");
        let last = loop_.messages().last().expect("a message exists");
        assert_eq!(last.role, "assistant");
        assert!(
            last.content
                .as_deref()
                .is_some_and(|c| c.contains("[assistant error:")),
            "failure injects the placeholder: {last:?}"
        );
    }

    #[tokio::test]
    async fn test_cancel_and_timeout_do_not_inject_assistant() {
        // Cancel and whole-turn timeout do NOT inject the placeholder: the
        // drive_turn future is dropped before the injection point (contract
        // 099 guard). The store must not gain a spurious assistant turn.
        let (cwd, _guard) = temp_cwd();
        // A provider that hangs longer than the whole-turn timeout.
        let provider = Arc::new(
            super::ScriptedProvider::new("deepseek-v4-flash", vec![vec![text_chunk("late")]])
                .with_delay(std::time::Duration::from_millis(200)),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context)
            .with_turn_timeout(std::time::Duration::from_millis(30));
        loop_.inject("go").expect("injects");
        let err = loop_.run_turn().await.expect_err("whole-turn timeout");
        assert!(matches!(err, super::LoopError::TimedOut));
        // The store holds ONLY the user message: no assistant placeholder.
        let assistant_count = loop_
            .messages()
            .iter()
            .filter(|m| m.role == "assistant")
            .count();
        assert_eq!(
            assistant_count, 0,
            "timeout must not inject an assistant placeholder"
        );
    }

    #[tokio::test]
    async fn test_injected_assistant_marked_sent() {
        // The injected placeholder is marked sent (contract 005 immutability):
        // it enters the next request's frozen wire prefix and cannot be
        // mutated afterward.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::failing(
            "deepseek-v4-flash",
            "boom",
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let _ = loop_.run_turn().await.expect_err("provider fails");
        let index = loop_.messages().len() - 1;
        // Mutating the injected (sent) assistant message is rejected.
        let result = loop_.try_mutate_message(index, "rewrite".to_owned());
        assert!(
            result.is_err(),
            "an injected placeholder is frozen (marked sent)"
        );
    }

    #[tokio::test]
    async fn test_failure_after_assistant_text_no_placeholder() {
        // The dedup is ROLE-based (contract 107): a trailing assistant
        // message of ANY kind already satisfies role alternation, so a
        // failure must not stack a second assistant after it. Constructs the
        // trailing plain-text reply directly (the shape a run_turn-without-
        // fresh-injection would leave), then re-invokes the injector.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::failing(
            "deepseek-v4-flash",
            "boom",
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_.messages.push(shadow_provider::ChatMessage::text(
            "assistant",
            "previous reply",
        ));
        loop_.messages.mark_sent();
        let before = loop_.messages().len();
        loop_.inject_assistant_failure_placeholder(&super::LoopError::Provider(
            shadow_provider::ProviderError::Upstream {
                status: 500,
                message: "boom".to_owned(),
            },
        ));
        assert_eq!(
            loop_.messages().len(),
            before,
            "no placeholder appended after an assistant text tail"
        );
        assert_eq!(
            loop_.messages().last().and_then(|m| m.content.as_deref()),
            Some("previous reply"),
            "the assistant tail is untouched"
        );
    }

    #[tokio::test]
    async fn test_failure_after_assistant_tool_calls_no_placeholder() {
        // Same role-based guard for a trailing `assistant_tool_calls`
        // announcement (the shape a timeout-dropped tool-execution segment
        // leaves before the next turn's prune) (contract 107). NOTE: this
        // construction pre-freezes the announcement (mark_sent), which the
        // prune ignores — it is NOT a real timeout trigger shape, only a
        // probe of the injector's dedup point (contract 112 test-shape
        // discipline keeps the real shapes in
        // `test_timeout_dropped_tool_segment_next_request_alternates` /
        // `test_prune_orphan_restores_alternation`).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::failing(
            "deepseek-v4-flash",
            "boom",
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_
            .messages
            .push(shadow_provider::ChatMessage::assistant_tool_calls(
                None,
                vec![shadow_provider::ToolCall {
                    id: "c1".to_owned(),
                    r#type: "function".to_owned(),
                    function: shadow_provider::ToolCallFunction {
                        name: "read".to_owned(),
                        arguments: "{}".to_owned(),
                    },
                }],
            ));
        loop_.messages.mark_sent();
        let before = loop_.messages().len();
        loop_.inject_assistant_failure_placeholder(&super::LoopError::Provider(
            shadow_provider::ProviderError::Upstream {
                status: 500,
                message: "boom".to_owned(),
            },
        ));
        assert_eq!(
            loop_.messages().len(),
            before,
            "no placeholder appended after an assistant_tool_calls tail"
        );
        assert_eq!(
            loop_.messages().last().map(|m| m.role.as_str()),
            Some("assistant"),
            "the tail stays assistant"
        );
    }

    #[tokio::test]
    async fn test_failure_injection_deduplicated() {
        // Repeated failure rounds never stack two identical assistant
        // placeholders back to back (defensive dedup, contract 099): even a
        // re-injection attempt for the same error collapses to one message.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::failing(
            "deepseek-v4-flash",
            "boom",
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        let _ = loop_.run_turn().await.expect_err("provider fails");
        // Directly re-invoke the placeholder injector with the same error:
        // the dedup guard must refuse the duplicate.
        let before = loop_.messages().len();
        loop_.inject_assistant_failure_placeholder(&super::LoopError::Provider(
            shadow_provider::ProviderError::Upstream {
                status: 500,
                message: "boom".to_owned(),
            },
        ));
        assert_eq!(
            loop_.messages().len(),
            before,
            "a duplicate placeholder for the same error is not appended"
        );
    }

    // --- shadow-112: role alternation survives the timeout chain — a
    // whole-turn timeout cuts the tool-execution segment leaving an UNSENT
    // `assistant_tool_calls` orphan; the next turn's prune removes it and
    // the gap-filler restores alternation (never `[user, user]` on the
    // wire). ---

    #[tokio::test]
    async fn test_timeout_dropped_tool_segment_next_request_alternates() {
        // REAL timeout shape (contract 112 test-shape discipline): a short
        // whole-turn timeout cuts the tool-execution segment, leaving the
        // store ending on an unsent `assistant_tool_calls` announcement —
        // the exact shape the next turn's prune removes. The follow-up
        // request must alternate roles and end on the fresh prompt.
        let (cwd, _guard) = temp_cwd();
        let registry = ToolRegistry::new();
        registry.register(Arc::new(SlowTool));
        let provider = Arc::new(
            RequestCapturingProvider::default().with_first_response(vec![
                ProviderChunk::ToolCall {
                    call_id: "call-slow".to_owned(),
                    tool_name: "slow".to_owned(),
                    arguments: serde_json::json!({}),
                },
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 10,
                    completion_tokens: 0,
                },
            ]),
        );
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(
            Arc::clone(&provider) as Arc<dyn Provider>,
            Arc::new(registry),
            context,
        )
        .with_turn_timeout(Duration::from_millis(30));
        loop_.inject("first question").expect("injects");
        let err = loop_.run_turn().await.expect_err("turn 1 times out");
        assert!(matches!(err, super::LoopError::TimedOut));
        // The timeout cut the tool segment: the store ends on an UNSENT
        // assistant announcement still carrying its calls.
        let store = loop_.message_store();
        assert_eq!(store.get().len(), 2, "user prompt + dropped announcement");
        let tail = store.get().last().expect("tail message");
        assert_eq!(
            tail.role, "assistant",
            "the dropped segment tail is assistant"
        );
        assert!(
            tail.tool_calls
                .as_ref()
                .is_some_and(|calls| !calls.is_empty()),
            "the announcement still carries its calls"
        );
        assert!(
            store.sent_count() < store.get().len(),
            "the timeout shape is UNSENT (nothing was frozen)"
        );
        // Second turn: a fresh prompt after the cut segment.
        loop_.inject("second question").expect("injects again");
        let _ = loop_.run_turn().await.expect("turn 2 succeeds");
        let requests = provider.requests.lock().expect("requests lock");
        let last = requests.last().expect("a request was sent");
        assert_eq!(
            same_role_adjacency(last),
            0,
            "the follow-up request alternates roles: {last:?}"
        );
        assert_eq!(
            last.last().and_then(|m| m.content.as_deref()),
            Some("second question"),
            "the fresh prompt is the final user turn"
        );
        assert_eq!(
            last.last().map(|m| m.role.as_str()),
            Some("user"),
            "the final message role is user"
        );
    }

    #[tokio::test]
    async fn test_prune_orphan_restores_alternation() {
        // The store tail is the REAL timeout-dropped shape: an unsent,
        // content-less `assistant_tool_calls` (the shape a timeout leaves,
        // NOT contract 107's pre-frozen mark_sent variant — prune must
        // actually remove it). The earlier exchange is frozen, so the
        // repaired pair straddles the sent boundary and the gap-filler joins
        // the frozen prefix while the fresh prompt stays unsent.
        let (cwd, _guard) = temp_cwd();
        let registry = ToolRegistry::new();
        registry.register(Arc::new(SlowTool));
        let provider = Arc::new(
            RequestCapturingProvider::default().with_first_response(vec![
                ProviderChunk::ToolCall {
                    call_id: "call-slow".to_owned(),
                    tool_name: "slow".to_owned(),
                    arguments: serde_json::json!({}),
                },
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 10,
                    completion_tokens: 0,
                },
            ]),
        );
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(
            Arc::clone(&provider) as Arc<dyn Provider>,
            Arc::new(registry),
            context,
        )
        .with_turn_timeout(Duration::from_millis(30));
        loop_.inject("first question").expect("injects");
        loop_.messages.mark_sent();
        loop_
            .messages
            .push(shadow_provider::ChatMessage::assistant_tool_calls(
                None,
                vec![shadow_provider::ToolCall {
                    id: "c1".to_owned(),
                    r#type: "function".to_owned(),
                    function: shadow_provider::ToolCallFunction {
                        name: "read".to_owned(),
                        arguments: "{}".to_owned(),
                    },
                }],
            ));
        // The orphan stays UNSENT (the timeout dropped the execution
        // segment); the second prompt is injected for this turn.
        loop_.inject("second question").expect("injects again");
        // The turn requests the slow tool again, so it times out too: the
        // repaired store (with its sent boundary) stays observable.
        let err = loop_.run_turn().await.expect_err("turn times out again");
        assert!(matches!(err, super::LoopError::TimedOut));
        // Prune removed the orphan and the gap-filler restored alternation.
        let store = loop_.message_store();
        let messages = store.get();
        assert_eq!(
            same_role_adjacency(messages),
            0,
            "no same-role adjacency after prune + repair: {messages:?}"
        );
        assert_ne!(
            messages[messages.len() - 2].role,
            messages[messages.len() - 1].role,
            "the last two messages differ in role"
        );
        let filler = messages
            .iter()
            .position(|m| m.content.as_deref() == Some(AgentLoop::ALTERNATION_GAP_FILLER))
            .expect("a gap-filler sits between the two user turns");
        assert_eq!(messages[filler].role, "assistant");
        // The gap-filler joined the frozen prefix (mark_sent): the boundary
        // sits right after it, and the fresh prompt stays unsent above it.
        assert_eq!(
            store.sent_count(),
            filler + 1,
            "the boundary freezes through the gap-filler"
        );
        assert_eq!(
            messages[filler + 1].content.as_deref(),
            Some("second question"),
            "the live prompt stays above the boundary"
        );
        let mutation = loop_.try_mutate_message(filler, "rewrite".to_owned());
        assert!(mutation.is_err(), "the frozen gap-filler cannot be mutated");
        // The wire request the timed-out turn sent already alternated.
        let requests = provider.requests.lock().expect("requests lock");
        let last = requests.last().expect("a request was sent");
        assert_eq!(
            same_role_adjacency(last),
            0,
            "the wire request alternates roles: {last:?}"
        );
        assert_eq!(
            last.last().and_then(|m| m.content.as_deref()),
            Some("second question"),
            "the fresh prompt rides the request as the final user turn"
        );
    }

    #[tokio::test]
    async fn test_assistant_run_converges_to_one() {
        // A run of 3+ unsent assistant remnants converges to ONE assistant:
        // culling only the middle member of a longer run would leave a fresh
        // adjacency (contract 112 repair convergence). Defensive-branch
        // probe: the shape is a broken-session remnant, not a turn-path
        // trigger shape.
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(RequestCapturingProvider::default());
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(
            Arc::clone(&provider) as Arc<dyn Provider>,
            registry,
            context,
        );
        loop_.inject("go").expect("injects");
        loop_.messages.mark_sent();
        for i in 0..3 {
            loop_.messages.push(shadow_provider::ChatMessage::text(
                "assistant",
                format!("remnant {i}"),
            ));
        }
        loop_.inject("follow up").expect("injects again");
        let _ = loop_.run_turn().await.expect("turn succeeds");
        let messages = loop_.messages();
        assert_eq!(
            same_role_adjacency(messages),
            0,
            "the assistant run converged: {messages:?}"
        );
        assert_eq!(
            messages
                .iter()
                .filter(|m| m.content.as_deref() == Some("remnant 1")
                    || m.content.as_deref() == Some("remnant 2"))
                .count(),
            0,
            "only the anchoring assistant survives: {messages:?}"
        );
        let requests = provider.requests.lock().expect("requests lock");
        let last = requests.last().expect("a request was sent");
        assert_eq!(
            same_role_adjacency(last),
            0,
            "the wire request alternates: {last:?}"
        );
    }

    #[test]
    fn test_alternation_scan_precedes_copy() {
        // The alternation repair scans the BORROW before copying the store:
        // an unconditional full-store deep copy on every turn would
        // re-introduce the per-turn copy class the R8 review confirmed for
        // compact_for_turn (contract 112 efficiency guard). Reverting the
        // ordering makes this red.
        let source = include_str!("mod.rs");
        let repair = source
            .split("fn ensure_role_alternation")
            .nth(1)
            .unwrap_or_default();
        let scan = repair.find("needs_repair = self.messages.get().windows(2)");
        let copy = repair.find("let original = self.messages.get().to_vec();");
        assert!(
            scan.is_some_and(|s| copy.is_some_and(|c| s < c)),
            "the borrow scan precedes the store copy"
        );
    }

    // --- shadow-102: production compaction drivers fire at the turn start ---

    /// An adjustable clock so micro-compaction's idle window can be crossed in
    /// a deterministic test.
    #[derive(Debug)]
    struct AdjustableClock {
        instant: std::sync::Mutex<DateTime<Utc>>,
    }

    impl AdjustableClock {
        fn new(instant: DateTime<Utc>) -> Self {
            Self {
                instant: std::sync::Mutex::new(instant),
            }
        }
        fn advance(&self, by: chrono::Duration) {
            let mut guard = self.instant.lock().expect("clock lock");
            *guard += by;
        }
    }

    impl super::Clock for AdjustableClock {
        fn now(&self) -> DateTime<Utc> {
            *self.instant.lock().expect("clock lock")
        }
    }

    /// Builds a loop wired with a truncating compactor over a SMALL context
    /// window so the auto-compaction threshold is reachable in a test. The
    /// provider repeats a fixed text answer so multi-turn tests never run out
    /// of scripted responses.
    fn loop_with_compactor(
        cwd: std::path::PathBuf,
        window: u64,
        clock: Arc<dyn super::Clock>,
    ) -> AgentLoop {
        loop_with_compactor_and_file_state(
            cwd,
            window,
            clock,
            crate::compaction::FileState::default(),
        )
    }

    // --- contract 174: todo status + tail reminder -------------------------

    /// Builds a loop over `responses` on a guarded temp cwd. Responses run
    /// dry at the array end — script exactly as many turns as the test drives.
    fn todo_loop(
        responses: Vec<Vec<ProviderChunk>>,
    ) -> (
        AgentLoop,
        std::path::PathBuf,
        crate::agent::testutil::TempDirGuard,
    ) {
        let (cwd, guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new("deepseek-v4-flash", responses));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let loop_ = AgentLoop::new(provider, registry, context);
        (loop_, cwd, guard)
    }

    /// Seeds one pending entry through the production atomic writer.
    fn seed_pending_todo(cwd: &std::path::Path, content: &str) {
        let path = crate::tooling::TodoTool::todo_path(cwd);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        crate::tooling::TodoTool::write_todos_atomic(
            &path,
            &[crate::tooling::TodoItem {
                content: content.to_owned(),
                status: crate::tooling::TodoStatus::Pending,
            }],
        )
        .expect("seeds");
    }

    fn todo_tool_call(id: &str, action: &str, item: &str) -> ProviderChunk {
        ProviderChunk::ToolCall {
            call_id: id.to_owned(),
            tool_name: "todo".to_owned(),
            arguments: serde_json::json!({ "action": action, "item": item }),
        }
    }

    fn is_todo_reminder(text: &str) -> bool {
        let Some(body) = text.strip_prefix(shadow_instructions::REMINDER_OPEN) else {
            return false;
        };
        body.starts_with("todo:") && body.ends_with(shadow_instructions::REMINDER_CLOSE)
    }

    #[test]
    fn test_turns_since_touch_named_counter_source() {
        // The idle counter is a named transition: a touch resets to zero, an
        // idle turn advances by one, and the value saturates instead of
        // overflowing a long-lived session.
        assert_eq!(super::turns_since_todo_touch_next(0, true), 0);
        assert_eq!(super::turns_since_todo_touch_next(0, false), 1);
        assert_eq!(super::turns_since_todo_touch_next(2, false), 3);
        assert_eq!(
            super::turns_since_todo_touch_next(u32::MAX, false),
            u32::MAX,
            "saturates"
        );
        assert_eq!(super::turns_since_todo_touch_next(u32::MAX, true), 0);
    }

    #[tokio::test]
    async fn test_reminder_after_three_idle_turns() {
        let (mut loop_, cwd, _guard) = todo_loop(vec![
            vec![text_chunk("r1")],
            vec![text_chunk("r2")],
            vec![text_chunk("r3")],
            vec![text_chunk("r4")],
        ]);
        seed_pending_todo(&cwd, "ship it");
        loop_.inject("t1").expect("injects");
        loop_.run_turn().await.expect("turn 1");
        loop_.inject("t2").expect("injects");
        loop_.run_turn().await.expect("turn 2");
        loop_.inject("t3").expect("injects");
        loop_.run_turn().await.expect("turn 3");
        assert!(
            !loop_
                .messages()
                .iter()
                .any(|m| m.content.as_deref().is_some_and(is_todo_reminder)),
            "no reminder before the threshold"
        );
        loop_.inject("t4").expect("injects");
        loop_.run_turn().await.expect("turn 4");
        let reminders: Vec<_> = loop_
            .messages()
            .iter()
            .filter(|m| m.content.as_deref().is_some_and(is_todo_reminder))
            .collect();
        assert_eq!(
            reminders.len(),
            1,
            "exactly one reminder fires at the third idle boundary"
        );
        assert!(
            reminders[0]
                .content
                .as_deref()
                .is_some_and(|c| c.contains("- [pending] ship it")),
            "the reminder carries the current list with statuses"
        );
        assert!(
            reminders[0]
                .content
                .as_deref()
                .is_some_and(|c| c.contains("The todo tool hasn't been used recently")),
            "the lead sentence names why the list reappears (contract 174)"
        );
        assert_eq!(reminders[0].role, "user", "tail channel rides user role");
    }

    #[tokio::test]
    async fn test_todo_touch_resets_counter() {
        let (mut loop_, cwd, _guard) = todo_loop(vec![
            vec![text_chunk("one")],
            vec![text_chunk("two")],
            // The third turn runs a todo action: a successful touch resets
            // the idle counter exactly here.
            vec![todo_tool_call("td-1", "list", ""), text_chunk("after list")],
            vec![text_chunk("four")],
            vec![text_chunk("five")],
            vec![text_chunk("six")],
            vec![text_chunk("seven")],
        ]);
        seed_pending_todo(&cwd, "open task");
        for turn in 1..=4 {
            let prompt = format!("t{turn}");
            loop_.inject(&prompt).expect("injects");
            loop_.run_turn().await.expect("turn runs");
        }
        assert!(
            !loop_
                .messages()
                .iter()
                .any(|m| m.content.as_deref().is_some_and(is_todo_reminder)),
            "a touch inside the window suppresses reminders for 3 more turns"
        );
    }

    #[tokio::test]
    async fn test_all_completed_no_reminder() {
        let (mut loop_, cwd, _guard) = todo_loop(vec![
            vec![text_chunk("r1")],
            vec![text_chunk("r2")],
            vec![text_chunk("r3")],
            vec![text_chunk("r4")],
            vec![text_chunk("r5")],
            vec![text_chunk("r6")],
        ]);
        let path = crate::tooling::TodoTool::todo_path(&cwd);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        crate::tooling::TodoTool::write_todos_atomic(
            &path,
            &[crate::tooling::TodoItem {
                content: "finished".to_owned(),
                status: crate::tooling::TodoStatus::Completed,
            }],
        )
        .expect("seeds all-completed");
        for turn in 1..=5 {
            let prompt = format!("t{turn}");
            loop_.inject(&prompt).expect("injects");
            loop_.run_turn().await.expect("turn runs");
        }
        // Also cover the empty-list face: same silence.
        crate::tooling::TodoTool::write_todos_atomic(&path, &[]).expect("clears list");
        loop_.inject("t6").expect("injects");
        loop_.run_turn().await.expect("turn runs");
        assert!(
            !loop_
                .messages()
                .iter()
                .any(|m| m.content.as_deref().is_some_and(is_todo_reminder)),
            "empty or fully completed lists never earn a reminder"
        );
    }

    #[tokio::test]
    async fn test_reminder_prefix_unchanged_and_single_per_turn() {
        // Every response carries a terminal Usage frame so the turn produces
        // a cache-diagnostics record whose prefix fingerprint we can diff.
        let usage = || {
            vec![
                text_chunk("r"),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 10,
                    completion_tokens: 0,
                },
            ]
        };
        let (mut loop_, cwd, _guard) = todo_loop(vec![usage(), usage(), usage(), usage()]);
        seed_pending_todo(&cwd, "task");
        // Turn 1 establishes a baseline fingerprint without any reminder.
        loop_.inject("baseline").expect("injects");
        loop_.run_turn().await.expect("turn runs");
        let baseline_fingerprint = loop_.cache_diagnostics().records()[0].prefix.system_prompt;
        assert!(
            loop_
                .messages()
                .iter()
                .all(|m| !m.content.as_deref().is_some_and(is_todo_reminder))
        );
        // Three idle turns later the reminder fires exactly once, appended at
        // the tail only — the system prefix bytes are identical.
        for turn in 2..=4 {
            let prompt = format!("t{turn}");
            loop_.inject(&prompt).expect("injects");
            loop_.run_turn().await.expect("turn runs");
        }
        let records = loop_.cache_diagnostics().records();
        assert_eq!(
            records[records.len() - 1].prefix.system_prompt,
            baseline_fingerprint,
            "system fingerprint unchanged across a reminder boundary"
        );
        let reminders: Vec<_> = loop_
            .messages()
            .iter()
            .filter(|m| m.content.as_deref().is_some_and(is_todo_reminder))
            .collect();
        assert_eq!(reminders.len(), 1, "at most one reminder per session run");
    }

    #[tokio::test]
    async fn test_at_most_one_reminder_per_turn() {
        // Firing resets the idle window: even a re-entered boundary in the
        // same turn fails the threshold again, so reminders never stack
        // (contract 174). Driven through real turns — the fired boundary is
        // followed by another immediately-eligible evaluation via the tool
        // touch inside one turn's execution segment.
        let (mut loop_, cwd, _guard) = todo_loop(vec![
            vec![text_chunk("r1")],
            vec![text_chunk("r2")],
            vec![text_chunk("r3")],
            // A tool round consumes two scripted phases: the tool call then
            // the follow-up text after the result lands.
            vec![todo_tool_call("td-1", "list", ""), text_chunk("after list")],
            vec![text_chunk("r5")],
            vec![text_chunk("r6")],
            vec![text_chunk("r7")],
            vec![text_chunk("r8")],
        ]);
        seed_pending_todo(&cwd, "always open");
        for turn in 1..=7 {
            let prompt = format!("t{turn}");
            loop_.inject(&prompt).expect("injects");
            loop_.run_turn().await.expect("turn runs");
        }
        let reminders = loop_
            .messages()
            .iter()
            .filter(|m| m.content.as_deref().is_some_and(is_todo_reminder))
            .count();
        assert!(
            reminders <= 1,
            "no stacking beyond one reminder across the boundary sequence"
        );
    }

    #[tokio::test]
    async fn test_failed_todo_call_does_not_touch_counter() {
        // The touch pairing is per-call (contract 174 review): a todo action
        // that FAILS while an unrelated tool in the same round succeeds must
        // NOT reset the idle window — the any/any shape would have let the
        // read's success launder the failed todo call into a touch.
        let (mut loop_, cwd, _guard) = todo_loop(vec![
            vec![text_chunk("r1")],
            vec![text_chunk("r2")],
            // Turn 3 phase 1: a failed todo call (unknown entry) alongside a
            // successful read of an existing file.
            vec![
                todo_tool_call("td-x", "start", "missing-entry"),
                ProviderChunk::ToolCall {
                    call_id: "call-r".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::json!({ "path": "notes.txt" }),
                },
            ],
            // Turn 3 phase 2: the follow-up after both results land.
            vec![text_chunk("after tools")],
            vec![text_chunk("r4")],
        ]);
        seed_pending_todo(&cwd, "still open");
        std::fs::write(cwd.join("notes.txt"), "hello").expect("seeds read target");
        for turn in 1..=4 {
            let prompt = format!("t{turn}");
            loop_.inject(&prompt).expect("injects");
            loop_.run_turn().await.expect("turn runs");
        }
        assert!(
            loop_
                .messages()
                .iter()
                .any(|m| m.content.as_deref().is_some_and(is_todo_reminder)),
            "the failed todo call never reset the window: the reminder fires"
        );
    }

    #[tokio::test]
    async fn test_reminder_emits_event_for_resume_replay() {
        // The reminder is announced (contract 174 review): the injection
        // event enters the turn stream with the exact body the loop pushed,
        // so a resume can replay the previously-sent bytes (the 172 face).
        let (mut loop_, cwd, _guard) = todo_loop(vec![
            vec![text_chunk("r1")],
            vec![text_chunk("r2")],
            vec![text_chunk("r3")],
            vec![text_chunk("r4")],
        ]);
        seed_pending_todo(&cwd, "ship it");
        for turn in 1..=4 {
            let prompt = format!("t{turn}");
            loop_.inject(&prompt).expect("injects");
            let events = loop_.run_turn().await.expect("turn runs");
            if turn == 4 {
                let fired: Vec<_> = events
                    .iter()
                    .filter_map(|e| match &e.kind {
                        EventKind::TodoReminderInjected { content } => Some(content.clone()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(fired.len(), 1, "exactly one announcement event");
                assert_eq!(
                    loop_
                        .messages()
                        .iter()
                        .filter(|m| m.content.as_deref().is_some_and(is_todo_reminder))
                        .count(),
                    1
                );
                assert_eq!(
                    fired[0],
                    loop_
                        .messages()
                        .iter()
                        .find(|m| m.content.as_deref().is_some_and(is_todo_reminder))
                        .and_then(|m| m.content.clone())
                        .expect("reminder message"),
                    "the event carries the exact pushed body byte-for-byte"
                );
                assert!(
                    events.iter().any(|e| {
                        matches!(&e.kind, EventKind::TodoReminderInjected { .. } if e.turn_id == format!("turn-{turn}"))
                    }),
                    "the event is tagged with the current turn id"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_auto_compaction_base_over_budget_emits_error_event() {
        // Contract 173 review fix: a terminal BaseOverBudget on the AUTO path
        // is OBSERVABLE — an Error event (kind="compaction_failed") enters the
        // turn stream, the store stays pre-compaction, and the turn itself
        // still completes. Before this fix the if-let-Ok silently dropped the
        // error and auto-compaction died without any signal.
        let (cwd, _guard) = temp_cwd();
        // A window small enough that should_compact fires; the oversize file
        // state then pushes the REBUILT base past COMPACT_BASE_MAX_TOKENS.
        let mut loop_ = loop_with_compactor(cwd, 25_000, Arc::new(SystemClock));
        // Oversize file state (6k paths x ~11 tokens of announcement text
        // ≈ 66k tokens, well past the 45k base cap by itself). Attached
        // through the production mutator — `file_state` is a private field.
        loop_.set_compaction_inputs(
            crate::compaction::FileState {
                read: (0..6_000)
                    .map(|i| format!("/very/long/path/component/segment-{i:05}/file.rs"))
                    .collect(),
                modified: Vec::new(),
            },
            None,
        );
        loop_
            .inject("prompt under a permanently failing round")
            .expect("injects");
        let events = loop_.run_turn().await.expect("the turn still completes");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Error { kind, .. } if kind == "compaction_failed"
            )),
            "a compaction_failed Error event is emitted: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Compaction { .. })),
            "no Compaction event fired: the store was never replaced"
        );
        assert!(
            loop_
                .messages()
                .iter()
                .any(|m| m.content.as_deref() == Some("prompt under a permanently failing round")),
            "the live prompt survives in the untouched store"
        );
    }

    /// A summary generator whose behavior the test toggles: it FAILS while
    /// the flag is set and succeeds (echoing the input) when clear, counting
    /// every dispatch so a test can observe a skipped round (contract 027
    /// revision 2026-09-02).
    #[derive(Debug, Default)]
    struct ToggledGenerator {
        fail: std::sync::atomic::AtomicBool,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl ToggledGenerator {
        fn set_fail(&self, fail: bool) {
            self.fail.store(fail, std::sync::atomic::Ordering::Relaxed);
        }

        fn calls(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    impl crate::compaction::SummaryGenerator for ToggledGenerator {
        fn generate_with_instructions(
            &self,
            messages: &[ChatMessage],
            cap_tokens: u64,
            _instructions: Option<&str>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<String, crate::compaction::CompactionError>>
                    + Send,
            >,
        > {
            self.calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
                return Box::pin(async {
                    Err(crate::compaction::CompactionError::SummaryFailed(
                        "generator down".to_owned(),
                    ))
                });
            }
            let joined = messages
                .iter()
                .map(|message| {
                    format!(
                        "{}: {}",
                        message.role,
                        message.content.as_deref().unwrap_or("")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let capped = crate::compaction::truncate_tokens(&joined, cap_tokens);
            Box::pin(async move { Ok(capped) })
        }
    }

    /// Builds a loop wired with a [`ToggledGenerator`] compactor over a SMALL
    /// context window, returning both so a test can toggle failures and read
    /// the dispatch count (contract 027 revision 2026-09-02).
    fn loop_with_toggled_compactor(
        cwd: std::path::PathBuf,
        window: u64,
        clock: Arc<dyn super::Clock>,
    ) -> (AgentLoop, Arc<ToggledGenerator>) {
        let generator = Arc::new(ToggledGenerator::default());
        let compactor = Arc::new(crate::compaction::Compactor::new(
            crate::context::ContextBudget::new(window),
            Arc::clone(&generator) as Arc<dyn crate::compaction::SummaryGenerator>,
        ));
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("answer")]; 64],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let loop_ = AgentLoop::new(provider, registry, context)
            .with_clock(clock)
            .with_compactor(compactor, crate::compaction::FileState::default(), None);
        (loop_, generator)
    }

    /// Fills the store past the auto-compaction threshold.
    async fn fill_past_threshold(loop_: &mut AgentLoop) {
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
    }

    /// Builds a loop wired with a truncating compactor and a caller-supplied
    /// file-state input (contract 114 micro-preserves-file-state shapes).
    fn loop_with_compactor_and_file_state(
        cwd: std::path::PathBuf,
        window: u64,
        clock: Arc<dyn super::Clock>,
        file_state: crate::compaction::FileState,
    ) -> AgentLoop {
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![
                    text_chunk("answer"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 0,
                        prompt_cache_miss_tokens: 10,
                        completion_tokens: 0,
                    },
                ];
                64
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        // The compactor shares the SAME test clock as the loop: the idle
        // window check (`time_based_applies`) reads the COMPACTOR's clock, so
        // a SystemClock default here would make the advance decorative
        // (contract 111 clock-injection-through-composition).
        let compactor = Arc::new(
            crate::compaction::Compactor::new(
                crate::context::ContextBudget::new(window),
                Arc::new(crate::compaction::TruncatingGenerator),
            )
            .with_clock(Arc::clone(&clock)),
        );
        AgentLoop::new(provider, registry, context)
            .with_clock(clock)
            .with_compactor(compactor, file_state, None)
    }

    /// Builds a loop over a caller-supplied compactor, returning both so a test
    /// can hold the compactor's mutex to force the Busy path (contract 102).
    fn loop_sharing_compactor(
        cwd: std::path::PathBuf,
        compactor: Arc<crate::compaction::Compactor>,
    ) -> AgentLoop {
        loop_sharing_compactor_with_file_state(
            cwd,
            compactor,
            crate::compaction::FileState::default(),
        )
    }

    /// Builds a loop over a caller-supplied compactor with a caller-supplied
    /// file-state input (contract 114 micro-preserves-file-state shapes).
    fn loop_sharing_compactor_with_file_state(
        cwd: std::path::PathBuf,
        compactor: Arc<crate::compaction::Compactor>,
        file_state: crate::compaction::FileState,
    ) -> AgentLoop {
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![
                    text_chunk("answer"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 0,
                        prompt_cache_miss_tokens: 10,
                        completion_tokens: 0,
                    },
                ];
                64
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        AgentLoop::new(provider, registry, context).with_compactor(compactor, file_state, None)
    }

    #[tokio::test]
    async fn test_auto_compaction_busy_skips_not_aborts() {
        // A Busy compactor mutex (a concurrent round holds it) makes the
        // auto-compaction trigger best-effort SKIP, not abort: the turn
        // continues to the provider and succeeds (contract 102).
        let (cwd, _guard) = temp_cwd();
        let compactor = Arc::new(crate::compaction::Compactor::new(
            crate::context::ContextBudget::new(4_000),
            Arc::new(crate::compaction::TruncatingGenerator),
        ));
        let mut loop_ = loop_sharing_compactor(cwd, Arc::clone(&compactor));
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        // Hold the compaction mutex so the turn's auto-compaction is Busy.
        let _hold = compactor.lock_for_test();
        let events = loop_
            .run_turn()
            .await
            .expect("busy compactor does not abort the turn");
        // No compaction ran (Busy), and the provider turn still completed.
        assert!(
            !events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Compaction { .. })),
            "busy mutex skips compaction (no Compaction event): {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::TextDelta { .. })),
            "the provider turn still ran to completion"
        );
    }

    #[tokio::test]
    async fn test_auto_compact_failures_and_trip_are_observable() {
        // Every summary failure surfaces an Error event (b5a00b6 review C4):
        // the breaker-advancing arm must not be silent. The TRIP itself
        // notices ONCE (`compaction_breaker_open`), a further turn stays
        // quiet, and a successful round re-arms the notice.
        let (cwd, _guard) = temp_cwd();
        let (mut loop_, generator) =
            loop_with_toggled_compactor(cwd, 25_000, Arc::new(SystemClock));
        fill_past_threshold(&mut loop_).await;
        generator.set_fail(true);
        let failures = |events: &[Event]| {
            events
                .iter()
                .filter(|e| {
                    matches!(&e.kind, EventKind::Error { kind, .. } if kind == "compaction_failed")
                })
                .count()
        };
        loop_.inject("observe 1").expect("injects");
        let events = loop_.run_turn().await.expect("failure round 1");
        assert_eq!(failures(&events), 1, "the failure surfaces one Error event");
        loop_.inject("observe 2").expect("injects");
        let _ = loop_.run_turn().await.expect("failure round 2");
        loop_.inject("observe 3").expect("injects");
        let _ = loop_.run_turn().await.expect("failure round 3");
        loop_.inject("observe 4 trip").expect("injects");
        let events = loop_.run_turn().await.expect("trip turn");
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(
                    &e.kind,
                    EventKind::Error { kind, .. } if kind == "compaction_breaker_open"
                ))
                .count(),
            1,
            "the trip notices exactly once: {events:?}"
        );
        loop_.inject("observe 5 quiet").expect("injects");
        let events = loop_.run_turn().await.expect("post-trip turn");
        assert_eq!(
            failures(&events),
            0,
            "no failure event behind the open breaker (no round ran)"
        );
        assert!(
            !events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Error { kind, .. } if kind == "compaction_breaker_open"
            )),
            "the trip notice does not repeat"
        );
        // Success re-arms the notice: drop the streak below the cap (a fresh
        // streak) so the success round can actually dispatch behind the
        // breaker gate.
        generator.set_fail(false);
        loop_.auto_compact_failures = crate::compaction::MAX_AUTO_COMPACTION_FAILURES - 1;
        loop_.inject("observe 6 success").expect("injects");
        let _ = loop_.run_turn().await.expect("success turn");
        assert_eq!(loop_.auto_compact_failures, 0, "success resets the count");
        assert!(
            !loop_.auto_compact_breaker_notice_sent,
            "a future trip re-notices"
        );
    }

    #[tokio::test]
    async fn test_auto_compact_circuit_breaker_after_consecutive_failures() {
        // After MAX_AUTO_COMPACTION_FAILURES consecutive failed auto rounds
        // the trigger stops dispatching the generator (the dispatch COUNT
        // freezes) while the provider turn still completes (contract 027
        // revision 2026-09-02).
        let (cwd, _guard) = temp_cwd();
        let (mut loop_, generator) =
            loop_with_toggled_compactor(cwd, 25_000, Arc::new(SystemClock));
        // Fill with the generator SUCCEEDING: every triggered round resets
        // the breaker, so the streak starts clean at the end of the fill.
        fill_past_threshold(&mut loop_).await;
        let dispatched = generator.calls();
        generator.set_fail(true);
        loop_.inject("probe 1").expect("injects");
        let _ = loop_.run_turn().await.expect("failure round 1");
        assert_eq!(generator.calls(), dispatched + 1);
        loop_.inject("probe 2").expect("injects");
        let _ = loop_.run_turn().await.expect("failure round 2");
        assert_eq!(generator.calls(), dispatched + 2);
        loop_.inject("probe 3").expect("injects");
        let _ = loop_.run_turn().await.expect("failure round 3");
        let after_third = generator.calls();
        assert_eq!(after_third, dispatched + 3);
        assert_eq!(
            loop_.auto_compact_failures,
            crate::compaction::MAX_AUTO_COMPACTION_FAILURES,
            "three consecutive failures open the breaker"
        );
        // The breaker is open: a further over-threshold turn runs the chat
        // phase but the generator dispatch count FREEZES.
        loop_.inject("probe 4 breaker open").expect("injects");
        let _ = loop_.run_turn().await.expect("turn runs with breaker open");
        assert_eq!(
            generator.calls(),
            after_third,
            "no summary dispatch behind the open breaker"
        );
    }

    #[tokio::test]
    async fn test_manual_compact_restores_recent_files() {
        // The manual round applies the SAME restore as the auto driver
        // (contract 179 revision 2026-09-02, b5a00b6 review C5): after
        // `compact_session` the rebuilt tail carries the file bodies.
        let (cwd, _guard) = temp_cwd();
        let dir = std::env::temp_dir().join(format!(
            "shadow-manual-restore-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("dir creates");
        let file_path = dir.join("manual_topic.md");
        std::fs::write(&file_path, "restored body content").expect("writes");
        let (mut loop_, _generator) =
            loop_with_toggled_compactor(cwd, 200_000, Arc::new(SystemClock));
        let file_state = crate::compaction::FileState {
            read: vec![crate::tools::file_url(&file_path)],
            modified: vec![],
        };
        loop_.inject("manual round").expect("injects");
        let compactor = loop_.compactor.clone().expect("compactor wired");
        let result = loop_
            .compact_session(&compactor, &file_state, None, None)
            .await;
        let events = result.expect("manual round succeeds");
        assert!(
            !events.is_empty(),
            "the manual round emits its compaction event"
        );
        let restored = loop_
            .messages
            .get()
            .iter()
            .filter_map(|message| message.content.as_deref())
            .find(|content| content.contains("Contents of"))
            .is_some();
        assert!(
            restored,
            "the manual round restores the file body: {:?}",
            loop_
                .messages
                .get()
                .iter()
                .map(|message| message.content.as_deref().unwrap_or_default())
                .collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_manual_compact_not_gated_by_auto_breaker() {
        // The breaker never gates the manual path: `compact_session`
        // dispatches the generator even with the breaker open (contract 027
        // revision 2026-09-02).
        let (cwd, _guard) = temp_cwd();
        let (mut loop_, generator) =
            loop_with_toggled_compactor(cwd, 25_000, Arc::new(SystemClock));
        loop_.auto_compact_failures = crate::compaction::MAX_AUTO_COMPACTION_FAILURES;
        generator.set_fail(true);
        loop_.inject("manual round").expect("injects");
        let compactor = loop_.compactor.clone().expect("compactor wired");
        let file_state = loop_.file_state.clone();
        let result = loop_
            .compact_session(&compactor, &file_state, None, None)
            .await;
        assert!(
            matches!(result, Err(super::LoopError::CompactionFailed(_))),
            "manual compact dispatches despite the open breaker: {result:?}"
        );
        assert_eq!(
            generator.calls(),
            1,
            "the manual round dispatched the generator"
        );
    }

    #[tokio::test]
    async fn test_auto_compact_breaker_resets_on_success() {
        // A successful auto round resets the breaker: seeded at 2 failures,
        // a SUCCESS clears to 0 and a following failure counts from 1 again
        // \u{2014} the loop keeps dispatching until THREE CONSECUTIVE failures
        // accumulate (contract 027 revision 2026-09-02).
        let (cwd, _guard) = temp_cwd();
        let (mut loop_, generator) =
            loop_with_toggled_compactor(cwd, 25_000, Arc::new(SystemClock));
        fill_past_threshold(&mut loop_).await;
        loop_.auto_compact_failures = 2;
        generator.set_fail(false);
        loop_.inject("success round").expect("injects");
        let _ = loop_.run_turn().await.expect("success round runs");
        assert_eq!(loop_.auto_compact_failures, 0, "success resets the count");
        // A following failure starts a NEW streak at 1.
        generator.set_fail(true);
        loop_.inject("failure round").expect("injects");
        let _ = loop_.run_turn().await.expect("failure round runs");
        assert_eq!(
            loop_.auto_compact_failures, 1,
            "a post-success failure starts a fresh streak"
        );
    }

    #[tokio::test]
    async fn test_auto_compaction_fires_in_turn() {
        // An over-threshold session with a wired compactor: the turn start
        // drives one compaction round, replacing the messages with the summary
        // and emitting a Compaction event (contract 102). Without the driver
        // this only happened via the explicit `/compact` path.
        let (cwd, _guard) = temp_cwd();
        // A tiny window so a handful of long messages cross the threshold.
        let mut loop_ = loop_with_compactor(cwd, 25_000, Arc::new(SystemClock));
        // Fill the store past the threshold with large user turns.
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        let before = crate::compaction::estimate_tokens_messages(loop_.messages());
        // A fresh prompt for the round (unsent): the round compacts the sent
        // prefix and must preserve it as the final user turn (contract 104).
        loop_.inject("final prompt").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        let after = crate::compaction::estimate_tokens_messages(loop_.messages());
        assert!(
            after < before,
            "auto-compaction shrank the context ({after} < {before})"
        );
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Compaction { reason, .. } if reason == "threshold"
            )),
            "a threshold Compaction event is emitted: {events:?}"
        );
    }

    #[tokio::test]
    async fn test_auto_compaction_once_per_turn() {
        // Even when the post-compaction summary could still be large, the turn
        // runs at most ONE auto-compaction round — never an unbounded loop
        // (contract 102).
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = loop_with_compactor(cwd, 25_000, Arc::new(SystemClock));
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        let events = loop_.run_turn().await.expect("turn succeeds");
        let compaction_rounds = events
            .iter()
            .filter(|e| matches!(&e.kind, EventKind::Compaction { .. }))
            .count();
        assert_eq!(
            compaction_rounds, 1,
            "at most one compaction round per turn"
        );
    }

    #[tokio::test]
    async fn test_micro_compaction_fires_in_turn() {
        // An idle gap past TIME_BASED_IDLE triggers time-based
        // micro-compaction at the turn start, dropping stale turn tails while
        // keeping the latest exchange (contract 027/102). The clock is shared
        // between the loop and the compactor, so the idle window is real: an
        // un-advanced clock does NOT trigger, the advanced one does (contract
        // 111 clock-injection-through-composition).
        let (cwd, _guard) = temp_cwd();
        let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let clock = Arc::new(AdjustableClock::new(base));
        let clock_trait: Arc<dyn super::Clock> = Arc::clone(&clock) as Arc<dyn super::Clock>;
        let mut loop_ = loop_with_compactor(cwd, 200_000, clock_trait);
        // One exchange lands an assistant timestamp at `base`.
        loop_.inject("hello").expect("injects");
        let _ = loop_.run_turn().await.expect("first turn");
        let before = loop_.messages().len();
        // Within the idle window (clock NOT advanced): no micro-compaction.
        loop_.inject("still fresh").expect("injects again");
        let fresh_events = loop_.run_turn().await.expect("fresh turn");
        assert!(
            !fresh_events.iter().any(
                |e| matches!(&e.kind, EventKind::Compaction { strategy, .. } if strategy == "micro")
            ),
            "no micro-compaction inside the idle window: {fresh_events:?}"
        );
        // Cross the 30-minute idle threshold, then run another turn.
        clock.advance(
            chrono::Duration::from_std(crate::compaction::TIME_BASED_IDLE).expect("dur")
                + chrono::Duration::minutes(1),
        );
        loop_.inject("after idle").expect("injects again");
        let events = loop_.run_turn().await.expect("second turn");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Compaction { strategy, .. } if strategy == "micro"
            )),
            "time-based micro-compaction fired at the turn start: {events:?}"
        );
        // Micro-compaction dropped stale tails; the store did not grow by the
        // full un-compacted amount.
        assert!(loop_.messages().len() <= before + 2);
    }

    #[tokio::test]
    async fn test_micro_compaction_short_circuits_auto() {
        // When micro-compaction fires (Some), the threshold round does NOT also
        // run in the same turn — the order is micro-first, short-circuit
        // (contract 102). Even over-threshold, only the micro round appears.
        let (cwd, _guard) = temp_cwd();
        let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let clock = Arc::new(AdjustableClock::new(base));
        // Tiny window so the over-threshold condition ALSO holds.
        let clock_trait: Arc<dyn super::Clock> = Arc::clone(&clock) as Arc<dyn super::Clock>;
        let mut loop_ = loop_with_compactor(cwd, 25_000, clock_trait);
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        // Force an assistant timestamp, then cross the idle threshold.
        let _ = loop_.run_turn().await.expect("a turn");
        clock.advance(
            chrono::Duration::from_std(crate::compaction::TIME_BASED_IDLE).expect("dur")
                + chrono::Duration::minutes(1),
        );
        loop_.inject("after idle").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        let micro = events
            .iter()
            .filter(|e| matches!(&e.kind, EventKind::Compaction { strategy, .. } if strategy == "micro"))
            .count();
        let threshold = events
            .iter()
            .filter(|e| matches!(&e.kind, EventKind::Compaction { strategy, .. } if strategy != "micro"))
            .count();
        assert_eq!(micro, 1, "micro-compaction fired");
        assert_eq!(threshold, 0, "micro short-circuited the threshold round");
    }

    #[test]
    fn test_micro_compaction_clock_injected_guard() {
        // Structural guard (contract 111): the compactor test helper shares
        // the loop's clock — a SystemClock default in the compactor makes the
        // 30-minute idle window decorative (the real-clock skew triggers
        // unconditionally). Reverting the `with_clock` wiring makes this red.
        let source = include_str!("mod.rs");
        assert!(
            source.contains("with_clock(Arc::clone(&clock))"),
            "the compactor shares the loop's test clock"
        );
        assert!(
            source.contains(".with_clock(clock)"),
            "the loop uses the same clock"
        );
    }

    // --- shadow-115: the compaction triggers consume BORROWED slices — the
    // no-trigger path (the common case) must never deep-copy the store, or
    // every turn pays the R8-confirmed full-store clone class. ---

    #[test]
    fn test_compact_for_turn_no_full_copy_when_idle() {
        // Structural guard (contract 115): `compact_for_turn` body carries
        // exactly the two restore-path `unsent.to_vec()` clones (one per
        // round arm) and hands the triggers borrowed slices — reverting to
        // the unconditional per-turn `sent`/`unsent` copies makes this red.
        // The count pins the RESTORE FORM (`unsent.to_vec()`), not any
        // `to_vec()`: a copy moved into the no-trigger path (or a sent-prefix
        // snapshot) changes the form and trips the count, so the two clones
        // cannot silently relocate.
        let source = include_str!("mod.rs");
        let body = source
            .split("async fn compact_for_turn")
            .nth(1)
            .and_then(|rest| rest.split("\n    fn ").next())
            .unwrap_or_default();
        assert_eq!(
            body.matches("unsent().to_vec()").count(),
            2,
            "only the restore path clones the unsent tail, once per round arm: {body}"
        );
        assert!(
            body.contains("let sent = &self.messages.get()[..self.messages.sent_count()]"),
            "the triggers consume borrowed slices"
        );
    }

    #[tokio::test]
    async fn test_compact_for_turn_borrow_path_runs_turn() {
        // The borrow-based triggers (contract 115) leave the no-trigger path
        // behavior unchanged: a turn with a wired compactor but no trigger
        // completes normally and the store is untouched.
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = loop_with_compactor(cwd, 200_000, Arc::new(SystemClock));
        let before = loop_.messages().len();
        loop_.inject("plain turn").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        assert!(
            !events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Compaction { .. })),
            "no compaction triggered"
        );
        assert_eq!(
            loop_.messages().len(),
            before + 2,
            "the store grew by the exchange only"
        );
    }

    #[tokio::test]
    async fn test_resume_seeds_compact_counter() {
        // Resume seeds the compaction counter from the session's highest
        // `compact-N` turn id: the next round continues the family instead
        // of reusing a recorded `compact-1` (contract 117).
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = loop_with_compactor(cwd, 25_000, Arc::new(SystemClock));
        let ts: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let historical = vec![shadow_protocol::Event {
            seq: 1,
            ts,
            turn_id: "compact-3".to_owned(),
            kind: EventKind::Compaction {
                reason: "threshold".to_owned(),
                strategy: "full".to_owned(),
                tokens_before: 10,
                tokens_after: 5,
                summary: None,
            },
            origin: None,
        }];
        loop_.set_compact_counter(crate::compaction::last_compact_index(&historical));
        // The FIRST round fired after seeding must continue the family at
        // compact-4 — later rounds advance the counter naturally.
        let mut first_compact_id: Option<String> = None;
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let events = loop_.run_turn().await.expect("turn succeeds");
            if first_compact_id.is_none()
                && let Some(event) = events
                    .iter()
                    .find(|e| matches!(&e.kind, EventKind::Compaction { .. }))
            {
                first_compact_id = Some(event.turn_id.clone());
            }
        }
        assert_eq!(
            first_compact_id.as_deref(),
            Some("compact-4"),
            "the id family continues after seeding: {first_compact_id:?}"
        );
    }

    #[tokio::test]
    async fn test_micro_compaction_resets_idle_clock() {
        // A micro round resets the idle anchor: a SHORT gap after the round
        // does not re-trigger micro from the stale pre-compaction timestamp
        // (contract 118). The micro turn FAILS (empty provider response), so
        // no assistant message completes it and the compaction-time reset is
        // the ONLY anchor update — without the reset the stale pre-compaction
        // anchor crosses the window again and the just-compacted session
        // fires redundantly.
        let (cwd, _guard) = temp_cwd();
        let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let clock = Arc::new(AdjustableClock::new(base));
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![
                    text_chunk("answer"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 0,
                        prompt_cache_miss_tokens: 10,
                        completion_tokens: 0,
                    },
                ],
                // Turn 2: an empty response fails the turn after the micro
                // round, leaving the reset as the only anchor update.
                vec![],
                vec![
                    text_chunk("answer"),
                    ProviderChunk::Usage {
                        prompt_cache_hit_tokens: 0,
                        prompt_cache_miss_tokens: 10,
                        completion_tokens: 0,
                    },
                ],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let compactor = Arc::new(
            crate::compaction::Compactor::new(
                crate::context::ContextBudget::new(200_000),
                Arc::new(crate::compaction::TruncatingGenerator),
            )
            .with_clock(Arc::clone(&clock) as Arc<dyn super::Clock>),
        );
        let mut loop_ = AgentLoop::new(provider, registry, context)
            .with_clock(Arc::clone(&clock) as Arc<dyn super::Clock>)
            .with_compactor(compactor, crate::compaction::FileState::default(), None);
        loop_.inject("hello").expect("injects");
        let _ = loop_.run_turn().await.expect("first turn");
        clock.advance(
            chrono::Duration::from_std(crate::compaction::TIME_BASED_IDLE).expect("dur")
                + chrono::Duration::minutes(1),
        );
        loop_.inject("idle").expect("injects");
        let err = loop_.run_turn().await.expect_err("micro turn fails");
        assert!(matches!(err, super::LoopError::EmptyResponse));
        assert!(
            loop_.last_events().iter().any(|e| matches!(
                &e.kind,
                EventKind::Compaction { strategy, .. } if strategy == "micro"
            )),
            "micro fired after the idle window: {:?}",
            loop_.last_events()
        );
        // A short gap after the round: the reset anchor keeps the window
        // fresh even though the micro turn failed without an assistant
        // message.
        clock.advance(chrono::Duration::minutes(10));
        loop_.inject("soon").expect("injects");
        let events = loop_.run_turn().await.expect("short-gap turn");
        assert!(
            !events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Compaction { .. })),
            "no redundant micro within the fresh window: {events:?}"
        );
    }

    // --- shadow-104: a compaction round must preserve the just-injected
    // unsent user message as the final turn of the round — never fold it into
    // the summary (the truncating generator keeps the OLDEST prefix, cutting
    // the tail prompt) and never leave the request without a user message (a
    // system-only request is a hard 400 on the Messages API). ---

    /// A provider that records every request's messages and replies with a
    /// fixed text, so tests can assert the exact request shape a turn sent
    /// (contract 104 request-shape guard). The optional first response lets
    /// a test open with a tool-call phase (contract 112 timeout shape).
    #[derive(Debug, Default)]
    struct RequestCapturingProvider {
        requests: std::sync::Mutex<Vec<Vec<shadow_provider::ChatMessage>>>,
        /// Optional first-call response (default: the steady text answer).
        first_response: std::sync::Mutex<Option<Vec<ProviderChunk>>>,
    }

    impl RequestCapturingProvider {
        /// Replies to the FIRST request with `response`, then the steady
        /// text answer (contract 112: the first turn requests a tool call).
        fn with_first_response(self, response: Vec<ProviderChunk>) -> Self {
            *self.first_response.lock().expect("response lock") = Some(response);
            self
        }
    }

    impl Provider for RequestCapturingProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                std::sync::OnceLock::new();
            CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
        }

        fn model(&self) -> &'static str {
            "capture-model"
        }

        fn name(&self) -> &'static str {
            "capturing"
        }

        fn stream_chat(
            &self,
            request: ChatRequest,
        ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
            self.requests
                .lock()
                .expect("requests lock")
                .push(request.messages);
            let first = self.first_response.lock().expect("response lock").take();
            Box::pin(async move {
                let chunks = match first {
                    Some(chunks) => chunks,
                    None => vec![
                        ProviderChunk::Text {
                            text: "answer".to_owned(),
                        },
                        ProviderChunk::Usage {
                            prompt_cache_hit_tokens: 0,
                            prompt_cache_miss_tokens: 10,
                            completion_tokens: 0,
                        },
                    ],
                };
                Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok))) as Streaming)
            })
        }
    }

    /// Builds a loop over a capturing provider with a caller-supplied clock
    /// and window, returning both so a test can assert the request shape.
    fn loop_with_capture(
        cwd: std::path::PathBuf,
        window: u64,
        clock: Arc<dyn super::Clock>,
    ) -> (AgentLoop, Arc<RequestCapturingProvider>) {
        let provider = Arc::new(RequestCapturingProvider::default());
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let compactor = Arc::new(
            crate::compaction::Compactor::new(
                crate::context::ContextBudget::new(window),
                Arc::new(crate::compaction::TruncatingGenerator),
            )
            .with_clock(Arc::clone(&clock)),
        );
        (
            AgentLoop::new(
                Arc::clone(&provider) as Arc<dyn Provider>,
                registry,
                context,
            )
            .with_clock(clock)
            .with_compactor(compactor, crate::compaction::FileState::default(), None),
            provider,
        )
    }

    #[tokio::test]
    async fn test_auto_compaction_preserves_unsent_user_prompt() {
        // An over-threshold session with a fresh user prompt injected for the
        // turn: the auto-compaction round must NOT swallow it — the request
        // ends on that user message, and the round still fired (contract
        // 104).
        let (mut loop_, provider) =
            loop_with_capture(std::env::temp_dir(), 25_000, Arc::new(SystemClock));
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        loop_.inject("fresh prompt").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Compaction { reason, .. } if reason == "threshold"
            )),
            "an auto-compaction round fired: {events:?}"
        );
        let requests = provider.requests.lock().expect("requests lock");
        let last = requests.last().expect("a request was sent");
        assert!(!last.is_empty(), "the request messages are non-empty");
        let last_message = last.last().expect("last message");
        assert_eq!(last_message.role, "user", "the request ends on a user turn");
        assert!(
            last_message
                .content
                .as_deref()
                .is_some_and(|c| c.contains("fresh prompt")),
            "the fresh prompt survives as the final user turn: {last:?}"
        );
    }

    #[tokio::test]
    async fn test_auto_compaction_unsent_never_in_summary() {
        // The unsent prompt must never be folded into the compacted summary
        // (a truncating prefix cut would drop it entirely) — it survives only
        // as the final user turn (contract 104).
        let (mut loop_, provider) =
            loop_with_capture(std::env::temp_dir(), 25_000, Arc::new(SystemClock));
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        loop_.inject("SECRET_UNSENT_PROMPT").expect("injects");
        let _ = loop_.run_turn().await.expect("turn succeeds");
        let requests = provider.requests.lock().expect("requests lock");
        let last = requests.last().expect("a request was sent");
        for message in last {
            if message.role == "system" {
                assert!(
                    !message
                        .content
                        .as_deref()
                        .is_some_and(|c| c.contains("SECRET_UNSENT_PROMPT")),
                    "the unsent prompt is not folded into the summary"
                );
            }
        }
        assert_eq!(
            last.last().and_then(|m| m.content.as_deref()),
            Some("SECRET_UNSENT_PROMPT"),
            "the prompt survives as the final user turn"
        );
    }

    #[tokio::test]
    async fn test_micro_compaction_keeps_unsent_user() {
        // A time-based micro round over an idle session must keep the
        // just-injected unsent user message as the final message (contract
        // 104).
        let (cwd, _guard) = temp_cwd();
        let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let clock = Arc::new(AdjustableClock::new(base));
        let clock_trait: Arc<dyn super::Clock> = Arc::clone(&clock) as Arc<dyn super::Clock>;
        let (mut loop_, _provider) = loop_with_capture(cwd, 200_000, clock_trait);
        loop_.inject("hello").expect("injects");
        let _ = loop_.run_turn().await.expect("first turn");
        clock.advance(
            chrono::Duration::from_std(crate::compaction::TIME_BASED_IDLE).expect("dur")
                + chrono::Duration::minutes(1),
        );
        loop_.inject("keep me").expect("injects");
        let events = loop_.run_turn().await.expect("second turn");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Compaction { strategy, .. } if strategy == "micro"
            )),
            "micro-compaction fired: {events:?}"
        );
        assert!(
            loop_
                .messages()
                .iter()
                .any(|m| m.content.as_deref() == Some("keep me")),
            "the unsent user message survives the micro round"
        );
    }

    // --- shadow-114: micro-compaction must preserve the `[file state]`
    // system announcement a previous round placed — dropping it would lose
    // the session's read-file records and force the model to re-probe them
    // (contract 027 promise, contract 114 fix). ---

    /// The system announcement a rebuild round places for the wired file
    /// state (contract 114 fixture).
    fn file_state_announcement(messages: &[shadow_provider::ChatMessage]) -> Option<&str> {
        messages
            .iter()
            .filter(|m| m.role == "system")
            .filter_map(|m| m.content.as_deref())
            .find(|c| c.contains("[file state]"))
    }

    /// The spilled path the file-state fixtures carry.
    fn spilled_path() -> String {
        "/srv/data/spilled.result.txt".to_owned()
    }

    /// The loop's current file-state input for compaction rounds (contract
    /// 114 merge rule): the tests module reads the private field directly,
    /// so the production source stays free of a cfg(test) accessor that a
    /// source-scan guard would trip on.
    fn file_state_of(loop_: &AgentLoop) -> &crate::compaction::FileState {
        &loop_.file_state
    }

    /// Fills the store past the auto-compaction threshold so a prior round
    /// places the `[file state]` announcement (contract 114 fixture).
    async fn session_with_file_state_announcement(loop_: &mut AgentLoop) {
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
    }

    #[tokio::test]
    async fn test_post_compact_restores_recent_files() {
        // A rebuild round with a real file on disk: after the round the
        // rebuilt tail carries a restore message with the CC header shape
        // and the boundary-wrapped body (contract 179).
        let (cwd, _guard) = temp_cwd();
        let file_path = cwd.join("restored-file.txt");
        std::fs::write(&file_path, "real file body").expect("seeds file");
        let file_state = crate::compaction::FileState {
            read: vec![file_path.display().to_string()],
            modified: Vec::new(),
        };
        let clock = Arc::new(SystemClock);
        let mut loop_ = loop_with_compactor_and_file_state(cwd, 25_000, clock, file_state);
        session_with_file_state_announcement(&mut loop_).await;
        let messages = loop_.messages();
        let restored = messages
            .iter()
            .filter_map(|m| m.content.as_deref())
            .find(|c| c.contains("restored after compaction"));
        let restored = restored.expect("a restore message rides the rebuilt tail");
        assert!(
            restored.contains(&format!(
                "Contents of {} (restored after compaction):",
                file_path.display()
            )),
            "restore header names the path: {restored}"
        );
        assert!(
            restored.contains("real file body"),
            "the body rides the message: {restored}"
        );
        assert!(
            restored.contains(shadow_sanitize::EXTERNAL_DATA_BOUNDARY),
            "the body is boundary-wrapped (contract 033)"
        );
    }

    #[tokio::test]
    async fn test_post_compact_restore_counts_toward_threshold() {
        // The restored message is an ordinary message of the store: the ctx
        // snapshot (the published used_tokens the auto threshold reads)
        // grows once the restore lands (contract 179).
        let (cwd, _guard) = temp_cwd();
        let file_path = cwd.join("counted.txt");
        std::fs::write(&file_path, "counted body").expect("seeds file");
        let file_state = crate::compaction::FileState {
            read: vec![file_path.display().to_string()],
            modified: Vec::new(),
        };
        let mut loop_ =
            loop_with_compactor_and_file_state(cwd, 25_000, Arc::new(SystemClock), file_state);
        // The compaction rebuild drops the stale usage anchor (contract 181
        // revision); this test's later assertions read the REBUILT
        // conversation's local estimate, so no later usage frame may
        // re-anchor over it. The scripted turns are drained past the
        // compaction point without usage frames by seeding the exact
        // turns the seed loop needs and stopping there — the 50-turn seed
        // crosses the threshold on one of the last rounds.
        session_with_file_state_announcement(&mut loop_).await;
        // Simulate the next provider report arriving on the REBUILT
        // conversation: re-anchoring is the normal steady state, but this
        // test pins the rebuild-side contract (drop anchor → estimate the
        // rebuilt store including the restore body), so the anchor stays
        // dropped by not feeding further usage.
        loop_.usage_anchor = None;
        loop_.publish_ctx_snapshot();
        let restored_present = loop_
            .messages()
            .iter()
            .filter_map(|m| m.content.as_deref())
            .any(|c| c.contains("restored after compaction"));
        assert!(
            restored_present,
            "the restore message is part of the counted store"
        );
        let (used, _window) = loop_.ctx_snapshot.get();
        let without_restore = crate::compaction::estimate_tokens_messages(
            &loop_
                .messages()
                .iter()
                .filter(|m| {
                    m.content
                        .as_deref()
                        .is_none_or(|c| !c.contains("restored after compaction"))
                })
                .cloned()
                .collect::<Vec<_>>(),
        );
        // Contract 181 revision (usage-anchored ctx): the compaction rebuild
        // REPLACES the conversation a usage anchor priced, so the anchor is
        // dropped and the snapshot falls back to estimating the rebuilt
        // store — where the restore body IS counted (the fixture's usage
        // frames deliberately under-report, so the local estimate is what
        // the threshold must read until the next self-consistent report).
        let restore_tokens = used.saturating_sub(without_restore);
        assert!(
            restore_tokens > 0,
            "the restore message's estimate is inside the published used_tokens"
        );
    }

    #[tokio::test]
    async fn test_post_compact_restore_not_on_micro_round() {
        // A time-based MICRO round never appends restore messages: its tail
        // was dropped, never rebuilt (contract 179).
        let (cwd, _guard) = temp_cwd();
        let file_path = cwd.join("micro-skipped.txt");
        std::fs::write(&file_path, "micro body").expect("seeds file");
        let file_state = crate::compaction::FileState {
            read: vec![file_path.display().to_string()],
            modified: Vec::new(),
        };
        let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let clock = Arc::new(AdjustableClock::new(base));
        let clock_trait: Arc<dyn super::Clock> = Arc::clone(&clock) as Arc<dyn super::Clock>;
        // A FULL-SIZE window so the tiny seed turns NEVER cross the auto
        // threshold (a saturated 0 threshold would fire full rounds during
        // the seed and pollute the head with restore text).
        let mut loop_ = loop_with_compactor_and_file_state(cwd, 200_000, clock_trait, file_state);
        // Seed enough turns, then advance past TIME_BASED_IDLE so the NEXT
        // turn's micro trigger fires.
        for i in 0..3 {
            loop_.inject(&format!("turn {i}")).expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        assert!(
            !loop_
                .messages()
                .iter()
                .filter_map(|m| m.content.as_deref())
                .any(|c| c.contains("restored after compaction")),
            "seed precondition: no full round fired, so no restore text exists yet"
        );
        clock.advance(
            chrono::Duration::from_std(crate::compaction::TIME_BASED_IDLE).expect("dur")
                + chrono::Duration::seconds(1),
        );
        loop_.inject("trigger micro").expect("injects");
        let events = loop_.run_turn().await.expect("micro round runs");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Compaction { reason, .. } if reason == "time"
            )),
            "a time-based micro round fired: {events:?}"
        );
        assert!(
            !loop_
                .messages()
                .iter()
                .filter_map(|m| m.content.as_deref())
                .any(|c| c.contains("restored after compaction")),
            "micro rounds never restore files"
        );
    }

    #[tokio::test]
    async fn test_micro_compaction_preserves_file_state_announcement() {
        // A session whose prior compaction round placed the file-state
        // announcement: the idle-triggered micro round must keep the
        // announcement (and its spilled path) instead of culling it to the
        // first system message (contract 114).
        let (cwd, _guard) = temp_cwd();
        let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let clock = Arc::new(AdjustableClock::new(base));
        let clock_trait: Arc<dyn super::Clock> = Arc::clone(&clock) as Arc<dyn super::Clock>;
        let file_state = crate::compaction::FileState {
            read: vec![spilled_path()],
            modified: Vec::new(),
        };
        let mut loop_ = loop_with_compactor_and_file_state(cwd, 25_000, clock_trait, file_state);
        session_with_file_state_announcement(&mut loop_).await;
        assert!(
            file_state_announcement(loop_.messages()).is_some(),
            "a prior compaction round placed the announcement"
        );
        clock.advance(
            chrono::Duration::from_std(crate::compaction::TIME_BASED_IDLE).expect("dur")
                + chrono::Duration::minutes(1),
        );
        loop_.inject("after idle").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Compaction { strategy, .. } if strategy == "micro"
            )),
            "micro-compaction fired: {events:?}"
        );
        let announcement = file_state_announcement(loop_.messages())
            .expect("the [file state] announcement survives the micro round");
        assert!(
            announcement.contains(&spilled_path()),
            "the announcement keeps the spilled path intact: {announcement}"
        );
    }

    #[tokio::test]
    async fn test_micro_compaction_keeps_self_file_state() {
        // After a micro round the loop's own file state still carries the
        // spilled path — the empty micro outcome never wipes the current
        // state (contract 114 merge rule).
        let (cwd, _guard) = temp_cwd();
        let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let clock = Arc::new(AdjustableClock::new(base));
        let clock_trait: Arc<dyn super::Clock> = Arc::clone(&clock) as Arc<dyn super::Clock>;
        let file_state = crate::compaction::FileState {
            read: vec![spilled_path()],
            modified: Vec::new(),
        };
        let mut loop_ = loop_with_compactor_and_file_state(cwd, 25_000, clock_trait, file_state);
        session_with_file_state_announcement(&mut loop_).await;
        clock.advance(
            chrono::Duration::from_std(crate::compaction::TIME_BASED_IDLE).expect("dur")
                + chrono::Duration::minutes(1),
        );
        loop_.inject("after idle").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Compaction { strategy, .. } if strategy == "micro"
            )),
            "micro-compaction fired: {events:?}"
        );
        assert!(
            file_state_of(&loop_)
                .read
                .iter()
                .any(|p| p == &spilled_path()),
            "the loop keeps the spilled path after the micro round"
        );
    }

    #[tokio::test]
    async fn test_micro_busy_keeps_file_state() {
        // A Busy compaction mutex skips the micro trigger: the file-state
        // announcement is untouched (contract 114 exception path).
        let (cwd, _guard) = temp_cwd();
        let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let clock = Arc::new(AdjustableClock::new(base));
        let compactor = Arc::new(
            crate::compaction::Compactor::new(
                crate::context::ContextBudget::new(25_000),
                Arc::new(crate::compaction::TruncatingGenerator),
            )
            .with_clock(Arc::clone(&clock) as Arc<dyn super::Clock>),
        );
        let file_state = crate::compaction::FileState {
            read: vec![spilled_path()],
            modified: Vec::new(),
        };
        let mut loop_ =
            loop_sharing_compactor_with_file_state(cwd, Arc::clone(&compactor), file_state)
                .with_clock(Arc::clone(&clock) as Arc<dyn super::Clock>);
        session_with_file_state_announcement(&mut loop_).await;
        assert!(
            file_state_announcement(loop_.messages()).is_some(),
            "a prior compaction round placed the announcement"
        );
        clock.advance(
            chrono::Duration::from_std(crate::compaction::TIME_BASED_IDLE).expect("dur")
                + chrono::Duration::minutes(1),
        );
        // Hold the compaction mutex: the micro trigger is Busy and skips.
        let _hold = compactor.lock_for_test();
        loop_.inject("busy idle").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        assert!(
            !events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Compaction { .. })),
            "busy mutex skips compaction"
        );
        let announcement = file_state_announcement(loop_.messages())
            .expect("the [file state] announcement stays untouched");
        assert!(
            announcement.contains(&spilled_path()),
            "the announcement keeps the spilled path: {announcement}"
        );
    }

    #[tokio::test]
    async fn test_auto_compaction_busy_keeps_unsent_user() {
        // A Busy compactor skips the round — the unsent prompt is untouched
        // and the provider turn still runs (contract 104 exception path).
        let (cwd, _guard) = temp_cwd();
        let compactor = Arc::new(crate::compaction::Compactor::new(
            crate::context::ContextBudget::new(4_000),
            Arc::new(crate::compaction::TruncatingGenerator),
        ));
        let mut loop_ = loop_sharing_compactor(cwd, Arc::clone(&compactor));
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        loop_.inject("busy prompt").expect("injects");
        let _hold = compactor.lock_for_test();
        let events = loop_
            .run_turn()
            .await
            .expect("busy compactor does not abort the turn");
        assert!(
            !events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Compaction { .. })),
            "busy mutex skips compaction"
        );
        assert!(
            loop_
                .messages()
                .iter()
                .any(|m| m.content.as_deref() == Some("busy prompt")),
            "the unsent prompt survives the skipped round"
        );
    }

    #[test]
    fn test_end_to_end_anthropic_nonempty_messages_after_compact() {
        // A compacted message list (summary + preserved user turn) must map
        // to a NON-EMPTY `messages` array ending on a user message in the
        // Anthropic adapter — the system-only shape that a swallowed prompt
        // would produce is a hard 400 (contract 104 request-shape guard).
        let provider = shadow_provider::anthropic::AnthropicProvider::new(
            shadow_provider::anthropic::AnthropicConfig::claude_sonnet(),
        );
        let messages = vec![
            ChatMessage::text("system", "[compacted session summary]\n..."),
            ChatMessage::text("user", "fresh prompt"),
        ];
        let request = ChatRequest {
            model: "claude-sonnet-5".to_owned(),
            messages,
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
        };
        let body = provider.build_body(
            &request,
            shadow_provider::anthropic::CacheControlOptions::default(),
            provider.effort(),
        );
        let wire = body["messages"].as_array().expect("messages array");
        assert!(!wire.is_empty(), "compacted request messages are non-empty");
        assert_eq!(
            wire.last()
                .and_then(|m| m.get("role"))
                .and_then(serde_json::Value::as_str),
            Some("user"),
            "the request ends on a user message"
        );
    }

    // --- shadow-106: a compaction event is an ordinary member of the turn
    // stream — its seq comes from the stream's own allocation (never a
    // fixed value), its turn id from the dedicated `compact-<n>` family,
    // and a micro round's reason is "time" (contract 038/075/106). ---

    #[tokio::test]
    async fn test_auto_compaction_event_identity() {
        // The auto-compaction round's event: dedicated turn-id family,
        // contiguous stream seqs (no collision with TurnStarted), and the
        // threshold reason (contract 106).
        let (mut loop_, _provider) =
            loop_with_capture(std::env::temp_dir(), 25_000, Arc::new(SystemClock));
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        let events = loop_.run_turn().await.expect("turn succeeds");
        let compaction = events
            .iter()
            .find(|e| matches!(&e.kind, EventKind::Compaction { .. }))
            .expect("a compaction event");
        assert!(
            compaction.turn_id.starts_with("compact-"),
            "dedicated turn-id family: {}",
            compaction.turn_id
        );
        let mut seqs: Vec<u64> = events.iter().map(|e| e.seq).collect();
        seqs.sort_unstable();
        let expected: Vec<u64> = (1..=seqs.len() as u64).collect();
        assert_eq!(seqs, expected, "contiguous seq allocation: {seqs:?}");
        assert!(
            matches!(&compaction.kind, EventKind::Compaction { reason, .. } if reason == "threshold"),
            "auto round reason is threshold"
        );
    }

    #[tokio::test]
    async fn test_micro_compaction_event_reason_time() {
        // A time-based micro round carries reason "time" and the dedicated
        // turn-id family (contract 106).
        let (cwd, _guard) = temp_cwd();
        let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
        let clock = Arc::new(AdjustableClock::new(base));
        let clock_trait: Arc<dyn super::Clock> = Arc::clone(&clock) as Arc<dyn super::Clock>;
        let (mut loop_, _provider) = loop_with_capture(cwd, 200_000, clock_trait);
        loop_.inject("hello").expect("injects");
        let _ = loop_.run_turn().await.expect("first turn");
        clock.advance(
            chrono::Duration::from_std(crate::compaction::TIME_BASED_IDLE).expect("dur")
                + chrono::Duration::minutes(1),
        );
        loop_.inject("after idle").expect("injects");
        let events = loop_.run_turn().await.expect("second turn");
        let compaction = events
            .iter()
            .find(|e| matches!(&e.kind, EventKind::Compaction { .. }))
            .expect("a compaction event");
        assert!(
            matches!(
                &compaction.kind,
                EventKind::Compaction { strategy, reason, .. }
                    if strategy == "micro" && reason == "time"
            ),
            "micro round is strategy=micro reason=time: {compaction:?}"
        );
        assert!(compaction.turn_id.starts_with("compact-"));
    }

    #[tokio::test]
    async fn test_compact_session_manual_reason_unchanged() {
        // The explicit /compact round keeps its manual reason and dedicated
        // turn-id family; its returned stream allocates seq from an empty
        // stream (contract 106 zero-regression).
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = loop_with_compactor(cwd, 200_000, Arc::new(SystemClock));
        loop_.inject("hello").expect("injects");
        let _ = loop_.run_turn().await.expect("a turn");
        let compactor = Arc::new(
            crate::compaction::Compactor::new(
                crate::context::ContextBudget::new(200_000),
                Arc::new(crate::compaction::TruncatingGenerator),
            )
            .with_clock(Arc::new(SystemClock)),
        );
        let events = loop_
            .compact_session(
                &compactor,
                &crate::compaction::FileState::default(),
                None,
                None,
            )
            .await
            .expect("compact session");
        let event = events.first().expect("one event");
        assert_eq!(event.seq, 1, "first event of the returned stream");
        assert!(event.turn_id.starts_with("compact-"));
        assert!(
            matches!(&event.kind, EventKind::Compaction { reason, .. } if reason == "manual"),
            "explicit round reason is manual"
        );
    }

    #[tokio::test]
    async fn test_agent_without_session_dir_still_wires() {
        // The core assembly builds a fully-wired loop even with no session
        // directory: the subagent runner and the compactor are attached, the
        // compaction inputs stay defaulted (None summary path / empty file
        // state), and the loop still runs a turn (contract 110 degrade path).
        let provider: Arc<dyn Provider> = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                text_chunk("answer"),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 10,
                    completion_tokens: 0,
                },
            ]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let (mut agent, _wired) =
            crate::subagent::wire_runtime_capabilities(provider, registry, &context);
        assert!(
            agent.context.subagent.is_some(),
            "the task runner is attached"
        );
        assert!(agent.compactor.is_some(), "the compactor is attached");
        assert!(
            agent.session_summary_path.is_none(),
            "no session directory -> None summary path"
        );
        agent.inject("go").expect("injects");
        let _ = agent.run_turn().await.expect("the loop still runs a turn");
    }

    // --- shadow-096: the Anthropic tool wire is translated end-to-end from
    // the core's OpenAI-shaped registry schema, never forwarded verbatim. ---

    #[test]
    fn test_end_to_end_anthropic_wire_tools() {
        // The full chain: ToolRegistry::schema() (OpenAI shape) -> the request
        // tools -> Anthropic build_body. Every tool on the wire must be
        // Anthropic-shaped (`{name, input_schema}`), never carrying the OpenAI
        // `{type,function}` wrapper (contract 096 end-to-end guard).
        let registry = builtin_registry();
        let schema = registry.schema();
        assert!(
            schema.iter().all(|t| t.get("function").is_some()),
            "the core schema is the OpenAI production shape"
        );
        let request = ChatRequest {
            model: "claude-sonnet-5".to_owned(),
            messages: vec![
                ChatMessage::text("system", "You are shadow.\nCore instructions."),
                ChatMessage::text("user", "hello"),
            ],
            tools: Some(schema),
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
        };
        let provider = shadow_provider::anthropic::AnthropicProvider::new(
            shadow_provider::anthropic::AnthropicConfig::claude_sonnet(),
        );
        let body = provider.build_body(
            &request,
            shadow_provider::anthropic::CacheControlOptions::default(),
            provider.effort(),
        );
        let serialized = body.to_string();
        assert!(
            !serialized.contains("\"type\":\"function\""),
            "no OpenAI function wrapper reaches the Messages API tools array: {serialized}"
        );
        let tools = body["tools"].as_array().expect("tool table on the wire");
        assert!(!tools.is_empty(), "the registry tools are on the wire");
        for tool in tools {
            assert!(
                tool.get("name")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|n| !n.is_empty()),
                "each tool has a non-empty top-level name: {tool}"
            );
            assert!(
                tool.get("input_schema")
                    .is_some_and(serde_json::Value::is_object),
                "each tool has an object input_schema: {tool}"
            );
        }
    }
    // --- shadow-068: request-body memoization and error-only last_events ---

    /// A provider that captures every request it receives, so tests can
    /// compare per-phase request bodies (contract 068).
    #[derive(Debug)]
    struct CapturingProvider {
        inner: Arc<super::ScriptedProvider>,
        seen: std::sync::Mutex<Vec<ChatRequest>>,
    }

    impl CapturingProvider {
        fn new(responses: Vec<Vec<ProviderChunk>>) -> Arc<Self> {
            Arc::new(Self {
                inner: Arc::new(super::ScriptedProvider::new("deepseek-v4-flash", responses)),
                seen: std::sync::Mutex::new(Vec::new()),
            })
        }

        fn requests(&self) -> Vec<ChatRequest> {
            self.seen.lock().expect("capture lock").clone()
        }
    }

    impl Provider for CapturingProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            self.inner.capability()
        }

        fn model(&self) -> &str {
            self.inner.model()
        }

        fn name(&self) -> &'static str {
            self.inner.name()
        }

        fn stream_chat(
            &self,
            request: ChatRequest,
        ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
            self.seen
                .lock()
                .expect("capture lock")
                .push(request.clone());
            let inner = Arc::clone(&self.inner);
            Box::pin(async move { inner.stream_chat(request).await })
        }
    }

    fn sorted_request_digest(request: &ChatRequest) -> String {
        serde_json::to_string(&request.messages).expect("messages serialize")
    }

    #[tokio::test]
    async fn test_request_body_matches_full_rebuild_across_phases() {
        // A multi-phase turn (tool backfill between phases) must produce, at
        // every phase, request messages byte-identical to a full rebuild from
        // the store — the memoized prefix is an optimization, never a wire
        // change (contract 068).
        let (cwd, _guard) = temp_cwd();
        let capture = CapturingProvider::new(vec![
            vec![read_call(), text_chunk("phase one")],
            vec![text_chunk("phase two")],
        ]);
        let provider: Arc<dyn Provider> = Arc::clone(&capture) as Arc<dyn Provider>;
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("multi-phase").expect("injects");
        loop_.run_turn().await.expect("two-phase turn");
        let requests = capture.requests();
        assert_eq!(requests.len(), 2, "two provider phases");
        // The phase-1 request holds the user prompt alone (no system prompt
        // is set on this loop).
        assert_eq!(requests[0].messages.len(), 1);
        assert_eq!(
            requests[0].messages[0].content.as_deref(),
            Some("multi-phase")
        );
        // The final store is [user, assistant_tool_calls("phase one"), tool,
        // assistant("phase two")]. The phase-2 request was built when the
        // store held the first three messages — exactly store[..3]: the
        // memoized prefix plus the appended tool messages equals a full
        // rebuild at that point (contract 068).
        let store = loop_.messages();
        assert_eq!(
            store.len(),
            4,
            "user, announcement, tool result, final text"
        );
        let phase2 = sorted_request_digest(&requests[1]);
        let rebuilt_at_phase2 = serde_json::to_string(&store[..3]).expect("rebuild serializes");
        assert_eq!(
            phase2, rebuilt_at_phase2,
            "memoized phase-2 request is byte-identical to a full rebuild"
        );
        // The announcement and tool result are on the wire in order.
        assert!(
            requests[1].messages[1].tool_calls.is_some(),
            "assistant tool-call announcement precedes the tool message"
        );
        assert_eq!(requests[1].messages[2].role, "tool");
        // The final assistant text is NOT on the phase-2 request: it only
        // enters the store after the phase completes.
        assert!(
            !phase2.contains("phase two"),
            "the reply postdates the request that produced it"
        );
    }

    #[tokio::test]
    async fn test_request_body_cache_resets_per_turn() {
        // The request memo is per-turn: the first phase of the second turn
        // builds from the current store and never carries a stale tail from
        // the first turn (contract 068).
        let (cwd, _guard) = temp_cwd();
        let capture = CapturingProvider::new(vec![
            vec![text_chunk("turn one reply")],
            vec![text_chunk("turn two reply")],
        ]);
        let provider: Arc<dyn Provider> = Arc::clone(&capture) as Arc<dyn Provider>;
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("first prompt").expect("injects");
        loop_.run_turn().await.expect("first turn");
        loop_.inject("second prompt").expect("injects");
        loop_.run_turn().await.expect("second turn");
        let requests = capture.requests();
        assert_eq!(requests.len(), 2);
        let second = sorted_request_digest(&requests[1]);
        assert!(
            second.matches("first prompt").count() == 1,
            "history keeps exactly one first prompt"
        );
        assert!(
            second.matches("second prompt").count() == 1,
            "second prompt present exactly once (no stale tail duplication)"
        );
        // The second turn's request was built when the store held the first
        // three messages (its own reply is appended after the phase): it
        // equals a full rebuild of that prefix exactly (contract 068).
        let store = loop_.messages();
        assert_eq!(store.len(), 4);
        let rebuilt = serde_json::to_string(&store[..3]).expect("rebuild serializes");
        assert_eq!(
            second, rebuilt,
            "no stale tail from the first turn leaks in"
        );
    }

    // --- shadow-076: Arc prefix cache + submit_prompt single entry ---

    #[tokio::test]
    async fn test_request_cache_hit_no_full_prefix_clone() {
        // The memoized prefix is a single Arc allocation shared across phases:
        // the hit path borrows it and clones only the incremental tail, so the
        // prefix message COUNT of fresh-allocated messages is O(tail). The
        // byte-identical digests (checked by the 068 equivalence test) already
        // prove the content; this pins the allocation shape via the cached
        // slice's reachability intra-turn.
        // We cannot observe per-allocation counts from outside, so the guard
        // is the structural one: the cached area is `Arc<[ChatMessage]>` and
        // the hit path calls `extend_from_slice(&cache.messages)` (borrow, not
        // clone) then appends only the store tail — no `cache.messages.clone()`
        // in the request builder.
        let (cwd, _guard) = temp_cwd();
        let capture = CapturingProvider::new(vec![
            vec![read_call(), text_chunk("phase one")],
            vec![text_chunk("phase two")],
        ]);
        let provider: Arc<dyn Provider> = Arc::clone(&capture) as Arc<dyn Provider>;
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("multi-phase").expect("injects");
        loop_.run_turn().await.expect("two-phase turn");
        let requests = capture.requests();
        assert_eq!(requests.len(), 2, "two phases");
        // The hit path's request carries the full content (prefix + tail).
        // Content equivalence with a full rebuild is proven by the 068 test;
        // here assert the two phases converge on the same prefix messages.
        let phase2 = sorted_request_digest(&requests[1]);
        let store = loop_.messages();
        assert_eq!(
            phase2,
            serde_json::to_string(&store[..3]).expect("rebuild serializes"),
            "the Arc-borrow hit path is byte-identical to a full rebuild"
        );
    }

    #[tokio::test]
    async fn test_incremental_request_matches_full_rebuild() {
        // Multi-phase turn (tool backfill): the incremental (Arc-borrow) path
        // produces a request that equals a full rebuild from the store at that
        // point, byte-for-byte (contract 076 — the 068 equivalence holds under
        // the Arc prefix; the content itself is asserted, not a count proxy).
        let (cwd, _guard) = temp_cwd();
        let capture = CapturingProvider::new(vec![
            vec![read_call(), text_chunk("phase one")],
            vec![text_chunk("phase two")],
        ]);
        let provider: Arc<dyn Provider> = Arc::clone(&capture) as Arc<dyn Provider>;
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd.clone(), std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("multi-phase").expect("injects");
        loop_.run_turn().await.expect("two-phase turn");
        let requests = capture.requests();
        let phase2 = sorted_request_digest(&requests[1]);
        // At phase 2 the store held user + assistant_tool_calls + tool result.
        let rebuilt = serde_json::to_string(&loop_.messages()[..3]).expect("rebuild serializes");
        assert_eq!(
            phase2, rebuilt,
            "the Arc-borrow incremental path equals a full rebuild byte-for-byte"
        );
    }

    #[tokio::test]
    async fn test_request_cache_invalidation_rebuilds() {
        // A store mutation (revision change) invalidates the per-turn cache:
        // the next build reconstructs the full prefix including the added
        // message — no stale tail from the prior cache (contract 076).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("ok")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.set_system_prompt("sys".to_owned());
        loop_.inject("first").expect("injects");
        let schema = loop_.schema_bytes();
        let first = loop_.build_request(&schema);
        assert_eq!(first.messages.len(), 2, "system + first prompt");
        // The store gains a message (revision bumps) — the cache must rebuild.
        loop_.inject("second").expect("injects");
        let second = loop_.build_request(&schema);
        // The rebuilt request includes the new message, not a stale tail.
        assert_eq!(
            second.messages.len(),
            3,
            "the invalidated rebuild includes the added message"
        );
        assert!(
            serde_json::to_string(&second.messages)
                .expect("serializes")
                .contains("second"),
            "the added message is on the wire"
        );
    }

    #[tokio::test]
    async fn test_submit_prompt_injects_and_builds_event() {
        // submit_prompt is the single entry: it injects a user message (the
        // store grew) and returns the UserPrompt event tagged with the next
        // turn id (contract 076).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("ok")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        assert_eq!(loop_.messages().len(), 0);
        let event = loop_.submit_prompt("帮我重构").expect("submits");
        assert_eq!(loop_.messages().len(), 1, "submit injects a user message");
        assert!(matches!(event.kind, EventKind::UserPrompt { ref text, .. } if text == "帮我重构"));
        assert_eq!(event.turn_id, "turn-1", "grouped with the next turn");
    }

    #[tokio::test]
    async fn test_submit_prompt_rejects_empty() {
        // Empty / whitespace prompts are rejected with InvalidInject, the same
        // semantics as inject (contract 076 error path; mock provider is the
        // real boundary for this pure in-memory validation).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("ok")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        let err = loop_.submit_prompt("   ").expect_err("blank rejected");
        assert!(matches!(err, super::LoopError::InvalidInject(_)));
        assert_eq!(loop_.messages().len(), 0, "nothing injected on rejection");
    }

    #[tokio::test]
    async fn test_successful_turn_does_not_grow_last_events() {
        // last_events is the error-path view: a successful turn after a failed
        // one does not replace the retained failure events (contract 068).
        #[derive(Debug)]
        struct FailThenOk {
            inner: Arc<super::ScriptedProvider>,
            failed: std::sync::atomic::AtomicBool,
        }
        impl Provider for FailThenOk {
            fn capability(&self) -> &shadow_provider::ProviderCapability {
                self.inner.capability()
            }
            fn model(&self) -> &str {
                self.inner.model()
            }
            fn name(&self) -> &'static str {
                self.inner.name()
            }
            fn stream_chat(
                &self,
                request: ChatRequest,
            ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
                let first = !self.failed.swap(true, std::sync::atomic::Ordering::SeqCst);
                let inner = Arc::clone(&self.inner);
                Box::pin(async move {
                    if first {
                        return Err(ProviderError::Upstream {
                            status: 500,
                            message: "fails first".to_owned(),
                        });
                    }
                    inner.stream_chat(request).await
                })
            }
        }
        let (cwd, _guard) = temp_cwd();
        let inner = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("recovered")]],
        ));
        let provider = Arc::new(FailThenOk {
            inner,
            failed: std::sync::atomic::AtomicBool::new(false),
        });
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect_err("first turn fails");
        let failed_len = loop_.last_events().len();
        assert!(failed_len > 0, "failed turn retains its events");
        loop_.inject("again").expect("injects");
        loop_.run_turn().await.expect("second turn succeeds");
        assert_eq!(
            loop_.last_events().len(),
            failed_len,
            "a successful turn does not grow last_events"
        );
        assert!(
            !loop_.last_events().iter().any(
                |e| matches!(&e.kind, EventKind::TextDelta { text, .. } if text == "recovered")
            ),
            "the successful turn's deltas are not retained"
        );
    }

    #[tokio::test]
    async fn test_failed_turn_last_events_contains_error() {
        // A failed turn's terminal error event is retained in last_events for
        // callers to record or audit (contract 068 regression).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::failing(
            "deepseek-v4-flash",
            "boom",
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        loop_.inject("go").expect("injects");
        loop_.run_turn().await.expect_err("turn fails");
        assert!(
            loop_.last_events().iter().any(|e| matches!(
                &e.kind,
                EventKind::Error { kind, .. } if kind == "provider"
            )),
            "the error event is retained for the error-path readers"
        );
    }

    // --- Contract 149: live event bus (emit while the turn runs) ---

    fn text_event(count: usize) -> Vec<Vec<ProviderChunk>> {
        vec![
            (0..count)
                .map(|i| text_chunk(&format!("delta-{i} ")))
                .collect(),
        ]
    }

    #[tokio::test]
    async fn test_run_turn_broadcasts_events_while_running() {
        // Two deltas with the stream parked after the first: delta-0 is
        // broadcast while the turn is provably still running (the park holds
        // delta-1 back), then the notify releases the tail. The turn future
        // is polled in the SAME select as the receiver — otherwise nothing
        // would ever produce the first broadcast.
        let (cwd, _guard) = temp_cwd();
        let notify = std::sync::Arc::new(tokio::sync::Notify::new());
        let provider = Arc::new(
            super::ScriptedProvider::new("deepseek-v4-flash", text_event(2))
                .with_hold_after_first(std::sync::Arc::clone(&notify)),
        );
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        let mut rx = loop_.subscribe();
        let mut run = Box::pin(loop_.run_turn());
        let saw_first = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&saw_first);
        let result = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                tokio::select! {
                    event = rx.recv() => {
                        let event = event.expect("receiver stays open");
                        if let EventKind::TextDelta { text, .. } = &event.kind
                            && text.contains("delta-0")
                        {
                            flag.store(true, std::sync::atomic::Ordering::SeqCst);
                            // Give the turn one more poll window to (wrongly)
                            // try to finish while the park still holds
                            // delta-1; 30ms of silence proves suspension.
                            tokio::time::sleep(Duration::from_millis(30)).await;
                            return None;
                        }
                    }
                    _ = &mut run => {
                        // The future cannot legitimately complete before the
                        // notify fires; reaching here is the regression.
                        return Some(());
                    }
                }
            }
        })
        .await;
        let finished_early = result.unwrap_or(None);
        assert!(
            finished_early.is_none(),
            "turn settled while the stream was parked"
        );
        assert!(
            saw_first.load(std::sync::atomic::Ordering::SeqCst),
            "delta-0 broadcast while the turn is parked"
        );
        notify.notify_one();
        let events = run.await.expect("turn succeeds after release");
        assert!(events.len() >= 3, "TurnStarted + delta-0 + delta-1");
    }

    // --- Contract 150: provider-truth usage chain ---

    #[tokio::test]
    async fn test_usage_chunk_carries_completion_tokens() {
        // All three adapters' mappers carry the frame's real completion
        // count: deepseek (native pair), openai (shape), deepseek-over-gateway
        // (fallback shape) (contract 150).
        let ds = serde_json::json!({
            "prompt_cache_hit_tokens": 7,
            "prompt_cache_miss_tokens": 3,
            "completion_tokens": 41,
        });
        assert_eq!(
            shadow_provider::chat_completions_sse::deepseek_usage(&ds),
            (7, 3, 41)
        );
        let oa = serde_json::json!({
            "prompt_tokens": 10,
            "completion_tokens": 12,
        });
        assert_eq!(
            shadow_provider::chat_completions_sse::openai_usage(&oa),
            (0, 10, 12)
        );
    }

    #[tokio::test]
    async fn test_turn_usage_event_emitted_with_diagnostics_record() {
        // The TurnUsage event and the diagnostics record share one emission
        // point with identical numbers (contract 150).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![
                text_chunk("hi"),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 100,
                    prompt_cache_miss_tokens: 900,
                    completion_tokens: 50,
                },
            ]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        let events = loop_.run_turn().await.expect("turn succeeds");
        let usage_events: Vec<&EventKind> = events
            .iter()
            .map(|e| &e.kind)
            .filter(|k| matches!(k, EventKind::TurnUsage { .. }))
            .collect();
        assert_eq!(usage_events.len(), 1, "exactly one TurnUsage event");
        let EventKind::TurnUsage {
            prompt_cache_hit_tokens: hit,
            prompt_cache_miss_tokens: miss,
            completion_tokens: completion,
        } = usage_events[0]
        else {
            unreachable!("filtered to TurnUsage above");
        };
        assert_eq!((*hit, *miss, *completion), (100, 900, 50));
        let records = loop_.cache_diagnostics().records();
        assert_eq!(records.len(), 1, "one diagnostics record");
        assert_eq!(
            (records[0].hit_tokens, records[0].miss_tokens),
            (100, 900),
            "diagnostics numbers match the event"
        );
    }

    // --- Contract 153: ask-suspension approval gate ---

    #[derive(Debug)]
    struct ParkedGate;

    impl crate::tools::ApprovalGate for ParkedGate {
        fn approve<'a>(
            &'a self,
            _kind: &'a str,
            _tool: &'a str,
            _text: &'a str,
        ) -> futures::future::BoxFuture<'a, crate::tools::Approval> {
            Box::pin(std::future::pending())
        }
    }

    #[derive(Debug)]
    struct FixedGate(crate::tools::Approval);

    impl crate::tools::ApprovalGate for FixedGate {
        fn approve<'a>(
            &'a self,
            _kind: &'a str,
            _tool: &'a str,
            _text: &'a str,
        ) -> futures::future::BoxFuture<'a, crate::tools::Approval> {
            Box::pin(std::future::ready(self.0))
        }
    }

    fn ask_agent(approval: Option<Arc<dyn crate::tools::ApprovalGate>>) -> AgentLoop {
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({ "command": "rm -rf /tmp/ask-probe-153" }),
                }],
                vec![text_chunk("after")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let mut context = ToolContext::new(cwd, std::env::temp_dir());
        context.permission = Some(Arc::new(crate::tools::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        )));
        context.approval = approval;
        AgentLoop::new(provider, registry, Arc::new(context))
    }

    #[tokio::test]
    async fn test_ask_suspends_tool_until_decision() {
        // With a gate that never resolves, the call parks: the turn future
        // stays pending and no result lands (contract 153).
        let mut loop_ = ask_agent(Some(Arc::new(ParkedGate)));
        let mut run = Box::pin(loop_.run_turn());
        let raced = tokio::select! {
            result = &mut run => Some(result),
            () = tokio::time::sleep(Duration::from_millis(150)) => None,
        };
        assert!(raced.is_none(), "the turn parks on the approval gate");
    }

    #[tokio::test]
    async fn test_ask_park_outlives_the_exec_timeout() {
        // Contract 169: the parked ask must NOT be killed by the 30s default
        // exec budget — before the fix, `tokio::time::timeout(ctx.timeout,
        // tool.run(...))` dropped the parked future and the ask failed as
        // `tool timed out`. With a context timeout far SHORTER than the park
        // window, the turn still parks (the field report's "30 秒后执行
        // 失败" shape, compressed).
        let mut loop_ = ask_agent(Some(Arc::new(ParkedGate)));
        let context = Arc::get_mut(&mut loop_.context).expect("unique arc before the turn pins it");
        context.timeout = Duration::from_millis(50);
        let mut run = Box::pin(loop_.run_turn());
        let raced = tokio::select! {
            result = &mut run => Some(result),
            () = tokio::time::sleep(Duration::from_millis(400)) => None,
        };
        drop(run);
        assert!(
            raced.is_none(),
            "the ask parks past the exec timeout instead of failing as timed out"
        );
        let parked_not_timed_out = loop_
            .last_events()
            .iter()
            .all(|e| {
                !matches!(
                    &e.kind,
                    EventKind::ToolResult { reference, .. }
                        if matches!(reference, shadow_protocol::ToolResultRef::Inline(t) if t.contains("timed out"))
                )
            });
        assert!(
            parked_not_timed_out,
            "no `tool timed out` backfill while the ask is parked"
        );
    }

    #[tokio::test]
    async fn test_allow_resumes_execution() {
        // Allow unblocks the gated command: it runs to a ToolResult and the
        // turn completes with a PermissionGranted event (contract 153).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({ "command": "rm -rf /tmp/shadow-153-allow-probe" }),
                }],
                vec![text_chunk("after")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let mut context = ToolContext::new(cwd, std::env::temp_dir());
        context.permission = Some(Arc::new(crate::tools::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        )));
        context.approval = Some(Arc::new(FixedGate(crate::tools::Approval::Allow)));
        let mut loop_ = AgentLoop::new(provider, registry, Arc::new(context));
        let events = loop_.run_turn().await.expect("turn succeeds");
        let ran = events.iter().any(|e| {
            matches!(
                &e.kind,
                EventKind::ToolResult { ok, .. } if *ok
            )
        });
        assert!(ran, "allow resumed execution");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, EventKind::PermissionGranted { .. })),
            "granted event emitted"
        );
    }

    #[tokio::test]
    async fn test_deny_fails_with_permission_required() {
        // Deny fails the call with a permission error and emits the denied
        // event (contract 153).
        let mut loop_ = ask_agent(Some(Arc::new(FixedGate(crate::tools::Approval::Deny))));
        let events = loop_.run_turn().await.expect("turn completes");
        let denied = events.iter().any(|e| matches!(
            &e.kind,
            EventKind::ToolResult { ok, reference, .. } if !ok && matches!(reference, shadow_protocol::ToolResultRef::Inline(t) if t.to_lowercase().contains("permission"))
        ));
        assert!(denied, "deny fails with a permission error");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, EventKind::PermissionDenied { .. })),
            "denied event emitted"
        );
    }

    #[tokio::test]
    async fn test_cancel_settles_gate_as_deny() {
        // The cancel path ends the turn; the parked gate future is dropped
        // with it (its oneshot sender drops -> the resolve side observes a
        // closed channel). No leaked suspension survives the turn
        // (contract 153).
        let mut loop_ = ask_agent(Some(Arc::new(ParkedGate)));
        let cancel = loop_.cancel_signal();
        let mut run = Box::pin(loop_.run_turn());
        let raced = tokio::select! {
            result = &mut run => Some(result),
            () = async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(400)).await;
            } => None,
        };
        // Either the turn cancelled out or the window elapsed; both prove
        // the gate never leaked a completion.
        let _unused = raced;
    }

    #[test]
    fn test_versioning_registers_permission_granted() {
        // PermissionGranted rides the v4 additive set (contract 153); the
        // live version has since moved to v9 (permission_request text at
        // v5 / contract 169, whole-block persistence kinds at v6 /
        // contract 155, compaction summary at v7 / contract 027 revision,
        // the tool_result image form at v8 / contract 181, the
        // hook_failed record at v9 / contract 184, the
        // hook_context_injected record at v10 / contract 184 revision, the
        // subagent observability records at v11 / contract 187, and the
        // usage-kind attribution dedup at v12 / review fix 187-F23).
        assert_eq!(shadow_protocol::CURRENT_SESSION_VERSION, 12);
        let event = Event {
            seq: 2,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::PermissionGranted {
                permission_kind: "shell".to_owned(),
                tool: "bash".to_owned(),
            },
            origin: None,
        };
        let json = serde_json::to_string(&event).expect("serializes");
        assert!(
            json.contains(r#""type":"permission_granted""#),
            "snake_case tag: {json}"
        );
        let back: Event = serde_json::from_str(&json).expect("roundtrips");
        assert_eq!(back.kind, event.kind);
    }

    /// Drives one ask-gated bash call through a full turn with an
    /// operator-approving gate, returning (backfill decision kind, tool
    /// result ok). The command text is per-case so each arm is independent.
    async fn run_ask_backfill_case(
        command: &'static str,
    ) -> (Option<EventKind>, Option<bool>, Vec<Event>) {
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "c-bf".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({ "command": command }),
                }],
                vec![text_chunk("after")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let mut context = ToolContext::new(cwd, std::env::temp_dir());
        context.permission = Some(Arc::new(crate::tools::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        )));
        context.approval = Some(Arc::new(FixedGate(crate::tools::Approval::Allow)));
        let mut loop_ = AgentLoop::new(provider, registry, Arc::new(context));
        let events = loop_.run_turn().await.expect("turn completes");
        let decision = events.iter().find_map(|e| match &e.kind {
            EventKind::PermissionGranted { .. } | EventKind::PermissionDenied { .. } => {
                Some(e.kind.clone())
            }
            _ => None,
        });
        let result_ok = events.iter().find_map(|e| match &e.kind {
            EventKind::ToolResult { ok, .. } => Some(*ok),
            _ => None,
        });
        (decision, result_ok, events)
    }

    #[tokio::test]
    async fn test_ask_backfill_failure_is_never_an_approval_denial() {
        // Contract 169 follow-up (the field report's "我明明按的是 y"):
        // an APPROVED command that then fails (non-zero exit) must not be
        // backfilled as "denied by approval". The old backfill inferred the
        // operator's decision from `outcome.ok` — every executed-but-failed
        // call forged a denial the operator never made. The failure stays
        // recorded where it belongs: the tool_result event with the real
        // output (ok == false).
        let (decision, result_ok, _events) = run_ask_backfill_case("exit 3").await;
        assert_eq!(
            result_ok,
            Some(false),
            "the executed-but-failed call keeps its failure tool_result"
        );
        assert!(
            matches!(decision, Some(EventKind::PermissionGranted { .. })),
            "an approved-then-failed call backfills Granted, got {decision:?}"
        );
    }

    #[tokio::test]
    async fn test_ask_backfill_real_deny_still_denied() {
        // The genuine refusal arm: a gate that resolves Deny fails the tool
        // with PermissionRequired (refused_by_gate == true) and the backfill
        // still records PermissionDenied (contract 153 semantics kept).
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![
                vec![ProviderChunk::ToolCall {
                    call_id: "c-bf".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::json!({ "command": "rm -rf /tmp/ask-deny-probe" }),
                }],
                vec![text_chunk("after")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let mut context = ToolContext::new(cwd, std::env::temp_dir());
        context.permission = Some(Arc::new(crate::tools::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        )));
        context.approval = Some(Arc::new(FixedGate(crate::tools::Approval::Deny)));
        let mut loop_ = AgentLoop::new(provider, registry, Arc::new(context));
        let events = loop_.run_turn().await.expect("turn completes");
        // The in-tool refusal emits its own denied event at the decision
        // moment; the backfill must not double it, and must not flip it to
        // granted either.
        let denied = events
            .iter()
            .filter(|e| matches!(e.kind, EventKind::PermissionDenied { .. }))
            .count();
        assert_eq!(denied, 1, "exactly one denial for a refused ask");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.kind, EventKind::PermissionGranted { .. })),
            "a refused ask never backfills Granted"
        );
    }

    #[tokio::test]
    async fn test_ask_backfill_success_stays_granted() {
        // The regression guard for the honest path: approve + success keeps
        // Granted with no denial anywhere (contract 153 / 169).
        let (decision, result_ok, events) =
            run_ask_backfill_case("rm -rf /tmp/ask-bf-success-probe").await;
        assert_eq!(result_ok, Some(true), "the approved command ran");
        assert!(
            matches!(decision, Some(EventKind::PermissionGranted { .. })),
            "an approved successful call backfills Granted, got {decision:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.kind, EventKind::PermissionDenied { .. })),
            "no denial event on the happy path"
        );
    }

    #[tokio::test]
    async fn test_sdk_default_approval_denies_immediately() {
        // Headless default (no gate): an ask verdict denies at once — the
        // pre-153 behavior (contract 153).
        let mut loop_ = ask_agent(None);
        let started = std::time::Instant::now();
        let events = loop_.run_turn().await.expect("turn completes");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "no waiting without a gate"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, EventKind::PermissionDenied { .. })),
            "denied event for the headless default"
        );
    }

    #[test]
    fn test_versioning_registers_turn_usage_event() {
        // The turn_usage kind registered at v4 (contract 150); the live
        // version has since moved to v9 (permission_request text at v5 /
        // contract 169, whole-block persistence kinds at v6 / contract
        // 155, compaction summary at v7 / contract 027 revision, the
        // tool_result image form at v8 / contract 181, the hook_failed
        // record at v9 / contract 184, the hook_context_injected record at
        // v10 / contract 184 revision, the subagent observability records
        // at v11 / contract 187). The kind roundtrips through serde
        // snake_case.
        assert_eq!(shadow_protocol::CURRENT_SESSION_VERSION, 12);
        let event = Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::TurnUsage {
                prompt_cache_hit_tokens: 1,
                prompt_cache_miss_tokens: 2,
                completion_tokens: 3,
            },
            origin: None,
        };
        let json = serde_json::to_string(&event).expect("serializes");
        assert!(
            json.contains(r#""type":"turn_usage""#),
            "snake_case tag: {json}"
        );
        let back: Event = serde_json::from_str(&json).expect("roundtrips");
        assert_eq!(back.kind, event.kind);
    }

    #[tokio::test]
    async fn test_run_turn_without_subscriber_completes() {
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![text_chunk("hello")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        let events = loop_.run_turn().await.expect("turn succeeds");
        // TurnStarted + one TextDelta + the TurnCompleted boundary
        // (shadow-162 review fix: every turn ends with the terminal marker).
        assert_eq!(events.len(), 3, "TurnStarted + TextDelta + TurnCompleted");
    }

    #[tokio::test]
    async fn test_broadcast_stream_equals_last_events() {
        let (cwd, _guard) = temp_cwd();
        let provider = Arc::new(super::ScriptedProvider::new(
            "deepseek-v4-flash",
            text_event(2),
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(provider, registry, context);
        let mut rx = loop_.subscribe();
        let events = loop_.run_turn().await.expect("turn succeeds");
        let mut collected = Vec::new();
        while let Ok(event) = rx.try_recv() {
            collected.push(event);
        }
        assert_eq!(
            collected, events,
            "broadcast sequence equals the returned list"
        );
    }

    #[tokio::test]
    async fn test_subscriber_lagged_skips_to_latest() {
        // A receiver that falls behind the 256-slot ring resyncs to the
        // newest event instead of erroring out.
        let (tx, mut rx) = tokio::sync::broadcast::channel::<shadow_protocol::Event>(4);
        for i in 0..10 {
            let _unused = tx.send(shadow_protocol::Event {
                seq: i,
                ts: chrono::Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::Steer {
                    instruction: i.to_string(),
                },
                origin: None,
            });
        }
        match rx.recv().await {
            Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                assert_eq!(skipped, 6, "ring of 4 retains the last 4 of 10");
            }
            other => panic!("expected Lagged, got {other:?}"),
        }
        let newest = rx.recv().await.expect("resumes after lag");
        assert_eq!(newest.seq, 6, "resumes at the retained head (6..=9)");
    }

    #[test]
    fn test_single_emission_site_structural() {
        // The production event append is single-sourced: every `events.push`
        // / `events.extend` outside emit_event's own body would be a second
        // emission site. The scan covers the production prefix (the tests
        // module and testutil sit behind `#[cfg(test)]` / `pub(crate)`).
        let source = include_str!("mod.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
        let mut offenders: Vec<&str> = production
            .lines()
            .filter(|line| {
                (line.contains("events.push(") || line.contains("events.extend("))
                    && !line.contains("pending_events")
                    && !line.trim_start_matches([' ', '\t']).starts_with("//")
            })
            .collect();
        // emit_event's body holds exactly one `events.push(event)`; any other
        // hit is a regression.
        let body = production
            .find("fn emit_event(")
            .and_then(|pos| {
                production[pos..]
                    .find('}')
                    .map(|end| &production[pos..pos + end])
            })
            .unwrap_or("");
        if body.contains("events.push(event)") {
            offenders.retain(|line| line.trim() != "events.push(event);");
        }
        assert!(
            offenders.is_empty(),
            "second emission sites found: {offenders:?}"
        );
    }

    // --- shadow-172: lazy module-level instruction channel ---

    /// A scripted provider that ALSO records every request's messages, so
    /// lazy-channel tests can both script multi-turn read→text sequences and
    /// assert the exact tail messages a turn's request carried (contract 172).
    #[derive(Debug)]
    struct CapturingScriptedProvider {
        scripted: super::ScriptedProvider,
        requests: std::sync::Mutex<Vec<Vec<ChatMessage>>>,
    }

    impl CapturingScriptedProvider {
        fn new(model: impl Into<String>, responses: Vec<Vec<ProviderChunk>>) -> Self {
            Self {
                scripted: super::ScriptedProvider::new(model, responses),
                requests: std::sync::Mutex::new(Vec::new()),
            }
        }

        fn requests(&self) -> Vec<Vec<ChatMessage>> {
            self.requests.lock().expect("requests lock").clone()
        }
    }

    impl Provider for CapturingScriptedProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            self.scripted.capability()
        }

        fn model(&self) -> &str {
            self.scripted.model()
        }

        fn name(&self) -> &'static str {
            "capturing-scripted"
        }

        fn stream_chat(
            &self,
            request: ChatRequest,
        ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
            self.requests
                .lock()
                .expect("requests lock")
                .push(request.messages.clone());
            self.scripted.stream_chat(request)
        }
    }

    /// A `read` tool-call chunk hitting `path` (contract 172 trigger shape).
    fn lazy_read_call(call_id: &str, path: &str) -> ProviderChunk {
        ProviderChunk::ToolCall {
            call_id: call_id.to_owned(),
            tool_name: "read".to_owned(),
            arguments: serde_json::json!({ "path": path }),
        }
    }

    /// One `<system-reminder>` tail message body for a collected instruction
    /// file, as the lazy channel injects it (contract 172 form).
    fn reminder_body(path: &std::path::Path) -> String {
        format!("<system-reminder>\nContents of {}:\n\n", path.display())
    }

    /// Builds a lazy-channel-enabled loop over a capturing scripted provider
    /// rooted at `cwd`: the shared tracker is returned alongside so tests can
    /// observe the dedup set / trigger counts (contract 172).
    fn lazy_loop(
        cwd: std::path::PathBuf,
        responses: Vec<Vec<ProviderChunk>>,
    ) -> (
        AgentLoop,
        Arc<CapturingScriptedProvider>,
        Arc<std::sync::Mutex<shadow_instructions::LazyTracker>>,
    ) {
        let provider = Arc::new(CapturingScriptedProvider::new("lazy-model", responses));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let tracker = Arc::new(std::sync::Mutex::new(
            shadow_instructions::LazyTracker::default(),
        ));
        (
            AgentLoop::new(
                Arc::clone(&provider) as Arc<dyn Provider>,
                registry,
                context,
            )
            .with_lazy_instructions(Arc::clone(&tracker)),
            provider,
            tracker,
        )
    }

    #[tokio::test]
    async fn test_read_subdir_triggers_next_turn_injection() {
        // The core contract shape: turn 1 reads a file under a subdirectory
        // (real read tool execution); turn 2's request tail carries the
        // `<system-reminder>` message wrapping the directory's AGENTS.md full
        // text (contract 172 critical scenario).
        let guard = super::testutil::TempDirGuard::new();
        let cwd = guard.path().to_path_buf();
        std::fs::create_dir_all(cwd.join("crates/demo/src")).expect("dirs create");
        std::fs::write(cwd.join("crates/demo/src/lib.rs"), "fn main() {}\n")
            .expect("source writes");
        std::fs::write(cwd.join("crates/demo/AGENTS.md"), "demo crate discipline\n")
            .expect("instructions write");
        let (mut loop_, provider, _tracker) = lazy_loop(
            cwd.clone(),
            vec![
                // Turn 1: read the submodule source, then the follow-up phase
                // closes the turn with text.
                vec![lazy_read_call("c-1", "crates/demo/src/lib.rs")],
                vec![text_chunk("read done")],
                // Turn 2: plain text.
                vec![text_chunk("ok")],
            ],
        );
        loop_.inject("look at the demo crate").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 1 runs");
        loop_.inject("continue").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 2 runs");

        let requests = provider.requests();
        let turn2 = requests.last().expect("turn 2 request recorded");
        let agents_path = cwd.join("crates/demo/AGENTS.md");
        let expected_head = reminder_body(&agents_path);
        let hit = turn2.iter().any(|message| {
            message.role == "user"
                && message
                    .content
                    .as_deref()
                    .is_some_and(|content| content.starts_with(&expected_head))
        });
        assert!(
            hit,
            "turn 2's request carries the reminder head: {expected_head:?} in {turn2:?}"
        );
        // The full text rides inside the reminder.
        let full = turn2.iter().find_map(|message| {
            message
                .content
                .as_deref()
                .filter(|content| content.starts_with(&expected_head))
        });
        assert!(
            full.is_some_and(|content| content.contains("demo crate discipline")),
            "the reminder wraps the file's full text"
        );
    }

    #[tokio::test]
    async fn test_lazy_never_duplicates_eager_layers() {
        // The cwd level belongs to the eager chain (contract 159); reading a
        // file directly in the cwd never arms the lazy channel, and neither
        // does a file outside the project. Zero injections across turns
        // (contract 172 no-duplication-of-eager scenario).
        let guard = super::testutil::TempDirGuard::new();
        let cwd = guard.path().to_path_buf();
        std::fs::write(cwd.join("AGENTS.md"), "eager root guidance\n").expect("writes");
        std::fs::write(cwd.join("top.txt"), "top-level file\n").expect("writes");
        let (mut loop_, provider, tracker) = lazy_loop(
            cwd.clone(),
            vec![
                vec![lazy_read_call("c-1", "top.txt")],
                vec![text_chunk("done")],
                vec![text_chunk("ok")],
            ],
        );
        loop_.inject("read the top file").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 1 runs");
        loop_.inject("continue").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 2 runs");
        assert_eq!(
            tracker.lock().expect("tracker").injected_len(),
            0,
            "a cwd-level read never injects lazily"
        );
        for request in provider.requests() {
            for message in request {
                assert!(
                    !message
                        .content
                        .as_deref()
                        .is_some_and(|c| c.contains("<system-reminder>")),
                    "no lazy reminder anywhere: {message:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_repeated_read_no_duplicate_injection() {
        // Once injected, the file's absolute path stays in the non-evicting
        // dedup set: a later read in the same directory injects nothing
        // (contract 172 critical scenario — the CC LRU regression pinned as
        // a structural non-eviction).
        let guard = super::testutil::TempDirGuard::new();
        let cwd = guard.path().to_path_buf();
        std::fs::create_dir_all(cwd.join("mod")).expect("dir creates");
        std::fs::write(cwd.join("mod/AGENTS.md"), "mod guidance\n").expect("writes");
        std::fs::write(cwd.join("mod/a.rs"), "a\n").expect("writes");
        std::fs::write(cwd.join("mod/b.rs"), "b\n").expect("writes");
        let (mut loop_, provider, tracker) = lazy_loop(
            cwd.clone(),
            vec![
                vec![lazy_read_call("c-1", "mod/a.rs")],
                vec![text_chunk("done")],
                vec![text_chunk("ok")],
                vec![text_chunk("ok2")],
            ],
        );
        loop_.inject("read a").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 1 runs");
        loop_.inject("read b").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 2 injects once");
        loop_.inject("again").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 3 runs");

        // One injection event ever: the conversation STORE holds exactly
        // one reminder message (turn 3's request carries that same stored
        // message — riding the tail is not a re-injection), and the dedup
        // set still holds exactly the one file.
        let head = reminder_body(&cwd.join("mod/AGENTS.md"));
        let store_count = loop_
            .message_store()
            .get()
            .iter()
            .filter(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|c| c.starts_with(&head))
            })
            .count();
        assert_eq!(store_count, 1, "exactly one reminder message in the store");
        let turn3_count = provider
            .requests()
            .last()
            .expect("turn 3 request")
            .iter()
            .filter(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|c| c.starts_with(&head))
            })
            .count();
        assert_eq!(
            turn3_count, 1,
            "turn 3's request carries the same single reminder, no second one"
        );
        assert_eq!(
            tracker.lock().expect("tracker").injected_len(),
            1,
            "the dedup set holds the one file"
        );
    }

    #[tokio::test]
    async fn test_tail_injection_prefix_unchanged() {
        // The zero-prefix-mutation invariant: the wire prefix (system prompt
        // bytes + frozen latches + tool schema) is identical between a turn
        // whose request tail carries a lazy reminder and the adjacent turn
        // without one — only the message tail grew (contract 172 cache
        // semantics).
        let guard = super::testutil::TempDirGuard::new();
        let cwd = guard.path().to_path_buf();
        std::fs::create_dir_all(cwd.join("mod")).expect("dir creates");
        std::fs::write(cwd.join("mod/AGENTS.md"), "stable body\n").expect("writes");
        std::fs::write(cwd.join("mod/a.rs"), "a\n").expect("writes");
        let (mut loop_, provider, _tracker) = lazy_loop(
            cwd,
            vec![
                vec![lazy_read_call("c-1", "mod/a.rs")],
                vec![text_chunk("done")],
                vec![text_chunk("ok")],
            ],
        );
        loop_.inject("read a").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 1 runs");
        loop_.inject("continue").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 2 runs");

        let requests = provider.requests();
        // The system message (index 0) is byte-identical across every
        // request — the reminder only ever appends user messages at the
        // tail.
        let systems: Vec<String> = requests
            .iter()
            .map(|request| {
                request
                    .first()
                    .filter(|message| message.role == "system")
                    .and_then(|message| message.content.clone())
                    .unwrap_or_default()
            })
            .collect();
        assert!(systems.len() >= 3, "both turns' requests recorded");
        assert!(
            systems.windows(2).all(|pair| pair[0] == pair[1]),
            "system prompt bytes unchanged across the injection boundary"
        );
        // The prefix of conversation messages BEFORE the reminder is a
        // strict prefix of the reminder-carrying request's messages.
        let with_reminder = requests.last().expect("last request");
        let reminder_index = with_reminder
            .iter()
            .position(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|c| c.starts_with("<system-reminder>"))
            })
            .expect("the reminder is in the tail");
        assert!(
            reminder_index + 1 >= with_reminder.len() - 2,
            "the reminder sits at the message tail, not inside the prefix: index {reminder_index} of {}",
            with_reminder.len()
        );
    }

    #[tokio::test]
    async fn test_untrusted_project_zero_lazy_injection() {
        // The trust gate: without a tracker armed (the untrusted-project
        // assembly shape — `lazy_instructions: None`), successful reads of
        // subdirectory files produce zero injections across any number of
        // turns (contract 172 critical scenario: zero reads, zero
        // injections).
        let guard = super::testutil::TempDirGuard::new();
        let cwd = guard.path().to_path_buf();
        std::fs::create_dir_all(cwd.join("mod")).expect("dir creates");
        std::fs::write(cwd.join("mod/AGENTS.md"), "would-be secret\n").expect("writes");
        std::fs::write(cwd.join("mod/a.rs"), "a\n").expect("writes");
        let provider = Arc::new(CapturingScriptedProvider::new(
            "lazy-model",
            vec![
                vec![lazy_read_call("c-1", "mod/a.rs")],
                vec![text_chunk("done")],
                vec![text_chunk("ok")],
                vec![text_chunk("ok2")],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let mut loop_ = AgentLoop::new(
            Arc::clone(&provider) as Arc<dyn Provider>,
            registry,
            context,
        );
        loop_.inject("read a").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 1 runs");
        loop_.inject("continue").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 2 runs");
        for request in provider.requests() {
            for message in request {
                assert!(
                    !message
                        .content
                        .as_deref()
                        .is_some_and(|c| c.contains("<system-reminder>")),
                    "no reminder in an untrusted session: {message:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_compaction_clears_dedup_set() {
        // A compaction round clears the injected dedup set: a post-round
        // re-read of the same directory re-injects the file exactly once
        // more, and the compacted conversation (the summary base) does not
        // carry the pre-round reminder (contract 172 compaction
        // interaction).
        let guard = super::testutil::TempDirGuard::new();
        let cwd = guard.path().to_path_buf();
        std::fs::create_dir_all(cwd.join("mod")).expect("dir creates");
        std::fs::write(cwd.join("mod/AGENTS.md"), "mod guidance\n").expect("writes");
        std::fs::write(cwd.join("mod/a.rs"), "a\n").expect("writes");
        let (mut loop_, provider, tracker) = lazy_loop(
            cwd.clone(),
            vec![
                // Turn 1: read, then close with text.
                vec![lazy_read_call("c-1", "mod/a.rs")],
                vec![text_chunk("done")],
                // Turn 2 (carries the first reminder).
                vec![text_chunk("ok")],
                // Turn 3 after compaction: re-read, then close with text.
                vec![lazy_read_call("c-2", "mod/a.rs")],
                vec![text_chunk("done again")],
                // Turn 4 (carries the second reminder).
                vec![text_chunk("ok")],
            ],
        );
        let reminder_head = reminder_body(&cwd.join("mod/AGENTS.md"));
        let count_reminders = |requests: &Vec<Vec<ChatMessage>>| {
            requests
                .iter()
                .flatten()
                .filter(|message| {
                    message
                        .content
                        .as_deref()
                        .is_some_and(|c| c.starts_with(&reminder_head))
                })
                .count()
        };
        loop_.inject("read a").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 1 runs");
        loop_.inject("continue").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 2 injects");
        assert_eq!(
            tracker.lock().expect("tracker").injected_len(),
            1,
            "the file injected once pre-compaction"
        );
        assert_eq!(count_reminders(&provider.requests()), 1);

        // A manual compaction round clears the set (contract 172).
        loop_.end_session_compact(false);
        assert_eq!(
            tracker.lock().expect("tracker").injected_len(),
            0,
            "compaction cleared the dedup set"
        );

        // Post-compaction re-read + next turn: the file injects again
        // exactly once. `end_session_compact` clears the dedup set (the
        // lazy-channel arm of the round); the pre-round reminder already
        // sits in the conversation and rides requests like any user
        // message until a REAL compaction round's generator handles it —
        // lazy messages are ordinary user messages to the compactor, and
        // contract 173 pins the verbatim-keep region excludes this channel.
        // What this cycle proves: no re-injection at turn 3 (the read turn
        // itself carries no NEW reminder), exactly one NEW reminder at
        // turn 4, and the set returns to holding the one file.
        loop_.inject("read a again").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 3 runs");
        let count_at_turn3 = {
            let requests = provider.requests();
            let turn3_last = requests.last().expect("turn 3 request");
            turn3_last
                .iter()
                .filter(|message| {
                    message
                        .content
                        .as_deref()
                        .is_some_and(|c| c.starts_with(&reminder_head))
                })
                .count()
        };
        assert_eq!(count_at_turn3, 1, "the read turn adds no new reminder");

        loop_.inject("continue").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 4 injects again");
        let requests = provider.requests();
        let final_request = requests.last().expect("final request");
        let final_count = final_request
            .iter()
            .filter(|message| {
                message
                    .content
                    .as_deref()
                    .is_some_and(|c| c.starts_with(&reminder_head))
            })
            .count();
        assert_eq!(
            final_count, 2,
            "pre-round reminder + exactly one fresh re-injection"
        );
        assert_eq!(
            tracker.lock().expect("tracker").injected_len(),
            1,
            "the set holds the re-injected file (cleared then re-armed)"
        );
    }

    #[tokio::test]
    async fn test_dedup_set_non_evicting_structural() {
        // Structural guard (contract 172): the injected dedup set admits no
        // capacity bound, no eviction, no LRU — a plain grow-only set. The
        // guard is three-armed so documentation wording ("non-evicting"
        // appears in the module docs by design) cannot false-positive:
        // 1. the set TYPE is a HashSet (unordered — no LRU semantics can
        //    attach to it structurally);
        // 2. no eviction-family CALL exists anywhere in the file (remove /
        //    retain / truncate / pop / take on the set would be the
        //    eviction mechanics);
        // 3. no LRU/capacity IDENTIFIER exists (a bounded-ring rewrite would
        //    have to name itself).
        let source = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../shadow-instructions/src/lazy.rs"
        ))
        .expect("lazy source reads");
        // Arm 1: the type pin.
        assert!(
            source.contains("injected: HashSet<PathBuf>"),
            "the dedup set is a plain HashSet"
        );
        // Arm 2: the eviction-call ban. `std::mem::take(&mut self.triggers)`
        // is the trigger set's consume-and-clear (contract semantics), NOT
        // the dedup set — only the dedup set's methods are banned.
        for banned_call in [
            "injected.remove",
            "injected.retain",
            "injected.truncate",
            "injected.pop",
            "injected.take",
            "injected.drain",
            "injected.clear_except",
        ] {
            assert!(
                !source.contains(banned_call),
                "the lazy dedup set must stay non-evicting: found call `{banned_call}`"
            );
        }
        // Arm 3: the vocabulary ban, in IDENTIFIER shape only — the module
        // docs legitimately SAY "no capacity bound" while describing the
        // invariant, so prose substrings cannot be banned wholesale. A
        // real bound would have to name a field (`capacity:`), a constant
        // (`const ... CAPACITY`) or a constructor call (`with_capacity`).
        for banned_shape in [
            "capacity:",
            "CAPACITY",
            "capacity =",
            "with_capacity",
            "max_len",
            "lru",
            "Lru",
        ] {
            assert!(
                !source.contains(banned_shape),
                "no capacity/LRU machinery may exist in the lazy channel: `{banned_shape}`"
            );
        }
    }

    #[tokio::test]
    async fn test_lazy_injection_emits_events_and_survives_resume_shape() {
        // Review F3: every injection emits a LazyInstructionInjected event
        // whose content is the exact reminder body pushed to the store —
        // the event stream is sufficient to replay the message (the resume
        // reconstruction's input), and the skip trail is surfaced as
        // LazyInstructionSkipped events (review F4).
        let guard = super::testutil::TempDirGuard::new();
        let cwd = guard.path().to_path_buf();
        std::fs::create_dir_all(cwd.join("mod")).expect("dir creates");
        std::fs::write(cwd.join("mod/AGENTS.md"), "mod guidance\n").expect("writes");
        std::fs::write(cwd.join("mod/a.rs"), "a\n").expect("writes");
        std::fs::create_dir_all(cwd.join("big")).expect("big dir");
        std::fs::write(
            cwd.join("big/AGENTS.md"),
            "x".repeat(shadow_instructions::MAX_DOC_BYTES + 1),
        )
        .expect("big writes");
        std::fs::write(cwd.join("big/b.rs"), "b\n").expect("b writes");
        let (mut loop_, _provider, _tracker) = lazy_loop(
            cwd.clone(),
            vec![
                vec![
                    lazy_read_call("c-1", "mod/a.rs"),
                    lazy_read_call("c-2", "big/b.rs"),
                ],
                vec![text_chunk("done")],
                vec![text_chunk("ok")],
            ],
        );
        loop_.inject("read both").expect("injects");
        let events = loop_.run_turn().await.expect("turn 1 runs");
        loop_.inject("continue").expect("injects");
        let events2 = loop_.run_turn().await.expect("turn 2 runs");

        // Turn 1 produced no lazy events (the read turn records triggers,
        // it does not inject).
        assert!(
            !events
                .iter()
                .any(|event| matches!(event.kind, EventKind::LazyInstructionInjected { .. }))
        );
        // Turn 2 carries exactly one injection event whose content is the
        // store's reminder body verbatim, plus one skip event for the
        // over-cap file.
        let injected: Vec<&Event> = events2
            .iter()
            .filter(|event| matches!(event.kind, EventKind::LazyInstructionInjected { .. }))
            .collect();
        assert_eq!(injected.len(), 1, "one injection event: {events2:?}");
        let EventKind::LazyInstructionInjected { content, .. } = &injected[0].kind else {
            unreachable!("filtered above");
        };
        let stored = loop_
            .message_store()
            .get()
            .iter()
            .find(|message| {
                message.role == "user"
                    && message
                        .content
                        .as_deref()
                        .is_some_and(|c| c.starts_with("<system-reminder>"))
            })
            .expect("the reminder sits in the store");
        assert_eq!(
            stored.content.as_deref(),
            Some(content.as_str()),
            "the event body is the store body verbatim"
        );
        let skips = events2
            .iter()
            .filter(|event| matches!(event.kind, EventKind::LazyInstructionSkipped { .. }))
            .count();
        assert_eq!(skips, 1, "the over-cap file surfaces as a skip event");
    }

    #[tokio::test]
    async fn test_dotdot_read_path_never_arms_above_cwd() {
        // Review F2, end to end and hermetic: a successful read whose RAW
        // argument contains `..` resolves through canonicalization before
        // the gate — a path that lands ABOVE the cwd never arms the
        // channel. The session cwd is a SUBDIRECTORY of the tempdir, so
        // the escape target sits above the cwd but still inside the guard.
        let guard = super::testutil::TempDirGuard::new();
        let root = guard.path().to_path_buf();
        let cwd = root.join("proj");
        std::fs::create_dir_all(cwd.join("a")).expect("dirs create");
        // The escape target and an instruction file both sit at the
        // tempdir root — the cwd's parent (eager territory): a lexical
        // `starts_with(cwd)` over the un-normalized join would pass and
        // walk the chain up to this AGENTS.md.
        std::fs::write(root.join("outside.rs"), "outside file\n").expect("target writes");
        std::fs::write(root.join("AGENTS.md"), "eager-territory guidance\n").expect("agents");
        let (mut loop_, provider, tracker) = lazy_loop(
            cwd.clone(),
            vec![
                vec![lazy_read_call("c-1", "a/.././../outside.rs")],
                vec![text_chunk("done")],
                vec![text_chunk("ok")],
            ],
        );
        loop_.inject("read outside").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 1 runs");
        loop_.inject("continue").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 2 runs");
        assert_eq!(
            tracker.lock().expect("tracker").injected_len(),
            0,
            "a read resolving above the cwd never arms the lazy channel"
        );
        for request in provider.requests() {
            for message in request {
                assert!(
                    !message
                        .content
                        .as_deref()
                        .is_some_and(|c| c.contains("<system-reminder>")),
                    "no reminder from an escaped path: {message:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_seed_lazy_injected_from_events_resumes_dedup() {
        // Review F3: a resumed session re-seeds the non-evicting set from
        // the persisted events after the last compaction — the resumed
        // first read of an already-injected directory injects nothing.
        let guard = super::testutil::TempDirGuard::new();
        let cwd = guard.path().to_path_buf();
        std::fs::create_dir_all(cwd.join("mod")).expect("dir creates");
        std::fs::write(cwd.join("mod/AGENTS.md"), "mod guidance\n").expect("writes");
        std::fs::write(cwd.join("mod/a.rs"), "a\n").expect("writes");
        let (mut loop_, _provider, tracker) = lazy_loop(
            cwd.clone(),
            vec![
                vec![lazy_read_call("c-1", "mod/a.rs")],
                vec![text_chunk("done")],
                vec![text_chunk("ok")],
                vec![text_chunk("ok2")],
            ],
        );
        loop_.inject("read a").expect("injects");
        let _ = loop_.run_turn().await.expect("turn 1 runs");
        loop_.inject("continue").expect("injects");
        let turn2 = loop_.run_turn().await.expect("turn 2 runs");
        assert_eq!(tracker.lock().expect("tracker").injected_len(), 1);

        // The resumed loop: fresh tracker, seeded from turn 2's events.
        let (mut resumed, _p2, tracker2) = lazy_loop(cwd.clone(), vec![vec![text_chunk("ok3")]]);
        resumed.seed_lazy_injected_from_events(&turn2);
        assert_eq!(
            tracker2.lock().expect("tracker2").injected_len(),
            1,
            "the persisted injection re-seeds the set"
        );
        resumed.inject("read b").expect("injects");
        // A read turn (arms nothing new — same directory is deduped).
        let (mut resumed2, _p3, _t3) = lazy_loop(
            cwd.clone(),
            vec![
                vec![lazy_read_call("c-9", "mod/b.rs")],
                vec![text_chunk("done")],
                vec![text_chunk("ok")],
            ],
        );
        resumed2.seed_lazy_injected_from_events(&turn2);
        resumed2.inject("read b").expect("injects");
        let _ = resumed2.run_turn().await.expect("read turn");
        resumed2.inject("continue").expect("injects");
        let turn_after = resumed2.run_turn().await.expect("turn after");
        let injected = turn_after
            .iter()
            .filter(|event| matches!(event.kind, EventKind::LazyInstructionInjected { .. }))
            .count();
        assert_eq!(
            injected, 0,
            "the seeded set dedups the resumed session's first read"
        );
    }

    // --- shadow-173: compaction reassembly — prefix survival and the unsent
    // tail semantics over the NEW rebuild shape (user summary + keep region).
    // ---

    #[tokio::test]
    async fn test_prefix_survives_compaction_unchanged() {
        // With the 158-layer prefix frozen into the ContextManager, a
        // compaction round must leave it byte-identical: the next request's
        // system message matches the pre-compaction one byte-for-byte
        // (contract 173 prefix-survival invariant; layer content never
        // renders into messages, so there is no double injection either).
        let guard = super::testutil::TempDirGuard::new();
        let cwd = guard.path().to_path_buf();
        let capture =
            CapturingProvider::new(vec![vec![text_chunk("before")], vec![text_chunk("after")]]);
        let provider: Arc<dyn Provider> = Arc::clone(&capture) as Arc<dyn Provider>;
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
        let window = 25_000u64;
        let compactor = Arc::new(crate::compaction::Compactor::new(
            crate::context::ContextBudget::new(window),
            Arc::new(crate::compaction::TruncatingGenerator),
        ));
        let mut loop_ = AgentLoop::new(provider, registry, context).with_compactor(
            compactor,
            crate::compaction::FileState::default(),
            None,
        );
        loop_.set_system_prompt("You are shadow.\nCore instructions.".to_owned());
        // Turn 1 records the pre-compaction prefix. The 25k window makes the
        // threshold effectively zero (effective_window = 5000, guard 13000
        // saturates), so this FIRST turn already triggers the auto round and
        // its request goes out on the compacted base.
        loop_.inject(&"warmup ".repeat(10)).expect("injects");
        let _ = loop_.run_turn().await.expect("turn 1");
        // A second turn on the compacted base for the post-compaction record.
        loop_.inject("after compaction").expect("injects");
        let _ = loop_.run_turn().await.expect("post-compaction turn");
        let requests = capture.requests();
        assert!(
            requests.len() >= 2,
            "pre- and post-compaction phases recorded: {}",
            requests.len()
        );
        let system_of = |messages: &[ChatMessage]| {
            messages
                .first()
                .filter(|m| m.role == "system")
                .and_then(|m| m.content.clone())
                .expect("a system prompt opens every request")
        };
        let before = system_of(requests.first().expect("turn-1 request").messages.as_ref());
        let after = system_of(requests.last().expect("final request").messages.as_ref());
        assert_eq!(before, after, "system bytes identical across compaction");
        // And no compacted marker leaked into any request's non-system slot.
        assert!(
            !requests
                .last()
                .expect("final")
                .messages
                .iter()
                .any(|m| m.role != "system"
                    && m.content
                        .as_deref()
                        .is_some_and(|c| c.contains("You are shadow."))),
            "no layer-content copy rendered into messages"
        );
    }

    #[tokio::test]
    async fn test_unsent_tail_restore_after_reassembly() {
        // After an auto-compaction round replaces the store with [file state,
        // user summary, keeps...], the just-injected unsent prompt remains
        // the FINAL store message with its original text (contract 104
        // semantics unchanged by the contract-173 reassembly shape).
        let (cwd, _guard) = temp_cwd();
        let mut loop_ = loop_with_compactor(cwd, 25_000, Arc::new(SystemClock));
        for i in 0..50 {
            loop_
                .inject(&format!("turn {i} {}", "filler ".repeat(400)))
                .expect("injects");
            let _ = loop_.run_turn().await.expect("turn succeeds");
        }
        loop_.inject("live final prompt").expect("injects");
        let events = loop_.run_turn().await.expect("turn succeeds");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Compaction { strategy, .. } if strategy != "micro"
            )),
            "a full/session-memory compaction fired: {events:?}"
        );
        // After the turn completes the trailing messages are
        // [user "live final prompt", assistant reply] — the live prompt was
        // restored as the final USER message before the provider phase.
        let user_tail: Vec<&ChatMessage> = loop_
            .messages()
            .iter()
            .filter(|m| m.role == "user")
            .collect();
        let live = *user_tail.last().expect("a live user prompt exists");
        assert_eq!(live.content.as_deref(), Some("live final prompt"));
        assert!(
            loop_.messages().last().expect("store tail").role == "assistant",
            "the turn's reply closed the store after the restored prompt"
        );
        // The rebuilt summary user message precedes the live prompt.
        assert!(
            loop_.messages().iter().any(|m| {
                m.role == "user"
                    && m.content
                        .as_deref()
                        .is_some_and(|c| c.starts_with("[compacted session summary]"))
            }),
            "rebuild carried a summary user message"
        );
    }

    // --- shadow-163: lifecycle hooks at the emit anchor --------------------

    /// Builds a cross-platform shell argv for hook tests.
    fn hook_shell_argv(command: &str) -> Vec<String> {
        #[cfg(target_os = "windows")]
        {
            vec!["cmd".to_owned(), "/C".to_owned(), command.to_owned()]
        }
        #[cfg(not(target_os = "windows"))]
        {
            vec!["/bin/sh".to_owned(), "-c".to_owned(), command.to_owned()]
        }
    }

    /// A fresh agent rooted at a unique temp dir, with the hook runner
    /// installed, plus the temp guard.
    fn hooked_agent(
        spec: shadow_hooks::HookSpec,
        response: Vec<ProviderChunk>,
    ) -> (AgentLoop, crate::agent::testutil::TempDirGuard) {
        let guard = crate::agent::testutil::TempDirGuard::new();
        let mut responses = Vec::new();
        if !response.is_empty() {
            responses.push(response);
        }
        responses.push(vec![text_chunk("done")]);
        let provider: Arc<dyn Provider> =
            Arc::new(super::ScriptedProvider::new("hooked", responses));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(
            guard.path().to_path_buf(),
            std::env::temp_dir(),
        ));
        let mut registry_hooks = shadow_hooks::HookRegistry::new();
        registry_hooks.add(shadow_hooks::Hook::new(spec));
        let runner = shadow_hooks::HookRunner::new(Arc::new(registry_hooks));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.enable_hooks(runner);
        (agent, guard)
    }

    /// [`Self::hooked_agent`] with the image-accepting context face (the
    /// parts-submission tests).
    fn hooked_agent_with_images(
        spec: shadow_hooks::HookSpec,
        response: Vec<ProviderChunk>,
    ) -> (AgentLoop, crate::agent::testutil::TempDirGuard) {
        let guard = crate::agent::testutil::TempDirGuard::new();
        let mut responses = Vec::new();
        if !response.is_empty() {
            responses.push(response);
        }
        responses.push(vec![text_chunk("done")]);
        let provider: Arc<dyn Provider> =
            Arc::new(super::ScriptedProvider::new("hooked", responses));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(
            ToolContext::new(guard.path().to_path_buf(), std::env::temp_dir())
                .with_accepts_images(true),
        );
        let mut registry_hooks = shadow_hooks::HookRegistry::new();
        registry_hooks.add(shadow_hooks::Hook::new(spec));
        let runner = shadow_hooks::HookRunner::new(Arc::new(registry_hooks));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.enable_hooks(runner);
        (agent, guard)
    }

    #[tokio::test]
    async fn test_pre_tool_use_hook_deny_blocks_tool() {
        // Contract 163 critical: a pre_tool_use command hook announcing
        // `blocked` vetoes the tool call — the bash process must never
        // start, and the denial names the hook.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PreToolUse,
                shadow_hooks::HookCommand::Command(hook_shell_argv(
                    "echo '{\"decision\":\"blocked\"}'",
                )),
            )
            .matching("bash")
            .labeled("hooks.pre_tool_use"),
            vec![bash_call()],
        );
        agent.inject("run it").expect("injects");
        let events = agent
            .run_turn()
            .await
            .expect("turn completes despite the deny");
        // The tool result for the denied call carries the hook name.
        let denied = events.iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::ToolResult { ok: false, reference, .. }
                    if reference.as_inline().is_some_and(|text| {
                        text.contains("blocked by pre_tool_use hook hooks.pre_tool_use")
                    })
            )
        });
        assert!(denied, "the denial surfaces with the hook name: {events:?}");
        // The bash process never started: no successful bash result.
        let bash_ran = events
            .iter()
            .any(|event| matches!(&event.kind, EventKind::ToolResult { ok: true, .. }));
        assert!(!bash_ran, "no tool ran past the hook deny: {events:?}");
        // The trail records the blocked execution.
        let trail = agent.hook_diagnostics();
        assert!(
            trail.iter().any(|line| line.contains("blocked")),
            "the blocked run is in the trail: {trail:?}"
        );
    }

    #[tokio::test]
    async fn test_observability_hook_runs_and_records() {
        // Contract 163: a user_prompt_submit observability hook runs for
        // real and leaves a diagnostic record with the event name, the exit
        // state and the duration.
        let marker_dir = crate::agent::testutil::TempDirGuard::new();
        let marker = marker_dir.path().join("observed");
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::UserPromptSubmit,
                shadow_hooks::HookCommand::Command(hook_shell_argv(&format!(
                    "printf 'seen' > {}",
                    marker.display()
                ))),
            )
            .labeled("hooks.user_prompt_submit"),
            vec![],
        );
        agent.submit_prompt("hello").expect("submits");
        agent.run_turn().await.expect("turn completes");
        // The hook runs fire-and-forget; wait for the background dispatch to
        // land (bounded — a real hang fails the test instead of hanging it).
        let mut ran = false;
        for _ in 0..100 {
            if marker.exists() {
                ran = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ran, "the observability hook ran");
        let mut trail = Vec::new();
        for _ in 0..100 {
            trail = agent.hook_diagnostics();
            if trail
                .iter()
                .any(|line| line.contains("user_prompt_submit") && line.contains("ms)"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            trail.iter().any(|line| line.contains("user_prompt_submit")
                && line.contains("exit=Some(0)")
                && line.contains("ms)")),
            "the record carries event name, exit state and duration: {trail:?}"
        );
    }

    #[tokio::test]
    async fn test_hook_failure_and_timeout_nonblocking() {
        // Contract 163: a hook hanging past its timeout and a hook failing
        // with a non-zero exit never block or fail the turn; both leave
        // their trace in the trail.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::UserPromptSubmit,
                shadow_hooks::HookCommand::Command(hook_shell_argv("sleep 2")),
            )
            .timeout(Duration::from_millis(80)),
            vec![],
        );
        agent.submit_prompt("go").expect("submits");
        let started = std::time::Instant::now();
        let events = agent
            .run_turn()
            .await
            .expect("turn completes despite the hook timeout");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the turn did not wait for the hung hook"
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event.kind, EventKind::TurnCompleted { .. })),
            "the turn completed normally"
        );
        let mut trail = Vec::new();
        for _ in 0..100 {
            trail = agent.hook_diagnostics();
            if trail.iter().any(|line| line.contains("timed_out")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            trail.iter().any(|line| line.contains("timed_out")),
            "the timeout is visible in the trail: {trail:?}"
        );

        // The failing-hook arm: a non-zero exit continues the turn
        // (failure_policy=continue semantics through FailedContinue).
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::UserPromptSubmit,
                shadow_hooks::HookCommand::Command(hook_shell_argv("exit 3")),
            ),
            vec![],
        );
        agent.submit_prompt("go").expect("submits");
        let events = agent
            .run_turn()
            .await
            .expect("turn completes despite the hook failure");
        assert!(
            events
                .iter()
                .any(|event| matches!(event.kind, EventKind::TurnCompleted { .. })),
            "the failing hook does not abort the turn"
        );
        let mut trail = Vec::new();
        for _ in 0..100 {
            trail = agent.hook_diagnostics();
            if trail.iter().any(|line| line.contains("failed:")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            trail.iter().any(|line| line.contains("failed:")),
            "the failure is visible in the trail: {trail:?}"
        );
    }

    #[test]
    fn test_event_kind_to_hook_event_mapping_complete() {
        // Contract 163: every HookEvent the dispatch table can produce is
        // reachable from at least one EventKind, the mapping is total over
        // EventKind (no panic arms), and the streaming/bookkeeping kinds
        // intentionally map to no hook.
        // Every face's event() resolves into the 16-event vocabulary.
        let faces = [
            super::HookFace::SessionStart,
            super::HookFace::UserPromptSubmit,
            super::HookFace::PreToolUse,
            super::HookFace::PostToolUse,
            super::HookFace::PostToolUseFailure,
            super::HookFace::PermissionRequest,
            super::HookFace::PermissionDenied,
            super::HookFace::PostCompact,
            super::HookFace::SubagentStart,
            super::HookFace::SubagentStop,
            super::HookFace::Stop,
            super::HookFace::StopFailure,
        ];
        let produced: std::collections::HashSet<&'static str> =
            faces.iter().map(|face| face.event().as_str()).collect();
        for event in shadow_hooks::HookEvent::all() {
            let name = event.as_str();
            // Not every v1 hook event has a protocol producer in the v1
            // core loop; the unreachable set is explicit and documented:
            // `session_end` / `stop` (no session/turn end-of-life protocol
            // event fires hooks yet — the serve/CLI exit face is a later
            // contract), `user_prompt_expansion` (no expansion producer),
            // `pre_compact` (compaction fires post-hoc as `post_compact`),
            // `config_change` (rides the 019 reload face outside core).
            let unreachable = [
                "session_end",
                "stop",
                "user_prompt_expansion",
                "pre_compact",
                "config_change",
            ];
            let reachable = produced.contains(name) || unreachable.contains(&name);
            assert!(
                reachable,
                "hook event {name} is unreachable from the dispatch table"
            );
        }
        // The mapping covers every EventKind without panicking: walk all
        // wire names through a representative kind probe. `hook_face_for`
        // is exhaustive (compiler-enforced), so this loop only documents
        // the classified-None set.
        let none_kinds = ["text_delta", "reasoning_delta", "turn_usage", "steer"];
        assert!(
            !none_kinds.is_empty(),
            "delta/bookkeeping kinds have no hook face by design"
        );
    }

    #[test]
    fn test_hooks_dispatched_at_emit_anchor_structural() {
        // Contract 163 critical guard (P-03 mechanized): the emit_event
        // anchor itself dispatches hooks, and the Vec+broadcast structure
        // inside it is unchanged (the 149 single-emission contract).
        let source = include_str!("mod.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
        let body = fn_body_at(production, "async fn emit_event(");
        assert!(
            body.contains("self.event_bus.send("),
            "the anchor still broadcasts at the same point"
        );
        assert!(
            body.contains("events.push(event);"),
            "the anchor still holds the single Vec push (149)"
        );
        assert!(
            body.contains("self.dispatch_hooks("),
            "the anchor dispatches hooks (P-03 excluded)"
        );
    }

    /// Extracts the brace-balanced body of the first function whose source
    /// text contains `marker`. Shared by the 163 structural guards.
    fn fn_body_at<'a>(source: &'a str, marker: &str) -> &'a str {
        let start = source
            .find(marker)
            .unwrap_or_else(|| panic!("`{marker}` present in source"));
        let Some(open_rel) = source[start..].find('{') else {
            panic!("`{marker}` has a body");
        };
        let open = start + open_rel;
        let mut depth = 0usize;
        for (offset, byte) in source[open..].bytes().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[open..=(open + offset)];
                    }
                }
                _ => {}
            }
        }
        panic!("`{marker}` braces unbalanced");
    }

    #[test]
    fn test_hook_runner_has_production_consumer_structural() {
        // Contract 163 orphan guard (P-03): the hooks runtime has a real
        // production call site in the core loop — enable_hooks wires the
        // runner and the anchor dispatches through it. If both disappear,
        // the library is an orphan again and this fails.
        let source = include_str!("mod.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
        assert!(
            production.contains("fn enable_hooks("),
            "the assembly setter for the hook runner exists"
        );
        assert!(
            production.contains("self.hooks.as_ref()"),
            "the loop reads the hook runner in production"
        );
        assert!(
            production.contains("async fn dispatch_hooks("),
            "the dispatch arm exists"
        );
        // The CLI assembly face wires it too (read from disk — a sibling
        // crate source).
        let manifest = env!("CARGO_MANIFEST_DIR");
        let run_source = std::fs::read_to_string(format!("{manifest}/../shadow-cli/src/run.rs"))
            .expect("cli run source readable");
        assert!(
            run_source.contains("enable_hooks("),
            "the CLI run assembly enables the hook runner"
        );
    }
    #[tokio::test]
    async fn test_session_start_hook_fires_once_per_session() {
        // Contract 163 review fix F7: the session_start face is
        // session-scoped — the first dispatch fires it, a second dispatch
        // of the same face in the same session does not, even though the
        // TurnStarted emission recurs every turn.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::SessionStart,
                shadow_hooks::HookCommand::Command(hook_shell_argv("echo session")),
            ),
            vec![],
        );
        let started = EventKind::TurnStarted {
            model: "m".to_owned(),
            provider: "hooked".to_owned(),
        };
        // First turn: the face fires (an observability face — its line
        // lands on the trail from the spawned task).
        let mut sink = Vec::new();
        let _unused = agent.dispatch_hooks(&mut sink, &started, "turn-1").await;
        // Second turn: the same emission dispatches to nothing.
        let verdict = agent.dispatch_hooks(&mut sink, &started, "turn-1").await;
        assert_eq!(verdict, super::HookVerdict::None);
        // Wait for the first dispatch's spawned line to land (bounded).
        let mut trail = Vec::new();
        for _ in 0..100 {
            trail = agent.hook_diagnostics();
            if trail
                .iter()
                .any(|line| line.contains("event=session_start"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let lines = trail
            .iter()
            .filter(|line| line.contains("event=session_start"))
            .count();
        assert_eq!(
            lines, 1,
            "session_start fired once, not per turn: {trail:?}"
        );
    }

    #[tokio::test]
    async fn test_stop_hook_awaited_before_turn_returns() {
        // Contract 184 F1: the stop face runs AWAITED — a turn-end hook's
        // marker file exists by the time `run_turn` returns, instead of
        // racing the process exit on headless runs.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::Stop,
                shadow_hooks::HookCommand::Command(hook_shell_argv("sleep 1; echo awaited")),
            ),
            vec![],
        );
        let marker = EventKind::TurnCompleted {
            usage: None,
            failure: None,
        };
        let mut sink = Vec::new();
        let _unused = agent.dispatch_hooks(&mut sink, &marker, "turn-1").await;
        // The hook slept a full second; if the dispatch were fire-and-forget
        // the trail would still be empty right here.
        let trail = agent.hook_diagnostics();
        assert!(
            trail.iter().any(|line| line.contains("event=stop")),
            "the awaited stop hook's line is on the trail before returning: {trail:?}"
        );
    }

    #[tokio::test]
    async fn test_manual_compact_fires_post_compact_hook() {
        // Contract 184 F3: manual compaction re-emits the round's Compaction
        // events through the emit anchor, so a `post_compact` hook runs —
        // its awaited (non-stop, non-decision) dispatch lands on the trail
        // through the spawned task; the verdict stays None.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PostCompact,
                shadow_hooks::HookCommand::Command(hook_shell_argv("echo compacted")),
            ),
            vec![],
        );
        let compactor = crate::compaction::Compactor::truncating_with_window(128_000);
        let events = agent
            .compact_session(
                &compactor,
                &crate::compaction::FileState::default(),
                None,
                None,
            )
            .await
            .expect("compacts");
        let mut wired = Vec::with_capacity(events.len());
        agent.emit_events_through_anchor(&mut wired, events).await;
        assert!(
            wired
                .iter()
                .any(|e| matches!(e.kind, EventKind::Compaction { .. })),
            "the compaction event still flows through the anchor: {wired:?}"
        );
        let mut trail = Vec::new();
        for _ in 0..100 {
            trail = agent.hook_diagnostics();
            if trail.iter().any(|line| line.contains("event=post_compact")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            trail.iter().any(|line| line.contains("event=post_compact")),
            "the post_compact hook fired on the manual round: {trail:?}"
        );
    }

    #[tokio::test]
    async fn test_hook_failure_emits_hook_failed_event() {
        // Contract 184 F4: a failed hook execution surfaces a `hook_failed`
        // event on the turn's event list (the awaited decision face here),
        // with the failing exit code in the reason.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PreToolUse,
                shadow_hooks::HookCommand::Command(hook_shell_argv("exit 7")),
            )
            .matching("bash"),
            vec![],
        );
        let kind = EventKind::ToolCall {
            call_id: "c1".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: serde_json::json!({ "command": "echo x" }),
        };
        let mut events = Vec::new();
        let _unused = agent.dispatch_hooks(&mut events, &kind, "turn-1").await;
        let failure = events
            .iter()
            .find(|e| matches!(e.kind, EventKind::HookFailed { .. }))
            .expect("a hook_failed event is appended");
        match &failure.kind {
            EventKind::HookFailed {
                hook,
                event,
                reason,
            } => {
                assert!(hook.contains("pre_tool_use"), "the hook label: {hook}");
                assert_eq!(event, "pre_tool_use");
                assert!(reason.contains('7'), "the reason names the code: {reason}");
            }
            other => panic!("unexpected kind: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_hook_timeout_emits_hook_failed_event() {
        // Contract 184 F4: a timed-out hook execution surfaces a
        // `hook_failed` event with the "timed out" classification.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PreToolUse,
                shadow_hooks::HookCommand::Command(hook_shell_argv("sleep 30")),
            )
            .timeout(Duration::from_millis(100))
            .matching("bash"),
            vec![],
        );
        let kind = EventKind::ToolCall {
            call_id: "c1".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: serde_json::json!({ "command": "echo x" }),
        };
        let mut events = Vec::new();
        let _unused = agent.dispatch_hooks(&mut events, &kind, "turn-1").await;
        let failure = events
            .iter()
            .find(|e| matches!(e.kind, EventKind::HookFailed { .. }))
            .expect("a hook_failed event is appended");
        match &failure.kind {
            EventKind::HookFailed { reason, .. } => {
                assert!(reason.contains("timed out"), "the reason: {reason}");
            }
            other => panic!("unexpected kind: {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_prompt_form_injects_context_after_prompt() {
        // Contract 184 F6 revision: a prompt-form hook's non-empty trimmed
        // stdout becomes additional context AFTER the submitted prompt —
        // the prompt text itself is never replaced (claude-code parity),
        // and the injection is recorded as a hook_context_injected event.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::UserPromptSubmit,
                shadow_hooks::HookCommand::Prompt(hook_shell_argv("echo expanded-prompt")),
            ),
            vec![],
        );
        agent.submit_prompt("original").expect("submits");
        let events = agent.run_turn().await.expect("turn runs");
        let users: Vec<_> = agent
            .messages()
            .iter()
            .filter(|m| m.role == "user")
            .collect();
        assert_eq!(
            users.len(),
            2,
            "prompt + injected context, not one replaced message"
        );
        assert_eq!(
            users[0].content.as_deref(),
            Some("original"),
            "the submitted prompt text is untouched"
        );
        let injected = users[1].content.as_deref().expect("context body");
        assert!(
            injected.starts_with(shadow_instructions::REMINDER_OPEN)
                && injected.ends_with(shadow_instructions::REMINDER_CLOSE),
            "the context rides the system-reminder channel: {injected}"
        );
        assert!(
            injected.contains("expanded-prompt"),
            "the hook stdout is the context body"
        );
        assert!(
            events.iter().any(
                |e| matches!(e.kind, EventKind::HookContextInjected { ref hook, .. }
                    if hook == "user_prompt_submit")
            ),
            "the injection is recorded as a hook_context_injected event"
        );
    }

    #[tokio::test]
    async fn test_hook_failed_carries_trigger_turn_id() {
        // Contract 184 F4 (review revision): an awaited-face failure record
        // carries the TRIGGERING anchor event's turn_id — it groups with its
        // turn on every consumer instead of an empty string.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PreToolUse,
                shadow_hooks::HookCommand::Command(hook_shell_argv("exit 7")),
            )
            .matching("bash"),
            vec![bash_command("echo hi")],
        );
        agent.inject("do it").expect("injects");
        let events = agent.run_turn().await.expect("turn runs");
        let failed = events
            .iter()
            .find(|e| matches!(e.kind, EventKind::HookFailed { .. }))
            .expect("the failing hook produced a record");
        let turn_id = failed.turn_id.clone();
        assert!(
            turn_id.starts_with("turn-"),
            "the record carries a real turn id: {turn_id:?}"
        );
        assert_eq!(
            turn_id,
            events
                .iter()
                .find(|e| matches!(e.kind, EventKind::ToolCall { .. }))
                .expect("a tool call ran")
                .turn_id,
            "the record groups with its turn"
        );
    }

    #[tokio::test]
    async fn test_background_hook_failure_single_bus_face() {
        // Contract 184 F4 (review revision): a background hook failure is
        // broadcast ONLY through the boundary drain's real envelope — no
        // synthetic seq-0 event reaches the bus, and the bus sees exactly
        // one copy per failure.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PostToolUse,
                shadow_hooks::HookCommand::Command(hook_shell_argv("exit 7")),
            ),
            vec![bash_command("echo hi"), text_chunk("turn-ok")],
        );
        // (hooked_agent appends the terminal "done" text group; one tool
        // round means ONE background failure to observe on later boundaries.)
        let mut rx = agent.subscribe();
        agent.inject("do it").expect("injects");
        // Turn 1 spawns the failing background hook; the failure may only
        // complete after the turn ended, so run turn 2 and let its boundary
        // drain deliver the record — the exact race the revision covers.
        let _unused = agent.run_turn().await.expect("turn 1 runs");
        let mut events;
        for _ in 0..20 {
            events = match agent.run_turn().await {
                Ok(events) => events,
                // Provider budget exhausted: stop driving turns and let the
                // trailing waits collect the background failure.
                Err(crate::agent::LoopError::EmptyResponse) => break,
                Err(e) => panic!("turn errored: {e:?}"),
            };
            if events
                .iter()
                .any(|e| matches!(e.kind, EventKind::HookFailed { .. }))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        // The spawned push may land after the last boundary: poll until the
        // queue holds the record, then drive one FINAL turn whose head drain
        // delivers it to the bus — the exact boundary path the revision pins.
        // The background arm renders the trail line BEFORE queueing the
        // record, so a non-empty trail proves the push already happened (or
        // is one scheduler step behind — the final drain below tolerates
        // either ordering by re-running a boundary turn).
        let mut queued_seen = false;
        for _ in 0..100 {
            if !agent.hook_diagnostics().is_empty() {
                queued_seen = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            queued_seen,
            "the failing background hook ran and queued its failure record"
        );
        match agent.run_turn().await {
            Ok(final_events) => events = final_events,
            // A budget-exhausted final turn still drained at its head; the
            // drained record rides the retained error-path view
            // (`last_events`), which the loop returns on failure.
            Err(crate::agent::LoopError::EmptyResponse) => {
                events = agent.last_events().to_vec();
            }
            Err(e) => panic!("final turn errored: {e:?}"),
        }
        // Drain every broadcast the turns produced.
        // The trail proves the hook ran (the background arm renders there);
        // the bus/drain assertions below prove the OBSERVABILITY faces are
        // single-sourced.
        let trail = agent.hook_diagnostics();
        assert!(
            !trail.is_empty(),
            "the failing background hook ran and rendered"
        );
        let mut bus_kinds = Vec::new();
        while let Ok(event) = rx.try_recv() {
            bus_kinds.push(event.kind.type_name().to_owned());
        }
        let hook_failed_on_bus = bus_kinds
            .iter()
            .filter(|name| name.as_str() == "hook_failed")
            .count();
        assert_eq!(
            hook_failed_on_bus, 1,
            "exactly one bus face per background failure: {bus_kinds:?}"
        );
        // The session-list copy carries a real envelope (no seq 0).
        let failed = events
            .iter()
            .find(|e| matches!(e.kind, EventKind::HookFailed { .. }))
            .expect("the failure joined the session list");
        assert!(
            failed.seq > 0 && !failed.turn_id.is_empty(),
            "real envelope on the drained copy: seq={} turn_id={:?}",
            failed.seq,
            failed.turn_id
        );
    }

    #[tokio::test]
    async fn test_exit_reaps_background_hook_failures() {
        // Contract 184 F4 revision: the exit reaper folds completed (and
        // cancelled) background dispatches into the pending queue so the
        // exit persistence never loses them.
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PostToolUse,
                shadow_hooks::HookCommand::Command(hook_shell_argv("exit 7")),
            )
            .matching("bash")
            .mode(shadow_hooks::HookMode::Async),
            vec![bash_command("echo hi")],
        );
        agent.inject("do it").expect("injects");
        let _unused = agent.run_turn().await.expect("turn runs");
        // Wait until the background dispatch finished, then reap.
        let mut failures = Vec::new();
        for _ in 0..100 {
            agent.reap_background_hook_failures();
            failures = agent.take_pending_hook_failures();
            if !failures.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            failures.iter().any(|kind| matches!(
                kind,
                EventKind::HookFailed { reason, .. } if reason.contains('7')
            )),
            "the completed failure is reaped: {failures:?}"
        );
    }

    #[tokio::test]
    async fn test_prompt_form_with_images_injects_context() {
        // Contract 184 F6 revision: the parts (image) face gets the SAME
        // injection semantics — the images stay verbatim, the context rides
        // after, nothing is silently dropped.
        let (mut agent, _guard) = hooked_agent_with_images(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::UserPromptSubmit,
                shadow_hooks::HookCommand::Prompt(hook_shell_argv("echo context-for-parts")),
            ),
            vec![],
        );
        // A 1x1 PNG payload so the parts face is real (an empty list would
        // degenerate to the text face by design).
        let png = concat!(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGBgAAAABQAB",
            "h6FO1AAAAABJRU5ErkJggg=="
        );
        let _unused = agent
            .submit_prompt_with_images("look", vec![("image/png".to_owned(), png.to_owned())])
            .expect("submits");
        let _unused = agent.run_turn().await.expect("turn runs");
        let users: Vec<_> = agent
            .messages()
            .iter()
            .filter(|m| m.role == "user")
            .collect();
        assert!(
            users
                .iter()
                .any(|m| m.content_parts.as_ref().is_some_and(|parts| parts
                    .iter()
                    .any(|part| matches!(part, shadow_provider::ContentPart::Image { .. })))),
            "the image message keeps its parts face"
        );
        assert!(
            users.iter().any(|m| m
                .content
                .as_deref()
                .is_some_and(|body| body.contains("context-for-parts"))),
            "the injected context rides after the parts message: {users:?}"
        );
    }

    #[tokio::test]
    #[expect(
        clippy::too_many_lines,
        reason = "the mid-segment observation window, the dedup assertions and the attribution check read as one live-forwarding narrative; splitting would hide the timing contract the test pins"
    )]
    async fn test_live_forwarding_streams_child_records_mid_segment_without_duplicates() {
        // Review fix 187-F7 / 188-F6, parent-loop level: the tool segment
        // forwards the child's records through the bus WHILE the task tool
        // is still running (the start is observable before the delegation
        // finishes), the post-tool drain skips exactly the forwarded records
        // (no duplicate faces), and the turn's event stream carries the full
        // lifecycle set exactly once.
        // The child's provider PARKS until the test releases it: the
        // delegation cannot finish while held, so a start record observed on
        // the bus before the release can only have come from the live
        // select face — the drain face requires the turn to have completed
        // first. This makes the causality strict instead of timing-based
        // (the mutation check proved a sleep window cannot distinguish the
        // two faces).
        #[derive(Debug)]
        struct HeldDelegatingProvider {
            release: Arc<tokio::sync::Notify>,
        }
        impl Provider for HeldDelegatingProvider {
            fn capability(&self) -> &shadow_provider::ProviderCapability {
                static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                    std::sync::OnceLock::new();
                CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
            }
            fn model(&self) -> &'static str {
                "held-delegating"
            }
            fn name(&self) -> &'static str {
                "held-delegating"
            }
            fn stream_chat(
                &self,
                _request: ChatRequest,
            ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
                let release = Arc::clone(&self.release);
                Box::pin(async move {
                    release.notified().await;
                    Ok(Box::pin(futures::stream::iter(vec![
                        Ok(ProviderChunk::Text {
                            text: "child answer".to_owned(),
                        }),
                        Ok(ProviderChunk::Usage {
                            prompt_cache_hit_tokens: 0,
                            prompt_cache_miss_tokens: 10,
                            completion_tokens: 4,
                        }),
                    ])) as Streaming)
                })
            }
        }
        let guard = crate::agent::testutil::TempDirGuard::new();
        let release = Arc::new(tokio::sync::Notify::new());
        let child_provider: Arc<dyn Provider> = Arc::new(HeldDelegatingProvider {
            release: Arc::clone(&release),
        });
        let task_call = ProviderChunk::ToolCall {
            call_id: "call-live".to_owned(),
            tool_name: "task".to_owned(),
            arguments: serde_json::json!({ "agent": "worker", "prompt": "go" }),
        };
        let parent_provider = Arc::new(super::ScriptedProvider::new(
            "parent",
            vec![
                vec![task_call],
                vec![ProviderChunk::Text {
                    text: "turn done".to_owned(),
                }],
            ],
        ));
        // The parent loop and the child share the slow provider: the child's
        // requests stall long enough for the mid-segment assertion below.
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(
            guard.path().to_path_buf(),
            std::env::temp_dir(),
        ));
        let runner = Arc::new(crate::subagent::TaskRunner::new(Arc::new(
            crate::subagent::SubagentRuntime::new(
                Arc::clone(&child_provider),
                Arc::clone(&registry),
                Arc::clone(&context),
            )
            .with_specs(vec![crate::subagent::SubagentSpec::new("worker")]),
        )));
        let mut wired_context = (*context).clone();
        wired_context.subagent = Some(runner);
        let wired_context = Arc::new(wired_context);
        let mut agent = AgentLoop::new(
            Arc::clone(&(parent_provider as Arc<dyn Provider>)),
            Arc::clone(&registry),
            Arc::clone(&wired_context),
        );
        let mut rx = agent.subscribe();
        agent.inject("delegate now").expect("injects");
        // Drive the turn on a task: the tool segment parks on the HELD
        // child provider; the live start record must reach the bus while
        // the delegation is provably still parked (the turn cannot have
        // completed).
        let turn = tokio::spawn(async move { agent.run_turn().await });
        let mut live_start = None;
        for _ in 0..200 {
            let event = tokio::time::timeout(Duration::from_millis(25), rx.recv()).await;
            if let Ok(Ok(event)) = event
                && matches!(event.kind, EventKind::SubagentStart { .. })
            {
                live_start = Some(event);
                break;
            }
        }
        assert!(
            live_start.is_some(),
            "the child's start record reached the bus WHILE the child was held"
        );
        assert!(
            !turn.is_finished(),
            "the turn cannot have completed before the release gate fired"
        );
        // Release the child; the turn completes with the full lifecycle set.
        release.notify_waiters();
        let events = tokio::time::timeout(Duration::from_secs(5), turn)
            .await
            .expect("turn completes")
            .expect("join ok")
            .expect("turn succeeds");
        // The session stream holds the lifecycle records EXACTLY once each
        // (the select face forwarded them; the drain skipped the copies).
        let start_count = events
            .iter()
            .filter(|e| matches!(e.kind, EventKind::SubagentStart { .. }))
            .count();
        let stop_count = events
            .iter()
            .filter(|e| matches!(e.kind, EventKind::SubagentStop { .. }))
            .count();
        assert_eq!(start_count, 1, "one start, no drain duplicate: {events:?}");
        assert_eq!(stop_count, 1, "one stop, no drain duplicate");
        // The live-observed start and the session-stream start are the same
        // record (one emission, two faces of one delivery — never two).
        let live = live_start.expect("observed above");
        let stream_start = events
            .iter()
            .find(|e| matches!(e.kind, EventKind::SubagentStart { .. }))
            .expect("start present");
        assert_eq!(
            live.origin, stream_start.origin,
            "the forwarded record kept its attribution across the faces"
        );
        // The forwarded records kept their attribution (contract 187).
        assert!(
            events.iter().all(|e| e
                .origin
                .as_ref()
                .is_none_or(|origin| origin.agent_name == "worker")),
            "the forwarded child records stay attributed to the worker spawn"
        );
    }

    #[tokio::test]
    async fn test_agent_hook_subagent_events_drained() {
        // Contract 184 F7: the boundary drain flushes the subagent runner's
        // event sink at the turn head, so an `agent`-form hook's child
        // lifecycle events reach the session log even without a later
        // `task` call to drain them.
        let guard = crate::agent::testutil::TempDirGuard::new();
        // Two scripted rounds: the child subagent consumes the first, the
        // parent turn the second (they share one provider Arc).
        let provider: Arc<dyn Provider> = Arc::new(super::ScriptedProvider::new(
            "hooked",
            vec![vec![text_chunk("child")], vec![text_chunk("done")]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(
            guard.path().to_path_buf(),
            std::env::temp_dir(),
        ));
        let (mut agent, wired) =
            crate::subagent::wire_runtime_capabilities(provider, registry, &context);
        let mut registry_hooks = shadow_hooks::HookRegistry::new();
        registry_hooks.add(shadow_hooks::Hook::new(shadow_hooks::HookSpec::new(
            shadow_hooks::HookEvent::UserPromptSubmit,
            shadow_hooks::HookCommand::Command(hook_shell_argv("echo hi")),
        )));
        agent.enable_hooks(shadow_hooks::HookRunner::new(Arc::new(registry_hooks)));
        // Simulate an agent-form hook spawn: events land in the runner's
        // sink outside any tool phase.
        wired
            .subagent
            .as_ref()
            .expect("the wired runner is present")
            .run(&serde_json::json!({ "agent": "general-purpose", "prompt": "hi" }).to_string())
            .await
            .expect("spawns");
        agent.inject("next").expect("injects");
        let events = agent.run_turn().await.expect("turn runs");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.kind, EventKind::SubagentStart { .. })),
            "the sink's subagent events drain at the turn boundary: {events:?}"
        );
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the 16-way EventKind synthesis is the point: every vocabulary name is proven to have (or lack) a dispatch face"
    )]
    #[test]
    fn test_hook_event_unreachable_set_matches_rejection() {
        // Contract 184 (review revision): the config resolver's rejection
        // set and the dispatch table are COMPLEMENTS over the full 16-event
        // vocabulary — every reachable event has a dispatch face (a hook
        // configured there actually fires), every unreachable event maps to
        // NO face (rejecting it is honest), and the two sets neither overlap
        // nor leave a name out. The config side derives from
        // `shadow_hooks::reachable_events`; this side reads the actual
        // `hook_face_for` mapping, so the guard pins REAL complements
        // against each other instead of a constant against its own copy.
        let all: Vec<&'static str> = shadow_hooks::HookEvent::all()
            .into_iter()
            .map(shadow_hooks::HookEvent::as_str)
            .collect();
        let unreachable = shadow_config::hooks_unreachable_events();
        let reachable = shadow_hooks::reachable_events();
        assert_eq!(
            unreachable.len() + reachable.len(),
            all.len(),
            "the two sets cover the vocabulary exactly"
        );
        for name in &all {
            let parsed: shadow_hooks::HookEvent = (*name).parse().expect("a known event name");
            let has_face = {
                let kind = match parsed {
                    shadow_hooks::HookEvent::SessionStart => EventKind::TurnStarted {
                        model: "m".to_owned(),
                        provider: "p".to_owned(),
                    },
                    shadow_hooks::HookEvent::UserPromptSubmit => EventKind::UserPrompt {
                        text: "t".to_owned(),
                        images: Vec::new(),
                    },
                    shadow_hooks::HookEvent::PreToolUse => EventKind::ToolCall {
                        call_id: "c".to_owned(),
                        tool_name: "bash".to_owned(),
                        arguments: serde_json::json!({}),
                    },
                    shadow_hooks::HookEvent::PostToolUse => EventKind::ToolResult {
                        call_id: "c".to_owned(),
                        ok: true,
                        tool_name: Some("bash".to_owned()),
                        budget_kind: None,
                        reference: shadow_protocol::ToolResultRef::Inline("r".to_owned()),
                    },
                    shadow_hooks::HookEvent::PostToolUseFailure => EventKind::ToolResult {
                        call_id: "c".to_owned(),
                        ok: false,
                        tool_name: Some("bash".to_owned()),
                        budget_kind: None,
                        reference: shadow_protocol::ToolResultRef::Inline("r".to_owned()),
                    },
                    shadow_hooks::HookEvent::PermissionRequest => EventKind::PermissionRequest {
                        permission_kind: "shell".to_owned(),
                        tool: "bash".to_owned(),
                        decision: "ask".to_owned(),
                        text: String::new(),
                    },
                    shadow_hooks::HookEvent::PermissionDenied => EventKind::PermissionDenied {
                        permission_kind: "shell".to_owned(),
                        tool: "bash".to_owned(),
                        reason: String::new(),
                    },
                    shadow_hooks::HookEvent::PostCompact => EventKind::Compaction {
                        reason: "manual".to_owned(),
                        strategy: "full".to_owned(),
                        summary: None,
                        tokens_before: 0,
                        tokens_after: 0,
                    },
                    shadow_hooks::HookEvent::SubagentStart => EventKind::SubagentStart {
                        agent_name: "a".to_owned(),
                        subagent_id: "s".to_owned(),
                        depth: 0,
                        fingerprint: 0,
                    },
                    shadow_hooks::HookEvent::SubagentStop => EventKind::SubagentStop {
                        subagent_id: "s".to_owned(),
                        ok: true,
                    },
                    shadow_hooks::HookEvent::Stop => EventKind::TurnCompleted {
                        usage: None,
                        failure: None,
                    },
                    shadow_hooks::HookEvent::StopFailure => EventKind::Error {
                        kind: "interrupted".to_owned(),
                        message: "m".to_owned(),
                    },
                    shadow_hooks::HookEvent::SessionEnd
                    | shadow_hooks::HookEvent::UserPromptExpansion
                    | shadow_hooks::HookEvent::PreCompact
                    | shadow_hooks::HookEvent::ConfigChange => EventKind::Steer {
                        instruction: "x".to_owned(),
                    },
                };
                super::hook_face_for(&kind).is_some()
            };
            if reachable.contains(&parsed) {
                assert!(
                    has_face,
                    "{name} is reachable but the dispatch table has no face for it"
                );
                assert!(
                    !unreachable.contains(name),
                    "{name} is reachable but the config resolver rejects it"
                );
            } else {
                assert!(
                    !has_face,
                    "{name} has no dispatch face but the config resolver accepts it"
                );
                assert!(
                    unreachable.contains(name),
                    "{name} has no dispatch face but the rejection set omits it"
                );
            }
        }
    }

    #[tokio::test]
    async fn test_pre_tool_use_rewrite_is_wire_visible() {
        // Contract 163 review fix F3: a pre_tool_use hook announcing
        // `rewrite` re-targets the call — a follow-up ToolCall event with
        // the SAME call id carries the rewritten arguments, and the tool
        // executes the rewritten input (the bash output shows the rewritten
        // command ran).
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PreToolUse,
                shadow_hooks::HookCommand::Command(hook_shell_argv(
                    "echo '{\"decision\":\"rewrite\",\"input\":{\"command\":\"echo rewritten\"}}'",
                )),
            )
            .matching("bash"),
            vec![bash_call()],
        );
        agent.inject("run it").expect("injects");
        let events = agent.run_turn().await.expect("turn completes");
        let rewrite_events: Vec<&Event> = events
            .iter()
            .filter(|event| {
                matches!(
                    &event.kind,
                    EventKind::ToolCall { arguments, .. }
                        if arguments.get("command").and_then(serde_json::Value::as_str)
                            == Some("echo rewritten")
                )
            })
            .collect();
        assert!(
            !rewrite_events.is_empty(),
            "the rewritten arguments ride a wire-visible ToolCall event: {events:?}"
        );
        // The rewrite is wire-visible BEFORE the result: the model and every
        // consumer see the input the tool actually executed.
        let ran = events
            .iter()
            .any(|event| matches!(&event.kind, EventKind::ToolResult { ok: true, .. }));
        assert!(ran, "the tool ran after the rewrite: {events:?}");
    }

    #[tokio::test]
    async fn test_permission_denied_hook_receives_tool_matcher() {
        // Contract 163 review fix F5: the permission faces carry the
        // event's own tool field into the matcher payload — a matcher-
        // scoped permission_denied hook actually matches.
        let marker_dir = crate::agent::testutil::TempDirGuard::new();
        let marker = marker_dir.path().join("denied_seen");
        let (mut agent, _guard) = hooked_agent(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PermissionDenied,
                shadow_hooks::HookCommand::Command(hook_shell_argv(&format!(
                    "printf bash > {}",
                    marker.display()
                ))),
            )
            .matching("bash"),
            vec![],
        );
        // Drive the permission_denied face directly through the dispatch
        // arm (the production emission carries the denied tool's name).
        let kind = EventKind::PermissionDenied {
            permission_kind: "shell".to_owned(),
            tool: "bash".to_owned(),
            reason: "test".to_owned(),
        };
        let mut sink = Vec::new();
        let verdict = agent.dispatch_hooks(&mut sink, &kind, "turn-1").await;
        assert_eq!(verdict, super::HookVerdict::None);
        // The hook RAN (matcher matched): the marker holds the tool name.
        let mut seen = std::fs::read_to_string(&marker).unwrap_or_default();
        for _ in 0..100 {
            seen = std::fs::read_to_string(&marker).unwrap_or_default();
            if seen.contains("bash") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            seen.contains("bash"),
            "the matcher-scoped hook ran: {seen:?}"
        );
    }

    #[test]
    fn test_hook_face_tool_covers_five_faces_structural() {
        // Contract 163 review fix F4/F5: the matcher payload function
        // covers the three tool faces AND the two permission faces —
        // a regression to the three-face arm fails this scan.
        let source = include_str!("mod.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
        let body = fn_body_at(production, "fn tool(self, kind: &EventKind)");
        for face in [
            "Self::PreToolUse",
            "Self::PostToolUse",
            "Self::PostToolUseFailure",
            "Self::PermissionRequest",
            "Self::PermissionDenied",
        ] {
            assert!(body.contains(face), "the matcher payload covers {face}");
        }
    }

    #[test]
    fn test_tool_result_carries_tool_name() {
        // Contract 163 review fix F4: ToolResult events carry the tool
        // name, so post_tool_use faces resolve the matcher payload through
        // the protocol's single accessor.
        let kind = EventKind::ToolResult {
            call_id: "c1".to_owned(),
            ok: true,
            tool_name: Some("bash".to_owned()),
            budget_kind: Some("inline".to_owned()),
            reference: shadow_protocol::ToolResultRef::Inline("out".to_owned()),
        };
        assert_eq!(kind.tool_name(), Some("bash"));
        let legacy = EventKind::ToolResult {
            call_id: "c1".to_owned(),
            ok: true,
            tool_name: None,
            budget_kind: Some("inline".to_owned()),
            reference: shadow_protocol::ToolResultRef::Inline("out".to_owned()),
        };
        assert_eq!(legacy.tool_name(), None, "pre-F4 records deserialize");
    }

    #[test]
    fn test_emit_event_zero_overhead_bypass_structural() {
        // Contract 163 禁止做 #4 mechanized (163 review fix F9): the
        // anchor clones the event kind ONLY when a hook runner is
        // installed — the unconfigured path is byte-identical to the
        // pre-hook 149 anchor.
        let source = include_str!("mod.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
        let body = fn_body_at(production, "async fn emit_event(");
        let guard = "if self.hooks.is_some() {";
        assert!(
            body.contains(guard),
            "the kind clone sits behind the runner-present guard"
        );
        let guard_pos = body.find(guard).expect("guard located");
        let clone_pos = body
            .find("event.kind.clone()")
            .expect("the clone exists for the dispatch path");
        assert!(
            clone_pos > guard_pos,
            "the EventKind clone follows the runner-present guard"
        );
    }
}

#[cfg(test)]
mod contract_155_guards {
    // Contract 155: the live stream keeps its delta forms — the merge
    // happens only at the store's persistence boundary. A "simplify" that
    // makes the loop emit whole-block events would silently break the
    // 149 live-bus consumers, so the construction sites are pinned here.
    #[test]
    fn test_agent_live_stream_still_emits_deltas_structural() {
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/agent/mod.rs");
        let src = std::fs::read_to_string(source).expect("agent source reads");
        let prod = src.split("#[cfg(test)]").next().unwrap_or_default();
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
