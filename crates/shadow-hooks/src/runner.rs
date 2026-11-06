//! Hook execution: ordering, decision semantics, timeouts, env whitelisting
//! and failure policies (contract 013).

use std::fmt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use thiserror::Error;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::Command;

use shadow_vault::VaultReference;

use crate::event::{
    FailurePolicy, HookCommand, HookContext, HookEvent, HookMode, TimeoutPolicy, allowed_decisions,
};
use crate::http;
use crate::registry::{Hook, HookRegistry};

/// Errors produced while dispatching a hook.
#[derive(Debug, Error)]
pub enum HookError {
    /// No agent runner is installed but an `agent` hook fired.
    #[error("agent hook requires a subagent runner (none installed)")]
    NoAgentRunner,
    /// A subagent runner rejected the spawn.
    #[error("agent spawn failed: {0}")]
    AgentSpawn(String),
    /// A hook command could not be spawned.
    #[error("failed to spawn hook: {0}")]
    CommandSpawn(String),
    /// An `http` hook request failed.
    #[error("http hook {url} failed: {message}")]
    Http { url: String, message: String },
}

/// A source of environment variables for the hook env whitelist.
pub trait EnvSource: fmt::Debug + Send + Sync {
    /// Reads one environment variable by name.
    fn get(&self, name: &str) -> Option<String>;
}

/// The process environment (whitelist source).
#[derive(Debug)]
pub struct SystemEnv;

impl EnvSource for SystemEnv {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// Spawns a named subagent for `agent` hooks.
pub trait AgentHookRunner: fmt::Debug + Send + Sync {
    /// Spawns the agent and returns a subagent id.
    fn spawn(&self, name: &str, prompt: &str) -> Result<String, String>;
}

/// A resolver for `vault://` references at hook dispatch time: env values
/// and HTTP header values that declare reference intent resolve here,
/// before any child process spawns or any request leaves (REQ-SHADOW-040).
pub trait VaultResolver: fmt::Debug + Send + Sync {
    /// Resolves one reference to its secret value.
    fn resolve(&self, reference: &VaultReference) -> Result<String, String>;
}

/// Resolves one configured value at dispatch: a full `vault://` reference
/// goes through `vault`; anything else returns byte-identical. Reference
/// intent that fails strict parsing, or a reference with no resolver
/// installed, is a classified failure carrying the reference text — never
/// a silent inline-literal degradation. The classification dance itself is
/// the vault crate's single source ([`shadow_vault::resolve_secret_text`]);
/// this adapter only bridges the hooks-owned resolver trait.
pub(crate) fn resolve_secret_value(
    value: &str,
    vault: Option<&Arc<dyn VaultResolver>>,
) -> Result<String, String> {
    let adapter;
    let resolver = match vault {
        Some(vault) => {
            adapter = |reference: &VaultReference| vault.resolve(reference);
            Some(&adapter as &dyn Fn(&VaultReference) -> Result<String, String>)
        }
        None => None,
    };
    shadow_vault::resolve_secret_text(value, resolver)
}

/// The process-facing environment bundle one dispatch carries: the
/// whitelist source, the whitelist names, the configured injections and
/// the `vault://` resolver.
struct HookIO<'a> {
    env: &'a dyn EnvSource,
    allowed_env_vars: &'a [String],
    spec_env: &'a [(String, String)],
    vault: Option<&'a Arc<dyn VaultResolver>>,
    /// The hook's own session-env file (REQ-SHADOW-042-HOOKS harvest chain):
    /// pre-computed at dispatch so the export face stays a mirror. `None`
    /// when the chain is off or the event is not env-file-eligible.
    env_file: Option<std::path::PathBuf>,
}

/// The harvest-chain eligibility (REQ-SHADOW-042-HOOKS): exactly the events
/// whose hooks legitimately seed the later Bash environment. The per-hook
/// file name pairs the event with the hook's index among the event's runs —
/// two SessionStart hooks write distinct files, never race one inode.
fn session_env_file(
    context: &HookContext,
    event: HookEvent,
    hook_index: usize,
) -> Option<std::path::PathBuf> {
    match event {
        HookEvent::SessionStart | HookEvent::CwdChanged | HookEvent::FileChanged => {}
        _ => return None,
    }
    let dir = context.session_env_dir.as_ref()?;
    Some(dir.join(format!("{}-hook-{}.sh", event.as_str(), hook_index)))
}

/// The decision a hook run produces for the operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookDecision {
    /// The operation proceeds.
    Continue,
    /// The operation is blocked / vetoed.
    Block,
    /// A `pre_tool_use` hook rewrote the tool input.
    Rewrite(serde_json::Value),
    /// A `post_tool_use` hook's blocked announcement carries feedback text
    /// for the model-visible tool result (contract 229, claude-code
    /// additionalContext parity — an attachment, never a veto).
    Feedback(String),
}

/// How one hook execution ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookStatus {
    /// The hook ran to completion.
    Ran {
        exit_code: Option<i32>,
        stdout: String,
    },
    /// The hook asked to block the operation. The announcement's `reason`
    /// rides along when present — the stop/subagent-stop continuation loop
    /// (contract 229) re-injects it, and the deny face names it.
    Blocked { reason: Option<String> },
    /// The hook exceeded its timeout.
    TimedOut,
    /// The hook failed (spawn / non-zero exit / transport).
    Failed { message: String },
    /// The hook was dispatched to the background.
    SpawnedAsync,
}

/// An observable rewake signal: an `asyncrewake` hook finished in the
/// background and asks the host to re-invoke the flow (contract 079). The
/// runner records the signal; it does not re-schedule the flow itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewakeRecord {
    /// The event the background hook reacted to.
    pub event: HookEvent,
    /// The hook matcher, if any — identifying which hook woke up.
    pub matcher: Option<String>,
    /// How the background execution ended ("ok" / "failed: …" / "timeout").
    pub outcome: String,
}

/// One executed hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookExecution {
    /// The event this hook reacted to.
    pub event: HookEvent,
    /// The command kind.
    pub kind: &'static str,
    /// The hook matcher, if any.
    pub matcher: Option<String>,
    /// How the hook ended.
    pub status: HookStatus,
    /// The operator-facing name (contract 163): the config path when the hook
    /// was assembled from configuration, empty otherwise.
    pub label: String,
    /// The wall-clock time the hook body took, when it was awaited inline
    /// (`Sync` mode). Background dispatches carry `None` — their latency
    /// never enters the turn, so there is nothing to record at the anchor.
    pub duration: Option<std::time::Duration>,
}

impl HookExecution {
    /// Builds the execution record for `hook`, so every dispatch path records
    /// the same fields.
    fn new(hook: &Hook, event: HookEvent, status: HookStatus) -> Self {
        Self {
            event,
            kind: hook.spec.command.kind(),
            matcher: hook.spec.matcher.clone(),
            status,
            label: hook.spec.label.clone(),
            duration: None,
        }
    }
}

/// The result of running every hook for one event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRunSummary {
    /// Per-hook executions in registration order.
    pub executions: Vec<HookExecution>,
    /// The aggregated decision.
    pub decision: HookDecision,
    /// Rewake signals from `asyncrewake` hooks (observable; the host decides
    /// whether to re-invoke the flow — contract 079).
    ///
    /// Read-time snapshot semantics (contract 085): the run does NOT wait for
    /// background completion. The container is shared with the spawned tasks,
    /// and reading it yields the records that have completed "as of now" — a
    /// record appended after the read is simply not in that snapshot. Hosts
    /// needing the completed record read again later.
    pub rewakes: Rewakes,
}

/// A shared, read-time-snapshot view of the rewake records (contract 085).
///
/// Spawned `asyncrewake` tasks append their record on completion; the host's
/// `run` never blocks on them. A clone shares the same underlying store, so a
/// summary handed off before a background hook finishes still observes the
/// record later. The store is bounded: past [`REWAKE_RECORD_CAP`] the oldest
/// record drops, so a long session cannot grow it without bound.
#[derive(Debug, Clone, Default)]
pub struct Rewakes {
    records: Arc<Mutex<Vec<RewakeRecord>>>,
}

/// The cap on the shared rewake record store: past it the oldest record is
/// dropped (the same bounded-trail discipline as the core hook diagnostic
/// trail). Each completed `asyncrewake` hook appends exactly one record, so
/// the store grows by one per background-hook completion and the cap keeps
/// snapshots cheap (2026-09-23 audit fix).
pub const REWAKE_RECORD_CAP: usize = 256;

/// The in-flight registry cap (contract 013 批2修订, third-party review
/// NF-2): the same drop-oldest discipline as [`REWAKE_RECORD_CAP`]. A
/// long-lived serve session used to grow the registry one entry per async
/// dispatch with no removal — the reaper only needs the most recent
/// failure/cancel signals, and completed `ok` dispatches leave on
/// completion anyway.
pub const IN_FLIGHT_CAP: usize = 256;

/// How many background hook PROCESSES may run at once (2026-10-22 fix).
///
/// `dispatch_async` used to `tokio::spawn` unconditionally, so a batch of N
/// hooks forked N children simultaneously. Each child holds three pipes
/// (stdin/stdout/stderr), so a wide asyncrewake batch multiplies the
/// process's open-file descriptors by 3N and, past the default `ulimit -n`
/// of 1024, every further `spawn()` fails with EMFILE. That is not
/// hypothetical: `test_rewake_notices_bounded_drop_oldest` dispatches 260
/// hooks and reliably lost 7 of them, because 260 x 3 = 780 descriptors plus
/// the test binary's own were enough to exhaust the budget.
///
/// The cap is a semaphore, not a drop: a dispatch past it WAITS, so a hook
/// is delayed under load instead of vanishing. 32 keeps the fd footprint of
/// the hook face (32 x 3 = 96) comfortably inside any sane limit while still
/// covering a realistic fan-out without serializing it.
pub const MAX_CONCURRENT_BACKGROUND_HOOKS: usize = 32;

/// Appends `item` to the shared bounded queue, dropping the oldest entries
/// past `cap` — the one degradation discipline the runner's bounded trails
/// share ([`REWAKE_RECORD_CAP`] / [`REWAKE_NOTICE_CAP`]: oldest first, FIFO
/// survivors).
fn push_bounded<T>(store: &Mutex<Vec<T>>, cap: usize, item: T) {
    if let Ok(mut items) = store.lock() {
        if items.len() >= cap {
            let overflow = items.len() + 1 - cap;
            items.drain(..overflow);
        }
        items.push(item);
    }
}

/// Appends `record` to the shared store, dropping the oldest entries past
/// [`REWAKE_RECORD_CAP`].
pub(crate) fn push_rewake_record(store: &Mutex<Vec<RewakeRecord>>, record: RewakeRecord) {
    push_bounded(store, REWAKE_RECORD_CAP, record);
}

/// One drained asyncrewake completion notice (REQ-SHADOW-041): the
/// host-consumable face of a background completion. The v1 [`Rewakes`]
/// snapshot stays a passive observation store; the notice queue is the
/// active take-away channel the host drains at turn boundaries (wake the
/// agent on a blocking arm, persist every completion as a `hook_rewake`
/// event).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRewakeNotice {
    /// The operator-facing hook label.
    pub label: String,
    /// The lifecycle event the hook was attached to.
    pub event: HookEvent,
    /// The classified completion (`ok` / `failed: …` / `timeout after …` —
    /// the v1 rewake-record outcome shape, byte-for-byte).
    pub outcome: String,
    /// Whether this completion must wake the agent (the single-source
    /// predicate, [`is_blocking_completion`]).
    pub blocking: bool,
    /// Byte-capped redacted stdout+stderr tail; `None` = no output.
    pub output_tail: Option<String>,
}

/// The cap on the runner-owned notice queue: past it the oldest notice
/// drops (the same bounded-trail discipline as [`REWAKE_RECORD_CAP`]).
pub const REWAKE_NOTICE_CAP: usize = 256;

/// The byte cap on a notice's merged stdout+stderr tail (the same byte-tail
/// discipline as the LuaRunReport terminal output; a smaller budget — this
/// tail feeds a wake reminder inside a model turn, not a result card).
pub const REWAKE_OUTPUT_TAIL_CAP_BYTES: usize = 4 * 1024;

/// The single source for "this asyncrewake completion must wake the agent"
/// (REQ-SHADOW-041): exit code 2 — the blocking spelling — or a stdout
/// announcement whose decision is `blocked`/`block`, parsed by the SAME
/// strict announcement parser the sync face uses. The event's own decision
/// matrix does not gate the notice: the hook author expressed "the model
/// must know" explicitly, and the notice only reports that intent (the
/// in-loop veto vocabulary stays governed by [`allowed_decisions`]).
pub(crate) fn is_blocking_completion(exit_code: Option<i32>, stdout: &str) -> bool {
    exit_code == Some(2)
        || parse_announcement(stdout).is_some_and(|announcement| {
            matches!(announcement.decision.as_deref(), Some("blocked" | "block"))
        })
}

/// Appends `notice` to the runner-owned queue, dropping the oldest entries
/// past [`REWAKE_NOTICE_CAP`].
pub(crate) fn push_rewake_notice(store: &Mutex<Vec<HookRewakeNotice>>, notice: HookRewakeNotice) {
    push_bounded(store, REWAKE_NOTICE_CAP, notice);
}

/// Merges stdout+stderr into the byte-capped redacted notice tail
/// (REQ-SHADOW-041): the TAIL of the merged output survives the cap (the
/// freshest bytes are the signal), the cut lands on a char boundary (a
/// split code point would corrupt every downstream renderer), and the
/// whole tail passes the protocol value-level wash before it can reach
/// any event or render face. `None` when the hook produced no output.
pub(crate) fn rewake_output_tail(stdout: &str, stderr: &str) -> Option<String> {
    if stdout.is_empty() && stderr.is_empty() {
        return None;
    }
    let mut merged = String::with_capacity(stdout.len() + stderr.len() + 1);
    merged.push_str(stdout);
    if !stdout.is_empty() && !stderr.is_empty() {
        merged.push('\n');
    }
    merged.push_str(stderr);
    // The wash runs BEFORE the byte cap: a cut landing inside a
    // `key=value` pair severs the key from its value and the tail would
    // carry the plaintext secret with no key prefix left to match.
    // Wash-then-cut can only split the (public) marker text, never a
    // secret.
    let washed = shadow_protocol::sanitize_text(&merged);
    if washed.len() > REWAKE_OUTPUT_TAIL_CAP_BYTES {
        let mut start = washed.len() - REWAKE_OUTPUT_TAIL_CAP_BYTES;
        while !washed.is_char_boundary(start) {
            start += 1;
        }
        Some(washed[start..].to_owned())
    } else {
        Some(washed)
    }
}

impl Rewakes {
    /// Creates an empty shared store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshots the records completed as of this read.
    #[must_use]
    pub fn snapshot(&self) -> Vec<RewakeRecord> {
        self.records
            .lock()
            .map(|records| records.clone())
            .unwrap_or_default()
    }

    /// Number of records completed as of this read.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.lock().map_or(0, |records| records.len())
    }

    /// True when no record has completed as of this read.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl PartialEq for Rewakes {
    fn eq(&self, other: &Self) -> bool {
        self.snapshot() == other.snapshot()
    }
}

impl Eq for Rewakes {}

impl std::fmt::Display for Rewakes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.snapshot())
    }
}

impl HookRunSummary {
    /// True when any hook execution ended in an error (timeout or failure).
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.executions.iter().any(|execution| {
            matches!(
                execution.status,
                HookStatus::TimedOut | HookStatus::Failed { .. }
            )
        })
    }

    /// The error messages carried by failed executions, for the event stream.
    #[must_use]
    pub fn error_messages(&self) -> Vec<&str> {
        self.executions
            .iter()
            .filter_map(|execution| match &execution.status {
                HookStatus::TimedOut => Some("hook timed out"),
                HookStatus::Failed { message } => Some(message.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// The parsed decision a hook announces on stdout.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct HookAnnouncement {
    decision: Option<String>,
    #[serde(default)]
    input: Option<serde_json::Value>,
    #[serde(default)]
    reason: Option<String>,
}

/// Runs registered hooks for events (contract 013).
#[derive(Debug)]
pub struct HookRunner {
    registry: Arc<HookRegistry>,
    /// The session's debug sink (REQ-SHADOW-DEBUG): one row per synchronous
    /// hook run. Inert until the host installs a real sink.
    debug: shadow_debug::SinkHandle,
    env: Arc<dyn EnvSource>,
    agent_runner: Option<Arc<dyn AgentHookRunner>>,
    /// The `vault://` resolver for hook env / HTTP header references.
    vault: Option<Arc<dyn VaultResolver>>,
    /// The in-flight background dispatches (contract 184 F4 revision): one
    /// entry per spawned async hook, holding the operator-facing label, the
    /// lifecycle event and a completion slot the exit reaper awaits /
    /// cancels. The exit reaper (CC `finalizePendingAsyncHooks` parity)
    /// consumes it so a completed background failure is never lost to a
    /// process exit and an in-flight one is cancelled LOUDLY (a
    /// `cancelled` failure record) instead of silently dying.
    in_flight: Arc<std::sync::Mutex<Vec<InFlightHook>>>,
    /// The runner-owned asyncrewake completion notices (REQ-SHADOW-041):
    /// one entry per completed `asyncrewake` dispatch, drained by the host
    /// at turn boundaries. Bounded past [`REWAKE_NOTICE_CAP`] (drop-oldest),
    /// take-away semantics — a notice is consumed exactly once.
    rewake_notices: Arc<std::sync::Mutex<Vec<HookRewakeNotice>>>,
    /// The wake source for the notice queue (REQ-SHADOW-041): one
    /// `notify_one` per enqueued notice, so an IDLE host learns a
    /// completion landed instead of polling. Payload-free on purpose —
    /// the queue drain is authoritative (a wake with an empty queue is a
    /// spurious tick, drained for nothing).
    rewake_notify: Arc<tokio::sync::Notify>,
    /// Bounds how many background hook PROCESSES run at once (2026-10-22):
    /// each child holds three pipes, so an unbounded fan-out exhausts the
    /// file-descriptor budget and `spawn()` starts failing with EMFILE.
    /// See [`MAX_CONCURRENT_BACKGROUND_HOOKS`].
    background_gate: Arc<tokio::sync::Semaphore>,
}

/// One in-flight background hook dispatch (contract 184 F4 revision).
#[derive(Clone, Debug)]
pub struct InFlightHook {
    /// The operator-facing hook label.
    pub label: String,
    /// The lifecycle event the hook was attached to.
    pub event: HookEvent,
    /// Completion slot: `Some(reason)` once the task finished (success or
    /// classified failure), `None` while still running.
    pub done: Arc<std::sync::Mutex<Option<String>>>,
}

impl InFlightHook {
    /// The classified completion reason, when done.
    #[must_use]
    pub fn reason(&self) -> Option<String> {
        shadow_protocol::lock::lock(&self.done).clone()
    }
}

impl HookRunner {
    /// Creates a runner over a shared registry and the process environment.
    #[must_use]
    pub fn new(registry: Arc<HookRegistry>) -> Self {
        Self {
            debug: Arc::new(shadow_debug::NullSink),
            registry,
            env: Arc::new(SystemEnv),
            agent_runner: None,
            vault: None,
            in_flight: Arc::new(std::sync::Mutex::new(Vec::new())),
            rewake_notices: Arc::new(std::sync::Mutex::new(Vec::new())),
            rewake_notify: Arc::new(tokio::sync::Notify::new()),
            background_gate: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_BACKGROUND_HOOKS)),
        }
    }

    /// The wake-source handle for the notice queue (REQ-SHADOW-041): the
    /// host awaits `notified()` in its own select loop; the drain face
    /// (`take_rewake_notices`) stays the single authority over WHAT
    /// arrived.
    #[must_use]
    pub fn rewake_notify(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.rewake_notify)
    }

    /// Drains the asyncrewake completion notices (REQ-SHADOW-041):
    /// take-away semantics — a notice is consumed exactly once by whichever
    /// face drains first, and a second drain returns an empty vector.
    #[must_use]
    pub fn take_rewake_notices(&self) -> Vec<HookRewakeNotice> {
        self.rewake_notices
            .lock()
            .map(|mut notices| std::mem::take(&mut *notices))
            .unwrap_or_default()
    }

    /// Installs the session's debug sink (REQ-SHADOW-DEBUG): one row per
    /// synchronous hook run — a successful hook's duration was previously
    /// visible only in a bounded in-memory trail.
    #[must_use]
    pub fn with_debug_sink(mut self, sink: shadow_debug::SinkHandle) -> Self {
        self.debug = sink;
        self
    }

    /// Installs an injectable environment source (hermetic tests).
    #[must_use]
    pub fn with_env(mut self, env: Arc<dyn EnvSource>) -> Self {
        self.env = env;
        self
    }

    /// Installs a subagent spawner for `agent` hooks.
    #[must_use]
    pub fn with_agent_runner(mut self, runner: Arc<dyn AgentHookRunner>) -> Self {
        self.agent_runner = Some(runner);
        self
    }

    /// Installs the `vault://` resolver for hook env / HTTP header
    /// references (the production adapter bridges the config-installed
    /// source; tests inject a map).
    #[must_use]
    pub fn with_vault(mut self, vault: Arc<dyn VaultResolver>) -> Self {
        self.vault = Some(vault);
        self
    }

    /// True when no hooks are registered (contract 163 zero-overhead bypass):
    /// a host consults this once per assembly instead of touching the runner
    /// on every event.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.registry.is_empty() || self.registry.is_disabled()
    }

    /// Runs every hook registered for `event`. `matcher` narrows tool- and
    /// command-scoped events.
    ///
    /// # Errors
    ///
    /// Returns an error when an `agent` hook cannot be dispatched.
    pub async fn run(
        &self,
        event: HookEvent,
        context: &HookContext,
        matcher: Option<&str>,
    ) -> Result<HookRunSummary, HookError> {
        let hooks = self.registry.hooks_for(event, matcher);
        let mut summary = HookRunSummary {
            executions: Vec::with_capacity(hooks.len()),
            decision: HookDecision::Continue,
            rewakes: Rewakes::new(),
        };
        for (hook_index, hook) in hooks.into_iter().enumerate() {
            // REQ-SHADOW-043-HOOKS: a `Lua` hook is sync-mode only — a
            // background dispatch has no completion face for a VM call, so
            // the non-sync forms fail loudly here and the callable is never
            // invoked (no silent skip, no fire-and-forget VM call).
            if !matches!(hook.spec.mode, HookMode::Sync)
                && matches!(hook.spec.command, HookCommand::Lua(_))
            {
                summary.executions.push(HookExecution::new(
                    hook,
                    event,
                    HookStatus::Failed {
                        message: "lua hook supports sync mode only".to_owned(),
                    },
                ));
                continue;
            }
            let execution = match hook.spec.mode {
                HookMode::Async => {
                    self.dispatch_async(hook, event, context, None, hook_index);
                    // A veto-capable event under an async mode can never
                    // produce a Block: the fire-and-forget dispatch's record
                    // is `SpawnedAsync`, which `apply_decision` cannot turn
                    // into a veto. Configuration alone ("mode = async" reads
                    // as a performance choice) would otherwise strip the veto
                    // silently — surface the loss loudly instead.
                    let status = if crate::event::allowed_decisions(event).can_block {
                        HookStatus::Failed {
                            message: format!(
                                "async mode cannot veto on {}; use mode = \"sync\" for a blocking hook",
                                event.as_str()
                            ),
                        }
                    } else {
                        HookStatus::SpawnedAsync
                    };
                    HookExecution::new(hook, event, status)
                }
                HookMode::AsyncRewake => {
                    // asyncrewake: dispatch is fire-and-forget like plain
                    // async — the run does NOT wait for background completion
                    // (contract 085 fixes the 079 regression that serialized
                    // the wait here). The spawned task appends its record to
                    // the shared `rewakes` store on completion; the host reads
                    // a snapshot whenever it chooses (read-time snapshot, v1
                    // has no completion notification by decision).
                    self.dispatch_async(
                        hook,
                        event,
                        context,
                        Some(Arc::clone(&summary.rewakes.records)),
                        hook_index,
                    );
                    let status = if crate::event::allowed_decisions(event).can_block {
                        HookStatus::Failed {
                            message: format!(
                                "asyncrewake mode cannot veto on {}; use mode = \"sync\" for a blocking hook",
                                event.as_str()
                            ),
                        }
                    } else {
                        HookStatus::SpawnedAsync
                    };
                    HookExecution::new(hook, event, status)
                }
                HookMode::Sync => match self.run_sync(hook, event, context, hook_index).await {
                    Ok(execution) => {
                        // Contract 229 review fix (multi-hook aggregation):
                        // decide THIS hook into a neutral carrier, then merge
                        // — Block stays sticky, Feedback accumulates (CC
                        // additionalContext semantics), the pre-fix shape
                        // overwrote and silently dropped every earlier
                        // hook's feedback.
                        let mut next = HookDecision::Continue;
                        apply_decision(hook, &execution.status, &mut next);
                        summary.decision = aggregate_decision(summary.decision.clone(), next);
                        execution
                    }
                    Err(error) => {
                        if hook.spec.failure == FailurePolicy::FailedAbort {
                            summary.decision = HookDecision::Block;
                        }
                        HookExecution::new(
                            hook,
                            event,
                            HookStatus::Failed {
                                message: error.to_string(),
                            },
                        )
                    }
                },
            };
            self.emit_row(&execution);
            summary.executions.push(execution);
            if summary.decision == HookDecision::Block {
                break;
            }
        }
        Ok(summary)
    }

    /// Emits one debug row per hook run (REQ-SHADOW-DEBUG). A successful
    /// hook's duration and exit code otherwise live only in the bounded
    /// in-memory trail; the persisted event vocabulary carries failures only.
    fn emit_row(&self, execution: &HookExecution) {
        let label = execution.label.clone();
        let status = match &execution.status {
            HookStatus::Ran { .. } => "ran",
            HookStatus::Blocked { .. } => "blocked",
            HookStatus::TimedOut => "timed_out",
            HookStatus::Failed { .. } => "failed",
            HookStatus::SpawnedAsync => "async",
        };
        let duration_ms = execution.duration.map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
        let event_name = execution.event.as_str();
        shadow_debug::emit_if_armed(&*self.debug, || {
            shadow_debug::DebugEvent::new(
                shadow_debug::DebugChannel::Hooks,
                format!("hook {event_name} name={label} status={status} duration_ms={duration_ms}"),
            )
            .field("event", event_name)
            .field("hook", &label)
            .field("status", status)
            .field(shadow_debug::field::FIELD_DURATION_MS, duration_ms)
        });
    }

    /// Runs one hook synchronously with its timeout. A `once` hook is marked
    /// as run here so the registry removes it after a single Sync execution.
    async fn run_sync(
        &self,
        hook: &Hook,
        event: HookEvent,
        context: &HookContext,
        hook_index: usize,
    ) -> Result<HookExecution, HookError> {
        hook.mark_run();
        let spec = &hook.spec;
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            spec.timeout,
            run_command_kind(
                &spec.command,
                event,
                context,
                HookIO {
                    env: self.env.as_ref(),
                    allowed_env_vars: &spec.allowed_env_vars,
                    spec_env: &spec.env,
                    vault: self.vault.as_ref(),
                    env_file: session_env_file(context, event, hook_index),
                },
                spec.timeout,
                self.agent_runner.as_deref(),
            ),
        )
        .await;
        let duration = Some(started.elapsed());
        let status = match result {
            Ok(Ok((code, stdout, stderr))) => interpret(event, code, stdout, &stderr),
            Ok(Err(error)) => HookStatus::Failed {
                message: error.to_string(),
            },
            Err(_) => HookStatus::TimedOut,
        };
        let mut execution = HookExecution::new(hook, event, status);
        execution.duration = duration;
        Ok(execution)
    }

    /// Dispatches an async hook to the background. The hook never blocks the
    /// dispatching flow. For `asyncrewake` hooks (`rewake_sink` is `Some`),
    /// the spawned task appends its completion record to the shared sink when
    /// it finishes — the summary surfaces a read-time snapshot, not a
    /// completion wait (contract 085); plain `async` remains fire-and-forget.
    /// A background failure or timeout is logged (it must not vanish
    /// silently), but never escalates into the sync decision — async hooks do
    /// not block by contract 013.
    /// Snapshots the dispatch inputs into the background task's owned
    /// envelope: the spawn moves the task, the dispatcher keeps none of it.
    fn background_task(
        &self,
        hook: &Hook,
        event: HookEvent,
        context: &HookContext,
        hook_index: usize,
    ) -> AsyncTask {
        // The env-file path is resolved HERE, at dispatch time, and rides the
        // envelope: the background run must not re-derive it, so the raw
        // directory is cleared before the context is moved. The pre-fix shape
        // expressed the same thing by simply not copying the field — which is
        // also why a newly added payload field (contract 230's `cwd_changed`
        // pair) could be silently forgotten here. Order matters: `env_file`
        // derives FROM `session_env_dir`, so it is resolved first.
        let env_file = session_env_file(context, event, hook_index);
        let mut context = context.clone();
        context.session_env_dir = None;
        AsyncTask {
            hook_event: event,
            context,
            allowed_env_vars: hook.spec.allowed_env_vars.clone(),
            env_spec: hook.spec.env.clone(),
            vault: self.vault.clone(),
            timeout: hook.spec.timeout,
            command_kind: hook.spec.command.clone(),
            agent_runner: self.agent_runner.clone(),
            env_file,
        }
    }

    fn dispatch_async(
        &self,
        hook: &Hook,
        event: HookEvent,
        context: &HookContext,
        rewake_sink: Option<Arc<Mutex<Vec<RewakeRecord>>>>,
        hook_index: usize,
    ) {
        hook.mark_run();
        let task = self.background_task(hook, event, context, hook_index);
        let matcher = hook.spec.matcher.clone();
        let env = Arc::clone(&self.env);
        let in_flight = Arc::clone(&self.in_flight);
        // Register the dispatch in the in-flight registry (contract 184 F4
        // revision) so the exit reaper can observe / cancel it. Bounded
        // (contract 013 批2修订, third-party review NF-2): past
        // [`IN_FLIGHT_CAP`] the oldest entry drops — the reaper's
        // failure-carrying face keeps the most recent signals; a long-lived
        // serve session no longer grows the registry one entry per dispatch.
        let label = execution_label_of(hook);
        let notices = Arc::clone(&self.rewake_notices);
        let notices_notify = Arc::clone(&self.rewake_notify);
        let done: Arc<std::sync::Mutex<Option<String>>> = Arc::new(std::sync::Mutex::new(None));
        if let Ok(mut flights) = self.in_flight.lock() {
            flights.push(InFlightHook {
                label: label.clone(),
                event,
                done: Arc::clone(&done),
            });
            if flights.len() > IN_FLIGHT_CAP {
                let overflow = flights.len() - IN_FLIGHT_CAP;
                flights.drain(..overflow);
            }
        }
        let gate = Arc::clone(&self.background_gate);
        tokio::spawn(async move {
            // Take a slot BEFORE forking (2026-10-22 fix): each child holds
            // three pipes, so an unbounded fan-out exhausts the descriptor
            // budget and `spawn()` fails with EMFILE — silently losing that
            // hook. A permit is held for the child's whole life, so the
            // limit is on concurrent PROCESSES, not on queued tasks.
            // `_slot` is dropped only when this task ends, i.e. after the
            // child has exited — the permit must outlive `task.run`.
            let _slot = gate.acquire_owned().await.ok();
            let (outcome, blocking, output_tail) =
                match tokio::time::timeout(task.timeout, task.run(env.as_ref())).await {
                    Ok(Ok((exit_code, stdout, stderr))) => {
                        // The v1 outcome shape is byte-for-byte unchanged:
                        // `ok` / `failed: failed to spawn hook: <message>`
                        // (v1 routed the nonzero exit through
                        // `Err(HookError::CommandSpawn(..))`, whose Display
                        // adds the middle segment). The blocking judgment
                        // (REQ-SHADOW-041) is a separate fact off the raw
                        // triple.
                        let outcome = if exit_code == Some(0) {
                            "ok".to_owned()
                        } else {
                            format!(
                                "failed: {}",
                                HookError::CommandSpawn(exit_failure_message(exit_code, &stderr))
                            )
                        };
                        let blocking = is_blocking_completion(exit_code, &stdout);
                        let output_tail = rewake_output_tail(&stdout, &stderr);
                        (outcome, blocking, output_tail)
                    }
                    Ok(Err(error)) => {
                        tracing::warn!(
                            matcher = matcher.as_deref().unwrap_or(""),
                            "async hook failed: {error}"
                        );
                        (format!("failed: {error}"), false, None)
                    }
                    Err(_elapsed) => {
                        let detail = format!("timeout after {} ms", task.timeout.as_millis());
                        tracing::warn!(
                            matcher = matcher.as_deref().unwrap_or(""),
                            "async hook {detail}"
                        );
                        (detail, false, None)
                    }
                };
            if let Ok(mut slot) = done.lock() {
                *slot = Some(outcome.clone());
            }
            // REQ-SHADOW-041 review fix: the notice lands BEFORE the "ok"
            // self-removal, so `in_flight_len() == 0` is a deterministic
            // "the completion notice is enqueued" signal — the observation
            // face the drain tests poll (the old push-after-removal order
            // left a same-tick reader a registry-drained notice-in-flight
            // window).
            let completed_ok = outcome == "ok";
            if let Some(sink) = rewake_sink {
                push_rewake_record(
                    &sink,
                    RewakeRecord {
                        event,
                        matcher,
                        outcome: outcome.clone(),
                    },
                );
                // REQ-SHADOW-041: the take-away notice joins the passive
                // record — only `asyncrewake` dispatches enqueue (plain
                // async stays invisible fire-and-forget), and the host
                // drains the queue at its own boundaries.
                push_rewake_notice(
                    &notices,
                    HookRewakeNotice {
                        label,
                        event,
                        outcome,
                        blocking,
                        output_tail,
                    },
                );
                // One wake per enqueued notice: an idle host learns a
                // completion landed (the drain face takes all of them).
                notices_notify.notify_one();
            }
            // Contract 013 批2修订 (third-party review NF-2): a completed
            // "ok" dispatch leaves the registry — it carries no signal the
            // exit reaper needs (only failures / cancels ride out), so
            // keeping it was pure unbounded growth. A failed / timed-out
            // dispatch STAYS (the reaper must see it at exit).
            if completed_ok
                && let Ok(mut flights) = in_flight.lock()
                && let Some(index) = flights
                    .iter()
                    .position(|flight| std::sync::Arc::ptr_eq(&flight.done, &done))
            {
                flights.remove(index);
            }
        });
    }

    /// The live in-flight count (contract 013 批2修订 guard): the bounded
    /// registry is observable without exposing the entries.
    #[must_use]
    pub fn in_flight_len(&self) -> usize {
        shadow_protocol::lock::lock(&self.in_flight).len()
    }

    /// The mid-session harvest reaper: drains every dispatch whose
    /// outcome has been RECORDED (completed or failed — its true reason),
    /// and leaves still-running ones untouched. No `cancelled` stamp
    /// exists on this face: a hook that outlives its turn is never
    /// misreported, and a dispatch that fails later stays here until a
    /// harvest face sees its recorded reason. The loud-cancel face stays
    /// [`Self::reap_at_exit`] alone (its exit-path-only doc rule).
    #[must_use]
    pub fn reap_completed(&self) -> Vec<(String, HookEvent, String)> {
        let mut reaped = Vec::new();
        if let Ok(mut flights) = self.in_flight.lock() {
            let mut index = 0;
            while index < flights.len() {
                match flights[index].reason() {
                    Some(reason) => {
                        let flight = flights.remove(index);
                        reaped.push((flight.label, flight.event, reason));
                    }
                    None => index += 1,
                }
            }
        }
        reaped
    }

    /// The exit reaper (contract 184 F4 revision, claude-code
    /// `finalizePendingAsyncHooks` parity): removes every dispatch,
    /// returning its classified reason — real for COMPLETED dispatches, a
    /// loud `cancelled` for ones still running (their slot is stamped; the
    /// task itself dies with the runtime). EXIT-PATH ONLY: nothing here
    /// aborts a running task, so outside process exit the `cancelled` reason
    /// would lie — no caller on any other path may exist. Never blocks on an
    /// in-flight hook, so the exit path stays bounded. Not part of the turn
    /// flow: contract 013's fire-and-forget discipline is untouched.
    #[must_use]
    pub fn reap_at_exit(&self) -> Vec<(String, HookEvent, String)> {
        let mut reaped = Vec::new();
        if let Ok(mut flights) = self.in_flight.lock() {
            reaped.extend(flights.drain(..).map(|flight| {
                let reason = flight.reason().unwrap_or_else(|| {
                    // Still running: cancel loudly and reap the marker.
                    if let Ok(mut slot) = flight.done.lock() {
                        *slot = Some("cancelled".to_owned());
                    }
                    "cancelled".to_owned()
                });
                (flight.label, flight.event, reason)
            }));
        }
        reaped
    }
}

/// The operator-facing label of a registry hook: the configured label when
/// present, the lifecycle event name otherwise (contract 163).
fn execution_label_of(hook: &Hook) -> String {
    if hook.spec.label.is_empty() {
        hook.spec.event.as_str().to_owned()
    } else {
        hook.spec.label.clone()
    }
}

/// Runs one command kind to completion, returning its exit code, stdout and
/// stderr. `timeout` is the hook's configured budget, applied to the HTTP
/// client too so a per-hook timeout above the old 30s default is honoured.
async fn run_command_kind(
    command: &HookCommand,
    event: HookEvent,
    context: &HookContext,
    io: HookIO<'_>,
    timeout: std::time::Duration,
    agent_runner: Option<&dyn AgentHookRunner>,
) -> Result<(Option<i32>, String, String), HookError> {
    match command {
        HookCommand::Command(argv) | HookCommand::Prompt(argv) => {
            run_process(argv, event, context, io).await
        }
        HookCommand::Http(request) => {
            // Reference-valued headers resolve here, before anything leaves
            // the process; the RESOLVED values never enter diagnostics — a
            // resolution failure names the reference and rides the same
            // classified failure path as any other hook failure.
            let mut headers = request.headers.clone();
            for (_, value) in &mut headers {
                *value = resolve_secret_value(value, io.vault).map_err(HookError::CommandSpawn)?;
            }
            let response = http::request(
                &request.url,
                &request.method,
                &headers,
                request.body.as_deref(),
                timeout,
            )
            .await
            .map_err(|message| HookError::Http {
                url: request.url.clone(),
                message,
            })?;
            // The transport metadata stays OUT of stdout: stdout is the
            // response body itself, so a JSON announcement in the body is
            // parseable by the SAME function as a command hook's stdout
            // (contract 079 — http announcements used to be unreachable
            // because the status line prefixed the body).
            if (200..300).contains(&response.status) {
                Ok((
                    Some(0),
                    String::from_utf8_lossy(&response.body).into_owned(),
                    String::new(),
                ))
            } else {
                Err(HookError::Http {
                    url: request.url.clone(),
                    message: format!("non-2xx response: {}", response.status),
                })
            }
        }
        HookCommand::Agent { name, prompt } => {
            let runner = agent_runner.ok_or(HookError::NoAgentRunner)?;
            runner
                .spawn(name, prompt)
                .map(|_| (Some(0), String::new(), String::new()))
                .map_err(HookError::AgentSpawn)
        }
        HookCommand::Lua(callable) => {
            // The callable runs on the blocking pool (the 227 discipline the
            // Lua tool channel already follows — a VM call must not pin the
            // async worker) under the SAME timeout wrapper the process arms
            // ride (run_sync applies spec.timeout around this future). The
            // outcome keeps the command-hook byte shape so `interpret`
            // consumes it unchanged.
            let context_json = context_document(event, context).to_string();
            let callable = std::sync::Arc::clone(callable);
            let joined = tokio::task::spawn_blocking(move || callable.call(&context_json)).await;
            match joined {
                Ok(Ok(outcome)) => Ok((Some(outcome.exit_code), outcome.stdout, String::new())),
                Ok(Err(message)) => Err(HookError::CommandSpawn(format!(
                    "lua hook callable failed: {message}"
                ))),
                Err(join) => Err(HookError::CommandSpawn(format!(
                    "lua hook task failed: {join}"
                ))),
            }
        }
    }
}

/// Classifies an exit code into the shared failure message family (contract
/// 088): the single classification truth for "how did this process end" that
/// both the sync `interpret` path and the async outcome path consume — a
/// third re-implementation of this logic is structurally forbidden.
///
/// `None` means the process died to a signal (SIGSEGV / SIGKILL / SIGABRT on
/// unix, or the exit code was lost on windows): that is a failure, not a
/// successful run.
fn exit_failure_message(exit_code: Option<i32>, stderr: &str) -> String {
    let detail = stderr.trim();
    match exit_code {
        None => {
            if detail.is_empty() {
                "hook process died to a signal (no exit code)".to_owned()
            } else {
                format!("hook process died to a signal (no exit code): {detail}")
            }
        }
        Some(code) => {
            if detail.is_empty() {
                format!("hook exited with status {code}")
            } else {
                format!("hook exited with status {code}: {detail}")
            }
        }
    }
}

/// Interprets a hook's exit code and stdout into a status, honouring the
/// stdout decision contract. Stderr is never mixed into the stdout
/// announcement (mixing would corrupt the JSON decision parse); it is
/// surfaced only in the failure message.
///
/// A missing exit code means the hook process died to a signal (SIGSEGV /
/// SIGKILL / SIGABRT) on unix, or was lost on windows: that is a failure, not
/// a successful run, so `FailedAbort` semantics can actually fire.
fn interpret(event: HookEvent, exit_code: Option<i32>, stdout: String, stderr: &str) -> HookStatus {
    // The decision matrix is the single source of event×decision semantics:
    // which events may block on an announcement, which may attach feedback.
    // No event-name special cases live here (contract 079; 229 adds the
    // feedback lever).
    let decisions = allowed_decisions(event);
    // NF-10 (batch 4c2, third-party review): the stdout parsed ONCE — the
    // two diagnosis helpers below re-deserialized the same JSON behind
    // their (event, &str) signatures, three parses on the worst path.
    let announcement = parse_announcement(&stdout);
    if let Some(announcement) = announcement.clone()
        && (decisions.can_block || decisions.can_feedback)
    {
        // Non-empty announcement text only: a `blocked` without a usable
        // reason on a feedback face has nothing to attach, so it falls
        // through to the plain exit-code classification.
        let reason = announcement.reason.filter(|text| !text.trim().is_empty());
        match announcement.decision.as_deref() {
            // Contract 013 review fix: `block` is claude-code's announcement
            // spelling — an alias of `blocked`, same judgment on every face.
            // The `rewrite` decision classifies through the dedicated
            // rewrite-extraction path, never this arm. A veto carries NO
            // exit-code gate (batch 4c2, third-party review NF-5): a veto
            // may only harden, so honoring one from a process that died to
            // a signal after announcing it (a timeout kill racing the
            // announcement) is the fail-closed direction — the old
            // path-wide `exit_code.is_some()` gate swallowed it into a
            // plain failure and let the operation proceed. A truncated
            // write cannot fake one: the announcement parse is strict
            // JSON, and a partial line does not parse.
            Some("blocked" | "block") if decisions.can_feedback && reason.is_some() => {
                return HookStatus::Blocked { reason };
            }
            Some("blocked" | "block") if decisions.can_block => {
                return HookStatus::Blocked { reason };
            }
            // A `continue` announcement can only SOFTEN a zero exit — it
            // never whitewashes a signal death (F10: `None` exit code is a
            // failure, so it falls through to the exit-code match below).
            Some("continue") if exit_code == Some(0) => {
                return HookStatus::Ran { exit_code, stdout };
            }
            _ => {}
        }
    }
    // Contract 184 review fix: a PARSEABLE announcement whose decision value
    // sits outside the vocabulary (`deny`, `allow`, ...) fell through to the
    // exit-code classification with zero trace — a CC-shaped or typoed hook
    // looked like a plain no-op run. The classification keeps the strict
    // vocabulary; the diagnosis surfaces the drop.
    if announcement_decision_unknown_parsed(event, announcement.as_ref()) {
        tracing::warn!(
            event = event.as_str(),
            decision = announcement
                .as_ref()
                .and_then(|parsed| parsed.decision.clone())
                .as_deref()
                .unwrap_or("?"),
            "hook announcement carries an unknown decision value; it is ignored and the \
             exit code decides the outcome"
        );
    }
    // A decision-carrying face whose stdout could have held a decision but
    // does not parse as one is the silent-veto hazard: the run classifies by
    // exit code and any `blocked` buried in the noise is lost. The run keeps
    // its exit-code classification (the parse contract is strict), but the
    // diagnosis must surface on EVERY classification — a parseable `blocked`
    // vetoes regardless of the exit code, so a plain failure may bury a lost
    // veto attempt the failure message never reports (2026-09-23 review fix).
    if announcement_diagnosis_needed_parsed(event, &stdout, announcement.as_ref()) {
        tracing::warn!(
            event = event.as_str(),
            "hook stdout is not a parseable decision announcement; the whole stdout must be \
             one JSON object — other output goes to stderr"
        );
    }
    match exit_code {
        Some(0) => HookStatus::Ran { exit_code, stdout },
        None | Some(_) => HookStatus::Failed {
            message: exit_failure_message(exit_code, stderr),
        },
    }
}

/// True when a hook's stdout must be diagnosed as "not a decision
/// announcement": only the decision-carrying face matters (the only event
/// whose stdout can veto) and only non-empty stdout that fails the strict
/// parse. Other faces' stdout has its own consumer or none (the `prompt`
/// form's stdout IS the payload), so diagnosing them would be noise.
///
/// The exit code does NOT gate the diagnosis: a parseable `blocked` vetoes
/// REGARDLESS of the exit code, so a run classified as a plain failure (or
/// a signal death) may still have buried a lost veto attempt — the failure
/// message reports the exit status, never the decision-contract violation.
///
/// The parse-once variant (batch 4c2, third-party review NF-10): the
/// interpret path already holds the announcement — re-deserializing the
/// same stdout per helper was three parses on the worst path.
pub(crate) fn announcement_diagnosis_needed_parsed(
    event: HookEvent,
    stdout: &str,
    announcement: Option<&HookAnnouncement>,
) -> bool {
    // Contract 184 review fix: the feedback lever joins the veto lever — a
    // post_tool_use hook's noisy stdout can bury a feedback attachment the
    // same way a veto attempt gets buried on the block faces.
    let decisions = allowed_decisions(event);
    (decisions.can_block || decisions.can_feedback)
        && !stdout.trim().is_empty()
        && announcement.is_none()
}

/// Parses a hook's stdout JSON announcement, if any. `pub(crate)` (review
/// round 2, R9): the tests consume the REAL parser — a test-local twin
/// would pin the parse contract on a phantom copy that drifts silently
/// when the production shape loosens.
#[must_use]
pub(crate) fn parse_announcement(stdout: &str) -> Option<HookAnnouncement> {
    let trimmed = stdout.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str::<HookAnnouncement>(trimmed).ok()
}

/// Merges one hook's decision into the running summary (contract 079
/// review fix): Block is STICKY (once any hook blocks, later soft decisions
/// cannot un-block the run); Feedback ACCUMULATES (multiple post_tool_use
/// hooks attach their reasons together, joined by newlines); `Continue` is
/// the no-op carrier; a Rewrite replaces unless blocked.
fn aggregate_decision(current: HookDecision, next: HookDecision) -> HookDecision {
    match next {
        HookDecision::Block => HookDecision::Block,
        HookDecision::Continue => current,
        HookDecision::Feedback(reason) => match current {
            HookDecision::Block => HookDecision::Block,
            HookDecision::Feedback(existing) => {
                HookDecision::Feedback(format!("{existing}\n{reason}"))
            }
            _ => HookDecision::Feedback(reason),
        },
        HookDecision::Rewrite(input) => match current {
            HookDecision::Block => HookDecision::Block,
            _ => HookDecision::Rewrite(input),
        },
    }
}

/// Turns a hook status into the aggregated decision, honoring
/// `continue_on_block`. Event×decision leverage comes from the single-source
/// matrix (`allowed_decisions`), not event-name special cases (contract 079).
fn apply_decision(hook: &Hook, status: &HookStatus, decision: &mut HookDecision) {
    let decisions = allowed_decisions(hook.spec.event);
    match status {
        // Contract 229 review fix (arm order): the feedback arm outranks the
        // soft-fail arm — on a `can_feedback` face the blocked announcement
        // is an ATTACHMENT (the tool already ran; nothing is vetoed), so a
        // `continueOnBlock` config must not swallow it. The soft-fail
        // semantic for veto faces is unchanged (the next arm).
        HookStatus::Blocked {
            reason: Some(reason),
        } if decisions.can_feedback => {
            // Contract 229: on a feedback face the blocked announcement is
            // an attachment, not a veto — the reason rides to the
            // model-visible tool result. `interpret` only classifies
            // feedback when the reason is non-empty, so the fallback arm
            // below keeps a reasonless announcement a plain veto (which a
            // feedback face can never produce).
            *decision = HookDecision::Feedback(reason.clone());
        }
        HookStatus::Blocked { .. } if hook.spec.continue_on_block => {
            // Soft-fail: the operation continues.
        }
        HookStatus::Blocked { .. } => *decision = HookDecision::Block,
        HookStatus::TimedOut if hook.spec.on_timeout == TimeoutPolicy::Block => {
            *decision = HookDecision::Block;
        }
        HookStatus::Failed { .. } if hook.spec.failure == FailurePolicy::FailedAbort => {
            *decision = HookDecision::Block;
        }
        HookStatus::Ran { stdout, .. } if decisions.can_rewrite => {
            if let Some(input) = parse_rewrite(stdout) {
                *decision = HookDecision::Rewrite(input);
            }
        }
        _ => {}
    }
}
// `decisions` is consumed above for `can_rewrite` and `can_feedback`;
// `can_block` and the veto flag are enforced earlier, in `interpret`, so no
// event-name special case exists in either function.

/// The decision vocabulary (contract 013): `blocked` is shadow's spelling,
/// `block` the claude-code alias, `continue` softens a clean exit, `rewrite`
/// carries the pre-tool-use input patch. The single source both `interpret`
/// and the unknown-value diagnosis consume.
#[must_use]
pub fn decision_in_vocabulary(value: &str) -> bool {
    matches!(value, "blocked" | "block" | "continue" | "rewrite")
}

/// Whether the announcement (if any) carries a decision value OUTSIDE the
/// vocabulary on a decision-carrying face — the silent-drop hazard: the
/// The parse-once variant (batch 4c2, third-party review NF-10): the
/// (event, stdout) wrappers are gone — tests call this with the parsed
/// announcement, production threads the single parse from `interpret`.
pub(crate) fn announcement_decision_unknown_parsed(
    event: HookEvent,
    announcement: Option<&HookAnnouncement>,
) -> bool {
    let decisions = allowed_decisions(event);
    if !(decisions.can_block || decisions.can_feedback) {
        return false;
    }
    matches!(
        announcement.and_then(|parsed| parsed.decision.as_deref()),
        Some(value) if !decision_in_vocabulary(value)
    )
}

/// Parses a `pre_tool_use` rewrite announcement into the rewritten input.
///
/// A `rewrite` decision WITHOUT an `input` payload is not a rewrite: no
/// rewrite is recorded and the original input proceeds unchanged. (Falling
/// back to the original input here used to record a rewrite that changed
/// nothing — indistinguishable from a hook demanding the original; retired
/// in the 2026-09-23 audit fix.)
#[must_use]
fn parse_rewrite(stdout: &str) -> Option<serde_json::Value> {
    let announcement = parse_announcement(stdout)?;
    if announcement.decision.as_deref() != Some("rewrite") {
        return None;
    }
    announcement.input
}

/// Runs a command hook with the env whitelist applied. The hook context is
/// written to the child's stdin as JSON (then closed) and mirrored as
/// `SHADOW_*` environment variables. Stdout and stderr are returned separately
/// so a JSON announcement on stdout is never corrupted by stderr traffic.
/// The context document every hook face receives: the stdin JSON of a
/// command hook and the one argument of a `Lua` callable (REQ-SHADOW-043-HOOKS
/// — one document, no second serialization drifting between the faces).
///
/// `session_id` / `effort` / `subagent` ride here too (2026-10-24): a command
/// hook already got them as `SHADOW_SESSION_ID` / `SHADOW_EFFORT` /
/// `SHADOW_SUBAGENT`, but a `Lua` callable has NO environment at all, so the
/// identity face was structurally unreachable for every host-side plugin —
/// no session-scoped state, no log correlation. Same values, same presence
/// discipline: absent fields stay `null`, never an empty string.
fn context_document(event: HookEvent, context: &HookContext) -> serde_json::Value {
    // Every payload key reads through the `EventPayload` accessors, so the
    // document and the `SHADOW_*` mirror below cannot disagree about which
    // fields an event carries. The KEY set is unchanged (a `dir_added` hook
    // still sees `tool_name: null`), which keeps consumer scripts working.
    let payload = &context.payload;
    serde_json::json!({
        "event": event.as_str(),
        "tool_name": payload.tool_name(),
        "tool_input": payload.tool_input(),
        "message": payload.message(),
        "command": payload.command(),
        "cwd": context.cwd,
        "old_cwd": payload.old_cwd(),
        "new_cwd": payload.new_cwd(),
        "added_dir": payload.added_dir(),
        "dirs": payload.dirs(),
        "session_id": context.session_id,
        "effort": context.effort,
        "subagent": context.subagent,
    })
}

async fn run_process(
    argv: &[String],
    event: HookEvent,
    context: &HookContext,
    io: HookIO<'_>,
) -> Result<(Option<i32>, String, String), HookError> {
    let Some((program, rest)) = argv.split_first() else {
        return Err(HookError::CommandSpawn(
            "hook command array is empty".to_owned(),
        ));
    };
    let mut command = Command::new(program);
    command
        .args(rest)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .current_dir(&context.cwd);
    // Lead a new process group so a timeout can kill the whole tree (the
    // direct-child-only kill_on_drop cannot reach backgrounded grandchildren).
    #[cfg(unix)]
    command.process_group(0);
    // Seed the operational minimum before anything else: a bare program name
    // (e.g. `python3` living only in PATH) must resolve, the platform home
    // variable lets git/npm/cargo/ssh find their configuration, and on
    // Windows the loader needs SYSTEMROOT/SYSTEMDRIVE or spawn itself fails.
    // These are not secrets; seeding them does not widen the whitelist's
    // anti-leak purpose (contract 079, single-sourced to
    // `shadow_protocol::child_env`).
    shadow_protocol::child_env::seed_operational_env_tokio(&mut command);
    // Inject the shadow-provided context variables. These carry the SAME
    // cleartext payload as the stdin JSON — tool input, user prompt and
    // audited command originals. The whitelist constrains the INHERITED
    // environment only (spec 013's "no secrets" rule); the hook's own payload
    // is intentionally unsanitized — a permission hook must see the real
    // command to judge it — and is the same content the audit surface
    // records (sanitized there, cleartext here, by design; 2026-09-23
    // audit fix pins this boundary in the docs).
    command.env("SHADOW_EVENT", event.as_str());
    let payload = &context.payload;
    if let Some(tool) = payload.tool_name() {
        command.env("SHADOW_TOOL_NAME", tool);
    }
    if let Some(input) = payload.tool_input() {
        command.env("SHADOW_INPUT", input.to_string());
    }
    if let Some(message) = payload.message() {
        command.env("SHADOW_PROMPT", message);
    }
    if let Some(cmd) = payload.command() {
        command.env("SHADOW_COMMAND", cmd);
    }
    if let Some(old) = payload.old_cwd() {
        command.env("SHADOW_OLD_CWD", old);
    }
    if let Some(new) = payload.new_cwd() {
        command.env("SHADOW_NEW_CWD", new);
    }
    if let Some(added) = payload.added_dir() {
        command.env("SHADOW_ADDED_DIR", added);
    }
    if !payload.dirs().is_empty() {
        match std::env::join_paths(payload.dirs().iter().map(std::path::Path::new)) {
            Ok(joined) => {
                command.env("SHADOW_DIRS", joined);
            }
            Err(error) => {
                // NF-9 (batch 4c2, third-party review): a directory
                // containing the PATH separator cannot ride a join_paths
                // value. The old `let Ok` arm dropped SHADOW_DIRS silently
                // while stdin still carried the dirs — the hook saw two
                // different truths. The divergence is named.
                tracing::warn!(
                    dirs = ?payload.dirs(),
                    error = %error,
                    "SHADOW_DIRS cannot be built (a directory contains the path separator); the variable is omitted from the environment while stdin still carries the directory list"
                );
            }
        }
    }
    // The env whitelist: only the listed variables from the parent process.
    for name in io.allowed_env_vars {
        if let Some(value) = io.env.get(name) {
            command.env(name, value);
        }
    }
    // The configured per-hook injections: `vault://` values resolve here,
    // before the child spawns; a resolution failure names the reference and
    // fails the dispatch through the SAME classified path as any other
    // failure (the failure policy then decides continue vs block). Explicit
    // operator intent per hook — this face does not weaken the whitelist's
    // grip on the INHERITED environment.
    for (name, value) in io.spec_env {
        let resolved = resolve_secret_value(value, io.vault)
            .map_err(|e| HookError::CommandSpawn(format!("{name}: {e}")))?;
        command.env(name, resolved);
    }
    // The session identity face (REQ-SHADOW-042-HOOKS): the constant marker
    // set that lets a hook tie its work to this session. It writes LAST so
    // the session's own values win — the same precedence the Bash face has
    // (identity applied after the inherited environment): a whitelisted
    // parent-process name (a nested shadow session) or a colliding spec-env
    // entry can never displace the session marker or redirect the harvest
    // file. `SHADOW_SUBAGENT` and `SHADOW_ENV_FILE` export by PRESENCE — the
    // main session and the harvest-off chain export no key at all, never an
    // empty one.
    export_identity_face(&mut command, context, &io);
    let context_json = context_document(event, context);
    let mut child = command
        .spawn()
        .map_err(|e| HookError::CommandSpawn(format!("{program}: {e}")))?;
    // The child leads its own process group; this guard group-kills that tree
    // when the run future is dropped (a timeout kill) so a backgrounded
    // grandchild (`sh -c "sleep 300 &"`) cannot outlive the hook — the same
    // discipline as the shadow-lua process module (contract 079). On a normal
    // completion the guard is disarmed below: a hook that finished cleanly
    // keeps whatever detached work it intentionally left behind.
    let mut tree_guard = child.id().map(|pgid| TreeKillGuard { pgid });
    // Write stdin on a separate task, concurrently with the drain below: a
    // child that ignores stdin and floods stdout would otherwise deadlock the
    // parent on the pipe buffer (parent blocked writing stdin, child blocked
    // writing stdout) until the timeout kills both.
    if let Some(mut stdin) = child.stdin.take() {
        let payload = context_json.to_string();
        tokio::spawn(async move {
            // Best-effort: a hook that already exited fails the write harmlessly.
            let _ = stdin.write_all(payload.as_bytes()).await;
        });
    }
    // Box the collector future: it carries two 8 KiB read buffers, and an
    // unboxed await would inline that size into every caller's state
    // machine, blowing the large-futures lint across the dispatch chain.
    let (exit_code, stdout, stderr) = Box::pin(collect_hook_output(&mut child))
        .await
        .map_err(|e| HookError::CommandSpawn(format!("{program}: {e}")))?;
    // Normal completion: disarm the tree guard before it drops.
    tree_guard.take();
    Ok((exit_code, stdout, stderr))
}

/// Byte cap on one hook stream (stdout and stderr each get their own
/// budget — the separate-face shape, because stdout is the JSON
/// announcement channel and must not be squeezed out by stderr traffic;
/// contract 127 R8): past it the stream is truncated with an explicit
/// marker and the rest is discarded, but collection keeps draining to EOF
/// so the hook's real exit code survives — truncation never turns a
/// successful hook into a failure. Single-sourced in `shadow-protocol`
/// alongside [`CHILD_OUTPUT_TRUNCATION_MARKER`] (the old textual twins and
/// their scan guard are retired — a face cannot drift from a value it does
/// not own).
pub use shadow_protocol::CHILD_OUTPUT_CAP_BYTES;

/// The truncation marker stamped into a capped hook stream (contract 127).
pub const CHILD_OUTPUT_TRUNCATION_MARKER: &str = shadow_protocol::TRUNCATION_MARKER;

/// Collects a hook child's stdout and stderr under the per-stream byte cap
/// (contract 127): once a stream latches the cap, buffering stops and the
/// marker is stamped, but the stream keeps draining to EOF. The drain is
/// bounded by the caller's `tokio::time::timeout` around `run_command_kind`
/// — dropping this future drops the pipes, and the child's `kill_on_drop`
/// plus the tree guard finish the kill — so there is no unbounded drain
/// loop on any path.
async fn collect_hook_output(
    child: &mut tokio::process::Child,
) -> std::io::Result<(Option<i32>, String, String)> {
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut out_truncated = false;
    let mut err_truncated = false;
    let mut buf_out = [0u8; 8192];
    let mut buf_err = [0u8; 8192];
    // One loop over both streams: whichever is ready reads a chunk. The
    // `if` preconditions drop a closed stream from polling; when both are
    // closed the `else` branch ends the drain.
    loop {
        tokio::select! {
            read = async { stdout.as_mut().expect("stdout live").read(&mut buf_out).await }, if stdout.is_some() => {
                match read {
                    Ok(0) | Err(_) => stdout = None,
                    Ok(n) => push_capped(&mut out, &buf_out[..n], &mut out_truncated),
                }
            }
            read = async { stderr.as_mut().expect("stderr live").read(&mut buf_err).await }, if stderr.is_some() => {
                match read {
                    Ok(0) | Err(_) => stderr = None,
                    Ok(n) => push_capped(&mut err, &buf_err[..n], &mut err_truncated),
                }
            }
            else => break,
        }
    }
    let status = child.wait().await?;
    let mut stdout = String::from_utf8_lossy(&out).into_owned();
    if out_truncated {
        stdout.push('\n');
        stdout.push_str(CHILD_OUTPUT_TRUNCATION_MARKER);
    }
    let mut stderr = String::from_utf8_lossy(&err).into_owned();
    if err_truncated {
        stderr.push('\n');
        stderr.push_str(CHILD_OUTPUT_TRUNCATION_MARKER);
    }
    Ok((status.code(), stdout, stderr))
}

/// Appends `data` to `out` under the cap: whole chunks while under it, a
/// partial slice at the boundary, nothing once past it (`truncated`
/// latches so the caller can append the marker).
fn push_capped(out: &mut Vec<u8>, data: &[u8], truncated: &mut bool) {
    if *truncated {
        return;
    }
    let room = CHILD_OUTPUT_CAP_BYTES.saturating_sub(out.len());
    if data.len() > room {
        out.extend_from_slice(&data[..room]);
        *truncated = true;
    } else {
        out.extend_from_slice(data);
    }
}

/// Exports the session identity face (REQ-SHADOW-042-HOOKS): the constant
/// marker set that lets a hook tie its work to this session. `SHADOW_SUBAGENT`
/// and `SHADOW_ENV_FILE` export by PRESENCE — the main session and the
/// harvest-off chain export no key at all, never an empty one.
fn export_identity_face(command: &mut Command, context: &HookContext, io: &HookIO<'_>) {
    if let Some(session_id) = &context.session_id {
        command.env("SHADOW_SESSION_ID", session_id);
    }
    if let Some(effort) = &context.effort {
        command.env("SHADOW_EFFORT", effort);
    }
    if context.subagent {
        command.env("SHADOW_SUBAGENT", "1");
    }
    if let Some(env_file) = &io.env_file {
        command.env("SHADOW_ENV_FILE", env_file);
    }
}

/// Kills the process tree rooted at `pgid` (group kill on unix, taskkill /T
/// on windows). Shared by the timeout guard and any manual tree kill.
fn kill_process_tree(pgid: u32) {
    #[cfg(unix)]
    {
        // Fail closed: a group id that does not convert kills NOTHING. The
        // old minus-one sentinel turned a failed conversion into
        // `kill(-(-1)) == kill(1)` — PID 1 — a catastrophic target when
        // running as root. Unreachable under Linux's default `pid_max`, but
        // the fail-open shape must not survive (2026-09-23 audit fix).
        let Ok(pgid) = i32::try_from(pgid) else {
            return;
        };
        // SAFETY: `libc::kill` only inspects the integer process-group id;
        // the group belongs to a child this runner spawned, so the id can
        // only designate our tree while the guard alive.
        let _ = unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pgid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Group-kills the spawned tree when dropped — the timeout path drops the
/// run future, and `kill_on_drop` only reaches the direct child.
struct TreeKillGuard {
    pgid: u32,
}

impl Drop for TreeKillGuard {
    fn drop(&mut self) {
        kill_process_tree(self.pgid);
    }
}

/// A detached background hook task (async / asyncrewake).
#[derive(Debug)]
struct AsyncTask {
    hook_event: HookEvent,
    /// The dispatch inputs, moved wholesale. Every field is consumed
    /// verbatim by the background run, so flattening it into parallel
    /// fields (the pre-fix shape) only created a second place to forget
    /// when a new event payload arrived — contract 230's `cwd_changed`
    /// pair was forgotten there exactly once, and an async-mode hook saw
    /// null payload keys while the sync face carried real values.
    context: HookContext,
    allowed_env_vars: Vec<String>,
    env_spec: Vec<(String, String)>,
    vault: Option<Arc<dyn VaultResolver>>,
    timeout: std::time::Duration,
    command_kind: HookCommand,
    agent_runner: Option<Arc<dyn AgentHookRunner>>,
    /// Resolved at dispatch time by [`session_env_file`]; the background
    /// run never re-derives it (`context.session_env_dir` is cleared in
    /// [`HookRunner::background_task`] for exactly that reason).
    env_file: Option<PathBuf>,
}

impl AsyncTask {
    /// Runs the hook body once in the background, returning the raw
    /// `(exit_code, stdout, stderr)` triple on transport success. The
    /// outcome classification stays at the completion site — it consumes the
    /// SAME single source as the sync `interpret` path
    /// ([`exit_failure_message`], contract 088): a missing exit code means
    /// the hook died to a signal, which is a failure — the rewake record
    /// carries `failed:` with the signal-death wording, never a misleading
    /// `ok`. The raw triple (not a pre-classified verdict) is what the
    /// blocking predicate needs (REQ-SHADOW-041): exit code 2 and the
    /// stdout announcement live here, and only the completion site may
    /// mint a notice from them.
    async fn run(&self, env: &dyn EnvSource) -> Result<(Option<i32>, String, String), HookError> {
        let (exit_code, stdout, stderr) = run_command_kind(
            &self.command_kind,
            self.hook_event,
            &self.context,
            HookIO {
                env,
                allowed_env_vars: &self.allowed_env_vars,
                spec_env: &self.env_spec,
                vault: self.vault.as_ref(),
                env_file: self.env_file.clone(),
            },
            self.timeout,
            self.agent_runner.as_deref(),
        )
        .await?;
        Ok((exit_code, stdout, stderr))
    }
}
