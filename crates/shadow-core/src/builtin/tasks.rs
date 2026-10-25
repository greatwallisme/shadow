//! Session-scoped task store and the four task tools (contract 174
//! revision, 2026-09-24; the CC 2.1.212 default task system shape).
//!
//! Storage is ONE companion file per session, named from the session id
//! and living beside the session transcripts under `.shadow/sessions/`
//! (see [`TaskStore::path`] for the exact name) — replacing the retired
//! project-global store whose cross-session accumulation was the audited
//! root cause (the 2026-09-24 audit report under `doc/review/`). The file
//! holds a full-replacement snapshot: a monotonic `next_id` watermark
//! (ids are never reused after deletion, the CC highwatermark
//! discipline), `completed_since` (the all-completed dwell anchor for the
//! auto-clear sweep) and the task rows themselves. Writes are atomic
//! (temp + fsync + rename, contract 043); a corrupt file is rebuilt from
//! empty on the write path and read as empty without side effects on the
//! boundary path.
//!
//! All four tools are `main_agent_only`: the subagent face filters them
//! out (contract 026 filter), so exactly one writer exists per session
//! store and no cross-writer lock is needed.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use shadow_protocol::TaskSnapshot;

use crate::toolkit::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// Dwell time a fully-completed list must sit through before the boundary
/// sweep clears the store (contract 174 revision). CC parity: the 5 s
/// `COMPLETION_TIMEOUT` second-confirmation window.
pub const TASK_CLEAR_DWELL: chrono::Duration = chrono::Duration::seconds(5);

/// Retention window for expired session companion stores (contract 174
/// revision; CC `cleanupPeriodDays` default of 30). Swept at session
/// assembly; session transcripts are never candidates.
pub const TASK_RETENTION: chrono::Duration = chrono::Duration::days(30);

/// The `TaskCreate` wire name (contract 174 revision) — the single source
/// for every face that keys on the tool: the prompt's capability gate
/// (`prompt::TASK_PLANNING_TOOLS`), the registry lookup, and the tests that
/// pin the tool table. A rename must fail to compile here rather than
/// silently stop matching at a string literal.
pub const TASK_CREATE_TOOL_NAME: &str = "TaskCreate";

/// The `TaskUpdate` wire name (contract 174 revision). See
/// [`TASK_CREATE_TOOL_NAME`].
pub const TASK_UPDATE_TOOL_NAME: &str = "TaskUpdate";

/// Session task-list lifecycle states (contract 174 revision). Not
/// enforced toward a single `in_progress` — the CC soft discipline (the
/// tool prompt nudges one-at-a-time, the store accepts parallel progress).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Not started; every `TaskCreate` produces one.
    #[default]
    Pending,
    /// Actively being worked.
    InProgress,
    /// Done. Not terminal — a later update may move it back (the store has
    /// no revival guard; the 5 s auto-clear is what keeps finished lists
    /// from lingering).
    Completed,
}

impl TaskStatus {
    /// The wire/verbatim word — the render source for `TaskList` output,
    /// reminder rows and event snapshots. The LITERALS live on
    /// [`shadow_protocol::TaskSnapshot`]'s status constants (the single
    /// word source, shared with the TUI's matching); this mapping is the
    /// enum view of the same words.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => shadow_protocol::TaskSnapshot::STATUS_PENDING,
            Self::InProgress => shadow_protocol::TaskSnapshot::STATUS_IN_PROGRESS,
            Self::Completed => shadow_protocol::TaskSnapshot::STATUS_COMPLETED,
        }
    }

    /// Parses the wire word; unknown words are a classified argument error
    /// (`deleted` is the removal spelling and is handled by the caller
    /// before this parse — it is not a state).
    fn parse(word: &str) -> Result<Self, String> {
        match word {
            shadow_protocol::TaskSnapshot::STATUS_PENDING => Ok(Self::Pending),
            shadow_protocol::TaskSnapshot::STATUS_IN_PROGRESS => Ok(Self::InProgress),
            shadow_protocol::TaskSnapshot::STATUS_COMPLETED => Ok(Self::Completed),
            other => Err(format!(
                "unknown status `{other}` (expected pending / in_progress / completed; \
                 `deleted` is the removal spelling, not a state)"
            )),
        }
    }
}

/// One task row as persisted in the session store (contract 174 revision).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEntry {
    /// Stable id, monotonic across the session, never reused.
    pub id: String,
    /// Brief imperative title.
    pub subject: String,
    /// What needs to be done (full body; `TaskGet` is the only face that
    /// renders it).
    #[serde(default)]
    pub description: String,
    /// Lifecycle state.
    pub status: TaskStatus,
    /// Present-continuous form shown while the task is in progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}

impl TaskEntry {
    /// Builds the display snapshot carried by the task-snapshot event —
    /// deliberately without `description` (contract 174 revision: the
    /// event must not become a second copy of task bodies in session
    /// lines).
    #[must_use]
    pub fn snapshot(&self) -> TaskSnapshot {
        TaskSnapshot {
            id: self.id.clone(),
            subject: self.subject.clone(),
            status: self.status.as_str().to_owned(),
            active_form: self.active_form.clone(),
        }
    }
}

/// The full-replacement store file shape (contract 174 revision).
///
/// `Default` is hand-written (not derived): the derived `u64` zero for
/// `next_id` would start id allocation at `"0"`, breaking the "ids start at
/// 1, monotonic" rule every other construction path follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStoreFile {
    /// Next id to allocate; never decreases (deletion does not free ids).
    #[serde(default = "default_next_id")]
    pub next_id: u64,
    /// When the list last became all-completed (the dwell anchor for the
    /// auto-clear sweep). `None` while any task is open or the list is
    /// empty.
    #[serde(default)]
    pub completed_since: Option<DateTime<Utc>>,
    /// The task rows, id-ascending by construction.
    #[serde(default)]
    pub tasks: Vec<TaskEntry>,
}

fn default_next_id() -> u64 {
    1
}

impl Default for TaskStoreFile {
    fn default() -> Self {
        Self::empty()
    }
}

impl TaskStoreFile {
    fn empty() -> Self {
        Self {
            next_id: default_next_id(),
            completed_since: None,
            tasks: Vec::new(),
        }
    }

    /// Recomputes the dwell anchor after a mutation: open tasks clear it,
    /// a list that JUST became all-completed stamps the moment, and an
    /// already-stamped list keeps its original anchor (the dwell clock
    /// must not restart on every later touch).
    fn refresh_completed_since(&mut self, now: DateTime<Utc>) {
        if self.tasks.is_empty() || self.tasks.iter().any(|t| t.status != TaskStatus::Completed) {
            self.completed_since = None;
        } else if self.completed_since.is_none() {
            self.completed_since = Some(now);
        }
    }
}

/// Errors surfaced by the store — classified into [`ToolError`] at the
/// tool boundary, kept separate so harness-side callers (the reminder
/// boundary, the sweep) can read without the tool vocabulary.
#[derive(Debug, thiserror::Error)]
pub enum TaskStoreError {
    /// The file exists but is not a valid store.
    #[error("task store is corrupt: {0}")]
    Corrupt(String),
    /// The file could not be read or written.
    #[error("task store io failed: {0}")]
    Io(String),
    /// The session id is not a valid store path component (the rollout
    /// transcript charset rule, shared source).
    #[error("invalid session id `{0}`: expected [A-Za-z0-9_-]")]
    InvalidSessionId(String),
}

/// The session-scoped task store: stateless file operations over the
/// per-session companion file (contract 174 revision). Every mutation is
/// a full-list read-modify-write; the single `main_agent_only` writer
/// makes that race-free without a lock file.
#[derive(Debug, Default, Clone, Copy)]
pub struct TaskStore;

impl TaskStore {
    /// Whether the id may become a store path component (the shared rollout
    /// charset rule). Write faces (the tool `require_session` gate,
    /// `carry_over`, the sweep drivers) refuse an invalid id outright; the
    /// harness reminder read face treats it as no store (zero read, zero
    /// injection); the tool read faces (`TaskList`/`TaskGet`) reject it as
    /// a classified argument error. No face reads through a crafted path.
    #[must_use]
    pub fn valid_session_id(session_id: &str) -> bool {
        shadow_rollout::store::validate_session_id(session_id).is_ok()
    }

    /// The store file path for one session: the sessions directory beside
    /// the transcripts, session-id stem, store suffix (contract 174
    /// revision shape). Both the root and the file name are rollout's
    /// single sources — this side never re-derives the layout (2026-10-09
    /// review F4: the suffix is [`shadow_rollout::todo_file_name`], shared
    /// with the gc reaper's dry-run/wet accounting).
    #[must_use]
    pub fn path(cwd: &Path, session_id: &str) -> PathBuf {
        shadow_rollout::sessions_dir_under(cwd).join(shadow_rollout::todo_file_name(session_id))
    }

    /// Pure read: interprets the file without ever writing. A corrupt file
    /// is an error here — the WRITE path is what rebuilds, and a harness
    /// boundary must not mutate anything it did not permission-gate
    /// (contract 174 reminder-boundary rule).
    pub fn load(path: &Path) -> Result<TaskStoreFile, TaskStoreError> {
        if !path.exists() {
            return Ok(TaskStoreFile::empty());
        }
        let text = std::fs::read_to_string(path).map_err(|e| TaskStoreError::Io(e.to_string()))?;
        serde_json::from_str(&text).map_err(|e| TaskStoreError::Corrupt(e.to_string()))
    }

    /// Read for a write operation: a corrupt file degrades to an empty
    /// store so the mutation rebuilds valid data instead of being locked
    /// out forever (contract 043 write-side semantics).
    pub fn load_for_write(path: &Path) -> Result<TaskStoreFile, TaskStoreError> {
        match Self::load(path) {
            Ok(file) => Ok(file),
            Err(TaskStoreError::Corrupt(_)) => Ok(TaskStoreFile::empty()),
            Err(e) => Err(e),
        }
    }

    /// Persists the full store atomically: temp file + fsync + rename, so
    /// a crash leaves either the old complete content or the new complete
    /// content — never a truncated file (contract 043). A failed arm
    /// removes the temp file: a leftover `.tmp` beside the transcripts is
    /// exactly the debris the sibling atomic writers (rollout store and
    /// history) clean up, and this face must not be the one that litters
    /// the shared sessions directory.
    pub fn store(path: &Path, file: &TaskStoreFile) -> Result<(), TaskStoreError> {
        if let Some(parent) = path.parent() {
            // The shared sessions root is created through rollout's 0700
            // face (contract 046) — a companion store never seeds the
            // directory with default permissions.
            shadow_rollout::ensure_sessions_dir(parent)
                .map_err(|e| TaskStoreError::Io(e.to_string()))?;
        }
        let serialized =
            serde_json::to_string_pretty(file).map_err(|e| TaskStoreError::Io(e.to_string()))?;
        // The shared atomic-write face (temp sibling + fsync + rename +
        // failure cleanup, contract 043): the single source every durable
        // small-file writer routes through.
        shadow_rollout::atomic::write_file(path, serialized.as_bytes())
            .map_err(|e| TaskStoreError::Io(e.to_string()))
    }

    /// Allocates the next id and bumps the watermark.
    fn allocate(file: &mut TaskStoreFile) -> String {
        let id = file.next_id;
        file.next_id += 1;
        id.to_string()
    }

    /// Auto-clear sweep (contract 174 revision): when the whole list has
    /// been completed for at least [`TASK_CLEAR_DWELL`], the rows clear
    /// (the watermark survives — ids are never reused). Returns whether a
    /// clear happened PLUS the post-sweep store contents, so a driver can
    /// publish its snapshot from the returned state instead of re-reading
    /// the disk. Driven at the contract's three sites: after task
    /// mutations, at turn end, and at session close.
    pub fn sweep(path: &Path, now: DateTime<Utc>) -> Result<(bool, TaskStoreFile), TaskStoreError> {
        let mut file = Self::load_for_write(path)?;
        let dwell_elapsed = file
            .completed_since
            .is_some_and(|since| now - since >= TASK_CLEAR_DWELL);
        if !dwell_elapsed {
            return Ok((false, file));
        }
        file.tasks.clear();
        file.completed_since = None;
        Self::store(path, &file)?;
        Ok((true, file))
    }

    /// Carries the task store across a session fork that CONTINUES work
    /// (`/compact`, pivot compaction, `/rewind`, `/resume` — all four
    /// re-point the live session id; contract 174 revision migration
    /// discipline). `/clear` deliberately does NOT call this: a cleared
    /// screen starts with an empty list. The source file stays behind for
    /// the 30-day retention sweep. Returns `true` when a list moved.
    pub fn carry_over(cwd: &Path, from: &str, to: &str) -> Result<bool, TaskStoreError> {
        // Both ids become path components under the sessions root: an id
        // outside the shared charset is never a store this session owns, so
        // the move refuses instead of writing through a crafted path (the
        // contract-046 rule applied to the 174 companion face).
        for id in [from, to] {
            shadow_rollout::store::validate_session_id(id).map_err(|e| match e {
                shadow_rollout::SessionError::SessionIdInvalid { session_id } => {
                    TaskStoreError::InvalidSessionId(session_id)
                }
                other => TaskStoreError::Io(other.to_string()),
            })?;
        }
        let source = Self::path(cwd, from);
        if !source.exists() || from == to {
            return Ok(false);
        }
        let file = Self::load(&source)?;
        if file.tasks.is_empty() {
            return Ok(false);
        }
        Self::store(&Self::path(cwd, to), &file).map(|()| true)
    }

    /// Retention sweep (contract 174 revision): deletes expired session
    /// companion store files older than `max_age`. Touches ONLY the
    /// companion files — session transcripts and facts are never
    /// candidates. `skip_session` exempts one session's own store (the
    /// long-lived serve janitor skips the live session's own companion —
    /// a month of task-idle must not age the store out from under the
    /// session that owns it); the startup assembly face sweeps all with
    /// `None`. Returns the number of files removed.
    pub fn retention_sweep(
        cwd: &Path,
        max_age: chrono::Duration,
        now: DateTime<Utc>,
        skip_session: Option<&str>,
    ) -> Result<usize, TaskStoreError> {
        let dir = shadow_rollout::sessions_dir_under(cwd);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Ok(0);
        };
        let mut removed = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(stem) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|name| name.strip_suffix(".todo.json"))
            else {
                continue;
            };
            if Some(stem) == skip_session {
                continue;
            }
            let expired = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|modified| {
                    let modified: DateTime<Utc> = modified.into();
                    (now - modified >= max_age).then_some(())
                })
                .is_some();
            if expired && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

/// The `TaskCreate` argument shape (contract 174 revision; CC
/// decoded/3518 — one task per call, always pending).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskCreateArgs {
    subject: String,
    description: String,
    #[serde(default)]
    active_form: Option<String>,
}

/// The `TaskUpdate` argument shape (CC decoded/3520): partial by id, with
/// `deleted` as the removal spelling.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskUpdateArgs {
    task_id: String,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    active_form: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

/// The `TaskGet` id argument.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskIdArgs {
    task_id: String,
}

/// Reads the session id from the tool context. `None` means the caller
/// never wired a session identity — the tools answer with a classified
/// error and touch nothing (contract 174 revision wiring rule). The read
/// goes through the context's single snapshot face (poison semantics live
/// there, not here).
fn require_session(ctx: &ToolContext, tool: &str) -> Result<PathBuf, ToolError> {
    let session_id = ctx
        .session_id_snapshot()
        .ok_or_else(|| ToolError::Execution {
            tool: tool.to_owned(),
            message: "no session identity: task tools run against a session-scoped store"
                .to_owned(),
        })?;
    // The id becomes a path component under the sessions root, so it passes
    // the SAME charset the rollout transcript face enforces — a crafted id
    // (path separators, `..`) can neither escape the 0700 root nor dodge the
    // retention scan (contract 046 rule, contract 174 store face).
    shadow_rollout::store::validate_session_id(&session_id).map_err(|e| ToolError::Execution {
        tool: tool.to_owned(),
        message: e.to_string(),
    })?;
    // Contract 230 review fix: the store root is the SESSION anchor, not a
    // live cwd read — a `/cd` move cannot fork the task list into two trees.
    Ok(TaskStore::path(ctx.task_root(), &session_id))
}

fn args_of<T: for<'de> Deserialize<'de>>(
    tool: &str,
    args: &serde_json::Value,
) -> Result<T, ToolError> {
    serde_json::from_value(args.clone()).map_err(|e| ToolError::InvalidArguments {
        tool: tool.to_owned(),
        detail: e.to_string(),
    })
}

/// Lifts a store error into the tool error vocabulary, naming the caller.
fn store_error(tool: &str, error: &TaskStoreError) -> ToolError {
    ToolError::Execution {
        tool: tool.to_owned(),
        message: error.to_string(),
    }
}

/// Renders one task row from its display fields: `#<id> [<status>]
/// <subject>` (contract 174 revision; completed rows stay listed). The
/// single line-format source — the `TaskList` tool and the tail reminder
/// both delegate here, so the shapes cannot drift (the reminder side must
/// never grow its own copy of the format).
#[must_use]
pub fn render_task_fields(id: &str, status: &str, subject: &str) -> String {
    format!("#{id} [{status}] {subject}")
}

/// Renders the `TaskList` row for one entry (delegates to
/// [`render_task_fields`]).
#[must_use]
pub fn render_task_row(entry: &TaskEntry) -> String {
    render_task_fields(&entry.id, entry.status.as_str(), &entry.subject)
}

/// Renders the full `TaskGet` body for one task.
#[must_use]
fn render_task_details(entry: &TaskEntry) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "id: {}", entry.id);
    let _ = writeln!(out, "subject: {}", entry.subject);
    let _ = writeln!(out, "description: {}", entry.description);
    let _ = writeln!(out, "status: {}", entry.status.as_str());
    if let Some(active) = &entry.active_form {
        let _ = writeln!(out, "active_form: {active}");
    }
    out.trim_end().to_owned()
}

/// Builds the full-snapshot payload for the current store (contract 174
/// revision: every successful mutation publishes the whole list). The
/// harness reminder boundary and the snapshot emitter share this read so
/// neither can drift from the file.
#[must_use]
pub fn task_snapshots(file: &TaskStoreFile) -> Vec<TaskSnapshot> {
    file.tasks.iter().map(TaskEntry::snapshot).collect()
}

/// The `TaskCreate` tool (contract 174 revision; CC decoded/3518): one
/// task per call, always created pending, returns the allocated id.
#[derive(Debug, Default, Clone, Copy)]
pub struct TaskCreateTool;

/// The `TaskUpdate` tool: partial field update by id, `deleted` removes.
#[derive(Debug, Default, Clone, Copy)]
pub struct TaskUpdateTool;

/// The `TaskGet` tool: full task details by id.
#[derive(Debug, Default, Clone, Copy)]
pub struct TaskGetTool;

/// The `TaskList` tool: the whole list as `#id [status] subject` rows.
#[derive(Debug, Default, Clone, Copy)]
pub struct TaskListTool;

/// The shared definition plumbing for the four task tools: all four are
/// main-agent-only (the subagent face filters them out), mutations are
/// serial, reads are concurrency-safe.
fn task_tool_definition(
    name: &str,
    prompt: &str,
    schema: serde_json::Value,
    read_only: bool,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        description: prompt.to_owned(),
        input_schema: schema,
        is_concurrency_safe: read_only,
        interrupt_behavior: crate::toolkit::InterruptBehavior::Cancel,
        external_output: false,
        outer_timeout_arg: None,
        parks_on_operator: false,
        self_bounded: false,
        // Exactly one writer per session store: the subagent face filters
        // on this attribute (contract 026 filter; contract 174 revision
        // isolation decision).
        main_agent_only: true,
    }
}

const TASK_CREATE_PROMPT: &str = "Use this tool to create a structured task list for your current coding session. It helps you track progress, organize complex tasks, and demonstrates thoroughness to the user.
It also helps the user understand the progress of the task and overall progress of their requests.

## When to Use This Tool

Use this tool proactively in these scenarios:

- Complex multi-step tasks - When a task requires 3 or more distinct steps or actions
- Non-trivial and complex tasks - Tasks that require careful planning or multiple operations
- Plan mode - When using plan mode, create a task list to track the work
- User explicitly requests a task list - When the user directly asks you to track the work
- User provides multiple tasks - When users provide a list of things to be done (numbered or comma-separated)
- After receiving new instructions - Immediately capture user requirements as tasks
- When you start working on a task - Mark it as in_progress BEFORE beginning work
- After completing a task - Mark it as completed and add any new follow-up tasks discovered during implementation

## When NOT to Use This Tool

Skip using this tool when:
- There is only a single, straightforward task
- The task is trivial and tracking it provides no organizational benefit
- The task can be completed in less than 3 trivial steps
- The task is purely conversational or informational

NOTE that you should not use this tool if there is only one trivial task to do. In this case you are better off just doing the task directly.

## Task Fields

- **subject**: A brief, actionable title in imperative form (e.g., \"Fix authentication bug in login flow\")
- **description**: What needs to be done
- **active_form** (optional): Present continuous form shown while the task is in progress (e.g., \"Fixing authentication bug\"). If omitted, the subject is shown instead.

All tasks are created with status `pending`.

## Tips

- Create tasks with clear, specific subjects that describe the outcome
- Check TaskList first to avoid creating duplicate tasks
";

const TASK_UPDATE_PROMPT: &str = "Update an existing task in the session task list by id.

## When to Use This Tool

- When you start working on a task: set its status to `in_progress` BEFORE beginning work
- When a task is done: set its status to `completed` and the next task you start to `in_progress`
- When plans change: revise the subject / description, or remove a task with status `deleted`
- Prefer one task `in_progress` at a time; work tasks in id order when several are available

## Fields

- **task_id** (required): the id of the task to update
- **subject** / **description**: replacement text
- **active_form**: present-continuous form shown while the task is in progress
- **status**: `pending`, `in_progress`, `completed`, or `deleted` (removes the task)
";

const TASK_GET_PROMPT: &str = "Retrieve one task by id from the session task list, with its full description and status. Use it when you need the complete requirements before starting a task; use TaskList for the summary view.";

const TASK_LIST_PROMPT: &str = "List every task in the session task list as `#<id> [<status>] <subject>` rows in id order (completed tasks included). Use it to check overall progress, find the next open task, or confirm the list is empty before finishing.";

impl Tool for TaskCreateTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            task_tool_definition(
                "TaskCreate",
                TASK_CREATE_PROMPT,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "subject": { "type": "string", "description": "A brief title for the task" },
                        "description": { "type": "string", "description": "What needs to be done" },
                        "active_form": { "type": "string", "description": "Present continuous form shown while the task is in progress (e.g., \"Running tests\")" }
                    },
                    "required": ["subject", "description"],
                    "additionalProperties": false
                }),
                false,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            const TOOL: &str = "TaskCreate";
            let parsed: TaskCreateArgs = args_of(TOOL, &args)?;
            let path = require_session(ctx, TOOL)?;
            let mut file = TaskStore::load_for_write(&path).map_err(|e| store_error(TOOL, &e))?;
            let id = TaskStore::allocate(&mut file);
            file.tasks.push(TaskEntry {
                id: id.clone(),
                subject: parsed.subject.clone(),
                description: parsed.description,
                status: TaskStatus::Pending,
                active_form: parsed.active_form,
            });
            file.refresh_completed_since(Utc::now());
            TaskStore::store(&path, &file).map_err(|e| store_error(TOOL, &e))?;
            Ok(ToolOutput::ok(format!(
                "Task #{id} created successfully: {}",
                parsed.subject
            )))
        })
    }
}

impl Tool for TaskUpdateTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            task_tool_definition(
                "TaskUpdate",
                TASK_UPDATE_PROMPT,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "task_id": { "type": "string", "description": "The id of the task to update" },
                        "subject": { "type": "string", "description": "New subject for the task" },
                        "description": { "type": "string", "description": "New description for the task" },
                        "active_form": { "type": "string", "description": "Present continuous form shown while the task is in progress (e.g., \"Running tests\")" },
                        "status": { "type": "string", "enum": ["pending", "in_progress", "completed", "deleted"], "description": "New status for the task" }
                    },
                    "required": ["task_id"],
                    "additionalProperties": false
                }),
                false,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            const TOOL: &str = "TaskUpdate";
            let mut parsed: TaskUpdateArgs = args_of(TOOL, &args)?;
            let path = require_session(ctx, TOOL)?;
            // The status word parses ONCE, before any read/write (a typo is
            // a pure argument error with zero store side effects); `deleted`
            // is the removal spelling, resolved here into the None arm.
            let new_status = parsed
                .status
                .as_deref()
                .filter(|word| *word != "deleted")
                .map(TaskStatus::parse)
                .transpose()
                .map_err(|detail| ToolError::InvalidArguments {
                    tool: TOOL.to_owned(),
                    detail,
                })?;
            let mut file = TaskStore::load_for_write(&path).map_err(|e| store_error(TOOL, &e))?;
            let Some(position) = file.tasks.iter().position(|t| t.id == parsed.task_id) else {
                // Zero writes on an unknown id: the store stays byte-stable
                // (contract 174 revision tools rule).
                return Err(ToolError::InvalidArguments {
                    tool: TOOL.to_owned(),
                    detail: format!("no task with id `{}`", parsed.task_id),
                });
            };
            if new_status.is_none() && parsed.status.is_some() {
                file.tasks.remove(position);
                file.refresh_completed_since(Utc::now());
                TaskStore::store(&path, &file).map_err(|e| store_error(TOOL, &e))?;
                // A delete consumes the row — same-call field updates would
                // be silently lost, so the reply names what was dropped and
                // the model can re-issue them against a fresh task.
                let ignored: Vec<&str> = [
                    parsed.subject.is_some().then_some("subject"),
                    parsed.description.is_some().then_some("description"),
                    parsed.active_form.is_some().then_some("active_form"),
                ]
                .into_iter()
                .flatten()
                .collect();
                let note = if ignored.is_empty() {
                    String::new()
                } else {
                    format!(" (ignored fields: {})", ignored.join(", "))
                };
                return Ok(ToolOutput::ok(format!(
                    "Task #{} deleted{note}",
                    parsed.task_id
                )));
            }
            // An explicit JSON null clears `active_form`; an absent key
            // leaves it untouched. Serde collapses both to `None`, so the
            // distinction is read from the raw arguments (contract 174
            // revision: present-continuous copy is clearable).
            let clear_active_form = args
                .get("active_form")
                .is_some_and(serde_json::Value::is_null);
            let mut changed: Vec<&'static str> = Vec::new();
            {
                let entry = &mut file.tasks[position];
                // Every arm compares against the stored value first (contract
                // 174 revision): a re-submission of identical values is a
                // no-op — no store rewrite, no mtime refresh. The mtime is
                // the retention-sweep freshness signal, so a model that
                // habitually re-sends the same fields must not keep a dead
                // session's store forever young.
                if let Some(subject) = parsed.subject.take()
                    && entry.subject != subject
                {
                    entry.subject = subject;
                    changed.push("subject");
                }
                if let Some(description) = parsed.description.take()
                    && entry.description != description
                {
                    entry.description = description;
                    changed.push("description");
                }
                if clear_active_form && entry.active_form.is_some() {
                    entry.active_form = None;
                    changed.push("active_form");
                } else if let Some(active_form) = parsed.active_form.take()
                    && entry.active_form.as_deref() != Some(active_form.as_str())
                {
                    entry.active_form = Some(active_form);
                    changed.push("active_form");
                }
                if let Some(status) = new_status
                    && entry.status != status
                {
                    entry.status = status;
                    changed.push("status");
                }
            }
            if changed.is_empty() {
                // A no-op update must not rewrite the store: the file mtime
                // is the retention-sweep freshness signal, and a call that
                // changed nothing carries no information worth a disk hop.
                return Ok(ToolOutput::ok(format!(
                    "Task #{} unchanged",
                    parsed.task_id
                )));
            }
            file.refresh_completed_since(Utc::now());
            TaskStore::store(&path, &file).map_err(|e| store_error(TOOL, &e))?;
            let completed_nudge = if file.tasks[position].status == TaskStatus::Completed {
                "\n\nTask completed. Call TaskList now to find your next available task."
            } else {
                ""
            };
            Ok(ToolOutput::ok(format!(
                "Updated task #{} {}{completed_nudge}",
                parsed.task_id,
                changed.join(", ")
            )))
        })
    }
}

impl Tool for TaskGetTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            task_tool_definition(
                "TaskGet",
                TASK_GET_PROMPT,
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "task_id": { "type": "string", "description": "The id of the task to retrieve" }
                    },
                    "required": ["task_id"],
                    "additionalProperties": false
                }),
                true,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            const TOOL: &str = "TaskGet";
            let parsed: TaskIdArgs = args_of(TOOL, &args)?;
            let path = require_session(ctx, TOOL)?;
            let file = TaskStore::load(&path).map_err(|e| store_error(TOOL, &e))?;
            let found = file
                .tasks
                .iter()
                .find(|t| t.id == parsed.task_id)
                .ok_or_else(|| ToolError::InvalidArguments {
                    tool: TOOL.to_owned(),
                    detail: format!("no task with id `{}`", parsed.task_id),
                })?;
            Ok(ToolOutput::ok(render_task_details(found)))
        })
    }
}

impl Tool for TaskListTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| {
            task_tool_definition(
                "TaskList",
                TASK_LIST_PROMPT,
                serde_json::json!({
                    "type": "object",
                    "properties": {},
                    "required": [],
                    "additionalProperties": false
                }),
                true,
            )
        })
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        _args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            const TOOL: &str = "TaskList";
            let path = require_session(ctx, TOOL)?;
            let file = TaskStore::load(&path).map_err(|e| store_error(TOOL, &e))?;
            if file.tasks.is_empty() {
                return Ok(ToolOutput::ok("No tasks found".to_owned()));
            }
            let mut rows: Vec<&TaskEntry> = file.tasks.iter().collect();
            rows.sort_by_key(|t| t.id.parse::<u64>().unwrap_or(u64::MAX));
            let rendered = rows
                .iter()
                .map(|entry| render_task_row(entry))
                .collect::<Vec<_>>()
                .join("\n");
            Ok(ToolOutput::ok(rendered))
        })
    }
}

#[cfg(test)]
mod tests;
