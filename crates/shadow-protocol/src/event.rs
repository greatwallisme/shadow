//! Typed event stream (HLD §2.2 / §2.3).
//!
//! Every event carries an append-ordered `seq`, an RFC3339 `ts` and a `turn_id`
//! linking it to the agent turn that produced it. The [`EventKind`] enum carries
//! the variant payload; the `type` discriminator is derived from the variant
//! name in snake_case (e.g. `TextDelta` → `text_delta`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// The truncation marker appended to subprocess output when the shared byte
/// cap latched (contract 122 collection): one literal for every surface —
/// the collector that stamps it, the reconstruct layer that replays it and
/// the TUI status row that annotates it (contract 141) — so they cannot drift.
pub const TRUNCATION_MARKER: &str = "[output truncated at 64 KiB]";

/// A single event in the session stream.
///
/// One JSON object per line in a `.jsonl` session file; also the unit streamed
/// to TUI / SDK / remote consumers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Monotonic append order within the session file (1-based).
    pub seq: u64,
    /// RFC3339 timestamp of emission.
    pub ts: DateTime<Utc>,
    /// Id of the turn that produced this event.
    pub turn_id: String,
    /// Variant payload. `type` tag is produced by internal tagging.
    pub kind: EventKind,
}

/// Discriminated event payload (HLD §2.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    /// A turn started for the given model/provider.
    TurnStarted { model: String, provider: String },
    /// A streaming text block; `index` increments per turn and may be used to
    /// aggregate or replay deltas in order.
    TextDelta { index: u32, text: String },
    /// A piece of the model's chain of thought (DeepSeek thinking mode,
    /// contract 137): persisted so a resumed session can replay
    /// `reasoning_content` on assistant tool-call messages, and rendered by
    /// the TUI as a dim timeline block (2026-08-21 decision change). Never
    /// merged into the visible assistant text stream.
    ReasoningDelta { text: String },
    /// The model requested a tool invocation.
    ToolCall {
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
    /// The result of a tool invocation.
    ToolResult {
        call_id: String,
        ok: bool,
        /// The tool that produced this result (contract 163 review fix F4):
        /// the matcher payload for the `post_tool_use` /
        /// `post_tool_use_failure` hook faces and the identity hook
        /// context carries. `None` on session files written before this
        /// field existed — additive, so older records deserialize.
        #[serde(default)]
        tool_name: Option<String>,
        /// Budget disposition: `inline` or `spilled` (result exceeded the
        /// single-result budget and was written to disk).
        budget_kind: Option<String>,
        /// Inline content or a `file://` preview path when spilled.
        reference: ToolResultRef,
    },
    /// A permission decision was requested (decision ∈ allow/deny/ask).
    PermissionRequest {
        permission_kind: String,
        tool: String,
        decision: String,
        /// The evaluated command / operation text the operator is asked to
        /// approve (contract 153's dialog payload). Additive field: older
        /// session files without it deserialize with an empty string.
        #[serde(default)]
        text: String,
    },
    /// A permission request was granted by the operator (contract 153):
    /// emitted when an ask-gated call is approved and proceeds.
    PermissionGranted {
        permission_kind: String,
        tool: String,
    },
    /// A permission request was denied.
    PermissionDenied {
        permission_kind: String,
        tool: String,
        reason: String,
    },
    /// A user message entering the session (audit of "messages").
    UserPrompt { text: String },
    /// A steering instruction was injected into the conversation
    /// (contract 044): recorded so a resumed session can reconstruct the
    /// `[system instruction]` message it produced.
    Steer { instruction: String },
    /// A user-typed `!` direct shell execution reached its terminal state
    /// (contract 141). The command ran outside the permission gate and the
    /// sandbox — user explicit input is the authorization — and is recorded
    /// once at completion. `exit_code` is `None` when the run never reached a
    /// natural end: `timed_out: true` marks an execution-timeout kill,
    /// `timed_out: false` a user cancellation (Esc / Ctrl-C killed the
    /// process group) — the two non-zero terminal states must stay
    /// distinguishable. `excluded` marks the `!!` variant whose output never
    /// enters the model context on reconstruction; the run is still rendered
    /// and persisted for the operator.
    BashExec {
        /// The executed command, without the leading `!` / `!!`.
        command: String,
        /// Captured combined output, bounded by the shared byte cap
        /// (head preserved; [`TRUNCATION_MARKER`] stamped when the cap
        /// latched — the tool collection semantics, reused verbatim).
        output: String,
        /// The shell's exit code; `None` when cancelled or timed out.
        exit_code: Option<i32>,
        /// True for the `!!` exclude-from-context variant.
        excluded: bool,
        /// True when the run was killed at the execution-timeout deadline
        /// (as opposed to a user cancellation, also `exit_code: None`).
        timed_out: bool,
    },
    /// A compaction round (reason ∈ threshold/session_memory/manual/time).
    Compaction {
        reason: String,
        strategy: String,
        tokens_before: u64,
        tokens_after: u64,
    },
    /// A memory sink operation.
    MemoryUpdated { action: String, memory_path: String },
    /// A nested subagent was spawned.
    SubagentStart {
        agent_name: String,
        subagent_id: String,
    },
    /// A nested subagent finished.
    SubagentStop { subagent_id: String, ok: bool },
    /// Suspicious external content was detected and neutralized before
    /// entering the model context (contract 033): hidden characters or
    /// instruction-shaped patterns found in tool/MCP/file output.
    SuspiciousContent {
        source: String,
        findings: Vec<String>,
    },
    /// The provider's terminal usage report for one request round
    /// (contract 150): prompt-side cache hit/miss plus the completion
    /// (output) count. Emitted at the same point the cache-diagnostics
    /// record is written, so the footer's token flow is provider truth —
    /// never a local estimate.
    TurnUsage {
        prompt_cache_hit_tokens: u64,
        prompt_cache_miss_tokens: u64,
        completion_tokens: u64,
    },
    /// A provider / tool / hook error surfaced into the stream.
    Error { kind: String, message: String },
    /// A lazily collected module-level instruction file entered the
    /// conversation as a tail `<system-reminder>` user message (contract
    /// 172). Recorded at injection so a resumed session can reconstruct the
    /// reminder message byte-for-byte and re-seed the non-evicting dedup set
    /// — without this event the reminder silently vanishes on resume and the
    /// previously-sent prefix bytes change.
    LazyInstructionInjected {
        /// The absolute on-disk path, verbatim as the reminder names it.
        path: String,
        /// The injected reminder body (the full `<system-reminder>` form).
        content: String,
    },
    /// A lazily collected instruction file was skipped (contract 172):
    /// over the 256KiB single-document cap, unreadable, non-regular, or
    /// over the per-turn chain aggregate cap. The diagnostic trail the
    /// contract pins — never fatal, always observable.
    LazyInstructionSkipped {
        /// The skipped file's path (or the chain marker naming the turn).
        path: String,
        /// The skip reason (over-cap / unreadable / non-regular).
        reason: String,
    },
    /// The turn-boundary task-list reminder entered the conversation as a
    /// tail `<system-reminder>` user message (contract 174). Recorded at
    /// injection so a resumed session reconstructs the message
    /// byte-for-byte — without this event the reminder silently vanishes
    /// on resume and the previously-sent prefix bytes change (the same
    /// face [`EventKind::LazyInstructionInjected`] covers for the lazy
    /// channel).
    TodoReminderInjected {
        /// The injected reminder body (the full `<system-reminder>` form).
        content: String,
    },
    /// A turn reached its terminal state (shadow-162 review fix): emitted
    /// once at the very end of every turn the agent loop completes —
    /// successful or failed — as the wire-visible turn boundary. Streaming
    /// consumers (the serve transport, future remote surfaces) key their
    /// end-of-turn judgement on this event instead of guessing from frame
    /// shapes (`text_delta` is not terminal: a narrating turn emits text
    /// before tool phases). `usage` rides along when the provider reported
    /// usage this turn, so consumers that surface token flow need no
    /// separate terminal-frame hunt; `failure` carries the classified
    /// error kind of a failed turn (`timeout` / `provider` /
    /// `interrupted`), `None` for a successful one.
    TurnCompleted {
        /// The provider's usage report when one arrived this turn.
        usage: Option<TurnUsageReport>,
        /// The classified error kind when the turn failed.
        failure: Option<String>,
    },
}

/// The provider's terminal usage counts for one turn (shadow-162 review
/// fix): the payload mirror of [`EventKind::TurnUsage`] carried on
/// [`EventKind::TurnCompleted`] so the terminal event is self-contained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUsageReport {
    /// Prompt tokens served from the provider cache.
    pub prompt_cache_hit_tokens: u64,
    /// Prompt tokens not served from the provider cache.
    pub prompt_cache_miss_tokens: u64,
    /// Completion (output) token count.
    pub completion_tokens: u64,
}

impl EventKind {
    /// The `type` discriminator value (e.g. `"text_delta"`).
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::TurnStarted { .. } => "turn_started",
            Self::TextDelta { .. } => "text_delta",
            Self::ReasoningDelta { .. } => "reasoning_delta",
            Self::ToolCall { .. } => "tool_call",
            Self::ToolResult { .. } => "tool_result",
            Self::PermissionRequest { .. } => "permission_request",
            Self::PermissionDenied { .. } => "permission_denied",
            Self::PermissionGranted { .. } => "permission_granted",
            Self::TurnUsage { .. } => "turn_usage",
            Self::UserPrompt { .. } => "user_prompt",
            Self::Steer { .. } => "steer",
            Self::BashExec { .. } => "bash_exec",
            Self::Compaction { .. } => "compaction",
            Self::MemoryUpdated { .. } => "memory_updated",
            Self::SubagentStart { .. } => "subagent_start",
            Self::SubagentStop { .. } => "subagent_stop",
            Self::SuspiciousContent { .. } => "suspicious_content",
            Self::Error { .. } => "error",
            Self::LazyInstructionInjected { .. } => "lazy_instruction_injected",
            Self::LazyInstructionSkipped { .. } => "lazy_instruction_skipped",
            Self::TodoReminderInjected { .. } => "todo_reminder_injected",
            Self::TurnCompleted { .. } => "turn_completed",
        }
    }

    /// The delta text, when this is a [`EventKind::TextDelta`].
    #[must_use]
    pub fn text_delta_text(&self) -> Option<&str> {
        match self {
            Self::TextDelta { text, .. } => Some(text),
            _ => None,
        }
    }

    /// The tool-call arguments, when this is a [`EventKind::ToolCall`].
    #[must_use]
    pub fn tool_call_arguments(&self) -> Option<&serde_json::Value> {
        match self {
            Self::ToolCall { arguments, .. } => Some(arguments),
            _ => None,
        }
    }

    /// The tool name this event names, when it carries one (`tool_call` /
    /// `tool_result` / the permission faces). Hook dispatch uses this as
    /// the matcher payload (shadow-163; the `tool_result` arm is the
    /// 163 review fix F4); never a string parse of `type_name`.
    #[must_use]
    pub fn tool_name(&self) -> Option<&str> {
        match self {
            Self::ToolCall { tool_name, .. } => Some(tool_name),
            Self::ToolResult { tool_name, .. } => tool_name.as_deref(),
            Self::PermissionRequest { tool, .. }
            | Self::PermissionGranted { tool, .. }
            | Self::PermissionDenied { tool, .. } => Some(tool),
            _ => None,
        }
    }

    /// True when the event belongs in the audit projection (HLD §2.4): tool
    /// calls, permission decisions, user prompts, errors and subagent
    /// lifecycle. This is the single source shared by the audit and rollout
    /// surfaces (contract 049) — the set includes `error` and excludes
    /// `tool_result`, so the two projections cannot drift.
    #[must_use]
    pub fn is_audit_event(&self) -> bool {
        matches!(
            self,
            Self::ToolCall { .. }
                | Self::PermissionRequest { .. }
                | Self::PermissionDenied { .. }
                | Self::UserPrompt { .. }
                | Self::Error { .. }
                | Self::SubagentStart { .. }
                | Self::SubagentStop { .. }
                // The one execution face that runs outside the permission
                // gate and the sandbox must not be an audit blind spot
                // (contract 141, 2026-08-22 revision).
                | Self::BashExec { .. }
                // Module-level instruction content entering the model
                // context through the lazy channel is the same audit face
                // as a user prompt: files below the cwd influencing the
                // model must be traceable (contract 172).
                | Self::LazyInstructionInjected { .. }
                // The turn-boundary task-list reminder rides the same face:
                // harness-generated content the model actually received
                // must be traceable (contract 174).
                | Self::TodoReminderInjected { .. }
        )
    }
}

/// Result content for a [`EventKind::ToolResult`].
///
/// `inline` holds the full text; `spilled` carries a `file://` preview path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolResultRef {
    /// Inline result text (under the single-result budget).
    Inline(String),
    /// `file://` preview path to a spilled result.
    Spilled { path: String },
}

impl ToolResultRef {
    /// True when the result was spilled to disk instead of inlined.
    #[must_use]
    pub fn is_spilled(&self) -> bool {
        matches!(self, Self::Spilled { .. })
    }

    /// Returns the inline text, if any.
    #[must_use]
    pub fn as_inline(&self) -> Option<&str> {
        match self {
            Self::Inline(text) => Some(text),
            Self::Spilled { .. } => None,
        }
    }
}
