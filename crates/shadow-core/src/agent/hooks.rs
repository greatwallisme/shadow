//! Hook dispatch face of [`AgentLoop`] (contract 163 / 184).
//!
//! Split from the loop file by the C1 decomposition: the hook face owns the
//! event-to-face vocabulary, the dispatch table and the diagnostics-trail
//! helpers. Every piece of hook state lives on the [`HookPlane`] component
//! (C2 decomposition, B13 extraction) — this file is its only touch face.

use std::sync::Arc;

use shadow_protocol::{Event, EventKind};

use super::{AgentLoop, OnceGate};

// The per-session cap on the awaited-hook diagnostic trail (contract 163):
// past it the oldest lines are dropped — a hook cannot exhaust memory
// through a chatty session.
const HOOK_DIAGNOSTIC_CAP: usize = 128;
/// The pre-face tool-input capture cap (the post-face replay pool): one
/// live batch is at most a handful of calls, so this bounds only the
/// aborted-batch leftovers a turn can strand.
const HOOK_TOOL_INPUT_CAP: usize = 64;

/// The hook runner slot (contract 228): lock-wrapped so the reload apply
/// face swaps the runner mid-session while every dispatch read takes the
/// shared lock. `None` keeps the zero-overhead bypass (the unconfigured
/// absolute rule).
type HookSlot = Arc<std::sync::RwLock<Option<Arc<shadow_hooks::HookRunner>>>>;

/// The single `HookRewakeNotice` -> `EventKind::HookRewake` event-shape
/// mapping (REQ-SHADOW-041): every drain face — the run exit harvest, the
/// rpc response tail, the serve turn tail, the interactive drains —
/// persists the SAME five fields, so the persisted shape cannot drift
/// between the headless, remote and interactive sessions.
#[must_use]
pub fn rewake_notice_kind(notice: shadow_hooks::HookRewakeNotice) -> EventKind {
    EventKind::HookRewake {
        hook: notice.label,
        event: notice.event.as_str().to_owned(),
        outcome: notice.outcome,
        blocking: notice.blocking,
        output: notice.output_tail,
    }
}

/// The shared trail handle: the `Arc` moves into spawned observability
/// dispatches (which outlive the dispatch call) and backs the engine's
/// private field.
type TrailHandle = Arc<std::sync::Mutex<Vec<String>>>;

/// The shared background-failure queue handle: the `Arc` pairs with
/// [`TrailHandle`] in the spawned dispatch and backs the engine's private
/// field.
type QueueHandle = Arc<std::sync::Mutex<Vec<EventKind>>>;

/// The hook-side shared state (C2 decomposition): the diagnostic trail and
/// the background-failure queue, owned by the component so `AgentLoop`
/// reaches neither lock directly. The `Arc`s stay shared because the spawned
/// observability dispatches (and their exit reaper) outlive the dispatch
/// call — the engine hands out clones through [`Self::handles`] and the
/// spawned task bodies are unchanged from the pre-extraction shape.
#[derive(Debug, Default)]
pub(super) struct HookEngine {
    /// The diagnostic trail (contract 163 执行留痕): rendered lines for
    /// every awaited hook run this session produced, oldest first, capped
    /// at [`HOOK_DIAGNOSTIC_CAP`]. Session-lifetime state, never persisted.
    diagnostics: TrailHandle,
    /// The queue of `hook_failed` kinds produced by BACKGROUND hook
    /// dispatches (contract 184 F4): the turn boundaries drain it into the
    /// session event list so a failure from a fire-and-forget hook is
    /// persisted, not lost when the process exits. Kinds only — the envelope
    /// is filled at drain time by the boundary that owns the seq/turn_id
    /// allocation.
    pending_events: QueueHandle,
}

impl HookEngine {
    /// Appends one diagnostic line, enforcing [`HOOK_DIAGNOSTIC_CAP`].
    fn push_trail(&self, line: String) {
        if let Ok(mut trail) = self.diagnostics.lock() {
            if trail.len() >= HOOK_DIAGNOSTIC_CAP {
                let overflow = trail.len() + 1 - HOOK_DIAGNOSTIC_CAP;
                trail.drain(..overflow);
            }
            trail.push(line);
        }
    }

    /// A snapshot of the diagnostic trail, oldest first.
    fn diagnostics(&self) -> Vec<String> {
        self.diagnostics
            .lock()
            .map(|trail| trail.clone())
            .unwrap_or_default()
    }

    /// Takes every queued background-failure kind, leaving the queue empty.
    fn take_pending_events(&self) -> Vec<EventKind> {
        self.pending_events
            .lock()
            .map(|mut queue| std::mem::take(&mut *queue))
            .unwrap_or_default()
    }

    /// Queues one background-failure kind (contract 184 F4).
    fn queue_event(&self, kind: EventKind) {
        if let Ok(mut queue) = self.pending_events.lock() {
            queue.push(kind);
        }
    }

    /// Clones of the two shared handles for a spawned observability
    /// dispatch: `(trail, queue)`. The task outlives the call, so the
    /// handles — not the engine — move into it.
    fn handles(&self) -> (TrailHandle, QueueHandle) {
        (
            Arc::clone(&self.diagnostics),
            Arc::clone(&self.pending_events),
        )
    }
}

/// The hook plane (contracts 163 / 184 / 228 / 229, B13 extraction): the
/// installed runner, the hook-side shared state, the tool-input capture
/// pool and the two prompt-face hand-off slots.
///
/// The pairing across these fields IS the hook face's invariant. A
/// `pre_tool_use` dispatch captures the call's arguments under its call id
/// and the matching `post_tool_use` dispatch replays them; the prompt face
/// hands one submitted text plus one expansion bit to the next turn head.
/// Flattened as five bare fields, any sibling `impl` block could capture
/// without replaying, replay without capturing, or hand off half the pair —
/// the compiler would not notice. Owned as ONE field whose every access is
/// a method, the pairing has a single place to be wrong in.
#[derive(Debug)]
pub(super) struct HookPlane {
    /// The installed runner. `None` keeps the loop on the zero-overhead
    /// bypass — no hook check ever runs. Contract 228: the slot is
    /// lock-wrapped so the reload apply face swaps the runner mid-session
    /// (`swap_hooks`) while every dispatch read takes the shared lock.
    slot: HookSlot,
    /// The hook-side shared state (contract 163/184): the diagnostic trail
    /// and the background-failure queue — the loop reaches neither lock
    /// directly.
    engine: HookEngine,
    /// The tool arguments captured at each `pre_tool_use` dispatch, keyed
    /// by call id and replayed into the post faces' hook context: the
    /// result event kinds carry no arguments, so a `post_tool_use` hook
    /// would see a null `tool_input` forever — unreadable for every
    /// input-driven post hook (the code-quality gate reads
    /// `tool_input.path`). Entries are removed at their result dispatch;
    /// only an aborted batch can leave a leftover, and the FIFO pool drops
    /// its oldest entry past [`HOOK_TOOL_INPUT_CAP`].
    tool_inputs: std::sync::Mutex<std::collections::VecDeque<(String, serde_json::Value)>>,
    /// The text submitted through `AgentLoop::submit_prompt` (contract
    /// 076's single entry) and not yet consumed by the prompt hook face
    /// (163 review fix F6). `Some` ONLY for real submissions — `inject` /
    /// `inject_replay` / `steer` never touch it — so `user_prompt_submit`
    /// observes exactly what the operator submitted, never a replay or a
    /// steering instruction. Consumed at the next turn's prompt face;
    /// `None` after resume.
    pending_prompt_text: Option<String>,
    /// Contract 229: armed by `submit_expanded_prompt`, taken at the turn
    /// head — the expanded prompt fires the `user_prompt_expansion` face
    /// before the `user_prompt_submit` face, exactly once.
    ///
    /// The gate reads as "an expansion shot is AVAILABLE", so a fresh
    /// session starts `Spent` (nothing is pending) and
    /// [`Self::arm_prompt_expansion`] hands the shot back.
    pending_prompt_expansion: OnceGate,
    /// True once the `session_start` face has fired in this session (163
    /// review fix F7): the face is session-scoped, so it fires on the FIRST
    /// turn only, not on every `TurnStarted`.
    ///
    /// An atomic rather than an [`OnceGate`] because the dispatch anchor
    /// takes `&self` across `Send` futures (`AgentLoop` must stay `Sync`);
    /// `Relaxed` suffices — the flag only gates a fire-once hook face,
    /// never a memory-ordering boundary.
    session_start_fired: std::sync::atomic::AtomicBool,
}

impl HookPlane {
    /// A fresh plane with no runner installed and no pending hand-offs (the
    /// `AgentLoop::new` initializer).
    pub(super) fn new() -> Self {
        Self {
            slot: Arc::new(std::sync::RwLock::new(None)),
            engine: HookEngine::default(),
            tool_inputs: std::sync::Mutex::new(std::collections::VecDeque::new()),
            pending_prompt_text: None,
            pending_prompt_expansion: OnceGate::Spent,
            session_start_fired: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// The installed runner, `None` when unconfigured. A poisoned lock
    /// RECOVERS through `into_inner` (the same discipline
    /// `SubagentRuntime::set_specs` uses): one panicked holder must never
    /// permanently disable the whole hook dispatch chain.
    pub(super) fn runner(&self) -> Option<Arc<shadow_hooks::HookRunner>> {
        shadow_protocol::lock::read(&self.slot).clone()
    }

    /// Whether a runner is installed — the emit anchor's zero-overhead
    /// bypass reads this instead of the bare slot. A panicked-once slot
    /// must not degrade into a permanent hook-less session.
    pub(super) fn is_installed(&self) -> bool {
        shadow_protocol::lock::read(&self.slot).is_some()
    }

    /// Installs (or clears) the runner. An empty runner stores `None` — the
    /// same bypass the unconfigured rule installs. Takes `&self` for the
    /// reload apply face, which holds the loop as an `Arc`.
    pub(super) fn install(&self, runner: shadow_hooks::HookRunner) {
        let stored = (!runner.is_empty()).then(|| Arc::new(runner));
        *shadow_protocol::lock::write(&self.slot) = stored;
    }

    /// Captures one `pre_tool_use` call's arguments under its call id. Past
    /// [`HOOK_TOOL_INPUT_CAP`] the OLDEST leftover is dropped — an
    /// in-flight call is always newer than any leftover it could evict.
    pub(super) fn capture_tool_input(&self, call_id: &str, input: &serde_json::Value) {
        let mut inputs = shadow_protocol::lock::lock(&self.tool_inputs);
        if inputs.len() >= HOOK_TOOL_INPUT_CAP {
            inputs.pop_front();
        }
        inputs.push_back((call_id.to_owned(), input.clone()));
    }

    /// Replays the arguments captured for `call_id` at its result dispatch,
    /// removing the entry. `None` when no capture is pending (an event kind
    /// with no arguments of its own and no capture to replay).
    pub(super) fn replay_tool_input(&self, call_id: &str) -> Option<serde_json::Value> {
        let mut inputs = shadow_protocol::lock::lock(&self.tool_inputs);
        let position = inputs.iter().position(|(id, _)| id == call_id)?;
        inputs.remove(position).map(|(_, input)| input)
    }

    /// Hands the submitted prompt text to the next turn's prompt face
    /// (contract 076 / 163 F6). `Some` only for a real `submit_prompt`.
    pub(super) fn hand_off_prompt(&mut self, text: &str) {
        self.pending_prompt_text = Some(text.to_owned());
    }

    /// Arms the `user_prompt_expansion` face for the handed-off prompt
    /// (contract 229). Arming means the one shot is AVAILABLE
    /// (`OnceGate::Arming` is this gate's armed state, the inverse of the
    /// suppression latches that spend theirs to turn ON).
    pub(super) fn arm_prompt_expansion(&mut self) {
        self.pending_prompt_expansion.arm();
    }

    /// Takes the handed-off prompt text, leaving the slot empty (the turn
    /// head's consume face).
    pub(super) fn take_prompt_text(&mut self) -> Option<String> {
        self.pending_prompt_text.take()
    }

    /// Takes the expansion arm — one shot per submission, like the prompt
    /// text beside it.
    pub(super) fn take_prompt_expansion(&mut self) -> bool {
        self.pending_prompt_expansion.take()
    }

    /// Claims the session-scoped `session_start` shot: `true` exactly once
    /// per session, `false` on every later turn.
    pub(super) fn claim_session_start(&self) -> bool {
        !self
            .session_start_fired
            .swap(true, std::sync::atomic::Ordering::Relaxed)
    }

    /// Records one diagnostic line on the shared trail.
    pub(super) fn push_trail(&self, line: String) {
        self.engine.push_trail(line);
    }

    /// A snapshot of the diagnostic trail, oldest first.
    pub(super) fn diagnostics(&self) -> Vec<String> {
        self.engine.diagnostics()
    }

    /// Takes every queued background-failure kind, leaving the queue empty.
    pub(super) fn take_pending_events(&self) -> Vec<EventKind> {
        self.engine.take_pending_events()
    }

    /// Queues one background-failure kind (contract 184 F4).
    pub(super) fn queue_event(&self, kind: EventKind) {
        self.engine.queue_event(kind);
    }

    /// Clones of the two shared handles for a spawned observability
    /// dispatch: `(trail, queue)`.
    pub(super) fn handles(&self) -> (TrailHandle, QueueHandle) {
        self.engine.handles()
    }
}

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
pub(super) enum HookFace {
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
    // Contract 229: the direct-fired faces. These have no emit-anchor
    // event mapping — each fires at its production site through
    // [`AgentLoop::fire_face_awaited`] / [`AgentLoop::fire_face_background`]
    // (Stop moved off the `TurnCompleted` mapping for the same reason: the
    // continuation loop must decide BEFORE the completion record exists).
    UserPromptExpansion,
    PreCompact,
    PostToolBatch,
    Notification,
    TaskCreated,
    TaskCompleted,
    FileChanged,
}

impl HookFace {
    /// The lifecycle-hook event this face dispatches to.
    pub(super) fn event(self) -> shadow_hooks::HookEvent {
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
            Self::UserPromptExpansion => shadow_hooks::HookEvent::UserPromptExpansion,
            Self::PreCompact => shadow_hooks::HookEvent::PreCompact,
            Self::PostToolBatch => shadow_hooks::HookEvent::PostToolBatch,
            Self::Notification => shadow_hooks::HookEvent::Notification,
            Self::TaskCreated => shadow_hooks::HookEvent::TaskCreated,
            Self::TaskCompleted => shadow_hooks::HookEvent::TaskCompleted,
            Self::FileChanged => shadow_hooks::HookEvent::FileChanged,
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
/// `bash_exec` / memory / lazy / contract-174 reminders) have no hook face: the
/// reference harnesses attach hooks to lifecycle boundaries, not per-frame.
pub(super) fn hook_face_for(kind: &EventKind) -> Option<HookFace> {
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
        EventKind::TextDelta { .. }
        // A tool-start record is frame-shaped bookkeeping (contract 219):
        // the pre/post tool-use faces own the veto and outcome surfaces — a
        // start face would be a third hook with no decision to make.
        | EventKind::ToolCallStarted { .. }
        // Contract 236: the end boundary is the same frame-shaped
        // bookkeeping — a start face would be a third hook with no decision
        // to make, and an end face would duplicate post_tool_use.
        | EventKind::ToolCallFinished { .. }
        | EventKind::ReasoningDelta { .. }
        | EventKind::ReasoningText { .. }
        | EventKind::AssistantText { .. }
        | EventKind::PermissionGranted { .. }
        | EventKind::TurnUsage { .. }
        | EventKind::Steer { .. }
        | EventKind::BashExec { .. }
        | EventKind::MemoryUpdated { .. }
        | EventKind::LazyInstructionInjected { .. }
        | EventKind::LazyInstructionSkipped { .. }
        | EventKind::TodoReminderInjected { .. }
        // The task-snapshot event is projection-only display state (contract
        // 174 revision, 2026-09-24): a panel fold, not a lifecycle boundary.
        | EventKind::TodoUpdated { .. }
        // Dream lifecycle and per-turn memory recall have no hook face:
        // they are harness-internal memory bookkeeping, not lifecycle
        // boundaries (contract 180); the 2026-09-23 banner and stale-notice
        // kinds ride the same family.
        | EventKind::DreamStarted { .. }
        | EventKind::DreamFinished { .. }
        | EventKind::MemorySaved { .. }
        | EventKind::MemoryStaleReminder { .. }
        | EventKind::MemoryRecallInjected { .. }
        // Turn-boundary LSP diagnostics are harness-internal injection like
        // the reminder channel: no hook face (contract 204).
        | EventKind::LspDiagnosticsInjected { .. }
        // The externally-changed-file notice is harness-internal injection
        // from the request-assembly freshness scan (contract 225): it rides
        // the no-hook emission face like the whole tail-injection family,
        // never re-arming the 163 `user_prompt_submit` face that
        // `submit_prompt` alone arms.
        | EventKind::FileChangeNotice { .. }
        // A Lua run report is harness telemetry about a completed script
        // run (contract 227) — an OUTCOME record like the tool_result it
        // follows, never a face that dispatches hooks.
        | EventKind::LuaRunReport { .. }
        // A hook-failure record is an OUTCOME of hook dispatch, never a
        // face that dispatches hooks again (contract 184 F4) — re-entrant
        // dispatch would let a failing hook's own failure recurse.
        | EventKind::HookFailed { .. }
        // The same outcome discipline applies to a hook additional-context
        // record (contract 184 F6 revision): it is PRODUCED by the prompt
        // face, never a dispatch trigger of its own.
        | EventKind::HookContextInjected { .. }
        // An asyncrewake completion record is the drainable OUTCOME of a
        // background hook (REQ-SHADOW-041): the host consumes it at the
        // turn boundary (wake / persist), and it must never re-enter hook
        // dispatch — a completion record dispatching hooks would recurse.
        | EventKind::HookRewake { .. }
        // A provider-adaptation record (2026-10-15 zero-config endpoint
        // tolerance) is an OUTCOME of the dispatch layer's own
        // self-correction — not a lifecycle boundary, never a face that
        // dispatches hooks.
        | EventKind::ProviderAdapted { .. }
        // Subagent observability records (contract 187) are summary/warning
        // bookkeeping, not lifecycle boundaries: the subagent_start /
        // subagent_stop faces already cover the delegation lifecycle.
        | EventKind::SubagentUsage { .. }
        | EventKind::SubagentCacheGuard { .. }
        // A cache-break alert (contract 190) is diagnostics bookkeeping —
        // the turn_usage frame it rides has no hook face either, so the
        // alert it conditions on cannot be one.
        | EventKind::CacheBreakAlert { .. }
        // A resource alert (REQ-SHADOW-047) is harness self-observation
        // bookkeeping — the same no-hook family as the cache-break alert;
        // a hook firing on it would let a diagnostics artifact steer the
        // loop it observes.
        | EventKind::ResourceAlert { .. }
        // A debug trace (contract 191) never passes through the emit
        // anchor at all — the live-only handle bypasses dispatch — so it
        // has no face by construction; the arm documents that and keeps
        // the table exhaustive.
        //
        // Session metadata records (contract 192: title / clean-close) are
        // host-written list-face data outside the conversation lifecycle —
        // no hook face, same bookkeeping discipline. A file checkpoint
        // (contract 193) rides the same discipline: it is host-written
        // recoverability bookkeeping appended around the turn boundary,
        // never a lifecycle boundary of its own.
        // The stop face is fired DIRECTLY at the pure-text completion exit
        // (contract 229): the continuation loop must decide before the
        // completion record exists, so a `turn_completed` emission carries
        // no face — the direct fire keeps this table double-fire-free.
        | EventKind::TurnCompleted { .. }
        | EventKind::DebugTrace { .. }
        | EventKind::SessionTitleSet { .. }
        | EventKind::SessionClosed { .. }
        // A mid-stream idle re-dispatch (contract 216) is in-phase recovery
        // bookkeeping, not a lifecycle boundary: the turn's Stop/StopFailure
        // faces fire once at the turn terminal, which already classifies a
        // re-dispatch-exhausted failure correctly.
        | EventKind::StreamRetried { .. }
        // Skill activation (contract 234) is a harness boundary record: an
        // observation of which skills were loaded, so it dispatches no hook
        // of its own.
        | EventKind::SkillActivated { .. }
        // A file checkpoint (contract 193) and a workspace-dirs snapshot
        // (contract 232) are host-written bookkeeping appended around the
        // turn boundary / apply face — the dir_added face fires DIRECTLY
        // from the apply face (fire_host_event, the cwd_changed shape), so
        // an emission through this anchor can never carry the kind.
        | EventKind::FileCheckpoint { .. }
        | EventKind::WorkspaceDirsChanged { .. } => None,
    }
}

/// The hook verdict an awaited decision face produced at the emit anchor
/// (contract 163, 163 review fix F3): `Deny` vetoes the tool call,
/// `Rewrite` replaces the tool-call arguments, `ContextInjected` carries
/// the hook's additional context into the turn (contract 184 F6 revision),
/// `None` means proceed.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum HookVerdict {
    /// The tool call is vetoed; the string names the denying hook.
    Deny(String),
    /// The tool call proceeds with the rewritten argument JSON.
    Rewrite(serde_json::Value),
    /// A prompt-form hook produced additional context: the event records
    /// the injection (persisted, wire v10) and the content is the
    /// `<system-reminder>`-wrapped body appended after the submitted
    /// prompt (contract 184 F6 revision — injection, never replacement).
    ContextInjected { kind: EventKind, content: String },
    /// A `post_tool_use` hook's blocked announcement carries feedback text
    /// for the model-visible tool result (contract 229, claude-code
    /// additionalContext parity — attachment, never replacement).
    ///
    /// `label` names the hook that spoke (the operator-facing attribution),
    /// because the announcement text alone cannot be attributed: every plugin
    /// on one event produces an indistinguishable body, and the recorded
    /// event used to name the EVENT instead of the plugin. The consumer
    /// stamps it onto `HookContextInjected.hook`.
    Feedback { label: String, text: String },
    /// A `stop` hook blocked the completion (contract 229): the turn does
    /// not finalize; the announced reason re-enters as a continuation
    /// instruction, bounded by the consumer's consecutive-block cap.
    StopContinuation { reason: String },
    /// No decision — proceed unchanged.
    None,
}

/// Appends one diagnostic line to the shared hook trail, enforcing
/// [`HOOK_DIAGNOSTIC_CAP`]. The spawned observability dispatches own raw
/// trail handles (they outlive the dispatch call), so this free function
/// serves the task body while the awaited arms go through the engine.
fn push_hook_trail(trail: &std::sync::Mutex<Vec<String>>, line: String) {
    if let Ok(mut trail) = trail.lock() {
        if trail.len() >= HOOK_DIAGNOSTIC_CAP {
            let overflow = trail.len() + 1 - HOOK_DIAGNOSTIC_CAP;
            trail.drain(..overflow);
        }
        trail.push(line);
    }
}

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

/// The operator-facing attribution of the hook(s) that produced a feedback
/// verdict.
///
/// The verdict itself is only the announcement text, so it carries no
/// identity. Rebuilding it from the run summary is what lets every consumer
/// say WHICH plugin spoke: without it the recorded `HookContextInjected`
/// event named the lifecycle event (`post_tool_use`) as the hook, which is
/// the one name the timeline already states and identical for every plugin on
/// that event.
///
/// Selection mirrors [`denial_reason`]: the first execution that actually
/// ANNOUNCED something wins (a blocked announcement carries the reason on a
/// feedback face too), then the first that failed, then the event name. The
/// result is the same label the diagnostics trail row uses, so one hook
/// renders under one name on every operator surface.
fn feedback_attribution(
    summary: &shadow_hooks::HookRunSummary,
    hook_event: shadow_hooks::HookEvent,
) -> String {
    // Blocked FIRST, then Failed/TimedOut, both by registration order — the
    // documented selection (and `denial_reason`'s). A single pass over
    // `Blocked | Failed` would let an earlier-registered `Failed` hook win over
    // the `Blocked` execution that actually announced the feedback, naming the
    // wrong plugin on the timeline.
    let announcer = summary
        .executions
        .iter()
        .find(|execution| matches!(execution.status, shadow_hooks::HookStatus::Blocked { .. }))
        .or_else(|| {
            summary.executions.iter().find(|execution| {
                matches!(
                    execution.status,
                    shadow_hooks::HookStatus::Failed { .. } | shadow_hooks::HookStatus::TimedOut
                )
            })
        });
    announcer.map_or_else(
        || hook_event.as_str().to_owned(),
        |execution| execution_label(execution, hook_event).to_owned(),
    )
}

/// Renders one hook's block reason for a single panel row: whitespace is
/// collapsed (the panel draws ONE line per execution, so an embedded newline
/// would fabricate extra rows) and the text is capped on a char boundary.
///
/// The cap exists because the reason is operator-or-plugin supplied and
/// uncapped in the announcement: without it a hook that echoes a whole file
/// into `reason` pushes the cache and resource sections off the status card.
fn render_reason(reason: &str) -> String {
    const MAX_REASON_CHARS: usize = 120;
    let collapsed = shadow_sanitize::collapse_whitespace(reason);
    let mut out: String = collapsed.chars().take(MAX_REASON_CHARS).collect();
    if collapsed.chars().count() > MAX_REASON_CHARS {
        out.push('…');
    }
    out
}

pub(super) fn render_hook_line(execution: &shadow_hooks::HookExecution) -> String {
    let label = execution_label(execution, execution.event);
    // C3 turned this trail into an operator-facing panel section, so the exit
    // code reads as a NUMBER: `format!("{exit_code:?}")` printed the Rust
    // Option debug form (`exit=Some(0)`), which is fine in a debug log and
    // wrong on a panel. `None` (signal death) keeps its own word rather than
    // `exit=none`, which would read as exit code zero.
    //
    // The block REASON rides the row too: `denial_reason` already sends it to
    // the model on the deny face, so a row that said only "blocked" made the
    // operator ask "blocked why" about a value the loop already held. It is
    // whitespace-collapsed and capped because the panel draws one row per
    // execution — a multi-line or 10 KB reason would corrupt the section.
    let status = match &execution.status {
        shadow_hooks::HookStatus::Ran { exit_code, .. } => match exit_code {
            Some(code) => format!("exit {code}"),
            None => "killed by signal".to_owned(),
        },
        shadow_hooks::HookStatus::Blocked { reason } => match reason {
            Some(reason) if !reason.trim().is_empty() => {
                format!("blocked: {}", render_reason(reason))
            }
            _ => "blocked".to_owned(),
        },
        shadow_hooks::HookStatus::TimedOut => "timed out".to_owned(),
        shadow_hooks::HookStatus::Failed { message } => format!("failed: {message}"),
        shadow_hooks::HookStatus::SpawnedAsync => "async".to_owned(),
    };
    // ATTRIBUTION FIRST. The operator's question about a hook row is "which
    // plugin ran", not "on which event" — the event is usually obvious from
    // where the row sits, and both a config hook and a Lua plugin used to
    // render as their event or their absolute path (indistinguishable when
    // one event carries several hooks). `hook_attribution` is the single
    // source every surface shares; the event name follows it UNLESS the
    // attribution already said it (a hook built in code with no label falls
    // back to its event name, and printing both reads as a stutter).
    let attribution = shadow_protocol::hook_attribution(label);
    let duration = execution
        .duration
        .map(|d| format!(" {}", format_duration(d)))
        .unwrap_or_default();
    if attribution == execution.event.as_str() {
        return format!("{attribution} · {status}{duration}");
    }
    format!(
        "{attribution} · {} · {status}{duration}",
        execution.event.as_str()
    )
}

/// Renders a hook's wall-clock cost for the operator: sub-second runs read in
/// milliseconds, longer ones roll up so a 30-second timeout stays narrow.
fn format_duration(duration: std::time::Duration) -> String {
    let millis = duration.as_millis();
    if millis >= 1_000 {
        format!("{:.1}s", duration.as_secs_f64())
    } else {
        format!("{millis}ms")
    }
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
        .find(|execution| matches!(execution.status, shadow_hooks::HookStatus::Blocked { .. }));
    // A fail-closed hook that FAILED or TIMED OUT produces no `Blocked`
    // status — the Block came from the policy, not from an announcement. That
    // execution is still the culprit, so it supplies the label; falling back
    // to the event name here would blame no hook in particular.
    let failed = summary.executions.iter().find(|execution| {
        matches!(
            execution.status,
            shadow_hooks::HookStatus::Failed { .. } | shadow_hooks::HookStatus::TimedOut
        )
    });
    let label = blocker.or(failed).map_or_else(
        || hook_event.as_str(),
        |execution| execution_label(execution, hook_event),
    );
    // Contract 229: an announced `reason` rides the blocked status — the
    // continuation loop re-injects it verbatim (claude-code parity), so it
    // outranks the label-only fallback text.
    if let Some(reason) = blocker.and_then(|execution| match &execution.status {
        shadow_hooks::HookStatus::Blocked { reason } => reason.clone(),
        _ => None,
    }) {
        return reason;
    }
    // Read as a plain veto, a failed gate would make the model conclude the
    // command was judged dangerous and start reshaping it; say what actually
    // happened.
    if failed.is_some() {
        return format!(
            "blocked by {} hook {label} (the hook failed and is configured to fail closed)",
            hook_event.as_str()
        );
    }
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
                shadow_hooks::HookStatus::Blocked { .. }
                | shadow_hooks::HookStatus::SpawnedAsync => {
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
    pub(super) fn take_pending_prompt_hook_text(&mut self) -> Option<String> {
        self.hook_plane.take_prompt_text()
    }

    /// Contract 229: takes the expansion arm set by
    /// `submit_expanded_prompt` — one shot per submission, like the pending
    /// prompt text beside it.
    pub(super) fn take_pending_prompt_expansion(&mut self) -> bool {
        self.hook_plane.take_prompt_expansion()
    }

    /// The base hook context every dispatch face starts from
    /// (REQ-SHADOW-042-HOOKS): cwd plus the session identity keys, ONE
    /// builder so the faces cannot drift. `SHADOW_SESSION_ID` is constant,
    /// `SHADOW_EFFORT` rides the effort latch, and the harvest root
    /// resolves lazily against the current session id. The subagent marker
    /// stays off on this face: subagent loops dispatch no hooks today —
    /// the key exports from the shadow-hooks face when a subagent-side
    /// dispatch lands.
    #[must_use]
    pub fn hook_identity_context(&self, cwd: std::path::PathBuf) -> shadow_hooks::HookContext {
        shadow_hooks::HookContext {
            cwd,
            session_id: self.session_id_snapshot(),
            effort: self.latched("effort"),
            session_env_dir: self.deps.context().session_env_dir_snapshot(),
            ..shadow_hooks::HookContext::default()
        }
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
    pub(super) async fn dispatch_hooks(
        &mut self,
        events: &mut Vec<Event>,
        kind: &EventKind,
        turn_id: &str,
    ) -> HookVerdict {
        let Some(runner) = self.hook_plane.runner() else {
            return HookVerdict::None;
        };
        let Some(face) = hook_face_for(kind) else {
            return HookVerdict::None;
        };
        // The reactive recovery exhaustion's finalization suppresses its
        // Stop faces (contract 198): running stop hooks on a context
        // overflow re-injects tokens into an already-full context — the
        // error → hook → retry → error death spiral claude-code guards at
        // query.ts:1143-1147.
        if self.policy.stop_hooks_suppressed()
            && matches!(
                face,
                HookFace::Stop | HookFace::StopFailure | HookFace::SubagentStop
            )
        {
            return HookVerdict::None;
        }
        // SessionStart is session-scoped (163 review fix F7): the
        // TurnStarted emission recurs every turn, but the face fires only
        // on the first turn of the session.
        if face == HookFace::SessionStart && !self.hook_plane.claim_session_start() {
            return HookVerdict::None;
        }
        let hook_event = face.event();
        let matcher = face.tool(kind);
        // The tool INPUT rides the `ToolCall` kind; the result kinds carry no
        // arguments, so the pre face's capture replays here by call id — the
        // `post_tool_use` feedback face (contract 229) must see the same
        // input a claude-code PostToolUse hook reads (a code-quality gate
        // reads `tool_input.path`). Each entry is removed at its result
        // dispatch; only a batch aborted between the two faces can leave a
        // leftover. The pool is FIFO: past the capture cap the oldest
        // leftover is dropped, and an in-flight call is always newer than
        // any leftover it could evict.
        if let EventKind::ToolCall {
            call_id, arguments, ..
        } = kind
        {
            self.hook_plane.capture_tool_input(call_id, arguments);
        }
        let mut tool_input = kind.tool_call_arguments().cloned();
        if tool_input.is_none()
            && let EventKind::ToolResult { call_id, .. } = kind
        {
            tool_input = self.hook_plane.replay_tool_input(call_id);
        }
        // The audited command: the `bash` call's own `command` argument on
        // the decision face, the audited operation text on the permission
        // face. Every other event carries no command.
        let command = match kind {
            EventKind::PermissionRequest { text, .. } => Some(text.clone()),
            EventKind::ToolCall { arguments, .. } => arguments
                .get("command")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            _ => None,
        };
        // The payload shape follows the PRODUCTION grid, not the event name:
        // the tool faces carry name/input/command together (a `pre_tool_use`
        // hook reads all three), and the prompt face carries text alone. A
        // payload-free face stays `None` — the identity fields are the whole
        // context there.
        let payload = if matcher.is_some() || tool_input.is_some() || command.is_some() {
            shadow_hooks::EventPayload::Tool {
                name: matcher.clone(),
                input: tool_input,
                command,
            }
        } else {
            match kind {
                EventKind::UserPrompt { text, .. } => {
                    shadow_hooks::EventPayload::Text(text.clone())
                }
                _ => shadow_hooks::EventPayload::None,
            }
        };
        let context = shadow_hooks::HookContext {
            payload,
            ..self.hook_identity_context(self.deps.context().cwd().get())
        };
        if face.is_decision() {
            // Inline awaited arm: the deny verdict gates the tool call, so
            // this future is part of the turn's tool path (bounded by the
            // hook's own timeout — never an unbounded wait).
            match runner.run(hook_event, &context, matcher.as_deref()).await {
                Ok(summary) => {
                    for execution in &summary.executions {
                        self.hook_plane.push_trail(render_hook_line(execution));
                    }
                    self.append_hook_failures(events, hook_event, &summary, turn_id);
                    // The attribution is derived BEFORE the decision is moved
                    // out of the summary: it reads `summary.executions`, which
                    // a partial move would make unborrowable.
                    let attribution = feedback_attribution(&summary, hook_event);
                    match summary.decision {
                        shadow_hooks::HookDecision::Block => {
                            return HookVerdict::Deny(denial_reason(&summary, hook_event));
                        }
                        shadow_hooks::HookDecision::Rewrite(input) => {
                            return HookVerdict::Rewrite(input);
                        }
                        shadow_hooks::HookDecision::Feedback(text) => {
                            return HookVerdict::Feedback {
                                label: attribution,
                                text,
                            };
                        }
                        shadow_hooks::HookDecision::Continue => {}
                    }
                }
                Err(error) => {
                    self.hook_plane
                        .push_trail(format!("{} dispatch failed: {error}", hook_event.as_str()));
                }
            }
            return HookVerdict::None;
        }
        // The post_tool_use face runs AWAITED (contract 229): its Feedback
        // verdict attaches to the model-visible tool result at the outcome
        // emission site — the tool already ran, so this is an attachment,
        // never a veto. The per-hook timeout inside the runner stays the
        // only bound (184 F1 discipline): the tool tail gains at most one
        // hook timeout, never an unbounded wait.
        if face == HookFace::PostToolUse {
            match runner.run(hook_event, &context, matcher.as_deref()).await {
                Ok(summary) => {
                    for execution in &summary.executions {
                        self.hook_plane.push_trail(render_hook_line(execution));
                    }
                    self.append_hook_failures(events, hook_event, &summary, turn_id);
                    let attribution = feedback_attribution(&summary, hook_event);
                    if let shadow_hooks::HookDecision::Feedback(text) = summary.decision {
                        return HookVerdict::Feedback {
                            label: attribution,
                            text,
                        };
                    }
                }
                Err(error) => {
                    self.hook_plane
                        .push_trail(format!("{} dispatch failed: {error}", hook_event.as_str()));
                }
            }
            return HookVerdict::None;
        }
        // The subagent_stop face runs AWAITED (contract 229): a blocked
        // verdict feeds the parent's feedback injection at the child-event
        // forwarding site — the child is already gone, so nothing is
        // resurrected; the parent can re-delegate from the feedback.
        if face == HookFace::SubagentStop {
            match runner.run(hook_event, &context, matcher.as_deref()).await {
                Ok(summary) => {
                    for execution in &summary.executions {
                        self.hook_plane.push_trail(render_hook_line(execution));
                    }
                    self.append_hook_failures(events, hook_event, &summary, turn_id);
                    if summary.decision == shadow_hooks::HookDecision::Block {
                        return HookVerdict::Feedback {
                            label: feedback_attribution(&summary, hook_event),
                            text: denial_reason(&summary, hook_event),
                        };
                    }
                }
                Err(error) => {
                    self.hook_plane
                        .push_trail(format!("{} dispatch failed: {error}", hook_event.as_str()));
                }
            }
            return HookVerdict::None;
        }
        // The prompt face INJECTS additional context (contract 184 F6
        // revision, claude-code parity): a prompt-form hook's trimmed
        // stdout rides the tail-reminder channel after the submitted
        // prompt — it never replaces the prompt text. Every injector-kind
        // `Ran` execution with non-empty stdout contributes a segment;
        // empty output means nothing to inject.
        //
        // REQ-SHADOW-043-LUA revision (2026-10-24): a `lua` hook is an
        // injector kind too. Its adapter already projects a string return as
        // `exit 0` + stdout (`LuaHookCallable`), so the byte path was always
        // complete — only this eligibility gate excluded it, which made the
        // whole prompt-face injection surface unreachable for host-side
        // plugin runtimes. A Lua hook returning a `block`/`blocked` table
        // projects exit 2, and this face has no block or feedback lever, so
        // it classifies as `Failed` and injects nothing. A `continue` table
        // (or any non-decision table) projects exit 0 with the JSON as
        // stdout and IS injected as text — the author-facing rule is
        // "return a string on an injector face", documented on the Lua
        // registration surface.
        //
        // The single-slot rule was retired (prompt-face composition): every
        // injector-kind execution with a clean exit and non-empty trimmed
        // stdout contributes one labeled segment, and the segments compose
        // IN REGISTRATION ORDER into one tail message. The old rule kept
        // only the first one, so a second plugin's injection depended on
        // module load order and vanished with no diagnostic at all.
        if face == HookFace::UserPromptSubmit {
            let run = runner.run(hook_event, &context, matcher.as_deref()).await;
            let injection = match &run {
                Ok(summary) => {
                    for execution in &summary.executions {
                        self.hook_plane.push_trail(render_hook_line(execution));
                    }
                    let segments: Vec<(&str, String)> = summary
                        .executions
                        .iter()
                        .filter(|execution| matches!(execution.kind, "prompt" | "lua"))
                        .filter_map(|execution| match &execution.status {
                            // `Ran` is by construction a CLEAN exit: the
                            // runner classifies `Some(0)` as `Ran` and every
                            // other outcome (non-zero exit, signal death) as
                            // `Failed`, which carries no stdout field at all
                            // — so a failed injector can never leak a body.
                            shadow_hooks::HookStatus::Ran { stdout, .. } => {
                                let trimmed = stdout.trim();
                                (!trimmed.is_empty()).then(|| {
                                    let label = execution_label(execution, hook_event);
                                    // 2026-09-25 review revision AG-10/D6: the
                                    // body passes the trusted-content cleaner
                                    // before it enters the reminder wrapper —
                                    // a hook script's stdout is NOT operator
                                    // text by construction (it may echo
                                    // arbitrary file content), so invisible
                                    // characters are stripped and a forged
                                    // `</system-reminder>` close is
                                    // neutralized. The classification stays
                                    // "trusted": no `<external-data>` wrap
                                    // (contract 033, 2026-09-25 revision).
                                    //
                                    // Sanitized PER BODY, before the segment
                                    // separator is added: one hook's output
                                    // can never forge another segment's label
                                    // or the wrapper's close.
                                    (label, shadow_sanitize::sanitize_trusted_content(trimmed))
                                })
                            }
                            _ => None,
                        })
                        .collect();
                    (!segments.is_empty()).then(|| {
                        // The lazy-channel wrapper shape: OPEN ends with a
                        // newline, CLOSE begins with one, so the body sits
                        // between them. A blank line separates segments so
                        // each hook's body stays visually attributable.
                        let body = segments
                            .iter()
                            .map(|(label, cleaned)| format!("hook context from {label}:{cleaned}"))
                            .collect::<Vec<_>>()
                            .join("\n\n");
                        let hook_labels = segments
                            .iter()
                            .map(|(label, _)| *label)
                            .collect::<Vec<_>>()
                            .join(", ");
                        EventKind::HookContextInjected {
                            hook: hook_labels,
                            event: hook_event.as_str().to_owned(),
                            content: format!(
                                "{}{}{}",
                                shadow_instructions::REMINDER_OPEN,
                                body,
                                shadow_instructions::REMINDER_CLOSE,
                            ),
                        }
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
        let runner = Arc::clone(&runner);
        let (trail, pending) = self.hook_plane.handles();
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
            self.hook_plane.push_trail(format!(
                "hook_failed event={} hook={} reason={}",
                kind_hook_label(&kind),
                kind_hook(&kind),
                kind_hook_reason(&kind)
            ));
            // Contract 184 F4 (review revision): awaited-face failures
            // carry the TRIGGERING anchor event's turn_id, so the record
            // groups with its turn on every consumer. The record pushes
            // through the no-dispatch anchor (never re-enters `emit_event`,
            // which would recurse through the dispatch arm it lives in), so
            // the record reaches the bus, the retained list AND the producer
            // mirror like every other event (2026-10-21: the mirror is the
            // mid-turn persistence source and must carry every seq).
            let event = Event {
                seq: super::next_seq(events),
                ts: self.deps.now(),
                turn_id: turn_id.to_owned(),
                kind,
                origin: None,
            };
            self.emit_event_unhooked(events, event);
        }
    }

    /// Direct-fires one face AWAITED at its production site (contract 229).
    /// The direct-fired faces have no emit-anchor mapping; this is their
    /// single dispatch body — same trail/failure ritual as the map-driven
    /// awaited arms, per-hook timeout as the only bound. `stop` maps its
    /// Block verdict to [`HookVerdict::StopContinuation`] (the completion
    /// exit owns the cap); `subagent_stop` maps it to a parent feedback.
    pub(super) async fn fire_face_awaited(
        &mut self,
        face: HookFace,
        context: shadow_hooks::HookContext,
        events: &mut Vec<Event>,
        turn_id: &str,
    ) -> HookVerdict {
        let Some(runner) = self.hook_plane.runner() else {
            return HookVerdict::None;
        };
        // The 198 suppression covers the whole stop family on the direct
        // path too: a context-overflow recovery must not re-inject anything,
        // continuation included.
        if self.policy.stop_hooks_suppressed()
            && matches!(
                face,
                HookFace::Stop | HookFace::StopFailure | HookFace::SubagentStop
            )
        {
            return HookVerdict::None;
        }
        let hook_event = face.event();
        match runner.run(hook_event, &context, None).await {
            Ok(summary) => {
                for execution in &summary.executions {
                    self.hook_plane.push_trail(render_hook_line(execution));
                }
                self.append_hook_failures(events, hook_event, &summary, turn_id);
                if summary.decision == shadow_hooks::HookDecision::Block {
                    let reason = denial_reason(&summary, hook_event);
                    if face == HookFace::Stop {
                        return HookVerdict::StopContinuation { reason };
                    }
                    if face == HookFace::SubagentStop {
                        return HookVerdict::Feedback {
                            label: feedback_attribution(&summary, hook_event),
                            text: reason,
                        };
                    }
                }
            }
            Err(error) => {
                self.hook_plane
                    .push_trail(format!("{} dispatch failed: {error}", hook_event.as_str()));
            }
        }
        HookVerdict::None
    }

    /// Fires one host-produced hook event (contract 229: `session_end`
    /// from the CLI exit funnels; contract 230: `cwd_changed` from the
    /// `/cd` apply face). Awaited under a 10s cap — the host's own
    /// exit path waits at most that long, and a failure (failed run or cap)
    /// is REPORTED for a warning line, never blocking the exit itself. The
    /// caller builds the context (the payload fields are event-specific —
    /// `cwd_changed` carries `old_cwd`/`new_cwd`). A
    /// session without hooks is a no-op `Ok`.
    ///
    /// The trail still records the runs, so `--debug` and the exit-time
    /// diagnostics see the fire exactly like every awaited face.
    pub async fn fire_host_event(
        &self,
        event: shadow_hooks::HookEvent,
        context: shadow_hooks::HookContext,
    ) -> Result<(), String> {
        let Some(runner) = self.hook_plane.runner() else {
            return Ok(());
        };
        let run = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            runner.run(event, &context, None),
        )
        .await;
        match run {
            Ok(Ok(summary)) => {
                for execution in &summary.executions {
                    self.hook_plane.push_trail(render_hook_line(execution));
                }
                for execution in &summary.executions {
                    match &execution.status {
                        shadow_hooks::HookStatus::Failed { message } => {
                            return Err(message.clone());
                        }
                        // Contract 184 review fix: a per-hook timeout under
                        // the host's outer cap classified TimedOut — the
                        // pre-fix shape returned Ok and every host funnel
                        // stayed silent (the operator believed the hook ran).
                        shadow_hooks::HookStatus::TimedOut => {
                            return Err(format!("{} hook timed out", event.as_str()));
                        }
                        _ => {}
                    }
                }
                Ok(())
            }
            Ok(Err(error)) => Err(error.to_string()),
            Err(_elapsed) => Err(format!("{} hook exceeded the 10s cap", event.as_str())),
        }
    }

    /// Direct-fires one observability face to the background (contract
    /// 229): the same shape as the map-driven background arm — trail lines
    /// render inside the spawned task, failures queue for the nearest
    /// boundary drain, and the caller never awaits the run.
    pub(super) fn fire_face_background(&self, face: HookFace, context: shadow_hooks::HookContext) {
        let Some(runner) = self.hook_plane.runner() else {
            return;
        };
        let hook_event = face.event();
        let (trail, pending) = self.hook_plane.handles();
        tokio::spawn(async move {
            match runner.run(hook_event, &context, None).await {
                Ok(summary) => {
                    for execution in &summary.executions {
                        push_hook_trail(&trail, render_hook_line(execution));
                    }
                    if let Ok(mut queue) = pending.lock() {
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
    }

    /// Drains the shared queue of background hook-failure kinds (contract
    /// 184 F4) into `events` with proper seq/turn_id envelopes. Called at
    /// the turn head — and after the awaited stop face — so a failure from a
    /// background hook lands in the session list at the nearest boundary
    /// instead of never.
    pub(super) async fn drain_pending_hook_events(
        &mut self,
        events: &mut Vec<Event>,
        turn_id: &str,
    ) {
        let kinds: Vec<EventKind> = self.hook_plane.take_pending_events();

        for kind in kinds {
            self.emit_event(
                events,
                Event {
                    seq: super::next_seq(events),
                    ts: self.deps.now(),
                    turn_id: turn_id.to_owned(),
                    kind,
                    origin: None,
                },
            )
            .await;
        }
    }

    /// Enables the lifecycle-hook channel (contract 163). The assembly
    /// builds the runner from `[hooks.*]` configuration and hands it here;
    /// a runner over an empty (or globally disabled) registry is stored as
    /// `None` — the zero-overhead bypass, the unconfigured absolute rule.
    /// Same `set`-shape as [`Self::enable_lazy_instructions`]: the shared
    /// assembly owns the loop as `&mut`.
    pub fn enable_hooks(&mut self, runner: shadow_hooks::HookRunner) {
        self.hook_plane.install(runner);
    }

    /// Swaps the hook runner mid-session (contract 228): the reload apply
    /// face rebuilds the registry from the re-read `[hooks.*]` configuration
    /// and hands it here — the next dispatched event uses the new snapshot
    /// (hooks config hot reload). An empty runner stores `None`, the same
    /// bypass [`Self::enable_hooks`] installs. Takes `&self`: the apply face
    /// holds the loop as an `Arc`.
    pub fn swap_hooks(&self, runner: shadow_hooks::HookRunner) {
        self.hook_plane.install(runner);
    }

    /// The installed runner handle (contract 228): the reload apply face
    /// fires `config_change` through the SAME runner it just swapped in —
    /// never a second registry. `None` keeps the unconfigured bypass.
    #[must_use]
    pub fn hook_runner(&self) -> Option<Arc<shadow_hooks::HookRunner>> {
        self.hook_plane.runner()
    }

    /// True when a runner is installed. The emit_event zero-overhead
    /// bypass reads this instead of the bare `Option` field — the swap
    /// slot's shared lock replaces the plain field read (contract 228).
    /// Poison recovers (see [`HookPlane::runner`]): the bypass never
    /// degrades a panicked-once slot into a permanent hook-less session.
    pub(super) fn hooks_installed(&self) -> bool {
        self.hook_plane.is_installed()
    }

    /// Folds reaped dispatch records into the pending-failure queue (the
    /// "ok" skip is the truth rule: a clean completion manufactures no
    /// failure record).
    fn record_reaped_dispatches(&mut self, reaped: Vec<(String, shadow_hooks::HookEvent, String)>) {
        for (label, event, reason) in reaped {
            if reason == "ok" {
                continue;
            }
            self.hook_plane.queue_event(EventKind::HookFailed {
                hook: label,
                event: event.as_str().to_owned(),
                reason,
            });
        }
    }

    pub fn reap_background_hook_failures(&mut self) {
        let Some(runner) = self.hook_plane.runner() else {
            return;
        };
        self.record_reaped_dispatches(runner.reap_at_exit());
    }

    /// The mid-session background harvest (the transport turn-tail
    /// face): the completed-only counterpart of
    /// [`Self::exit_background_harvest`] — it records every dispatch that
    /// has FINISHED under its true outcome (ok or failed) and leaves
    /// still-running ones alone, because the loud `cancelled` stamp is an
    /// exit-path fact and a turn boundary is not an exit: a hook that
    /// outlives its turn completes later and reports through this face
    /// then. The rpc response face and the serve turn tail consume this;
    /// process-exit faces keep the loud-cancel harvest.
    #[must_use]
    pub fn harvest_background_faces(&mut self) -> Vec<EventKind> {
        if let Some(runner) = self.hook_plane.runner() {
            let reaped = runner.reap_completed();
            self.record_reaped_dispatches(reaped);
        }
        let mut kinds = self.take_pending_hook_failures();
        kinds.extend(
            self.take_rewake_notices()
                .into_iter()
                .map(rewake_notice_kind),
        );
        kinds
    }

    /// The drained asyncrewake completion notices (REQ-SHADOW-041),
    /// delegated to the runner: take-away semantics, the host consumes them
    /// at its own boundaries (wake the agent on a blocking arm, persist
    /// every completion). The turn path itself stays unaware of background
    /// completions — contract 085's non-blocking discipline is untouched.
    #[must_use]
    pub fn take_rewake_notices(&self) -> Vec<shadow_hooks::HookRewakeNotice> {
        let Some(runner) = self.hook_plane.runner() else {
            return Vec::new();
        };
        runner.take_rewake_notices()
    }

    /// The exit background harvest (contract 184 F4 + REQ-SHADOW-041):
    /// reaps completed / cancelled background hook dispatches, then
    /// collects their pending failure kinds plus every asyncrewake
    /// completion as event kinds for the caller's exit batch. Exit-path
    /// only: the turn flow and 013's fire-and-forget faces are untouched.
    /// The single source every exit face consumes (run's exit batch, the
    /// rpc response tail, the serve turn tail, the interactive drains) —
    /// a face that bypasses this for its failure kinds also silently
    /// drops the completion notices, so the two stay welded here.
    #[must_use]
    pub fn take_pending_hook_failures(&self) -> Vec<EventKind> {
        self.hook_plane.take_pending_events()
    }

    pub fn exit_background_harvest(&mut self) -> Vec<EventKind> {
        self.reap_background_hook_failures();
        let mut kinds = self.take_pending_hook_failures();
        kinds.extend(
            self.take_rewake_notices()
                .into_iter()
                .map(rewake_notice_kind),
        );
        kinds
    }

    /// The wake-source handle for the notice queue (REQ-SHADOW-041),
    /// delegated to the runner: `None` when no runner is installed (the
    /// host arm retires — a session without hooks never rewakes).
    #[must_use]
    pub fn rewake_notify(&self) -> Option<Arc<tokio::sync::Notify>> {
        let runner = self.hook_plane.runner()?;
        Some(runner.rewake_notify())
    }

    /// The installed hook runner handle (REQ-SHADOW-041): the host face a
    /// live turn's SELECT ARM uses to drain rewake notices while the turn
    /// future holds the exclusive `&mut` borrow — every drained operation
    /// (`take_rewake_notices` / `rewake_notify`) is `&self`, so the Arc
    /// reaches the same runner the dispatch path uses. `None` when no
    /// runner is installed.
    #[must_use]
    pub fn hook_runner_handle(&self) -> Option<Arc<shadow_hooks::HookRunner>> {
        self.hook_plane.runner()
    }

    /// The hook diagnostic trail (contract 163 执行留痕): rendered lines for
    /// every awaited hook run this session produced, oldest first, capped at
    /// [`HOOK_DIAGNOSTIC_CAP`]. Observability faces read this; the trail is
    /// session-lifetime state, never persisted.
    #[must_use]
    pub fn hook_diagnostics(&self) -> Vec<String> {
        self.hook_plane.diagnostics()
    }
}

#[cfg(test)]
mod attribution_tests {
    //! `feedback_attribution` selection: the announcing (`Blocked`) execution
    //! outranks an earlier-registered `Failed`/`TimedOut` one, so the timeline
    //! names the plugin that actually spoke rather than a bystander that
    //! happened to fail first. A single `Blocked | Failed` pass would pick
    //! whichever came first in registration order.

    use shadow_hooks::{
        HookDecision, HookEvent, HookExecution, HookRunSummary, HookStatus, Rewakes,
    };

    fn summary(executions: Vec<HookExecution>) -> HookRunSummary {
        HookRunSummary {
            executions,
            decision: HookDecision::Feedback(String::new()),
            rewakes: Rewakes::new(),
        }
    }

    fn execution(status: HookStatus, label: &str) -> HookExecution {
        HookExecution {
            event: HookEvent::PostToolUse,
            kind: "command",
            matcher: None,
            status,
            label: label.to_owned(),
            duration: None,
        }
    }

    #[test]
    fn test_feedback_attribution_prefers_the_blocked_announcer_over_an_earlier_failure() {
        // A failed hook registered FIRST, the announcer SECOND. The single
        // `Blocked | Failed` pass would return the failed one ("lint"); the
        // fix returns the blocked announcer ("code-quality#scan").
        let summary = summary(vec![
            execution(
                HookStatus::Failed {
                    message: "boom".to_owned(),
                },
                "lint",
            ),
            execution(
                HookStatus::Blocked {
                    reason: Some("check the diff".to_owned()),
                },
                "code-quality#scan",
            ),
        ]);
        assert_eq!(
            super::feedback_attribution(&summary, HookEvent::PostToolUse),
            "code-quality#scan",
            "the announcing hook wins over an earlier-registered failure"
        );
    }

    #[test]
    fn test_feedback_attribution_falls_back_to_timed_out_then_event_name() {
        // No `Blocked`: the first `Failed`/`TimedOut` supplies the label.
        let timed_out = summary(vec![execution(HookStatus::TimedOut, "slow-hook")]);
        assert_eq!(
            super::feedback_attribution(&timed_out, HookEvent::PostToolUse),
            "slow-hook",
            "a timed-out execution still names the culprit"
        );
        // Nothing announced or failed: fall back to the event name rather
        // than blaming no hook in particular.
        let ran = summary(vec![execution(
            HookStatus::Ran {
                exit_code: Some(0),
                stdout: String::new(),
            },
            "clean",
        )]);
        assert_eq!(
            super::feedback_attribution(&ran, HookEvent::PostToolUse),
            "post_tool_use",
            "no announcer falls back to the lifecycle event name"
        );
    }
}
