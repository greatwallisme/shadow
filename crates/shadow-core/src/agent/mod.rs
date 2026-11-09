//! Agent main loop and control plane (contract 002).
//!
//! The loop is a UI-free state machine: it consumes a provider abstraction and
//! a tool registry, and emits a typed [`Event`] stream. No terminal rendering
//! and no vendor-specific provider code lives here.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::StreamExt;
use shadow_protocol::{Event, EventKind};
use shadow_provider::{
    ChatMessage, ChatRequest, Provider, ProviderCapability, ProviderChunk, ProviderError, Streaming,
};
use thiserror::Error;

use crate::context::{MessageStore, PrefixLedger};
use crate::diagnostics::{CacheDiagnostics, PrefixFingerprint};
use crate::toolkit::{ResultLimits, ToolCallRequest, ToolContext, ToolOrchestrator, ToolRegistry};
mod compaction;
mod events;
mod hooks;
mod planes;
mod title;
mod turn;

pub use self::events::DebugEmitter;
use self::events::EventPlane;
pub(crate) use self::events::EventTap;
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
use self::hooks::{HookPlane, HookVerdict};
use self::planes::{BudgetState, CompactionState, Deps, PrefixState, Reminders, TurnPolicy};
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
    /// Edge wake-up for the flag.
    ///
    /// The flag is LEVEL-triggered (a late waiter still sees a cancel that
    /// arrived early), which is what the protocol wants; but a level cannot
    /// WAKE anyone. Every cancel-aware await therefore used to poll: a 20 ms
    /// `sleep` loop in `wait_cancelled` and a 50 ms interval in
    /// `cancel_poller`. Each such await woke a timer forever, even when
    /// nothing was cancelled — pure idle wake-ups on the single-core CPU
    /// budget, and up to one poll interval of latency on the cancel itself.
    ///
    /// Notify supplies the missing edge: `notify_waiters` on every cancel
    /// wakes the waiters that are parked NOW, and the flag read on entry
    /// covers everyone that arrives later. Together they give a zero-poll
    /// wait with unchanged level semantics.
    notify: Arc<tokio::sync::Notify>,
}

impl CancelFlag {
    /// Requests cancellation; the current turn aborts at the next checkpoint.
    /// Each cancel advances the epoch so a later `reset` can never undo a
    /// cancel the in-flight turn has not observed yet.
    fn cancel(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.cancelled.store(true, Ordering::SeqCst);
        // Wake everyone parked in a cancel-aware await. `notify_waiters`
        // (not `notify_one`) because every waiter observes the same state.
        self.notify.notify_waiters();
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

    /// The raw flag plus its wake-up edge, for a cancel-aware `select!`.
    fn signal(&self) -> CancelSignal {
        CancelSignal {
            cancelled: Arc::clone(&self.cancelled),
            notify: Arc::clone(&self.notify),
        }
    }

    /// A standalone cancel handle sharing this flag and epoch (contract
    /// 189): see [`CancelHandle`].
    fn handle(&self) -> CancelHandle {
        CancelHandle {
            cancelled: Arc::clone(&self.cancelled),
            notify: Arc::clone(&self.notify),
            epoch: Arc::clone(&self.epoch),
        }
    }
}

/// A cancel flag plus its wake-up edge: what a cancel-aware `select!` needs.
///
/// Level semantics are preserved — [`Self::is_cancelled`] answers "was a
/// cancel requested at any point", so a waiter that arrives AFTER the cancel
/// still sees it. The `Notify` only supplies the MISSING half: an already-parked
/// waiter is woken immediately instead of discovering the flag up to one poll
/// interval later.
#[derive(Debug, Clone)]
pub struct CancelSignal {
    cancelled: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
}

impl CancelSignal {
    /// Requests cancellation through this signal.
    ///
    /// Plain store + wake, WITHOUT the epoch advance: this is the driver-facing
    /// signal, and the generation guard exists only to protect [`CancelHandle`]
    /// from a racing `reset`. A driver that needs the guarded protocol uses the
    /// handle (rpc concurrent dispatch); a driver interrupting a turn it owns
    /// uses this.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// A signal over an externally owned flag and its wake-up edge.
    ///
    /// For the slots whose flag is minted elsewhere (`SubagentRuntime`'s
    /// per-delegation stop entry): the runtime owns both halves so it can fire
    /// the edge when it sets the flag, and the waiting face only reads.
    #[must_use]
    pub(crate) fn from_shared(
        cancelled: Arc<AtomicBool>,
        notify: Arc<tokio::sync::Notify>,
    ) -> Self {
        Self { cancelled, notify }
    }

    /// A signal over an externally minted flag, for tests and harnesses that
    /// drive cancellation directly.
    ///
    /// The notify is private to this signal, so [`Self::cancel`] wakes its own
    /// waiters; nothing outside can flip the level without going through the
    /// signal. Production wiring always arrives through
    /// [`AgentLoop::cancel_signal`], where the driver and the waiters share the
    /// loop's own notify.
    #[must_use]
    pub fn from_flag(cancelled: Arc<AtomicBool>) -> Self {
        Self {
            cancelled,
            notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    /// Whether cancellation has been requested (level-triggered).
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Resolves once a cancel is requested — immediately when one already was.
    ///
    /// The double flag read around `notified()` closes the race where the
    /// cancel lands between the first read and the future's registration;
    /// `notify_waiters` takes no permit, so a missed notification is not
    /// latched anywhere and the second read is what covers it.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let notified = self.notify.notified();
        if self.is_cancelled() {
            return;
        }
        notified.await;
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
    notify: Arc<tokio::sync::Notify>,
}

impl CancelHandle {
    /// Requests cancellation; the identical consistency protocol to the
    /// loop's own cancel (epoch advance, then flag), over the shared flag —
    /// a cancel through the handle and one through the loop are
    /// indistinguishable to the in-flight turn.
    pub fn cancel(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Whether cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// The flag plus its wake-up edge, for a cancel-aware `select!`.
    #[must_use]
    pub fn signal(&self) -> CancelSignal {
        CancelSignal {
            cancelled: Arc::clone(&self.cancelled),
            notify: Arc::clone(&self.notify),
        }
    }
}

/// A cancel signal scoped to ONE compaction round.
///
/// The loop's own flag belongs to the SESSION: a turn interrupt flips it, and
/// the subagent runtime polls the same flag so a cancelled turn's children
/// unwind with it (contract 188). A compaction round has no children of its
/// own — the delegations still in flight were spawned by earlier turns and are
/// meant to outlive them — so cancelling a round through the session flag would
/// kill unrelated background work. This token is the round's own reach: a
/// driver hands it to [`AgentLoop::compact_session`] /
/// [`AgentLoop::compact_partial_session`] and flips it on the operator's Esc.
///
/// It carries no epoch: unlike the session flag there is no `reset` racing a
/// cancel (the token dies with its round, and a fresh round gets a fresh one),
/// so the generation guard has nothing to protect here.
#[derive(Debug, Clone, Default)]
pub struct RoundCancel {
    cancelled: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
}

impl RoundCancel {
    /// A fresh, un-cancelled round token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests cancellation of this round.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Whether this round was asked to cancel.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// The flag plus its wake-up edge, for the round's own `select!` (the loop
    /// never stores it).
    fn signal(&self) -> CancelSignal {
        CancelSignal {
            cancelled: Arc::clone(&self.cancelled),
            notify: Arc::clone(&self.notify),
        }
    }
}

/// A one-shot gate: `Arming` while its shot is still available, `Spent`
/// once it has been taken.
///
/// The loop's recovery budgets, one-notice-per-session flags and
/// drain-at-the-boundary accumulators are all this same shape. Expressing
/// them as an `attempted: bool` plus an implicit "is it armed?" convention
/// leaves TWO pieces of memory for one fact — a writer that marks the shot
/// spent while its reader still believes it is available is a state the
/// type cannot refuse. One enum value cannot disagree with itself, so
/// "take the shot" and "was the shot taken" are one memory (opt-core-agent
/// §4.3; `clippy::struct_excessive_bools`'s `expect` went away with it).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum OnceGate {
    /// The one shot is still available.
    #[default]
    Arming,
    /// The shot has been taken.
    Spent,
}

impl OnceGate {
    /// Takes the shot, returning whether it was still available — the
    /// shape every "run this at most once" caller wants, in one step.
    fn take(&mut self) -> bool {
        matches!(std::mem::replace(self, Self::Spent), Self::Arming)
    }

    /// Spends the shot without asking whether it was available (a latch the
    /// producer sets and another face consumes).
    fn spend(&mut self) {
        *self = Self::Spent;
    }

    /// Re-arms the gate: the per-turn reset, or the success path that lets
    /// a future failure re-trip a one-notice latch.
    fn arm(&mut self) {
        *self = Self::Arming;
    }

    /// Whether the shot has been taken.
    fn is_spent(self) -> bool {
        matches!(self, Self::Spent)
    }
}

/// The session-frozen LOCAL calendar day slot (review round fix): one
/// `RwLock<Option<NaiveDate>>` shared by the parent [`AgentLoop`] and the
/// subagent runtime, so the prompt tail and every child prefix freeze the
/// SAME single clock read. Empty until the first reader freezes it; the
/// assembly wires the parent's slot into the runtime
/// (`SubagentRuntime::install_session_date_slot`).
pub type SessionDateSlot = Arc<std::sync::RwLock<Option<chrono::NaiveDate>>>;

/// The recovery plane: the overflow-recovery chain's per-turn budgets and
/// its request-view projection (contract 198).
///
/// The three gates are one-shot by construction — a spent gate cannot be
/// read as armed, so "the chain already ran its compaction" and "the chain
/// may still run one" cannot disagree. `strip_images` is the media arm's
/// projection latch: spending it turns the request-view strip ON for the
/// rest of the turn, and the turn-head `arm_all` turns both off together.
#[derive(Debug, Default)]
struct RecoveryGates {
    /// The full-session-compaction shot: one per turn, shared by the PTL
    /// entry and the media escalation.
    compacted: OnceGate,
    /// The media-strip shot: `RequestTooLarge` sheds the request's image
    /// parts at most once per turn before compaction escalation.
    media_stripped: OnceGate,
    /// The request-view projection the media shot installs: while spent,
    /// `build_request` replaces every image part with a text placeholder.
    /// The message STORE is never rewritten.
    strip_images: OnceGate,
}

impl RecoveryGates {
    /// Re-arms every recovery budget (the turn head, contract 198): both
    /// the shots and the projection they install are per-turn. The strip is
    /// re-applied on demand if the overflow recurs.
    fn arm_all(&mut self) {
        self.compacted.arm();
        self.media_stripped.arm();
        self.strip_images.arm();
    }
}

/// The turn's bounded-injection gates: the counters and latches that make
/// each per-turn injection observable exactly once, plus the round-scoped
/// accumulator the task-reminder boundary drains (contracts 174 / 229).
#[derive(Debug, Default)]
struct InjectionGates {
    /// Successful task-tool actions in the just-finished tool round
    /// (contract 174 revision, 2026-11-08): a touch resets the idle counter
    /// so a list the model is actively updating never earns a reminder.
    /// Drained at the next request head — a per-round read, not state.
    todo_touched: bool,
    /// Provider request rounds since the last successful todo-tool action
    /// (contract 174 revision, 2026-11-08). Session-scoped: it survives the
    /// per-turn re-arm and counts request heads, not user turns.
    rounds_since_todo_touch: u32,
    /// Consecutive stop-block count within the CURRENT turn, bounded by
    /// [`STOP_CONTINUATION_CAP`]; reset at every turn head (contract 229).
    stop_continuation_count: usize,
    /// Parent-facing subagent feedback injections this turn, bounded by
    /// [`STOP_CONTINUATION_CAP`] (contract 229 review fix) — the same
    /// runaway shape as the stop continuation. Reset at every turn head, in
    /// `run_turn` BEFORE the head drain, so a head-face injection counts.
    subagent_feedback_count: usize,
    /// Whether the feedback-cap warning already fired this turn: exactly
    /// one warning, not one per dropped injection.
    subagent_feedback_cap_warned: OnceGate,
}

impl InjectionGates {
    /// Re-arms the per-turn faces (contract 229 review fix): the counters
    /// and the one-warning latch. `rounds_since_todo_touch` deliberately
    /// stays — it is the SESSION-scoped idle counter behind the reminder,
    /// not a per-turn budget.
    fn arm_turn(&mut self) {
        self.stop_continuation_count = 0;
        self.subagent_feedback_count = 0;
        self.subagent_feedback_cap_warned.arm();
    }
}

/// The agent main loop.
#[derive(Debug)]
pub struct AgentLoop {
    /// The injected dependencies (cluster A, B14): provider, registry,
    /// orchestrator, tool context and clock — installed at construction and
    /// reached immutably from every face.
    deps: Deps,
    /// The conversation-and-prefix plane (cluster B, B14): the message store,
    /// the prefix manager, the serialized tool table and the two
    /// session-frozen snapshots. The frozen memos are reached only through
    /// closures that run ONCE, and the store replacement is ONE method — the
    /// two invariants the cache-prefix law rests on.
    prefix: PrefixState,
    /// The meter-and-budget plane (cluster D, B14): the turn / compaction id
    /// counters, the request memo, the cache-usage recorder with its two live
    /// publication handles, this turn's usage report and the output ceiling.
    /// Its `/clear` reset is ONE method because the counters, the memo and
    /// the usage window must restart together.
    budget: BudgetState,
    /// The turn policy plane (cluster G, B14): the whole-turn wall clock, the
    /// reactive overflow-recovery arm with its one-shot gates, the mid-stream
    /// retry ladder and the stop-hook suppression latch. The retry budget is
    /// ONE type here because its halves are only meaningful as
    /// `budget - remaining` — the attempt number the `StreamRetried` event
    /// reports — so a caller cannot re-arm one half and read the other.
    policy: TurnPolicy,
    /// The injection-and-reminder plane (cluster H, B14): the queued
    /// post-dream notices, the lazy instruction tracker, the task-reminder
    /// switch and the turn's bounded-injection gates. The caps live behind
    /// count-and-warn methods here, so "count up to the cap, warn exactly
    /// once" cannot be re-derived wrongly by a new call site.
    reminders: Reminders,
    /// The compaction-and-metering plane (cluster E, B14): the round's
    /// inputs, the head boundary with the priced anchor, the sticky
    /// conversation node, the collapse face, and the auto breaker with its
    /// live `compacting` flag. The derived faces are dropped TOGETHER
    /// ([`CompactionState::finish_store_replacement`]) because a surviving
    /// half re-prices the wrong conversation.
    compaction: CompactionState,
    /// The emission pipeline (B12): the retained failure view, the
    /// producer-side mirror, the open-delta run, the tap, the live bus, the
    /// control-plane queue, the live-forward ledger and the live-only debug
    /// seq — ONE owned field, state private. The ordering invariants that
    /// span them (mirror parity with the retained list, the open-delta run
    /// describing the tail both share, the tap observing before the fold)
    /// therefore cannot be broken by a sibling `impl` block reaching a bare
    /// field: [`EventPlane::emit`] is the only writer,
    /// [`EventPlane::re_baseline`] the only turn reset, and
    /// [`EventPlane::drain_pending`] the only control-plane drain.
    events: EventPlane,
    /// Cancellation plane (contracts 048/153): flag + generation, owned by
    /// the [`CancelFlag`] component — the consistency protocol (epoch-guarded
    /// reset) lives there, and the loop reaches it only through its methods.
    cancel: CancelFlag,
    /// When the most recent assistant message was produced; feeds the
    /// time-based micro-compaction idle check (contract 102). `None` until the
    /// first assistant reply lands.
    last_assistant_at: Option<chrono::DateTime<chrono::Utc>>,
    /// The hook plane (contracts 163 / 184 / 228 / 229): the installed
    /// runner, the hook-side shared state, the pre-face tool-input capture
    /// pool and the two prompt-face hand-off slots — ONE owned field so the
    /// hook face's invariants (the call-id pairing between capture and
    /// replay, the fire-once prompt slots) cannot be violated by a sibling
    /// `impl` block reaching a bare field. Every access goes through
    /// [`HookPlane`]'s methods.
    hook_plane: HookPlane,
    /// Where debug rows go (REQ-SHADOW-DEBUG). `NullSink` until the host
    /// installs the project's sink; never an `Option`, so no emitting site
    /// needs a branch.
    debug_sink: shadow_debug::SinkHandle,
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
        let _unused = context.cancel().set(cancel.signal());
        // The window/output pair comes from the provider's capability table
        // (the compiled-in published spec, config-overridable upstream —
        // shadow-144); core holds no constants of its own. The pair feeds the
        // budget single-source (CC-true reserve, 144 revision 2026-09-26).
        let capability = provider.capability();
        let capability_window = capability.context_window;
        let capability_max_output = capability.max_output_tokens;
        let loop_ = Self {
            // `Arc` (review fix 187-F7 live forwarding): the tool segment's
            // select loop clones the handle out so the running tools hold a
            // future that does NOT borrow `self`, while the loop still
            // emits live-forwarded child events through `emit_event` mid-
            // segment. Cheap — the orchestrator is an immutable registry +
            // limits pair.
            deps: Deps::new(
                provider,
                registry,
                Arc::new(orchestrator),
                context,
                Arc::new(SystemClock),
            ),
            prefix: PrefixState::new(Arc::new(PrefixLedger::new(
                capability_window,
                capability_max_output,
            ))),
            budget: BudgetState::new(),
            policy: TurnPolicy::new(turn::STREAM_RETRY_BUDGET),
            reminders: Reminders::new(),
            compaction: CompactionState::new(),
            events: EventPlane::new(),
            cancel,
            last_assistant_at: None,
            hook_plane: HookPlane::new(),
            debug_sink: Arc::new(shadow_debug::NullSink),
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
        self.policy.install_reactive_recovery();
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
        self.compaction.install_collapse(settings);
        self
    }

    /// The collapse settings this loop stages with, as
    /// `(model override, staging threshold)` — `None` entries ride the
    /// derived defaults. The assembly-level tests read this face to prove
    /// the resolved `[compaction]` settings reached the loop (the CLI
    /// entry-point guards pin the source text instead).
    #[must_use]
    pub fn collapse_settings(&self) -> (Option<&str>, Option<u64>) {
        self.compaction.collapse_settings()
    }

    /// Installs a clock (deterministic tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.deps.set_clock(clock);
        self
    }

    /// Subscribes to the live event bus (contract 149): every event a turn
    /// produces is delivered here while the turn is still running. The
    /// receiver lags past the 256-slot ring it resyncs to the newest event
    /// (`RecvError::Lagged`); a returned `Closed` means the loop was dropped.
    #[must_use]
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Sets an opt-in per-turn timeout (shadow-143): unset by default, the
    /// whole turn is bounded only by the provider's idle wrapper and the
    /// context window.
    #[must_use]
    pub fn with_turn_timeout(mut self, timeout: Duration) -> Self {
        self.policy.set_turn_timeout(timeout);
        self
    }

    /// Overrides the mid-stream retry budget (contract 216) — the
    /// `[provider.<name>] stream_max_retries` config key. The budget
    /// re-arms at every dispatch round; `0` keeps the single attempt with
    /// no re-sends. Production wiring rides the `apply_session_limits`
    /// funnel (run / interactive / serve).
    #[must_use]
    pub fn with_stream_retry_budget(mut self, budget: u32) -> Self {
        self.policy.set_stream_retry_budget(budget);
        self
    }

    /// The configured mid-stream retry budget (contract 216) — the value
    /// [`Self::with_stream_retry_budget`] installed, defaulting to the
    /// loop's built-in constant.
    #[must_use]
    pub fn stream_retry_budget(&self) -> u32 {
        self.policy.stream_retry_budget()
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
        self.budget.set_max_output_tokens(max_output_tokens);
        let context_window = self.prefix.manager().budget().context_window;
        self.rebuild_budget(context_window, self.resolved_max_output_tokens());
        self
    }

    /// Installs the memory recall port on this loop's tool context (contract
    /// 160, 2026-11-03 revision).
    ///
    /// The port rides `ToolContext` because that is the object the subagent
    /// child builder copies field-by-field — so "children never recall" is
    /// structural, not a runtime check. The slot is a `OnceLock`, so the
    /// attach works after the loop was built (the recaller needs the agent to
    /// collect its session facts) even though the context `Arc` is shared by
    /// then. Install-only: a second attach is refused (`false`), and there is
    /// deliberately no detach — the port's lifetime IS the session's.
    #[must_use]
    pub fn set_recall_source(&self, source: Arc<dyn crate::memory::RecallSource>) -> bool {
        self.deps.context().set_recall(source)
    }

    /// Marks every request this loop builds as one-shot (contract 160,
    /// 2026-11-03 revision): the Anthropic adapter places no message-level
    /// cache marker, so the request pays the uncached read price instead of
    /// the 1.25x write premium. The static-core and tool breakpoints are
    /// shared-prefix sections and stay as the provider plans them.
    ///
    /// For internal children whose prompt no later request shares — the
    /// recall selector is the first. Its prefix diverges from the parent's at
    /// byte 0 (different system prompt, no tool table), so a cache entry it
    /// wrote could never be read; skipping the write turns a 1.25x premium
    /// into a plain uncached read. Builder-time, like the other
    /// request-shaping setters.
    #[must_use]
    pub fn with_skip_cache_write(mut self) -> Self {
        self.deps.set_skip_cache_write();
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
        self.prefix.set_manager(Arc::new(PrefixLedger::new(
            context_window,
            max_output_tokens,
        )));
        if let Some(compactor) = self.compaction.take_compactor() {
            self.compaction.set_compactor(Some(Arc::new(
                compactor.resized_for_window(context_window, max_output_tokens),
            )));
        }
        self.publish_ctx_snapshot();
    }

    /// The resolved context window backing this session's budget.
    #[must_use]
    pub fn context_window(&self) -> u64 {
        self.prefix.manager().budget().context_window
    }

    /// The resolved output ceiling backing this session's budget: the config
    /// override ?? the capability table value (shadow-144). The partial-
    /// compact face builds its compactor from the resolved pair so every
    /// budget consumer shares one shape (144 revision 2026-09-26).
    #[must_use]
    pub fn resolved_max_output_tokens(&self) -> u64 {
        self.budget
            .max_output_tokens()
            .unwrap_or_else(|| self.deps.provider().capability().max_output_tokens)
    }

    /// The opt-in whole-turn timeout (`None` when unbounded — shadow-143).
    #[must_use]
    pub fn turn_timeout(&self) -> Option<Duration> {
        self.policy.turn_timeout()
    }

    /// Arms the tools whose successful call terminates this loop's tool-round
    /// loop (2026-10-20). The delegation path passes the reporting tool here
    /// so a child's deliverable has a checkable terminal state; the default
    /// empty list keeps a bare loop's shadow-143 semantics (no ceiling).
    #[must_use]
    pub fn with_round_terminating_tools(mut self, tools: Vec<String>) -> Self {
        self.budget.set_round_terminating_tools(tools);
        self
    }

    /// Installs the emission tap (see [`EventPlane`]'s `tap` field).
    #[must_use]
    pub(crate) fn with_event_tap(mut self, tap: EventTap) -> Self {
        self.events.install_tap(tap);
        self
    }

    /// Whether a tool call ends the round loop (see
    /// [`Self::with_round_terminating_tools`]).
    #[must_use]
    pub fn terminates_round(&self, tool_name: &str) -> bool {
        self.budget.terminates_round(tool_name)
    }

    /// The session output ceiling override feeding every outgoing request
    /// (`None` keeps `max_tokens` off the DeepSeek/OpenAI wire —
    /// shadow-144); embedders and tests inspect the applied limits.
    #[must_use]
    pub fn max_output_tokens(&self) -> Option<u64> {
        self.budget.max_output_tokens()
    }

    /// Installs a prefix-stability manager (contract 039). Tests wire a shared
    /// manager so the loop's wire prefix and fingerprint are observable.
    #[must_use]
    pub fn with_context_manager(mut self, manager: Arc<PrefixLedger>) -> Self {
        self.prefix.set_manager(manager);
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
        self.reminders.install_lazy(tracker);
        self
    }

    /// `set`-form of [`Self::with_lazy_instructions`] for the shared
    /// assembly point, which owns the loop as `&mut` (the same shape as
    /// `set_compaction_inputs`).
    pub fn enable_lazy_instructions(
        &mut self,
        tracker: Arc<std::sync::Mutex<shadow_instructions::LazyTracker>>,
    ) {
        self.reminders.install_lazy(tracker);
    }

    /// The number of paths currently held in the lazy-injection dedup set
    /// (contract 172 observability): `None` when no tracker is armed (an
    /// untrusted project arms none). The assembly-order guard pins the
    /// resume seed against this — the seed must land AFTER the assembly
    /// armed the tracker (contract 205 review F1).
    #[must_use]
    pub fn lazy_injected_count(&self) -> Option<usize> {
        let tracker = self.reminders.lazy()?;
        Some(shadow_protocol::lock::lock(tracker).injected_len())
    }

    /// The prefix-stability manager this loop builds requests through.
    #[must_use]
    pub fn context_manager(&self) -> &PrefixLedger {
        self.prefix.manager()
    }

    /// The tool registry this session runs with (contract 158): the shared
    /// assembly composes the system prompt's tool listing from the same
    /// registry the wire's tool table serializes, so the prompt and the
    /// table cannot drift.
    #[must_use]
    pub fn registry(&self) -> &Arc<ToolRegistry> {
        self.deps.registry()
    }

    /// The session's tool context (contract 158): the shared assembly reads
    /// the frozen working directory for the prompt's environment tail from
    /// the same context the tools execute against.
    #[must_use]
    pub fn tool_context(&self) -> &Arc<ToolContext> {
        self.deps.context()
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
        self.prefix.frozen_environment(|| {
            let mut context = crate::prompt::collect_context(&self.deps.context().cwd().get());
            // The date stamp lives INSIDE the insertion closure (review
            // round fix): the collect_context clock read is overwritten once
            // at insert and never again — the memo keeps write-once
            // semantics for every field instead of a per-call date rewrite.
            context.date = date;
            context
        })
    }

    /// The session-frozen LOCAL calendar day (review fix PR-3): read once
    /// and memoized — the prompt tail composes from this frozen value, and
    /// the Minimal profile (contract 206, no environment collection) reads
    /// it directly instead of paying the snapshot's discovery probes.
    #[must_use]
    pub fn frozen_session_date(&self) -> chrono::NaiveDate {
        self.prefix.frozen_date(crate::prompt::assembly_local_date)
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
        let old = self.deps.context().cwd().get();
        self.deps.context().cwd().set(dir.clone());
        // `collect_context` probes the platform tools with a blocking
        // `thread::sleep` poll (up to ~2s per probed binary, two families), and
        // this is an async fn: running it inline parks a tokio worker for
        // seconds, stalling every other task on that worker. The blocking pool
        // is the right home for it.
        let collect_dir = dir.clone();
        let mut context =
            tokio::task::spawn_blocking(move || crate::prompt::collect_context(&collect_dir))
                .await
                .map_err(|error| format!("context collection failed: {error}"))?;
        context.date = self.frozen_session_date();
        self.prefix.recollect_environment(context);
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
        let dirs = self.deps.context().additional_dirs().insert(dir.clone());
        let hook_context = shadow_hooks::HookContext {
            payload: shadow_hooks::EventPayload::DirAdded {
                dir,
                all: dirs
                    .iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
            },
            ..self.hook_identity_context(self.deps.context().cwd().get())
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
        self.prefix.date_slot()
    }

    /// Freezes the session system prompt (contract 005). The CLI wires trusted
    /// project instructions here (contract 042); a second call is a no-op once
    /// the prompt is latched.
    pub fn set_system_prompt(&self, prompt: String) {
        self.prefix.manager().set_system_prompt(prompt);
    }

    /// Enables or disables the request-head task reminder (contract 174
    /// revision, 2026-11-08): the CLI assembly reads `todo.reminder_enabled`
    /// once and installs it here. Default on.
    pub fn set_task_reminder_enabled(&mut self, enabled: bool) {
        self.reminders.set_task_reminder_enabled(enabled);
    }

    /// The live session id snapshot (contract 174 revision): the current
    /// value of the shared identity cell, read by the task reminder
    /// boundary and the snapshot emitter at call time — fork sites re-point
    /// the cell mid-session. Delegates to the context's single read face
    /// (the poison semantics live in one place).
    fn session_id_snapshot(&self) -> Option<String> {
        self.deps.context().session_id_snapshot()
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
        Ok(self.prefix.manager().latch(key, value))
    }

    /// The latched value for `key`, if any.
    #[must_use]
    pub fn latched(&self, key: &str) -> Option<String> {
        self.prefix.manager().latched(key)
    }

    /// Requests cancellation; the current turn aborts at the next checkpoint.
    /// Each cancel advances the epoch so a later `reset` can never undo a
    /// cancel the in-flight turn has not observed yet.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// The session's cancel signal, so a driver can interrupt an in-flight
    /// [`Self::run_turn`] without borrowing the loop (contract 048): the rpc
    /// loop stores a `cancel` line while the run future is pinned and fires
    /// this signal, and the turn aborts at its next checkpoint.
    ///
    /// Returns the signal rather than the bare flag so firing it also wakes
    /// every parked cancel-aware await. A bare `AtomicBool` is still readable
    /// evidence of cancellation, but it cannot wake anyone — writing it
    /// directly was how the old pollers came to exist.
    #[must_use]
    pub fn cancel_signal(&self) -> CancelSignal {
        self.cancel.signal()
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
        self.reminders.queue_memory_notice(notice);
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
        self.prefix.messages_mut().push(ChatMessage::text(
            "user",
            format!("[system instruction] {instruction}"),
        ));
        self.publish_ctx_snapshot();
        self.events.queue_pending(Event {
            seq: 0,
            ts: self.deps.now(),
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
        self.prefix.conversation()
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
        self.prefix.replace_store(std::iter::empty::<ChatMessage>());
        // The cleared conversation drops every derived surface with it
        // (contract 200 single finalization; 178 anchor rule) — the reset
        // arm of the shared tail: staged spans, request memo, head boundary
        // and priced anchor all die with the replaced store.
        self.finish_store_replacement(None, true);
        // Contract 204: the LSP diagnostics state (pending pushes, the
        // delivered dedup set and the document-open records) clears with
        // the conversation, so post-clear edits inject afresh.
        if let Some(source) = self.deps.context().lsp_diagnostics() {
            source.reset_diagnostics();
        }
        self.end_session_compact(true);
        self.budget.reset_session();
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
        self.prefix.manager().rebuild_system_prompt(prompt);
        self.prefix.drop_schema_memo();
    }

    /// The conversation store; read for resume and immutability checks.
    #[must_use]
    pub fn message_store(&self) -> &MessageStore {
        self.prefix.messages()
    }

    /// A shared handle to the live ctx-usage snapshot (contract 176): clone
    /// it before pinning the turn future; the clone keeps observing every
    /// publication the loop makes mid-turn. The estimate comes from
    /// `estimate_tokens_messages` (the single source) at each publication.
    #[must_use]
    pub fn ctx_snapshot(&self) -> CtxSnapshot {
        self.budget.ctx_snapshot()
    }

    /// A shared handle to the live steady-state hit-rate snapshot (2026-09-10
    /// revision of contract 176): tenths-of-a-percent rate published after
    /// every provider usage record. The ticker reads this mid-turn — the
    /// pinned `run_turn` future makes a direct `cache_diagnostics()` borrow
    /// impossible while the turn runs, so the atomics are the only channel.
    #[must_use]
    pub fn hit_rate_snapshot(&self) -> HitRateSnapshot {
        self.budget.hit_rate_snapshot()
    }

    /// The live compaction-round handle (contract 027 revision 2026-09-29b):
    /// the same read-shape as the ctx/hit snapshots — the turn ticker holds
    /// this `Arc` across the pinned run future and lights the TUI's
    /// `compacting` word from the atomic while an AUTO threshold round's
    /// summary request is in flight.
    #[must_use]
    pub fn compaction_active_handle(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self.compaction.active_handle()
    }

    /// The skills this session has activated, plus the ones still available
    /// (contract 234 record, read-only). The `/status` panel's skill section
    /// is the caller: activation is observation-only, so this reports rather
    /// than decides anything.
    #[must_use]
    pub fn skill_activation_summary(&self) -> crate::toolkit::SkillActivationSummary {
        crate::toolkit::SkillActivationSummary::read(self.deps.context().skill_activations().get())
    }

    /// The per-session cache usage recorder, fed from every provider usage
    /// chunk this loop observes (contract 020). Callers read the steady-state
    /// hit rate and break attribution from here.
    #[must_use]
    pub fn cache_diagnostics(&self) -> &CacheDiagnostics {
        self.budget.cache_diagnostics()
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
        self.budget.set_cache_diagnostics(restored);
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
        self.deps.provider().model()
    }

    /// The provider handle (contract 192): one clone point for host-side
    /// one-shot requests (the auto-title generator) — the SAME `Arc` the
    /// loop streams on, never a second provider instance.
    #[must_use]
    pub fn provider_handle(&self) -> Arc<dyn Provider> {
        Arc::clone(self.deps.provider())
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
        self.deps.provider().set_effort(effort);
        self.prefix
            .manager()
            .latch_override("effort", effort.as_str());
        // The Bash-child export face (REQ-SHADOW-042-CORE): the same write
        // mirrors into the shared context cell, so the very next command
        // sees the flipped level. Three faces, ONE write function — the
        // faces cannot drift because they cannot be written apart.
        self.deps
            .context()
            .set_effort_level(Some(effort.as_str().to_owned()));
    }

    /// The turn id the next `run_turn` will produce.
    #[must_use]
    pub fn next_turn_id(&self) -> String {
        self.budget.next_turn_id()
    }

    /// The debug emission handle: every core surface reports through it, and
    /// the host decides where rows land by installing a sink. The default
    /// (`NullSink`) is inert, so an unarmed session pays one virtual call per
    /// site and never formats a message.
    #[must_use]
    pub fn debug_emitter(&self) -> DebugEmitter {
        DebugEmitter::new(std::sync::Arc::clone(&self.debug_sink))
    }

    /// Installs the host's debug sink (one call at assembly). Replaces the
    /// default `NullSink`; the handle stays cloneable.
    #[must_use]
    pub fn with_debug_sink(mut self, sink: shadow_debug::SinkHandle) -> Self {
        self.debug_sink = sink;
        self
    }

    /// The installed debug sink (the tool context shares it).
    #[must_use]
    pub fn debug_sink(&self) -> shadow_debug::SinkHandle {
        std::sync::Arc::clone(&self.debug_sink)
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
        self.budget.last_turn_id()
    }

    /// Seeds the per-turn counter (used when resuming a session so the new
    /// turn keeps a turn id that does not collide with the stored ones).
    pub fn set_turn_counter(&mut self, counter: usize) {
        self.budget.set_turn_counter(counter);
    }

    /// Seeds the compaction counter on resume (contract 117): the resume
    /// assembly seeds it next to [`Self::set_turn_counter`] from
    /// [`crate::compaction::last_compact_index`], so a continued session
    /// never reuses a `compact-N` turn id a previous run already recorded
    /// (the `compact-*` id family lifecycle = create + resume seeding).
    pub fn set_compact_counter(&mut self, counter: usize) {
        self.budget.set_compact_counter(counter);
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
        shadow_provider::debug::report(&self.debug_sink, |level| {
            shadow_provider::debug::request_report(&request, level)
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

    /// The temp-dir family every test fixture in this crate uses.
    pub(crate) const TEMP_FAMILY: &str = "shadow-agent-tests";

    /// Removes `family` temp dirs left by runs whose owning process is gone.
    ///
    /// The `Drop` guard below cannot run when the test binary is `SIGKILL`ed
    /// (SIGPIPE from a closed pipe, an OOM kill, a harness timeout), and the
    /// debris then accumulates across runs — measured 2026-11-02 on the pty
    /// family (16 stale roots from one interrupted workspace run). Reaping at
    /// CREATION is the one point every run reaches.
    ///
    /// Ownership is encoded as `{family}-p<pid>`; only that shape under that
    /// family is considered, and a live pid is never touched (a concurrently
    /// running test binary owns its own dirs under its own pid). A recycled
    /// pid only makes the reaper more conservative.
    pub(crate) fn reap_stale_temp_dirs(family: &str) -> usize {
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
            return 0;
        };
        let marker = format!("{family}-p");
        let mut removed = 0;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(rest) = name.strip_prefix(&marker) else {
                continue;
            };
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let Ok(pid) = digits.parse::<libc::pid_t>() else {
                continue;
            };
            // A segment boundary keeps `-p12abc` from reading as pid 12.
            if !matches!(rest[digits.len()..].chars().next(), None | Some('-')) {
                continue;
            }
            // SAFETY: signal 0 is a no-op existence/permission probe.
            let alive = unsafe { libc::kill(pid, 0) } == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
            if alive {
                continue;
            }
            if std::fs::remove_dir_all(entry.path()).is_ok() {
                removed += 1;
            }
        }
        removed
    }

    impl TempDirGuard {
        /// Creates a unique temporary directory.
        #[must_use]
        pub(crate) fn new() -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            reap_stale_temp_dirs(TEMP_FAMILY);
            let path =
                std::env::temp_dir().join(format!("{TEMP_FAMILY}-p{}-{n}", std::process::id()));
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
