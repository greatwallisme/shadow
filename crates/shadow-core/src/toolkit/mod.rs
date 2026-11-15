//! Tool system (contract 006): tool definitions, registry and orchestration.

pub mod approval_park;
pub mod ask;
pub mod orchestrator;
pub mod park;
pub mod queued_prompts;
pub mod read_state;
pub mod skill_activation;

pub use approval_park::{ParkApprovalGate, ParkedApproval};
pub use ask::{
    ParkQuestionGate, QUESTION_CLARIFY_PREFIX, QUESTION_DECLINED_TEXT, QuestionGate,
    QuestionNotify, answered_text, build_outcome, clarify_feedback,
};
pub use orchestrator::{
    CompletionWitness, ResultLimits, ToolFinishRecord, ToolFinishSender, ToolOrchestrator,
    ToolStartSender,
};
pub use park::{ParkResolve, ParkSlot};
pub use queued_prompts::{QueuedOrigin, QueuedPrompt, QueuedPrompts};
pub use skill_activation::{
    RecordedActivation, SharedSkillActivations, SkillActivationEntry, SkillActivationState,
    SkillActivationSummary,
};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use shadow_execpolicy::PermissionVerdict;
use thiserror::Error;
use zeroize::Zeroizing;

/// Interrupt behavior of a tool call when it overruns its budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InterruptBehavior {
    /// Cancel the call and backfill an error.
    Cancel,
    /// Block further calls until the outstanding call resolves or times out.
    Block,
}

/// Static description of a tool, exposed to the model as part of the tool table.
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each bool is an independent orchestration attribute (parallel safety, external output, operator-paced park, main-agent-only) — a flag-set record, not state to model"
)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    /// Read-only tools may run in parallel; state-changing tools serialize.
    pub is_concurrency_safe: bool,
    pub interrupt_behavior: InterruptBehavior,
    /// The tool's output contains untrusted external content (files, command
    /// output, remote server responses). The orchestrator enforces the
    /// contract-033 sanitize pipeline on every result of such tools at the
    /// single dispatch chokepoint, so an external-output tool cannot ship
    /// unsanitized by forgetting an in-tool call.
    pub external_output: bool,
    /// The argument key (milliseconds) that raises THIS call's outer
    /// orchestrator drop budget above the context default, clamped to
    /// `MAX_EXEC_TIMEOUT` (2026-09-01 review fix: the per-call deadline is
    /// declared here instead of an orchestrator-side tool-name match, so a
    /// second tool with a timeout argument needs no orchestrator edit).
    /// `None` for tools that always ride the context default.
    pub outer_timeout_arg: Option<&'static str>,
    /// The tool's execution parks on operator input (a question dialog) and
    /// is exempt from the per-call exec timeout: the wait is human-paced,
    /// not machine-paced. Declared here instead of an orchestrator-side
    /// tool-name match so a second parking tool needs no orchestrator edit
    /// (2026-09-11 review fix, contract 189 — same declaration pattern as
    /// `outer_timeout_arg` above).
    pub parks_on_operator: bool,
    /// The tool enforces its own whole-call deadline and must NOT be wrapped
    /// in the orchestrator's per-call outer timeout: dropping the future
    /// would discard the tool's record-completion path — for the task tool,
    /// the subagent runtime's usage/stop records (the exact loss shape
    /// review fix 188-F1 closed for cancellation, reintroduced through the
    /// timeout back door). Declared here instead of an orchestrator-side
    /// tool-name match, same pattern as `parks_on_operator` (contract 208).
    pub self_bounded: bool,
    /// The tool may only run in the main agent's registry: it needs the
    /// operator, which a subagent does not have (its caller is the parent
    /// loop's tool face, not a human). The subagent face filters on this
    /// attribute instead of a tool-name literal (2026-09-11 review fix,
    /// contract 189).
    pub main_agent_only: bool,
}

/// Errors produced while running a tool.
#[derive(Debug, Error)]
pub enum ToolError {
    #[error("tool {tool} not found in registry")]
    NotFound { tool: String },
    #[error("invalid arguments for tool {tool}: {detail}")]
    InvalidArguments { tool: String, detail: String },
    #[error("tool {tool} failed: {message}")]
    Execution { tool: String, message: String },
    #[error("tool {tool} requires permission: {reason}")]
    PermissionRequired { tool: String, reason: String },
    #[error("tool {tool} timed out")]
    TimedOut { tool: String },
    #[error("subagent executor not configured")]
    SubagentUnavailable,
}

/// The result of running a tool.
#[derive(Debug, Clone)]
pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
    /// Structured multimodal parts (contract 181). `None` for every
    /// text-only tool result — the historical shape — and `Some` only for
    /// the `read` image branch. The agent loop projects parts into the
    /// tool message's parts face; every other consumer keeps reading
    /// `text` (which for an image result carries the meta line).
    pub parts: Option<Vec<shadow_provider::ContentPart>>,
    /// Harness-generated structured notice (REQ-SHADOW-036) riding the
    /// `tool_result` event's `notice` field for the TUI/WebUI consumers.
    /// `None` for every tool but the bash cwd-reset face — the textual
    /// twin lives at the `text` tail, the structured twin travels here.
    pub notice: Option<shadow_protocol::ToolResultNotice>,
}

impl ToolOutput {
    /// Builds a successful output.
    #[must_use]
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            parts: None,
            notice: None,
        }
    }

    /// Builds a successful output carrying structured content parts
    /// (contract 181). `text` still carries the text face (the meta line)
    /// so text-only consumers render something meaningful.
    #[must_use]
    pub fn ok_with_parts(
        text: impl Into<String>,
        parts: Vec<shadow_provider::ContentPart>,
    ) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            parts: Some(parts),
            notice: None,
        }
    }

    /// Builds an error output.
    #[must_use]
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            parts: None,
            notice: None,
        }
    }
}

/// The operator's approval decision for an ask-gated call (contract 153).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approval {
    /// Proceed with the call.
    Allow,
    /// Block it; the tool fails with `PermissionRequired`.
    Deny,
}

/// Interactive approval surface for ask-gated calls (contract 153): when a
/// permission verdict is `Ask`, the tool's future PARKS on
/// [`ApprovalGate::approve`] until the operator decides. Core defines only
/// the contract — the TUI installs a dialog-backed gate; headless
/// assemblies install nothing and the call denies immediately (the
/// pre-153 behavior).
pub trait ApprovalGate: Send + Sync + std::fmt::Debug {
    /// Presents the request and resolves with the operator's decision.
    fn approve<'a>(
        &'a self,
        permission_kind: &'a str,
        tool: &'a str,
        text: &'a str,
    ) -> futures::future::BoxFuture<'a, Approval>;
}

/// Permission gate consulted by state-changing tools (bash / write).
pub trait PermissionGate: Send + Sync + std::fmt::Debug {
    /// Evaluates a command through the execution policy.
    fn evaluate(&self, command: &str) -> PermissionVerdict;

    /// Operator-initiated session allow (contract 169 revision): records the
    /// evaluated command so the same prefix stops asking for the rest of the
    /// session. The default is a no-op — gates without a session-allowlist
    /// concept (the subagent restriction wrapper) simply ignore the request,
    /// which keeps the interactive loop free of concrete-gate downcasts.
    fn approve_for_session(&self, _command: &str) {}

    /// Runtime approval-policy swap (contract 182): the TUI shift+tab mode
    /// cycle's write path. The default is a no-op for gates with no policy
    /// layer — same shape as `approve_for_session`, keeping the loop free of
    /// concrete-gate downcasts.
    fn set_policy(&self, _policy: shadow_execpolicy::ApprovalPolicy) {}

    /// Runtime deny-override swap (contract 182): the `never` half of the
    /// mode cycle — would-ask commands deny instead of parking a dialog.
    /// Default no-op, same rationale as `set_policy`.
    fn set_no_approve(&self, _no_approve: bool) {}

    /// Whole-model replacement (contract 228): the reload face rebuilds
    /// `PermissionModel` from the re-read config + rules files and hands it
    /// here — the next permission decision evaluates the new rules. Default
    /// no-op for gates without a replaceable model layer, keeping the reload
    /// face free of concrete-gate downcasts (same shape as `set_policy`).
    fn swap_model(&self, _model: shadow_execpolicy::PermissionModel) {}

    /// The live model's rules layer (contract 042 批4c2, third-party review
    /// EP-4): the reload face re-reads the rules files and compares against
    /// this to detect a DIRECT `shadow.rules` edit — one no config-key diff
    /// would ever report. The live model IS the diff baseline, so no extra
    /// snapshot state is needed. `None` for gates without a rules layer —
    /// same default shape as the other no-op faces.
    fn model_rules(&self) -> Option<shadow_execpolicy::rules::RuleFile> {
        None
    }
}

/// LSP edit-synchronization hook (contract 204): the edit / write /
/// apply_patch tools call it AFTER every successful disk write so the routed
/// language server sees the change (clear-delivered → didChange full text →
/// didSave). Core defines only the contract — `shadow-lsp`'s manager
/// implements it; `None` keeps the tools byte-identical to the pre-204
/// behavior (the zero-config zero-cost face). Failures inside the hook never
/// fail the edit: the write already landed, so the hook is fire-and-forget
/// by contract.
pub trait LspEditHook: Send + Sync + std::fmt::Debug {
    /// One file was written to disk.
    fn file_edited<'a>(&'a self, path: &'a std::path::Path) -> futures::future::BoxFuture<'a, ()>;
}

/// One drained diagnostics round (contract 204): the `<new-diagnostics>`
/// block body plus the TUI notice faces (2026-09-17 修订) — `summary` is
/// the one-line severity-count headline, `preview` the first block lines
/// verbatim. All built by the shadow-lsp block shaper (single source);
/// core only relays them into the persisted event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LspDiagnosticsInjection {
    /// The contributing server names (comma-joined when several pushed).
    pub servers: String,
    /// The injected block body (the full `<new-diagnostics>` form).
    pub content: String,
    /// Severity counts of the delivered entries plus the caps-drop count.
    pub summary: String,
    /// The first preview lines of the block, verbatim.
    pub preview: Vec<String>,
}

/// LSP diagnostics source (contract 204, D2 定夺; 2026-09-17 修订: drained
/// before every provider request assembly, the turn-start arm subsumes the
/// old turn-boundary one). Present ONLY on the main loop's context — a
/// subagent context is built field-by-field and never carries it (the
/// 子代理不注入 gate is structural, not a runtime check).
pub trait LspDiagnosticsSource: Send + Sync + std::fmt::Debug {
    /// Drains newly arrived diagnostics into the injection round when
    /// anything new was pushed, `None` otherwise (delivered-set dedup
    /// already applied).
    fn drain_diagnostics_block(&self) -> Option<LspDiagnosticsInjection>;

    /// `/clear` reset (contract 204): pending entries, the delivered set and
    /// the document-open state all clear; post-reset edits inject afresh.
    fn reset_diagnostics(&self);
}

/// [`PermissionGate`] backed by the shared execution-policy model.
///
/// Every CLI / SDK entry point wires the same model here, so the
/// permission pipeline (and the `--no-approve` override) is enforced on
/// one path instead of per-caller copies.
#[derive(Debug)]
pub struct PolicyGate(std::sync::Arc<std::sync::RwLock<shadow_execpolicy::PermissionModel>>);

impl PolicyGate {
    /// Wraps a model.
    #[must_use]
    pub fn new(model: shadow_execpolicy::PermissionModel) -> Self {
        Self(std::sync::Arc::new(std::sync::RwLock::new(model)))
    }

    /// Approves a command for the rest of the session: the session allowlist
    /// upgrades a would-ask command so the same prefix is not asked again
    /// (contract 042 production write path for `approve()`).
    pub fn approve(&self, command: &str) {
        shadow_protocol::lock::write(&self.0).approve(command);
    }

    /// Swaps the approval policy in place (contract 182): the TUI shift+tab
    /// mode cycle's runtime write path. Same lock discipline as `approve` —
    /// a poisoned lock is recovered, never propagated.
    pub fn set_policy(&self, policy: shadow_execpolicy::ApprovalPolicy) {
        shadow_protocol::lock::write(&self.0).set_policy(policy);
    }

    /// Replaces the whole model (contract 228): the reload face rebuilds
    /// `PermissionModel` from the re-read config + rules files and hands it
    /// here — the next permission decision evaluates the new rules. The
    /// session allowlist resets to whatever the new model carries (a fresh
    /// model starts empty), matching the whole-model semantics rather than
    /// a field-wise patch. Same lock discipline as `set_policy`.
    pub fn swap_model(&self, model: shadow_execpolicy::PermissionModel) {
        *shadow_protocol::lock::write(&self.0) = model;
    }

    /// Swaps the `--no-approve`-style deny override (contract 182): the
    /// `never` mode half of the shift+tab cycle — would-ask commands deny
    /// instead of parking a dialog.
    pub fn set_no_approve(&self, no_approve: bool) {
        shadow_protocol::lock::write(&self.0).set_no_approve(no_approve);
    }

    /// The live model's rules layer (contract 042 批4c2): the reload diff
    /// baseline for a direct rules-file edit. Same lock discipline as the
    /// other read faces.
    #[must_use]
    pub fn model_rules(&self) -> Option<shadow_execpolicy::rules::RuleFile> {
        Some(shadow_protocol::lock::read(&self.0).rules().clone())
    }

    /// The currently active approval policy (contract 182): the read face
    /// the TUI status bar mirrors.
    #[must_use]
    pub fn policy(&self) -> shadow_execpolicy::ApprovalPolicy {
        shadow_protocol::lock::read(&self.0).policy()
    }
}

impl PermissionGate for PolicyGate {
    fn evaluate(&self, command: &str) -> PermissionVerdict {
        shadow_protocol::lock::read(&self.0).evaluate(command)
    }

    fn approve_for_session(&self, command: &str) {
        self.approve(command);
    }

    fn set_policy(&self, policy: shadow_execpolicy::ApprovalPolicy) {
        Self::set_policy(self, policy);
    }

    fn set_no_approve(&self, no_approve: bool) {
        Self::set_no_approve(self, no_approve);
    }
    /// Delegates to the inherent whole-model swap (contract 228).
    fn swap_model(&self, model: shadow_execpolicy::PermissionModel) {
        PolicyGate::swap_model(self, model);
    }

    /// Delegates to the inherent rules read (contract 042 批4c2).
    fn model_rules(&self) -> Option<shadow_execpolicy::rules::RuleFile> {
        PolicyGate::model_rules(self)
    }
}

/// Sandboxed command execution boundary (contract 032).
///
/// `shadow-core` defines the boundary; `shadow-sandbox` implements it, so the
/// tool layer depends on the trait (not the sandbox crate) and every entry
/// point wires the same enforcement path. When no sandbox is attached,
/// commands run as plain local subprocesses (the `local_direct` default).
pub trait SandboxGate: Send + Sync + std::fmt::Debug {
    /// Runs `command` (a shell invocation) inside the sandbox boundary and
    /// returns the combined output plus a success flag. `timeout` is the
    /// caller's run deadline (the tool-context timeout): the sandboxed run
    /// must end within it — not within a fixed sandbox constant — so the
    /// bash tool's configured deadline is honoured on the sandbox path too
    /// (contract 127 R8 gate wiring).
    fn exec(
        &self,
        command: &str,
        cwd: &Path,
        timeout: std::time::Duration,
    ) -> BoxFuture<'_, Result<SandboxedOutput, String>>;

    /// Runs `command` inside the sandbox boundary with per-call extra
    /// mounts (contract 032 exec-mount injection face, the 2026-09-24
    /// review revision): `extra_writable`/`extra_readonly` are bind-mounted
    /// into THIS execution only — `local_direct` passes through unchanged,
    /// the isolated modes append their mount arguments after the configured
    /// ones. Paths must be absolute (the init-time mount rule); an
    /// implementor must never drop a caller's declared mounts silently —
    /// a wrapper that narrows the face forwards its own mounts alongside
    /// the caller's (the store-exempt wrapper's discipline).
    fn exec_with_mounts(
        &self,
        command: &str,
        cwd: &Path,
        timeout: std::time::Duration,
        extra_writable: &[PathBuf],
        extra_readonly: &[PathBuf],
    ) -> BoxFuture<'_, Result<SandboxedOutput, String>>;

    /// Resolves a path a tool wants to touch against the sandbox boundary.
    /// `Err` carries the boundary-violation description.
    fn check_path(&self, path: &Path) -> Result<(), String>;
}

/// The outcome of one sandboxed command execution.
#[derive(Debug, Clone)]
pub struct SandboxedOutput {
    /// Combined stdout + stderr, as a terminal session would show.
    pub output: String,
    /// True when the command exited with status 0.
    pub success: bool,
}

/// Runs a nested subagent turn for the `task` tool.
pub trait SubagentRunner: Send + Sync + std::fmt::Debug {
    /// Runs one nested turn with the given prompt and returns the final text.
    /// `parent_call_id` is the `task` tool call's own correlation id (the
    /// per-call context stamp): it rides every child event's origin record
    /// so presentation layers bind the child's lifecycle rows to the exact
    /// parent card instead of FIFO-guessing among pending cards. `None`
    /// when the embedder dispatched the tool outside the orchestrator's
    /// per-call stamping.
    ///
    /// `answer_as_text` marks a delegation dispatched with a `schema`: the
    /// child owes the caller a TEXT answer, so every round-terminating tool
    /// must be refused at the execution layer (it would end the child before
    /// any text existed). A runner that cannot honor it — every double and
    /// embedder — ignores it, which is safe because those runners do not
    /// arm round-terminating tools at all.
    fn run(
        &self,
        parent_call_id: Option<&str>,
        prompt: &str,
        answer_as_text: bool,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, ToolError>> + Send>>;

    /// The child's run-log path for the delegation dispatched under
    /// `parent_call_id`, when this runner kept one.
    ///
    /// The pointer exists so a caller that REJECTS a completed delegation
    /// (a `schema` mismatch on an otherwise successful run) can still name
    /// where the child's full product landed. A delegation that genuinely
    /// failed already carries the path inside its error message; this face
    /// covers the opposite asymmetry — the run SUCCEEDED, only the caller's
    /// acceptance check refused it, and without the pointer the caller
    /// concludes the work does not exist and pays for a re-dispatch. That is
    /// exactly what happened on 2026-11-15: two finders each ran 1.3 / 2.3 h,
    /// delivered 15 / 12 findings, and both were judged absent because their
    /// body began `15 findings reported:` instead of a JSON object.
    ///
    /// Default `None`: a runner that keeps no per-spawn log (every double and
    /// embedder) simply has nothing to name, and the caller falls back to the
    /// bare validation error.
    fn run_log_path(&self, _parent_call_id: Option<&str>) -> Option<std::path::PathBuf> {
        None
    }

    /// Takes the live-forward receiver for one tool segment (contract 187
    /// live forwarding, review fix 187-F7 / 188-F6): events produced by
    /// spawns admitted during the CURRENT segment stream through the
    /// returned receiver while the segment is still running, so the parent
    /// loop can forward them to the session stream and the presentation
    /// layers mid-flight. Taking the receiver RE-ARMS the channel: the
    /// events a subsequent segment produces flow through a fresh one.
    ///
    /// A runner without a live channel (or one whose receiver was already
    /// taken and dropped) returns `None` — the drain_events fallback then
    /// remains the only delivery face, which is exactly the pre-187 shape
    /// runners like the test doubles keep.
    fn take_live_receiver(&self) -> Option<tokio::sync::mpsc::Receiver<shadow_protocol::Event>> {
        None
    }

    /// The child context a spawn would derive for `spec` at `depth` — a
    /// long-term runner CAPABILITY (spawn pre-flight: hosts can inspect
    /// what a child would inherit before admitting the spawn). Its first
    /// consumer is the 124-R7 wire-assembly guard (subagent N-2, 批4c1),
    /// which drives the PRODUCTION constructor
    /// (`subagent::wire_runtime_capabilities_tuned`) and reads the derived
    /// child through the wired context's runner slot. Runners that never
    /// derive children return `None`.
    fn inherited_child_context(
        &self,
        _spec: &crate::subagent::SubagentSpec,
        _depth: u32,
    ) -> Option<crate::toolkit::ToolContext> {
        None
    }

    /// Drains the lifecycle events (`subagent_start` / `subagent_stop` /
    /// child errors) produced by completed spawns. The `task` tool forwards
    /// them into the parent turn's event stream so the session log records
    /// the child's lifecycle; runners without events return empty.
    fn drain_events(&self) -> Vec<shadow_protocol::Event> {
        Vec::new()
    }

    /// The spawnable spec catalogue as `(name, description)` pairs (contract
    /// 164 review fix F1): the model-visible listing's single source — the
    /// prompt layer renders exactly the set the runtime can dispatch. Runners
    /// without a spec table return empty.
    fn spec_pairs(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Replaces the spawnable agent catalogue mid-session (contract 228):
    /// the reload face hands the re-scanned definitions here. Default no-op
    /// — runners without a swap slot (test doubles, static embedders)
    /// ignore a reload; the production runtime implements it. Running
    /// children keep their spawn-time copies.
    fn swap_specs(&self, _specs: Vec<crate::subagent::SubagentSpec>) {}

    /// The current spec catalogue, for the reload face's baseline diff
    /// (contract 228). Default empty — runners without a catalogue have
    /// nothing to diff and their reload reports no agent changes.
    fn specs_snapshot(&self) -> Vec<crate::subagent::SubagentSpec> {
        Vec::new()
    }

    /// Starts a delegation WITHOUT waiting for it, returning an opaque handle
    /// (2026-10-19). The completion lands on [`Self::take_completions`]. A
    /// runner that cannot run detached returns `None`, and the caller falls
    /// back to the blocking [`Self::run`] path — so the background face is an
    /// optimization, never a capability a runner can silently drop.
    fn spawn_background(
        &self,
        _parent_call_id: Option<&str>,
        _prompt: &str,
    ) -> Option<BackgroundSpawn> {
        None
    }

    /// Takes every delegation that finished since the last call (2026-10-19).
    /// The host drains this at its own boundaries (idle wake / turn head) and
    /// turns each result into a parent-visible message. Default empty.
    fn take_completions(&self) -> Vec<DelegationCompletion> {
        Vec::new()
    }

    /// How many finished delegations sit in the queue, undrained (2026-10-20,
    /// review finding 15). The interactive idle face peeks BEFORE deciding
    /// whether the rewake chain cap admits a drain: past the cap the queue
    /// must stay put for the operator's next submission, and only a peek
    /// leaves it intact. Default 0 — consistent with the empty drain default.
    fn queued_completions(&self) -> usize {
        0
    }

    /// The wake source for background completions (2026-10-19). A host arms
    /// one select arm on it so a finished delegation starts a turn instead of
    /// waiting for the operator's next keystroke. Default `None` — runners
    /// with no host wiring (test doubles, bare runtimes) never wake anyone.
    fn completion_notify_internal(&self) -> Option<Arc<tokio::sync::Notify>> {
        None
    }

    /// How many detached delegations are still running (2026-10-19). A
    /// turn-driven host that must deliver every result before exiting (run)
    /// uses this to decide whether another turn is owed. Default 0.
    fn pending_background(&self) -> usize {
        0
    }

    /// Admits one unattended `completion → follow-up turn` hop (C2, the
    /// second-round audit's loop-guard item).
    ///
    /// The interactive host has bounded this chain since REQ-SHADOW-041
    /// (`REWAKE_CHAIN_CAP`): past three consecutive turns that no operator
    /// submission asked for, the completion is recorded as an event and the
    /// body is withheld. The HEADLESS hosts (run / rpc / serve) drive the
    /// SAME chain through [`crate::subagent::deliver_delegation_completions`]
    /// and had no bound at all — a model that re-dispatches a detached child
    /// on every follow-up turn self-sustains an unattended loop the operator
    /// never sees.
    ///
    /// `admit` returns `false` past the cap. Implementations start from a
    /// fresh allowance; a REAL operator submission must call
    /// [`Self::reset_completion_chain`] (the interactive host's
    /// `rewake_chain.store(0)` equivalent). Default `true` — runners with no
    /// queue never drive a chain.
    fn admit_completion_chain(&self) -> bool {
        true
    }

    /// Re-arms the completion chain (an attended turn just happened). Paired
    /// with [`Self::admit_completion_chain`]; default no-op.
    fn reset_completion_chain(&self) {}

    /// Stops ONE delegation by id (2026-10-20), leaving the parent turn
    /// running. Returns whether a live delegation carried that id — `false`
    /// means it already finished, and the caller reports that instead of
    /// pretending a stop landed.
    ///
    /// Default `false`: runners with no stop table (test doubles, bare
    /// embedders) can only be interrupted wholesale, and saying so is
    /// honest. The production runtime implements it over the per-spawn flag
    /// table.
    fn stop_subagent(&self, _subagent_id: &str) -> bool {
        false
    }

    /// The delegation ids this runner can currently stop (2026-10-20). The
    /// empty default keeps "nothing to stop" distinguishable from "not a
    /// capability", which the operator faces report differently.
    fn running_subagents(&self) -> Vec<String> {
        Vec::new()
    }

    /// Every live delegation with the binding facts a presentation surface
    /// needs to render it (2026-10-22): id, agent name, spawning `task` call
    /// id and admission instant.
    ///
    /// This is the only reliable live view over a DETACHED child: the
    /// per-segment live channel drops everything a `background: true` spawn
    /// produces after its dispatch ack, so a surface that waits for
    /// `subagent_start` records never shows one. Polling this is the
    /// authoritative alternative — entries appear at admission and disappear
    /// on every exit path of the child.
    ///
    /// Default empty, matching [`Self::running_subagents`]: a runner with no
    /// stop table has no live delegation facts to report.
    fn running_delegations(&self) -> Vec<crate::subagent::RunningDelegation> {
        Vec::new()
    }
}

/// The handle a background delegation returns to its caller (2026-10-19).
///
/// Deliberately opaque and copyable: the completion arrives through
/// [`SubagentRunner::take_completions`], not through this handle, so the host
/// needs no per-spawn bookkeeping of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundSpawn {
    /// The child's id (the session-tree correlation key).
    pub subagent_id: String,
}

/// One finished background delegation (2026-10-19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelegationCompletion {
    /// The child's id — the same value its lifecycle records carry.
    pub subagent_id: String,
    /// The agent definition the child ran.
    pub agent_name: String,
    /// The `task` call that dispatched it, when the host stamped one.
    pub parent_call_id: Option<String>,
    /// The child's final text, or the failure message. A cancelled or failed
    /// delegation carries the partial-progress digest in the same way the
    /// blocking path does, so an interrupt never loses the work done.
    pub outcome: Result<String, String>,
}

impl DelegationCompletion {
    /// The parent-visible body for this completion: the agent, the child id
    /// (the correlation key a reader can find in the session tree), the
    /// dispatch call id and the product, wrapped in the reminder envelope so
    /// it is read as a harness fact rather than as the operator speaking.
    ///
    /// Single-sourced HERE (2026-10-19) because every entry point that
    /// delivers a detached result must produce the same bytes: the
    /// interactive face submits it as the next turn, and the turn-driven
    /// faces (run / rpc / serve) inject it at their next turn boundary.
    #[must_use]
    pub fn reminder_body(&self) -> String {
        let (status, detail) = match &self.outcome {
            Ok(text) => ("completed", text.as_str()),
            Err(error) => ("failed", error.as_str()),
        };
        let cleaned = shadow_sanitize::sanitize_trusted_content(detail);
        let call = self.parent_call_id.as_deref().unwrap_or("-");
        format!(
            "{}background delegation `{}` ({}, call {call}) {status}:\n{cleaned}{}",
            shadow_instructions::REMINDER_OPEN,
            self.agent_name,
            self.subagent_id,
            shadow_instructions::REMINDER_CLOSE,
        )
    }
}

/// The remote SSH target the `ssh` tool connects to (contract 121):
/// expressed in `shadow.toml` as the optional `[ssh]` section
/// (`host` / `user` / `port` / `key_path` / `agent`).
///
/// Private key material never enters this struct (contract 030/121) — only
/// the key-file path travels. The one resolved credential here is
/// `password` (a vault-resolved value), and the hand-written `Debug` masks
/// it: no `{:?}` of an endpoint, an `SshTarget`, or a `ToolContext` may
/// ever print the plaintext (the REQ-SHADOW-040-SSH zero-material rule).
#[derive(Clone, PartialEq, Eq)]
pub struct SshEndpoint {
    /// Hostname or IP of the remote host.
    pub host: String,
    /// Login user on the remote host.
    pub user: String,
    /// SSH port (22 when unset in config).
    pub port: u16,
    /// Path to a private key file; `None` means SSH-agent auth.
    pub key_path: Option<PathBuf>,
    /// The resolved login password (REQ-SHADOW-040-SSH): `Some` only when
    /// the config declared a `vault://` reference and the assembly resolved
    /// it — a plaintext password never parses. Zeroized on drop and masked
    /// by `Debug`.
    pub password: Option<Zeroizing<String>>,
    /// Transport keepalive interval (SS-N8, 2026-10-05 批3c修订; `None` =
    /// the russh default, no keepalives). Plumbs to
    /// `SshConnectOptions.keepalive_interval` at the dial.
    pub keepalive_interval: Option<std::time::Duration>,
}

impl std::fmt::Debug for SshEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Hand-written like the vault handle's: a derived impl would render
        // the resolved password through `Zeroizing`'s transparent Debug.
        f.debug_struct("SshEndpoint")
            .field("host", &self.host)
            .field("user", &self.user)
            .field("port", &self.port)
            .field("key_path", &self.key_path)
            .field(
                "password",
                &self.password.as_ref().map(|_| shadow_protocol::REDACTED),
            )
            .field("keepalive_interval", &self.keepalive_interval)
            .finish()
    }
}

/// Why the `[ssh]` section failed to resolve into an endpoint (contract
/// 125): a three-class failure taxonomy — absent, incomplete, invalid —
/// so the `ssh` tool reports the exact misconfiguration instead of a
/// generic "no config" message, and no invalid value ever silently falls
/// back to a default.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SshConfigError {
    /// No `[ssh]` section in any configuration layer.
    #[error(
        "no [ssh] section in shadow.toml: configure host/user/port \
         (and key_path or agent) to enable the ssh tool"
    )]
    Unconfigured,
    /// The `[ssh]` section exists but a required key is missing or empty.
    #[error("[ssh] section incomplete: missing `{0}`")]
    Incomplete(&'static str),
    /// A key holds an unusable value; the expectation and the offending
    /// value are named so the fix is unambiguous.
    #[error("[ssh] {key} must be {expectation}, got {value}")]
    Invalid {
        /// The offending key (e.g. `port`, `key_path`).
        key: &'static str,
        /// What the key requires.
        expectation: &'static str,
        /// The value as written in configuration.
        value: String,
    },
}

/// Remote SSH target state for the `ssh` tool (contract 121/125).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshTarget {
    /// A fully resolved endpoint ready to dial.
    Configured(SshEndpoint),
    /// The `[ssh]` section failed to resolve; the tool reports the
    /// classified error instead of a generic message.
    Misconfigured(SshConfigError),
}

/// The resolved web-search backend the `web_search` tool talks to
/// (contract 156). Assembled ONLY from `shadow-config`'s single-source
/// resolver (`web_search_from_config`) by the host assembly points; the
/// credential travels here but never enters session output — the tool
/// error paths format classification prefixes, never the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebSearchTarget {
    /// `tavily` or `bocha` — selects the wire dialect.
    pub provider: String,
    /// The resolved API key (env-named value first, then inline literal;
    /// blank counts as unconfigured at resolution time).
    pub api_key: String,
    /// Full endpoint URL: the `base_url` override or the provider default
    /// (`https://api.tavily.com/search` /
    /// `https://api.bochaai.com/v1/web-search`).
    pub base_url: String,
}

/// The shared working-directory slot (contract 230): an `Arc<RwLock<PathBuf>>`
/// so the `/cd` apply face re-points the directory ONCE and every outstanding
/// [`ToolContext`] clone (orchestrator per-call clones, the subagent runtime's
/// base, the CLI's reload face) reads the CURRENT value at call time — the
/// `session_id` cell discipline applied to the last plain session field.
#[derive(Debug, Clone)]
pub struct CwdSlot(Arc<std::sync::RwLock<PathBuf>>);

impl CwdSlot {
    /// A slot rooted at `dir`.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self(Arc::new(std::sync::RwLock::new(dir)))
    }

    /// The current directory snapshot (clone, so the read never holds the
    /// lock across the caller's work).
    #[must_use]
    pub fn get(&self) -> PathBuf {
        shadow_protocol::lock::read(&self.0).clone()
    }

    /// Re-points the directory (contract 230 `/cd`; the caller is the
    /// idle-only apply face). A poisoned lock RECOVERS through `into_inner`
    /// — the same one-panicked-holder discipline as the hook slot.
    pub fn set(&self, dir: PathBuf) {
        *shadow_protocol::lock::write(&self.0) = dir;
    }

    /// Shares the inner cell (REQ-SHADOW-042-COMMANDS): the command
    /// dispatcher's render face holds the SAME Arc, so a `/cd` flip is live
    /// there too — sharing the cell, never a snapshot, is the point.
    #[must_use]
    pub fn shared(&self) -> Arc<std::sync::RwLock<PathBuf>> {
        Arc::clone(&self.0)
    }
}

/// The session's additional working directories (contract 232): a shared
/// cell the `/add-dir` apply face appends to and every consumer (the
/// sandbox root extension, the skills discovery union, the child-context
/// builder) reads CURRENT — the `CwdSlot` family (`Arc<RwLock<…>>`, clone
/// shares, read at call time). Canonicalized absolute paths, first-seen
/// order; `insert` is the single dedup point.
#[derive(Debug, Clone, Default)]
pub struct AdditionalDirsSlot(Arc<std::sync::RwLock<Vec<PathBuf>>>);

impl AdditionalDirsSlot {
    /// Appends `dir` when new (string-normalized dedup), returning the set
    /// after the join. A poisoned lock RECOVERS through `into_inner` — the
    /// same one-panicked-holder discipline as the cwd slot.
    #[must_use]
    pub fn insert(&self, dir: PathBuf) -> Vec<PathBuf> {
        let mut guard = shadow_protocol::lock::write(&self.0);
        if !guard
            .iter()
            .any(|held| held.to_string_lossy() == dir.to_string_lossy())
        {
            guard.push(dir);
        }
        guard.clone()
    }

    /// Replaces the whole set (2026-10-03 review F-1): the restore face on
    /// a session switch installs the TARGET session's recorded truth — a
    /// union would leak the previous session's tool domain into the next
    /// one, and there is no legitimate caller that wants keep-and-append
    /// across a switch (the seed face unions onto a fresh assembly instead).
    /// Returns the set after the replace.
    #[must_use]
    pub fn replace(&self, dirs: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut guard = shadow_protocol::lock::write(&self.0);
        *guard = dirs;
        guard.clone()
    }

    /// The current set snapshot (clone, so the read never holds the lock
    /// across the caller's work).
    #[must_use]
    pub fn get(&self) -> Vec<PathBuf> {
        shadow_protocol::lock::read(&self.0).clone()
    }

    /// Runs `f` against the live set under the read lock (2026-10-03 review
    /// F-19): hot-path consumers (the sandbox admission check runs on every
    /// file-tool call) borrow instead of cloning. `f` must not write the
    /// slot through another handle while borrowed.
    pub fn read<R>(&self, f: impl FnOnce(&[PathBuf]) -> R) -> R {
        f(&shadow_protocol::lock::read(&self.0))
    }
}

/// The additional directories' composed instruction text (contract 232):
/// the AGENTS.md/CLAUDE.md chain of the additional working directories,
/// appended AFTER the frozen assembly-time project chain at every
/// composition face. The 159/171 first-set-wins freeze discipline applies
/// to the MAIN chain only — this additive layer is the runtime-extensible
/// tail, so a mid-session `/add-dir` reaches the next rebuild and the
/// child prefix without ever rewriting the frozen snapshot.
#[derive(Debug, Clone, Default)]
pub struct AdditionalContextSlot(Arc<std::sync::RwLock<String>>);

impl AdditionalContextSlot {
    /// The current layer text (empty until an apply face sets it).
    #[must_use]
    pub fn get(&self) -> String {
        shadow_protocol::lock::read(&self.0).clone()
    }

    /// Replaces the layer text (the apply face re-composes over the whole
    /// additional set; the poisoned-lock recovery is the slot family
    /// discipline).
    pub fn set(&self, text: String) {
        let mut guard = shadow_protocol::lock::write(&self.0);
        *guard = text;
    }

    /// True when no additional text is held — the byte-identity gate every
    /// composition face reads so an unused feature changes nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        shadow_protocol::lock::read(&self.0).is_empty()
    }
}

/// Where a call runs and where its artifacts go.
///
/// The cell fields ([`CwdSlot`], [`AdditionalDirsSlot`],
/// [`AdditionalContextSlot`]) stay shared cells rather than plain values:
/// a mid-session `/cd` or `/add-dir` must reach every outstanding clone.
#[derive(Debug, Clone)]
pub struct Workspace {
    /// The shared working directory (contract 230): `/cd` re-points the one
    /// cell, every clone reads the CURRENT value at call time.
    pub cwd: CwdSlot,
    /// The session's additional working directories (contract 232): empty
    /// unless the host seeds it (`--add-dir` flag / the
    /// `[workspace] additional_directories` key) or the operator runs
    /// `/add-dir`. A shared cell, not a plain field: the subagent context
    /// builder and the sandbox root extension read the CURRENT set at call
    /// time, so a mid-session join reaches every consumer without a
    /// re-wire.
    pub additional_dirs: AdditionalDirsSlot,
    /// The additional directories' instruction layer (contract 232): the
    /// composed project-instruction text of the additional set, appended
    /// after the frozen main chain at every composition face. Empty until
    /// an apply face sets it (the byte-identity gate).
    pub additional_context: AdditionalContextSlot,
    /// The session-anchored task-store root (contract 230 review fix):
    /// frozen at construction — the task list belongs to the SESSION (the
    /// same startup-anchored discipline as the session JSONL and the
    /// resume-at-launch cwd), so a `/cd` move splits neither the store nor
    /// the exit sweep.
    pub task_root: PathBuf,
    /// Where a tool's oversized output lands (the spill face).
    pub spill_dir: PathBuf,
    /// The read-before-write freshness ledger (contract 225): the
    /// `read` tool records observations, the `edit` / `write` /
    /// `apply_patch` tools gate writes through it and refresh the entry
    /// after every successful disk write, and the turn loop scans it for
    /// externally changed files. `None` is the explicit-construction
    /// bypass (the same 193 shape as `file_history`) — production keeps
    /// the ledger wired at every assembly face; a subagent child context
    /// receives a snapshot clone (fork isolation), so a parent is forced
    /// to re-read after a child edit.
    pub read_state: Option<Arc<crate::toolkit::read_state::ReadStateTracker>>,
    /// Per-call execution timeout.
    pub timeout: std::time::Duration,
}

/// The ports a tool consults to DECIDE whether it may act.
///
/// `None` means "this capability is not installed on this host", which
/// every caller must treat as a REFUSAL, never as an allow — the headless
/// default (an approval-gated call without a gate is denied immediately,
/// the same shape the pre-existing `approval: None` already had). The
/// trait definitions themselves are unchanged: using a trait as a port is
/// what lets `shadow-lsp` implement a core port without core depending on
/// lsp.
#[derive(Debug, Clone, Default)]
pub struct Gates {
    /// The permission pipeline (contract 032 shared pipeline).
    pub permission: Option<Arc<dyn PermissionGate>>,
    /// Interactive approval gate for ask verdicts (contract 153): `None`
    /// (the headless default) denies ask-gated calls immediately.
    pub approval: Option<Arc<dyn ApprovalGate>>,
    /// The sandbox boundary (contract 032 tool-execution routing): `None`
    /// runs commands as plain local subprocesses (`local_direct` default).
    pub sandbox: Option<Arc<dyn SandboxGate>>,
    /// Interactive question gate for `AskUserQuestion` (contract 189):
    /// `None` (the headless default) fails the call with the explicit
    /// no-interactive-user error — the same shape as an ask-gated call
    /// without an approval gate.
    pub question: Option<Arc<dyn QuestionGate>>,
}

/// The ports a tool consults to OBSERVE or RECORD side effects.
///
/// These never decide whether a call may proceed; they record what it did
/// (`file_history` checkpoints, the LSP sync face, the skill activation
/// record, the Lua run report) or hand the tool a place to delegate
/// (`subagent`). A tool that cannot reach one simply records nothing.
#[derive(Debug, Clone)]
pub struct Observers {
    /// The file-checkpoint engine (contract 193): present when the host
    /// assembled checkpointing (config enabled AND a home dir resolved).
    /// The edit / write / apply_patch tools route every disk write through
    /// its write-before-edit backup — fail-open — so main-loop and
    /// subagent editors share one backup single point. `None` keeps the
    /// tools byte-identical to the pre-193 behavior.
    pub file_history: Option<std::sync::Arc<crate::filehistory::FileHistory>>,
    /// The LSP edit-synchronization hook (contract 204): the edit / write /
    /// apply_patch tools call it after every successful disk write so the
    /// routed language server sees the change. Subagent contexts inherit it
    /// (the same single sync point as `file_history`); `None` is the
    /// zero-config zero-cost face.
    pub lsp_edit: Option<Arc<dyn LspEditHook>>,
    /// The LSP turn-boundary diagnostics source (contract 204): present ONLY
    /// on the main loop's context — the subagent context builder
    /// (`child_context_for`) deliberately never carries it, so diagnostics
    /// inject at main-loop turn boundaries only.
    pub lsp_diagnostics: Option<Arc<dyn LspDiagnosticsSource>>,
    /// The memory recall port (contract 160, 2026-11-03 revision): present
    /// ONLY on the main session's context — the subagent context builder
    /// (`child_context_for`) never carries it, so a recall never injects into
    /// a child turn. The turn loop takes a settled selection before EVERY
    /// provider request.
    ///
    /// A [`std::sync::OnceLock`], not a plain `Option`, because the port is
    /// attached AFTER the loop is built (the recaller needs the agent to
    /// collect its session facts) and the context `Arc` is already shared by
    /// then — the same late-attach discipline `skill_activations` and the
    /// cancel flag use. Set-once: a second attach is refused rather than
    /// silently replacing the live port.
    pub recall: std::sync::OnceLock<Arc<dyn crate::memory::RecallSource>>,
    /// The nested-turn runner for the `task` tool (contract 188/208): absent
    /// past the delegation ceiling or on a host that never wired one, which
    /// the registry reads as "the `task` tool does not exist".
    pub subagent: Option<Arc<dyn SubagentRunner>>,
    /// The Lua sandbox run-report slot (contract 227): a script tool drops
    /// its per-run wall/CPU/memory/error report here; the orchestrator
    /// drains the slot around every call (before AND after) and rides the
    /// report on the outcome so the turn loop emits the `lua_run_report`
    /// wire event. Non-Lua tools never touch it — the drain discipline
    /// keeps a stale report from one call leaking into the next.
    pub lua_run_report: LuaRunReportSlot,
    /// The skill activation RECORD (contract 234, superseding 217's
    /// boundary): the discovered-skills snapshot plus the set of skills
    /// activated this session, shared with the turn loop (the recording
    /// face). OBSERVATION ONLY — no tool call is ever admitted or refused
    /// on it; `allowed-tools` is a declarative field. Set ONCE by the host
    /// at assembly time (the same late-attach discipline as `cancel`) and
    /// never on a subagent child context (a child neither inherits the
    /// record nor writes to it); unset on headless embedders and bare test
    /// contexts, which simply have no skills face.
    pub skill_activations:
        std::sync::OnceLock<crate::toolkit::skill_activation::SharedSkillActivations>,
    /// The debug sink every tool-owning crate emits through
    /// (REQ-SHADOW-DEBUG): the ONE handle the host installed. A tool crate
    /// reaches it from the context it already holds, so instrumentation never
    /// needs a change in `shadow-core`. The default is the inert sink, so an
    /// unarmed session pays one virtual call per site.
    pub debug: shadow_debug::SinkHandle,
}

impl Default for Observers {
    /// Every port absent; only the debug sink has a meaningful default (the
    /// inert one), which is what lets an emitting site skip the `Option`
    /// branch it would otherwise need.
    fn default() -> Self {
        Self {
            file_history: None,
            lsp_edit: None,
            lsp_diagnostics: None,
            recall: std::sync::OnceLock::new(),
            subagent: None,
            lua_run_report: LuaRunReportSlot::default(),
            skill_activations: std::sync::OnceLock::new(),
            debug: std::sync::Arc::new(shadow_debug::NullSink),
        }
    }
}

/// The debug emission face tool crates use (REQ-SHADOW-DEBUG).
///
/// A tool crate already depends on this crate for [`ToolContext`], so it
/// reaches the session's sink from the context it holds — instrumenting a tool
/// never requires touching `shadow-core`'s internals or adding a new
/// dependency edge.
pub mod debug {
    pub use shadow_debug::field::{FIELD_ATTEMPT, FIELD_BYTES, FIELD_DURATION_MS, FIELD_OK};
    pub use shadow_debug::{DebugChannel, DebugEvent, DebugReport, SinkHandle, emit_if_armed};

    use super::ToolContext;

    /// Emits `build()`'s row when — and only when — the session's sink emits
    /// traces. The closure is the point: a `silent` session never formats it.
    pub fn emit(ctx: &ToolContext, build: impl FnOnce() -> DebugEvent) {
        emit_if_armed(&**ctx.debug(), build);
    }
}

/// Remote-execution configuration.
#[derive(Debug, Clone, Default)]
pub struct Remote {
    /// Remote SSH target for the `ssh` tool (contract 121/125): absent
    /// when `shadow.toml` has no `[ssh]` section — the tool then answers
    /// with an explicit configuration error instead of being silently
    /// absent; a failed `[ssh]` resolution carries its classified error.
    pub ssh: Option<SshTarget>,
    /// Lazily-dialed SSH session cache for the `ssh` tool (contract 124):
    /// one dial per context, reused across calls; a failed dial is never
    /// cached. The outer `Arc` keeps the slot shareable across
    /// `ToolContext` clones (subagent contexts reuse the session).
    pub ssh_session: Option<SshSessionSlot>,
    /// The SSH host-key warning sink (contract 120, SS-1): the `ssh` tool's
    /// dial collects the handshake's warnings here; the turn loop reads them
    /// off the outcome and emits the `ssh_host_key` error events. Shared
    /// `Arc` (clones see the same cell), drained per call like the Lua
    /// report slot.
    pub ssh_warnings: SshWarningSlot,
    /// Optional operator-trusted bash command prefix (contract 129): when
    /// set, every `bash` tool command runs as `{prefix}\n{command}` in the
    /// same `sh -c` input — the shell session retains aliases/env, aligned
    /// with pi's `shell_command_prefix`. The prefix is operator code: it
    /// never participates in permission-gate classification (the gate
    /// evaluates only the model command) and is never set from a
    /// project-layer `shadow.toml` (security-classified key, contract
    /// 129/033 — a project repo must not inject shell into the bash tool).
    pub bash_command_prefix: Option<String>,
}

/// The session identity a tool may echo into its output.
///
/// The `Arc<RwLock<..>>` cells are shared across clones because shadow
/// re-points them mid-session (a `/resume` fork must reach every reader);
/// they are read with the poison-tolerant discipline, never unwrapped.
#[derive(Debug, Clone, Default)]
pub struct SessionFace {
    /// The live session identity (contract 174 revision, 2026-09-24):
    /// addresses the session task store. A shared cell, not a plain field,
    /// because shadow re-points the live session id at the harness fork
    /// sites (`/clear` / `/compact` / `/rewind` / `/resume` all fork) — the
    /// fork handler updates this cell and the task tools plus the reminder
    /// boundary read the CURRENT value at call time. `None` means the
    /// caller never wired an identity: the task tools answer with a
    /// classified error and the reminder boundary skips silently.
    pub session_id: std::sync::Arc<std::sync::RwLock<Option<String>>>,
    /// The session effort slot (REQ-SHADOW-042-CORE): the shared cell the
    /// `/effort` write path mirrors into, so the Bash child export reads the
    /// CURRENT level at call time — a mid-session flip reaches the very next
    /// command without a re-wire. Same cell discipline as `session_id`
    /// (poison-tolerant reads recover, never propagate).
    pub effort: std::sync::Arc<std::sync::RwLock<Option<String>>>,
    /// The session's project-instruction snapshot (contract 023/159;
    /// 2026-09-27 用户定夺·CC 对齐): the AGENTS.md/CLAUDE.md chain composed
    /// ONCE at instruction-assembly time, rendered by the subagent runtime's
    /// `compose_child_prefix` into the child prefix's project_context layer.
    /// A shared cell, not a plain field: the runner's base context is a
    /// wire-time clone, so the same shareable-slot shape as `ssh_session` /
    /// `session_id` lets the loop-side assembly freeze the string and the
    /// runner read it without a re-read or a post-wire install. First set
    /// wins (the assembly-time snapshot freeze, 158/171); no tool reads
    /// this — prompt composition only. Empty until the host sets it:
    /// headless embedders and the Minimal profile (206 — no project walk)
    /// keep the layer absent, byte-identical to the pre-decision prefix.
    pub project_context: std::sync::Arc<std::sync::OnceLock<String>>,
    /// The session's operator-supplied baseline prompt (REQ-SHADOW-056): the
    /// already-NORMALIZED text the main loop composes its prefix over, frozen
    /// once at assembly so the subagent runtime's `compose_child_prefix` can
    /// render the same identity for every child.
    ///
    /// Same shared-cell discipline as [`Self::project_context`], for the same
    /// reason: the runner's base context is a wire-time clone, so a plain
    /// field would strand the runner with whatever the host had set before
    /// wiring. `None` — the absent case — means the session runs on the
    /// bundled baseline, the byte-identical default for every embedder and
    /// for the Minimal profile (which rejects a custom baseline outright).
    pub custom_baseline: std::sync::Arc<std::sync::OnceLock<String>>,
    /// The session harvest-chain root (REQ-SHADOW-042-CORE): a CACHE of the
    /// resolved `~/.shadow/session-env/<session_id>/` directory — never the
    /// authority. `None` = off, not yet resolved, or the cache predates the
    /// current session id.
    pub session_env_dir: std::sync::Arc<std::sync::RwLock<Option<PathBuf>>>,
    /// The model-service conversation identity (REQ-SHADOW-050): the value
    /// the provider adapters put into the configured session header so the
    /// upstream can route one conversation consistently and reuse its prompt
    /// cache. Deliberately a SEPARATE cell from [`Self::session_id`]: that
    /// one addresses the session task store and is absent on delegated
    /// children, while a child still speaks for the SAME conversation on the
    /// wire (it inherits this cell's snapshot at spawn). `None` falls back to
    /// the live session id, so an ordinary session needs no extra wiring.
    pub request_session_id: std::sync::Arc<std::sync::RwLock<Option<String>>>,
    /// Whether the operator opted into the harvest chain
    /// (REQ-SHADOW-042-CONFIG): the hooks-apply face mirrors
    /// `[hooks] session_env` here. Resolution is LAZY (see
    /// [`ToolContext::session_env_dir_snapshot`]) so an apply that ran
    /// before the session id existed still lands and a fork that re-points
    /// the id never sources the previous session's files. `Arc` keeps
    /// `ToolContext: Clone` sharing one switch.
    pub session_env_requested: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whether the session's provider accepts image input (contract 181):
    /// copied from `ProviderCapability::input_modalities` at assembly time.
    /// The `read` image branch reads ONLY this flag — never a vendor name
    /// (capability single-source discipline).
    pub accepts_images: bool,
    /// The resolved web-search backend (contract 156): present only when a
    /// trusted configuration layer supplied a provider credential — the
    /// assembly face then registers `web_search`, so the tool never appears
    /// in the model's tool table unconfigured. `web_fetch` needs no target
    /// and is always registered.
    pub web_search: Option<WebSearchTarget>,
    /// The mid-turn queued-prompt injection source (contract 224): present
    /// ONLY on the main loop's context — the subagent context builder
    /// (`child_context_for`) deliberately never carries it, so a delegated
    /// child turn can never drain the operator's queue. The slot is
    /// runtime-repointable (`QueuedPromptSourceSlot::set`) because the
    /// interactive loop refreshes it at every turn entry: the closure bakes
    /// the session id for prompt-history recording, and an in-session
    /// `/resume` fork must never leave a stale one behind.
    pub queued_prompt_source: QueuedPromptSourceSlot,
}

/// The LIVE conversation identity a provider request reports (REQ-SHADOW-050).
///
/// A handle over the two shared cells of [`SessionFace`] — `request_session_id`
/// when a delegated child pinned one, else the live `session_id` — instead of a
/// `String` snapshot. The CLI learns the session id only AFTER it assembles the
/// loop (the documented order in `wire_runtime_capabilities_tuned`), so anything
/// that snapshotted at assembly time would report "no conversation" forever:
/// the auto-compaction summary generator did exactly that and sent its requests
/// without the configured session header.
#[derive(Debug, Clone, Default)]
pub struct RequestSessionIdentity {
    /// The pinned identity (a delegated child's parent conversation).
    request: std::sync::Arc<std::sync::RwLock<Option<String>>>,
    /// The live session identity the pinned cell falls back to.
    session: std::sync::Arc<std::sync::RwLock<Option<String>>>,
}

impl RequestSessionIdentity {
    /// A handle that always reports `value` — for tests and for embedders that
    /// own one conversation with no session cell.
    #[must_use]
    pub fn fixed(value: Option<String>) -> Self {
        Self {
            request: std::sync::Arc::new(std::sync::RwLock::new(value)),
            session: std::sync::Arc::new(std::sync::RwLock::new(None)),
        }
    }

    /// The identity to report right now: the pinned cell wins, else the live
    /// session id. Poison-tolerant reads recover (the cells hold plain
    /// strings), never propagate.
    #[must_use]
    pub fn snapshot(&self) -> Option<String> {
        shadow_protocol::lock::read(&self.request)
            .clone()
            .or_else(|| shadow_protocol::lock::read(&self.session).clone())
    }
}

/// Which face handed a [`ToolContext`] its call (REQ-SHADOW-042-CORE).
///
/// The two faces are mutually exclusive and exhaustive, so the marker the
/// Bash child exports (`SHADOW_SUBAGENT=1`) can never disagree with how the
/// context was actually built — the shape a settable bool marker allowed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CallOrigin {
    /// The main loop's own turn.
    #[default]
    Main,
    /// A delegated child turn (subagent runtime / `task` tool).
    Subagent,
}

impl CallOrigin {
    /// Whether this is a delegated child face.
    #[must_use]
    pub fn is_subagent(self) -> bool {
        matches!(self, Self::Subagent)
    }
}

/// Per-call metadata the orchestrator hands down.
#[derive(Debug, Clone, Default)]
pub struct CallMeta {
    /// The current call's correlation id, set per call by the orchestrator
    /// (which holds the `ToolCall` call_id at the dispatch point — contract
    /// 189 review fix: the id is HANDED to the tool, never re-derived by
    /// sniffing the event bus). `None` on contexts built outside the
    /// orchestrator (tests, embedders driving a tool directly).
    pub call_id: Option<String>,
    /// Which face handed this context its call (REQ-SHADOW-042-CORE): the
    /// Bash child mirrors `Subagent` as `SHADOW_SUBAGENT=1` and exports no
    /// key at all for `Main` (presence is the marker). An enum rather than
    /// a bool because the two faces are mutually exclusive and exhaustive —
    /// there is no representable "not a subagent, yet running inside one".
    pub origin: CallOrigin,
    /// The owning turn's cancel flag (contract 153): an ask parked on the
    /// approval gate must unwind when the turn is interrupted, so the gate
    /// await races this flag. Set by `AgentLoop::new`; `None` in tests that
    /// build a context standalone (no cancellation then).
    pub cancel: std::sync::OnceLock<crate::agent::CancelSignal>,
}

/// Shared context handed to every tool invocation.
///
/// Six domains, one per axis a tool reads: where it runs
/// ([`Workspace`]), what decides whether it may act ([`Gates`]), where it
/// records what it did ([`Observers`]), how it reaches a remote host
/// ([`Remote`]), whose session it serves ([`SessionFace`]), and which call
/// this is ([`CallMeta`]). The fields are private and each one has a
/// same-named accessor, so a new capability grows its own domain instead of
/// the shared struct, and every `Option` reads with its domain's uniform
/// meaning.
#[derive(Debug, Clone)]
pub struct ToolContext {
    workspace: Workspace,
    gates: Gates,
    observers: Observers,
    remote: Remote,
    session: SessionFace,
    call: CallMeta,
}

impl ToolContext {
    /// The shared working directory cell ([`CwdSlot`]; contract 230 —
    /// read the CURRENT value at call time, never a snapshot).
    #[must_use]
    pub fn cwd(&self) -> &CwdSlot {
        &self.workspace.cwd
    }

    /// The additional working directories cell (contract 232).
    #[must_use]
    pub fn additional_dirs(&self) -> &AdditionalDirsSlot {
        &self.workspace.additional_dirs
    }

    /// Re-points the additional working-directories cell (contract 232):
    /// the child-context builder shares the parent's cell, never a copy of
    /// its current contents.
    pub fn set_additional_dirs(&mut self, slot: AdditionalDirsSlot) {
        self.workspace.additional_dirs = slot;
    }

    /// The additional directories' composed instruction layer (contract
    /// 232).
    #[must_use]
    pub fn additional_context(&self) -> &AdditionalContextSlot {
        &self.workspace.additional_context
    }

    /// Re-points the additional instruction-layer cell (contract 232).
    pub fn set_additional_context(&mut self, slot: AdditionalContextSlot) {
        self.workspace.additional_context = slot;
    }

    /// The session-anchored task-store root (contract 230 review fix).
    #[must_use]
    pub fn task_root(&self) -> &PathBuf {
        &self.workspace.task_root
    }

    /// Where oversized tool output lands.
    #[must_use]
    pub fn spill_dir(&self) -> &PathBuf {
        &self.workspace.spill_dir
    }

    /// The read-before-write freshness ledger (contract 225); `None` is the
    /// explicit-construction bypass.
    #[must_use]
    pub fn read_state(&self) -> Option<&Arc<crate::toolkit::read_state::ReadStateTracker>> {
        self.workspace.read_state.as_ref()
    }

    /// Installs the freshness ledger (contract 225).
    pub fn set_read_state(
        &mut self,
        tracker: Option<Arc<crate::toolkit::read_state::ReadStateTracker>>,
    ) {
        self.workspace.read_state = tracker;
    }

    /// The per-call execution timeout.
    #[must_use]
    pub fn timeout(&self) -> std::time::Duration {
        self.workspace.timeout
    }

    /// Overrides the per-call execution timeout in place.
    pub fn set_timeout(&mut self, timeout: std::time::Duration) {
        self.workspace.timeout = timeout;
    }

    /// The permission gate, if this host installed one. `None` is a
    /// REFUSAL, never an allow (see [`Gates`]).
    #[must_use]
    pub fn permission(&self) -> Option<&Arc<dyn PermissionGate>> {
        self.gates.permission.as_ref()
    }

    /// Installs the permission gate (contract 032 shared pipeline).
    pub fn set_permission(&mut self, gate: Option<Arc<dyn PermissionGate>>) {
        self.gates.permission = gate;
    }

    /// The interactive approval gate, if this host installed one. `None`
    /// denies ask-gated calls immediately (contract 153).
    #[must_use]
    pub fn approval(&self) -> Option<&Arc<dyn ApprovalGate>> {
        self.gates.approval.as_ref()
    }

    /// Installs the interactive approval gate (contract 153).
    pub fn set_approval(&mut self, gate: Option<Arc<dyn ApprovalGate>>) {
        self.gates.approval = gate;
    }

    /// The sandbox boundary, if this session opted into isolation. `None`
    /// runs commands directly (`local_direct`).
    #[must_use]
    pub fn sandbox(&self) -> Option<&Arc<dyn SandboxGate>> {
        self.gates.sandbox.as_ref()
    }

    /// Installs the sandbox boundary (contract 032 tool-execution routing).
    pub fn set_sandbox(&mut self, gate: Option<Arc<dyn SandboxGate>>) {
        self.gates.sandbox = gate;
    }

    /// The interactive question gate, if this host installed one. `None`
    /// fails `AskUserQuestion` with the explicit no-interactive-user error
    /// (contract 189).
    #[must_use]
    pub fn question(&self) -> Option<&Arc<dyn QuestionGate>> {
        self.gates.question.as_ref()
    }

    /// The file-checkpoint engine (contract 193); `None` keeps the editing
    /// tools byte-identical to the pre-193 behavior.
    #[must_use]
    pub fn file_history(&self) -> Option<&Arc<crate::filehistory::FileHistory>> {
        self.observers.file_history.as_ref()
    }

    /// Installs or stands down the checkpoint engine (contract 193).
    pub fn set_file_history(&mut self, engine: Option<Arc<crate::filehistory::FileHistory>>) {
        self.observers.file_history = engine;
    }

    /// The LSP edit-synchronization hook (contract 204); `None` is the
    /// zero-config zero-cost face.
    #[must_use]
    pub fn lsp_edit(&self) -> Option<&Arc<dyn LspEditHook>> {
        self.observers.lsp_edit.as_ref()
    }

    /// Installs the LSP edit-synchronization hook (contract 204).
    pub fn set_lsp_edit(&mut self, hook: Option<Arc<dyn LspEditHook>>) {
        self.observers.lsp_edit = hook;
    }

    /// The LSP turn-boundary diagnostics source (contract 204) — main loop
    /// only by construction.
    #[must_use]
    pub fn lsp_diagnostics(&self) -> Option<&Arc<dyn LspDiagnosticsSource>> {
        self.observers.lsp_diagnostics.as_ref()
    }

    /// The memory recall port (contract 160, 2026-11-03 revision) — main
    /// session only by construction.
    #[must_use]
    pub fn recall(&self) -> Option<&Arc<dyn crate::memory::RecallSource>> {
        self.observers.recall.get()
    }

    /// Installs the memory recall port (contract 160, 2026-11-03 revision).
    /// Returns `false` when a port is already attached: the assembly attaches
    /// once, and a silent second attach would leave two live selectors.
    pub fn set_recall(&self, source: Arc<dyn crate::memory::RecallSource>) -> bool {
        self.observers.recall.set(source).is_ok()
    }

    /// The nested-turn runner behind the `task` tool (contract 188/208).
    #[must_use]
    pub fn subagent(&self) -> Option<&Arc<dyn SubagentRunner>> {
        self.observers.subagent.as_ref()
    }

    /// Installs the nested-turn runner (the `task` tool's port).
    pub fn set_subagent(&mut self, runner: Option<Arc<dyn SubagentRunner>>) {
        self.observers.subagent = runner;
    }

    /// The Lua sandbox run-report slot (contract 227): drained around every
    /// call so a stale report never rides the wrong outcome.
    #[must_use]
    pub fn lua_run_report(&self) -> &LuaRunReportSlot {
        &self.observers.lua_run_report
    }

    /// Re-points the Lua run-report slot (contract 227).
    pub fn set_lua_run_report(&mut self, slot: LuaRunReportSlot) {
        self.observers.lua_run_report = slot;
    }

    /// The debug sink (REQ-SHADOW-DEBUG): the ONE emission surface. A tool
    /// crate emits with `shadow_debug::emit_if_armed(ctx.debug(), || report)`
    /// — the builder runs only when the session emits traces.
    #[must_use]
    pub fn debug(&self) -> &shadow_debug::SinkHandle {
        &self.observers.debug
    }

    /// Installs the session's debug sink (one call at assembly).
    pub fn set_debug_sink(&mut self, sink: shadow_debug::SinkHandle) {
        self.observers.debug = sink;
    }

    /// Builder form of [`Self::set_debug_sink`].
    #[must_use]
    pub fn with_debug_sink(mut self, sink: shadow_debug::SinkHandle) -> Self {
        self.observers.debug = sink;
        self
    }

    /// The skill activation record cell (contract 234); unset on hosts with
    /// no skills face.
    #[must_use]
    pub fn skill_activations(
        &self,
    ) -> &std::sync::OnceLock<crate::toolkit::skill_activation::SharedSkillActivations> {
        &self.observers.skill_activations
    }

    /// The remote SSH target for the `ssh` tool (contract 121/125); absent
    /// means the tool reports a configuration error rather than vanishing.
    #[must_use]
    pub fn ssh(&self) -> Option<&SshTarget> {
        self.remote.ssh.as_ref()
    }

    /// Re-points the SSH target (contract 121/125).
    pub fn set_ssh(&mut self, target: Option<SshTarget>) {
        self.remote.ssh = target;
    }

    /// The lazily-dialed SSH session cache (contract 124): one dial per
    /// context, shared across clones.
    #[must_use]
    pub fn ssh_session(&self) -> Option<&SshSessionSlot> {
        self.remote.ssh_session.as_ref()
    }

    /// Re-points the SSH session cache (contract 124).
    pub fn set_ssh_session(&mut self, slot: Option<SshSessionSlot>) {
        self.remote.ssh_session = slot;
    }

    /// The SSH host-key warning sink (contract 120, SS-1): drained per call
    /// onto the outcome.
    #[must_use]
    pub fn ssh_warnings(&self) -> &SshWarningSlot {
        &self.remote.ssh_warnings
    }

    /// The operator-trusted bash command prefix (contract 129): never set
    /// from a project-layer config.
    #[must_use]
    pub fn bash_command_prefix(&self) -> Option<&str> {
        self.remote.bash_command_prefix.as_deref()
    }

    /// Re-points the operator-trusted bash command prefix (contract 129).
    pub fn set_bash_command_prefix(&mut self, prefix: Option<String>) {
        self.remote.bash_command_prefix = prefix;
    }

    /// The live session identity cell (contract 174 revision).
    #[must_use]
    pub fn session_id_cell(&self) -> &Arc<std::sync::RwLock<Option<String>>> {
        &self.session.session_id
    }

    /// The session effort cell (REQ-SHADOW-042-CORE).
    #[must_use]
    pub fn effort_cell(&self) -> &Arc<std::sync::RwLock<Option<String>>> {
        &self.session.effort
    }

    /// Shares the session effort cell (REQ-SHADOW-042-CORE): the level is
    /// session-wide, so a child reads the parent's live cell.
    pub fn set_effort_cell(&mut self, cell: Arc<std::sync::RwLock<Option<String>>>) {
        self.session.effort = cell;
    }

    /// The frozen project-instruction snapshot cell (contract 023/159).
    #[must_use]
    pub fn project_context_cell(&self) -> &Arc<std::sync::OnceLock<String>> {
        &self.session.project_context
    }

    /// Shares the frozen project-instruction cell (contract 023/159).
    pub fn set_project_context_cell(&mut self, cell: Arc<std::sync::OnceLock<String>>) {
        self.session.project_context = cell;
    }

    /// The frozen operator-baseline cell (REQ-SHADOW-056).
    #[must_use]
    pub fn custom_baseline_cell(&self) -> &Arc<std::sync::OnceLock<String>> {
        &self.session.custom_baseline
    }

    /// Shares the frozen operator-baseline cell (REQ-SHADOW-056): the child
    /// context builder hands every generation the same slot the parent
    /// froze, so no spawn re-reads the operator's file.
    pub fn set_custom_baseline_cell(&mut self, cell: Arc<std::sync::OnceLock<String>>) {
        self.session.custom_baseline = cell;
    }

    /// Whether the provider accepts image input (contract 181) — the `read`
    /// image branch reads ONLY this flag.
    #[must_use]
    pub fn accepts_images(&self) -> bool {
        self.session.accepts_images
    }

    /// Declares the provider's image-input acceptance in place.
    pub fn set_accepts_images(&mut self, accepts_images: bool) {
        self.session.accepts_images = accepts_images;
    }

    /// The resolved web-search backend (contract 156); `None` keeps
    /// `web_search` out of the tool table entirely.
    #[must_use]
    pub fn web_search(&self) -> Option<&WebSearchTarget> {
        self.session.web_search.as_ref()
    }

    /// Re-points the web-search backend (contract 156).
    pub fn set_web_search(&mut self, target: Option<WebSearchTarget>) {
        self.session.web_search = target;
    }

    /// The mid-turn queued-prompt injection slot (contract 224) — main loop
    /// only by construction.
    #[must_use]
    pub fn queued_prompt_source(&self) -> &QueuedPromptSourceSlot {
        &self.session.queued_prompt_source
    }

    /// The current call's correlation id (contract 189 review fix).
    #[must_use]
    pub fn call_id(&self) -> Option<&str> {
        self.call.call_id.as_deref()
    }

    /// Stamps the current call's correlation id (the orchestrator's dispatch
    /// point).
    pub fn set_call_id(&mut self, call_id: Option<String>) {
        self.call.call_id = call_id;
    }

    /// Which face handed this context its call (REQ-SHADOW-042-CORE).
    #[must_use]
    pub fn origin(&self) -> CallOrigin {
        self.call.origin
    }

    /// Records the calling face (the subagent child-context builder is the
    /// only writer of [`CallOrigin::Subagent`]).
    pub fn set_origin(&mut self, origin: CallOrigin) {
        self.call.origin = origin;
    }

    /// The owning turn's cancel flag cell (contract 153); empty on contexts
    /// built outside a turn.
    #[must_use]
    pub fn cancel(&self) -> &std::sync::OnceLock<crate::agent::CancelSignal> {
        &self.call.cancel
    }
}

/// The SSH host-key warning slot: messages cross the tool channel as raw
/// strings; the turn loop owns the event coordinates (seq/turn_id) and
/// renders them through `shadow_ssh::ssh_warning_event`'s kind spelling.
pub type SshWarningSlot = Arc<std::sync::Mutex<Vec<String>>>;

/// One Lua run-report slot (contract 227): the `Arc` keeps the slot
/// shareable across `ToolContext` clones (the orchestrator's per-call clone
/// and the base context see the same cell); the `Mutex` guards the swap;
/// the inner `Option` is empty except while a report is in flight.
pub type LuaRunReportSlot = Arc<std::sync::Mutex<Option<LuaRunReport>>>;

/// The per-run Lua sandbox report as it crosses the tool channel (contract
/// 227). A script tool drops it into the context slot; the orchestrator
/// drains it onto the outcome; the turn loop projects the fields into the
/// flat `lua_run_report` wire variant. `shadow-lua` builds it from its own
/// `SandboxRunReport` (core holds no VM types).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LuaRunReport {
    /// The script tool's registered name.
    pub tool: String,
    /// The orchestrator call id (`None` off the tool channel).
    pub call_id: Option<String>,
    /// Whether the run produced a usable result.
    pub ok: bool,
    /// Wall-clock duration in milliseconds.
    pub wall_ms: u64,
    /// Per-thread CPU time in milliseconds (`None` when the platform clock
    /// is unavailable).
    pub cpu_ms: Option<u64>,
    /// The VM's memory usage at completion (bytes).
    pub memory_bytes: u64,
    /// Classified error kind (`limit` / `script`) when the run failed.
    pub error_kind: Option<String>,
    /// The error message when the run failed.
    pub error: Option<String>,
    /// Byte-capped `shadow.terminal.write` text from the run.
    pub terminal_output: Option<String>,
}

/// The default per-call execution timeout (2026-09-01 CC parity revision —
/// the CC reference resolves 120 s from `BASH_DEFAULT_TIMEOUT_MS`; the
/// previous shadow default of 30 s cut off long builds and `find`-class
/// commands): shared by [`ToolContext::new`] and the interactive `!`
/// direct-exec path (contract 141) so both faces bound a command alike
/// instead of growing a second literal that drifts from the tool budget.
/// `[tools] exec_timeout_secs` overrides the default; the bash tool's
/// per-call `timeout` argument extends a single call up to
/// [`MAX_EXEC_TIMEOUT`].
//
// Single-sourced from `shadow-config`'s seconds constants (2026-09-01
// review fix): a second literal pair here would let the config resolver's
// default/cap and the runtime's default/clamp drift apart silently — both
// faces now derive from one definition.
pub const DEFAULT_EXEC_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(shadow_config::DEFAULT_EXEC_TIMEOUT_SECS);

/// The maximum per-call execution timeout (CC parity with
/// `BASH_MAX_TIMEOUT_MS`): the bash tool's per-call `timeout` argument
/// clamps here, and `shadow-config`'s `resolve_tool_limits` rejects a
/// config key beyond it. Derived from the same constant the resolver
/// checks — the clamp and the config rejection can never disagree.
pub const MAX_EXEC_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(shadow_config::MAX_EXEC_TIMEOUT_SECS);

/// One cached SSH session slot (contract 124): the `Arc` keeps the slot
/// shareable across `ToolContext` clones (subagent contexts reuse the
/// session); the `Mutex` guards the lazy one-time dial; the inner
/// `Option` stays empty until the first successful dial.
pub type SshSessionSlot = Arc<std::sync::Mutex<Option<Arc<dyn crate::builtin::RemoteExecSession>>>>;

/// The mid-turn queued-prompt injection source (contract 224): called by
/// the request loop at every tool boundary, returns the prompt lines that
/// join the NEXT request as tail user messages. The host owns WHAT may
/// inject (the CLI hands out only `SubmitRoute::Prompt` lines and records
/// prompt history at the consumption point) — core appends whatever the
/// source returns and drains once, so provider retries re-read the
/// appended messages instead of re-draining.
pub type QueuedPromptSource = dyn Fn() -> Vec<String> + Send + Sync;

/// The shared slot holding the injection source (contract 224): a
/// `Debug`/`Clone`-transparent cell so it can sit on the derived
/// `ToolContext` — the closure is opaque to formatting (only its presence
/// is reported), and a clone shares the SAME slot, so a `/resume` re-point
/// is visible through every handle. A poisoned lock is recovered, never
/// propagated (same discipline as the session-id cell).
#[derive(Default)]
pub struct QueuedPromptSourceSlot(
    std::sync::Arc<std::sync::RwLock<Option<Arc<QueuedPromptSource>>>>,
);

impl std::fmt::Debug for QueuedPromptSourceSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let armed = shadow_protocol::lock::read(&self.0).is_some();
        f.debug_struct("QueuedPromptSourceSlot")
            .field("armed", &armed)
            .finish()
    }
}

impl Clone for QueuedPromptSourceSlot {
    fn clone(&self) -> Self {
        Self(std::sync::Arc::clone(&self.0))
    }
}

impl QueuedPromptSourceSlot {
    /// Re-points the source; `None` stands the injection face down.
    pub fn set(&self, source: Option<Arc<QueuedPromptSource>>) {
        *shadow_protocol::lock::write(&self.0) = source;
    }

    /// An owned snapshot so the turn loop never holds the slot lock across
    /// an await point.
    #[must_use]
    pub fn get(&self) -> Option<Arc<QueuedPromptSource>> {
        shadow_protocol::lock::read(&self.0).clone()
    }
}

impl ToolContext {
    /// Builds a context rooted at `cwd`.
    #[must_use]
    pub fn new(cwd: PathBuf, spill_dir: PathBuf) -> Self {
        Self {
            workspace: Workspace {
                cwd: CwdSlot::new(cwd.clone()),
                additional_dirs: AdditionalDirsSlot::default(),
                additional_context: AdditionalContextSlot::default(),
                task_root: cwd,
                spill_dir,
                read_state: None,
                timeout: DEFAULT_EXEC_TIMEOUT,
            },
            gates: Gates::default(),
            observers: Observers::default(),
            remote: Remote::default(),
            session: SessionFace::default(),
            call: CallMeta::default(),
        }
    }

    /// Re-points the live session identity (contract 174 revision): the
    /// harness fork sites (`/clear` / `/compact` / `/rewind` / `/resume`)
    /// call this alongside their session-id swap so the task tools and the
    /// reminder boundary address the current session's store.
    pub fn set_session_id(&self, session_id: Option<String>) {
        *shadow_protocol::lock::write(&self.session.session_id) = session_id;
    }

    /// Mirrors the session effort level into the shared cell
    /// (REQ-SHADOW-042-CORE): the `/effort` write path calls this in the
    /// SAME function that writes the provider and the latch, so the three
    /// faces cannot drift.
    pub fn set_effort_level(&self, effort: Option<String>) {
        *shadow_protocol::lock::write(&self.session.effort) = effort;
    }

    /// The CURRENT effort snapshot for the Bash child export
    /// (REQ-SHADOW-042-CORE): poison-tolerant, same discipline as the
    /// session-id snapshot.
    #[must_use]
    pub fn effort_snapshot(&self) -> Option<String> {
        shadow_protocol::lock::read(&self.session.effort).clone()
    }

    /// The harvest-chain root snapshot for the Bash child prefix and the
    /// hook `SHADOW_ENV_FILE` export (REQ-SHADOW-042-CORE/HOOKS). The
    /// resolution is LAZY against the CURRENT session id, and the laziness
    /// is the wiring contract, not a convenience: the hooks-apply face runs
    /// BEFORE the session id exists on the run/interactive/serve faces, and
    /// the fork sites (`/clear` / `/rewind` / `/resume`) re-point the id
    /// later — an eagerly-installed directory would either never appear or
    /// keep sourcing the previous session's harvested exports into the
    /// fork. The cached root therefore only counts while it still names the
    /// current session. Creation is best-effort: the harvest prefix
    /// tolerates a missing directory (the glob matches nothing), so a
    /// failed create degrades to silence, never an error.
    #[must_use]
    pub fn session_env_dir_snapshot(&self) -> Option<PathBuf> {
        if !self
            .session
            .session_env_requested
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return None;
        }
        let session_id = self.session_id_snapshot()?;
        let cached = shadow_protocol::lock::read(&self.session.session_env_dir).clone();
        if let Some(dir) = cached
            && dir
                .file_name()
                .is_some_and(|name| name.to_string_lossy() == session_id)
        {
            return Some(dir);
        }
        let dir = shadow_protocol::platform::home_dir()?
            .join(".shadow")
            .join("session-env")
            .join(&session_id);
        let _ = std::fs::create_dir_all(&dir);
        *shadow_protocol::lock::write(&self.session.session_env_dir) = Some(dir.clone());
        Some(dir)
    }

    /// Arms or disarms the harvest chain (REQ-SHADOW-042-CONFIG): the
    /// hooks-apply face mirrors `[hooks] session_env` here. The OFF arm
    /// also clears the cached root so a mid-session opt-out stops sourcing
    /// immediately; the ON arm only arms the switch — the directory itself
    /// is derived lazily (see [`ToolContext::session_env_dir_snapshot`]).
    pub fn set_session_env_enabled(&self, enabled: bool) {
        self.session
            .session_env_requested
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
        if !enabled {
            *shadow_protocol::lock::write(&self.session.session_env_dir) = None;
        }
    }

    /// Reads the session identity cell (contract 174 revision, 2026-09-25
    /// cleanup): the single read face for the cell — the agent loop's
    /// boundary/emitter snapshot and the task store's guard both delegate
    /// here, so the poison-tolerant semantics (the cell is a plain string;
    /// its interior state stays valid across a panicking reader) exist in
    /// exactly one place.
    #[must_use]
    pub fn session_id_snapshot(&self) -> Option<String> {
        shadow_protocol::lock::read(&self.session.session_id).clone()
    }

    /// The conversation identity the provider adapters put into their
    /// configured session header (REQ-SHADOW-050): the explicit cell when a
    /// subagent inherited one, else the LIVE session id. Reading the live
    /// cell (rather than snapshotting at assembly) keeps a harness fork
    /// (`/clear` / `/resume`) reflected in the very next request.
    #[must_use]
    pub fn request_session_id_snapshot(&self) -> Option<String> {
        self.request_session_identity().snapshot()
    }

    /// The LIVE handle on the conversation identity (REQ-SHADOW-050): callers
    /// that construct a long-lived object BEFORE the session id exists (the
    /// auto-compaction summary generator installed at wire time) hold this
    /// instead of a snapshot, so the id resolved a moment later still reaches
    /// their requests.
    #[must_use]
    pub fn request_session_identity(&self) -> RequestSessionIdentity {
        RequestSessionIdentity {
            request: Arc::clone(&self.session.request_session_id),
            session: Arc::clone(&self.session.session_id),
        }
    }

    /// Pins an explicit conversation identity for this context (REQ-SHADOW-050):
    /// the subagent spawn face uses it to keep a child's wire requests
    /// speaking for the parent conversation without giving the child a
    /// session id (that cell addresses the task store and stays absent).
    pub fn set_request_session_id(&self, session_id: Option<String>) {
        *shadow_protocol::lock::write(&self.session.request_session_id) = session_id;
    }

    /// Attaches a permission gate (contract 032 shared pipeline).
    #[must_use]
    pub fn with_permission(mut self, gate: Arc<dyn PermissionGate>) -> Self {
        self.gates.permission = Some(gate);
        self
    }

    /// Declares the provider's image-input acceptance (contract 181),
    /// resolved from `ProviderCapability::input_modalities` at assembly
    /// time — the tool layer never re-derives it.
    #[must_use]
    pub fn with_accepts_images(mut self, accepts_images: bool) -> Self {
        self.session.accepts_images = accepts_images;
        self
    }

    /// Attaches the interactive approval gate (contract 153).
    #[must_use]
    pub fn with_approval(mut self, gate: Arc<dyn ApprovalGate>) -> Self {
        self.gates.approval = Some(gate);
        self
    }

    /// Attaches the interactive question gate (contract 189), the
    /// `AskUserQuestion` park surface — same injection-point shape as
    /// [`Self::with_approval`].
    #[must_use]
    pub fn with_question(mut self, gate: Arc<dyn QuestionGate>) -> Self {
        self.gates.question = Some(gate);
        self
    }

    /// Attaches the file-checkpoint engine (contract 193) — the assembly
    /// face for the write-before-edit backup single point. Same
    /// injection-point shape as [`Self::with_approval`].
    #[must_use]
    pub fn with_file_history(
        mut self,
        engine: std::sync::Arc<crate::filehistory::FileHistory>,
    ) -> Self {
        self.observers.file_history = Some(engine);
        self
    }

    /// Attaches the read-before-write freshness ledger (contract 225):
    /// every production assembly face wires one shared tracker (the
    /// structural guard pins the five faces); the `None` default keeps an
    /// explicitly-constructed context byte-identical to the pre-225
    /// behavior.
    #[must_use]
    pub fn with_read_state(
        mut self,
        tracker: Arc<crate::toolkit::read_state::ReadStateTracker>,
    ) -> Self {
        self.workspace.read_state = Some(tracker);
        self
    }

    /// Drops every freshness-ledger entry (contract 225 fork disposition):
    /// every conversation-identity change voids old observations — the
    /// `/clear` / `/compact` / `/partial-compact` / `/resume` (Confirm and
    /// fork arms) / `/rewind` handlers call this alongside their session-id
    /// swap, so the model re-reads before its next write. The core
    /// conversation-replacement faces (compaction rounds, resume rebuild,
    /// session clear) clear through `finish_store_replacement` with the
    /// same semantics. Poison-tolerant like every ledger face.
    pub fn clear_read_state(&self) {
        if let Some(tracker) = self.workspace.read_state.as_ref() {
            tracker.clear();
        }
    }

    /// Attaches the LSP edit-synchronization hook (contract 204) — the
    /// assembly face for the after-write didChange/didSave sync. Same
    /// injection-point shape as [`Self::with_file_history`].
    #[must_use]
    pub fn with_lsp_edit_hook(mut self, hook: Arc<dyn LspEditHook>) -> Self {
        self.observers.lsp_edit = Some(hook);
        self
    }

    /// Attaches the LSP turn-boundary diagnostics source (contract 204) —
    /// MAIN LOOP ONLY: subagent contexts are built field-by-field and never
    /// receive this field, so the attachment can never leak into a child.
    #[must_use]
    pub fn with_lsp_diagnostics(mut self, source: Arc<dyn LspDiagnosticsSource>) -> Self {
        self.observers.lsp_diagnostics = Some(source);
        self
    }

    /// Attaches the mid-turn queued-prompt injection source (contract 224) —
    /// MAIN LOOP ONLY: subagent contexts are built field-by-field and never
    /// receive this field, so the attachment can never leak into a child.
    /// Same injection-point shape as [`Self::with_lsp_diagnostics`]; a host
    /// that re-points the source at runtime goes through
    /// `self.session.queued_prompt_source.set` directly (the slot is the single
    /// runtime face — 224 review F-11 retired the one-line wrappers).
    #[must_use]
    pub fn with_queued_prompt_source(self, source: Arc<QueuedPromptSource>) -> Self {
        self.session.queued_prompt_source.set(Some(source));
        self
    }

    /// Stands the file-checkpoint engine down for this context (contract
    /// 193 review): a host face that never persists a session file (rpc)
    /// would otherwise write backup blobs no checkpoint line ever indexes
    /// — the engine only pays its way where a session can carry it.
    #[must_use]
    pub fn without_file_history(mut self) -> Self {
        self.observers.file_history = None;
        self
    }

    /// Attaches a sandbox boundary (contract 032 tool-execution routing).
    #[must_use]
    pub fn with_sandbox(mut self, gate: Arc<dyn SandboxGate>) -> Self {
        self.gates.sandbox = Some(gate);
        self
    }

    /// Attaches the skill activation record (contract 234): the host
    /// bridges its discovered skills into [`SkillActivationEntry`] records
    /// at construction time (the 171 snapshot discipline — mid-session disk
    /// changes reach the next session, never this snapshot). Single-attach
    /// by discipline: a second call on the same context is builder misuse,
    /// so debug builds fail loudly (review fix TS-9) instead of the host
    /// keeping the FIRST snapshot without knowing it.
    #[must_use]
    pub fn with_skill_activations(
        self,
        activations: crate::toolkit::skill_activation::SharedSkillActivations,
    ) -> Self {
        let attached = self.observers.skill_activations.set(activations);
        debug_assert!(
            attached.is_ok(),
            "with_skill_activations attached twice: the assembly-time skill snapshot (contract \
             234) must be set exactly once; the second record was silently discarded"
        );
        self
    }

    /// Attaches the skill snapshot in place on an already-shared context —
    /// the face the CLI assembly drives (review fix V-7: the raw
    /// `skill_activations.set` call became this named, documented method so
    /// the two attach faces cannot drift).
    ///
    /// IDEMPOTENT BY CONTRACT, unlike [`Self::with_skill_activations`]: the
    /// assembly may re-run (a late prompt recompose, the snapshot-freeze
    /// tests), and the FIRST snapshot stays — mid-session discovery
    /// changes never re-flow into the assembled session (contract 171).
    /// The ignored `Err` here is the designed freeze outcome, not a silent
    /// loss; the loud assert lives only on the builder face.
    pub fn attach_skill_activations(
        &self,
        activations: crate::toolkit::skill_activation::SharedSkillActivations,
    ) {
        let _ = self.observers.skill_activations.set(activations);
    }

    /// Freezes the session's project-instruction snapshot for the subagent
    /// child prefix (contract 023/159; 2026-09-27 用户定夺·CC 对齐). Called
    /// by the host at instruction-assembly time — the same face that
    /// discovers the string for the parent prompt — so the parent prompt
    /// and every child prefix render the SAME composed bytes. First set
    /// wins: a later assembly on the same loop keeps the original snapshot
    /// (the 158/171 freeze; the ignored `Err` here is the designed freeze
    /// outcome, same shape as [`Self::attach_skill_activations`]). Returns whether
    /// THIS call won the freeze.
    ///
    /// Host pairing obligation (review fix F-7): the CLI assembly calls
    /// this at its single discovery point, and the SDK's
    /// `override_system_prompt` deliberately does not — an embedder whose
    /// own prompt carries the AGENTS.md/CLAUDE.md chain must pair that
    /// override with a freeze of the same text here, or its child prefixes
    /// render no project layer while the parent prompt does.
    pub fn set_project_context(&self, project_context: String) -> bool {
        self.session.project_context.set(project_context).is_ok()
    }

    /// The frozen project-instruction snapshot, for prompt composition
    /// (`compose_child_prefix`); empty until the host freezes one.
    #[must_use]
    pub fn project_context(&self) -> &str {
        self.session
            .project_context
            .get()
            .map_or("", String::as_str)
    }

    /// Freezes the session's operator-supplied baseline prompt
    /// (REQ-SHADOW-056) for the subagent child prefix. Called by the host at
    /// baseline-resolution time, AFTER
    /// [`shadow_core::prompt::normalize_custom_baseline`] ran — the stored
    /// text is already composable, so a child prefix and the parent prompt
    /// cannot disagree about marker shapes.
    ///
    /// First set wins (the same assembly-time freeze as
    /// [`Self::set_project_context`]). Returns whether THIS call won.
    pub fn set_custom_baseline(&self, baseline: String) -> bool {
        self.session.custom_baseline.set(baseline).is_ok()
    }

    /// The frozen operator baseline, when the session runs on one;
    /// `None` means the bundled asset applies.
    #[must_use]
    pub fn custom_baseline(&self) -> Option<&str> {
        self.session.custom_baseline.get().map(String::as_str)
    }

    /// Attaches a fully resolved SSH endpoint for the `ssh` tool (contract
    /// 124/128): the embedder/SDK injection point — contexts built by
    /// `shadow_sdk::gated_context` never read `shadow.toml`, so hosts
    /// parse the `[ssh]` section and attach the endpoint here. The session
    /// slot is assembled in the same step (contract 124 R7: the injection
    /// point is a complete, reusable ssh context — endpoint AND cache slot,
    /// never a split assembly that redials on every call).
    #[must_use]
    pub fn with_ssh(mut self, endpoint: SshEndpoint) -> Self {
        self.remote.ssh = Some(SshTarget::Configured(endpoint));
        self.remote.ssh_session = Some(Arc::new(std::sync::Mutex::new(None)));
        self
    }

    /// Attaches an operator-trusted bash command prefix (contract 129): the
    /// embedder/SDK injection point, aligned with [`Self::with_ssh`]. The
    /// value travels as-is and is concatenated ahead of every `bash`
    /// command (`{prefix}\n{command}`). Security boundary: only trusted
    /// layers may source it — never a project-layer `shadow.toml`
    /// (contract 129/033), so hosts parse the `tools.bash.command_prefix`
    /// key from the trusted config layers and attach it here.
    #[must_use]
    pub fn with_bash_command_prefix(mut self, prefix: String) -> Self {
        self.remote.bash_command_prefix = Some(prefix);
        self
    }

    /// Attaches the resolved web-search backend (contract 156): the single
    /// injection point mirroring [`Self::with_ssh`]. Hosts resolve
    /// `[web.search.*]` through `shadow-config`'s single-source resolver and
    /// attach the result here; the registration face checks the field to
    /// decide whether `web_search` enters the tool table at all.
    #[must_use]
    pub fn with_web_search(mut self, target: WebSearchTarget) -> Self {
        self.session.web_search = Some(target);
        self
    }

    /// Overrides the per-call execution timeout (2026-09-01 CC parity): the
    /// default is [`DEFAULT_EXEC_TIMEOUT`] (now 120 s); the host resolves
    /// `[tools] exec_timeout_secs` through `shadow-config`'s
    /// `resolve_tool_limits` and attaches it here — the single injection
    /// point mirroring [`Self::with_ssh`].
    #[must_use]
    pub fn with_exec_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.workspace.timeout = timeout;
        self
    }
}

/// A runnable tool.
pub trait Tool: Send + Sync + std::fmt::Debug {
    /// The tool's static definition.
    fn definition(&self) -> &ToolDefinition;

    /// Whether calling this tool ENDS the caller's tool-round loop
    /// (2026-10-20).
    ///
    /// This is the harness-side half of a checkable completion condition: a
    /// delegation whose only stop condition is its own judgement that the
    /// work is done has no terminal state, which is how two review finders
    /// each ran 110+ model rounds over 53 minutes with 0.8 s of actual tool
    /// time. A tool returning `true` gives the executor a state it can check
    /// (the call happened) instead of prose it must interpret.
    ///
    /// Defaults to `false`, so the existing definitions are untouched; only
    /// the reporting face opts in, and only a loop that armed
    /// [`crate::agent::AgentLoop::with_round_terminating_tools`] honors it.
    fn terminates_round(&self) -> bool {
        false
    }

    /// Executes the tool with parsed `args`.
    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>>;
}

/// Where an extension tool came from (contract 164 fourth revision): the
/// registry records the tier per extension slot so same-name arbitration is
/// decided by DATA, not by call order. The hierarchy is a fixed total order
/// (review fix TS-4: this paragraph IS the hierarchy, stated once):
/// `LuaGlobal` < `LuaProject` < `Mcp` — a global script yields to a project
/// script (the project-first direction the skills discovery order and the
/// config layer merge follow), and both script tiers yield to an MCP server
/// tool. Nothing replaces a built-in (077).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ExtensionTier {
    /// A script from the operator's global lua directory: the lowest
    /// extension authority.
    LuaGlobal,
    /// A script from the trusted project's lua directory: beats a global
    /// script, yields only to an MCP tool.
    LuaProject,
    /// An MCP server tool: the highest authority — refusing to be replaced
    /// keeps a wired server's surface from silently vanishing when a script
    /// reuses its name.
    Mcp,
}

impl ExtensionTier {
    /// The human-readable tier label for refusal diagnostics.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            ExtensionTier::Mcp => "an MCP server tool",
            ExtensionTier::LuaGlobal => "a global lua script",
            ExtensionTier::LuaProject => "a project lua script",
        }
    }
}

/// The outcome of [`ToolRegistry::register_extension_replacing`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionRegisterOutcome {
    /// The tool registered into a free slot.
    Registered,
    /// The tool took over a slot an earlier extension registration held; the
    /// payload is the REPLACED tool's tier label.
    Replaced(&'static str),
    /// The name is owned by a built-in and the registration was refused
    /// (077); the payload names the incumbent.
    RefusedByBuiltIn(String),
    /// A higher-tier extension owns the name and does not yield (164 fourth
    /// revision: under the fixed order `LuaGlobal < LuaProject < Mcp` a
    /// name is never taken by a LOWER tier, whatever the tier currently
    /// holding it); the payload names the incumbent's tier.
    RefusedByTier(&'static str),
}

/// A registry of tools with a fixed insertion order (contract 006 §7.1).
///
/// Internal mutability (contract 186): the maps ride `RwLock`s so a
/// registry shared as `Arc<ToolRegistry>` accepts late registrations — the
/// interactive entry wires MCP servers on a background task and lands their
/// tools from the event-loop arm while the same `Arc` is already held by
/// the agent loop, the orchestrator and the prompt composer. Locks are
/// short-lived (single map operation); no guard is ever held across an
/// `.await`.
#[derive(Debug, Default)]
pub struct ToolRegistry {
    tools: std::sync::RwLock<indexmap::IndexMap<String, Arc<dyn Tool>>>,
    /// The extension tier per extension-registered name (077/164). Built-in
    /// registration never touches this map, so the replace-capable
    /// extension path can tell which slot it is looking at: an absent name
    /// is a built-in, a present name carries its tier for arbitration.
    extension_tiers: std::sync::RwLock<std::collections::BTreeMap<String, ExtensionTier>>,
}

/// The name shape every extension tool (lua / MCP / future plugin sources)
/// must satisfy (contract 012 revision, review round single source):
/// `[A-Za-z0-9_-]`, 1..=64 chars. The name rides VERBATIM into the wire
/// tool table and the prompt's `{{TOOLS}}` listing (no source prefix), so an
/// out-of-shape name is rejected at registration — rewriting would
/// desynchronize the call name from the source's expectation, making
/// rejection with a diagnostic the only self-consistent arm. Every
/// extension face enforces THIS one predicate: shadow-mcp's two
/// registration entries and the lua script bridge.
#[must_use]
pub fn is_valid_extension_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

impl ToolRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a tool, preserving insertion order.
    pub fn register(&self, tool: Arc<dyn Tool>) {
        shadow_protocol::lock::write(&self.tools).insert(tool.definition().name.clone(), tool);
    }

    /// Registers an extension tool (lua / MCP / future plugin sources) at
    /// the caller's [`ExtensionTier`], arbitrating same-name collisions by
    /// the tier hierarchy (contract 164 fourth revision; review fix TS-2:
    /// this is a thin convenience wrapper over
    /// [`Self::register_extension_replacing`] — the single arbiter — not a
    /// separate skip-on-collision channel).
    ///
    /// `register` keeps its direct-insert semantics for the built-in
    /// registration path; every extension source MUST go through this tier-
    /// arbitrated guard so a Project-tier plugin can never replace a
    /// built-in by redeclaring its name. Returns the refused tool's name
    /// when a built-in or an equal-or-higher extension tier owns the name;
    /// a successful registration (free slot OR replacing a strictly lower
    /// tier) returns `None`.
    pub fn register_extension(&self, tool: Arc<dyn Tool>, tier: ExtensionTier) -> Option<String> {
        let name = tool.definition().name.clone();
        match self.register_extension_replacing(tool, tier) {
            ExtensionRegisterOutcome::Registered | ExtensionRegisterOutcome::Replaced(_) => None,
            ExtensionRegisterOutcome::RefusedByBuiltIn(_)
            | ExtensionRegisterOutcome::RefusedByTier(_) => Some(name),
        }
    }

    /// Registers an extension tool, arbitrating same-name collisions by the
    /// caller's [`ExtensionTier`] (contract 164 fourth revision): a higher
    /// tier replaces a lower one and the replacement is REPORTED; equal or
    /// lower tiers are refused with the incumbent's tier named. The tier
    /// hierarchy — not the call order — decides, so adding a layer or
    /// reordering passes cannot silently flip the project-over-global
    /// direction.
    ///
    /// The 077 rule this preserves: a BUILT-IN is untouchable — a name owned
    /// by `register` is refused exactly like [`Self::register_extension`],
    /// and an MCP server tool never yields to a script tier, so a wired
    /// server's surface cannot silently vanish.
    pub fn register_extension_replacing(
        &self,
        tool: Arc<dyn Tool>,
        tier: ExtensionTier,
    ) -> ExtensionRegisterOutcome {
        let name = tool.definition().name.clone();
        // The arbitrate-and-write runs under ONE pair of write guards (review
        // fix TS-5 collapsed each phase, review fix V-5 collapsed the gap
        // between the phases): a read-then-write split lets two concurrent
        // registrants both observe a free slot and both write — the second
        // overwriting the first regardless of tier, the loser vanishing with
        // BOTH callers reading success. Lock order is tiers → tools, matching
        // every other composed scope on this registry, so a concurrent plain
        // `register` (tools write alone) cannot deadlock against this path.
        let mut tiers = shadow_protocol::lock::write(&self.extension_tiers);
        let mut tools = shadow_protocol::lock::write(&self.tools);
        let name_taken = tools.contains_key(&name);
        let incumbent_tier = tiers.get(&name).copied();
        let replaced = match (name_taken, incumbent_tier) {
            // Free slot: register.
            (false, incumbent) => incumbent.is_some(),
            // A built-in owns the name: refused, same as 077.
            (true, None) => return ExtensionRegisterOutcome::RefusedByBuiltIn(name),
            // An extension owns the name: only a STRICTLY higher tier takes
            // it; equal or lower is refused with the incumbent named.
            (true, Some(incumbent)) if tier > incumbent => true,
            (true, Some(incumbent)) => {
                return ExtensionRegisterOutcome::RefusedByTier(incumbent.label());
            }
        };
        // The label is taken BEFORE the map entry is overwritten: the
        // payload of `Replaced` is the REPLACED side's tier.
        let incumbent_label = incumbent_tier.map_or("", |t| t.label());
        tiers.insert(name.clone(), tier);
        tools.insert(name.clone(), tool);
        if replaced {
            ExtensionRegisterOutcome::Replaced(incumbent_label)
        } else {
            ExtensionRegisterOutcome::Registered
        }
    }

    /// Removes an EXTENSION tool by name (contract 186 revision, review
    /// finding MC-2): the post-handshake verification of a catalog-hit
    /// landing drops this session's stale reserved slots so the fresh
    /// advertisement can re-register the names through the tier guard.
    /// The removal face of the 077 rule: a name with no extension tier —
    /// a BUILT-IN or an absent name — is refused. The intended consumer
    /// is shadow-mcp's landing path only; nothing else may mutate the
    /// table downward.
    ///
    /// Returns `true` when the slot was removed, `false` when the name
    /// was not extension-owned.
    pub fn unregister_extension(&self, name: &str) -> bool {
        // One pair of write guards, tiers → tools — the same order and
        // atomicity as `register_extension_replacing`, so no observer can
        // see a tier without a tool or the reverse.
        let mut tiers = shadow_protocol::lock::write(&self.extension_tiers);
        let mut tools = shadow_protocol::lock::write(&self.tools);
        if tiers.remove(name).is_none() {
            return false;
        }
        // `shift_remove` keeps the remaining tools' relative order (and so
        // the wire table order) intact — a removal must not reorder the
        // survivors.
        tools.shift_remove(name).is_some()
    }

    /// The read-only placement verdict of [`Self::register_extension_replacing`]
    /// (contract 186 revision, review fix): would an extension tool named
    /// `name` at tier `tier` land in the registry right now — a free slot, or
    /// a strictly-lower-tier extension to take over? A built-in or an
    /// equal/higher-tier incumbent refuses exactly as the write face would.
    /// The post-handshake landing verification consumes it to filter the
    /// fresh advertisement through the same gates the T0 reserved face
    /// applied, without performing (or reverting) any registration.
    #[must_use]
    pub fn extension_would_land(&self, name: &str, tier: ExtensionTier) -> bool {
        // Read guards only, tiers → tools — the same order as the write
        // face, so the verdict can never disagree with what a write would
        // see.
        let tiers = shadow_protocol::lock::read(&self.extension_tiers);
        let tools = shadow_protocol::lock::read(&self.tools);
        match (tools.contains_key(name), tiers.get(name).copied()) {
            // Free slot: register.
            (false, _) => true,
            // A built-in owns the name: refused, same as 077.
            (true, None) => false,
            // An extension owns the name: only a strictly higher tier lands.
            (true, Some(incumbent)) => tier > incumbent,
        }
    }

    /// Looks up a tool by name. Returns an owned `Arc` clone: the map rides
    /// a lock, so a borrowed tool reference cannot outlive the read guard.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        shadow_protocol::lock::read(&self.tools).get(name).cloned()
    }

    /// True when a tool with `name` is registered.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        shadow_protocol::lock::read(&self.tools).contains_key(name)
    }

    /// True when `name` resolves to a tool registered through the BUILT-IN
    /// path (`register`) — never through the extension channels
    /// (`register_extension` / `register_extension_replacing`), and never
    /// when no tool owns the name (contract 206 fix). The session-task
    /// reminder boundary arms on this predicate, not on name presence
    /// (review N-4, batch 4b — the consumers are the task-tool family,
    /// `is_builtin("TaskCreate")` / `is_builtin("TaskUpdate")`, since
    /// contract 174 replaced the todo tool; the rationale is unchanged):
    /// an extension tool with a built-in's name registers collision-free
    /// into a registry without that built-in, and its idle turns never
    /// touch the built-in's state, so a name-presence check would fire
    /// reminders no tool can act on. A replacing registration overwrites
    /// the incumbent's tier entry, so a replaced built-in reads as
    /// extension-owned.
    #[must_use]
    pub fn is_builtin(&self, name: &str) -> bool {
        if shadow_protocol::lock::read(&self.extension_tiers).contains_key(name) {
            return false;
        }
        self.contains(name)
    }

    /// The extension tier `name` is registered under, or `None` when the
    /// name is built-in (or absent). Review fix TS-10's copy helper for the
    /// subagent registry: the child copies an extension-sourced tool through
    /// the tier-arbitrated channel so `is_builtin` stays truthful there too.
    #[must_use]
    pub(crate) fn extension_tier(&self, name: &str) -> Option<ExtensionTier> {
        shadow_protocol::lock::read(&self.extension_tiers)
            .get(name)
            .copied()
    }

    /// The registered tool names in insertion order. Collected to owned
    /// `String`s: the map rides a lock, so borrowed keys cannot outlive the
    /// read guard.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        shadow_protocol::lock::read(&self.tools)
            .keys()
            .cloned()
            .collect()
    }

    /// One consistent point-in-time image of the table: `(name, tool)`
    /// pairs collected under a single read guard, insertion order kept.
    /// Byte-parity copiers (the memory children's wire-table mirror) need
    /// the atomic view — a `names()` walk with per-name `get()` calls can
    /// interleave with a concurrent extension re-registration and capture a
    /// torn table, the exact cache-prefix break the mirror exists to
    /// prevent.
    #[must_use]
    pub fn snapshot(&self) -> Vec<(String, Arc<dyn Tool>)> {
        shadow_protocol::lock::read(&self.tools)
            .iter()
            .map(|(name, tool)| (name.clone(), Arc::clone(tool)))
            .collect()
    }

    /// The number of registered tools.
    #[must_use]
    pub fn len(&self) -> usize {
        shadow_protocol::lock::read(&self.tools).len()
    }

    /// True when no tools are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        shadow_protocol::lock::read(&self.tools).is_empty()
    }

    /// Serializes the tool table to an OpenAI-compatible `tools` array.
    ///
    /// Key order is fixed by construction (struct field order), making the
    /// serialization byte-stable across turns (contract 005).
    #[must_use]
    pub fn schema(&self) -> Vec<serde_json::Value> {
        shadow_protocol::lock::read(&self.tools)
            .values()
            .map(|tool| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": tool.definition().name,
                        "description": tool.definition().description,
                        "parameters": tool.definition().input_schema,
                    }
                })
            })
            .collect()
    }

    /// Byte-stable JSON representation of the tool table.
    #[must_use]
    pub fn schema_json(&self) -> Vec<u8> {
        serde_json::to_vec(&self.schema()).expect("tool schema serializes")
    }
}

/// A single tool call requested by the model.
#[derive(Debug, Clone)]
pub struct ToolCallRequest {
    pub call_id: String,
    pub tool_name: String,
    pub arguments: serde_json::Value,
    /// Position in the original request; results backfill in this order.
    ///
    /// # Preconditions (review fix TS-6)
    ///
    /// Must be UNIQUE within the batch and STRICTLY below `calls.len()` —
    /// the orchestrator uses it as the slot index of the outcome vector.
    /// Violations do not panic and do not silently drop the call: the
    /// orchestrator refuses the offending call up front with a named error
    /// outcome (the 043 discipline "a defective call must not tear down the
    /// turn", applied to the slot index). The built-in producer
    /// (`agent/turn.rs`) assigns `0..n` in request order, which satisfies
    /// both.
    pub original_order: usize,
}

/// The resolved outcome of one tool call.
#[derive(Debug, Clone)]
pub struct ToolCallOutcome {
    pub call_id: String,
    pub ok: bool,
    /// Inline text, or `file://` preview path when spilled.
    pub reference: shadow_protocol::ToolResultRef,
    pub budget_kind: String,
    /// The call was refused by the permission approval gate (contract 153):
    /// the tool failed with [`ToolError::PermissionRequired`] and never ran.
    /// Structured — not inferred from `ok == false` — so an executed-but-
    /// failed call (non-zero exit, timeout, tool error) is never
    /// misreported as an approval denial when the ask decision is
    /// backfilled.
    pub refused_by_gate: bool,
    /// The character count of the result text, captured at materialize time.
    /// In-memory only — never serialized — so the aggregate budget meters a
    /// spilled result from memory instead of re-reading the spill file
    /// (contract 068). `None` for outcomes without result text (errors).
    pub result_chars: Option<usize>,
    /// Wall-clock execution time of the call (contract 219), measured by
    /// `run_one` around the tool's own run — queue wait excluded by
    /// construction. `None` for calls that never produced an executed
    /// outcome: unknown tools, panics, and interrupt backfills. A
    /// permission refusal carries the (near-zero) elapsed time of the
    /// refused attempt — the call did start, the gate just ended it.
    pub duration: Option<std::time::Duration>,
    /// The drained Lua sandbox run report (contract 227): `Some` only when
    /// the executed tool dropped a report into the context slot — the turn
    /// loop emits it as the `lua_run_report` wire event. `None` for every
    /// other tool and for calls that never ran (refusals, unknown tools).
    pub lua_report: Option<LuaRunReport>,
    /// The harness notice carried out of the executed tool (REQ-SHADOW-036):
    /// the structured `tool_result.notice` event payload. `None` for every
    /// call that never ran (refusals, unknown tools, panics, backfills) and
    /// for every tool but the bash cwd-reset face.
    pub notice: Option<shadow_protocol::ToolResultNotice>,
    /// Host-key warnings collected by THIS call's SSH dial (contract 120,
    /// SS-1 2026-10-04 third-party review): the tool drops them into the
    /// context slot; the turn loop emits each as the `ssh_host_key` error
    /// event. Warnings are data, not pre-forged events — the event
    /// coordinates (seq/turn_id) are the turn loop's. `None` for every
    /// other tool.
    pub ssh_warnings: Vec<String>,
}

/// Default single-result spill threshold (contract 006).
pub const SINGLE_RESULT_LIMIT_CHARS: usize = 50_000;
/// Default per-`execute*`-batch aggregate result budget (contract 006; the
/// TS-1 quantifier: one provider phase's tool segment, never the whole
/// turn — a turn can carry several batches, each re-budgeted).
pub const AGGREGATE_LIMIT_CHARS: usize = 200_000;

/// Truncation note stamped when a tool stops collecting its own output at
/// [`SINGLE_RESULT_LIMIT_CHARS`] before the orchestrator budget pipeline
/// sees it (contract 157 review: grep's anti-OOM accumulation stop). The
/// orchestrator spill pipeline keeps its own marker; this note exists so a
/// collection-side stop is distinguishable from a pipeline-side spill.
pub const TRUNCATION_NOTE: &str =
    "[output truncated: too many matches — narrow the pattern or use include]";

/// Computes a spill file path inside the spill directory.
///
/// The `call_id` is provider-controlled and must never be joined onto the
/// path verbatim: a `../../var/tmp/x` call id would escape the spill
/// directory (contract 043). Only `[A-Za-z0-9_-]` bytes are kept; anything
/// else is replaced, so the id becomes a single safe filename component. An
/// empty id falls back to a fixed `result` stem, and a global sequence suffix
/// keeps duplicate call ids in one batch from racing on the same file
/// (contract 052).
fn spill_path(spill_dir: &std::path::Path, call_id: &str) -> std::path::PathBuf {
    let sanitized: String = call_id
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
                b as char
            } else {
                '_'
            }
        })
        .collect();
    let base = if sanitized.is_empty() {
        "result".to_owned()
    } else {
        sanitized
    };
    let seq = SPILL_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    spill_dir.join(format!("{base}-{seq}.result.txt"))
}

/// Per-process spill sequence: every spill gets a unique suffix, so duplicate
/// or empty call ids never write the same file concurrently (contract 052).
static SPILL_SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Writes an oversized result to disk and returns a `file://` preview path.
pub fn spill_result(
    spill_dir: &std::path::Path,
    call_id: &str,
    text: &str,
) -> std::io::Result<std::path::PathBuf> {
    std::fs::create_dir_all(spill_dir)?;
    let path = spill_path(spill_dir, call_id);
    std::fs::write(&path, text)?;
    Ok(path)
}

/// Builds a [`shadow_protocol::ToolResultRef`] according to the single-result
/// budget: inline under the limit, spilled to disk over it (contract 006).
#[must_use]
pub fn materialize_result(
    spill_dir: &std::path::Path,
    call_id: &str,
    text: &str,
) -> shadow_protocol::ToolResultRef {
    materialize_result_limited(spill_dir, call_id, text, SINGLE_RESULT_LIMIT_CHARS)
        .unwrap_or_else(|e| shadow_protocol::ToolResultRef::Inline(format!("spill failed: {e}")))
}

/// Like [`materialize_result`] but honors a caller-supplied limit (the
/// orchestrator uses its configured
/// [`crate::toolkit::orchestrator::ResultLimits`]) and reports spill failures
/// instead of panicking.
pub fn materialize_result_limited(
    spill_dir: &std::path::Path,
    call_id: &str,
    text: &str,
    limit: usize,
) -> std::io::Result<shadow_protocol::ToolResultRef> {
    Ok(materialize_result_counted(spill_dir, call_id, text, limit)?.0)
}

/// Like [`materialize_result_limited`] but also returns the character count of
/// `text` — the same value the spill decision used — so the aggregate budget
/// can meter a spilled result from memory instead of re-reading the spill
/// file (contract 068).
pub fn materialize_result_counted(
    spill_dir: &std::path::Path,
    call_id: &str,
    text: &str,
    limit: usize,
) -> std::io::Result<(shadow_protocol::ToolResultRef, usize)> {
    let chars = text.chars().count();
    if chars <= limit {
        return Ok((
            shadow_protocol::ToolResultRef::Inline(text.to_owned()),
            chars,
        ));
    }
    let path = spill_result(spill_dir, call_id, text)?;
    Ok((
        shadow_protocol::ToolResultRef::Spilled {
            path: file_url(&path),
        },
        chars,
    ))
}

/// Renders an absolute `file://` URL for a path on any platform.
///
/// Thin wrapper over the single source [`shadow_protocol::uri::file_url`]
/// (kept so the crate-internal call sites are unchanged).
#[must_use]
pub(crate) fn file_url(path: &std::path::Path) -> String {
    shadow_protocol::uri::file_url(path)
}

/// Polls a cancel flag until it flips; resolves immediately when `flag` is
/// `None`. The SINGLE cancel-polling future (review fix 188-F10): every
/// "interrupt unwinds an await" site — the subagent runtime's admitted-phase
/// select and the approval gate's park — composes this one future instead of
/// hand-rolling a sleep loop, so the poll cadence and the flag-read semantics
/// cannot drift between sites.
///
/// The wait is event-driven: the signal carries a wake-up edge, so the future
/// resolves the moment a cancel lands instead of discovering it up to one poll
/// tick later. It used to re-arm a 50 ms `interval` for the whole time it was
/// parked, which woke a timer forever on an await that was usually never
/// cancelled.
#[must_use]
pub fn cancel_poller(
    signal: Option<&crate::agent::CancelSignal>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
    match signal {
        None => Box::pin(std::future::pending()),
        Some(signal) => {
            let signal = signal.clone();
            Box::pin(async move { signal.cancelled().await })
        }
    }
}

/// The inverse of [`file_url`]: resolves a `Spilled` reference path (a
/// `file://` URL carrying the encoder's percent-escaping) back to a local
/// filesystem path. Plain paths pass through unchanged so callers that
/// already hold a real path are unaffected, and malformed escapes (`%` with
/// non-hex or missing digits) stay verbatim. On Windows the encoder's
/// `/C:/...` drive form folds back to `C:/...`.
///
/// This is the single read-side of the spill-path encoding: every consumer
/// that turns a `Spilled { path }` into a filesystem read goes through here
/// (the b5a00b6 review C2 finding — `Path::new(url)` treats the whole URL as
/// a relative path and the read silently fails). Thin wrapper over the
/// single source [`shadow_protocol::uri::file_path`].
#[must_use]
pub(crate) fn file_url_path(url: &str) -> std::borrow::Cow<'_, str> {
    shadow_protocol::uri::file_path(url)
}

#[cfg(test)]
mod tests {

    use super::{
        ExtensionTier, InterruptBehavior, SINGLE_RESULT_LIMIT_CHARS, Tool, ToolContext,
        ToolDefinition, ToolError, ToolOutput, ToolRegistry, materialize_result,
    };
    use shadow_protocol::ToolResultRef;

    #[test]
    fn test_ssh_endpoint_debug_masks_password() {
        // The resolved vault password must never render through `{:?}` —
        // the endpoint, and anything deriving Debug above it (SshTarget,
        // ToolContext), shows the redaction marker only.
        let endpoint = super::SshEndpoint {
            host: "h".to_owned(),
            user: "u".to_owned(),
            port: 22,
            key_path: None,
            password: Some(zeroize::Zeroizing::new("s3cret-plaintext".to_owned())),
            keepalive_interval: None,
        };
        let rendered = format!("{endpoint:?}");
        assert!(
            !rendered.contains("s3cret-plaintext"),
            "the password never prints: {rendered}"
        );
        assert!(rendered.contains("<redacted>"), "{rendered}");
    }

    #[test]
    fn test_result_inline_under_limit() {
        let dir = std::env::temp_dir().join("shadow-tools-inline");
        let text = "x".repeat(100);
        let r = materialize_result(&dir, "c1", &text);
        assert!(matches!(r, ToolResultRef::Inline(_)));
        assert_eq!(r.as_inline().map(str::len), Some(100));
    }

    #[test]
    fn test_result_spilled_over_limit() {
        let dir = std::env::temp_dir().join(format!("shadow-tools-spill-{}", std::process::id()));
        let text = "y".repeat(SINGLE_RESULT_LIMIT_CHARS + 1);
        let r = materialize_result(&dir, "c2", &text);
        assert!(r.is_spilled());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_url_platform_portable() {
        // Unix absolute path keeps the leading slash.
        let url = super::file_url(std::path::Path::new("/tmp/a b.txt"));
        assert_eq!(url, "file:///tmp/a%20b.txt");
        // On POSIX a backslash is an ordinary filename byte and must survive
        // verbatim — rewriting it to `/` would render a URL pointing at a
        // different, nonexistent path (on Windows the encoder normalizes the
        // separator itself, so the portability claim holds there).
        #[cfg(not(windows))]
        let posix_style = super::file_url(std::path::Path::new("/tmp/dir\\file.txt"));
        #[cfg(not(windows))]
        assert_eq!(posix_style, "file:///tmp/dir\\file.txt");
        // URL-significant characters are encoded.
        let special = super::file_url(std::path::Path::new("/tmp/a#b%c?d"));
        assert_eq!(special, "file:///tmp/a%23b%25c%3Fd");
    }

    #[test]
    fn test_file_url_path_decode_roundtrip() {
        // The decoder is the exact inverse of the encoder (b5a00b6 review
        // C2): every URL `file_url` produces decodes back to the path that
        // produced it, and a plain path passes through unchanged.
        for path in [
            "/tmp/a b.txt",
            "/tmp/a#b%c?d",
            "/root/project/shadow/Cargo.toml",
        ] {
            assert_eq!(
                super::file_url_path(&super::file_url(std::path::Path::new(path))),
                path,
                "roundtrip for {path}"
            );
        }
        // Windows drive form produced by the encoder folds back.
        assert_eq!(
            super::file_url_path("file:///C:/Users/a b.txt"),
            "C:/Users/a b.txt"
        );
        // Plain paths are untouched (callers holding real paths).
        assert_eq!(super::file_url_path("/tmp/plain.txt"), "/tmp/plain.txt");
        // Malformed escapes stay verbatim instead of corrupting the path.
        assert_eq!(
            super::file_url_path("file:///tmp/a%zz.txt"),
            "/tmp/a%zz.txt"
        );
        assert_eq!(
            super::file_url_path("file:///tmp/trailing%.txt"),
            "/tmp/trailing%.txt"
        );
    }

    #[test]
    fn test_registry_insertion_order() {
        use std::sync::Arc;

        use super::{
            InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
            ToolRegistry,
        };

        #[derive(Debug)]
        struct StaticTool {
            def: ToolDefinition,
        }
        impl Tool for StaticTool {
            fn definition(&self) -> &ToolDefinition {
                &self.def
            }
            fn run<'a>(
                &'a self,
                _ctx: &'a ToolContext,
                _args: serde_json::Value,
            ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
                Box::pin(async move { Ok(ToolOutput::ok("static")) })
            }
        }
        fn static_tool(name: &str) -> Arc<dyn Tool> {
            Arc::new(StaticTool {
                def: ToolDefinition {
                    name: name.to_owned(),
                    description: String::new(),
                    input_schema: serde_json::json!({}),
                    is_concurrency_safe: true,
                    interrupt_behavior: InterruptBehavior::Cancel,
                    external_output: false,
                    outer_timeout_arg: None,
                    parks_on_operator: false,
                    self_bounded: false,
                    main_agent_only: false,
                },
            })
        }
        let registry = ToolRegistry::new();
        registry.register(static_tool("read"));
        registry.register(static_tool("grep"));
        registry.register(static_tool("edit"));
        let owned = registry.names();
        let names: Vec<&str> = owned.iter().map(String::as_str).collect();
        assert_eq!(names, vec!["read", "grep", "edit"]);
        // Byte-stable schema across serializations.
        let a = registry.schema_json();
        let b = registry.schema_json();
        assert_eq!(a, b);

        // Extension registration guards against collisions (contract 077):
        // a redeclared built-in name is skipped and reported, and the
        // incumbent stays registered.
        let before = registry.len();
        let skipped = registry.register_extension(static_tool("read"), ExtensionTier::Mcp);
        assert_eq!(skipped.as_deref(), Some("read"));
        assert_eq!(registry.len(), before, "the colliding tool is skipped");
        // A non-colliding extension registers normally.
        let skipped = registry.register_extension(static_tool("custom"), ExtensionTier::Mcp);
        assert_eq!(skipped, None);
        assert_eq!(registry.len(), before + 1);
    }

    #[test]
    fn test_registry_late_registration_visible_through_shared_arc() {
        // Contract 186: the registry carries internal mutability so an
        // `Arc<ToolRegistry>` shared by the agent loop, the orchestrator and
        // the prompt composer accepts a LATE registration — the shape the
        // interactive entry's background MCP wiring lands through. Every
        // holder must observe the tool immediately after the write.
        use std::sync::Arc;

        #[derive(Debug)]
        struct StaticTool {
            def: ToolDefinition,
        }
        impl Tool for StaticTool {
            fn definition(&self) -> &ToolDefinition {
                &self.def
            }
            fn run<'a>(
                &'a self,
                _ctx: &'a ToolContext,
                _args: serde_json::Value,
            ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
                Box::pin(async move { Ok(ToolOutput::ok("static")) })
            }
        }
        fn static_tool(name: &str) -> Arc<dyn Tool> {
            Arc::new(StaticTool {
                def: ToolDefinition {
                    name: name.to_owned(),
                    description: String::new(),
                    input_schema: serde_json::json!({}),
                    is_concurrency_safe: true,
                    interrupt_behavior: InterruptBehavior::Cancel,
                    external_output: false,
                    outer_timeout_arg: None,
                    parks_on_operator: false,
                    self_bounded: false,
                    main_agent_only: false,
                },
            })
        }

        let registry = Arc::new(ToolRegistry::new());
        registry.register(static_tool("read"));
        let observer = Arc::clone(&registry);
        assert!(
            observer.get("late").is_none(),
            "the late tool is absent before the background write"
        );
        registry.register_extension(static_tool("late"), ExtensionTier::Mcp);
        assert!(
            observer.get("late").is_some(),
            "the shared Arc observes the late registration"
        );
        assert_eq!(registry.names(), vec!["read".to_owned(), "late".to_owned()]);
        assert_eq!(
            registry.schema().len(),
            2,
            "the serialized table reflects the late tool"
        );
        assert_eq!(
            registry.schema()[1]
                .pointer("/function/name")
                .and_then(serde_json::Value::as_str),
            Some("late"),
            "schema order follows registration order"
        );
    }

    #[test]
    fn test_registry_get_migration_equivalence() {
        // Contract 186: `get` returns an owned `Arc<dyn Tool>` clone (the
        // map rides a lock, a borrowed reference cannot outlive the read
        // guard) — lookup semantics stay equivalent to the pre-migration
        // borrowed shape: found tools carry their definition and unknown
        // names stay `None`.
        use std::sync::Arc;

        #[derive(Debug)]
        struct StaticTool {
            def: ToolDefinition,
        }
        impl Tool for StaticTool {
            fn definition(&self) -> &ToolDefinition {
                &self.def
            }
            fn run<'a>(
                &'a self,
                _ctx: &'a ToolContext,
                _args: serde_json::Value,
            ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
                Box::pin(async move { Ok(ToolOutput::ok("static")) })
            }
        }
        fn static_tool(name: &str) -> Arc<dyn Tool> {
            Arc::new(StaticTool {
                def: ToolDefinition {
                    name: name.to_owned(),
                    description: String::new(),
                    input_schema: serde_json::json!({}),
                    is_concurrency_safe: true,
                    interrupt_behavior: InterruptBehavior::Cancel,
                    external_output: false,
                    outer_timeout_arg: None,
                    parks_on_operator: false,
                    self_bounded: false,
                    main_agent_only: false,
                },
            })
        }

        let registry = ToolRegistry::new();
        registry.register(static_tool("bash"));
        let found = registry.get("bash");
        assert_eq!(
            found.as_ref().map(|tool| tool.definition().name.as_str()),
            Some("bash"),
            "a registered name resolves with its definition"
        );
        assert!(found.is_some());
        assert!(
            registry.get("missing").is_none(),
            "an unknown name stays absent"
        );
        assert!(registry.contains("bash"));
        assert!(!registry.contains("missing"));
    }

    /// A named static tool for tier-arbitration tests.
    struct NamedTool {
        def: ToolDefinition,
    }
    impl std::fmt::Debug for NamedTool {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("NamedTool").finish()
        }
    }
    impl Tool for NamedTool {
        fn definition(&self) -> &ToolDefinition {
            &self.def
        }
        fn run<'a>(
            &'a self,
            _ctx: &'a ToolContext,
            _args: serde_json::Value,
        ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
            Box::pin(async move { Ok(ToolOutput::ok("static")) })
        }
    }

    /// A named no-op tool for the registration/arbitration fixtures —
    /// single source for the tier-arbitration, is_builtin and
    /// convenience-channel tests (review fix V-12: three verbatim local
    /// copies collapsed to one).
    fn named_tool(name: &str, description: &str) -> std::sync::Arc<dyn Tool> {
        std::sync::Arc::new(NamedTool {
            def: ToolDefinition {
                name: name.to_owned(),
                description: description.to_owned(),
                input_schema: serde_json::json!({}),
                is_concurrency_safe: true,
                interrupt_behavior: InterruptBehavior::Cancel,
                external_output: false,
                outer_timeout_arg: None,
                parks_on_operator: false,
                self_bounded: false,
                main_agent_only: false,
            },
        })
    }

    #[test]
    fn test_extension_tier_arbitration() {
        use super::{ExtensionRegisterOutcome, ExtensionTier, ToolRegistry};
        // Contract 164 fourth revision: same-name arbitration is decided by
        // the recorded tier, not the call order — a project script replaces
        // a global one; MCP tools and same-tier peers never yield.
        let registry = ToolRegistry::new();
        // A wired MCP server tool never yields to a script tier.
        assert_eq!(
            registry.register_extension_replacing(named_tool("search", "mcp"), ExtensionTier::Mcp),
            ExtensionRegisterOutcome::Registered
        );
        let refused = registry.register_extension_replacing(
            named_tool("search", "project"),
            ExtensionTier::LuaProject,
        );
        assert_eq!(
            refused,
            ExtensionRegisterOutcome::RefusedByTier("an MCP server tool")
        );
        assert_eq!(
            registry
                .get("search")
                .expect("survives")
                .definition()
                .description,
            "mcp",
            "the MCP tool survives a project-tier collision"
        );
        // Global then project: the strictly higher tier replaces and the
        // replacement reports the REPLACED side's tier.
        assert_eq!(
            registry.register_extension_replacing(
                named_tool("deploy", "global"),
                ExtensionTier::LuaGlobal,
            ),
            ExtensionRegisterOutcome::Registered
        );
        assert_eq!(
            registry.register_extension_replacing(
                named_tool("deploy", "project"),
                ExtensionTier::LuaProject,
            ),
            ExtensionRegisterOutcome::Replaced("a global lua script")
        );
        assert_eq!(
            registry
                .get("deploy")
                .expect("present")
                .definition()
                .description,
            "project",
            "the project tool wins"
        );
        // Equal tiers never yield — and a lower tier cannot take back over.
        assert_eq!(
            registry.register_extension_replacing(
                named_tool("deploy", "second global"),
                ExtensionTier::LuaGlobal,
            ),
            ExtensionRegisterOutcome::RefusedByTier("a project lua script")
        );
        assert_eq!(
            registry
                .get("deploy")
                .expect("present")
                .definition()
                .description,
            "project",
            "the refused registration leaves the incumbent in place"
        );
        // Free-slot registration still reads as Registered.
        let outcome = registry
            .register_extension_replacing(named_tool("fresh", "x"), ExtensionTier::LuaGlobal);
        assert_eq!(outcome, ExtensionRegisterOutcome::Registered);
    }

    #[test]
    fn test_is_builtin_distinguishes_register_path_from_extension_tiers() {
        use super::{ExtensionRegisterOutcome, ExtensionTier};

        // Contract 206: the todo reminder boundary arms on the BUILT-IN
        // face, not on name presence — a name only extensions registered,
        // or no tool at all, must read as non-built-in; a skipped
        // collision leaves the built-in in place; a replacement makes the
        // name extension-owned.
        let registry = ToolRegistry::new();
        assert!(!registry.is_builtin("todo"), "no tool, no built-in");
        registry.register(named_tool("todo", "builtin double"));
        assert!(
            registry.is_builtin("todo"),
            "register() is the built-in path"
        );
        assert!(
            registry
                .register_extension(named_tool("todo", "mcp namesake"), ExtensionTier::Mcp)
                .is_some(),
            "the collision skips the extension"
        );
        assert!(
            registry.is_builtin("todo"),
            "a skipped collision leaves the built-in owning the name"
        );
        assert!(
            registry
                .register_extension(named_tool("grep", "mcp grep"), ExtensionTier::Mcp)
                .is_none(),
            "a free slot registers the extension"
        );
        assert!(
            !registry.is_builtin("grep"),
            "an extension-owned name reads non-built-in"
        );
        assert_eq!(
            registry
                .register_extension_replacing(named_tool("todo", "lua"), ExtensionTier::LuaGlobal),
            ExtensionRegisterOutcome::RefusedByBuiltIn("todo".to_owned()),
            "the replacing channel never takes a name from the built-in"
        );
        assert!(
            registry.is_builtin("todo"),
            "a refused replacement leaves the built-in owning the name"
        );
    }
    #[test]
    fn test_extension_channel_arbitrates_by_tier() {
        // Review fix TS-2 (contract 164 fourth revision): the convenience
        // channel arbitrates by TIER, not by call order. A LuaProject tool
        // replaces an earlier LuaGlobal registration, and a LuaGlobal tool
        // canNOT take a name a LuaProject tool already owns — the winner
        // never depends on who registered first (the retired
        // skip-on-collision channel made MCP-vs-project arbitration
        // order-dependent).
        let registry = ToolRegistry::new();
        assert_eq!(
            registry.register_extension(named_tool("search", "global"), ExtensionTier::LuaGlobal),
            None,
            "a free slot registers"
        );
        assert_eq!(
            registry.register_extension(named_tool("search", "project"), ExtensionTier::LuaProject),
            None,
            "the strictly higher tier replaces through the convenience channel"
        );
        assert_eq!(
            registry
                .get("search")
                .map(|tool| tool.definition().description.clone()),
            Some("project".to_owned()),
            "the higher tier's tool is the incumbent"
        );
        let registry = ToolRegistry::new();
        registry.register_extension(named_tool("search", "project"), ExtensionTier::LuaProject);
        assert_eq!(
            registry.register_extension(named_tool("search", "global"), ExtensionTier::LuaGlobal),
            Some("search".to_owned()),
            "the lower tier is refused regardless of registration order"
        );
        assert_eq!(
            registry
                .get("search")
                .map(|tool| tool.definition().description.clone()),
            Some("project".to_owned()),
            "the refused challenger does not displace the incumbent"
        );
        // The arbiter's takeover is REPORTED with the replaced side's tier
        // (review fix V-3): the `Replaced` payload is the observability face
        // of a replacement — never a silent shadowing.
        let registry = ToolRegistry::new();
        registry.register_extension(named_tool("search", "global"), ExtensionTier::LuaGlobal);
        assert_eq!(
            registry.register_extension_replacing(
                named_tool("search", "project"),
                ExtensionTier::LuaProject
            ),
            super::ExtensionRegisterOutcome::Replaced("a global lua script"),
            "the takeover names the replaced side's tier"
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    fn test_with_skill_activations_double_attach_asserts() {
        // Review fix TS-9: a second `with_skill_activations` used to be
        // silently discarded (the host would keep the FIRST snapshot
        // unknowingly); debug builds now fail loudly at the attach site.
        // Release keeps the OnceLock ignore (this test is cfg'd out there,
        // where the assert compiles to nothing).
        let record: crate::toolkit::SharedSkillActivations =
            std::sync::Arc::new(std::sync::Mutex::new(
                crate::toolkit::skill_activation::SkillActivationState::default(),
            ));
        let ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        let second = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            ctx.with_skill_activations(std::sync::Arc::clone(&record))
                .with_skill_activations(record)
        }));
        assert!(
            second.is_err(),
            "a double attach must fail loudly in debug builds"
        );
    }

    /// A minimal extension tool for the registry-face tests.
    #[derive(Debug)]
    struct StubTool {
        definition: ToolDefinition,
    }
    impl StubTool {
        fn named(name: &'static str) -> Self {
            Self {
                definition: ToolDefinition {
                    name: name.to_owned(),
                    description: String::new(),
                    input_schema: serde_json::json!({}),
                    is_concurrency_safe: false,
                    interrupt_behavior: InterruptBehavior::Cancel,
                    external_output: false,
                    outer_timeout_arg: None,
                    parks_on_operator: false,
                    self_bounded: false,
                    main_agent_only: false,
                },
            }
        }
    }
    impl Tool for StubTool {
        fn definition(&self) -> &ToolDefinition {
            &self.definition
        }
        fn run<'a>(
            &'a self,
            _ctx: &'a ToolContext,
            _args: serde_json::Value,
        ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
            Box::pin(async { Ok(ToolOutput::ok("stub")) })
        }
    }

    #[test]
    fn test_unregister_extension_face() {
        // Contract 186 revision (review finding MC-2): the removal face the
        // post-handshake verification consumes. Extension slots come off
        // (both maps, order-preserving); built-ins and absent names are
        // refused — the 077 untouchability rule in its removal face.
        let registry = ToolRegistry::new();
        registry.register_extension(
            std::sync::Arc::new(StubTool::named("ext_a")),
            ExtensionTier::Mcp,
        );
        registry.register(std::sync::Arc::new(StubTool::named("read")));
        let order_before = registry.names();
        assert!(registry.contains("ext_a"));
        // A built-in name is refused.
        assert!(
            !registry.unregister_extension("read"),
            "built-ins are untouchable through the removal face"
        );
        assert!(registry.contains("read"));
        // An absent name is refused.
        assert!(!registry.unregister_extension("never_there"));
        // The extension slot comes off.
        assert!(
            registry.unregister_extension("ext_a"),
            "the extension slot is removed"
        );
        assert!(!registry.contains("ext_a"));
        // Removal keeps the remaining tools' relative order intact.
        let mut expected = order_before.clone();
        expected.retain(|name| name != "ext_a");
        assert_eq!(registry.names(), expected, "survivors keep their order");
    }

    #[test]
    fn test_extension_would_land_mirrors_the_write_verdict() {
        // Contract 186 revision (review fix): the read-only placement
        // verdict agrees with `register_extension_replacing` on every
        // occupancy shape — free slot, built-in incumbent, equal-tier and
        // lower-tier extension incumbents.
        let registry = ToolRegistry::new();
        // A free slot lands.
        assert!(
            registry.extension_would_land("fresh", ExtensionTier::Mcp),
            "free slot lands"
        );
        // A built-in incumbent refuses.
        registry.register(std::sync::Arc::new(StubTool::named("read")));
        assert!(
            !registry.extension_would_land("read", ExtensionTier::Mcp),
            "built-in refuses"
        );
        // An equal-tier incumbent refuses; a strictly higher tier takes over.
        registry.register_extension(
            std::sync::Arc::new(StubTool::named("lua_a")),
            ExtensionTier::LuaProject,
        );
        assert!(
            !registry.extension_would_land("lua_a", ExtensionTier::LuaProject),
            "equal tier refuses"
        );
        assert!(
            registry.extension_would_land("lua_a", ExtensionTier::Mcp),
            "strictly higher tier takes over"
        );
        // The verdict is read-only: nothing moved.
        assert!(registry.contains("lua_a"));
        assert_eq!(registry.len(), 2, "no write happened through the verdict");
    }
    #[test]
    fn test_tool_context_keeps_six_domains_and_no_flat_fields() {
        // Structural guard (B11): ToolContext holds SIX domain structs and
        // nothing else — the expansion hotspot this refactor closed. A new
        // capability must grow its domain, never the shared struct, so a
        // reintroduced `pub <field>:` on ToolContext itself is a regression
        // even though it would compile. The same scan pins the domain field
        // counts (the allocation the design argues for) and the two
        // invariants the domains must keep: `cancel` stays a OnceLock cell
        // and `CallOrigin` stays an enum (never back to a bool).
        let source = include_str!("mod.rs");
        let production = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(source);
        let start = production
            .find("pub struct ToolContext {")
            .expect("ToolContext present");
        let body = &production[start..];
        let body = &body[..body.find("\n}\n").expect("struct body closes")];
        let flat: Vec<&str> = body
            .lines()
            .filter(|line| line.trim_start().starts_with("pub ") && line.contains(':'))
            .collect();
        assert!(
            flat.is_empty(),
            "ToolContext must hold domains only, no flat pub fields: {flat:?}"
        );
        let domains: Vec<&str> = body
            .lines()
            .map(str::trim)
            .filter(|line| line.ends_with(','))
            .filter_map(|line| line.split(':').next())
            .collect();
        assert_eq!(
            domains,
            [
                "workspace",
                "gates",
                "observers",
                "remote",
                "session",
                "call"
            ],
            "the six domains are the whole surface"
        );

        for (name, expected) in [
            ("Workspace", 7usize),
            ("Gates", 4),
            ("Observers", 8),
            ("Remote", 4),
            // 10 since REQ-SHADOW-056 added `custom_baseline` (the frozen
            // operator baseline the subagent prefix composes over); 9 before
            // that came from REQ-SHADOW-050's `request_session_id`. The guard
            // still pins every field: a removal drops the count and fails.
            ("SessionFace", 10),
            ("CallMeta", 3),
        ] {
            let marker = format!("pub struct {name} {{");
            let at = production
                .find(&marker)
                .unwrap_or_else(|| panic!("{name} present"));
            let tail = &production[at..];
            let block = &tail[..tail.find("\n}\n").expect("domain body closes")];
            let count = block
                .lines()
                .filter(|line| line.trim_start().starts_with("pub ") && line.contains(':'))
                .count();
            assert_eq!(
                count, expected,
                "{name} keeps its fields (no capability loss)"
            );
        }

        assert!(
            production.contains("pub cancel: std::sync::OnceLock<crate::agent::CancelSignal>"),
            "cancel stays the OnceLock turn-cancel cell (contract 153); it now \
             carries the wake-up edge as well as the level flag"
        );
        assert!(
            !production.contains(concat!("subagent_", "face: bool")),
            "no bool face marker may return (the enum replaced it)"
        );
    }

    #[test]
    fn test_call_origin_is_an_exhaustive_two_variant_enum() {
        // Structural guard (B11, the `CallOrigin` half): the call face is
        // exactly `Main` and `Subagent`, mutually exclusive and exhaustive.
        // A third variant would be a face no writer ever sets, and
        // `matches!(.., Self::Subagent)` would then classify it as `Main`
        // silently, with no compiler complaint — the same hole the settable
        // bool had. The predicate is pinned too: it must TEST for `Subagent`,
        // never infer it from the absence of `Main`, because those two forms
        // agree only while the variant list above stays exactly two long.
        let source = include_str!("mod.rs");
        let production = source
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .unwrap_or(source);
        assert!(
            production.contains("pub enum CallOrigin"),
            "the call face stays an exhaustive enum, never a settable bool"
        );
        let enum_at = production
            .find("pub enum CallOrigin {")
            .expect("CallOrigin present");
        let enum_tail = &production[enum_at..];
        let enum_body = &enum_tail[..enum_tail.find("\n}\n").expect("CallOrigin body closes")];
        let variants: Vec<&str> = enum_body
            .lines()
            .map(str::trim)
            .filter_map(|line| line.strip_suffix(','))
            .map(str::trim)
            .filter(|word| {
                word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                    && word.chars().all(|c| c.is_ascii_alphanumeric())
            })
            .collect();
        assert_eq!(
            variants,
            ["Main", "Subagent"],
            "the call face is exactly two exhaustive variants"
        );
        let is_subagent_at = production
            .find("pub fn is_subagent(self) -> bool {")
            .expect("is_subagent present");
        let is_subagent_tail = &production[is_subagent_at..];
        let is_subagent_body = &is_subagent_tail[..is_subagent_tail
            .find("\n    }\n")
            .expect("is_subagent body closes")];
        assert!(
            is_subagent_body.contains("matches!(self, Self::Subagent)"),
            "is_subagent must test for Subagent, not infer it from non-Main"
        );
        assert!(
            !is_subagent_body.contains("Self::Main"),
            "a non-Main inference turns a future third variant into a false Main"
        );
    }
}
