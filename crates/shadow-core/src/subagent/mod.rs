//! Nested subagent runtime (contract 026).
//!
//! The `task` tool spawns a child loop with its own context from a registered
//! agent definition. The child runs with a restricted permission view, its
//! final text is capped before re-entering the parent conversation, and the
//! lifecycle surfaces `subagent_start` / `subagent_stop` events. `task` calls
//! in one batch run concurrently (contract 188), each spawn is one of at most
//! `subagent_concurrency` child loops at a time, and a child inside the depth
//! ceiling delegates further through the same runtime (real nesting, review
//! fix 188-F5 / 187-F4); `run` remains the single spawn entry.
//!
//! Live forwarding (contract 187, review fix 187-F7 / 188-F6): every spawn's
//! records are ALSO pushed into the runtime's live channel as they are
//! produced, so the parent loop can forward them mid-segment. The channel is
//! re-armed per tool segment (`take_live_receiver`); with no live receiver
//! taken, pushes fail silently and the batch drain stays the only face — the
//! pre-187 shape.

use std::sync::Arc;
use tokio::io::AsyncReadExt as _;

use shadow_protocol::event::EventOrigin;
use shadow_protocol::{Event, EventKind};
use shadow_provider::Provider;
use thiserror::Error;

use crate::agent::next_seq;
use crate::agent::{AgentLoop, Clock, LoopError, SystemClock};
use crate::compaction::fit_tokens;
use crate::toolkit::{PermissionGate, SubagentRunner, Tool, ToolContext, ToolError, ToolRegistry};

/// Payload budget for a subagent's parent-visible event payloads
/// (contract 026, re-scoped by 208): 1000 tokens over the TOOL-payload
/// class — tool results, call arguments, error messages. The report text
/// is metered separately by [`SUBAGENT_TEXT_TOKEN_CAP`] so a large read
/// can no longer wipe the child's final answer.
pub const RESULT_TOKEN_CAP: usize = 1000;
/// Tokens reserved for the wrapper text, subtracted from
/// [`RESULT_TOKEN_CAP`] and [`SUBAGENT_TEXT_TOKEN_CAP`] before truncating
/// the payload.
pub const WRAPPER_RESERVE_TOKENS: usize = 100;
/// Text budget for a subagent's parent-visible report (contract 208):
/// 8000 tokens, an order of magnitude above the payload budget because
/// the report IS the delegation's product — the observed real-world
/// delegation wrote a 7270 completion-token report that the old unified
/// 900-token budget wiped down to its 21-character opening line. CC
/// parity: the parent receives the agent's final message, not a
/// transcript-share cap.
pub const SUBAGENT_TEXT_TOKEN_CAP: usize = 8000;
/// The marker appended to the LAST text event when the text budget
/// exhausts mid-report (contract 208). It rides the capped event stream,
/// so the derived final text carries the same bytes — the event face and
/// the injection face cannot drift (contract 105's no-drift clause holds
/// under the new accounting). At most ONE marker per delegation (contract
/// 209): the first truncation point marks the cut, and later text the
/// budget drops stays unmarked — a second marker would read as a second,
/// separate cut in the parent's transcript.
const TEXT_TRUNCATION_MARKER: &str = "\n[subagent report truncated]";
/// Errors surfaced by the subagent runtime.
#[derive(Debug, Error)]
pub enum SubagentError {
    /// No agent definition is registered under the requested name.
    #[error("no agent definition named `{0}`")]
    UnknownAgent(String),
    /// The child loop failed; the message carries the loop error.
    #[error("subagent failed: {0}")]
    Failed(String),
    /// The parent turn was interrupted while this spawn was queued or
    /// running. Records produced before the flip keep flowing to the sink
    /// (contract 187/188 harvest guarantee) — this variant carries NO
    /// payload so the record set plus the failure stay separable at the
    /// call site.
    #[error("cancelled")]
    Cancelled,
    /// One delegation was stopped by id — the operator's `x` in the live
    /// view or the main agent's `TaskStop` tool (2026-10-20). Unlike
    /// [`Self::Cancelled`], the PARENT turn keeps running: only this spawn
    /// resolved to a terminal stop, and its records still travel through
    /// the harvest path.
    #[error("stopped")]
    Stopped,
    /// A regular failure whose produced record set must still reach the
    /// session sink: the `records` travel WITH the error so the `task`-tool
    /// adapter can flush them before mapping the failure to the parent's
    /// tool result. The record-harvest contract (187/188) requires the
    /// lifecycle records of a failed delegation to land even when the
    /// delegation itself failed.
    #[error("{error}")]
    FailedWithRecords { records: Vec<Event>, error: String },
}

/// The definition a subagent spawns from: everything the runtime needs to run
/// a child with restricted permissions, without depending on the layered
/// loader (contract 018 owns discovery; this is the runtime view of it).
/// Adding a spawn-path field extends [`fingerprint_spec`] in this file —
/// the reload diff hashes through it (contract 228).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubagentSpec {
    /// The agent name the parent requested.
    pub name: String,
    /// What this agent is for (contract 164: carried from a custom agent
    /// definition's `description`; the built-in default spec leaves it
    /// empty). Observability metadata — the `task` tool's wire definition
    /// is unchanged.
    pub description: String,
    /// Tools the child may call; empty means the parent's registry unchanged.
    pub allowed_tools: Vec<String>,
    /// Tools the child may never call (applied after `allowed_tools`).
    pub disallowed_tools: Vec<String>,
    /// `allow` / `ask` / `never`; `never` denies every gated operation.
    pub permission_mode: String,
    /// MCP servers the child may reach (filtered from the parent context).
    pub required_mcp_servers: Vec<String>,
    /// Optional turn cap for the child.
    pub max_turns: Option<u32>,
    /// The agent definition's identity layer (contract 018, agents audit
    /// AG-1): the `initialPrompt` key when present, else the definition's
    /// markdown body — the body IS the system prompt. `None` spawns a child
    /// whose system prompt face is empty beyond the baseline composition.
    /// Review fix 187-F11: this rides the fingerprint material, so a changed
    /// definition body composes a changed prefix.
    pub system_prompt: Option<String>,
}

/// The `task` tool's registry name (review fix 187-F22): the single source
/// for every face that must agree on the delegation entry point — the
/// depth-filtered registry, the fingerprint material and the task tool's
/// own error face. A tool rename is a one-constant change, never a silent
/// cross-layer drift.
pub const TASK_TOOL_NAME: &str = "task";

/// The nesting-depth ceiling (contract 187 depth guard): the parent loop
/// spawns at depth 1. The 2026-09-25 default is 1 — grandchildren retired to
/// DEFAULT-UNREACHABLE (review AG-2: the relay's grandchild handling was the
/// misattribution surface, and single-level delegation covers the existing
/// consumers) — while the machinery and the `[agents] max_depth` config key
/// stay resurrectable. A child whose next spawn would exceed the
/// ceiling gets `task` filtered OUT of its registry (structural, never an
/// error path: the model simply cannot recurse further, the same shape CC's
/// tool-list filtering takes). Single source: derived from the config
/// crate's documented default (review fix 188-F7 — the former twin
/// literal here could drift from `resolve_agent_settings`'s documented
/// default with no guard, the exec-timeout drift class the 2026-09-01
/// review fixed once already).
pub const DEFAULT_MAX_DEPTH: u32 = shadow_config::DEFAULT_MAX_DEPTH;

/// The default subagent-layer concurrency gate (contract 188): at most 4
/// child loops run at once; the 5th concurrent spawn waits on the semaphore
/// instead of failing. Aligned with pi's `MAX_CONCURRENCY = 4` and the
/// contract-186 MCP handshake limiter's tier. Independent from the
/// orchestrator's tool-layer `PARALLEL_LIMIT = 8`: 8 bounds concurrent tool
/// executions per batch, 4 bounds concurrent child LOOPS (a task call holds
/// one tool-layer slot while its semaphore slot bounds the loop itself).
/// Single source: derived from the config crate's documented default, the
/// same shape [`crate::toolkit::DEFAULT_EXEC_TIMEOUT`] rides.
pub const DEFAULT_SUBAGENT_CONCURRENCY: usize = shadow_config::DEFAULT_SUBAGENT_CONCURRENCY;

/// How long an interrupted delegation may run after the cancel flip so its
/// child loop can harvest the current turn's records (contract 187 revision,
/// 2026-10-19). The loop races the same flag per chunk, so this normally
/// returns in milliseconds; the bound exists so a wedged provider cannot
/// delay the operator's interrupt. On expiry the record set is whatever the
/// turn had already produced — never a hang.
pub const CANCEL_HARVEST_GRACE: std::time::Duration = std::time::Duration::from_millis(500);

/// How many consecutive turns a detached-child COMPLETION may drive without
/// an operator submission (C2, the second-round audit's loop-guard item).
///
/// The interactive host has bounded this chain since REQ-SHADOW-041
/// (`REWAKE_CHAIN_CAP` in `shadow-cli`): three chained turns, then the body is
/// withheld and the completion degrades to its event. The headless hosts
/// (run / rpc / serve) drive the SAME loop through
/// [`deliver_delegation_completions`] and had no bound, so a model that
/// re-dispatches a detached child on each follow-up turn self-sustains an
/// unattended chain. Same number as the interactive face on purpose: the two
/// hosts bound one phenomenon, and a divergence would be a silent behavior
/// split between the TUI and the headless modes.
pub const MAX_UNATTENDED_COMPLETION_CHAIN: u32 = 3;

/// The admission budget is derived from the parent tool context's per-call
/// timeout by shaving this grace off (review fix 188-F2, contract 208
/// revision): the grace bounds ONLY the concurrent-gate wait — a queue wait
/// longer than the exec timeout is gate saturation and fails fast with a
/// recorded stop. The RUN itself is bounded solely by the boundary's opt-in
/// whole-run clock (default unbounded), never by this knob. One second:
/// large enough that short queues are unaffected, small enough not to
/// matter against a 120 s default.
const QUEUE_ADMISSION_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// The minimal positive queue budget for a context timeout strictly below
/// the admission grace (contract 209; a timeout EXACTLY at the grace yields
/// a zero-length wait — review N-3 wording, batch 4b): the `checked_sub`
/// underflow used to
/// yield `None`, which armed NO timeout at all — a context that carried a
/// tight timeout got an unbounded queue wait, the exact inversion of the
/// fail-fast shape. One millisecond: one poll tick, then the regular
/// recorded queue-expiry failure.
const MIN_QUEUE_BUDGET: std::time::Duration = std::time::Duration::from_millis(1);

/// The live channel's capacity (review fix 187-F7 / 188-F6): sized to hold a
/// worst-case burst of a whole segment's spawn records without blocking a
/// producer. `try_send` failure is deliberately non-fatal — the batch drain
/// (the vec sink) remains the single authoritative source — so even a full
/// channel only degrades liveness, never correctness.
const LIVE_CHANNEL_CAPACITY: usize = 1024;

/// Upper bound on retained `task`-call transcript pointers (2026-11-26
/// review). The map only needs to hold a rejection's own dispatch long
/// enough for the `task` tool to read it back, but entries are never
/// removed — a long process would retain one path per delegation forever.
/// The bound keeps memory flat; the oldest keys go first (a rejection reads
/// its pointer immediately after its spawn returns, so an entry evicted
/// before the read is a delegation that would have to be many thousands of
/// spawns old in one process).
const MAX_TRANSCRIPT_POINTERS: usize = 4096;

/// How often a streaming child's closed blocks land in its run log (the
/// interactive flusher's window).
const RUN_LOG_WINDOW: std::time::Duration = std::time::Duration::from_millis(500);

impl SubagentSpec {
    /// A permissive default spec under `name`.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            allowed_tools: Vec::new(),
            disallowed_tools: Vec::new(),
            permission_mode: "ask".to_owned(),
            required_mcp_servers: Vec::new(),
            max_turns: None,
            system_prompt: None,
        }
    }
}

/// A permission gate wrapping the parent's view with a subagent's restriction.
///
/// `never` denies every evaluation; `allow` and `ask` defer to the parent gate
/// (the child never exceeds the parent's permissions, contract 026).
#[derive(Debug)]
pub struct RestrictedGate {
    parent: Option<Arc<dyn PermissionGate>>,
    mode: String,
}

impl RestrictedGate {
    /// Wraps `parent` with the subagent's `permission_mode`.
    #[must_use]
    pub fn new(parent: Option<Arc<dyn PermissionGate>>, mode: &str) -> Self {
        Self {
            parent,
            mode: mode.to_owned(),
        }
    }
}

impl PermissionGate for RestrictedGate {
    fn evaluate(&self, command: &str) -> shadow_execpolicy::PermissionVerdict {
        if self.mode == "never" {
            return shadow_execpolicy::PermissionVerdict {
                decision: shadow_execpolicy::Decision::Deny,
                kind: shadow_execpolicy::PermissionKind::Command,
            };
        }
        match &self.parent {
            Some(gate) => gate.evaluate(command),
            None => shadow_execpolicy::PermissionVerdict {
                decision: shadow_execpolicy::Decision::Deny,
                kind: shadow_execpolicy::PermissionKind::Command,
            },
        }
    }
}

/// The parent session's boundary parameters inherited by every child loop
/// (shadow-148): resolved window, output ceiling, the opt-in whole-turn
/// timeout and the mid-stream retry budget travel as ONE set through ONE
/// construction path. With the iteration cap deleted (shadow-143), a child
/// missing any of them would be an unbounded loop with no compactor —
/// exactly the vacuum the cap used to paper over.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChildBoundary {
    /// Resolved session window (`None` keeps the capability default).
    pub context_window: Option<u64>,
    /// Output ceiling override riding every child request.
    pub max_output_tokens: Option<u64>,
    /// Opt-in whole-turn wall clock.
    pub turn_timeout: Option<std::time::Duration>,
    /// The mid-stream retry budget (contract 216) —
    /// `provider.<active>.stream_max_retries` as the session resolved it.
    /// `None` (a bare builder) keeps the loop's built-in
    /// [`turn::STREAM_RETRY_BUDGET`]; a wired assembly always carries the
    /// resolved value, so a child heals a stalled stream on the operator's
    /// budget instead of the hard-coded default.
    pub stream_max_retries: Option<u32>,
}

/// The identity a spawn's opening records carry.
#[derive(Debug, Clone, Copy)]
struct Opening<'a> {
    /// The runtime-minted child id.
    subagent_id: &'a str,
    /// The agent definition name.
    agent_name: &'a str,
    /// The nesting depth.
    depth: u32,
    /// The composed-prefix fingerprint.
    fingerprint: u64,
}

impl<'a> Opening<'a> {
    fn new(subagent_id: &'a str, agent_name: &'a str, depth: u32, fingerprint: u64) -> Self {
        Self {
            subagent_id,
            agent_name,
            depth,
            fingerprint,
        }
    }
}

/// One spawn request, bundled so the admitted phase takes a reference-holding
/// record instead of a widening parameter list (each field is a facet of the
/// SAME delegation).
#[derive(Debug, Clone, Copy)]
struct SpawnRequest<'a> {
    /// The agent definition to run.
    spec: &'a SubagentSpec,
    /// The task text the child receives.
    prompt: &'a str,
    /// The nesting depth this spawn runs at (contract 187).
    depth: u32,
    /// The dispatching `task` call id (wire v20 origin record).
    parent_call_id: Option<&'a str>,
    /// A schema-carrying delegation: round-terminating tools are refused at
    /// the execution layer (see [`SubagentRuntime::child_registry_at_depth_for_answer`]).
    answer_as_text: bool,
}

/// Runs nested subagent turns for the `task` tool (contract 026).
#[derive(Debug)]
pub struct SubagentRuntime {
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    context: Arc<ToolContext>,
    clock: Arc<dyn Clock>,
    /// The spawnable catalogue (contract 228: lock-wrapped so the reload
    /// face swaps definitions mid-session — an in-flight child holds the
    /// spec copy it spawned with, untouched; the swap only affects the
    /// next spawn).
    specs: Arc<std::sync::RwLock<Vec<SubagentSpec>>>,
    boundary: ChildBoundary,
    /// The nesting-depth ceiling (contract 187): `DEFAULT_MAX_DEPTH` unless
    /// overridden.
    max_depth: u32,
    /// The subagent-layer concurrency gate (contract 188): `Arc<Semaphore>`
    /// materialized at construction from the default permit count
    /// (review fix 188-F18 — the former `OnceLock` + permit-count pair
    /// deferred materialization to the first spawn, making a late
    /// `with_subagent_concurrency` call a silent no-op with no error or
    /// warning). `Semaphore::new` is a synchronous function, so the builder
    /// needs no async: `with_subagent_concurrency` simply REPLACES the
    /// semaphore, so the last builder call before the runtime enters
    /// service wins — ordinary builder semantics, no hidden ordering rule.
    gate: Arc<tokio::sync::Semaphore>,
    /// The child prefix's date slot (review fix PR-3/D3, review round
    /// hardening): the `Today's date` row reads the slot SHARED with the
    /// parent `AgentLoop` — one clock read per session feeds both the
    /// parent tail and every child prefix, so a runtime wired before the
    /// parent ever composed cannot freeze a different day across local
    /// midnight. The assembly attaches the parent's slot via
    /// [`Self::install_session_date_slot`]; an unwired runtime (headless
    /// embedders, bare tests) freezes its own slot lazily at the first
    /// spawn. `with_session_date` pre-fills this runtime's own slot for
    /// deterministic tests.
    session_date_slot: std::sync::OnceLock<crate::agent::SessionDateSlot>,
    /// The parent turn's cancel flag (contract 188 cancel propagation),
    /// shared with the owning `AgentLoop` through the same slot the tool
    /// layer reads (contract 153). `None` in headless tests — those runs
    /// are then simply never interruptible, exactly like an un-gated
    /// approval park.
    cancel_flag: std::sync::OnceLock<crate::agent::CancelSignal>,
    /// The session's per-agent-name prefix fingerprints (contract 187):
    /// `agent_name -> fingerprint`. A second spawn of the same name whose
    /// composed prefix hash differs from the recorded one emits the
    /// `subagent_cache_guard` warning — the child's first round will miss
    /// where earlier same-name spawns hit.
    fingerprints: std::sync::Mutex<std::collections::BTreeMap<String, u64>>,
    /// The run-log path of each finished BLOCKING spawn, keyed by the `task`
    /// call id that dispatched it (2026-11-15). The `task` tool reads it back
    /// when it REJECTS a successful answer (a `schema` mismatch): the work
    /// exists on disk, so the caller must be able to name it rather than
    /// conclude the delegation produced nothing.
    transcripts: std::sync::Mutex<std::collections::HashMap<String, std::path::PathBuf>>,
    /// The runtime's own handle as seen by its wrapper (review fix 188-F5 /
    /// 187-F4, real nesting): installed by [`TaskRunner::at_depth`] — the
    /// single wrapper funnel — so [`Self::child_runner_for`] can hand every
    /// child a live same-runtime runner at the next depth. `Weak` by
    /// design: a strong self-handle would form an `Arc` cycle and leak the
    /// runtime. `None` only for a runtime driven without any `TaskRunner`
    /// wrapper (bare embedder spawns; such a runtime has no sink to drain
    /// nested records into anyway).
    self_handle: std::sync::OnceLock<std::sync::Weak<SubagentRuntime>>,
    /// The live-forward channel (contract 187, review fix 187-F7 / 188-F6):
    /// every admitted spawn's records are pushed here as they are produced,
    /// in addition to the authoritative events vec, so the parent loop can
    /// forward them mid-segment. The mutex holds the CURRENT segment's
    /// sender; [`Self::take_live_receiver`] swaps a fresh pair in and hands
    /// the old channel's receiver out — one channel per tool segment, and a
    /// dropped receiver simply turns later pushes into no-ops (the vec
    /// sink keeps everything).
    live_channel: Arc<std::sync::Mutex<tokio::sync::mpsc::Sender<Event>>>,
    /// The per-delegation stop table (2026-10-20): `subagent_id -> entry`.
    /// The runtime's single cancel flag (contract 188) aborts the WHOLE
    /// turn; this one targets ONE child, which is what an operator watching
    /// the live view or a main agent reviewing its own fan-out needs. A child
    /// publishes its entry at admission and removes it on every exit path
    /// (the guard below owns the removal), so a stale id can never resolve
    /// to a flag that a later spawn reused.
    ///
    /// The entry also carries the binding facts a presentation surface needs
    /// (2026-10-22). The live channel is TOOL-SEGMENT scoped, so a detached
    /// child's records are dropped the moment its dispatch ack returns; this
    /// table is then the only in-process source that still knows the child is
    /// running and which parent card it belongs to.
    stops: std::sync::Mutex<std::collections::HashMap<String, StopEntry>>,
    /// The producer-side run-log writer (contract 211 single-writer form,
    /// 2026-10-21): installed by [`Self::with_run_log`], or derived on the
    /// first spawn from the base context (`<task_root>/.shadow` + the
    /// session id cell — the layout every entry mode's store uses).
    run_log: std::sync::OnceLock<RunLogSink>,
}

impl SubagentRuntime {
    /// Builds a runtime spawning children over the parent's provider and
    /// tool registry.
    #[must_use]
    pub fn new(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        context: Arc<ToolContext>,
    ) -> Self {
        Self {
            provider,
            registry,
            context,
            clock: Arc::new(SystemClock),
            specs: Arc::new(std::sync::RwLock::new(Vec::new())),
            boundary: ChildBoundary::default(),
            max_depth: DEFAULT_MAX_DEPTH,
            gate: Arc::new(tokio::sync::Semaphore::new(DEFAULT_SUBAGENT_CONCURRENCY)),
            session_date_slot: std::sync::OnceLock::new(),
            cancel_flag: std::sync::OnceLock::new(),
            fingerprints: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            transcripts: std::sync::Mutex::new(std::collections::HashMap::new()),
            self_handle: std::sync::OnceLock::new(),
            live_channel: Arc::new(std::sync::Mutex::new(
                tokio::sync::mpsc::channel(LIVE_CHANNEL_CAPACITY).0,
            )),
            stops: std::sync::Mutex::new(std::collections::HashMap::new()),
            run_log: std::sync::OnceLock::new(),
        }
    }

    /// Installs an explicit run-log writer (tests and embedders whose store
    /// does not sit under the context's task root).
    #[must_use]
    pub fn with_run_log(self, sink: RunLogSink) -> Self {
        let _unused = self.run_log.set(sink);
        self
    }

    /// The run-log writer, derived on first use.
    fn run_log_sink(&self) -> RunLogSink {
        self.run_log
            .get_or_init(|| {
                RunLogSink::new(
                    shadow_rollout::SessionStore::new(self.context.task_root().join(".shadow")),
                    Arc::clone(self.context.session_id_cell()),
                )
            })
            .clone()
    }

    /// Requests a stop for ONE delegation by id (2026-10-20). Returns
    /// whether a live delegation carried that id: `false` means the child
    /// already finished (or never existed), and the caller reports that
    /// rather than pretending a stop landed.
    ///
    /// The flag is separate from the loop's own cancel plane on purpose
    /// (contract 188 keeps that one meaning "the whole turn is over"): a
    /// stopped delegation ends as [`SubagentError::Stopped`] while the
    /// parent keeps running.
    pub fn stop_subagent(&self, subagent_id: &str) -> bool {
        let Ok(stops) = self.stops.lock() else {
            return false;
        };
        let Some(entry) = stops.get(subagent_id) else {
            return false;
        };
        entry.flag.store(true, std::sync::atomic::Ordering::SeqCst);
        entry.notify.notify_waiters();
        true
    }

    /// The live delegation ids this runtime currently runs (2026-10-20):
    /// the operator-facing listing behind `TaskStop`'s "what can I stop"
    /// answer and the live view's stop key.
    #[must_use]
    pub fn running_subagents(&self) -> Vec<String> {
        self.stops
            .lock()
            .map(|stops| stops.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Every live delegation with the binding facts a presentation surface
    /// needs (2026-10-22): id, agent name, the spawning `task` call id and
    /// the admission instant.
    ///
    /// This is the authoritative "still running" set for DETACHED children,
    /// whose records never reach the live channel: the channel is re-armed
    /// per tool segment, so a `background: true` call loses every record
    /// after its dispatch ack. Entries are inserted at admission and removed
    /// by [`StopGuard`], so the set starts and stops the row exactly.
    ///
    /// Sorted by admission instant so a caller can render a stable order
    /// without re-deriving one.
    #[must_use]
    pub fn running_delegations(&self) -> Vec<RunningDelegation> {
        let Ok(stops) = self.stops.lock() else {
            return Vec::new();
        };
        let mut running: Vec<RunningDelegation> = stops
            .iter()
            .map(|(subagent_id, entry)| RunningDelegation {
                subagent_id: subagent_id.clone(),
                agent_name: entry.agent_name.clone(),
                parent_call_id: entry.parent_call_id.clone(),
                started_at: entry.started_at,
            })
            .collect();
        running.sort_by(|left, right| {
            left.started_at
                .cmp(&right.started_at)
                .then_with(|| left.subagent_id.cmp(&right.subagent_id))
        });
        running
    }

    /// Registers one delegation's stop flag (2026-10-20) and returns the
    /// flag the drive loop polls. Paired with [`StopGuard`].
    fn publish_stop(
        &self,
        subagent_id: &str,
        agent_name: &str,
        parent_call_id: Option<&str>,
        started_at: chrono::DateTime<chrono::Utc>,
    ) -> crate::agent::CancelSignal {
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let notify = Arc::new(tokio::sync::Notify::new());
        if let Ok(mut stops) = self.stops.lock() {
            stops.insert(
                subagent_id.to_owned(),
                StopEntry {
                    flag: Arc::clone(&flag),
                    notify: Arc::clone(&notify),
                    agent_name: agent_name.to_owned(),
                    parent_call_id: parent_call_id.map(str::to_owned),
                    started_at,
                },
            );
        }
        crate::agent::CancelSignal::from_shared(flag, notify)
    }

    /// Publishes one delegation's stop entry and returns it with the guard
    /// that retires it (2026-10-20). Published BEFORE the start record so an
    /// operator (or the main agent's `TaskStop`) can address the child from
    /// the moment it exists in the session tree; the guard removes it on
    /// EVERY exit — success, failure, panic, cancellation — so a finished id
    /// never resolves to a flag.
    fn arm_stop<'a>(
        &'a self,
        subagent_id: &str,
        agent_name: &str,
        parent_call_id: Option<&str>,
        started_at: chrono::DateTime<chrono::Utc>,
    ) -> (crate::agent::CancelSignal, StopGuard<'a>) {
        let signal = self.publish_stop(subagent_id, agent_name, parent_call_id, started_at);
        let guard = StopGuard {
            runtime: self,
            subagent_id: subagent_id.to_owned(),
        };
        (signal, guard)
    }

    /// Removes one delegation's stop entry (2026-10-20).
    fn retire_stop(&self, subagent_id: &str) {
        if let Ok(mut stops) = self.stops.lock() {
            stops.remove(subagent_id);
        }
    }

    /// [`SubagentRunner::take_live_receiver`]: re-arms the live channel for
    /// a new tool segment. A sender is never cloned out — the caller takes
    /// ownership of the only receiver for the events the CURRENT segment
    /// produces, which is what makes a segment's stream a clean prefix.
    fn take_live_receiver_impl(&self) -> Option<tokio::sync::mpsc::Receiver<Event>> {
        let Ok(mut slot) = self.live_channel.lock() else {
            return None;
        };
        let (sender, receiver) = tokio::sync::mpsc::channel(LIVE_CHANNEL_CAPACITY);
        *slot = sender;
        Some(receiver)
    }

    /// Pushes one record into the current live channel (the tap face of the
    /// emit anchor). Failure — receiver taken-and-dropped, channel full —
    /// is deliberately ignored: the events vec is the authoritative source,
    /// the live channel is a liveness accelerator over it.
    fn live_send(&self, event: Event) {
        let Ok(sender) = self.live_channel.lock() else {
            return;
        };
        let _unused = sender.try_send(event);
    }

    /// The child loop's emission tap (2026-10-21): every record the child
    /// emits reaches the CURRENT segment's live channel the moment it is
    /// produced, attributed to the spawn. Records that already carry an
    /// origin — a grandchild's, relayed through this child — keep their own
    /// identity (2026-09-25 review revision AG-2a). The channel slot is read
    /// per record, so a segment re-arm between turns is honored.
    fn forwarding_tap(&self, origin: &EventOrigin) -> crate::agent::EventTap {
        let channel = Arc::clone(&self.live_channel);
        let origin = origin.clone();
        crate::agent::EventTap::new(move |record| {
            let Ok(sender) = channel.lock() else {
                return;
            };
            if sender.is_closed() {
                return;
            }
            let mut event = record.clone();
            if event.origin.is_none() {
                event.turn_id.clone_from(&origin.subagent_id);
                event.origin = Some(origin.clone());
            }
            let _unused = sender.try_send(event);
        })
    }

    /// Installs a clock (deterministic tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Sets the boundary set every child loop inherits (shadow-148).
    #[must_use]
    pub fn with_child_boundary(mut self, boundary: ChildBoundary) -> Self {
        self.boundary = boundary;
        self
    }

    /// Overrides the nesting-depth ceiling (contract 187). Unset keeps
    /// [`DEFAULT_MAX_DEPTH`].
    #[must_use]
    pub fn with_max_depth(mut self, max_depth: u32) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Overrides the subagent-layer concurrency gate (contract 188). Unset
    /// keeps [`DEFAULT_SUBAGENT_CONCURRENCY`]. The semaphore is REPLACED,
    /// so the override takes effect whenever it runs relative to the first
    /// delegation — no "first spawn freezes the gate" ordering rule exists
    /// anymore (review fix 188-F18: the OnceLock shape made a post-spawn
    /// override a silent no-op; here the last builder call before service
    /// wins, which is the only builder semantics a caller can reason
    /// about). A runtime already mid-session should not be retuned; per
    /// the contract the gate is a startup-face knob.
    #[must_use]
    pub fn with_subagent_concurrency(mut self, concurrency: usize) -> Self {
        self.gate = Arc::new(tokio::sync::Semaphore::new(concurrency));
        self
    }

    /// Installs the parent turn's cancel flag (contract 188 cancel
    /// propagation). The CLI assembly passes the loop's own flag (the same
    /// `Arc` `AgentLoop` puts into the tool context); an unset flag leaves
    /// spawns non-interruptible, matching the historical headless shape.
    #[must_use]
    pub fn with_cancel_flag(self, signal: crate::agent::CancelSignal) -> Self {
        let _unused = self.cancel_flag.set(signal);
        self
    }

    /// The parent turn's cancel flag, when one was installed.
    fn cancel_flag(&self) -> Option<crate::agent::CancelSignal> {
        self.cancel_flag.get().cloned()
    }

    /// The concurrency semaphore (contract 188): `subagent_concurrency`
    /// permits, one held per in-flight child loop. Materialized at
    /// construction (review fix 188-F18).
    fn gate(&self) -> Arc<tokio::sync::Semaphore> {
        Arc::clone(&self.gate)
    }

    /// Registers spawnable agent specs by name.
    #[must_use]
    pub fn with_specs(self, specs: Vec<SubagentSpec>) -> Self {
        self.set_specs(specs);
        self
    }

    /// Replaces the spawnable catalogue mid-session (contract 228): the
    /// reload face hands the re-scanned definitions here. Running children
    /// are untouched — each holds its spawn-time copy.
    pub fn set_specs(&self, specs: Vec<SubagentSpec>) {
        *shadow_protocol::lock::write(&self.specs) = specs;
    }

    /// Pins the child-prefix date (review fix PR-3/D3 test face): the value
    /// pre-fills this runtime's OWN slot. Production wiring instead SHARES
    /// the parent loop's slot through [`Self::install_session_date_slot`] —
    /// that attachment is what makes the "child date matches its parent for
    /// the whole session" invariant structural rather than conventional.
    #[must_use]
    pub fn with_session_date(self, date: chrono::NaiveDate) -> Self {
        let slot: crate::agent::SessionDateSlot = Arc::new(std::sync::RwLock::new(Some(date)));
        let _unused = self.session_date_slot.set(slot);
        self
    }

    /// Installs the parent loop's date slot (review round fix): the
    /// assembly (`wire_runtime_capabilities_tuned`) calls this once after
    /// the loop exists, the same wiring order as the cancel flag. Later
    /// calls are no-ops — wiring runs before any spawn, so the slot is
    /// always free when it matters.
    pub fn install_session_date_slot(&self, slot: crate::agent::SessionDateSlot) {
        let _unused = self.session_date_slot.set(slot);
    }

    /// The session-frozen LOCAL calendar day for the child prefix: the
    /// shared slot's frozen value, or this runtime's own lazy freeze when
    /// no parent slot was installed (whoever reads first freezes the slot —
    /// one clock read per session either way).
    fn frozen_session_date(&self) -> chrono::NaiveDate {
        let slot = self
            .session_date_slot
            .get_or_init(|| Arc::new(std::sync::RwLock::new(None)));
        // N-5 (batch 4c2, third-party review): poison RECOVERY, not a
        // panic — the module's own discipline for its other slots (a
        // poisoned RwLock still holds valid data; a panic here would take
        // every later child prefix down with one panicked reader).
        let mut guard = shadow_protocol::lock::write(slot);
        *guard.get_or_insert_with(crate::prompt::assembly_local_date)
    }

    /// The registered specs (a snapshot copy — the catalogue is
    /// lock-protected since contract 228).
    #[must_use]
    pub fn specs(&self) -> Vec<SubagentSpec> {
        // N-4 (batch 4c2, third-party review): poison RECOVERY — the old
        // `unwrap_or_default` returned an EMPTY catalogue on a poisoned
        // lock, and every later spawn classified UnknownAgent forever (the
        // catalogue exists; the lock guard was the only casualty). The
        // into_inner recovery matches the module's relay/fingerprint slot
        // discipline.
        shadow_protocol::lock::read(&self.specs).clone()
    }

    /// [`SubagentRunner::spec_pairs`] — the dispatchable catalogue in
    /// registration order (built-in default head first).
    fn spec_pairs_impl(&self) -> Vec<(String, String)> {
        self.specs()
            .iter()
            .map(|spec| (spec.name.clone(), spec.description.clone()))
            .collect()
    }

    /// Resolves a spec by name.
    #[must_use]
    pub fn spec(&self, name: &str) -> Option<SubagentSpec> {
        self.specs().into_iter().find(|spec| spec.name == name)
    }

    /// Builds the child execution context from the parent context. The
    /// parent's sandbox boundary carries into the child so a subagent bash
    /// cannot escape isolation the parent session opted into (contract 032
    /// shared pipeline); the parent's ssh target and session slot carry
    /// with the same discipline (contract 124 R7) so a subagent's ssh tool
    /// reaches the configured host and reuses the parent's cached session.
    ///
    /// Real nesting (review fix 188-F5 / 187-F4): the composed context
    /// carries a live `subagent` runner — the SAME runtime at `depth + 1` —
    /// whenever this runtime is wrapped by a `TaskRunner` and the next
    /// generation stays within the ceiling. The child can therefore
    /// actually spawn a grandchild instead of seeing a `task` tool that
    /// always fails with `SubagentUnavailable`; past the ceiling
    /// [`child_may_spawn`] keeps the runner out so the registry (which
    /// filters `task` by the same rule) and the context can never
    /// disagree.
    ///
    /// `depth` is the depth the CHILD COMPOSED BY THIS CALL runs at (the
    /// root loop spawns its children at depth 1, so it composes with
    /// `depth = 1`).
    ///
    /// # Arguments
    ///
    /// * `spec` — the child agent definition
    /// * `depth` — the depth the composed child runs at
    #[must_use]
    pub fn child_context_for(&self, spec: &SubagentSpec, depth: u32) -> ToolContext {
        let gate = Arc::new(RestrictedGate::new(
            self.context.permission().cloned(),
            &spec.permission_mode,
        ));
        let mut child_context =
            ToolContext::new(self.context.cwd().get(), self.context.spill_dir().clone());
        child_context.set_permission(Some(gate));
        child_context.set_approval(self.context.approval().cloned());
        child_context.set_sandbox(self.context.sandbox().cloned());
        // Contract 232 批2修订 (third-party review SB-7): the additional-dir
        // and additional-context slots are Arc-shared with the parent (the
        // sandbox gate inherits the same way) — a child composed from a
        // fresh `ToolContext::new` carried EMPTY slots, contradicting the
        // contract's "read the CURRENT set at call time" face.
        child_context.set_additional_dirs(self.context.additional_dirs().clone());
        child_context.set_additional_context(self.context.additional_context().clone());
        child_context.set_ssh(self.context.ssh().cloned());
        child_context.set_ssh_session(self.context.ssh_session().cloned());
        // REQ-SHADOW-050 (operator decision: a child speaks for the parent
        // conversation): the wire-level session identity is inherited as a
        // SNAPSHOT while `session_id` itself stays unset — the child owns no
        // task store and exports no shell identity, but its provider requests
        // carry the same routing id the parent's do.
        child_context.set_request_session_id(self.context.request_session_id_snapshot());
        child_context
            .set_bash_command_prefix(self.context.bash_command_prefix().map(str::to_owned));
        // The identity face (REQ-SHADOW-042-CORE): a child shares the
        // parent's effort cell (the level is session-wide; the agent
        // frontmatter effort key was retired 2026-09-22) and carries the
        // subagent marker the Bash child exports as SHADOW_SUBAGENT=1.
        child_context.set_effort_cell(Arc::clone(self.context.effort_cell()));
        child_context.set_origin(crate::toolkit::CallOrigin::Subagent);
        child_context.set_web_search(self.context.web_search().cloned());
        // Contract 193: the checkpoint engine is a session capability —
        // a subagent's edit / write / apply_patch lands on the SAME
        // write-before-edit backup single point as the parent loop, which
        // is the whole coverage argument for backing up inside the
        // tooling layer.
        child_context.set_file_history(self.context.file_history().cloned());
        // Contract 225 (2026-09-30 user decision: inherit): the freshness
        // ledger forks as a SNAPSHOT clone, not a shared Arc — the child
        // sees everything the parent observed (its own edits pass the gate
        // without a re-read), while the child's post-write refreshes stay
        // local to its copy. The parent therefore still holds its pre-fork
        // observation: after a child edits a file, the parent's next
        // request-head scan notices the change WITHOUT refreshing the
        // observation, so the parent's write is refused by the mtime gate
        // and forced to re-read (fork isolation biased toward re-reading,
        // never blind writing — honored in the live loop by the 2026-09-30b
        // stale-notice semantics).
        child_context.set_read_state(
            self.context
                .read_state()
                .map(|tracker| std::sync::Arc::new(tracker.snapshot())),
        );
        // Contract 204: the LSP edit-sync hook is the same session
        // capability — a child's edits sync to the routed server like the
        // parent's. `lsp_diagnostics` is deliberately NOT cloned: the
        // turn-boundary injection is a main-loop-only face (the
        // 子代理不注入 gate is structural — the field simply does not exist
        // on a child context).
        child_context.set_lsp_edit(self.context.lsp_edit().cloned());
        // REQ-SHADOW-DEBUG: the debug sink is a session capability too — a
        // child's tool calls land in the same file and fan-out as the
        // parent's, attributed by the fields each report carries.
        child_context.set_debug_sink(std::sync::Arc::clone(self.context.debug()));
        // 用户定夺·CC 对齐 (contract 023/159, 2026-09-27): the frozen
        // project-instruction snapshot rides every generation — the shared
        // slot means a grandchild prefix renders the same session string
        // the parent composed once at assembly (never a per-spawn re-read).
        child_context.set_project_context_cell(Arc::clone(self.context.project_context_cell()));
        // REQ-SHADOW-056: the operator baseline rides the same shared slot —
        // a child composes its prefix over the SAME text the parent does,
        // expanding `{{TOOLS}}` against its own (narrowed) registry. Without
        // this a session whose operator wrote "never do X" would have
        // children that never saw the rule.
        child_context.set_custom_baseline_cell(Arc::clone(self.context.custom_baseline_cell()));
        // Contract 181: the image gate is a session capability, not a
        // parent-only flag — a child whose provider accepts images reads
        // images under the same gate as the parent loop.
        child_context.set_accepts_images(self.context.accepts_images());
        // Contract 234: `skill_activations` is deliberately NOT cloned —
        // the subagent neither inherits the parent's skill activation
        // RECORD nor writes to it (its tool surface is the SubagentSpec's,
        // 018; the parent's skill record is a main-loop face). A fresh
        // context's `OnceLock` is unset — the same structural absence as
        // `lsp_diagnostics` above.
        debug_assert!(child_context.skill_activations().get().is_none());
        child_context.set_timeout(self.context.timeout());
        // Real nesting (review fix 188-F5 / 187-F4): the child's `task` tool
        // reaches a live runner — the SAME runtime one generation deeper
        // (depth + 1) — under the same admission rule the registry filters
        // `task` with.
        child_context.set_subagent(self.child_runner_for(depth + 1));
        child_context
    }

    /// A runner for spawns at `child_depth` over THIS runtime, or `None`
    /// when that generation is past the ceiling (the same
    /// [`child_may_spawn`] rule the registry applies — the parameter is
    /// the would-be spawn's own depth) or when no `TaskRunner` wrapper
    /// installed the self-handle (a bare runtime has no sink to drain a
    /// grandchild's records into).
    fn child_runner_for(&self, child_depth: u32) -> Option<Arc<dyn SubagentRunner>> {
        if !child_may_spawn(child_depth, self.max_depth) {
            return None;
        }
        let handle = self.self_handle.get()?.upgrade()?;
        Some(Arc::new(TaskRunner::at_depth(handle, child_depth)) as Arc<dyn SubagentRunner>)
    }

    /// Builds the child tool registry: the intersection of the parent's
    /// registry with the spec's allow/deny lists.
    #[must_use]
    pub fn child_registry(&self, spec: &SubagentSpec) -> ToolRegistry {
        self.child_registry_at_depth(spec, 1)
    }

    /// [`Self::child_registry`] at an explicit nesting depth (contract 187
    /// depth guard): a child whose OWN spawns would exceed the ceiling
    /// (`depth >= max_depth`) gets the `task` tool filtered OUT of its
    /// registry — the recursion guard is structural tool absence, not an
    /// error the model has to recover from. The parent loop's own registry
    /// is untouched: it always spawns at depth 1 against the full ceiling.
    ///
    /// `answer_as_text` (a schema-carrying delegation) keeps every tool in
    /// the table but wraps each round-terminating one so its `run` REFUSES.
    /// The table stays byte-identical — trimming it would fork the request's
    /// `tools` section and cold-prefill the whole session prefix — while the
    /// restriction lands at the execution layer, the same shape
    /// `memory::ChildDeniedTool` established.
    #[must_use]
    pub fn child_registry_at_depth(&self, spec: &SubagentSpec, depth: u32) -> ToolRegistry {
        self.child_registry_at_depth_for_answer(spec, depth, false)
    }

    /// [`Self::child_registry_at_depth`] with the delegation's answer shape.
    /// The table is the SAME either way (byte-identical prefix); only a
    /// schema-carrying spawn swaps in refusal wrappers for the
    /// round-terminating tools.
    #[must_use]
    pub fn child_registry_at_depth_for_answer(
        &self,
        spec: &SubagentSpec,
        depth: u32,
        answer_as_text: bool,
    ) -> ToolRegistry {
        // The child running at `depth` may spawn its own (depth + 1)
        // generation only if that generation stays within the ceiling (the
        // single admission rule, review fix 187-F12).
        let child_may_spawn = child_may_spawn(depth + 1, self.max_depth);
        let child = ToolRegistry::new();
        for tool in self.registry.names() {
            if tool == TASK_TOOL_NAME && !child_may_spawn {
                continue;
            }
            let Some(registered) = self.registry.get(&tool) else {
                continue;
            };
            // Definition-attribute filter (2026-09-11 review fix, contract
            // 189): a main-agent-only tool (AskUserQuestion — CC parity)
            // needs the operator, and a subagent's caller is the parent
            // loop's tool face, not a human — such tools never enter a
            // child's registry regardless of the spec's allowlist. Routing
            // reads the definition (the orchestration source of truth), not
            // a tool-name literal.
            if registered.definition().main_agent_only {
                continue;
            }
            let allowed = spec.allowed_tools.is_empty() || spec.allowed_tools.contains(&tool);
            let denied = spec.disallowed_tools.contains(&tool);
            if allowed && !denied {
                // A schema-carrying delegation must answer in TEXT, so a
                // round-terminating tool would end the child before it could
                // — refuse it at the execution layer while keeping the
                // definition, and therefore the table bytes, untouched.
                let registered: Arc<dyn Tool> = if answer_as_text && registered.terminates_round() {
                    Arc::new(TerminalDeliveryRefusal { inner: registered })
                } else {
                    registered
                };
                // Review fix TS-10 (contract 026): the copy carries the
                // tool's PROVENANCE. An extension-sourced tool goes through
                // the tier-arbitrated channel so its tier entry lands in the
                // child registry too — otherwise every copied tool would
                // read as built-in there, and contract 206's reminder
                // boundary (`is_builtin`) would misfire for an extension
                // tool occupying a retired built-in's name. Built-ins keep
                // `register` (the child has no tier entry for them, exactly
                // like the parent).
                match self.registry.extension_tier(&tool) {
                    Some(tier) => {
                        child.register_extension(registered, tier);
                    }
                    None => child.register(registered),
                }
            }
        }
        child
    }

    /// Runs one nested turn and returns the produced events plus the capped
    /// final text.
    ///
    /// # Errors
    ///
    /// Returns [`SubagentError::UnknownAgent`] when no spec is registered
    /// under the name, or [`SubagentError::Failed`] when the child loop fails.
    pub async fn run(
        &self,
        name: &str,
        prompt: &str,
    ) -> Result<(Vec<Event>, String), SubagentError> {
        self.run_at_depth(name, prompt, 1, None, false).await
    }

    /// [`Self::run`] at an explicit nesting depth (contract 187): the parent
    /// loop spawns at depth 1, a child spawning a grandchild passes depth 2.
    /// The depth rides every event's `origin` record so a session JSONL can
    /// reconstruct the whole spawn tree. `parent_call_id` (wire v20) rides
    /// the same origin record — the spawning `task` call's correlation id,
    /// the exact key presentation layers bind the child's rows to.
    ///
    /// `answer_as_text` marks a schema-carrying delegation: every
    /// round-terminating tool is then refused at the EXECUTION layer for this
    /// spawn (the table stays byte-identical). Such a tool ends the child on
    /// success, which would rob it of the text answer the caller validates.
    ///
    /// # Errors
    ///
    /// Returns [`SubagentError::UnknownAgent`] when no spec is registered
    /// under the name, or [`SubagentError::Failed`] when the child loop fails.
    pub async fn run_at_depth(
        &self,
        name: &str,
        prompt: &str,
        depth: u32,
        parent_call_id: Option<&str>,
        answer_as_text: bool,
    ) -> Result<(Vec<Event>, String), SubagentError> {
        let spec = self
            .spec(name)
            .ok_or_else(|| SubagentError::UnknownAgent(name.to_owned()))?;
        // The subagent-layer gate (contract 188): acquire BEFORE the child
        // identity is minted so a queued spawn holds no lifecycle records.
        // ONE queue budget (contract 208 revision of the 188-F2/F3 shape):
        // the parent tool context's per-call timeout minus a grace bounds
        // ONLY the concurrent-gate wait — a spawn that cannot be admitted
        // within it fails fast with a recorded stop (F3). It no longer
        // bounds the RUN: arming the child loop's whole-turn clock from the
        // exec timeout made the child's model latency compete with the bash
        // command budget and killed healthy delegations at ~119s. The run
        // is bounded solely by the boundary's opt-in turn_timeout (default
        // None = unbounded, per-step bounded by the provider stream idle
        // timeout and the per-call exec timeout). The budget is ALWAYS
        // bounded (contract 209; review N-3 wording, batch 4b): a timeout
        // strictly below the grace clamps to MIN_QUEUE_BUDGET, one exactly
        // at the grace yields a zero-length wait — never unbounded.
        let gate = self.gate();
        let queued =
            tokio::time::timeout(self.admission_from_context(), gate.acquire_owned()).await;
        let acquired = match queued {
            Ok(Ok(permit)) => permit,
            Ok(Err(_)) => {
                // The semaphore is never closed; this arm is a
                // programming-error backstop, surfaced as a failed
                // delegation instead of a panic. No records exist
                // yet — the gate is acquired before the identity is
                // minted.
                return Err(SubagentError::Failed(
                    "subagent concurrency gate closed".to_owned(),
                ));
            }
            Err(_elapsed) => {
                // Queue expiry (F3): the queue ate the whole
                // budget. The child identity was never minted (the
                // gate is acquired before the start record), so the
                // recorded set is the one lifecycle fact we CAN
                // write: a terminal stop(ok:false) under the
                // queue-expiry marker. Synthesized here — queued
                // spawns hold no events vec — and handed to the
                // sink together with the failure (the 187/188
                // record-harvest contract).
                let subagent_id = uuid::Uuid::now_v7().to_string();
                let ts = self.clock.now();
                let records =
                    Self::failure_stop_records(&spec.name, subagent_id, depth, parent_call_id, ts);
                return Err(SubagentError::FailedWithRecords {
                    records,
                    error: SubagentError::Failed(
                        "subagent queued past the admission budget".to_owned(),
                    )
                    .to_string(),
                });
            }
        };
        // Contract 208: the boundary passes through UNMODIFIED — queue time
        // no longer eats into the run budget, because the queue budget is a
        // separate limit now. The run faces only the boundary's opt-in
        // whole-run clock.
        let request = SpawnRequest {
            spec: &spec,
            prompt,
            depth,
            parent_call_id,
            answer_as_text,
        };
        self.run_gated(request, acquired, &self.boundary).await
    }

    /// The queue budget: the parent tool context's per-call timeout
    /// shortened by [`QUEUE_ADMISSION_GRACE`]. ALWAYS bounded (contract
    /// 209): a timeout STRICTLY BELOW the grace underflows `checked_sub`
    /// and clamps to [`MIN_QUEUE_BUDGET`]; a timeout EXACTLY AT the grace
    /// yields `Some(ZERO)` — a zero-length wait that expires on the first
    /// queue poll, the same fail-fast outcome through the regular recorded
    /// expiry (review N-3, batch 4b: the old "at or below clamps to
    /// MIN_QUEUE_BUDGET" wording mis-described the == arm). Either way the
    /// queue never runs unbounded. The former
    /// `checked_sub`-underflow-to-`None` shape armed no timeout at all: a
    /// context that DID carry a tight timeout got an unbounded queue, the
    /// exact inversion of the fail-fast guarantee.
    fn admission_from_context(&self) -> std::time::Duration {
        self.context
            .timeout()
            .checked_sub(QUEUE_ADMISSION_GRACE)
            .unwrap_or(MIN_QUEUE_BUDGET)
    }

    /// [`Self::run_at_depth`]'s admitted phase: the gate permit is already
    /// held. Drives the child and emits the full lifecycle record set
    /// (start / guard / child events / usage / stop); the completion tail
    /// (usage rollup, stop face, failure packaging) lives in
    /// [`Self::finish_gated`].
    async fn run_gated(
        &self,
        request: SpawnRequest<'_>,
        _permit: tokio::sync::OwnedSemaphorePermit,
        boundary: &ChildBoundary,
    ) -> Result<(Vec<Event>, String), SubagentError> {
        let SpawnRequest {
            spec,
            prompt,
            depth,
            parent_call_id,
            answer_as_text,
        } = request;
        let subagent_id = uuid::Uuid::now_v7().to_string();
        let now = self.clock.now();
        // The composed prefix (review fix 187-F11, spec-promise completion):
        // the child's REAL first-round system face — baseline + definition
        // body over the allow/deny-intersected tool table — built ONCE here
        // through the same composer the parent's prompt rides, then both
        // fingerprinted and installed on the child loop. Material and prefix
        // cannot disagree: they are the same bytes.
        // Review round fix: the composition-rejection arm completes the
        // lifecycle record set like every other post-admission failure —
        // the child identity is already minted above, so without the
        // terminal stop record the rejected spawn would vanish from the
        // session tree (the queue-expiry arm's contract, now shared).
        let composed_prefix = match self.compose_child_prefix_for(spec, depth, answer_as_text) {
            Ok(prefix) => prefix,
            Err(error) => {
                let records =
                    Self::failure_stop_records(&spec.name, subagent_id, depth, parent_call_id, now);
                return Err(SubagentError::FailedWithRecords {
                    records,
                    error: error.to_string(),
                });
            }
        };
        // The prefix fingerprint (contract 187): FNV-1a over the composed
        // prefix, recorded per agent name for the session. A drift from the
        // recorded same-name baseline emits the `subagent_cache_guard`
        // warning — observability only, never blocking.
        let fingerprint = shadow_protocol::fnv1a(composed_prefix.as_bytes());
        let guard_kind = self.fingerprint_drift(&spec.name, fingerprint);
        let origin = Some(EventOrigin {
            subagent_id: subagent_id.clone(),
            agent_name: spec.name.clone(),
            depth,
            parent_call_id: parent_call_id.map(str::to_owned),
        });
        // The per-delegation stop entry (2026-10-20): see `publish_stop`.
        // The binding facts ride along (2026-10-22) — a detached child's
        // records never reach the live channel, so this table is the only
        // in-process source that can render its row.
        let (stop_flag, _stop_guard) = self.arm_stop(&subagent_id, &spec.name, parent_call_id, now);
        let mut events = self.opening_records(
            Opening::new(&subagent_id, &spec.name, depth, fingerprint),
            guard_kind,
            origin.as_ref(),
            now,
        );
        // Cancel propagation lives HERE (review fix 188-F1), inside the
        // admitted phase that owns the records vec: when the interrupt wins
        // the race, every record already pushed (start / guard / prior
        // turns' events) survives in `events` and the failure below
        // completes the set with an error + stop(ok:false) — the exact
        // shape spec 188 requires for aborted children. The former
        // caller-side select dropped this whole future along with the
        // records; the tool layer's duplicate select is deleted with it.
        //
        // Review fix F-5 (2026-09-27): the same containment now covers a
        // PANICKING child future — a buggy provider used to tear down this
        // whole frame, so the records accumulated so far died with it and
        // the delegation left a start-without-stop hole in the session
        // tree. The child is contained like any tool call (043's
        // discipline, lifted one level to the delegation boundary): the
        // panic becomes a Failed result and the completion tail still runs,
        // so the record set closes with error + usage + stop(ok:false).
        // AssertUnwindSafe: `events` is plain append-only data (the same
        // poison-recovery shape the tool-face sink documents) and every
        // shared runtime slot already recovers from a poisoned lock.
        let run_log = self.open_run_log(origin.as_ref(), &events);
        let result = {
            let cancel_flag = self.cancel_flag();
            let cancelled = crate::toolkit::cancel_poller(cancel_flag.as_ref());
            // The per-delegation stop (2026-10-20): a second poller over THIS
            // child's own flag. The two stay separate arms so the failure
            // names which one fired — "stopped" tells the parent one
            // delegation ended while it keeps running, "cancelled" means the
            // whole turn is over.
            let stopped = crate::toolkit::cancel_poller(Some(&stop_flag));
            // The child loop's producer-side mirror is filled BEFORE `events`
            // (the current turn's records only reach `events` when `run_turn`
            // returns). An interrupt therefore loses the in-flight turn unless
            // it harvests this handle — see the cancel arm below.
            let mut child_mirror: Option<Arc<std::sync::RwLock<Vec<Event>>>> = None;
            let mut child = Box::pin(self.run_child(
                spec,
                prompt,
                depth,
                composed_prefix,
                answer_as_text,
                origin.as_ref(),
                &mut events,
                &mut child_mirror,
                boundary,
                run_log.as_ref(),
            ));
            // Which exit the select took: a completed child needs no harvest
            // (its records are already in `events`), while either interrupt
            // drains the mirror the in-flight turn left behind.
            let exit = tokio::select! {
                outcome = futures::FutureExt::catch_unwind(
                    std::panic::AssertUnwindSafe(child.as_mut()),
                ) => Exit::Done(match outcome {
                    Ok(inner) => inner,
                    Err(payload) => Err(SubagentError::Failed(panic_payload_text(&*payload))),
                }),
                () = cancelled => Exit::Interrupted(SubagentError::Cancelled),
                () = stopped => Exit::Interrupted(SubagentError::Stopped),
            };
            // The interrupt-harvest tail (2026-10-19, extended to the
            // per-delegation stop 2026-10-20): give the child loop a bounded
            // window to observe the flag, then drain the mirror either way.
            // The child races the same flags per chunk, so it normally
            // returns well within [`CANCEL_HARVEST_GRACE`] and `events`
            // carries this turn's records; dropping the future without this
            // discarded every record the CURRENT turn had already produced —
            // the production shape was 287 executed tool calls and a
            // one-word tool result. If the grace expires (a wedged provider),
            // the producer-side mirror taken at admission still holds them.
            match exit {
                Exit::Done(inner) => {
                    // Release the future's borrows of `events` / `origin`
                    // before the completion tail consumes them.
                    drop(child);
                    inner
                }
                Exit::Interrupted(failure) => {
                    let _ = tokio::time::timeout(CANCEL_HARVEST_GRACE, &mut child).await;
                    drop(child);
                    Self::harvest_mirror(
                        child_mirror.take(),
                        origin.as_ref(),
                        &mut events,
                        run_log.as_ref(),
                    );
                    Err(failure)
                }
            }
        };
        let lifecycle_start = events.len();
        // Resolve the child's transcript path BEFORE the id moves into the
        // completion tail; the rows land via `close_run_log`, so the pointer is
        // attached after that write (see `attach_transcript_pointer`).
        let transcript = run_log_path(run_log.as_ref(), subagent_id.as_str());
        self.record_transcript(parent_call_id, transcript.as_ref());
        let finished = self.finish_gated(subagent_id, origin, now, events, result);
        let finished = close_run_log(run_log.as_ref(), finished, lifecycle_start).await;
        attach_transcript_pointer(finished, transcript)
    }

    /// The records the admitted phase opens with: the `subagent_start` row and
    /// the optional cache-guard row, both pushed to the live channel as they
    /// are created (a watcher sees the spawn before the first turn streams).
    fn opening_records(
        &self,
        opening: Opening<'_>,
        guard_kind: Option<EventKind>,
        origin: Option<&EventOrigin>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Vec<Event> {
        let mut events = vec![Event {
            seq: 1,
            ts: now,
            turn_id: opening.subagent_id.to_owned(),
            kind: EventKind::SubagentStart {
                agent_name: opening.agent_name.to_owned(),
                subagent_id: opening.subagent_id.to_owned(),
                // Review fix 187-F8: the additive observability fields —
                // the same values the origin record carries, surfaced on
                // the kind so JSONL/audit readers see them without
                // positional inference.
                depth: opening.depth,
                fingerprint: opening.fingerprint,
            },
            origin: origin.cloned(),
        }];
        self.live_send(events[0].clone());
        if let Some(guard) = guard_kind {
            let guard_event = Event {
                seq: next_seq(&events),
                ts: self.clock.now(),
                turn_id: opening.subagent_id.to_owned(),
                kind: guard,
                origin: origin.cloned(),
            };
            self.live_send(guard_event.clone());
            events.push(guard_event);
        }
        events
    }

    /// Remembers where a spawn's transcript landed, keyed by the dispatching
    /// `task` call id, so a caller that REJECTS the answer can still name the
    /// work (see [`crate::toolkit::SubagentRunner::run_log_path`]).
    fn record_transcript(
        &self,
        parent_call_id: Option<&str>,
        transcript: Option<&std::path::PathBuf>,
    ) {
        if let (Some(path), Some(call)) = (transcript, parent_call_id)
            && let Ok(mut slot) = self.transcripts.lock()
        {
            // Bounded retention (2026-11-26 review): entries are never
            // removed, so a long-lived process would otherwise keep one path
            // per delegation forever. Evict oldest-first once over the cap;
            // a rejection reads its pointer immediately after its spawn
            // returns, far closer than the cap.
            if slot.len() >= MAX_TRANSCRIPT_POINTERS && !slot.contains_key(call) {
                slot.clear();
            }
            slot.insert(call.to_owned(), path.clone());
        }
    }

    /// The run-log path of the spawn dispatched under `parent_call_id`.
    pub(crate) fn run_log_path_of(
        &self,
        parent_call_id: Option<&str>,
    ) -> Option<std::path::PathBuf> {
        let call = parent_call_id?;
        shadow_protocol::lock::lock(&self.transcripts)
            .get(call)
            .cloned()
    }

    /// The cache-guard record when `fingerprint` drifts from the session's
    /// same-name baseline. Baseline anchoring under the mutex (review fix
    /// 187-F13): the FIRST same-name spawn of the session inserts its
    /// fingerprint as the baseline; every later same-name spawn compares
    /// against that baseline WITHOUT overwriting it. The former
    /// insert-and-replace let a fanout's last writer erase an earlier
    /// baseline, so drift against the session's original composition became
    /// invisible — exactly the case a concurrent same-name fanout produces.
    /// A poisoned slot degrades to no drift detection; the spawn itself
    /// never fails on observability (contract 187).
    fn fingerprint_drift(&self, agent_name: &str, fingerprint: u64) -> Option<EventKind> {
        let mut slot = shadow_protocol::lock::lock(&self.fingerprints);
        let previous = *slot.entry(agent_name.to_owned()).or_insert(fingerprint);
        (previous != fingerprint).then(|| EventKind::SubagentCacheGuard {
            agent_name: agent_name.to_owned(),
            previous,
            current: fingerprint,
        })
    }

    /// Opens a delegation's run log (contract 211 single-writer form) with
    /// the records produced so far (start, guard); every later write goes
    /// through the same cursor, in production order. `None` for an
    /// unattributed spawn.
    fn open_run_log(
        &self,
        origin: Option<&EventOrigin>,
        opening: &[Event],
    ) -> Option<Arc<std::sync::Mutex<ChildRunLog>>> {
        origin.map(|origin| {
            let mut log = ChildRunLog::new(self.run_log_sink(), origin.clone());
            log.lifecycle(opening);
            Arc::new(std::sync::Mutex::new(log))
        })
    }

    /// Drains an interrupted child's producer-side mirror into the delegation
    /// records (contract 187 revision, 2026-10-19). The mirror holds the turn
    /// that was still in flight — the one face `run_turn` never returned — so
    /// a cancelled delegation can still show what it ran and last said.
    /// Records already in `events` are de-duplicated through the shared
    /// record-identity key, so a child that DID return before the grace
    /// expired never double-counts its tail.
    fn harvest_mirror(
        mirror: Option<Arc<std::sync::RwLock<Vec<Event>>>>,
        origin: Option<&EventOrigin>,
        events: &mut Vec<Event>,
        run_log: Option<&Arc<std::sync::Mutex<ChildRunLog>>>,
    ) {
        let Some(mirror) = mirror else {
            return;
        };
        // The run log takes the in-flight turn whole (open block included)
        // before the records drain it.
        land_whole(run_log, Some(&mirror));
        let Ok(mut turn) = mirror.try_write() else {
            return;
        };
        let drained: Vec<Event> = std::mem::take(&mut *turn);
        drop(turn);
        let known: std::collections::HashSet<u64> = events
            .iter()
            .filter_map(shadow_protocol::subagent_record_key)
            .collect();
        let mut tail: Vec<Event> = drained
            .into_iter()
            .filter(|event| {
                shadow_protocol::subagent_record_key(event).is_none_or(|key| !known.contains(&key))
            })
            .collect();
        Self::attribute_tail(&mut tail, origin);
        Self::renumber_tail(&mut tail, events);
        events.extend(tail);
    }

    /// The completion tail of [`Self::run_gated`]: usage rollup, the stop
    /// face, and the success/failure packaging. A failed delegation still
    /// lands its full record set (review fix 188-F1/F3, 187-F10): the
    /// records travel WITH the error through `FailedWithRecords` so the
    /// `task`-tool adapter flushes them into the shared sink before mapping
    /// the failure to the parent's tool result — the drop-with-the-future
    /// loss shape is gone.
    fn finish_gated(
        &self,
        subagent_id: String,
        origin: Option<EventOrigin>,
        started: chrono::DateTime<chrono::Utc>,
        mut events: Vec<Event>,
        result: Result<String, SubagentError>,
    ) -> Result<(Vec<Event>, String), SubagentError> {
        // The usage rollup (contract 187): the child's TurnUsage frames,
        // already carried on the events vec, summed once — the
        // summary-persistence face riding right before the stop record.
        let usage = aggregate_usage(&events);
        let (ok, final_text, error_kind) = match result {
            Ok(text) => (true, text, None),
            Err(error) => {
                let message = error.to_string();
                let error_event = Event {
                    seq: next_seq(&events),
                    ts: self.clock.now(),
                    turn_id: subagent_id.clone(),
                    kind: EventKind::Error {
                        kind: "subagent".to_owned(),
                        message: message.clone(),
                    },
                    origin: origin.clone(),
                };
                self.live_send(error_event.clone());
                events.push(error_event);
                // Contract 187 revision (2026-10-19): a delegation that is
                // cancelled or fails still hands the parent a bounded
                // account of what it HAD done — rounds, executed tool calls
                // and the last streamed text. Without this the parent only
                // saw `cancelled` and every conclusion reached before the
                // interrupt was unreachable without re-reading the child log
                // by hand. The record set still travels separately through
                // `FailedWithRecords`; this digest only makes the failure
                // actionable from the tool result alone.
                let message = match partial_progress_digest(&events) {
                    Some(digest) => format!("{message} ({digest})"),
                    None => message,
                };
                (false, String::new(), Some((error, message)))
            }
        };
        let duration_ms = self
            .clock
            .now()
            .signed_duration_since(started)
            .num_milliseconds()
            .max(0) as u64;
        let usage_event = Event {
            seq: next_seq(&events),
            ts: self.clock.now(),
            turn_id: subagent_id.clone(),
            kind: EventKind::SubagentUsage {
                prompt_cache_hit_tokens: usage.0,
                prompt_cache_miss_tokens: usage.1,
                completion_tokens: usage.2,
                rounds: usage.3,
                duration_ms,
            },
            // Review fix 187-F23: the usage kind carries NO in-kind
            // attribution — the origin record IS the single attribution
            // face, so the two can no longer disagree.
            origin: origin.clone(),
        };
        self.live_send(usage_event.clone());
        events.push(usage_event);
        let stop_event = Event {
            seq: next_seq(&events),
            ts: self.clock.now(),
            turn_id: subagent_id.clone(),
            kind: EventKind::SubagentStop { subagent_id, ok },
            origin,
        };
        self.live_send(stop_event.clone());
        events.push(stop_event);
        // One arm per outcome: the failure carries the digest-enriched
        // message (the bare `Display` text drops the partial-progress
        // account added above), and there is no unreachable branch to keep.
        match error_kind {
            None => Ok((events, final_text)),
            Some((_error, message)) => Err(SubagentError::FailedWithRecords {
                records: events,
                error: message,
            }),
        }
    }

    /// The never-ran delegation's record set (review fix 188-F3, review
    /// round extension): the delegation never started a child loop, so
    /// there is no start / usage face — the one lifecycle fact the session
    /// log CAN record is a terminal stop(ok:false) attributed to the
    /// spawn's own minted id. Both post-admission failure arms flush it
    /// through [`SubagentError::FailedWithRecords`] so the `task`-tool
    /// adapter writes it into the shared sink together with the failure:
    /// the queue-expiry arm (review fix 188-F3) and the composition-rejection
    /// arm (the review round fix — the identity is minted before the prefix
    /// composes, so without the record the spawn would vanish from the
    /// session tree).
    fn failure_stop_records(
        agent_name: &str,
        subagent_id: String,
        depth: u32,
        parent_call_id: Option<&str>,
        ts: chrono::DateTime<chrono::Utc>,
    ) -> Vec<Event> {
        let origin = Some(EventOrigin {
            subagent_id: subagent_id.clone(),
            agent_name: agent_name.to_owned(),
            depth,
            parent_call_id: parent_call_id.map(str::to_owned),
        });
        vec![Event {
            seq: 1,
            ts,
            turn_id: subagent_id.clone(),
            kind: EventKind::SubagentStop {
                subagent_id,
                ok: false,
            },
            origin,
        }]
    }

    /// The child's REAL composed prefix (review fix 187-F11/F21, spec-promise
    /// completion): the single source every face — the child loop's system
    /// prompt AND the fingerprint material — reads. The baseline + the spec's
    /// identity layer expand over the allow/deny-intersected, depth-filtered
    /// tool listing via [`crate::prompt::compose_system_prompt`] (the same
    /// composer the parent's prompt rides), so the fingerprint hashes the
    /// exact bytes the child's first round composes: the material cannot
    /// disagree with the prefix because they are the same value.
    ///
    /// The depth rides the tool face (`child_registry_at_depth` filters
    /// `task` by the single admission rule, review fix 187-F12) — same-name
    /// spawns at different depths over a non-default ceiling genuinely hash
    /// differently. Composition has two failure arms (review fix PR-6/D5β):
    /// an empty child registry with a custom identity degrades to the raw
    /// identity layer over a warn diagnostic — the legitimate
    /// pure-reasoning shape; an empty registry with NO identity fails the
    /// spawn with a typed error (the 158-forbidden prompt-less tool-less
    /// child). The composer's marker/empty-listing error degrades to the
    /// identity layer the same way, so the promised prefix never silently
    /// vanishes.
    /// The delegation's answer shape rides composition: a schema-carrying
    /// spawn composes against the SAME table (the refusal wrappers keep
    /// definitions byte-identical), so the fingerprint covers exactly what the
    /// child will see.
    fn compose_child_prefix_for(
        &self,
        spec: &SubagentSpec,
        depth: u32,
        answer_as_text: bool,
    ) -> Result<String, SubagentError> {
        let child_registry = self.child_registry_at_depth_for_answer(spec, depth, answer_as_text);
        // REQ-SHADOW-042-AGENTS: the identity body renders through the
        // protocol single source at spawn. An agent carries no skill
        // directory (the SKILL_DIR form rides verbatim); cwd / session id /
        // effort read the LIVE shared cells. No system prompt renders to the
        // empty default.
        let identity = spec
            .system_prompt
            .as_deref()
            .map(|body| {
                let session_id = self.context.session_id_snapshot();
                let effort = self.context.effort_snapshot();
                let variables = shadow_protocol::template_render::TemplateVariables {
                    skill_dir: None,
                    project_dir: &self.context.cwd().get(),
                    session_id: session_id.as_deref(),
                    effort: effort.as_deref(),
                    arguments: None,
                };
                shadow_protocol::template_render::render_template_variables(body, &variables)
            })
            .unwrap_or_default();
        let tool_pairs = crate::prompt::registry_tool_pairs(&child_registry);
        // Review fix PR-6/D5β: an empty child registry used to degrade
        // SILENTLY — `unwrap_or(identity)` plus the empty-prefix guard left
        // an identity-less child with no system prompt and no tools (the
        // 158-forbidden form), zero events, zero warnings. The shape is now
        // observable, and when no custom identity exists the spawn FAILS:
        // a prompt-less tool-less child loop can only idle. A custom
        // identity keeps the legitimate pure-reasoning shape alive (zero
        // tools by design, `spec.system_prompt` carrying the face).
        if tool_pairs.is_empty() {
            tracing::warn!(
                agent = %spec.name,
                "subagent spawn has an empty tool registry (allow/deny filtering left no tools); \
                 the spawn fails when the spec carries no system prompt"
            );
            if identity.is_empty() {
                return Err(SubagentError::Failed(format!(
                    "agent `{}` resolved to an empty tool registry and carries no system prompt — \
                     the spawn is rejected (contract 158 forbids the prompt-less tool-less child)",
                    spec.name
                )));
            }
        }
        let refs: Vec<(&str, &str)> = tool_pairs
            .iter()
            .map(|(n, d)| (n.as_str(), d.as_str()))
            .collect();
        // Review fix S-9 (contract 026, 2026-09-27; 2026-09-27 复审 F-3
        // 收紧): the task tool's description and schema point at the
        // available_agents listing — a child whose registry KEEPS the task
        // tool must see that listing in its only-latched prompt, or the
        // bound wording points at a section that does not exist. The gate
        // is the registry itself, not a re-derivation of one admission
        // arm: `child_registry_at_depth` already applied every filter
        // (the depth ceiling, spec allow/deny, main-agent-only), so any
        // arm that dropped `task` — the default max_depth=1 after D9, a
        // depth past the ceiling, or a spec whose allowlist omits it —
        // drops the listing with it. Rendered from THIS runtime's spec
        // table through the same `agents_listing_layer` single source the
        // parent face uses. The listing is session-stable (the spec table
        // is fixed at wiring), so the fingerprint material cannot drift
        // mid-session.
        let agent_pairs = if child_registry.get(TASK_TOOL_NAME).is_some() {
            self.spec_pairs_impl()
        } else {
            Vec::new()
        };
        let agent_refs: Vec<(&str, &str)> = agent_pairs
            .iter()
            .map(|(n, d)| (n.as_str(), d.as_str()))
            .collect();
        let agents_listing = crate::prompt::agents_listing_layer(&agent_refs);
        let cwd_path = self.context.cwd().get();
        let cwd = cwd_path.to_string_lossy();
        // Contract 232: the additional directories' instruction layer rides
        // AFTER the frozen snapshot — the 159/171 first-set-wins discipline
        // freezes the MAIN chain, the additive tail is runtime-extensible.
        // The empty-slot gate keeps a feature-less session byte-identical,
        // and an empty main chain takes the layer verbatim (2026-10-03
        // review F-22: no orphan blank line ahead of the additive tail).
        let frozen_context = self.context.project_context();
        let additional = self.context.additional_context().get();
        let project_context = if additional.is_empty() {
            frozen_context.to_owned()
        } else if frozen_context.is_empty() {
            additional
        } else {
            format!("{frozen_context}\n\n{additional}")
        };
        let project_context = project_context.as_str();
        // The definition body rides the composer's own content-layer slot
        // (the trusted-instructions layer, boundary-wrapped by the markers
        // like any injected text) — no side composition rule is invented.
        let layers = crate::prompt::PromptLayers {
            user_instructions: identity.as_str(),
            // 用户定夺·CC 对齐 (contract 023/159, 2026-09-27): the child
            // inherits the session's project-instruction snapshot — the
            // SAME assembly-time frozen string the parent prompt carries,
            // shared through the context slot (no per-spawn re-read, the
            // 158 snapshot discipline). CC's own shape: subagent contexts
            // include the claudeMd hierarchy by default, only read-only
            // built-ins opt out; a shadow child that edits and writes is
            // the acting-agent analog, so the drop rationale cannot apply.
            // Contract 232: the additional directories' layer rides after
            // it (the additive tail, never a rewrite of the frozen text).
            project_context,
            memory: "",
            skills: "",
            agents: agents_listing.as_str(),
            cwd: cwd.as_ref(),
            // The session-frozen local calendar day (review fix PR-3/D3,
            // review round hardening): the slot SHARED with the parent loop
            // — no live clock read per spawn, and the child's date matches
            // the parent's for the whole session even when the runtime was
            // wired before the parent composed across midnight.
            date: self.frozen_session_date(),
            environment: None,
        };
        // With a non-empty listing the bundled baseline composes. The
        // degraded arm exists for the shapes where the promised prefix does
        // not depend on composition at all: the empty-registry +
        // custom-identity face above, where the raw identity IS that prefix.
        //
        // It must NEVER hand back an EMPTY prefix (2026-10-22 review fix,
        // finding 3). A composition error on a non-empty registry with the
        // bundled baseline used to fall through here with
        // `identity == ""` (the default spec carries no `system_prompt`,
        // `SubagentSpec::new`), so `run_child`'s
        // `if !composed_prefix.is_empty()` skipped `set_system_prompt` and
        // the child ran its whole turn with a full tool table and NO system
        // prompt at all — the 158-forbidden prompt-less form, reached
        // silently and visible only as a `tracing::warn`. An identity-less
        // child whose composition failed now FAILS the spawn with the
        // composition error instead, the same typed shape the empty-registry
        // arm above already uses.
        // REQ-SHADOW-056: the child composes over the SAME baseline source the
        // parent froze into the shared slot — an operator-written identity and
        // its rules reach every generation. The listing still expands against
        // THIS child's registry, so a narrowed tool table stays truthful.
        let baseline = self.context.custom_baseline().map_or(
            crate::prompt::BaselineSource::Bundled,
            crate::prompt::BaselineSource::Custom,
        );
        let composed = crate::prompt::compose_system_prompt_with_capabilities(
            baseline,
            &layers,
            &refs,
            crate::prompt::CapabilityFacts::from_registry(&child_registry),
        );
        degrade_prefix_on_composition_error(&spec.name, composed, &identity)
    }

    /// The SINGLE child-loop construction path (shadow-148; the 2026-09-26
    /// context-face review consolidated the memory-side copies onto this
    /// free function — dream, extraction and the recall selector now share
    /// it): every child inherits the full boundary set — a matching
    /// auto-compactor at the resolved (window, output) pair, the output
    /// ceiling override, the window rebuild and the opt-in whole-turn
    /// timeout (riding the child as a TURN timeout — the contract-160
    /// layering face — never a per-call one). A bare `AgentLoop::new` at any call site would leave the
    /// child without compaction or any wall-clock bound: an unbounded loop
    /// with the iteration cap deleted (shadow-143). The budget builders
    /// commute (`AgentLoop::rebuild_budget`), so the application order
    /// below is narrative, not load-bearing.
    pub(crate) fn build_child_loop(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        context: Arc<ToolContext>,
        clock: Option<Arc<dyn Clock>>,
        boundary: &ChildBoundary,
    ) -> AgentLoop {
        let window = boundary
            .context_window
            .unwrap_or_else(|| provider.capability().context_window);
        let max_output = boundary
            .max_output_tokens
            .unwrap_or_else(|| provider.capability().max_output_tokens);
        // The production compactor rides the SAME provider Arc the child
        // streams on (contract 027 revision 2026-09-29): clone before `new`
        // consumes the handle.
        let summary_provider = Arc::clone(&provider);
        // The conversation identity the child's summary requests report
        // (REQ-SHADOW-050) is read BEFORE `context` moves into the loop. A
        // LIVE handle: the child context's cell may still be re-pointed.
        let request_session_identity = context.request_session_identity();
        let terminating: Vec<String> = registry
            .names()
            .into_iter()
            .filter(|name| {
                registry
                    .get(name)
                    .is_some_and(|tool| tool.terminates_round())
            })
            .collect();
        let mut child = AgentLoop::new(provider, registry, context);
        if let Some(clock) = clock {
            child = child.with_clock(clock);
        }
        child = child.with_compactor(
            Arc::new(crate::compaction::Compactor::with_provider(
                window,
                max_output,
                summary_provider,
                request_session_identity,
            )),
            crate::compaction::FileState::default(),
            None,
        );
        if boundary.max_output_tokens.is_some() {
            child = child.with_max_output_tokens(boundary.max_output_tokens);
        }
        if boundary.context_window.is_some() {
            child = child.with_context_window(window);
        }
        if let Some(turn_timeout) = boundary.turn_timeout {
            child = child.with_turn_timeout(turn_timeout);
        }
        // The mid-stream retry budget rides the SAME boundary set
        // (contract 216): the session resolved `provider.<active>.stream_max_retries`
        // once, and every child loop — task delegations and the memory-side
        // children alike — re-sends a stalled stream on that budget instead
        // of the loop's built-in default. `None` keeps the default (a bare
        // builder with no session limits resolved).
        if let Some(stream_max_retries) = boundary.stream_max_retries {
            child = child.with_stream_retry_budget(stream_max_retries);
        }
        // Round-terminating tools (2026-10-20): any tool in the CHILD's
        // registry that declares itself terminal ends the child's tool-round
        // loop once it reports success. The only such tool today is
        // `report_findings`, which is how a delegated reviewer delivers a
        // report and stops — the shadow equivalent of Claude Code's
        // `ReportFindings` closing a finder's run. Read from the registry
        // rather than a literal list so a tool's own declaration stays the
        // single source.
        if !terminating.is_empty() {
            child = child.with_round_terminating_tools(terminating);
        }
        child
    }

    /// The delegation face of [`Self::build_child_loop`]: the runtime's own
    /// provider and clock ride every spawned child.
    fn build_child_loop_with(
        &self,
        child_registry: Arc<ToolRegistry>,
        child_context: Arc<ToolContext>,
        boundary: &ChildBoundary,
    ) -> AgentLoop {
        Self::build_child_loop(
            Arc::clone(&self.provider),
            child_registry,
            child_context,
            Some(Arc::clone(&self.clock)),
            boundary,
        )
    }

    /// Drives the child loop under the spec's restrictions. `boundary` is
    /// the delegation's boundary set, passed through UNMODIFIED from the
    /// runtime (contract 208 revision): the run deadline it carries is the
    /// boundary's own opt-in whole-run clock — the queue wait is a
    /// separate limit and never deducts from it.
    #[expect(
        clippy::too_many_lines,
        reason = "the turn loop arms (success / cancelled / tool-only soft completion / failure) and the tool-only aggregate tail read as one contract narrative; splitting them would hide the harvest-vs-fail boundaries the reviews pinned (188-F1, 187-F10, 188-F4)"
    )]
    #[expect(
        clippy::too_many_arguments,
        reason = "each argument is one facet of the single delegation this private method drives (spec identity, user prompt, depth, the composed prefix hashed at admission, attribution origin, the records vec, the delegation boundary); a parameter struct would only re-list them one level down"
    )]
    async fn run_child(
        &self,
        spec: &SubagentSpec,
        prompt: &str,
        depth: u32,
        composed_prefix: String,
        answer_as_text: bool,
        origin: Option<&EventOrigin>,
        events: &mut Vec<Event>,
        child_mirror: &mut Option<Arc<std::sync::RwLock<Vec<Event>>>>,
        boundary: &ChildBoundary,
        run_log: Option<&Arc<std::sync::Mutex<ChildRunLog>>>,
    ) -> Result<String, SubagentError> {
        let child_registry =
            Arc::new(self.child_registry_at_depth_for_answer(spec, depth, answer_as_text));
        let child_context = Arc::new(self.child_context_for(spec, depth));
        let mut child = self.build_child_loop_with(child_registry, child_context, boundary);
        // Publish the child's producer-side mirror BEFORE any turn runs: the
        // cancelling side needs a handle to the in-flight turn's records,
        // which `run_turn` only returns on completion (contract 187
        // revision, 2026-10-19).
        *child_mirror = Some(child.events_mirror());
        // The composed prefix IS the child's system prompt (review fix
        // 187-F11): the identity layer rides the baseline composition the
        // parent's prompt uses, so the child's first-round bytes are the
        // exact bytes the fingerprint hashed. The child's prompt latches on
        // first write like any session prompt — one spawn, one composition.
        if !composed_prefix.is_empty() {
            child.set_system_prompt(composed_prefix);
        }
        child
            .inject(prompt)
            .map_err(|e| SubagentError::Failed(e.to_string()))?;
        let max_turns = spec.max_turns.unwrap_or(1);
        // The parent reads ONE bounded product (contract 208 text face,
        // contract 215 projection): the child's report — the delegation's
        // actual product — metered by the TEXT budget, plus the fresh-budget
        // tool-only fallback below (contract 097/113). The report derives
        // from a ZERO-COPY text projection (contract 215 text-only charge):
        // each round's text contributions are truncated through a borrowed
        // view — no per-round event clone — because the record faces (the
        // turn vec the harvest extends, the producer mirror the live relay
        // tails, the per-child run log the store diverts) keep the
        // full-fidelity events and nothing reads a capped payload or
        // reasoning stream anymore. The former payload and reasoning passes
        // charged only the injection clone after the 215 split, so their
        // truncations had no reader (the review finding this revision
        // fixes); the audit-real-world failure 215 fixed stays fixed —
        // records keep `arguments` and result texts verbatim no matter how
        // the wallet drains.
        let mut budgets = TailBudgets::new();
        let mut capped_final_text = String::new();
        // The fallback discriminator is the PRE-truncation event shape: did
        // the child produce ANY text delta at all? A text that the budget
        // later truncated is still "text produced" — re-reading the child's
        // full answer under a fresh budget for it would double-charge the
        // same bytes and push the combined parent-visible payload past the
        // cap (contract 105). Only a genuinely text-free (tool-only) child
        // falls back.
        let mut saw_text_delta = false;
        // The terminal delivery (2026-10-21): the result body of the last
        // SUCCESSFUL round-terminating call (`report_findings`). When present
        // it is the delegation's product, not the narration around it.
        let mut delivered: Option<String> = None;
        // STREAMING-GRANULARITY FORWARDING (contract 213 revision; tap form
        // 2026-10-21): a delegation must stream to the operator while its
        // first round is still thinking, not only when `run_turn` returns.
        // The emission tap observes every record the child emits — each
        // streamed fragment, each tool call — synchronously and in order,
        // and forwards it attributed. This replaces the 100ms mirror-scan
        // relay: the child mirror now folds fragments into whole blocks, so
        // a scan would re-offer a growing block on every tick. The tap
        // delivers each record exactly once by construction, which is why
        // the harvest faces below no longer live-send the turn tail.
        if let Some(origin) = origin {
            child = child.with_event_tap(self.forwarding_tap(origin));
        }
        // The delegation deadline (review fix 188-F4, contract 208
        // mechanism): the boundary's opt-in whole-run clock bounds the WHOLE
        // delegation, not each turn. Turn 1 rides the value armed in
        // `build_child_loop_with`; every LATER turn RE-ARMS the child loop's
        // own whole-turn timeout with the absolute deadline's remainder, so
        // an expiry runs the loop's finalization path (TurnCompleted{failure},
        // the classified Error event, the last_events retention) instead of
        // an external `tokio::time::timeout` dropping the run_turn future
        // mid-flight — that drop loses the turn's partial events, which only
        // land in last_events at the loop's own tail. The absolute anchor
        // keeps an N-turn child from escaping the boundary as N × budget.
        let deadline = boundary
            .turn_timeout
            .map(|limit| std::time::Instant::now() + limit);
        for _turn_index in 0..max_turns {
            if let Some(deadline) = deadline {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                child = child.with_turn_timeout(remaining);
            }
            // The run log grows WHILE the turn streams (contract 213 live
            // view): a ticker lands the child mirror's closed blocks every
            // window, the turn end lands the rest — open block included.
            let mirror = child.events_mirror();
            let ticker =
                run_log.map(|log| spawn_run_log_ticker(Arc::clone(log), Arc::clone(&mirror)));
            let turn_outcome = child.run_turn().await;
            drop(ticker);
            if let Some(log) = run_log
                && let Ok(mut log) = log.lock()
            {
                log.land(&mirror, true);
                log.next_turn();
            }
            match turn_outcome {
                Ok(mut turn_events) => {
                    if turn_events
                        .iter()
                        .any(|e| matches!(&e.kind, EventKind::TextDelta { .. }))
                    {
                        saw_text_delta = true;
                    }
                    if let Some(body) = terminal_delivery(&turn_events, &child).await {
                        delivered = Some(body);
                    }
                    // Field-level attribution (contract 187): every child
                    // event carries the spawn's origin record AND the
                    // subagent id as its turn id — the runtime normalizes
                    // the child's internal turn id (`turn-1`, `turn-2`, …)
                    // to the spawn's own identity over the child's payload.
                    Self::attribute_tail(&mut turn_events, origin);
                    // The report accumulates a zero-copy text projection of
                    // the round (contract 215): each contribution is charged
                    // and truncated through a borrowed slice — the bytes are
                    // charged exactly once, and the record vec is never
                    // cloned or mutated. The dual-form accessor (contract
                    // 155) keeps the projection valid whichever form the
                    // stream carries.
                    let mut round_truncated = false;
                    // Contract 216 revision: the stalled attempt's partial
                    // text is abandoned (the regenerated reply IS the
                    // product) — the projection skips it so the parent sees
                    // exactly the child's actual reply and the report budget
                    // is charged only for the bytes that are the answer.
                    let abandoned = shadow_protocol::abandoned_stream_indices(&turn_events);
                    for (event_index, event) in turn_events.iter().enumerate() {
                        if abandoned.contains(&event_index) {
                            continue;
                        }
                        if let Some(text) = event.kind.streamed_text() {
                            let (kept, truncated) = budgets.take_report_text(text);
                            round_truncated |= truncated;
                            capped_final_text.push_str(kept);
                        }
                    }
                    if round_truncated {
                        // The once-per-delegation marker rides the first
                        // truncating round's tail — byte-identical to the
                        // former clone's last-text-event placement, because
                        // only text contributions reach the accumulator
                        // (contract 209 single-marker clause).
                        budgets.place_truncation_marker(&mut capped_final_text);
                    }
                    // Live forwarding (contract 187, review fix 187-F7 /
                    // 188-F6): the harvested, attributed, capped tail hits
                    // the live channel as a contiguous unit so the parent
                    // loop forwards it while the delegation is still
                    // running. Seqs are normalized FIRST (review fix
                    // 187-F20): the child's per-turn restart-at-1 series
                    // collided with the produced vec's own len+1 series,
                    // and the parent's live dedup key rides the (subagent
                    // id, seq) pair.
                    Self::renumber_tail(&mut turn_events, events);
                    events.extend(turn_events);
                    // A successful round-terminating delivery IS the
                    // delegation's product: driving the remaining max_turns
                    // would re-send a finished history and let a later
                    // turn's error (an EmptyResponse after text) discard the
                    // delivered report as a failure.
                    if delivered.is_some() {
                        break;
                    }
                }
                Err(LoopError::Cancelled) => {
                    // The child loop observed the interrupt between its own
                    // turns (contract 187-F10): harvest what the already-
                    // completed turns produced instead of discarding them —
                    // the same recovery face the EmptyResponse arm uses.
                    // The runtime's select result completes the record set
                    // with the error + stop(ok:false) records downstream.
                    let mut tail: Vec<Event> = child.last_events().to_vec();
                    Self::attribute_tail(&mut tail, origin);
                    Self::renumber_tail(&mut tail, events);
                    events.extend(tail);
                    return Err(SubagentError::Cancelled);
                }
                Err(error @ LoopError::EmptyResponse) if !saw_text_delta => {
                    // A text-free (tool-only) child that stops requesting
                    // tools ends its turn as EmptyResponse (no text, no tool
                    // calls — contract 044): that is a SOFT completion, not
                    // a failure. The child's product is its tool results,
                    // which the aggregation below turns into the parent-
                    // visible answer (contract 113; shadow-143 moved this
                    // trigger here from the deleted iteration ceiling). The
                    // failed turn's Error event is NOT replayed — the soft
                    // completion reports ok=true — and the turn's real
                    // events (tool calls/results) are recovered from the
                    // error-path view.
                    let mut tail: Vec<Event> = child
                        .last_events()
                        .iter()
                        .filter(|e| !matches!(&e.kind, EventKind::Error { .. }))
                        .cloned()
                        .collect();
                    Self::attribute_tail(&mut tail, origin);
                    // Zero-product discrimination (shadow-148): an EMPTY
                    // first phase is a provider failure or silent refusal,
                    // not quiet completion — the old iteration cap used to
                    // prove the child had worked; without it the product
                    // check is that proof. Such a turn fails the delegation.
                    let productive = tail.iter().any(|e| {
                        matches!(
                            &e.kind,
                            EventKind::ToolResult { .. } | EventKind::ToolCall { .. }
                        )
                    });
                    if !productive {
                        return Err(SubagentError::Failed(error.to_string()));
                    }
                    Self::renumber_tail(&mut tail, events);
                    events.extend(tail);
                    // Soft completion TERMINATES the delegation (the break
                    // shadow-148 restored): driving the finished child
                    // through the remaining max_turns re-sends a history
                    // whose tail is this turn's injected failure marker
                    // and lets a late text flip the parent-visible product.
                    break;
                }
                Err(error) => {
                    // Any other child failure aborts the delegation — a
                    // text-producing child going empty is a genuine failure
                    // (contract 044), not a completion. Contract 208
                    // extends the 187 interrupt-harvest guarantee here: the
                    // failed turn's already-produced events are retained by
                    // the loop's finalization (last_events, the error-path
                    // view) and are harvested so the SubagentUsage rollup
                    // reports the REAL rounds/tokens instead of a rounds:0
                    // fiction. The Error event stays in the tail — the
                    // failure reason must be visible on the live face, and
                    // it already persists for subagent origins.
                    let mut tail: Vec<Event> = child.last_events().to_vec();
                    Self::attribute_tail(&mut tail, origin);
                    Self::renumber_tail(&mut tail, events);
                    events.extend(tail);
                    return Err(SubagentError::Failed(error.to_string()));
                }
            }
        }
        if let Some(body) = delivered {
            // The delivery is metered by a FRESH budget at the report size
            // (the contract-097 independent-budget face): the narration it
            // replaces is never returned, so its charge must not shrink it.
            let mut independent = ResultBudget::with_cap(SUBAGENT_TEXT_TOKEN_CAP);
            // A cut delivery must SAY it was cut (2026-10-22 review fix,
            // contract 208's marker clause). This path used to truncate
            // silently, so an oversized `report_findings` payload reached the
            // parent as a JSON array broken mid-element, presented as the
            // delegation's complete product — the parent had no way to know
            // findings were missing.
            let (capped, truncated) = independent.take_owned(body);
            return Ok(if truncated {
                format!("{capped}{TEXT_TRUNCATION_MARKER}")
            } else {
                capped
            });
        }
        if !saw_text_delta {
            // A tool-only child produced no text deltas: the final text is
            // the aggregate of its tool results (the child's actual product).
            // Since the 215 revision the records hold full-fidelity results,
            // and the aggregate is bounded by a FRESH independent budget —
            // charged once here — so the result still reaches the parent
            // within the payload ceiling no matter how much the records
            // carry (contract 097/113). The child's assistant message
            // content is NOT a fallback source: it is only ever populated by
            // TextDelta accumulation, so on this branch it is always empty
            // (contract 113 dead-source regression).
            let parts: Vec<String> = events
                .iter()
                .filter_map(|event| match &event.kind {
                    EventKind::ToolResult { reference, .. } => Some(reference.display_text()),
                    _ => None,
                })
                .collect();
            let mut independent = ResultBudget::new();
            return Ok(independent.cap_string(parts.join("\n")));
        }
        Ok(capped_final_text)
    }

    /// Field-level attribution (contract 187): every child event carries the
    /// spawn's origin record AND the subagent id as its turn id — the
    /// child's internal turn counter (`turn-1`, `turn-2`, …) would collide
    /// with the parent session's own turn ids, so the runtime normalizes
    /// the id here (the drain-era overwrite this replaces stamped the
    /// PARENT's id over the child's lifecycle records; this stamps the
    /// child's OWN identity over the child's payload). The single
    /// attribution face for every tail the runtime harvests.
    ///
    /// Real nesting (review fix 188-F5 / 187-F4): events that ALREADY carry
    /// an origin — the records of a grandchild spawn the child delegated
    /// to — keep their own identity. Stamping the child's origin over them
    /// would collapse the spawn tree back into the positional inference the
    /// contract-187 drain rewrite just removed.
    fn attribute_tail(tail: &mut [Event], origin: Option<&EventOrigin>) {
        for event in tail {
            if event.origin.is_some() {
                continue;
            }
            if let Some(origin) = origin {
                event.turn_id.clone_from(&origin.subagent_id);
                // Review fix 187-F25: one clone, not a temporary-shaped
                // double allocation per attributed event.
                event.origin = Some(origin.clone());
            }
        }
    }

    /// Normalizes a harvested child tail's seqs against the produced vec
    /// (review fix 187-F20): each child turn restarts its seqs at 1, which
    /// collided with the produced vec's own len+1 series (start seq 1,
    /// first payload seq 1, …). The parent loop's live dedup key rides the
    /// record-identity fingerprint (2026-09-25 review revision AG-7 —
    /// attribution + ts + payload, face-invariant; the seq is deliberately
    /// NOT keyed because the relay face sees the child's per-turn series
    /// while this renumbering assigns the spawn's series).
    /// Runs AFTER [`Self::attribute_tail`] and BEFORE the first
    /// `live_send` of the tail, so every face (live forward and drain)
    /// sees the same seq for the same record. The runtime's own lifecycle
    /// records allocate through the same [`crate::agent::next_seq`] — one
    /// counter per produced vec, no second series.
    fn renumber_tail(tail: &mut [Event], produced: &[Event]) {
        for (count, event) in (produced.len()..).zip(tail.iter_mut()) {
            event.seq = crate::agent::next_seq_at(count);
        }
    }
}

/// The result body of the last successful round-terminating call in one
/// child turn (2026-10-21: the delegated finder's `report_findings`).
async fn terminal_delivery(turn: &[Event], child: &crate::agent::AgentLoop) -> Option<String> {
    let reference = turn.iter().rev().find_map(|event| match &event.kind {
        EventKind::ToolResult {
            ok: true,
            tool_name: Some(tool),
            reference,
            ..
        } if child.terminates_round(tool) => Some(reference),
        _ => None,
    })?;
    Some(delivery_text(reference).await)
}

/// The delivered body of a round-terminating result. A report large enough
/// to spill must reach the parent as its content, not as the
/// `[result spilled to …]` face: the spill file is read back, bounded well
/// above what the caller's `SUBAGENT_TEXT_TOKEN_CAP` budget keeps, so the
/// read never costs more than the cap can use. An unreadable spill falls
/// back to the reference face.
///
/// Two properties are load-bearing (2026-10-22 review fixes):
///
/// - The read is ASYNC. This runs on the delegation's async loop, and a cold
///   or network-backed spill path could block a tokio worker for hundreds of
///   milliseconds on every completion, stalling the parent's streaming and
///   every sibling child sharing that worker.
/// - The text is SANITIZED through the same chokepoint every other spill
///   read-back uses. `raw_spill_outcome` deliberately writes RAW bytes
///   because the read-back owns the pipeline; skipping it here would inject
///   untrusted external content at parent privilege, which is the surface
///   contract 033 exists to close. Today's only round-terminating tool
///   (`report_findings`) declares `external_output: false`, so the hole is
///   latent — but nothing is armed to keep a future one out.
async fn delivery_text(reference: &shadow_protocol::ToolResultRef) -> String {
    let shadow_protocol::ToolResultRef::Spilled { path } = reference else {
        return reference.display_text();
    };
    // 4 bytes per char covers any UTF-8 scalar; 4 chars per token is the
    // pipeline's Latin estimate, so this bound always exceeds the cap.
    let limit = u64::try_from(SUBAGENT_TEXT_TOKEN_CAP)
        .unwrap_or(u64::MAX)
        .saturating_mul(16);
    let local = crate::toolkit::file_url_path(path);
    let read = async {
        let file = tokio::fs::File::open(local.as_ref()).await.ok()?;
        let mut buffer = Vec::new();
        file.take(limit).read_to_end(&mut buffer).await.ok()?;
        Some(buffer)
    }
    .await;
    match read {
        Some(bytes) => {
            // The canonical pipeline (contract 033): idempotent by the
            // wrapped-shape guard, so a delivery that is already wrapped is
            // not wrapped twice.
            shadow_sanitize::sanitize_for_model_context(&String::from_utf8_lossy(&bytes))
        }
        None => reference.display_text(),
    }
}

/// Lands everything an interrupted child's mirror still holds — the open
/// block included — into its run log.
fn land_whole(
    run_log: Option<&Arc<std::sync::Mutex<ChildRunLog>>>,
    mirror: Option<&std::sync::RwLock<Vec<Event>>>,
) {
    if let (Some(log), Some(mirror)) = (run_log, mirror)
        && let Ok(mut log) = log.lock()
    {
        log.land(mirror, true);
    }
}

/// Writes the closing lifecycle rows (error, usage, stop) a finished
/// delegation appended past `lifecycle_start`, then waits until the run log
/// holds them: the log is complete when the delegation returns. The lock is
/// released before the await (a std guard must not cross it). Hands the
/// outcome back unchanged.
///
/// The lifecycle append runs on the BLOCKING POOL, not inline: a lifecycle
/// batch is `must_land`, so [`ChildRunLog::lifecycle`] polls its queue with a
/// blocking `std::thread::sleep` for up to `LIFECYCLE_SEND_BUDGET`. Called
/// directly from this async fn — while holding a `std::sync::Mutex` — that
/// parks a tokio worker for the whole wait and holds a lock across it. The
/// blocking pool is the only correct home for a blocking, lock-holding call.
async fn close_run_log(
    run_log: Option<&Arc<std::sync::Mutex<ChildRunLog>>>,
    finished: Result<(Vec<Event>, String), SubagentError>,
    lifecycle_start: usize,
) -> Result<(Vec<Event>, String), SubagentError> {
    let (Ok((records, _)) | Err(SubagentError::FailedWithRecords { records, .. })) = &finished
    else {
        return finished;
    };
    let Some(log) = run_log else {
        return finished;
    };
    let log = Arc::clone(log);
    let tail: Vec<Event> = records.get(lifecycle_start..).unwrap_or_default().to_vec();
    let appended = tokio::task::spawn_blocking(move || {
        let mut guard = shadow_protocol::lock::lock(&log);
        guard.lifecycle(&tail);
        guard.sink()
    })
    .await;
    if let Ok(sink) = appended {
        sink.flush().await;
    }
    finished
}

/// The child's run-log path, when the delegation was attributed enough to have
/// one. Split from [`Self::run_gated`] so the transcript naming costs that
/// function no lines.
fn run_log_path(
    run_log: Option<&Arc<std::sync::Mutex<ChildRunLog>>>,
    subagent_id: &str,
) -> Option<std::path::PathBuf> {
    run_log.and_then(|log| shadow_protocol::lock::lock(log).path_for(subagent_id))
}

/// Appends the child's run-log path to a FAILED delegation's message.
///
/// A delegation that dies inside the child loop (a provider error, an
/// interrupt, the whole-run clock) leaves its full transcript on disk even
/// though its final answer never arrives. Naming that file turns "the child
/// failed" into an actionable statement: the caller can read exactly what the
/// child produced before it died — which is how a review finder's twelve
/// findings were recovered after its final `report_findings` call was cut
/// mid-stream.
///
/// Only a `Some` path on the failure arm is annotated. A success carries no
/// pointer (its answer IS the deliverable), and an unattributed spawn never
/// writes a run log, so it must not name a file that does not exist.
fn attach_transcript_pointer(
    finished: Result<(Vec<Event>, String), SubagentError>,
    transcript: Option<std::path::PathBuf>,
) -> Result<(Vec<Event>, String), SubagentError> {
    let (Some(path), Err(_)) = (transcript, &finished) else {
        return finished;
    };
    // Only a path the writer actually produced is worth naming: a store that
    // refused the rows leaves nothing to read, and pointing at it would be
    // worse than silence.
    if !path.exists() {
        return finished;
    }
    let pointer = format!("full transcript: {}", path.display());
    match finished {
        // `finished` is known to be Err here: the `let ... else` above took
        // the only Ok path out.
        Ok(_) => finished,
        Err(SubagentError::FailedWithRecords { records, error }) => {
            Err(SubagentError::FailedWithRecords {
                records,
                error: format!("{error}\n{pointer}"),
            })
        }
        Err(other) => Err(SubagentError::Failed(format!("{other}\n{pointer}"))),
    }
}

/// The run-log window ticker (contract 213 live view): lands the child
/// mirror's closed blocks once per window while a child turn streams. The
/// guard aborts it on every exit path of the turn.
fn spawn_run_log_ticker(
    log: Arc<std::sync::Mutex<ChildRunLog>>,
    mirror: Arc<std::sync::RwLock<Vec<Event>>>,
) -> AbortOnDrop {
    AbortOnDrop(tokio::spawn(async move {
        let mut ticker = tokio::time::interval(RUN_LOG_WINDOW);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if let Ok(mut log) = log.lock() {
                log.land(&mirror, false);
            }
        }
    }))
}

/// One live delegation's stop flag plus the binding facts a presentation
/// surface renders (2026-10-22). Held in the runtime's stop table for the
/// delegation's whole life.
#[derive(Debug)]
struct StopEntry {
    flag: Arc<std::sync::atomic::AtomicBool>,
    /// Wake-up edge for `flag`: a per-delegation stop is fired from another
    /// task, and the child's cancel arm parks on it. Without the edge the arm
    /// re-armed a 50 ms timer for the whole of every child's life.
    notify: Arc<tokio::sync::Notify>,
    /// The agent definition name the child spawned from (the row's label).
    agent_name: String,
    /// The spawning `task` tool call's correlation id: the parent card key.
    parent_call_id: Option<String>,
    /// When the child was admitted (the row's elapsed anchor).
    started_at: chrono::DateTime<chrono::Utc>,
}

/// A still-running delegation, as the operator-facing surfaces read it.
///
/// Deliberately its own type rather than a wider `stop flag` tuple: the
/// presentation layer must never be able to touch the cancel plane, and the
/// binding facts are exactly what the background band needs to render a row
/// without any event ever arriving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningDelegation {
    /// The runtime-minted child id — the key `stop_subagent` accepts.
    pub subagent_id: String,
    /// The agent definition name (the row's label).
    pub agent_name: String,
    /// The spawning `task` call's id (binds the row to its parent card).
    pub parent_call_id: Option<String>,
    /// The admission instant (the row's elapsed anchor).
    pub started_at: chrono::DateTime<chrono::Utc>,
}

/// A round-terminating tool seen by a schema-carrying delegation.
///
/// The definition is passed through UNCHANGED, so the child's wire tool table
/// stays byte-identical to the parent's (trimming it would fork the request's
/// `tools` section and cold-prefill the whole session prefix — the core
/// contract's boundary). Only `run` refuses, and `terminates_round` reports
/// `false` so a call can never end the loop: the delegation owes the caller a
/// TEXT answer for the schema to validate, and a successful delivery would
/// end the child before it could produce one.
///
/// The same execution-layer shape `memory::ChildDeniedTool` established.
#[derive(Debug)]
struct TerminalDeliveryRefusal {
    inner: Arc<dyn Tool>,
}

impl Tool for TerminalDeliveryRefusal {
    fn definition(&self) -> &crate::toolkit::ToolDefinition {
        self.inner.definition()
    }

    fn terminates_round(&self) -> bool {
        false
    }

    fn run<'a>(
        &'a self,
        _ctx: &'a crate::toolkit::ToolContext,
        _args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<crate::toolkit::ToolOutput, crate::toolkit::ToolError>>
    {
        Box::pin(async move {
            Ok(crate::toolkit::ToolOutput::error(format!(
                "`{}` is not available in this delegation: it was dispatched with a `schema`, \
                 so the answer must be the final TEXT message (the caller validates that text). \
                 A delivery tool would end the run before any text existed. Answer in prose/JSON \
                 as your final message instead.",
                self.inner.definition().name
            )))
        })
    }
}

/// Removes one delegation's stop entry when the drive loop leaves, whatever
/// path it takes (2026-10-20). A drop guard rather than a trailing call: the
/// drive function has several early returns (admission failure, composition
/// rejection, cancellation, child error) and a manual removal would have to
/// be repeated at each, where a missed one leaves an id that reports as
/// still stoppable.
struct StopGuard<'a> {
    runtime: &'a SubagentRuntime,
    subagent_id: String,
}

impl Drop for StopGuard<'_> {
    fn drop(&mut self) {
        self.runtime.retire_stop(&self.subagent_id);
    }
}

/// How an admitted child's drive loop ended (2026-10-20): a completed child
/// needs no mirror harvest (its records are already in the produced vec),
/// while either interrupt drains what the in-flight turn left behind.
enum Exit {
    Done(Result<String, SubagentError>),
    Interrupted(SubagentError),
}

/// The single 1000-token result budget shared by every surface a subagent
/// result reaches in the parent: event payloads of all kinds (text deltas,
/// tool arguments, tool results, error messages) and the injected final
/// text. Text past the remaining budget is truncated; the cap reserves
/// wrapper tokens so the parent's surrounding framing stays within budget.
///
/// Accounting is CJK-weighted (contract 097): the budget is measured in
/// TOKENS via [`estimate_tokens`] / [`fit_tokens`], not raw chars, so a
/// pure-CJK child result is metered at 1 token/char and cannot overrun the
/// 1000-token cap ~4x the way a fixed chars/4 rule allowed.
#[derive(Debug)]
struct ResultBudget {
    remaining_tokens: u64,
}

impl ResultBudget {
    /// The payload budget (contract 208): `RESULT_TOKEN_CAP - reserve`
    /// tokens for tool results, call arguments and error messages.
    fn new() -> Self {
        Self::with_cap(RESULT_TOKEN_CAP)
    }

    /// A budget with an explicit cap, minus the wrapper reserve (contract
    /// 208): the text face builds one with [`SUBAGENT_TEXT_TOKEN_CAP`].
    fn with_cap(cap_tokens: usize) -> Self {
        Self {
            remaining_tokens: cap_tokens.saturating_sub(WRAPPER_RESERVE_TOKENS) as u64,
        }
    }

    /// Takes text through the budget, truncating to what remains (on a char
    /// boundary, CJK-weighted) and decrementing the budget by the KEPT
    /// prefix's token cost — never double-charging bytes already charged.
    /// Returns true when any characters were dropped (contract 208: the
    /// text pass uses this to place the truncation marker).
    fn take(&mut self, text: &mut String) -> bool {
        let (kept, truncated) = self.take_view(text);
        if truncated {
            *text = kept.to_owned();
        }
        truncated
    }

    /// Zero-copy view of [`Self::take`]: computes the same kept prefix and
    /// the same charge, but returns it as a borrowed slice instead of
    /// mutating an owned String — the report projection (contract 215)
    /// accumulates these views and clones no event payload. The 209 floor
    /// variant died with the payload face: records keep error messages in
    /// full and nothing reads a capped clone anymore.
    fn take_view<'a>(&mut self, text: &'a str) -> (&'a str, bool) {
        let available = self.remaining_tokens;
        if available == 0 {
            return ("", !text.is_empty());
        }
        let (fit_chars, kept_tokens) = fit_tokens(text, available);
        let truncated = text.chars().count() > fit_chars;
        let kept = if truncated {
            // Byte index of the fit_chars-th char: the same char-boundary
            // cut `take` collects, without the owned String.
            text.char_indices()
                .nth(fit_chars)
                .map_or(text, |(index, _)| &text[..index])
        } else {
            text
        };
        self.remaining_tokens = self.remaining_tokens.saturating_sub(kept_tokens);
        (kept, truncated)
    }

    /// Caps an owned string and reports whether anything was dropped
    /// (2026-10-22 review fix): the delivered-report path must be able to
    /// append the contract-208 truncation marker, which `cap_string` hid.
    fn take_owned(&mut self, text: String) -> (String, bool) {
        let mut owned = text;
        let truncated = self.take(&mut owned);
        (owned, truncated)
    }

    /// Caps a standalone result string through this budget (used for the
    /// independent tool-only-turn fallback, never for the event-derived final
    /// text — that path is charged once already, contract 097).
    fn cap_string(&mut self, text: String) -> String {
        let mut owned = text;
        self.take(&mut owned);
        owned
    }
}

/// The per-delegation report budget (contract 208 text face). The payload
/// and reasoning faces were removed by the 215 record/injection split:
/// records keep full-fidelity results, arguments and reasoning, and the
/// parent-visible surface is the text report plus the fresh-budget
/// tool-only fallback (contract 097/113), so nothing reads a capped
/// payload or reasoning stream anymore. The wallet keeps first claim on
/// the report — the property the 208 revision of the unified 097
/// accounting introduced.
#[derive(Debug)]
pub(crate) struct TailBudgets {
    text: ResultBudget,
    /// The truncation marker is placed at most ONCE per delegation
    /// (contract 209): the first text-budget exhaustion marks the cut;
    /// later text the budget drops stays unmarked, so the injected report
    /// never carries two markers that would read as two separate cuts.
    marker_placed: bool,
}

impl TailBudgets {
    fn new() -> Self {
        Self {
            text: ResultBudget::with_cap(SUBAGENT_TEXT_TOKEN_CAP),
            marker_placed: false,
        }
    }

    /// Charges one report text contribution through the text wallet
    /// (contract 208 text pass): truncates to what the wallet still pays
    /// (CJK-weighted, on a char boundary) and returns the KEPT prefix as a
    /// borrowed slice, so the report derivation clones nothing and the
    /// record face is never touched. Returns true when any characters were
    /// dropped — the caller places the truncation marker at the round tail.
    fn take_report_text<'a>(&mut self, text: &'a str) -> (&'a str, bool) {
        self.text.take_view(text)
    }

    /// Places the truncation marker at most once per delegation (contract
    /// 209) at the tail of the report accumulator. Only text contributions
    /// reach the accumulator, so this tail placement is byte-identical to
    /// the former clone's last-text-event placement.
    fn place_truncation_marker(&mut self, report: &mut String) {
        if !self.marker_placed {
            report.push_str(TEXT_TRUNCATION_MARKER);
            self.marker_placed = true;
        }
    }
}

/// Adapts [`SubagentRuntime`] to the `task` tool's [`SubagentRunner`] slot,
/// routing the spawn by agent name and capping the result.
#[derive(Debug)]
pub struct TaskRunner {
    runtime: Arc<SubagentRuntime>,
    events: Arc<std::sync::Mutex<Vec<Event>>>,
    /// Delegations started in the background that have finished and not yet
    /// been drained by the host (2026-10-19). The queue is what makes a
    /// detached spawn observable: the `task` tool returns a handle, and the
    /// result arrives here instead of on the tool result. `Arc` so a bare
    /// runtime can hand the same queue to every depth wrapper.
    completions: Arc<std::sync::Mutex<Vec<crate::toolkit::DelegationCompletion>>>,
    /// How many detached children are still running (2026-10-19). A
    /// turn-driven host (run) uses this to decide whether it must drive
    /// another turn before exiting: a completion queue alone cannot tell
    /// "nothing finished yet" from "everything finished".
    pending: Arc<std::sync::atomic::AtomicUsize>,
    /// The idle-wake source for background completions (2026-10-19): the host
    /// arms one arm on this notify, so a finished delegation starts a turn
    /// instead of waiting for the operator's next keystroke. `None` for bare
    /// runtimes (no host to wake).
    completion_notify: Option<Arc<tokio::sync::Notify>>,
    /// The nesting depth THIS runner's spawns run at (contract 187): the
    /// root runner spawns at depth 1; a depth-2 child's `task` tool gets a
    /// runner spawned via [`TaskRunner::at_depth`] so a grandchild's origin
    /// record carries depth 2.
    depth: u32,
    /// The unattended `completion → follow-up turn` chain counter (C2): how
    /// many consecutive turns the completion queue drove without an operator
    /// submission. Shared by `Arc` so every depth wrapper of one session
    /// counts against the same chain — a grandchild's completion re-entering
    /// the parent is the same loop as a child's.
    completion_chain: Arc<std::sync::atomic::AtomicU32>,
}

impl TaskRunner {
    /// Wraps a runtime at the root depth (1).
    #[must_use]
    pub fn new(runtime: Arc<SubagentRuntime>) -> Self {
        Self::at_depth(runtime, 1)
    }

    /// The wrapped runtime handle (2026-09-25 review revision AG-1;
    /// 2026-09-26 review fix — test-only face): assembly guards verify what
    /// the PRODUCTION base context carries by driving `child_context_for`
    /// through this handle — the runner alone cannot answer field-level
    /// inheritance questions. `cfg(test)` + `pub(crate)`: the only consumer
    /// is the in-crate guard test, so the internal handle never joins the
    /// crate's public contract surface.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn runtime(&self) -> Arc<SubagentRuntime> {
        Arc::clone(&self.runtime)
    }

    /// Wraps a runtime at an explicit depth (contract 187): a depth-2 child
    /// loop's subagent slot receives this runner so its own spawns record
    /// `depth = 2` in their origin records. Every wrapper installs the
    /// runtime's self-handle (review fix 188-F5 / 187-F4) so composed child
    /// contexts can hand out live same-runtime runners — real nesting. The
    /// FIRST wrapper wins: every depth handout shares the one runtime, so
    /// the handle is the same object no matter which wrapper installed it.
    #[must_use]
    pub fn at_depth(runtime: Arc<SubagentRuntime>, depth: u32) -> Self {
        // Install the self-handle only once; a second `at_depth` on the same
        // runtime shares the one handle (the comment above: "every depth
        // handout shares the one runtime"), so a failed `set` on a repeat
        // call is expected, not an error to bury.
        let _ = runtime.self_handle.set(Arc::downgrade(&runtime));
        Self {
            runtime,
            events: Arc::new(std::sync::Mutex::new(Vec::new())),
            completions: Arc::new(std::sync::Mutex::new(Vec::new())),
            pending: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            completion_notify: None,
            depth,
            completion_chain: Arc::new(std::sync::atomic::AtomicU32::new(0)),
        }
    }

    /// Arms the idle-wake source a host uses to turn a finished background
    /// delegation into a turn (2026-10-19). Without it the completion still
    /// lands in the queue and is drained at the host's next boundary; with it
    /// the host is woken immediately.
    #[must_use]
    pub fn with_completion_notify(mut self, notify: Arc<tokio::sync::Notify>) -> Self {
        self.completion_notify = Some(notify);
        self
    }

    /// Drains the lifecycle events produced by completed spawns.
    #[must_use]
    pub fn take_events(&self) -> Vec<Event> {
        let mut events = shadow_protocol::lock::lock(&self.events);
        std::mem::take(&mut *events)
    }

    /// Test-only access to the wrapped runtime, so the production wiring test
    /// can assert the default spec is registered (contract 101).
    #[cfg(test)]
    pub(crate) fn runtime_for_test(&self) -> &SubagentRuntime {
        &self.runtime
    }

    /// Installs the parent's cancel flag into the wrapped runtime (contract
    /// 188 wiring): the assembly calls this once after the loop minted its
    /// flag. Later calls are no-ops (the first flag wins) — wiring runs
    /// before any spawn, so the slot is always free when it matters.
    pub fn install_cancel_flag(&self, signal: crate::agent::CancelSignal) {
        let _unused = self.runtime.cancel_flag.set(signal);
    }

    /// Installs the parent loop's date slot into the wrapped runtime
    /// (review round fix): the assembly calls this once after the loop
    /// exists; see [`SubagentRuntime::install_session_date_slot`].
    pub fn install_session_date_slot(&self, slot: crate::agent::SessionDateSlot) {
        self.runtime.install_session_date_slot(slot);
    }
}

impl SubagentRunner for TaskRunner {
    /// Delegates to the runtime's swap slot (contract 228): in-flight
    /// children keep their spawn-time copies; the next spawn resolves the
    /// new catalogue.
    fn swap_specs(&self, specs: Vec<SubagentSpec>) {
        self.runtime.set_specs(specs);
    }

    fn specs_snapshot(&self) -> Vec<SubagentSpec> {
        self.runtime.specs()
    }

    /// The capability implementation: derives the child through the SAME
    /// `child_context_for` path a real spawn takes. The 124-R7 guard
    /// (subagent N-2, 批4c1) consumes it through the wired context's
    /// `subagent` slot so the production constructor's full-copy base is
    /// what the observed child reflects — reverting to a whitelist turns
    /// the guard red.
    fn inherited_child_context(&self, spec: &SubagentSpec, depth: u32) -> Option<ToolContext> {
        Some(self.runtime.child_context_for(spec, depth))
    }

    /// The parent loop drains lifecycle events through this hook after the
    /// `task` tool completes, so `subagent_start` / `subagent_stop` reach the
    /// session event stream.
    fn drain_events(&self) -> Vec<Event> {
        self.take_events()
    }

    /// The live-forward receiver (contract 187, review fix 187-F7 /
    /// 188-F6), served by the ROOT wrapper only: a depth-2 child's own tool
    /// segment must not re-arm the shared channel — its events flow to the
    /// parent's select through the same channel the root segment opened.
    fn take_live_receiver(&self) -> Option<tokio::sync::mpsc::Receiver<Event>> {
        if self.depth != 1 {
            return None;
        }
        self.runtime.take_live_receiver_impl()
    }

    /// The model-visible spec catalogue (contract 164 review fix F1) — the
    /// same table `run` dispatches against.
    fn spec_pairs(&self) -> Vec<(String, String)> {
        self.runtime.spec_pairs_impl()
    }

    /// Starts a delegation that outlives the tool call (2026-10-19). The
    /// child runs on the tokio runtime; its result lands on the completion
    /// queue and wakes the host. Nothing about the child changes — the same
    /// runtime, boundary, cancel flag and record harvest as the blocking
    /// path — only WHO awaits it.
    ///
    /// Depth wrappers never detach (2026-10-19 review fix): a child's `task`
    /// tool runs on a runner built by [`TaskRunner::at_depth`], whose queue
    /// and wake source have no consumer — a detached grandchild would report
    /// into a vec nobody drains, which is the orphan face this whole entry
    /// point exists to remove. Returning `None` makes the tool fall back to
    /// its blocking path, so the grandchild's result still reaches the child.
    fn spawn_background(
        &self,
        parent_call_id: Option<&str>,
        prompt: &str,
    ) -> Option<crate::toolkit::BackgroundSpawn> {
        if self.depth != 1 {
            return None;
        }
        let runtime = Arc::clone(&self.runtime);
        let events = Arc::clone(&self.events);
        let completions = Arc::clone(&self.completions);
        let notify = self.completion_notify.clone();
        let depth = self.depth;
        let pending = Arc::clone(&self.pending);
        let parent_call_id = parent_call_id.map(str::to_owned);
        let prompt = prompt.to_owned();
        // The child id is minted by the runtime, but the host needs a handle
        // BEFORE the first poll; spawn a task and let it publish the id it
        // actually got through the completion record instead. The returned
        // handle therefore names the dispatch, not a guessed id.
        let dispatch_id = uuid::Uuid::now_v7().to_string();
        let returned_id = dispatch_id.clone();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return None;
        };
        pending.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        handle.spawn(async move {
            let parsed = split_task_payload(&runtime, &prompt);
            // The REAL child id, read back from the runtime's own records
            // (2026-10-19 review fix): the runtime mints the child identity
            // inside `run_at_depth`, so no caller can know it before the
            // spawn. The dispatch id above is only the tool call's handle;
            // the completion must carry the identity the session tree and
            // the child run log use, or the correlation key printed in the
            // delivered body points at nothing.
            let mut child_id = None;
            // The detached face rejects `schema` at the tool boundary, so a
            // background spawn always answers however it likes: `false`.
            let outcome = match runtime
                .run_at_depth(
                    &parsed.agent,
                    &parsed.prompt,
                    depth,
                    parent_call_id.as_deref(),
                    false,
                )
                .await
            {
                Ok((produced, result)) => {
                    child_id = spawn_record_id(&produced, &parsed.agent);
                    if let Ok(mut sink) = events.lock() {
                        sink.extend(produced);
                    }
                    Ok(result)
                }
                Err(SubagentError::FailedWithRecords { records, error }) => {
                    child_id = spawn_record_id(&records, &parsed.agent);
                    if let Ok(mut sink) = events.lock() {
                        sink.extend(records);
                    }
                    Err(error)
                }
                Err(error) => Err(error.to_string()),
            };
            if let Ok(mut queue) = completions.lock() {
                queue.push(crate::toolkit::DelegationCompletion {
                    // A spawn that failed before minting an identity (an
                    // unknown agent name) has no real id to report; the
                    // dispatch id is then the honest correlation key.
                    subagent_id: child_id.unwrap_or(dispatch_id),
                    agent_name: parsed.agent,
                    parent_call_id,
                    outcome,
                });
            }
            pending.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(notify) = notify {
                notify.notify_one();
            }
        });
        Some(crate::toolkit::BackgroundSpawn {
            subagent_id: returned_id,
        })
    }

    /// Drains the finished background delegations (2026-10-19).
    fn take_completions(&self) -> Vec<crate::toolkit::DelegationCompletion> {
        let mut queue = shadow_protocol::lock::lock(&self.completions);
        std::mem::take(&mut *queue)
    }

    /// The undrained completion count (2026-10-20, review finding 15): the
    /// chain-capped idle wake peeks here so a refused wake leaves the queue
    /// intact for the operator's next submission.
    fn queued_completions(&self) -> usize {
        shadow_protocol::lock::lock(&self.completions).len()
    }

    /// How many detached children are still running (2026-10-19).
    fn pending_background(&self) -> usize {
        self.pending.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Bounded unattended chain (C2): see the trait doc.
    fn admit_completion_chain(&self) -> bool {
        let next = self
            .completion_chain
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        // The counter is only ever read by this gate; rolling it back on a
        // refusal would let a storm of refusals hold the chain open forever.
        next <= MAX_UNATTENDED_COMPLETION_CHAIN
    }

    /// Re-arms the chain (an attended submission just happened).
    fn reset_completion_chain(&self) {
        self.completion_chain
            .store(0, std::sync::atomic::Ordering::Relaxed);
    }

    /// Stops one delegation by id (2026-10-20) — the main agent's `TaskStop`
    /// tool. Depth wrappers delegate to the shared runtime, so a child can
    /// stop its own grandchild; the ids live in ONE table keyed per spawn.
    fn stop_subagent(&self, subagent_id: &str) -> bool {
        self.runtime.stop_subagent(subagent_id)
    }

    /// The live delegation ids this runner can stop (2026-10-20).
    fn running_subagents(&self) -> Vec<String> {
        self.runtime.running_subagents()
    }

    /// The live delegations with their binding facts (2026-10-22) — the
    /// presentation poll that replaces the segment-scoped live channel for
    /// detached children.
    fn running_delegations(&self) -> Vec<RunningDelegation> {
        self.runtime.running_delegations()
    }

    /// The completion wake source (2026-10-19), re-read by hosts per idle
    /// iteration.
    fn completion_notify_internal(&self) -> Option<Arc<tokio::sync::Notify>> {
        self.completion_notify.clone()
    }

    fn run_log_path(&self, parent_call_id: Option<&str>) -> Option<std::path::PathBuf> {
        self.runtime.run_log_path_of(parent_call_id)
    }

    fn run(
        &self,
        parent_call_id: Option<&str>,
        prompt: &str,
        answer_as_text: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, ToolError>> + Send>>
    {
        let runtime = Arc::clone(&self.runtime);
        let events = Arc::clone(&self.events);
        let depth = self.depth;
        let parent_call_id = parent_call_id.map(str::to_owned);
        let prompt = prompt.to_owned();
        Box::pin(async move {
            // The prompt is either a bare payload or a JSON OBJECT naming the
            // agent. The split is single-sourced with the detached face
            // (`split_task_payload`), so the two cannot disagree about which
            // agent a payload names. ONLY a JSON object is treated as a
            // structured task request — a bare payload that happens to parse
            // as a JSON scalar/array (`"hello"`, `42`, `["a"]`) must pass
            // through verbatim, not be stripped of its quotes/brackets
            // (contract 101).
            let parsed = split_task_payload(&runtime, &prompt);
            let (produced, result) = match runtime
                .run_at_depth(
                    &parsed.agent,
                    &parsed.prompt,
                    depth,
                    parent_call_id.as_deref(),
                    answer_as_text,
                )
                .await
            {
                Ok((produced, result)) => (produced, result),
                // The record-harvest face (review fix 188-F1/F3, 187-F10):
                // a failed or cancelled delegation lands its lifecycle
                // records (start / child events / usage / stop{ok:false})
                // in the shared sink BEFORE the failure is mapped to the
                // parent's tool result — the session log keeps the full
                // "what did this delegation do before it failed" trail.
                Err(SubagentError::FailedWithRecords { records, error }) => {
                    let mut sink = shadow_protocol::lock::lock(&events);
                    sink.extend(records);
                    return Err(ToolError::Execution {
                        tool: TASK_TOOL_NAME.to_owned(),
                        message: error,
                    });
                }
                Err(error) => {
                    return Err(ToolError::Execution {
                        tool: TASK_TOOL_NAME.to_owned(),
                        message: error.to_string(),
                    });
                }
            };
            // Poisoned-lock recovery matches take_events: the events Vec is
            // plain data, safe to keep appending after a panicked holder.
            let mut sink = shadow_protocol::lock::lock(&events);
            sink.extend(produced);
            // `run` already capped the result through the shared budget.
            Ok(result)
        })
    }
}

/// Splits a `task` payload into `(agent name, prompt)` (2026-10-19): the ONE
/// place the JSON-envelope rule lives, shared by the blocking `run` and the
/// detached `spawn_background` so the two faces cannot disagree about which
/// agent a payload names.
fn split_task_payload(runtime: &SubagentRuntime, prompt: &str) -> TaskPayload {
    let default_spec = runtime
        .specs()
        .first()
        .map(|spec| spec.name.clone())
        .unwrap_or_default();
    match serde_json::from_str::<serde_json::Value>(prompt) {
        Ok(serde_json::Value::Object(map)) => {
            let agent = map
                .get("agent")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(&default_spec);
            // A missing `prompt` falls back to the whole raw prompt string
            // (quotes and all), not a stripped form.
            let task = map
                .get("prompt")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(prompt);
            TaskPayload {
                agent: agent.to_owned(),
                prompt: task.to_owned(),
            }
        }
        // Bare payload (not a JSON object): pass through unchanged.
        _ => TaskPayload {
            agent: default_spec,
            prompt: prompt.to_owned(),
        },
    }
}

/// A parsed `task` payload: the agent to dispatch and the prompt it receives.
///
/// The delegation's answer SHAPE is not part of the payload — it travels as a
/// [`SubagentRunner::run`] parameter, so a runner that cannot honor it cannot
/// silently drop it from the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TaskPayload {
    agent: String,
    prompt: String,
}

/// The child identity a spawn's records carry (2026-10-19 review fix).
///
/// The runtime mints the subagent id inside `run_at_depth`, so a detached
/// spawn cannot know it when it hands the caller its handle. The records the
/// spawn produced DO carry it: `SubagentStart` names it in the kind, and a
/// spawn that failed before the start record still carries it on the origin.
/// Returns `None` when the batch holds no child-attributed record at all (an
/// unknown agent name never got past dispatch), leaving the caller's
/// dispatch id as the honest fallback.
///
/// The `agent_name` filter matters for nesting: a batch can also hold a
/// grandchild's records, and the completion belongs to THIS spawn.
fn spawn_record_id(records: &[Event], agent_name: &str) -> Option<String> {
    records
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::SubagentStart {
                subagent_id,
                agent_name: started,
                ..
            } if started == agent_name => Some(subagent_id.clone()),
            _ => None,
        })
        .or_else(|| {
            records.iter().find_map(|event| {
                event
                    .origin
                    .as_ref()
                    .map(|origin| origin.subagent_id.clone())
            })
        })
}

/// Drains every finished background delegation into the parent context
/// (2026-10-19): one tail user message per completion, plus its
/// `HookContextInjected` event appended to `events`.
///
/// This is the turn-driven faces' delivery point. `run` / `rpc` / `serve`
/// have no idle loop to wake, so they call this at their own turn boundary:
/// the completion joins the NEXT request's tail exactly like every other
/// injection in this family (append-only, cache-prefix safe).
///
/// The outcome is a [`DelegationDelivery`] (2026-10-20, review finding 16),
/// so a caller that must keep prompting (a headless one-shot with a pending
/// child) can tell "nothing finished" from "something did" — and a refused
/// injection is named in `failed` instead of vanishing silently.
///
/// C2 chain gate: the drain refuses past
/// [`MAX_UNATTENDED_COMPLETION_CHAIN`] consecutive unattended hops. Refused
/// completions stay IN THE QUEUE (the lossless deferral the interactive face
/// established at its own cap) and are reported through
/// [`DelegationDelivery::chain_refused`], so a host stops driving turns
/// without losing a result. A caller that just served a REAL operator
/// submission must call [`crate::toolkit::SubagentRunner::reset_completion_chain`]
/// first, which is what makes the counter mean "unattended".
pub fn deliver_delegation_completions(
    agent: &mut crate::agent::AgentLoop,
    events: &mut Vec<Event>,
) -> DelegationDelivery {
    let runner = agent.tool_context().subagent();
    if let Some(runner) = runner
        && !runner.admit_completion_chain()
    {
        return DelegationDelivery {
            chain_refused: runner.queued_completions(),
            ..DelegationDelivery::default()
        };
    }
    let completions = agent
        .tool_context()
        .subagent()
        .map(|runner| runner.take_completions())
        .unwrap_or_default();
    let mut delivery = DelegationDelivery::default();
    for completion in completions {
        let body = completion.reminder_body();
        // The tail message first, then its record: a failed inject would
        // leave the event claiming a message the model never saw. The refusal
        // is handed back, NOT retried (finding 16): `inject` rejects only
        // empty bodies — before touching any state — and `reminder_body` is
        // non-empty by construction, so a failure here reports a formatting
        // regression and replaying identical bytes could never succeed.
        if agent.inject(&body).is_err() {
            delivery.failed.push(completion);
            continue;
        }
        let seq = events.last().map_or(1, |event| event.seq + 1);
        events.push(agent.parent_envelope(
            seq,
            EventKind::HookContextInjected {
                hook: "delegation".to_owned(),
                event: "subagent_stop".to_owned(),
                content: body,
            },
        ));
        // Counted only when the model actually received the body (2026-10-19
        // review fix): the turn-driven hosts treat a non-zero return as
        // "something landed, drive a follow-up turn", so counting a failed
        // inject would spend a provider round on a message that is not in the
        // conversation.
        delivery.delivered += 1;
    }
    delivery
}

/// The outcome of one [`deliver_delegation_completions`] drain (2026-10-20,
/// review finding 16): what the model received versus what the inject
/// refused, so no completion loss is ever silent.
#[derive(Debug, Default)]
#[must_use]
pub struct DelegationDelivery {
    /// Completions the model actually received (injected AND recorded).
    pub delivered: usize,
    /// Completions the inject refused. Unreachable from production today —
    /// `AgentLoop::inject` rejects only empty bodies and
    /// [`crate::toolkit::DelegationCompletion::reminder_body`] is non-empty by
    /// construction — so a non-empty list reports a formatting regression,
    /// not a transient. The completions are handed back for the host face to
    /// name; the child's lifecycle records ride the session events
    /// regardless.
    pub failed: Vec<crate::toolkit::DelegationCompletion>,
    /// Completions held back by the C2 chain gate (C2). Non-zero means the
    /// unattended chain hit [`MAX_UNATTENDED_COMPLETION_CHAIN`]: the drain
    /// refused WITHOUT taking the queue, so the results wait for the
    /// operator's next submission. Hosts must stop driving follow-up turns on
    /// this signal and name the deferral to the operator.
    pub chain_refused: usize,
}

impl DelegationDelivery {
    /// One diagnostic line per undelivered completion (2026-10-20),
    /// single-sourced so the run / rpc / serve faces report a loss in the
    /// same words. Empty when nothing was lost.
    #[must_use]
    pub fn failure_lines(&self) -> Vec<String> {
        self.failed
            .iter()
            .map(|completion| {
                format!(
                    "background delegation `{}` ({}) result was not delivered to the model; \
                     the child's records ride the session events",
                    completion.agent_name, completion.subagent_id
                )
            })
            .collect()
    }
}

/// The single spawn-admission rule (review fix 187-F12): a WOULD-BE spawn
/// at `depth` is admitted exactly when its depth stays within the ceiling.
/// ONE function for every face that must agree — the depth-filtered
/// registry, the prefix fingerprint and the child's own runner wiring —
/// so prompt listing, fingerprint material and actual spawnability can
/// never disagree about what a child at a given depth can do.
#[must_use]
pub fn child_may_spawn(depth: u32, max_depth: u32) -> bool {
    depth <= max_depth
}

/// Sums the child's `turn_usage` frames from its event stream (contract
/// 187): `(hit, miss, completion, rounds)` — the usage rollup's single
/// aggregation source.
#[must_use]
fn aggregate_usage(events: &[Event]) -> (u64, u64, u64, u32) {
    let mut hit = 0;
    let mut miss = 0;
    let mut completion = 0;
    let mut rounds = 0;
    for event in events {
        if let EventKind::TurnUsage {
            prompt_cache_hit_tokens,
            prompt_cache_miss_tokens,
            completion_tokens,
            ..
        } = &event.kind
        {
            hit += prompt_cache_hit_tokens;
            miss += prompt_cache_miss_tokens;
            completion += completion_tokens;
            rounds += 1;
        }
    }
    (hit, miss, completion, rounds)
}

/// The bounded "what did it get done before it died" account attached to a
/// failed or cancelled delegation's error text (contract 187 revision,
/// 2026-10-19).
///
/// `None` when the child produced nothing observable (a spawn rejected
/// before its loop started), so a plain lifecycle failure keeps its exact
/// historical text. Otherwise the digest names the executed tool calls, the
/// dispatch rounds and the last streamed text — enough for the parent to
/// decide whether to re-dispatch, narrow the task, or read the child log at
/// `sessions/<parent>/subagents/<child>.jsonl` and resume from there.
///
/// Both counts are capped: the error line rides the parent's tool result and
/// must stay a diagnostic, not a transcript.
#[must_use]
fn partial_progress_digest(events: &[Event]) -> Option<String> {
    /// Tool names shown in the digest before collapsing the rest into `+N`.
    const DIGEST_TOOL_NAMES: usize = 6;
    /// Characters of trailing child text carried in the digest.
    const DIGEST_TEXT_CHARS: usize = 240;

    let mut tool_names: Vec<&str> = Vec::new();
    let mut tool_calls = 0usize;
    let mut last_text: Option<&str> = None;
    for event in events {
        match &event.kind {
            EventKind::ToolCall { tool_name, .. } => {
                tool_calls += 1;
                if !tool_names.contains(&tool_name.as_str()) && tool_names.len() < DIGEST_TOOL_NAMES
                {
                    tool_names.push(tool_name.as_str());
                }
            }
            EventKind::TextDelta { text, .. } | EventKind::AssistantText { text, .. } => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    last_text = Some(text.as_str());
                }
            }
            _ => {}
        }
    }
    let rounds = aggregate_usage(events).3;
    if tool_calls == 0 && rounds == 0 && last_text.is_none() {
        return None;
    }
    let mut digest = format!("rounds={rounds}, tool_calls={tool_calls}");
    if !tool_names.is_empty() {
        digest.push_str(", tools=");
        digest.push_str(&tool_names.join(","));
        if tool_calls > tool_names.len() {
            use std::fmt::Write as _;
            let _ = write!(digest, ",+{}", tool_calls - tool_names.len());
        }
    }
    if let Some(text) = last_text {
        let tail: String = {
            let chars: Vec<char> = text.chars().collect();
            let start = chars.len().saturating_sub(DIGEST_TEXT_CHARS);
            chars[start..].iter().collect()
        };
        digest.push_str(", last_text=");
        digest.push_str(&tail.replace('\n', " "));
        if text.chars().count() > DIGEST_TEXT_CHARS {
            digest.push_str(" [truncated]");
        }
    }
    Some(digest)
}

/// A relay task's join handle that aborts the task when dropped (third-party
/// review 2026-10-05, subagent N-1): a panicking or cancelled child exits
/// through paths that never reach the explicit `abort()` after `run_turn`,
/// and a bare `JoinHandle` drop only DETACHES the task — one leaked 100ms
/// ticker per interrupted delegation. Wrapping the spawn makes the abort
/// unconditional on every exit path; the explicit abort after a completed
/// turn remains (same behavior, just the handle in a guard now).
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A panic payload as a readable string (review fix F-5): the delegation
/// boundary maps a panicking child future to a Failed result, and the text
/// keeps the real payload instead of a bare constant. The non-string
/// fallback stays honest without pretending to know the message.
fn panic_payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

// 2026-09-25 review revision AG-6: the former `result_message` helper — a
// user-role "[subagent result]" chat message — is RETIRED. It was the only
// carrier of contract 026's original "user-role injection" wording while the
// production path injects the capped result as a tool-role `tool_result`
// (the `task` call's paired result; a user message would leave the
// assistant_tool_calls announcement unpaired). Zero production callers —
// only tests referenced it — so the dead public API goes and contract 026's
// wording moves to the tool-result shape it always had.

/// The production default subagent spec name (contract 101). The CLI wires a
/// single `general-purpose` definition so the `task` tool is callable in
/// production; richer custom-agent registration stays with contract 018.
pub const DEFAULT_SUBAGENT_NAME: &str = "general-purpose";

/// The built-in general-purpose spec's model-facing description (review fix
/// PR-5/D4): the agents listing is the parent model's delegation menu, and
/// the former empty description rendered a name-only row (`- general-purpose: `)
/// that told the model nothing about the delegate it was told to select.
pub const DEFAULT_SUBAGENT_DESCRIPTION: &str =
    "General-purpose delegate for research, file search, and multi-step subtasks.";

/// The built-in default spec with its listing description attached (review
/// fix PR-5/D4): single source for every built-in spec construction site
/// ([`cli_runtime_with_boundary`] / [`cli_runtime_tuned`] and the SDK
/// wiring chain) — a third site would resurrect the name-only row.
/// Crate-private by the 072 zero-production-caller discipline: every
/// consumer lives in this crate.
#[must_use]
pub(crate) fn builtin_default_spec() -> SubagentSpec {
    SubagentSpec {
        description: DEFAULT_SUBAGENT_DESCRIPTION.to_owned(),
        ..SubagentSpec::new(DEFAULT_SUBAGENT_NAME)
    }
}

/// Fingerprints one spawnable spec (contract 228): every field the spawn
/// path consumes — an edit to any of them must register as a reload change.
/// Lives beside the struct (2026-10-02 review fix): a spawn-path field added
/// to [`SubagentSpec`] extends THIS function in the same file, never a
/// hand-locked copy in a downstream crate. The same `fnv1a` single source
/// the persisted fingerprints use.
#[must_use]
pub fn fingerprint_spec(spec: &SubagentSpec) -> u64 {
    shadow_protocol::fnv1a(
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            spec.name,
            spec.description,
            spec.allowed_tools.join(","),
            spec.disallowed_tools.join(","),
            spec.permission_mode,
            spec.max_turns
                .map(|turns| turns.to_string())
                .unwrap_or_default(),
            spec.required_mcp_servers.join(","),
            spec.system_prompt.as_deref().unwrap_or("")
        )
        .as_bytes(),
    )
}

/// Bridges one custom agent definition (contract 018) into a spawnable
/// [`SubagentSpec`] (contract 164): the runtime view of the layered
/// registry. Field mapping — `tools` → `allowed_tools`,
/// `disallowedTools` → `disallowed_tools`, `permissionMode` →
/// `permission_mode`, `maxTurns` → `max_turns`, `mcpServers` →
/// `required_mcp_servers`, `description` carried for observability. The
/// identity layer is `initialPrompt` when present, else the definition's
/// markdown body (agents audit AG-1: the body IS the system prompt).
#[must_use]
pub fn spec_from_agent_definition(definition: &shadow_agents::AgentDefinition) -> SubagentSpec {
    SubagentSpec {
        name: definition.name.clone(),
        description: definition.description.clone(),
        allowed_tools: definition.tools.clone(),
        disallowed_tools: definition.disallowed_tools.clone(),
        permission_mode: definition.permission_mode().to_owned(),
        required_mcp_servers: definition.mcp_servers.clone(),
        max_turns: definition.max_turns,
        // The definition's identity layer rides the composed prefix AND the
        // fingerprint material (review fix 187-F11), so a hot-edited
        // definition composes a drifted fingerprint exactly as the spec
        // promises.
        system_prompt: definition.identity_prompt(),
    }
}

/// Merges custom agent definitions from `registry` into `specs` (contract
/// 164): a definition whose name collides with `reserved` (the built-in
/// spec set) is skipped with a diagnostic — the built-in always wins; every
/// other definition appends a bridged spec. Returns the skipped names.
#[must_use]
pub fn merge_agent_specs(
    specs: &mut Vec<SubagentSpec>,
    registry: &shadow_agents::AgentRegistry,
    reserved: &[&str],
) -> Vec<String> {
    let mut skipped = Vec::new();
    for name in registry.names() {
        if reserved.contains(&name) {
            skipped.push(name.to_owned());
            continue;
        }
        if let Some(definition) = registry.get(name) {
            specs.push(spec_from_agent_definition(definition));
        }
    }
    skipped
}

/// Builds the production subagent runtime for the CLI (contract 101): a
/// `SubagentRuntime` over the parent's provider and registry, with a single
/// permissive `general-purpose` default spec registered. The runtime builds
/// child contexts from `base_context`'s cwd / spill dir / permission / sandbox
/// / timeout, so callers hand it a lightweight context carrying those fields
/// (NOT the parent `ToolContext` itself — the parent's `subagent` slot is what
/// the returned runner fills, so the two contexts stay distinct).
///
/// This is the SINGLE production assembly point for the `task` tool's runner;
/// the interactive / run / rpc modes all consume it through one shared CLI
/// helper so the wiring cannot drift across three sites.
#[must_use]
pub fn cli_runtime(
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    base_context: Arc<ToolContext>,
) -> TaskRunner {
    cli_runtime_with_boundary(provider, registry, base_context, ChildBoundary::default())
}

/// [`cli_runtime`] with the child-boundary set the session resolved
/// (shadow-148): every child loop inherits the resolved window with a
/// matching auto-compactor, the output ceiling and the opt-in whole-turn
/// timeout through the single construction path.
#[must_use]
pub fn cli_runtime_with_boundary(
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    base_context: Arc<ToolContext>,
    boundary: ChildBoundary,
) -> TaskRunner {
    let runtime = SubagentRuntime::new(provider, registry, base_context)
        .with_specs(vec![builtin_default_spec()])
        .with_child_boundary(boundary);
    TaskRunner::new(Arc::new(runtime))
}

/// [`cli_runtime_with_boundary`] with custom agent specs appended (contract
/// 164). Collision handling is NOT repeated here: callers pre-filter through
/// [`merge_agent_specs`] (the single collision point), so `custom_specs`
/// carries no built-in name by construction. The built-in `general-purpose`
/// default stays FIRST in the spec table.
#[must_use]
pub fn cli_runtime_with_boundary_and_specs(
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    base_context: Arc<ToolContext>,
    boundary: ChildBoundary,
    custom_specs: Vec<SubagentSpec>,
) -> TaskRunner {
    cli_runtime_tuned(
        provider,
        registry,
        base_context,
        boundary,
        custom_specs,
        shadow_config::AgentSettings::default(),
    )
}

/// The FULL production assembly point (contract 188): every tunable the
/// runtime carries — depth ceiling, concurrency gate, cancel flag — rides
/// ONE construction path. The CLI / SDK faces all consume this (directly or
/// through the [`cli_runtime_with_boundary_and_specs`] / [`wire_runtime_*`]
/// shims), so a fourth tunable joins here, never as a new builder chain on
/// an entry crate.
#[must_use]
pub fn cli_runtime_tuned(
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    base_context: Arc<ToolContext>,
    boundary: ChildBoundary,
    custom_specs: Vec<SubagentSpec>,
    agents: shadow_config::AgentSettings,
) -> TaskRunner {
    let mut specs = vec![builtin_default_spec()];
    specs.extend(custom_specs);
    let runtime = SubagentRuntime::new(provider, registry, base_context)
        .with_specs(specs)
        .with_child_boundary(boundary)
        .with_max_depth(agents.max_depth)
        .with_subagent_concurrency(agents.subagent_concurrency);
    // Detached delegations are a production capability: the host arms an
    // idle wake on this notify so a finished child becomes a turn instead of
    // waiting for the operator's next keystroke (2026-10-19). Bare runtimes
    // (`TaskRunner::new` outside this funnel) stay wake-less on purpose.
    TaskRunner::new(Arc::new(runtime)).with_completion_notify(Arc::new(tokio::sync::Notify::new()))
}

/// Builds a production AgentLoop for CLI and SDK embedders (contract 110):
/// the subagent `task` runner and the compaction driver in ONE assembly
/// point, so no production surface can build a bare loop that loses them
/// (the wiring-gap class the M3 review rounds kept re-finding). The subagent
/// runtime builds CHILD contexts from a lightweight base carrying the
/// parent's cwd / spill / permission / sandbox / timeout — distinct from the
/// parent `ToolContext`, whose `subagent` slot the runner fills (contract
/// 101).
///
/// The compaction round inputs (`file_state`, `session_summary_path`) start
/// default/`None`: embedders that learn the session identity only AFTER
/// construction (the CLI resolves the session id after the agent exists)
/// attach them via [`crate::agent::AgentLoop::set_compaction_inputs`].
///
/// Returns the loop together with the WIRED context the loop actually runs
/// with (the shared clone whose `subagent` slot the runner fills), so an
/// embedder that exposes the context (the SDK harness) reports the execution
/// context, never the pre-wiring one (contract 118).
#[must_use]
pub fn wire_runtime_capabilities(
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    context: &Arc<ToolContext>,
) -> (AgentLoop, Arc<ToolContext>) {
    wire_runtime_capabilities_with_boundary(provider, registry, context, ChildBoundary::default())
}

/// [`wire_runtime_capabilities`] with the child-boundary set the session
/// resolved (shadow-148): identical wiring plus the boundary every child
/// loop inherits.
#[must_use]
pub fn wire_runtime_capabilities_with_boundary(
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    context: &Arc<ToolContext>,
    boundary: ChildBoundary,
) -> (AgentLoop, Arc<ToolContext>) {
    wire_runtime_capabilities_with_boundary_and_specs(
        provider,
        registry,
        context,
        boundary,
        Vec::new(),
    )
}

/// [`wire_runtime_capabilities_with_boundary`] with custom agent specs
/// appended after the built-in default (contract 164). Callers pre-filter
/// through [`merge_agent_specs`] (the single collision point); the specs
/// here carry no built-in name by construction.
#[must_use]
pub fn wire_runtime_capabilities_with_boundary_and_specs(
    provider: Arc<dyn Provider>,
    registry: Arc<ToolRegistry>,
    context: &Arc<ToolContext>,
    boundary: ChildBoundary,
    custom_specs: Vec<SubagentSpec>,
) -> (AgentLoop, Arc<ToolContext>) {
    let mut params = TunedAssemblyParams::new(provider, registry, context);
    params.boundary = boundary;
    params.custom_specs = custom_specs;
    wire_runtime_capabilities_tuned(params)
}

/// The assembly inputs of [`wire_runtime_capabilities_tuned`] bundled as
/// one struct (2026-10-13 batch-6 #6): every later-arriving assembly face
/// lands as a FIELD here — the five production entries (run / interactive /
/// rpc / serve / SDK) then pick it up by recompiling, never by remembering
/// another post-assembly setter. The collapse settings ride this bundle
/// atomically with the face install: the former split (enable inside the
/// assembly, configure at each entry) is what left the rpc/serve/SDK faces
/// staging on silent defaults.
#[derive(Debug)]
pub struct TunedAssemblyParams<'a> {
    /// The provider the loop streams on.
    pub provider: Arc<dyn Provider>,
    /// The FINAL tool registry, post extension wiring.
    pub registry: Arc<ToolRegistry>,
    /// The shared tool context (borrowed; the assembly clones the Arc).
    pub context: &'a Arc<ToolContext>,
    /// The resource ceilings every child loop inherits (shadow-148).
    pub boundary: ChildBoundary,
    /// Custom agent specs appended after the built-in default (contract
    /// 164); the caller pre-filters through [`merge_agent_specs`] (the
    /// single collision point), so these carry no built-in name.
    pub custom_specs: Vec<SubagentSpec>,
    /// The resolved `[agent]` settings (contract 188): the concurrency gate
    /// and depth ceiling.
    pub agents: shadow_config::AgentSettings,
    /// The resolved `[compaction]` collapse settings (contract 200):
    /// installed atomically with the collapse face — see
    /// [`AgentLoop::with_collapse`].
    pub collapse: shadow_config::CollapseSettings,
}

impl<'a> TunedAssemblyParams<'a> {
    /// Bundles the three required handles; every configuration face starts
    /// at its resolver default and the caller overrides the fields its
    /// assembly resolved.
    #[must_use]
    pub fn new(
        provider: Arc<dyn Provider>,
        registry: Arc<ToolRegistry>,
        context: &'a Arc<ToolContext>,
    ) -> Self {
        Self {
            provider,
            registry,
            context,
            boundary: ChildBoundary::default(),
            custom_specs: Vec::new(),
            agents: shadow_config::AgentSettings::default(),
            collapse: shadow_config::CollapseSettings::default(),
        }
    }
}

/// [`wire_runtime_capabilities_with_boundary_and_specs`] with the resolved
/// agent settings (contract 188): the concurrency gate and depth ceiling
/// come from `shadow.toml` through the ONE assembly point. The parent
/// loop's cancel flag is minted by `AgentLoop::new` inside this function,
/// so it is installed into the runtime right AFTER the loop exists (the
/// `OnceLock` is still empty — wiring runs once, before any spawn).
#[must_use]
pub fn wire_runtime_capabilities_tuned(
    params: TunedAssemblyParams<'_>,
) -> (AgentLoop, Arc<ToolContext>) {
    let TunedAssemblyParams {
        provider,
        registry,
        context,
        boundary,
        custom_specs,
        agents,
        collapse,
    } = params;
    // 2026-09-25 review revision AG-1: the runner's base context is a FULL
    // COPY of the parent context, not a hand-picked whitelist. The former
    // six-field whitelist silently stranded every later-inherited face —
    // ssh + ssh session slot, web_search, bash_command_prefix, file_history,
    // lsp_edit and the approval gate never reached a child through any
    // production entry (the whitelist predated those fields, and nobody
    // comes back to add a line per new field), while the unit tests that
    // pin the inheritance construct their runtimes directly with a
    // full-field parent, so the gap was invisible to the suite. A copy
    // defaults to "inherit", matching contracts 124 R7 / 156 / 193 / 169.
    // The intentionally non-inherited faces stay structural:
    // `child_context_for` clones only its documented field list (question /
    // skill_activations / lsp_diagnostics remain absent on a child context) and
    // the `subagent` slot is wired per-depth by `child_runner_for`.
    let base = (**context).clone();
    let runner = Arc::new(cli_runtime_tuned(
        Arc::clone(&provider),
        Arc::clone(&registry),
        Arc::new(base),
        boundary,
        custom_specs,
        agents,
    ));
    let mut shared = (**context).clone();
    shared.set_subagent(Some(
        Arc::clone(&runner) as Arc<dyn crate::toolkit::SubagentRunner>
    ));
    let wired = Arc::new(shared);
    // The birth window is the provider's compiled-in capability default
    // (shadow-147): NO literal here — an assembly override applied later
    // through `with_context_window` resizes THIS driver along with the
    // manager, so the two consumers cannot drift.
    let capability_window = provider.capability().context_window;
    let capability_max_output = provider.capability().max_output_tokens;
    // The production compactor rides the SAME provider Arc the loop streams
    // on (contract 027 revision 2026-09-29): clone before `new` consumes the
    // handle — the summary generator and the main requests share one provider.
    let summary_provider = Arc::clone(&provider);
    let agent = AgentLoop::new(provider, registry, Arc::clone(&wired))
        .with_compactor(
            Arc::new(crate::compaction::Compactor::with_provider(
                capability_window,
                capability_max_output,
                summary_provider,
                wired.request_session_identity(),
            )),
            crate::compaction::FileState::default(),
            None,
        )
        // The MAIN loop's assembly installs the reactive overflow-recovery
        // arm (contract 198) and the context-collapse face (contract 200)
        // WITH its resolved settings in one atomic call; the child spawn
        // site builds bare loops without either — the scope rule is
        // assembly-expressed, not a runtime check.
        .with_reactive_recovery()
        .with_collapse(collapse);
    // Cancel propagation (contract 188): the loop's flag now exists in the
    // wired context; hand the SAME flag to the runtime so an interrupt
    // flips it for both the tool layer (contract 153) and the in-flight /
    // queued child spawns. Unset means the loop never ran its constructor
    // path — nothing to propagate.
    if let Some(signal) = wired.cancel().get() {
        runner.install_cancel_flag(signal.clone());
    }
    // Review round fix (date single source): the child prefix's
    // `Today's date` rides the SAME frozen slot the parent tail reads — one
    // clock read per session feeds both faces, so a runtime wired before
    // the parent ever composed cannot freeze a different day across
    // midnight.
    runner.install_session_date_slot(agent.session_date_slot());
    (agent, wired)
}

mod run_log;
use run_log::ChildRunLog;
pub use run_log::RunLogSink;

/// Resolves a failed child-prefix composition: degrade to the spec's own
/// identity, or refuse the spawn.
///
/// The degradation is legitimate ONLY when the identity is non-empty, because
/// then the raw identity really is the promised prefix (the empty-registry +
/// custom-identity shape `compose_child_prefix` documents). With an EMPTY
/// identity there is nothing to degrade to, and returning `Ok("")` would put
/// the child in the 158-forbidden prompt-less form — `run_child` skips
/// `set_system_prompt` for an empty prefix, so the child would run a whole
/// turn with a full tool table and no system prompt at all, silently
/// (2026-10-22 review fix, finding 3). That arm now fails the spawn with a
/// typed error naming the composition failure.
///
/// Split out as a free function so the decision is reachable from a test: the
/// trigger (a malformed bundled asset) cannot be produced through the public
/// composition path, so pinning the invariant through `compose_child_prefix`
/// alone would be pinning something the test can never drive red.
fn degrade_prefix_on_composition_error(
    agent_name: &str,
    composed: Result<String, String>,
    identity: &str,
) -> Result<String, SubagentError> {
    match composed {
        Ok(prefix) => Ok(prefix),
        Err(error) if identity.is_empty() => Err(SubagentError::Failed(format!(
            "agent `{agent_name}` prefix composition failed and the spec carries no system \
             prompt to degrade to: {error}"
        ))),
        Err(error) => {
            tracing::warn!(
                agent = %agent_name,
                %error,
                "child prefix composition degraded to the identity layer"
            );
            Ok(identity.to_owned())
        }
    }
}

#[cfg(test)]
mod tests;
