//! Hook event vocabulary and command kinds (contract 013).

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A lifecycle event a hook can be attached to (contract 013 v1 core set).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// A session began.
    SessionStart,
    /// A session ended.
    SessionEnd,
    /// A user prompt was submitted.
    UserPromptSubmit,
    /// A user prompt was expanded.
    UserPromptExpansion,
    /// A tool is about to run.
    PreToolUse,
    /// A tool finished successfully.
    PostToolUse,
    /// A tool finished with a failure.
    PostToolUseFailure,
    /// A permission decision is requested.
    PermissionRequest,
    /// A permission decision was denied.
    PermissionDenied,
    /// A compaction is about to run.
    PreCompact,
    /// A compaction finished.
    PostCompact,
    /// A subagent started.
    SubagentStart,
    /// A subagent stopped.
    SubagentStop,
    /// The agent is stopping.
    Stop,
    /// The agent failed to stop.
    StopFailure,
    /// The configuration changed.
    ConfigChange,
    /// Every tool call in a parallel batch resolved, before the next model
    /// request (contract 229, claude-code parity).
    PostToolBatch,
    /// The harness raised an operator-facing notification (contract 229:
    /// the approval-request wait; claude-code parity).
    Notification,
    /// A task was created on the session task list (contract 229).
    TaskCreated,
    /// A task was marked completed on the session task list (contract 229).
    TaskCompleted,
    /// A watched file changed outside the agent (contract 229, backed by
    /// the read-before-write ledger scan).
    FileChanged,
    /// The session working directory changed (contract 230, claude-code
    /// parity: the `/cd` primitive is the single producer; the payload
    /// carries the old and new directory).
    CwdChanged,
    /// A directory joined the session's additional working-directory set
    /// (contract 232: the `/add-dir` apply face is the single producer; the
    /// payload carries the added path and the full current set).
    DirAdded,
}

impl HookEvent {
    /// The snake_case wire name, e.g. `user_prompt_submit`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::SessionEnd => "session_end",
            Self::UserPromptSubmit => "user_prompt_submit",
            Self::UserPromptExpansion => "user_prompt_expansion",
            Self::PreToolUse => "pre_tool_use",
            Self::PostToolUse => "post_tool_use",
            Self::PostToolUseFailure => "post_tool_use_failure",
            Self::PermissionRequest => "permission_request",
            Self::PermissionDenied => "permission_denied",
            Self::PreCompact => "pre_compact",
            Self::PostCompact => "post_compact",
            Self::SubagentStart => "subagent_start",
            Self::SubagentStop => "subagent_stop",
            Self::Stop => "stop",
            Self::StopFailure => "stop_failure",
            Self::ConfigChange => "config_change",
            Self::PostToolBatch => "post_tool_batch",
            Self::Notification => "notification",
            Self::TaskCreated => "task_created",
            Self::TaskCompleted => "task_completed",
            Self::FileChanged => "file_changed",
            Self::CwdChanged => "cwd_changed",
            Self::DirAdded => "dir_added",
        }
    }

    /// All v1 core events in declaration order.
    #[must_use]
    pub fn all() -> [Self; 23] {
        [
            Self::SessionStart,
            Self::SessionEnd,
            Self::UserPromptSubmit,
            Self::UserPromptExpansion,
            Self::PreToolUse,
            Self::PostToolUse,
            Self::PostToolUseFailure,
            Self::PermissionRequest,
            Self::PermissionDenied,
            Self::PreCompact,
            Self::PostCompact,
            Self::SubagentStart,
            Self::SubagentStop,
            Self::Stop,
            Self::StopFailure,
            Self::ConfigChange,
            Self::PostToolBatch,
            Self::Notification,
            Self::TaskCreated,
            Self::TaskCompleted,
            Self::FileChanged,
            Self::CwdChanged,
            Self::DirAdded,
        ]
    }
}

/// The events with a dispatch face in the core loop (contract 184 F2, F2
/// revision): the vocabulary a `hooks.<event>` section can actually fire on.
/// THE single source — the rejection set in shadow-config, the classified
/// error message text, the example-file vocabulary note and both sides'
/// guard tests all derive from this, so any event joining the table
/// extends every face at once (23 events since contract 232; the era-count
/// wording retired — the count drifts, the single-source property does not). Kept in sync with shadow-core's
/// `hook_face_for` by the dispatch-table guard test there. A free function
/// beside [`HookEvent::all`] (same module-level convention as
/// `allowed_decisions`).
#[must_use]
pub fn reachable_events() -> [HookEvent; 21] {
    [
        HookEvent::SessionStart,
        HookEvent::UserPromptSubmit,
        HookEvent::UserPromptExpansion,
        HookEvent::PreToolUse,
        HookEvent::PostToolUse,
        HookEvent::PostToolUseFailure,
        HookEvent::PermissionRequest,
        HookEvent::PermissionDenied,
        HookEvent::PreCompact,
        HookEvent::PostCompact,
        HookEvent::SubagentStart,
        HookEvent::SubagentStop,
        HookEvent::Stop,
        HookEvent::StopFailure,
        HookEvent::PostToolBatch,
        HookEvent::Notification,
        HookEvent::TaskCreated,
        HookEvent::TaskCompleted,
        HookEvent::FileChanged,
        HookEvent::CwdChanged,
        HookEvent::DirAdded,
    ]
}

/// The events produced OUTSIDE the core loop (contract 228): the reload
/// apply face dispatches `config_change` from the CLI assembly after a hot
/// reload applies, through the same [`HookRunner`] the in-loop faces use.
/// The hooks-config rejection set derives from [`reachable_events`] PLUS
/// this list, so a `hooks.config_change` section parses, loads and fires —
/// the two sets stay disjoint: `reachable_events` is the in-loop core
/// dispatch table (21 faces since contract 232), this list never joins it,
/// and shadow-core's dispatch-table guard keeps pinning `config_change` as
/// unreachable from the IN-LOOP anchor. A free function beside
/// [`reachable_events`], same single-source convention.
#[must_use]
pub fn externally_produced_events() -> [HookEvent; 2] {
    [HookEvent::ConfigChange, HookEvent::SessionEnd]
}

impl std::str::FromStr for HookEvent {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::all()
            .into_iter()
            .find(|event| event.as_str() == value)
            .ok_or_else(|| format!("unknown hook event `{value}`"))
    }
}

/// The outcome of one host-provided callable invocation
/// (REQ-SHADOW-043-HOOKS): the SAME byte shape a command hook produces — an
/// exit code plus stdout — so the shared decision parser consumes both
/// without a second interpretation path. Exit code 2 and the stdout JSON
/// decision contract (`{"decision": ...}`) carry the identical meaning they
/// carry for a command hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookCallableOutcome {
    /// The exit-code face of the invocation (2 = blocking intent).
    pub exit_code: i32,
    /// The stdout face (a plain text report, or the JSON announcement).
    pub stdout: String,
}

/// A process-in-process callable the host injects (the Lua hook bridge,
/// REQ-SHADOW-043-LUA). This crate defines only the trait and consumes it
/// through the [`HookCommand::Lua`] variant — the adapter implementing it
/// lives in the extension crate (shadow-lua), so the dependency direction
/// stays clean: the hooks layer never depends on the extension runtime.
pub trait HookCallable: Send + Sync {
    /// Invokes the callable with the same context JSON document a command
    /// hook receives on stdin.
    ///
    /// # Errors
    ///
    /// A failed invocation (a script error, a sandbox failure) returns the
    /// failure message; the runner projects it as a classified hook failure.
    fn call(&self, context_json: &str) -> Result<HookCallableOutcome, String>;
}

/// The five hook command kinds (contract 013; the `lua` kind joins with
/// REQ-SHADOW-043-HOOKS).
pub enum HookCommand {
    /// Run a command (`argv`). The hook context (event / tool name / tool
    /// input / message / command / cwd) is written to the child's stdin as one
    /// JSON document (then the pipe is closed) and mirrored as `SHADOW_*`
    /// environment variables.
    Command(Vec<String>),
    /// Run a prompt-producing command; its stdout is the expanded prompt.
    Prompt(Vec<String>),
    /// Make an HTTP request.
    Http(HttpHook),
    /// Spawn a named subagent with a prompt.
    Agent { name: String, prompt: String },
    /// Invoke a host-injected callable in process (the Lua hook bridge). The
    /// callable receives the same context JSON document on its one argument;
    /// sync mode only (a background dispatch has no completion face for a
    /// VM call — a non-sync Lua hook fails loudly instead).
    Lua(std::sync::Arc<dyn HookCallable>),
}

impl fmt::Debug for HookCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(argv) => f.debug_tuple("Command").field(argv).finish(),
            Self::Prompt(argv) => f.debug_tuple("Prompt").field(argv).finish(),
            Self::Http(request) => f.debug_tuple("Http").field(request).finish(),
            Self::Agent { name, prompt } => f
                .debug_struct("Agent")
                .field("name", name)
                .field("prompt", prompt)
                .finish(),
            // The callable is opaque by design; its identity never prints.
            Self::Lua(_) => f.debug_tuple("Lua").field(&"<dyn hook callable>").finish(),
        }
    }
}

impl Clone for HookCommand {
    fn clone(&self) -> Self {
        match self {
            Self::Command(argv) => Self::Command(argv.clone()),
            Self::Prompt(argv) => Self::Prompt(argv.clone()),
            Self::Http(request) => Self::Http(request.clone()),
            Self::Agent { name, prompt } => Self::Agent {
                name: name.clone(),
                prompt: prompt.clone(),
            },
            Self::Lua(callable) => Self::Lua(std::sync::Arc::clone(callable)),
        }
    }
}

// The `Lua` variant compares as never-equal: an injected callable is opaque,
// so there is no data to compare and an address comparison would be fragile
// (the MigrationStep precedent, contract #3). Every other pair compares by
// its data.
impl PartialEq for HookCommand {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Command(a), Self::Command(b)) | (Self::Prompt(a), Self::Prompt(b)) => a == b,
            (
                Self::Agent {
                    name: name_a,
                    prompt: prompt_a,
                },
                Self::Agent {
                    name: name_b,
                    prompt: prompt_b,
                },
            ) => name_a == name_b && prompt_a == prompt_b,
            (Self::Http(a), Self::Http(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for HookCommand {}

impl HookCommand {
    /// The kind label (`command` / `prompt` / `http` / `agent` / `lua`).
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Command(_) => "command",
            Self::Prompt(_) => "prompt",
            Self::Http(_) => "http",
            Self::Agent { .. } => "agent",
            Self::Lua(_) => "lua",
        }
    }

    /// Builds the `command` form from a shell STRING (contract 163 config
    /// key family): the configured value is one shell command line, run
    /// through the platform shell. The raw `Command(argv)` form is unchanged
    /// — this is the config-facing spelling of it, single-sourced here so
    /// the platform branch lives in exactly one place.
    #[must_use]
    pub fn shell(command_line: &str) -> Self {
        Self::Command(Self::shell_argv(command_line))
    }

    /// Builds the platform-shell ARGV for a shell STRING (contract 163
    /// review fix F10): the single source BOTH executable forms build on —
    /// `Command(shell_argv(line))` and `Prompt(shell_argv(line))` — so the
    /// platform branch cannot drift between the two config forms.
    #[must_use]
    pub fn shell_argv(command_line: &str) -> Vec<String> {
        #[cfg(target_os = "windows")]
        {
            vec!["cmd".to_owned(), "/C".to_owned(), command_line.to_owned()]
        }
        #[cfg(not(target_os = "windows"))]
        {
            vec![
                "/bin/sh".to_owned(),
                "-c".to_owned(),
                command_line.to_owned(),
            ]
        }
    }
}

/// An outbound HTTP hook request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpHook {
    /// Absolute URL.
    pub url: String,
    /// HTTP method, e.g. `GET`.
    pub method: String,
    /// Header pairs.
    pub headers: Vec<(String, String)>,
    /// Optional request body.
    pub body: Option<String>,
}

/// Whether a hook runs inline or in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookMode {
    /// Await the hook result before continuing.
    #[default]
    Sync,
    /// Fire the hook in the background without blocking the flow.
    Async,
    /// Fire in the background and re-invoke the flow when it finishes.
    AsyncRewake,
}

/// What happens when a hook command fails (non-zero exit / spawn error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FailurePolicy {
    /// The operation continues and later hooks still run.
    #[default]
    FailedContinue,
    /// The operation aborts and later hooks do not run.
    FailedAbort,
}

/// What happens when a hook exceeds its per-hook `timeout`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TimeoutPolicy {
    /// The operation proceeds; the timeout is recorded as an error.
    #[default]
    Pass,
    /// The operation is blocked.
    Block,
}

/// Context handed to a hook run.
#[derive(Debug, Clone, Default)]
pub struct HookContext {
    /// The tool about to run / that ran (pre/post tool events).
    pub tool_name: Option<String>,
    /// The tool input JSON (`pre_tool_use`, where a hook may rewrite it).
    /// The post faces replay the input captured at the pre face by call id
    /// (the result kinds carry no arguments) — a `post_tool_use` hook reads
    /// the same input its claude-code counterpart would.
    pub tool_input: Option<serde_json::Value>,
    /// The user prompt or message (user_prompt_* events).
    pub message: Option<String>,
    /// The command being audited (permission events).
    pub command: Option<String>,
    /// Working directory for spawned hook processes.
    pub cwd: PathBuf,
    /// The directory the session moved FROM (contract 230 `cwd_changed`
    /// payload; `None` on every other event).
    pub old_cwd: Option<PathBuf>,
    /// The directory the session moved TO (contract 230 `cwd_changed`
    /// payload; `None` on every other event).
    pub new_cwd: Option<PathBuf>,
    /// The directory that joined the set (contract 232 `dir_added`
    /// payload; `None` on every other event).
    pub added_dir: Option<PathBuf>,
    /// The full additional-directory set after the join (contract 232
    /// `dir_added` payload; empty on every other event).
    pub dirs: Vec<String>,
    /// The session identity (REQ-SHADOW-042-HOOKS): mirrored to the hook
    /// child as `SHADOW_SESSION_ID` — the constant face that lets a hook
    /// tie its work to this session (session-scoped files, log correlation).
    /// `None` on hosts that run without a session id.
    pub session_id: Option<String>,
    /// The session effort level (REQ-SHADOW-042-HOOKS): mirrored as
    /// `SHADOW_EFFORT` only when present (a session without an effort level
    /// exports no key, not an empty one).
    pub effort: Option<String>,
    /// Whether THIS hook dispatch belongs to a subagent face
    /// (REQ-SHADOW-042-HOOKS): `true` mirrors `SHADOW_SUBAGENT=1`; the main
    /// session exports no key at all (presence is the marker).
    pub subagent: bool,
    /// The session env directory root (REQ-SHADOW-042-HOOKS harvest chain):
    /// when set, eligible events export `SHADOW_ENV_FILE` pointing at this
    /// hook's own file under it. `None` = the chain is off (config default).
    pub session_env_dir: Option<std::path::PathBuf>,
}

/// Which decision levers an event offers to its hooks (contract 079
/// single-source decision matrix; 2026-10-02 contract 229 revision adds
/// the feedback lever). Every event×decision rule lives HERE —
/// the runner must not special-case event names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecisionSet {
    /// A `{"decision":"blocked"}` announcement may veto the operation.
    pub can_block: bool,
    /// A `pre_tool_use` hook may rewrite the tool input.
    pub can_rewrite: bool,
    /// A `post_tool_use` hook's blocked announcement carries feedback text
    /// that is attached to the model-visible tool result (contract 229,
    /// claude-code additionalContext parity — the tool already ran, so
    /// this is an attachment, never a veto).
    pub can_feedback: bool,
}

/// The decision semantics for `event`: the single source consumed by both
/// `interpret` and `apply_decision` (contract 079; 2026-10-02 contract 229
/// revision).
///
/// - `pre_tool_use` may block or rewrite.
/// - `stop` / `subagent_stop` may block (contract 229, claude-code parity):
///   a blocked announcement feeds the continuation loop — the turn does not
///   complete, the announced reason re-enters as a continuation instruction,
///   bounded by the consumer's consecutive-block cap. `stop_failure` stays
///   non-vetoable (a failed stop has nothing to continue from).
/// - `post_tool_use` may attach feedback (the blocked announcement's reason
///   rides to the model-visible tool result).
/// - Every other event records announcements but cannot block or rewrite —
///   `config_change` included: its exit-2 veto lever is retired (2026-09-23
///   audit fix).
#[must_use]
pub fn allowed_decisions(event: HookEvent) -> DecisionSet {
    match event {
        HookEvent::PreToolUse => DecisionSet {
            can_block: true,
            can_rewrite: true,
            can_feedback: false,
        },
        HookEvent::Stop | HookEvent::SubagentStop => DecisionSet {
            can_block: true,
            can_rewrite: false,
            can_feedback: false,
        },
        HookEvent::PostToolUse => DecisionSet {
            can_block: false,
            can_rewrite: false,
            can_feedback: true,
        },
        _ => DecisionSet {
            can_block: false,
            can_rewrite: false,
            can_feedback: false,
        },
    }
}
