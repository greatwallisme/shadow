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

/// Byte cap on one child-process output collection (contracts 122/127): past
/// it the stream is truncated with [`TRUNCATION_MARKER`] while the drain keeps
/// running to EOF, so truncation never turns a successful run into a failure.
/// The single source for every collection face — core's combined face
/// (stdout + stderr share one budget) and the hooks / lua per-stream faces
/// re-export or import it; no face declares its own twin.
pub const CHILD_OUTPUT_CAP_BYTES: usize = 64 * 1024;

/// Post-cap grace window (contracts 127/128 批2修订 — third-party review
/// SS-N1): once a collection cap latches, the drain gets `min(grace,
/// run_timeout)` to reach its natural end before being deadline-aborted.
/// An immortal producer (`yes`) is bounded to this window instead of
/// hanging the whole tool deadline. The single source for every collection
/// face (core's local face re-exports it; the ssh face imports it) — no
/// face declares its own twin.
pub const POST_CAP_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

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
    /// The subagent this event originated from (contract 187). `None` for
    /// parent-produced events and for every pre-v11 session line — additive,
    /// so older records deserialize with no key on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<EventOrigin>,
}

/// Field-level attribution for a subagent-produced event (contract 187):
/// the single carrier that makes every child event attributable without
/// positional inference (the drain-era `turn_id` overwrite is gone — the
/// child keeps its `subagent_id` as `turn_id` AND carries this record).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventOrigin {
    /// The spawned subagent's id (same value the child's events carry as
    /// `turn_id`).
    pub subagent_id: String,
    /// The agent definition name the child spawned from.
    pub agent_name: String,
    /// Nesting depth of the child: the parent loop spawns at depth 1. The
    /// 2026-09-25 default ceiling is 1 (grandchildren default-unreachable,
    /// contract 187 depth guard revision) — the field stays on the wire for
    /// the config-raised machinery.
    pub depth: u32,
    /// The spawning `task` tool call's correlation id (wire v20): the exact
    /// key a presentation layer binds the child's lifecycle rows to. A
    /// parallel fan-out dispatches several `task` calls whose cards are all
    /// pending at once, so positional inference (oldest-pending-first) is
    /// structurally wrong — every spawn stamps its parent call id and the
    /// binding is exact. `None` on v19-era lines (serde default): readers
    /// fall back to the legacy FIFO binding for those records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_call_id: Option<String>,
}

/// Face-invariant record identity for the parent loop's live-forward dedup
/// (contract 187, 2026-09-25 review revision AG-2b/AG-7): a 64-bit FNV-1a
/// fingerprint over the attribution id, emit timestamp and full kind payload.
/// All three delivery faces — the mid-turn streaming relay, the per-turn
/// harvest re-offer and the end-of-task drain — carry byte-identical values
/// for these fields for the same record. The `seq` must NOT ride the key:
/// the relay sees the child loop's per-turn numbering while the harvest
/// renumbers into the spawn's series, so a seq key would break the
/// relay/re-offer match (the reason the former key rode `ts`; a bare ts is
/// not unique — two distinct records whose ts, kind and payload all match
/// are indistinguishable by construction and are treated as one re-offer;
/// that is an accepted margin, not a proven impossibility (production
/// stamps come from one `SystemClock` in emit order, so a genuine
/// same-tick identical-payload pair is rare; an out-of-range timestamp
/// collapses to the 0 sentinel via `unwrap_or_default`, which only
/// matters past year 2262). Cost note: the key re-serializes the kind on
/// every delivery face — 2-3 recomputations per record per turn, bounded
/// by the payload the record already carries; caching the key on the wire
/// `Event` would poison the protocol schema and is deliberately not
/// done). `None` for parent-produced events: they never enter the dedup
/// ledger.
#[must_use]
pub fn subagent_record_key(event: &Event) -> Option<u64> {
    let origin = event.origin.as_ref()?;
    let kind = serde_json::to_vec(&event.kind).ok()?;
    let mut material = Vec::with_capacity(origin.subagent_id.len() + kind.len() + 16);
    material.extend_from_slice(origin.subagent_id.as_bytes());
    material.extend_from_slice(
        &event
            .ts
            .timestamp_nanos_opt()
            .unwrap_or_default()
            .to_le_bytes(),
    );
    material.extend_from_slice(&kind);
    Some(crate::hashing::fnv1a(&material))
}

/// The `DebugTrace` category vocabulary (contract 191): the single source
/// every reporting surface references — provider adapters (request /
/// response / warm-up), the backoff retry helper, the config-reload diff and
/// the TurnUsage bridge. Plain string constants rather than an enum: the wire
/// carries the category as a field and a new surface joins by adding one
/// constant, not by touching every consumer match. Consumers import THESE,
/// never a literal (the `test_debug_categories_single_source` structural
/// guard scans the consumer crates for that).
pub const DEBUG_CATEGORY_PROVIDER_REQUEST: &str = "provider_request";
/// The response-arrival surface: one trace per terminal usage chunk.
pub const DEBUG_CATEGORY_PROVIDER_RESPONSE: &str = "provider_response";
/// The retry-decision surface: one trace per backoff decision.
pub const DEBUG_CATEGORY_RETRY_BACKOFF: &str = "retry_backoff";
/// The config hot-reload surface: one trace per applied key-level diff.
pub const DEBUG_CATEGORY_CONFIG_RELOAD: &str = "config_reload";
/// The per-turn cache-usage surface: the debug redundancy forward of the
/// persisted [`EventKind::TurnUsage`] (dim timeline row under `--debug`).
pub const DEBUG_CATEGORY_CACHE_USAGE: &str = "cache_usage";
/// The provider warm-up outcome surface (review 2026-09-25 PR-2/PR-10): one
/// trace per anthropic warm-up attempt, success or failure — a failed
/// pre-write is a diagnosable degradation (the turn pays an all-miss cache
/// round), never a silent one.
pub const DEBUG_CATEGORY_PROVIDER_WARMUP: &str = "provider_warmup";

/// The resource-alert surface (2026-10-21): one trace per diagnostics alert
/// fire, the `--debug` face of an alert that no longer persists into the
/// session JSONL.
pub const DEBUG_CATEGORY_RESOURCE_ALERT: &str = "resource_alert";

/// Every DebugTrace category, declaration order (contract 191): the
/// declaration-order face the crate's own guard test enumerates HERE, never a
/// local literal list. No runtime consumer matches on this array today (the
/// debug face filters by category value); a new category joins it in lockstep
/// with the `DEBUG_CATEGORY_*` constant.
pub const DEBUG_CATEGORIES: [&str; 7] = [
    DEBUG_CATEGORY_PROVIDER_REQUEST,
    DEBUG_CATEGORY_PROVIDER_RESPONSE,
    DEBUG_CATEGORY_RETRY_BACKOFF,
    DEBUG_CATEGORY_CONFIG_RELOAD,
    DEBUG_CATEGORY_CACHE_USAGE,
    DEBUG_CATEGORY_PROVIDER_WARMUP,
    DEBUG_CATEGORY_RESOURCE_ALERT,
];

/// The `ResourceAlert` alert-kind vocabulary (REQ-SHADOW-047): the single
/// source the diagnostics detector and every consumer face reference. Plain
/// string constants rather than an enum, for the same reason as the debug
/// categories: the wire carries the kind as a field and a new alert joins by
/// adding one constant, not by touching every consumer match.
pub const RESOURCE_ALERT_SPIN_SUSPECTED: &str = "spin_suspected";
/// Sustained RSS growth past the configured slope budget.
pub const RESOURCE_ALERT_MEMORY_GROWTH: &str = "memory_growth";
/// Event-loop wake lag past the configured budget.
pub const RESOURCE_ALERT_LOOP_LAG: &str = "loop_lag";
/// Process CPU averaged over the sustained window past the threshold, events
/// flowing or not (2026-10-21: a busy-but-progressing turn burning a core for
/// minutes is not a spin, and was invisible).
pub const RESOURCE_ALERT_CPU_SUSTAINED: &str = "cpu_sustained";

/// Every ResourceAlert kind, declaration order (REQ-SHADOW-047): a new kind
/// joins in lockstep with its `RESOURCE_ALERT_*` constant.
pub const RESOURCE_ALERT_KINDS: [&str; 4] = [
    RESOURCE_ALERT_SPIN_SUSPECTED,
    RESOURCE_ALERT_MEMORY_GROWTH,
    RESOURCE_ALERT_LOOP_LAG,
    RESOURCE_ALERT_CPU_SUSTAINED,
];

/// The `SessionTitleSet` source written by the `/rename` command
/// (contract 192): a user title wins over any `auto` title in the same
/// session, at any append position.
pub const TITLE_SOURCE_USER: &str = "user";
/// The `SessionTitleSet` source written by the post-first-turn automatic
/// generator (contract 192): written at most once per session and never
/// over an existing user title.
pub const TITLE_SOURCE_AUTO: &str = "auto";

/// Every `SessionTitleSet` source, declaration order (contract 192): the
/// list face and the generators enumerate the vocabulary HERE.
pub const TITLE_SOURCES: [&str; 2] = [TITLE_SOURCE_USER, TITLE_SOURCE_AUTO];

/// The `SessionClosed` reason for an orderly interactive quit
/// (contract 192).
pub const CLOSE_REASON_QUIT: &str = "quit";
/// The `SessionClosed` reason for the terminal-hangup cleanup path
/// (contract 192): the process is still alive long enough to append the
/// line, so a hangup is a clean close, not a crash.
pub const CLOSE_REASON_HANGUP: &str = "hangup";

/// The `FileCheckpoint` source for the per-turn snapshot (contract 193):
/// appended immediately before each turn's `UserPrompt` line, capturing the
/// tracked file state the turn starts from.
pub const FILE_CHECKPOINT_SOURCE_TURN: &str = "turn";

/// The `FileCheckpoint` source for the pre-restore safety snapshot
/// (contract 193): appended before any file restore runs, so a rewind is
/// itself reversible (the codex-rewind floor rule). These entries surface
/// in the rewind picker annotated as restore-prior-state records.
pub const FILE_CHECKPOINT_SOURCE_RESTORE: &str = "restore";

/// The single-source constructor vocabulary for the `FileCheckpoint.source`
/// wire field (contract 193 review): snapshot builders take this enum, so a
/// host face cannot mint a source string the rewind projection would
/// misread. The wire keeps the two string values — this is a
/// constructor-side type, not a wire change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileCheckpointSource {
    /// The per-turn snapshot appended before each turn's `UserPrompt` line.
    Turn,
    /// The pre-restore safety snapshot appended before any file restore.
    Restore,
}

impl FileCheckpointSource {
    /// The wire value this source serializes to.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Turn => FILE_CHECKPOINT_SOURCE_TURN,
            Self::Restore => FILE_CHECKPOINT_SOURCE_RESTORE,
        }
    }
}

/// One tracked path's state at a checkpoint (contract 193). `path` is
/// stored cwd-relative with forward slashes; a path outside the workspace
/// keeps its absolute form. `hash` is the SHA-256 blob key of the file's
/// content at this point — `None` marks the path ABSENT at this point
/// (the deletion-safety marker: a rewind may only delete a file whose
/// later snapshots witnessed it exist). `mode` carries the captured
/// permission bits when the path existed (`None` for an absent marker);
/// unix captures the full permission word, windows the read-only bit
/// projected into the same field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileCheckpointEntry {
    /// The tracked path (cwd-relative, forward slashes).
    pub path: String,
    /// The content blob key, or `None` when the path did not exist here.
    pub hash: Option<String>,
    /// The captured permission bits, or `None` for an absent marker.
    pub mode: Option<u32>,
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
    /// One complete chain-of-thought block, given whole in one event
    /// (contract 155): the persisted projection of a contiguous
    /// `ReasoningDelta` run. Produced only by
    /// [`consolidate_deltas`](crate::consolidate_deltas) at the
    /// persistence boundary and read back on replay; the live stream keeps
    /// emitting the delta form. Rendering and reconstruction must treat
    /// one `ReasoningText` as equivalent to its delta run.
    ReasoningText { text: String },
    /// One complete assistant text block for a branch, given whole in one
    /// event (contract 155): the persisted projection of a contiguous
    /// same-index `TextDelta` run. Same single-source provenance and
    /// dual-form equivalence as [`EventKind::ReasoningText`].
    AssistantText { index: u32, text: String },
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
        /// Wall-clock execution time of the call in milliseconds
        /// (contract 219), measured by the orchestrator around the tool's
        /// own run — queue wait excluded. Absent (and never serialized)
        /// when no execution happened: hook denials, unknown tools, and
        /// interrupt backfills.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
        /// A harness-generated notice about the call (REQ-SHADOW-036, wire
        /// v29): the structured consumption face of the bash cwd-reset
        /// notice for the TUI result card and the WebUI timeline. Purely
        /// additive serde-default — absent on v28-era lines, never
        /// serialized when `None` (the duration_ms discipline).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notice: Option<ToolResultNotice>,
    },
    /// A call actually began executing (contract 219): emitted by the
    /// orchestrator at the moment the call starts running — after its
    /// parallel-segment permit is granted, or immediately before a serial
    /// (barrier) call runs. A call that never ran (hook denial, unknown
    /// tool) never gets one, so consumers can tell a queued call from a
    /// running one. The paired [`EventKind::ToolResult`]'s `duration_ms`
    /// measures from this point, queue wait excluded.
    ToolCallStarted { call_id: String, tool_name: String },
    /// A call actually STOPPED executing (contract 236): the end boundary
    /// symmetric to [`EventKind::ToolCallStarted`]. Emitted the moment the
    /// orchestrator's per-call execution wrap returns — which for a batch is
    /// usually LONG before that call's [`EventKind::ToolResult`], because
    /// results are emitted only after the whole batch resolves.
    ///
    /// Two consumers need the distinction: the timeline, whose running cards
    /// must stop counting at the real end instead of at the batch's end, and
    /// the wedged-turn warning, which must not keep escalating a call that
    /// already finished while a later sibling runs.
    ///
    /// Carries the authoritative `duration_ms` — the same value the paired
    /// result will carry, both read the one measurement taken inside the
    /// execution wrap — so a consumer holding this record needs no result to
    /// render an exact elapsed. `ok` is the execution verdict. The result
    /// BODY stays on the result: the aggregate-budget pass can still rewrite
    /// it after this point, so this record deliberately carries no reference.
    ToolCallFinished {
        call_id: String,
        tool_name: String,
        ok: bool,
        duration_ms: u64,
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
    /// A skill activation was RECORDED (contract 234, superseding contract
    /// 217's enforcement boundary): the model read a discovered skill's
    /// `SKILL.md` path (normalized byte equality), or the operator submitted
    /// the skill's slash form. **Observation only** — no tool call is
    /// admitted, refused or reordered on it, and any number of skills may be
    /// active at once (the old single-slot whitelist is gone, so there is
    /// nothing to merge). `source` is `read` (model-initiated) or `slash`
    /// (operator-initiated, the only entry a `disable-model-invocation`
    /// skill has). Session-memory state: the record never survives a resume.
    SkillActivated {
        /// The activated skill's frontmatter name.
        skill: String,
        /// How the activation happened: `read` or `slash`.
        source: String,
        /// The skill's DECLARED `allowed-tools`, verbatim frontmatter
        /// order, carried for display and audit. **Declarative since
        /// contract 234**: nothing gates on it, and an empty list simply
        /// means no declaration.
        allowed_tools: Vec<String>,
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
    /// `images` is the additive carrier of an uploaded image submission
    /// (contract 181): it holds the verbatim `(media_type, base64)` pairs so
    /// a resumed session can replay the parts-face user message the provider
    /// already saw. Absent (and never serialized) for plain-text prompts, so
    /// every pre-181 line is byte-identical.
    UserPrompt {
        text: String,
        /// The operator-facing display text: what the operator actually
        /// typed or submitted, before any harness-side expansion (skill
        /// body, `<ide-context>` injection, MCP prompt expansion). When
        /// present, the TUI renders this instead of the model-facing
        /// `text`. Absent for plain prompts (where display == model text).
        /// Old session files without it deserialize empty.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        display_text: String,
        /// The one-line dim digest of the IDE selection this submission
        /// carried, rendered under the operator's own words
        /// (REQ-SHADOW-049-PILL): `⧉ main.rs 第 10-21 行 · 12 行`.
        ///
        /// A separate field rather than a suffix on `display_text`:
        /// `display_text` is the operator's verbatim line and rides prompt
        /// history, so appending a digest there would hand the operator
        /// their own words plus a machine annotation on Up recall. Empty
        /// for submissions that carried no IDE context (additive serde
        /// default, so pre-v35 session files deserialize empty and render
        /// exactly as before — no digest row).
        #[serde(default, skip_serializing_if = "String::is_empty")]
        ide_summary: String,
        /// Uploaded image payloads (contract 181). Old session files
        /// without it deserialize empty; the empty form never serializes.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<UserImagePart>,
    },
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
    ///
    /// `summary` carries the rebuilt conversation's summary text (contract
    /// 027 revision, 2026-09-01): a full round persists its LLM-generated
    /// summary here so a resumed session rebuilds the compacted context
    /// instead of replaying every pre-compaction event — without it the
    /// summary lived only in memory and compaction silently evaporated on
    /// restart. `None` for rounds that produce no new summary text
    /// (micro-compaction, session-memory reuse of an on-disk summary).
    Compaction {
        reason: String,
        strategy: String,
        tokens_before: u64,
        tokens_after: u64,
        /// The round's summary body when one was generated (`session v7`).
        summary: Option<String>,
        /// The partial-compact direction (contract 199, `session v16`):
        /// `"from"` compacts after the pivot message, `"up_to"` compacts
        /// before it. `None` on every full round and pre-v16 line — a
        /// missing field reads as the full mode through
        /// [`EventKind::compaction_mode`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<String>,
        /// The pivot message's rollout seq (contract 199, `session v16`):
        /// `from` keeps seq ≤ pivot, `up_to` keeps seq > pivot. `None` on
        /// full rounds and pre-v16 lines.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pivot_seq: Option<u64>,
        /// What a micro round actually cleared (`session v36`). Absent on
        /// every pre-v36 line and on every round that drops nothing (all
        /// rebuild rounds), which is why the field is skip-serializing.
        ///
        /// It exists because a micro round persists `summary: None`: the
        /// only trace of a whole-context rewrite used to be the collapsed
        /// `tokens_after`, so no surface could report 「the context was
        /// rewritten」 without guessing from that number.
        ///
        /// Deliberately NOT folded into `summary`: the TUI treats any
        /// summary-bearing compaction as a timeline fold
        /// (`clear_timeline_for_compaction`), so an overview riding that
        /// field would silently wipe the transcript on every idle round.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cleared: Option<CompactionCleared>,
    },
    /// A memory sink operation.
    MemoryUpdated { action: String, memory_path: String },
    /// A nested subagent was spawned.
    SubagentStart {
        agent_name: String,
        subagent_id: String,
        /// Nesting depth of the spawn (contract 187, review fix F8): the
        /// parent loop spawns at depth 1, a child's spawn records 2 — the
        /// same value the spawn's `origin.depth` carries, surfaced here so
        /// JSONL/audit readers see the depth without positional inference.
        /// `0` marks the hook-runtime's synthetic spawn shape (an `agent`
        /// hook's subagent runs outside any attributed origin). Serialized
        /// on every v11 line; deserialized with a default on older files
        /// only in the additive-field sense (the kind itself is v11).
        #[serde(default)]
        depth: u32,
        /// The spawn's composed-prefix fingerprint (contract 187, review
        /// fix F8): the per-agent-name FNV-1a over the child's prefix
        /// material, surfaced so an operator can compare two spawns'
        /// cache faces from the JSONL alone. `0` marks "unknown" (the
        /// hook-runtime synthetic form; a real runtime never hashes to 0
        /// for a non-empty material).
        #[serde(default)]
        fingerprint: u64,
    },
    /// A nested subagent finished.
    SubagentStop { subagent_id: String, ok: bool },
    /// The provider's terminal usage report for one request round
    /// (contract 150): prompt-side cache hit/miss plus the completion
    /// (output) count. Emitted at the same point the cache-diagnostics
    /// record is written, so the footer's token flow is provider truth —
    /// never a local estimate. The three additive diagnostic fields
    /// (contract 190) mirror the in-memory diagnostics record so a resume
    /// can rebuild the cache window exactly instead of from zero.
    TurnUsage {
        prompt_cache_hit_tokens: u64,
        prompt_cache_miss_tokens: u64,
        completion_tokens: u64,
        /// Whether this was the session's first request (excluded from the
        /// steady window). Additive (contract 190): a v12 line without the
        /// key deserializes `false`.
        #[serde(default)]
        is_first: bool,
        /// Whether this was the first request after a compaction (excluded
        /// from the steady window). Additive (contract 190): a v12 line
        /// without the key deserializes `false`.
        #[serde(default)]
        is_post_compact: bool,
        /// The prefix fingerprint this turn's request was built from, for
        /// resume-side window rebuild and break attribution (contract 190).
        /// Additive: a v12 line without the key deserializes the zero
        /// fingerprint — resume gates the rebuild on the session's ORIGINAL
        /// (pre-migration) header version, so a defaulted row from a
        /// pre-v13 file never enters the rebuilt window.
        #[serde(default)]
        prefix: TurnPrefixFingerprint,
    },
    /// A provider / tool / hook error surfaced into the stream.
    Error { kind: String, message: String },
    /// A transient stream-phase failure triggered the turn loop's bounded
    /// re-dispatch (contract 216): the stalled stream's partial face is
    /// closed and the SAME request is re-sent (identical bytes, warm cache
    /// prefix) after backoff. `attempt` counts the re-dispatches consumed
    /// this turn, 1-based; `max_retries` is the turn's total re-dispatch
    /// budget so render faces can show the codex-style "n/max" form.
    /// Emitted BEFORE the backoff sleep and the regenerated stream's first
    /// delta so render faces open a fresh block instead of appending into
    /// the stalled attempt's partial text.
    StreamRetried { attempt: u32, max_retries: u32 },
    /// The endpoint rejected one of the optional params shadow injects into
    /// the request body (HTTP 400 naming the parameter), the adapter
    /// recorded the (endpoint, model) capability and stripped the param,
    /// and the same request was re-sent without it. Recorded once per
    /// discovery: later requests reuse the learned capability silently, so
    /// this line marks the exact moment the wire shape stabilized without
    /// the param. `param` is one of shadow's own optional cache params;
    /// `model` is the request's model name.
    ProviderAdapted { param: String, model: String },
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
    /// A session task-list mutation landed (contract 174 revision,
    /// 2026-09-24; wire v25 additive vocabulary). Emitted after every
    /// successful `TaskCreate` / `TaskUpdate` with the FULL task snapshot,
    /// so display surfaces fold state rather than diffing tool outputs.
    /// Projection-only: the snapshot never enters the model context (the
    /// tool result text already carries the state to the model), the event
    /// is not audit-projected, and a resumed session rebuilds the task
    /// panel by replaying this event from the session stream.
    TodoUpdated {
        /// The full task snapshot after the mutation, id-ascending.
        tasks: Vec<TaskSnapshot>,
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
    /// A dream (memory consolidation) pass started (contract 180). The TUI
    /// keys its yellow `dreaming...` status display on this event and the
    /// matching [`EventKind::DreamFinished`] — the display is event-driven
    /// (core does not inject UI), covering both the manual `/dream` arm
    /// (`trigger = "manual"`) and the session-exit arm (`trigger = "exit"`).
    DreamStarted {
        /// Which entry point started the pass: `manual` or `exit`.
        trigger: String,
    },
    /// A dream pass reached its terminal state (contract 180). Clears the
    /// status display; `ok` reports settle success and `summary` carries the
    /// reflection agent's consolidation report (what was merged, updated, or
    /// pruned — empty when the pass failed or was skipped as busy).
    DreamFinished {
        /// Whether the pass completed through settle successfully.
        ok: bool,
        /// The reflection agent's consolidation summary (may be empty).
        summary: String,
    },
    /// Relevant memory topic files entered the conversation this turn
    /// (contract 160 revision, 2026-09-02): the per-turn prefetch selected
    /// up to five topic files and their full bodies were injected as a tail
    /// `<system-reminder>` user message. Recorded at injection so a resumed
    /// session reconstructs the message byte-for-byte and the dedup set
    /// re-seeds — the same face [`EventKind::TodoReminderInjected`] covers
    /// for the reminder channel (audit-visible: harness-injected content the
    /// model actually received must be traceable).
    MemoryRecallInjected {
        /// The injected topic file stems, in injection order.
        topics: Vec<String>,
        /// The injected reminder body (the full `<system-reminder>` form).
        content: String,
    },
    /// The memory subsystem's content-area banner (contract 180
    /// 2026-09-23 revision; the CC `memory_saved` system message face,
    /// decoded 5236.js `renderMemorySaved`): the extraction fork or the
    /// dream reflection wrote topic files and the operator's timeline
    /// renders the one-line banner ("saved N memories" / "improved N
    /// memories"). Display face only — the model-facing stale notice is
    /// [`EventKind::MemoryStaleReminder`], and the dream lifecycle rides
    /// [`EventKind::DreamStarted`] / [`EventKind::DreamFinished`].
    MemorySaved {
        /// The banner verb: `saved` (turn-end extraction) or `improved`
        /// (dream consolidation) — the CC verb pair.
        verb: String,
        /// The written topic file stems.
        topics: Vec<String>,
    },
    /// A background dream rewrote memory topic files and the notice entered
    /// the conversation as a tail-appended `<system-reminder>` user message
    /// (contract 180 2026-09-23 revision; the CC `memory_update` attachment's
    /// model face, decoded 4524.js:2760): the already-injected copies in the
    /// live context are stale relative to disk — read them again if current
    /// contents matter. Tail-append growth preserves the cache-prefix law at
    /// every assembly point (the 204 discipline); recorded at injection so a
    /// resumed session reconstructs the message byte-for-byte — the same
    /// face [`EventKind::MemoryRecallInjected`] covers (audit-visible:
    /// harness-injected content the model actually received).
    MemoryStaleReminder {
        /// The rewritten topic file stems.
        topics: Vec<String>,
        /// The injected reminder body (the full `<system-reminder>` form).
        content: String,
    },
    /// Freshly pushed LSP diagnostics entered the conversation as a
    /// tail-appended `<new-diagnostics>` user message (contract 204, D2 定夺
    /// 默认开; 2026-09-17 修订: drained before EVERY provider request
    /// assembly — CC parity, the turn-start arm subsumes the old
    /// turn-boundary one): after a file edit synced through the manager,
    /// the language server's publishDiagnostics pushed new findings and the
    /// drained block (per-file 10 / per-round 30 caps, delivered-set dedup)
    /// was appended to the conversation tail before the next request —
    /// the cache-prefix law forbids mid-sequence insertion, and tail-append
    /// growth preserves it at every assembly point.
    /// Recorded at injection so a resumed session reconstructs the message
    /// byte-for-byte — the same face [`EventKind::TodoReminderInjected`]
    /// covers for the reminder channel (audit-visible: harness-injected
    /// content the model actually received must be traceable).
    LspDiagnosticsInjected {
        /// The contributing server names (comma-joined when several servers
        /// pushed this round).
        server: String,
        /// The injected block body (the full `<new-diagnostics>` form).
        content: String,
        /// The user-facing one-line summary for the TUI notice (contract
        /// 204 revision, wire v18): severity counts of the delivered
        /// entries — severity-less entries under the generic
        /// `diagnostic(s)` label — plus the caps-drop count, e.g.
        /// `2 errors, 1 warning, 4 dropped by the caps`. Empty on v17-era
        /// events (serde default) — the TUI falls back to the folded
        /// single-line notice.
        #[serde(default)]
        summary: String,
        /// The first preview lines of the injected block from the block's
        /// own entry formatting, single-lined (interior newlines flattened
        /// to spaces) for the notice's detail face (contract 204 revision,
        /// wire v18). Empty on v17-era events (serde default).
        #[serde(default)]
        preview: Vec<String>,
    },
    /// A tracked file was externally changed between the model's read and
    /// the current turn (contract 225): the request-assembly freshness
    /// scan found the disk past the read-state ledger's observation and
    /// injected the CC-parity notice — with the line-numbered change
    /// snippet when the entry retained full text — as one tail user
    /// message. Recorded at injection so a resumed session reconstructs
    /// the message byte-for-byte — the same face
    /// [`EventKind::LspDiagnosticsInjected`] covers for the diagnostics
    /// channel (audit-visible: harness-injected content the model actually
    /// received must be traceable).
    FileChangeNotice {
        /// The changed file's path as tracked by the freshness ledger.
        path: String,
        /// The full injected notice body (the CC text plus the change
        /// snippet; over-cap hash-only entries carry the re-read
        /// direction instead of a snippet).
        content: String,
    },
    /// One Lua sandbox run's host-facing report (contract 227): the run's
    /// wall-clock and per-thread CPU durations, the VM's memory usage at
    /// completion, the classified error (when the run failed) and the
    /// byte-capped `shadow.terminal.write` text. Pure telemetry the model
    /// never receives — recorded so the operator / audit face sees what a
    /// script tool actually cost.
    LuaRunReport {
        /// The script tool's registered name.
        tool: String,
        /// The orchestrator call id (`None` off the tool channel).
        call_id: Option<String>,
        /// Whether the run produced a usable result.
        ok: bool,
        /// Wall-clock duration in milliseconds.
        wall_ms: u64,
        /// Per-thread CPU time in milliseconds (`None` when the platform
        /// clock is unavailable).
        cpu_ms: Option<u64>,
        /// The VM's memory usage at completion (bytes).
        memory_bytes: u64,
        /// Classified error kind (`limit` / `script`) when the run failed.
        error_kind: Option<String>,
        /// The error message when the run failed.
        error: Option<String>,
        /// Byte-capped `shadow.terminal.write` text from the run.
        terminal_output: Option<String>,
    },
    /// A lifecycle hook failed at runtime (contract 184 F4): spawn failure,
    /// non-zero exit, signal death, timeout, agent-spawn failure, or an
    /// HTTP-transport failure. The hook channel's failures were previously
    /// only visible on the in-memory diagnostics trail (no production
    /// consumer) — this event makes every failure observable on the TUI
    /// timeline, the session JSONL, and the audit projection alike, without
    /// altering the operation's outcome (the failure policy still decides
    /// whether the guarded operation proceeds).
    HookFailed {
        /// The operator-facing hook label (`hooks.<event>` for a
        /// config-assembled hook, the event name otherwise).
        hook: String,
        /// The lifecycle event the hook was attached to.
        event: String,
        /// The classified failure reason (exit code, timeout, transport…).
        reason: String,
    },
    /// A prompt-form `user_prompt_submit` hook's stdout entered the
    /// conversation as hook-provided additional context (contract 184 F6
    /// revision: injection, not replacement — the claude-code parity shape).
    /// The submitted prompt text stays the conversation's single source of
    /// truth; this event records the context the model ACTUALLY received on
    /// top of it, so the live turn, the session JSONL and the resume replay
    /// all carry the same conversation face (the 172/174/160 audit line:
    /// harness-injected content the model received must be persisted and
    /// traceable).
    HookContextInjected {
        /// The operator-facing hook label(s) that produced the context. One
        /// injector names itself; when several injectors on one event each
        /// contribute a body, their labels are comma-joined in registration
        /// order — the same order and count as the segments in `content`.
        hook: String,
        /// The lifecycle event the hook was attached to (`user_prompt_submit`).
        event: String,
        /// The full `<system-reminder>`-wrapped body injected after the
        /// submitted prompt.
        content: String,
    },
    /// A background `asyncrewake` hook completed (REQ-SHADOW-041): the
    /// completion fact is always observable — session JSONL, TUI activity
    /// line, audit projection and the transport passthrough alike — while
    /// only a BLOCKING completion (exit code 2 or a `decision=blocked`
    /// announcement, the single-source predicate in shadow-hooks) asks the
    /// host to wake the agent. `output` carries the byte-capped redacted
    /// stdout+stderr tail produced before the event was minted.
    HookRewake {
        /// The operator-facing hook label (`hooks.<event>` for a
        /// config-assembled hook, the event name otherwise).
        hook: String,
        /// The lifecycle event the hook was attached to.
        event: String,
        /// The classified completion (`"ok"`, `"failed: …"`,
        /// `"timeout after …"` — the v1 rewake-record outcome shape).
        outcome: String,
        /// Whether this completion woke the agent (the blocking arm).
        blocking: bool,
        /// Byte-capped redacted stdout+stderr tail; `None` = no output.
        output: Option<String>,
    },
    /// A subagent's terminal usage rollup (contract 187): the four token
    /// counts summed over the child's request rounds plus the turn count and
    /// wall-clock duration. Emitted once, right before the child's
    /// `subagent_stop` — the summary-persistence face of contract 187's
    /// summary-only disk policy (per-delta child progress is live-bus-only,
    /// never a JSONL line).
    SubagentUsage {
        /// Prompt tokens the child's rounds served from the provider cache.
        prompt_cache_hit_tokens: u64,
        /// Prompt tokens the child's rounds did not serve from cache.
        prompt_cache_miss_tokens: u64,
        /// Completion (output) tokens the child produced.
        completion_tokens: u64,
        /// Completed request rounds the child consumed.
        rounds: u32,
        /// Wall-clock duration of the whole delegation, milliseconds.
        duration_ms: u64,
    },
    /// A subagent's prompt-prefix fingerprint drifted within one session
    /// (contract 187): the same agent name previously spawned with a
    /// different composed prefix hash — the child's first round will miss
    /// the provider cache where earlier same-name spawns hit. Warning-only:
    /// recorded on every consumer face, never blocking the spawn.
    SubagentCacheGuard {
        /// The agent definition name that drifted.
        agent_name: String,
        /// The fingerprint of the previous same-name spawn this session.
        previous: u64,
        /// The fingerprint this spawn composed.
        current: u64,
    },
    /// The cache-diagnostics window detected a cache break (contract 190):
    /// one turn's hit rate fell far enough below the session's steady-state
    /// baseline that the harness attributes a cause. Emitted right after the
    /// turn's usage record and hit-rate snapshot; a sustained break alerts
    /// again every turn, not just once. The wire carries only the
    /// attribution label text (rendered by the diagnostics single source in
    /// core) — never a mirrored enum, so the two faces cannot drift. Not an
    /// audit event: cache performance diagnostics sit outside the audit
    /// projection, the same category as [`EventKind::TurnUsage`].
    CacheBreakAlert {
        /// The steady-state baseline hit rate the window held before the
        /// break, in the `[0.0, 1.0]` fraction domain the footer renders.
        from_hit_rate: f64,
        /// This turn's hit rate after the drop.
        to_hit_rate: f64,
        /// The absolute prompt-token drop between baseline and this turn.
        drop_tokens: u64,
        /// The attribution label (`system-prompt changed`, `latch flipped`,
        /// …) — the rendered text of the diagnostics cause, single-sourced
        /// in core.
        cause: String,
    },
    /// A live-only debug trace row (contract 191): emitted only under the
    /// `--debug` CLI flag, carrying one redacted diagnostic summary from
    /// the provider / backoff / config-reload / cache-usage surfaces (the
    /// category is one of the `DEBUG_CATEGORY_*` constants — never a
    /// literal). Strictly live-only: `persists_mid_turn` is false for ANY
    /// origin, so the session JSONL can never contain the kind and the
    /// wire schema is unchanged — no version step, no downgrade
    /// discipline. Not an audit event (the audit whitelist simply
    /// excludes it).
    DebugTrace {
        /// The reporting surface (see `DEBUG_CATEGORIES`).
        category: String,
        /// The redacted, human-readable summary line.
        message: String,
    },
    /// A session title was set (contract 192): either by the user
    /// (`source: "user"`, the `/rename` command — wins over any later or
    /// earlier automatic title) or by the post-first-turn automatic
    /// generator (`source: "auto"`, written at most once per session and
    /// never over an existing user title). Appended as an ordinary event
    /// line — the title is a fact about the session, so the list face reads
    /// the LAST one in append order; the header line is never rewritten.
    SessionTitleSet {
        /// The display title (3-7 words by convention for the `auto`
        /// source; free-form for the `user` source).
        title: String,
        /// Who set it: `"user"` or `"auto"` (the `TITLE_SOURCE_*`
        /// constants — never a literal at the use sites).
        source: String,
    },
    /// The session closed cleanly (contract 192): appended by the host on
    /// every orderly exit path (quit, double-Ctrl-C, hangup cleanup). Its
    /// ABSENCE in the newest session file is the crash signal the startup
    /// face reports — a SIGKILL / power loss cannot write the line, which
    /// is exactly the property the unclean-exit detection relies on.
    SessionClosed {
        /// Why the session closed (`"quit"` / `"hangup"` — the
        /// `CLOSE_REASON_*` constants).
        reason: String,
    },
    /// A file checkpoint (contract 193): one snapshot of every tracked
    /// path's state (`path`, content blob key or absent marker, mode).
    /// Emitted once per turn immediately before the turn's `UserPrompt`
    /// line (`source: "turn"`, the rewind target the picker lists) and once
    /// before any file restore (`source: "restore"`, the reversibility
    /// floor). The blob payloads live content-addressed under the shadow
    /// home; the event carries only the mapping. Not an audit event —
    /// bookkeeping about file state, the same category as `turn_usage`.
    FileCheckpoint {
        /// Why the snapshot ran (`"turn"` / `"restore"` — the
        /// `FILE_CHECKPOINT_SOURCE_*` constants).
        source: String,
        /// The tracked paths at this point; may be empty (a pure
        /// conversation restore point).
        files: Vec<FileCheckpointEntry>,
    },
    /// The session's additional working-directory set changed (contract
    /// 232): one FULL-set snapshot appended by the assembly face (when the
    /// `--add-dir` flag or the `[workspace] additional_directories` key
    /// seeds a non-empty set) and by every successful `/add-dir` apply.
    /// Session state, the same category as `session_title_set`: readers
    /// take the LAST line in append order as the single truth, so a resume
    /// restores the set and a fork inherits it through its parent prefix.
    /// Not an audit event — configuration bookkeeping, not an execution
    /// fact.
    WorkspaceDirsChanged {
        /// The full additional-directory set at this point (canonicalized
        /// absolute paths, first-seen order preserved). The emit faces
        /// never write an empty snapshot: the assembly face only writes
        /// when a seed exists, and the apply face fires after an append.
        dirs: Vec<String>,
    },
    /// A runtime resource alert (REQ-SHADOW-047): the diagnostics detector
    /// fired — a suspected single-core CPU spin with a stagnant event
    /// stream, sustained RSS growth, or event-loop wake lag. Carries only
    /// numeric readings, the alert label (the `RESOURCE_ALERT_*` constants —
    /// never a literal at the use sites) and an optional hot-thread name, so
    /// the session time line gains the incident without any sensitive
    /// payload. Not an audit event: harness self-observation, the same
    /// category as [`EventKind::CacheBreakAlert`].
    ResourceAlert {
        /// The alert kind (`spin_suspected` / `memory_growth` /
        /// `loop_lag` — the `RESOURCE_ALERT_*` constants).
        alert: String,
        /// Single-core CPU reading at fire time in milli-percent
        /// (100_000 = one fully busy core); present on spin/lag alerts.
        cpu_milli_pct: Option<u32>,
        /// Resident set size at fire time; present on memory alerts.
        rss_bytes: Option<u64>,
        /// How long the condition held before the alert fired.
        duration_ms: u64,
        /// The hottest thread's name on a spin alert (the per-thread
        /// attribution the incident bundle elaborates).
        hot_thread: Option<String>,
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

/// One display row of the session task-list snapshot (contract 174
/// revision, 2026-09-24; wire v25): the fields a task panel renders. The
/// full `description` deliberately stays off the wire here — only the
/// `TaskGet` tool result carries it to the model, so the snapshot must not
/// become a second, unredacted copy of task bodies in every session line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSnapshot {
    /// The task's stable id (monotonic, never reused within the list).
    pub id: String,
    /// The brief imperative subject.
    pub subject: String,
    /// The lifecycle state verbatim (`pending` / `in_progress` /
    /// `completed`).
    pub status: String,
    /// The present-continuous form shown while the task is in progress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
}

impl TaskSnapshot {
    /// The wire status words — the SINGLE literal source (contract 174
    /// revision, 2026-09-25 cleanup: core's `as_str` and the TUI's status
    /// matching both read these; neither side spells its own copy, so a
    /// word change cannot silently degrade one display face).
    pub const STATUS_PENDING: &'static str = "pending";
    /// See [`Self::STATUS_PENDING`].
    pub const STATUS_IN_PROGRESS: &'static str = "in_progress";
    /// See [`Self::STATUS_PENDING`].
    pub const STATUS_COMPLETED: &'static str = "completed";

    /// True when the row is completed.
    #[must_use]
    pub fn is_completed(&self) -> bool {
        self.status == Self::STATUS_COMPLETED
    }

    /// True when the row is in progress.
    #[must_use]
    pub fn is_in_progress(&self) -> bool {
        self.status == Self::STATUS_IN_PROGRESS
    }

    /// True when the row is pending.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.status == Self::STATUS_PENDING
    }
}

/// What a micro-compaction round actually cleared (`session v36`).
///
/// A micro round rewrites the conversation in place instead of rebuilding it
/// from a summary, so it persists `summary: None` — and before this record
/// the only trace of that rewrite was the collapsed `tokens_after`. This
/// struct is the honest description of what happened: how many messages were
/// rewritten, how many of them were tool payloads, and how many tokens the
/// round released.
///
/// The counts are the round's OWN observation of the store it rewrote; they
/// are never recomputed on resume (the pre-round store is gone by then).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompactionCleared {
    /// Messages whose content this round replaced.
    pub messages: usize,
    /// How many of `messages` carried `role: "tool"`.
    pub tool_results: usize,
    /// Tokens released: `tokens_before - tokens_after`, floored at zero.
    pub tokens: u64,
}

/// The prefix fingerprint of one turn's request (contract 190): the four
/// FNV-1a section hashes plus the model name — the wire mirror of core's
/// diagnostics fingerprint, shared by the [`EventKind::TurnUsage`] event
/// and the in-memory diagnostics window so a resume rebuild consumes the
/// exact recorded shape. A v12 session line without the `prefix` key
/// deserializes the zero form; the gate on the session's ORIGINAL
/// (pre-migration) header version keeps that default out of any rebuilt
/// window.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TurnPrefixFingerprint {
    /// Hash of the frozen system prompt bytes.
    pub system_prompt: u64,
    /// Hash of the serialized tool schema.
    pub tool_schema: u64,
    /// Hash of the latched session-variable flags.
    pub latches: u64,
    /// Hash of the conversation tail.
    pub conversation: u64,
    /// The provider model name the request targeted.
    pub model: String,
}

impl EventKind {
    /// The `type` discriminator value (e.g. `"text_delta"`).
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::TurnStarted { .. } => "turn_started",
            Self::TextDelta { .. } => "text_delta",
            Self::ReasoningDelta { .. } => "reasoning_delta",
            Self::ReasoningText { .. } => "reasoning_text",
            Self::AssistantText { .. } => "assistant_text",
            Self::ToolCall { .. } => "tool_call",
            Self::ToolResult { .. } => "tool_result",
            Self::ToolCallStarted { .. } => "tool_call_started",
            Self::ToolCallFinished { .. } => "tool_call_finished",
            Self::SkillActivated { .. } => "skill_activated",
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
            Self::Error { .. } => "error",
            Self::StreamRetried { .. } => "stream_retried",
            Self::ProviderAdapted { .. } => "provider_adapted",
            Self::LazyInstructionInjected { .. } => "lazy_instruction_injected",
            Self::LazyInstructionSkipped { .. } => "lazy_instruction_skipped",
            Self::TodoReminderInjected { .. } => "todo_reminder_injected",
            Self::TodoUpdated { .. } => "todo_updated",
            Self::TurnCompleted { .. } => "turn_completed",
            Self::DreamStarted { .. } => "dream_started",
            Self::DreamFinished { .. } => "dream_finished",
            Self::MemoryRecallInjected { .. } => "memory_recall_injected",
            Self::MemorySaved { .. } => "memory_saved",
            Self::MemoryStaleReminder { .. } => "memory_stale_reminder",
            Self::LspDiagnosticsInjected { .. } => "lsp_diagnostics_injected",
            Self::FileChangeNotice { .. } => "file_change_notice",
            Self::LuaRunReport { .. } => "lua_run_report",
            Self::HookFailed { .. } => "hook_failed",
            Self::HookContextInjected { .. } => "hook_context_injected",
            Self::HookRewake { .. } => "hook_rewake",
            Self::SubagentUsage { .. } => "subagent_usage",
            Self::SubagentCacheGuard { .. } => "subagent_cache_guard",
            Self::CacheBreakAlert { .. } => "cache_break_alert",
            Self::DebugTrace { .. } => "debug_trace",
            Self::SessionTitleSet { .. } => "session_title_set",
            Self::SessionClosed { .. } => "session_closed",
            Self::FileCheckpoint { .. } => "file_checkpoint",
            Self::WorkspaceDirsChanged { .. } => "workspace_dirs_changed",
            Self::ResourceAlert { .. } => "resource_alert",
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

    /// The streamed assistant text, in EITHER streaming form: the live
    /// [`EventKind::TextDelta`] or the persisted whole-block
    /// [`EventKind::AssistantText`] (contract 155). The single dual-form
    /// extraction source — consumers must not re-enumerate the pair by
    /// hand, or a future text-bearing kind silently drops text.
    #[must_use]
    pub fn streamed_text(&self) -> Option<&str> {
        match self {
            Self::TextDelta { text, .. } | Self::AssistantText { text, .. } => Some(text),
            _ => None,
        }
    }

    /// The mutable streamed assistant text, in either streaming form
    /// (the mutable face of [`EventKind::streamed_text`], for payload
    /// rewriting such as the subagent result budget).
    pub fn streamed_text_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::TextDelta { text, .. } | Self::AssistantText { text, .. } => Some(text),
            _ => None,
        }
    }

    /// The streamed chain-of-thought text, in EITHER streaming form: the
    /// live [`EventKind::ReasoningDelta`] or the persisted whole-block
    /// [`EventKind::ReasoningText`] (contract 155).
    #[must_use]
    pub fn streamed_reasoning(&self) -> Option<&str> {
        match self {
            Self::ReasoningDelta { text, .. } | Self::ReasoningText { text, .. } => Some(text),
            _ => None,
        }
    }

    /// The mutable streamed chain-of-thought text, in either streaming form
    /// (the mutable face of [`EventKind::streamed_reasoning`], for payload
    /// rewriting such as the subagent result budget — contract 209).
    pub fn streamed_reasoning_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::ReasoningDelta { text, .. } | Self::ReasoningText { text, .. } => Some(text),
            _ => None,
        }
    }

    /// The minimum session schema version whose event vocabulary includes
    /// this kind (contract 155): the whole-block persistence kinds exist
    /// only from v6 on (a `Compaction` carrying a summary body only from v7
    /// on — contract 027 revision), everything else has been in the
    /// vocabulary since the first versioned file. The store consults this
    /// before writing a kind into a file whose header predates it. The match
    /// is exhaustive — no `_` fallback
    /// (`test_min_session_version_exhaustive_arms` pins it, the 2026-09-22
    /// review fix): a new variant fails to compile until its vocabulary
    /// version is declared here, instead of silently counting as v1 and
    /// being written into any old-header file.
    #[must_use]
    pub fn min_session_version(&self) -> u32 {
        match self {
            Self::ReasoningText { .. } | Self::AssistantText { .. } => 6,
            // A cleared-overview record is v36 vocabulary: the field is
            // skip-serializing, so every other Compaction shape serializes
            // byte-identically to its pre-v36 form and must NOT gate here.
            // Ordered FIRST among the Compaction arms so a v36 micro round
            // carries the highest gate of the fields it actually writes.
            Self::Compaction {
                cleared: Some(_), ..
            } => 36,
            // A partial round is v16 vocabulary (contract 199): its
            // mode/pivot fields ride the skip-serializing-if Option pair,
            // so a full round serializes exactly like the v7 shape. Only
            // the mode-bearing form gates.
            Self::Compaction { mode: Some(_), .. } => 16,
            // Only the summary-bearing form is a v7 shape: a summary-less
            // Compaction event serializes identically to the v1..=6 shape.
            Self::Compaction {
                summary: Some(_), ..
            } => 7,
            // An image-bearing tool result is v8 vocabulary (contract 181):
            // text-only tool results serialize exactly as before.
            Self::ToolResult {
                reference: ToolResultRef::Image { .. },
                ..
            } => 8,
            // A hook-failure record is v9 vocabulary (contract 184 F4): the
            // event only appears when a hook failed at runtime.
            Self::HookFailed { .. } => 9,
            // A hook additional-context injection is v10 vocabulary (contract
            // 184 F6 revision): the event only appears when a prompt-form
            // hook produced non-empty stdout.
            Self::HookContextInjected { .. } => 10,
            // An asyncrewake completion record is v30 vocabulary
            // (REQ-SHADOW-041): the kind appears only when a background
            // `asyncrewake` hook finished and the host drained the notice.
            // Writing into a pre-v30 header file OMITS the line (the
            // established downgrade discipline — a bounded observability
            // loss) instead of emitting a shape an older reader would
            // reject.
            Self::HookRewake { .. } => 30,
            // Subagent observability records are v11+ vocabulary (contract
            // 187): the cache guard only appears when a prefix fingerprint
            // drifted (v11). The usage rollup appears once per completed
            // delegation; review fix 187-F23 removed its in-kind attribution
            // fields (origin carries them), so its shape is v12.
            Self::SubagentUsage { .. } => 12,
            Self::SubagentCacheGuard { .. } => 11,
            // A cache-break alert is v13 vocabulary (contract 190): the
            // kind appears only when the diagnostics window fired an
            // attribution. Writing into a pre-v13 header file OMITS the
            // line (the established downgrade discipline — a bounded
            // observability loss) instead of emitting a shape an older
            // reader would reject.
            Self::CacheBreakAlert { .. } => 13,
            // Turn-boundary LSP diagnostics are v17 vocabulary (contract
            // 204): the kind appears only when a configured server pushed
            // new findings. Writing into a pre-v17 header file OMITS the
            // line (the established downgrade discipline — a bounded
            // observability loss) instead of emitting a shape an older
            // reader would reject. The v18 `summary`/`preview` fields are
            // additive serde-default extensions (contract 204 revision):
            // they ride the kind's line and do not move the vocabulary
            // version — a v17 reader deserializes the line with the fields
            // defaulting to empty.
            Self::LspDiagnosticsInjected { .. } => 17,
            // An externally-changed-file notice is v26 vocabulary (contract
            // 225): the kind appears only when the freshness scan observed a
            // disk change past a tracked read. Writing into a pre-v26 header
            // file OMITS the line (the established downgrade discipline — a
            // bounded observability loss) instead of emitting a shape an
            // older reader would reject.
            Self::FileChangeNotice { .. } => 26,
            // A Lua run report is v27 vocabulary (contract 227): the kind
            // appears only when a script tool completed and the host drained
            // its run report. Writing into a pre-v27 header file OMITS the
            // line (the established downgrade discipline — a bounded
            // observability loss) instead of emitting a shape an older
            // reader would reject.
            Self::LuaRunReport { .. } => 27,
            // Session-title and clean-close records are v14 vocabulary
            // (contract 192): host-written metadata lines. Writing into a
            // pre-v14 header file OMITS the line (the established downgrade
            // discipline — a bounded metadata loss) instead of emitting a
            // shape an older reader would reject.
            Self::SessionTitleSet { .. } | Self::SessionClosed { .. } => 14,
            // A file checkpoint is v15 vocabulary (contract 193): the
            // checkpointing engine only writes it. Writing into a pre-v15
            // header file OMITS the line (the established downgrade
            // discipline — a bounded recoverability loss) instead of
            // emitting a shape an older reader would reject.
            Self::FileCheckpoint { .. } => 15,
            // A workspace-dirs snapshot is v28 vocabulary (contract 232):
            // the assembly seed face and the `/add-dir` apply face write
            // it. Writing into a pre-v28 header file OMITS the line (the
            // established downgrade discipline — a bounded state loss)
            // instead of emitting a shape an older reader would reject.
            Self::WorkspaceDirsChanged { .. } => 28,
            // A mid-stream idle retry face is v21 vocabulary (contract
            // 216): the kind appears only when the retry loop re-sent a
            // stalled request. Writing into a pre-v21 header file OMITS
            // the line (the established downgrade discipline — a bounded
            // observability loss) instead of emitting a shape an older
            // reader would reject.
            Self::StreamRetried { .. } => 21,
            // A provider-adaptation record is v31 vocabulary (2026-10-15
            // zero-config endpoint tolerance): the line appears only when a
            // strict gateway rejected an injected optional param and shadow
            // stripped it. (The EventRewrite real-event step, formerly
            // pencilled for v31, rides the next number when it lands — the
            // migration ledger requires strictly contiguous versions, so
            // no number is ever skipped.) Writing into a pre-v31 header file OMITS
            // the line (the established downgrade discipline — a bounded
            // observability loss) instead of emitting a shape an older
            // reader would reject.
            Self::ProviderAdapted { .. } => 31,
            // A resource alert is v32 vocabulary (REQ-SHADOW-047, the
            // runtime observability face): the kind appears only when the
            // diagnostics detector fired. Writing into a pre-v32 header
            // file OMITS the line (the established downgrade discipline — a
            // bounded observability loss) instead of emitting a shape an
            // older reader would reject.
            Self::ResourceAlert { .. } => 32,
            // A tool-start record is v22 vocabulary (contract 219): the
            // kind appears only when an orchestrated call actually began
            // running. Writing into a pre-v22 header file OMITS the line
            // (the established downgrade discipline — a bounded
            // observability loss) instead of emitting a shape an older
            // reader would reject. The `duration_ms` field on `tool_result`
            // is an additive serde-default extension (contract 219): it
            // rides the kind's line and does not move the vocabulary
            // version — a v21 reader deserializes the line with the field
            // defaulting to absent.
            Self::ToolCallStarted { .. } => 22,
            // The end boundary is v34 vocabulary (contract 236): the kind
            // appears only when an orchestrated call's execution wrap
            // returned. Writing into a pre-v34 header file OMITS the line
            // (the established downgrade discipline — a bounded
            // observability loss, and the result that follows still carries
            // the same duration_ms) instead of emitting a shape an older
            // reader would reject.
            Self::ToolCallFinished { .. } => 34,
            // The skill activation record is v23 vocabulary (contract 217,
            // narrowed to observation by contract 234): the kind appears
            // only when a skill activation was recorded. Writing into a
            // pre-v23 header file OMITS the line (the established downgrade
            // discipline — a bounded observability loss) instead of emitting
            // a shape an older reader would reject.
            Self::SkillActivated { .. } => 23,
            // A task-panel snapshot is v25 vocabulary (contract 174, the
            // 2026-09-24 audit revision): the kind appears only after a
            // successful task mutation or a dwell clear. Writing into a
            // pre-v25 header file OMITS the line (the established downgrade
            // discipline — a bounded display loss) instead of emitting a
            // shape an older reader would reject.
            Self::TodoUpdated { .. } => 25,
            // Everything that has been in the vocabulary since the first
            // versioned file. The composite arm stands AFTER the
            // pattern-guarded specific arms above: a non-image tool result
            // and a summary-less, mode-less Compaction round serialize
            // exactly like the v1..=6 shapes.
            Self::ToolCall { .. }
            | Self::ToolResult { .. }
            | Self::Compaction { .. }
            | Self::TurnStarted { .. }
            | Self::TextDelta { .. }
            | Self::ReasoningDelta { .. }
            | Self::PermissionRequest { .. }
            | Self::PermissionDenied { .. }
            | Self::PermissionGranted { .. }
            | Self::TurnUsage { .. }
            | Self::UserPrompt { .. }
            | Self::Steer { .. }
            | Self::BashExec { .. }
            | Self::MemoryUpdated { .. }
            | Self::SubagentStart { .. }
            | Self::SubagentStop { .. }
            | Self::Error { .. }
            | Self::LazyInstructionInjected { .. }
            | Self::LazyInstructionSkipped { .. }
            | Self::TodoReminderInjected { .. }
            | Self::TurnCompleted { .. }
            | Self::DreamStarted { .. }
            | Self::DreamFinished { .. }
            | Self::MemoryRecallInjected { .. }
            | Self::MemorySaved { .. }
            | Self::MemoryStaleReminder { .. }
            | Self::DebugTrace { .. } => 1,
        }
    }

    /// The injected `<system-reminder>` body, when this is a
    /// harness-injected content event: the lazy channel
    /// ([`EventKind::LazyInstructionInjected`]), the request-head task
    /// reminder ([`EventKind::TodoReminderInjected`]) or the per-turn memory
    /// recall ([`EventKind::MemoryRecallInjected`], contract 160 revision).
    /// The single dual-side accessor — projection (mid-turn flush) and
    /// resume reconstruction must not re-enumerate the injected family by
    /// hand, or
    /// a future injected kind silently drops its body.
    #[must_use]
    pub fn injected_reminder_text(&self) -> Option<&str> {
        match self {
            Self::LazyInstructionInjected { content, .. }
            | Self::TodoReminderInjected { content }
            | Self::MemoryRecallInjected { content, .. }
            | Self::MemoryStaleReminder { content, .. }
            | Self::LspDiagnosticsInjected { content, .. }
            | Self::FileChangeNotice { content, .. }
            | Self::HookContextInjected { content, .. } => Some(content),
            _ => None,
        }
    }

    /// The summary body of a compaction round, when the event carries one.
    /// The single accessor for the rebuilt-summary payload (contract 027
    /// revision): consumers never destructure the variant to reach it, so a
    /// future field addition cannot strand a reader.
    #[must_use]
    pub fn compaction_summary(&self) -> Option<&str> {
        match self {
            Self::Compaction {
                summary: Some(text),
                ..
            } => Some(text),
            _ => None,
        }
    }

    /// What a micro-compaction round cleared (session v36): the single
    /// accessor for the record's counts. `None` on every non-micro round,
    /// every round that dropped nothing, and every pre-v36 line — the three
    /// cases are intentionally indistinguishable at the read face, because
    /// all three mean "this round has nothing to report about clearing".
    #[must_use]
    pub fn compaction_cleared(&self) -> Option<&CompactionCleared> {
        match self {
            Self::Compaction { cleared, .. } => cleared.as_ref(),
            _ => None,
        }
    }

    /// The compaction strategy of a round: `"micro"` for a time-based round
    /// that rewrites tool bodies in place, `"full"` / `"session_memory"` for
    /// every rebuilding round. The single accessor — resume reconstruction
    /// must tell an in-place rewrite (which leaves the conversation intact)
    /// from a rebuild (whose pre-boundary history the summary replaced), and
    /// re-deriving that by destructuring is what let the two drift.
    #[must_use]
    pub fn compaction_strategy(&self) -> &str {
        match self {
            Self::Compaction { strategy, .. } => strategy,
            _ => "",
        }
    }

    /// The compaction mode (contract 199): `"from"` / `"up_to"` for a
    /// partial round, `"full"` for every full round and pre-v16 line. The
    /// single accessor — resume reconstruction, the TUI face and the audit
    /// projection never re-derive the default by hand.
    #[must_use]
    pub fn compaction_mode(&self) -> &str {
        match self {
            Self::Compaction { mode, .. } => mode.as_deref().unwrap_or("full"),
            _ => "full",
        }
    }

    /// The partial round's pivot rollout seq (contract 199): `None` on full
    /// rounds and pre-v16 lines.
    #[must_use]
    pub fn compaction_pivot_seq(&self) -> Option<u64> {
        match self {
            Self::Compaction { pivot_seq, .. } => *pivot_seq,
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
            Self::ToolCall { tool_name, .. }
            | Self::ToolCallStarted { tool_name, .. }
            | Self::ToolCallFinished { tool_name, .. } => Some(tool_name),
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
                // Per-turn recalled memory bodies are disk-derived
                // conversation content the model actually receives: the
                // same audit face (contract 160 revision, 2026-09-02).
                | Self::MemoryRecallInjected { .. }
                // The post-dream stale notice is harness-injected content
                // the model actually receives (the CC `memory_update`
                // model face): the same audit face as the recall channel
                // (contract 180 2026-09-23 revision).
                | Self::MemoryStaleReminder { .. }
                // Turn-boundary LSP diagnostics blocks are server-produced
                // conversation content the model actually receives: the same
                // audit face as the reminder channel (contract 204; the body
                // is redacted at the export edge, never dropped here).
                | Self::LspDiagnosticsInjected { .. }
                // The externally-changed-file notice is harness-injected
                // content the model actually receives (its snippet quotes
                // disk-derived conversation content): the same audit face
                // as the injection family (contract 225; the body is
                // redacted at the export edge, never dropped here).
                | Self::FileChangeNotice { .. }
                // A compaction summary is disk-derived conversation content
                // the model actually receives on every later turn: its body
                // enters the audit projection (redacted at the export edge,
                // contract 027 revision — the same face 172/174 cover).
                | Self::Compaction { .. }
                // The dream lifecycle is a memory-store mutation driven by
                // the harness: which trigger ran and whether the settle
                // succeeded are audit-relevant operator facts (contract 180
                // revision, 2026-09-03 decision: audit-in). The reflection
                // summary is LLM-generated conversation-adjacent content —
                // its body is redacted at the export edge, the same face
                // MemoryRecallInjected covers.
                | Self::DreamStarted { .. }
                | Self::DreamFinished { .. }
                // The saved/improved banner is the same memory-store
                // mutation fact as the lifecycle pair: which files the
                // settle wrote is an operator-auditable face (contract 180,
                // 2026-09-24 revision — the audit projection always had the
                // arm; the audit-in set was missing it, leaving the arm
                // unreachable behind this filter).
                | Self::MemorySaved { .. }
                // A hook runtime failure is an operator-facing execution fact
                // outside the permission gate and the sandbox: which hook
                // failed and why is audit-relevant (contract 184 F4).
                | Self::HookFailed { .. }
                // An asyncrewake completion record is the same class of
                // operator-facing execution fact (REQ-SHADOW-041): which
                // background hook finished, with what classified outcome,
                // and whether it woke the agent are audit-relevant. The
                // output tail is redacted at the export edge, never
                // dropped here.
                | Self::HookRewake { .. }
                // A provider-adaptation record is the same class of
                // operator-facing execution fact (2026-10-15 zero-config
                // endpoint tolerance): which endpoint-model pair rejected
                // which injected optional param, and when shadow adapted,
                // is audit-relevant. Both fields are identifiers — nothing
                // to redact at the export edge.
                | Self::ProviderAdapted { .. }
                // Hook-provided additional context is harness-injected
                // conversation content the model actually receives: the same
                // audit face as the lazy/todo/recall injection channel
                // (contract 184 F6 revision). The body is redacted at the
                // export edge, not dropped here.
                | Self::HookContextInjected { .. }
                // Subagent observability records are operator-facing
                // execution facts (contract 187): the usage rollup and the
                // cache-guard warning audit the delegation cost and the
                // prefix-stability law, both attribution-preserved.
                | Self::SubagentUsage { .. }
                | Self::SubagentCacheGuard { .. }
                // A Lua run report is the same operator-facing execution
                // fact (contract 227): which script tool ran, what it cost
                // (wall / CPU / memory) and how it failed — the audit face
                // carries the cost shape; the error body and terminal text
                // are redacted at the export edge, never dropped here.
                | Self::LuaRunReport { .. }
        )
    }

    /// Whether an event bearing `origin` belongs in the session JSONL
    /// (contract 187 summary persistence): a subagent's payload stream
    /// (its text/reasoning deltas, tool calls and results) stays live-only
    /// — TUI progress without disk noise — while every subagent lifecycle
    /// and usage record persists, and every parent event (`None` origin)
    /// persists unconditionally. The session-vocabulary single source next
    /// to [`Self::min_session_version`] / [`Self::is_audit_event`] /
    /// [`Self::type_name`]: every entry mode's persistence path (interactive
    /// live flusher, run, rpc, serve) funnels through
    /// `SessionStore::append_batch`, which is the one enforcement point, so
    /// the four transports cannot drift into different disk faces.
    #[must_use]
    pub fn persists_mid_turn(&self, origin: Option<&EventOrigin>) -> bool {
        // DebugTrace is live-only for ANY origin (contract 191): the
        // session JSONL never carries the kind. This arm is the negative
        // face of the append-batch enforcement point; the DebugTraceTx
        // construction path also never touches the persistence Vec — both
        // layers must agree.
        if matches!(self, Self::DebugTrace { .. }) {
            return false;
        }
        origin.is_none()
            || matches!(
                self,
                Self::SubagentStart { .. }
                    | Self::SubagentStop { .. }
                    | Self::SubagentUsage { .. }
                    | Self::SubagentCacheGuard { .. }
                    // A subagent turn shares the turn machinery, so its
                    // rounds can fire cache-break alerts too (contract
                    // 190): without this arm a subagent-origin alert is
                    // live-only and silently lost on replay.
                    | Self::CacheBreakAlert { .. }
                    // Contract 225 (2026-09-30b): the child loop runs the
                    // freshness scan too, so its file-change notices carry
                    // an origin — without this arm the notice the model
                    // actually received would be live-only, breaking the
                    // injection family's byte-for-byte replay promise
                    // (same shape as the 190 F4 alert arm).
                    | Self::FileChangeNotice { .. }
                    // Contract 227 (2026-10-01 review fix): a Lua tool is
                    // reachable from a subagent (`main_agent_only` is false),
                    // so its run report carries a child origin — without this
                    // arm the report `is_audit_event` declares audit-worthy
                    // would be live-only, lost on replay and missing from the
                    // audit projection (same shape as the two arms above).
                    | Self::LuaRunReport { .. }
                    | Self::Error { .. }
            )
    }
}

/// One uploaded image payload of an [`EventKind::UserPrompt`] (contract 181).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserImagePart {
    /// IANA media type (`image/png` / `image/jpeg` / `image/gif` /
    /// `image/webp`).
    pub media_type: String,
    /// Raw base64, no `data:` prefix.
    pub data_base64: String,
}

/// The `type` discriminator value of [`ToolResultRef::Image`] (contract 181).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageRefKind {
    /// The only image form: `{"type":"image", ...}`.
    Image,
}

/// Result content for a [`EventKind::ToolResult`].
///
/// `inline` holds the full text; `spilled` carries a `file://` preview path;
/// `image` carries a base64 image part (contract 181 — session JSONL is the
/// single on-disk image face, persisted verbatim so a resumed session
/// replays the bytes the provider already saw).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ToolResultRef {
    /// Inline result text (under the single-result budget).
    Inline(String),
    /// `file://` preview path to a spilled result.
    Spilled { path: String },
    /// A base64 image tool result (contract 181). Untagged ordering: a plain
    /// string matches `Inline` first, an object with a `path` field matches
    /// `Spilled`, and the `type: "image"` discriminator falls through to
    /// this variant.
    Image {
        /// The form discriminator (serde skips serializing the untagged
        /// enum's fields verbatim, so this is a REAL field: it is what
        /// distinguishes an image object from a spill-path object and keeps
        /// the wire shape self-describing).
        #[serde(rename = "type")]
        kind: ImageRefKind,
        /// IANA media type (`image/png` / `image/jpeg` / `image/gif` /
        /// `image/webp`).
        media_type: String,
        /// Raw base64 bytes, no `data:` prefix.
        data: String,
        /// The meta text line (`[Image: source: …]`, contract 181) riding
        /// the SAME payload into history and every provider request — the
        /// model sees source path and dimensions without a second lookup.
        /// Empty on old-session deserialize (additive field).
        #[serde(default)]
        text: String,
        /// Displayed pixel width (contract 181 revision): stamped by the
        /// tool outcome face when the decode knew it, so the ctx estimator
        /// prices the part at `(w×h)/750` across resume/replay. `None`
        /// (and zero JSONL bytes, via skip-None) when never resolved —
        /// additive on both directions: old files deserialize to `None`,
        /// old readers ignore the field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        /// Displayed pixel height (contract 181 revision). See `width`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
    },
}

/// A harness-generated notice attached to a tool result (REQ-SHADOW-036,
/// wire v29): structured metadata for the consumer surfaces (TUI result
/// card, WebUI timeline), riding the same event whose inline reference
/// carries the model's textual notice. Purely additive on the wire — serde
/// default on the field, absent on v28-era lines; older readers ignore it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolResultNotice {
    /// The shell working directory did not survive the call — the tool
    /// reset it to the session directory and told the model so (the
    /// textual notice rides the inline reference tail). `dir` is the
    /// directory the shell was reset TO (the session cwd).
    CwdReset {
        /// The session directory the shell was reset to, displayed verbatim.
        dir: String,
    },
}

impl ToolResultNotice {
    /// The single-source display wording of this notice: the textual twin the
    /// bash tool appends to the model-facing output tail, the TUI notice row,
    /// and the WebUI row all render THIS string (the WebUI, being JS, pins it
    /// through its source-assertion test instead). Changing the wording here
    /// moves every face at once — no per-crate literal to drift.
    #[must_use]
    pub fn display_text(&self) -> String {
        match self {
            Self::CwdReset { dir } => format!("Shell cwd was reset to {dir}"),
        }
    }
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
            Self::Spilled { .. } | Self::Image { .. } => None,
        }
    }

    /// The image fields, when this is an image result (contract 181).
    #[must_use]
    pub const fn as_image(&self) -> Option<(&str, &str)> {
        match self {
            Self::Inline(_) | Self::Spilled { .. } => None,
            Self::Image {
                media_type, data, ..
            } => Some((media_type.as_str(), data.as_str())),
        }
    }

    /// The displayed `(width, height)` of an image result, when both are
    /// known (contract 181 revision): the ctx estimator prices the part at
    /// `(w×h)/750` across resume/replay instead of the constant fallback.
    #[must_use]
    pub const fn as_image_dimensions(&self) -> Option<(u32, u32)> {
        match (self,) {
            (Self::Image {
                width: Some(width),
                height: Some(height),
                ..
            },) => Some((*width, *height)),
            _ => None,
        }
    }

    /// The one-line text projection every non-provider consumer renders:
    /// inline text verbatim, the spill path, or an image summary that
    /// carries the byte length but NEVER the base64 payload (contract 181:
    /// the session JSONL is the single on-disk image face; audit records,
    /// event frames and the TUI timeline render this summary instead).
    #[must_use]
    pub fn display_text(&self) -> String {
        match self {
            Self::Inline(text) => text.clone(),
            Self::Spilled { path } => format!("[result spilled to {path}]"),
            Self::Image {
                media_type,
                data,
                text,
                ..
            } => {
                // The meta line (when present) IS the text face; the byte
                // summary follows for the redacted summary surfaces.
                if text.is_empty() {
                    format!("[image {media_type} {} bytes]", data.len())
                } else {
                    format!("{text}\n[image {media_type} {} bytes]", data.len())
                }
            }
        }
    }
}

/// Merges contiguous same-kind delta runs into whole-block events
/// (contract 155): the persistence projection applied at the
/// [`shadow_rollout`](../shadow_rollout) append boundary so a session file
/// records one line per reasoning or assistant block instead of one line
/// per streaming fragment.
///
/// Rules (single source, shared by every persistence path):
/// - strictly adjacent `ReasoningDelta`s merge into one
///   [`EventKind::ReasoningText`]; strictly adjacent `TextDelta`s merge
///   into one [`EventKind::AssistantText`] when they continue the same
///   fragment sequence — same `index` as the run head OR the head's
///   `index + 1` (the live turn driver numbers fragments strictly
///   increasingly, so an ascending run is one assistant block; a same
///   `index` run is the original same-branch form). Any other `index`
///   (a regression or a jump) cuts the run (concatenation preserves
///   order, no separators);
/// - any other event — including a kind change or an `index` change —
///   cuts the run;
/// - the merged event takes the run's FIRST event's `ts`, `turn_id` and
///   `index`;
/// - an empty-text delta still participates in its run (it merges into
///   the neighbor's text as nothing) but a run of only empty deltas
///   collapses to no event, so empty deltas never materialize a line;
/// - already-consolidated forms pass through untouched, which makes the
///   projection idempotent.
///
/// Holding the batch by value? [`consolidate_deltas_owned`] is the same
/// projection on the moved vec — this slice form deep-copies via `to_vec`.
#[must_use]
pub fn consolidate_deltas(events: &[Event]) -> Vec<Event> {
    consolidate_deltas_owned(events.to_vec())
}

/// The owned form of [`consolidate_deltas`] — this body is the single merge
/// source; the borrowed form is a thin `to_vec` convenience for callers that
/// only hold a slice. The persistence boundary holds the batch by value, so
/// the owned form moves every non-delta event and every run head into the
/// projection instead of cloning them; the merge semantics are identical to
/// the borrowed form's documented contract, event for event.
#[must_use]
#[expect(
    clippy::too_many_lines,
    reason = "the reasoning and text arms are symmetric halves of one merge state machine; splitting either into helpers would scatter the cut/continuation rules the whole-block projection lives on"
)]
pub fn consolidate_deltas_owned(events: Vec<Event>) -> Vec<Event> {
    #[derive(Clone, Copy)]
    enum Pending {
        Reasoning,
        /// `head` is the run's FIRST fragment index (the merged block
        /// reports it); `tail` is the latest fragment index (continuation
        /// compares against it).
        Text {
            head: u32,
            tail: u32,
        },
    }
    /// The open run's FIRST event envelope. The merged block reports the
    /// head's identity fields; the head event's own delta kind is rebuilt
    /// at flush from `Pending`, so the envelope carries only what survives.
    struct HeadEnvelope {
        seq: u64,
        ts: DateTime<Utc>,
        turn_id: String,
        origin: Option<EventOrigin>,
    }
    /// Flushes the open run (if any) into `out` as one whole-block event.
    /// Runs whose joined text is empty emit nothing. A text run reports the
    /// FIRST fragment's index: the envelope tuple carries (run head index,
    /// tail index) so continuation compares the tail while the block keeps
    /// the head.
    fn flush(out: &mut Vec<Event>, pending: &mut Option<(Pending, HeadEnvelope, String)>) {
        if let Some((kind, head, text)) = pending.take()
            && !text.is_empty()
        {
            out.push(Event {
                seq: head.seq,
                ts: head.ts,
                turn_id: head.turn_id,
                kind: match kind {
                    Pending::Reasoning => EventKind::ReasoningText { text },
                    Pending::Text { head, .. } => EventKind::AssistantText { index: head, text },
                },
                origin: head.origin,
            });
        }
    }
    let mut out = Vec::with_capacity(events.len());
    // The open run's accumulation state: its kind (+ branch index for
    // text), its first event's envelope (ts / turn_id), and the joined
    // text. `None` means no run is open.
    let mut pending: Option<(Pending, HeadEnvelope, String)> = None;
    for event in events {
        let Event {
            seq,
            ts,
            turn_id,
            kind,
            origin,
        } = event;
        match kind {
            EventKind::ReasoningDelta { text } => {
                // Append to the open run when it continues; otherwise
                // flush the (cut) run and open this delta as the new
                // head. Taking and rebuilding keeps the head envelope
                // borrow-free. A run continues only within ONE event
                // source: the spawn-boundary cut (below) applies to
                // reasoning runs identically.
                let open = if matches!(pending, Some((Pending::Reasoning, _, _)))
                    && pending
                        .as_ref()
                        .is_some_and(|(_, head, _)| head.turn_id == turn_id)
                {
                    pending.take()
                } else {
                    None
                };
                if let Some((kind, head, mut joined)) = open {
                    joined.push_str(&text);
                    pending = Some((kind, head, joined));
                } else {
                    flush(&mut out, &mut pending);
                    pending = Some((
                        Pending::Reasoning,
                        HeadEnvelope {
                            seq,
                            ts,
                            turn_id,
                            origin,
                        },
                        text,
                    ));
                }
            }
            EventKind::TextDelta { index, text } => {
                // The run continues when the fragment index repeats the
                // TAIL's (same-branch form) or is exactly the next fragment
                // after the tail (the live driver's strictly increasing
                // production numbering), AND the event's turn_id matches
                // the run head's (the spawn-boundary cut, findings 187
                // appendix A #1's live-rewrite follow-up: with live
                // forwarding, a child's deltas can arrive adjacent to the
                // parent's or a sibling spawn's; the child's own index
                // numbering would otherwise be swallowed into the parent's
                // run and the merged block would lose the spawn boundary).
                // Anything else — a regression, a jump, or a different
                // event source — cuts the run. The comparison rides the
                // TAIL for indices, the HEAD for identity (turn_id is
                // immutable within a source). The merged event still
                // reports the run's FIRST index.
                let open = if let Some((Pending::Text { tail, .. }, head, _)) = pending.as_ref()
                    && head.turn_id == turn_id
                    && (*tail == index || tail.checked_add(1) == Some(index))
                {
                    pending.take()
                } else {
                    None
                };
                if let Some((Pending::Text { head: first, .. }, head, mut joined)) = open {
                    joined.push_str(&text);
                    // Advance only the tail; the run's first index and the
                    // head envelope survive for the flush.
                    pending = Some((
                        Pending::Text {
                            head: first,
                            tail: index,
                        },
                        head,
                        joined,
                    ));
                } else {
                    flush(&mut out, &mut pending);
                    pending = Some((
                        Pending::Text {
                            head: index,
                            tail: index,
                        },
                        HeadEnvelope {
                            seq,
                            ts,
                            turn_id,
                            origin,
                        },
                        text,
                    ));
                }
            }
            kind => {
                flush(&mut out, &mut pending);
                out.push(Event {
                    seq,
                    ts,
                    turn_id,
                    kind,
                    origin,
                });
            }
        }
    }
    flush(&mut out, &mut pending);
    out
}

/// The open run's continuation state, mirroring consolidate_deltas: the
/// run kind plus, for text, the tail fragment index AND the head's turn_id
/// — continuation requires both (index continuation AND same-turn identity),
/// exactly the two dimensions consolidate_deltas applies.
#[derive(Clone, PartialEq, Eq)]
enum Open {
    Reasoning { turn_id: String },
    Text { tail: u32, turn_id: String },
}

/// The index PAST the last closed-run boundary in `events` (the exclusive
/// cut point of a flush batch), or `None` when the whole buffer is one open
/// run with no closed boundary at all. A run CLOSES where the next event
/// does not continue it: any non-delta event closes the open run (and is
/// itself the boundary), a run-type/index switch closes the run that
/// precedes it, and a turn_id change closes the open run exactly where
/// [`consolidate_deltas`] would cut it (with live forwarding, a child's
/// deltas can arrive adjacent to the parent's; swallowing them into one
/// run would land the cut on a boundary the projection does not recognize,
/// so a crash inside the window loses text from BOTH turns). The
/// continuation rules mirror [`consolidate_deltas`] exactly — reasoning
/// continues reasoning within a turn, text continues text within a turn on
/// the same or next fragment index — so the cut lands exactly where the
/// batch projection would close a block, keeping multi-batch persistence
/// equivalent to one whole-batch write.
#[must_use]
pub fn closed_run_prefix(events: &[Event]) -> Option<usize> {
    let mut open: Option<Open> = None;
    let mut cut: Option<usize> = None;
    for (position, event) in events.iter().enumerate() {
        match &event.kind {
            EventKind::ReasoningDelta { .. } => {
                let continues = matches!(
                    &open,
                    Some(Open::Reasoning { turn_id }) if *turn_id == event.turn_id
                );
                if !continues {
                    // A reasoning run opens here: whatever was open before
                    // (or nothing) closed at the previous position.
                    if position > 0 {
                        cut = Some(position);
                    }
                    open = Some(Open::Reasoning {
                        turn_id: event.turn_id.clone(),
                    });
                }
            }
            EventKind::TextDelta { index, .. } => {
                let continues = matches!(
                    &open,
                    Some(Open::Text { tail, turn_id })
                        if *turn_id == event.turn_id
                            && (*tail == *index || tail.checked_add(1) == Some(*index))
                );
                if !continues && position > 0 {
                    cut = Some(position);
                }
                // The tail advances on EVERY fragment (the same-branch form
                // repeats the tail), exactly like consolidate_deltas — a
                // frozen tail would cut a 0→1→2→3 ascending stream.
                open = Some(Open::Text {
                    tail: *index,
                    turn_id: event.turn_id.clone(),
                });
            }
            _ => {
                // Any other event closes the open run and joins the batch.
                open = None;
                cut = Some(position + 1);
            }
        }
    }
    cut
}

/// The persistence projection of [`consolidate_deltas`] for one session
/// file (contract 155): merges contiguous delta runs AND keeps the
/// written vocabulary compatible with the file's header version.
///
/// When `header_version` knows the whole-block kinds (>= 6) this is
/// exactly `consolidate_deltas`. When it does not (an older session being
/// appended to by a newer binary), each whole-block run is written as ONE
/// complete-text delta line of the OLD vocabulary instead — the same
/// O(block) line-count win, zero v6-only kinds in a pre-v6 file, so an
/// older binary reading the file never hits a `Corrupt` parse error on a
/// line its schema never defined (the VersionTooNew protection promise
/// stays truthful for every file a new binary writes or extends).
///
/// Inputs that are already whole-block events pass through unchanged when
/// the header knows them; a pre-v6 header downgrades them to the
/// equivalent delta form. The function is idempotent for a fixed
/// `header_version`.
///
/// Pass 3 (contract 184 F9) — vocabulary the destination header predates
/// ENTIRELY (no old-form equivalent: the hook runtime records, v9+) is
/// OMITTED. The kind's own `min_session_version()` is the single source:
/// adding a new event kind extends the vocabulary automatically, no
/// downgrade wiring to forget (the v9 HookFailed gap this closes — an
/// omitted record is a bounded observability loss in an old file, while a
/// foreign line is a `Corrupt` on every older reader).
///
/// The function is idempotent for a fixed `header_version`.
///
/// Holding the batch by value? [`consolidate_deltas_for_version_owned`] is
/// the same projection on the moved vec — this slice form deep-copies via
/// `to_vec`.
#[must_use]
pub fn consolidate_deltas_for_version(events: &[Event], header_version: u32) -> Vec<Event> {
    consolidate_deltas_for_version_owned(events.to_vec(), header_version)
}

/// The owned form of [`consolidate_deltas_for_version`] — the same
/// relationship to its borrowed form as [`consolidate_deltas_owned`] has to
/// [`consolidate_deltas`]: the session store owns the batch, so the
/// projection runs on the moved vec with zero per-event clones. Output is
/// identical to the borrowed form for a fixed `header_version`.
#[allow(
    clippy::too_many_lines,
    reason = "three version-gated passes over the same event stream; the pass order (convert → omit → downgrade) is the contract"
)]
#[must_use]
pub fn consolidate_deltas_for_version_owned(events: Vec<Event>, header_version: u32) -> Vec<Event> {
    let merged = consolidate_deltas_owned(events);
    let whole_block_version = EventKind::ReasoningText {
        text: String::new(),
    }
    .min_session_version();
    // Pass 3 (omission) runs in the early-return arms below — AFTER every
    // form conversion, so only kinds that still exceed the header once their
    // old-form equivalents have been produced are dropped. Filtering before
    // the conversions would kill whole-block runs the pre-v6 pass is about
    // to convert back into old-vocabulary delta forms.
    // Pass 1 — v8 form conversion (contract 181): an image tool result becomes
    // its summary Inline line and an uploaded-images prompt loses the image
    // carrier when the destination header predates v8 (the bytes stay out of
    // a file whose schema never defined them — old readers see Corrupt
    // otherwise). A v8-or-newer header passes through untouched.
    let merged = if header_version < 8 {
        merged
            .into_iter()
            .map(|event| {
                let Event {
                    seq,
                    ts,
                    turn_id,
                    kind,
                    origin,
                } = event;
                let kind = match kind {
                    EventKind::ToolResult {
                        call_id,
                        ok,
                        tool_name,
                        budget_kind,
                        duration_ms,
                        notice,
                        reference:
                            ToolResultRef::Image {
                                media_type,
                                data,
                                text,
                                ..
                            },
                    } => EventKind::ToolResult {
                        call_id,
                        ok,
                        tool_name,
                        budget_kind,
                        duration_ms,
                        // The notice is header-independent metadata: the v8
                        // downgrade projects the reference form only, the
                        // structured notice rides through unchanged.
                        notice,
                        reference: ToolResultRef::Inline(
                            // Dimensions die with the image form: the v8
                            // downgrade projects a summary line that never
                            // carries them (old header schemas define no
                            // dimension fields).
                            ToolResultRef::Image {
                                kind: ImageRefKind::Image,
                                media_type,
                                data,
                                text,
                                width: None,
                                height: None,
                            }
                            .display_text(),
                        ),
                    },
                    EventKind::UserPrompt {
                        text,
                        display_text,
                        ide_summary,
                        ..
                    } => EventKind::UserPrompt {
                        text,
                        display_text,
                        ide_summary,
                        images: Vec::new(),
                    },
                    other => other,
                };
                Event {
                    seq,
                    ts,
                    turn_id,
                    kind,
                    origin,
                }
            })
            .collect()
    } else {
        merged
    };
    if header_version >= whole_block_version {
        // Pass 3 (contract 184 F9) — omit kinds the header predates with no
        // old-form equivalent: the hook runtime records (v9+) never convert,
        // so writing them into an older file would leave lines its schema
        // never defined (older readers Corrupt). An omitted record is a
        // bounded observability loss; a foreign line is a parse failure on
        // every later read. min_session_version() is the single source —
        // new vocabulary extends the downgrade automatically.
        return merged
            .into_iter()
            .filter(|event| event.kind.min_session_version() <= header_version)
            .collect();
    }
    // Pass 2 — pre-v6 headers additionally downgrade the whole-block kinds
    // to their delta forms (contract 155 discipline, unchanged). The
    // omission pass (contract 184 F9) applies to EVERY return path
    // (contract 184 批2修订, third-party review PR-1): the old code filtered
    // only the v≥6 early return, so a pre-v6 header could receive kinds
    // like HookFailed(9) / LuaRunReport(27) whose schema it never defined —
    // exactly the Corrupt face F9 exists to prevent. The filter runs AFTER
    // the downgrade map: the whole-block kinds (v6) downgrade to their v1
    // delta forms first, so gating pre-downgrade would wrongly drop the
    // very shapes pass 2 exists to produce.
    merged
        .into_iter()
        .map(|event| {
            let Event {
                seq,
                ts,
                turn_id,
                kind,
                origin,
            } = event;
            let kind = match kind {
                EventKind::ReasoningText { text } => EventKind::ReasoningDelta { text },
                EventKind::AssistantText { index, text } => EventKind::TextDelta { index, text },
                other => other,
            };
            Event {
                seq,
                ts,
                turn_id,
                kind,
                origin,
            }
        })
        .filter(|event| event.kind.min_session_version() <= header_version)
        .collect()
}

/// The indices of streamed text / reasoning fragments a mid-stream retry
/// (contract 216) ABANDONED: a `StreamRetried` supersedes the streamed
/// fragment run of its own `turn_id` that immediately precedes it — the
/// provider regenerates the whole completion from the same request, and the
/// message store only ever holds the regenerated text. The run reaches back
/// to the first event that is not a streamed fragment of the same turn, so
/// a completed phase's segments (anchored by a tool-call announcement or a
/// tool result) stay retained. Only the retry's OWN turn's run is abandoned:
/// a FOREIGN turn's open run (a live interleave, contract 187 appendix A #1)
/// anchors as retained instead — dropping it would discard live text while
/// keeping this turn's superseded partial. The whole-block forms (`AssistantText` /
/// `ReasoningText`, the consolidated file face) judge identically, so a
/// slice read from a persisted session gets the same verdict as the live
/// delta stream. Every face folding `streamed_text` / `streamed_reasoning`
/// over an event slice must skip these indices: the abandoned partials
/// never entered any provider request's context, and folding them back in
/// diverges the rebuilt prefix from the live store (the cache-prefix law).
#[must_use]
pub fn abandoned_stream_indices(events: &[Event]) -> std::collections::HashSet<usize> {
    let mut abandoned = std::collections::HashSet::new();
    // The open run: indices of consecutive streamed fragments sharing one
    // turn id. `None` means no run is open (nothing is pending abandonment).
    let mut open: Option<(String, Vec<usize>)> = None;
    for (index, event) in events.iter().enumerate() {
        let streamed = matches!(
            event.kind,
            EventKind::TextDelta { .. }
                | EventKind::AssistantText { .. }
                | EventKind::ReasoningDelta { .. }
                | EventKind::ReasoningText { .. }
        );
        if streamed {
            match &mut open {
                Some((turn_id, run)) if *turn_id == event.turn_id => run.push(index),
                _ => open = Some((event.turn_id.clone(), vec![index])),
            }
            continue;
        }
        if matches!(event.kind, EventKind::StreamRetried { .. }) {
            // A retry supersedes only its OWN turn's open run (the declared
            // face). A live interleave can leave a FOREIGN turn's run open
            // when the retry lands — a subagent fragment between this turn's
            // fragments and the retry (contract 187 appendix A #1) — and
            // abandoning it would drop the foreign turn's LIVE text while
            // keeping this turn's superseded partial, exactly backwards. The
            // foreign run therefore anchors as retained, the same treatment
            // any other event gives the run it closes.
            if let Some((turn_id, run)) = open.take()
                && turn_id == event.turn_id
            {
                abandoned.extend(run);
            }
            continue;
        }
        // Any other event anchors the open run as retained: it is a phase
        // boundary (announcement, tool result, turn edge), so the stream it
        // closed belongs to a completed phase the store kept.
        open = None;
    }
    abandoned
}

/// The streamed assistant text of the slice with mid-stream retry
/// abandonments removed (contract 216): fragments a `StreamRetried`
/// superseded are excluded, so the joined text equals the message store's
/// reply face. The projection face for consumers that fold
/// `streamed_text` wholesale; loop-integrated consumers gate on
/// [`abandoned_stream_indices`] instead.
#[must_use]
pub fn retained_streamed_text(events: &[Event]) -> Vec<&str> {
    let abandoned = abandoned_stream_indices(events);
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| {
            if abandoned.contains(&index) {
                None
            } else {
                event.kind.streamed_text()
            }
        })
        .collect()
}

/// The synthetic interrupt marker reported for a run after cancel
/// (protocol.md 事件流; contract 022 single source — both transports
/// serialize THIS event, so a language-agnostic client deserializing
/// `events` as [`Event`] succeeds on either face).
///
/// Synthetic envelope semantics (contract 022): `seq` is supplied by the
/// caller — pass `1` when no session numbering applies (neither rpc
/// transport persists a session file, so the marker is never appended and
/// carries no real append order). An embedder that DOES append the marker
/// to a session store must re-stamp `seq` to keep the file's monotonic
/// order. `turn_id` is the constant `"interrupt"` for the same reason: no
/// real turn produced it.
#[must_use]
pub fn interrupt_marker(seq: u64) -> Event {
    Event {
        seq,
        ts: Utc::now(),
        turn_id: "interrupt".to_owned(),
        kind: EventKind::Error {
            kind: "interrupted".to_owned(),
            message: "turn cancelled by user".to_owned(),
        },
        origin: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(seq: u64, kind: EventKind) -> Event {
        Event {
            seq,
            ts: chrono::DateTime::from_timestamp(
                1_700_000_000 + i64::try_from(seq).unwrap_or(i64::MAX),
                0,
            )
            .unwrap_or_default(),
            turn_id: "turn-1".to_owned(),
            kind,
            origin: None,
        }
    }

    fn kinds(events: &[Event]) -> Vec<&'static str> {
        events.iter().map(|e| e.kind.type_name()).collect()
    }

    fn ev(seq: u64, turn: &str, kind: EventKind) -> Event {
        Event {
            seq,
            ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap_or_default(),
            turn_id: turn.to_owned(),
            kind,
            origin: None,
        }
    }

    #[test]
    fn test_abandoned_stream_indices_cross_turn_retry_keeps_foreign_run() {
        // The 2026-09-22 review fix: a StreamRetried supersedes only its OWN
        // turn's open run. In a live interleave (contract 187 appendix A #1)
        // a foreign turn's fragment run can sit open when the retry lands —
        // abandoning it would drop the foreign turn's LIVE text while
        // keeping this turn's superseded partial, exactly backwards. The
        // foreign run anchors as retained and nothing is abandoned.
        let fragment = |seq: u64, turn: &str, text: &str| Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: turn.to_owned(),
            kind: EventKind::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
            origin: None,
        };
        let events = vec![
            fragment(1, "turn-1", "parent-partial"),
            fragment(2, "sub-1", "child-live"),
            Event {
                seq: 3,
                ts: chrono::Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::StreamRetried {
                    attempt: 1,
                    max_retries: 3,
                },
                origin: None,
            },
        ];
        let abandoned = abandoned_stream_indices(&events);
        assert!(
            abandoned.is_empty(),
            "a cross-turn retry abandons nothing: {abandoned:?}"
        );
        // The foreign turn's live text survives the projection (the defect
        // dropped it while keeping the superseded parent partial).
        assert_eq!(
            retained_streamed_text(&events),
            vec!["parent-partial", "child-live"]
        );
    }

    #[test]
    fn test_abandoned_stream_indices_retry_supersedes_same_turn_run() {
        // Contract 216 boundary: a StreamRetried abandons the streamed
        // fragment run of its own turn that precedes it; earlier turns and
        // the regenerated run stay retained.
        let events = vec![
            ev(
                1,
                "turn-1",
                EventKind::TextDelta {
                    index: 0,
                    text: "kept ".to_owned(),
                },
            ),
            ev(
                2,
                "turn-2",
                EventKind::TextDelta {
                    index: 1,
                    text: "partial ".to_owned(),
                },
            ),
            ev(
                3,
                "turn-2",
                EventKind::StreamRetried {
                    attempt: 1,
                    max_retries: 3,
                },
            ),
            ev(
                4,
                "turn-2",
                EventKind::TextDelta {
                    index: 2,
                    text: "recovered".to_owned(),
                },
            ),
        ];
        let abandoned = abandoned_stream_indices(&events);
        assert_eq!(
            abandoned,
            std::iter::once(1).collect::<std::collections::HashSet<usize>>(),
            "only the stalled attempt's fragment is abandoned; the earlier turn's text and the regenerated run are retained"
        );
    }

    #[test]
    fn test_abandoned_stream_indices_phase_boundary_anchors_retention() {
        // A non-streamed event (the tool-call announcement of a completed
        // phase) anchors the text before it as retained: only the failed
        // phase's fragments fold into the abandonment.
        let events = vec![
            ev(
                1,
                "turn-1",
                EventKind::TextDelta {
                    index: 0,
                    text: "phase one ".to_owned(),
                },
            ),
            ev(
                2,
                "turn-1",
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "read".to_owned(),
                    arguments: serde_json::Value::Null,
                },
            ),
            ev(
                3,
                "turn-1",
                EventKind::TextDelta {
                    index: 1,
                    text: "stalled ".to_owned(),
                },
            ),
            ev(
                4,
                "turn-1",
                EventKind::StreamRetried {
                    attempt: 1,
                    max_retries: 3,
                },
            ),
            ev(
                5,
                "turn-1",
                EventKind::TextDelta {
                    index: 2,
                    text: "final".to_owned(),
                },
            ),
        ];
        let abandoned = abandoned_stream_indices(&events);
        assert_eq!(
            abandoned,
            std::iter::once(2).collect::<std::collections::HashSet<usize>>(),
            "the completed phase's text survives the retry boundary"
        );
    }

    #[test]
    fn test_abandoned_stream_indices_whole_block_forms_and_chain() {
        // The consolidated file face (AssistantText / ReasoningDelta) judges
        // identically; a retry with no open run (dispatch-phase stall)
        // abandons nothing, and consecutive retries chain.
        let events = vec![
            ev(
                1,
                "t",
                EventKind::AssistantText {
                    index: 0,
                    text: "partial ".to_owned(),
                },
            ),
            ev(
                2,
                "t",
                EventKind::StreamRetried {
                    attempt: 1,
                    max_retries: 3,
                },
            ),
            ev(
                3,
                "t",
                EventKind::ReasoningDelta {
                    text: "think ".to_owned(),
                },
            ),
            ev(
                4,
                "t",
                EventKind::StreamRetried {
                    attempt: 2,
                    max_retries: 3,
                },
            ),
            ev(
                5,
                "t",
                EventKind::StreamRetried {
                    attempt: 3,
                    max_retries: 3,
                },
            ),
            ev(
                6,
                "t",
                EventKind::TextDelta {
                    index: 1,
                    text: "recovered".to_owned(),
                },
            ),
        ];
        let abandoned = abandoned_stream_indices(&events);
        assert_eq!(
            abandoned,
            [0usize, 2]
                .into_iter()
                .collect::<std::collections::HashSet<usize>>(),
            "the whole-block partial and the second attempt's reasoning fold abandon; the empty third retry takes nothing"
        );
    }

    #[test]
    fn test_retained_streamed_text_joins_without_abandoned_fragments() {
        // The projection face: retried fragments drop out of the join; a
        // slice without a retry folds everything (the pre-216 face).
        let retried = vec![
            ev(
                1,
                "t",
                EventKind::TextDelta {
                    index: 0,
                    text: "partial ".to_owned(),
                },
            ),
            ev(
                2,
                "t",
                EventKind::StreamRetried {
                    attempt: 1,
                    max_retries: 3,
                },
            ),
            ev(
                3,
                "t",
                EventKind::TextDelta {
                    index: 1,
                    text: "recovered".to_owned(),
                },
            ),
        ];
        assert_eq!(retained_streamed_text(&retried), vec!["recovered"]);
        let plain = vec![
            ev(
                1,
                "t",
                EventKind::TextDelta {
                    index: 0,
                    text: "a".to_owned(),
                },
            ),
            ev(
                2,
                "t",
                EventKind::TextDelta {
                    index: 1,
                    text: "b".to_owned(),
                },
            ),
        ];
        assert_eq!(retained_streamed_text(&plain), vec!["a", "b"]);
    }

    #[test]
    fn test_tool_result_notice_roundtrip_and_skip_none() {
        // REQ-SHADOW-036 (wire v29): the notice field rides the tool_result
        // event additively — present-with-payload serializes the structured
        // shape, None serializes nothing (skip-None), and a v28-era line
        // without the field deserializes with the default.
        let with_notice = event(
            1,
            EventKind::ToolResult {
                call_id: "call-1".to_owned(),
                ok: true,
                tool_name: Some("bash".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: ToolResultRef::Inline("out".to_owned()),
                duration_ms: Some(12),
                notice: Some(ToolResultNotice::CwdReset {
                    dir: "/tmp/proj".to_owned(),
                }),
            },
        );
        let json = serde_json::to_string(&with_notice).expect("serializes");
        assert!(
            json.contains(r#""notice":{"kind":"cwd_reset","dir":"/tmp/proj"}"#),
            "the structured shape rides the line: {json}"
        );
        let parsed: Event = serde_json::from_str(&json).expect("parses");
        assert_eq!(
            parsed.kind, with_notice.kind,
            "the notice survives the round trip"
        );
        let without_notice = event(
            2,
            EventKind::ToolResult {
                call_id: "call-2".to_owned(),
                ok: true,
                tool_name: Some("bash".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: ToolResultRef::Inline("out".to_owned()),
                duration_ms: None,
                notice: None,
            },
        );
        let json = serde_json::to_string(&without_notice).expect("serializes");
        assert!(
            !json.contains("notice"),
            "None serializes nothing (the duration_ms discipline): {json}"
        );
        // A v28-era line carries no notice field; the default fills it.
        let legacy = r#"{"seq":1,"ts":"2026-01-01T00:00:00Z","turn_id":"t","kind":{"type":"tool_result","call_id":"call-3","ok":true,"budget_kind":"inline","reference":"out"}}"#;
        let parsed: Event = serde_json::from_str(legacy).expect("v28-era line parses");
        assert!(
            matches!(&parsed.kind, EventKind::ToolResult { notice: None, .. }),
            "the field defaults to None on old lines"
        );
    }

    #[test]
    fn test_user_prompt_ide_summary_is_additive_and_absent_by_default() {
        // REQ-SHADOW-049-PILL: `ide_summary` is the one-line dim digest the
        // timeline renders under the operator's own words. It is an ADDITIVE
        // field (serde default + skip_if_empty), so three facts must hold:
        // an empty digest serializes no key (pre-pill sessions stay
        // byte-identical), a v34-era line deserializes to empty, and a
        // populated digest roundtrips verbatim.
        let plain = EventKind::UserPrompt {
            text: "hi".to_owned(),
            display_text: String::new(),
            ide_summary: String::new(),
            images: Vec::new(),
        };
        let json = serde_json::to_string(&plain).expect("serializes");
        assert!(
            !json.contains("ide_summary") && !json.contains("display_text"),
            "the plain form grows no keys: {json}"
        );

        // A v34-era line (no ide_summary) reads back with an empty digest.
        let legacy = r#"{"type":"user_prompt","text":"hi"}"#;
        let parsed: EventKind = serde_json::from_str(legacy).expect("v34-era line parses");
        let EventKind::UserPrompt { ide_summary, .. } = &parsed else {
            panic!("parsed as user_prompt");
        };
        assert!(
            ide_summary.is_empty(),
            "the digest defaults to empty on old lines"
        );

        // A populated digest survives the roundtrip byte-for-byte.
        let with_digest = EventKind::UserPrompt {
            text: "hi".to_owned(),
            display_text: String::new(),
            ide_summary: "⧉ main.rs 第 10-21 行 · 12 行".to_owned(),
            images: Vec::new(),
        };
        let json = serde_json::to_string(&with_digest).expect("serializes");
        assert!(json.contains(r#""ide_summary""#), "{json}");
        let back: EventKind = serde_json::from_str(&json).expect("roundtrips");
        assert_eq!(back, with_digest);
    }

    #[test]
    fn test_tool_result_notice_display_text_is_the_shared_wording() {
        // REQ-SHADOW-036 revision (review fixes): the display wording is
        // single-sourced here — the core textual twin, the TUI notice row,
        // and the WebUI source-assertion pin all derive from this string.
        let notice = ToolResultNotice::CwdReset {
            dir: "/tmp/proj".to_owned(),
        };
        assert_eq!(
            notice.display_text(),
            "Shell cwd was reset to /tmp/proj",
            "the shared wording renders the reset dir verbatim"
        );
    }

    #[test]
    fn test_tool_result_ref_image_roundtrip_and_summary() {
        // Contract 181: the untagged enum distinguishes the three forms by
        // shape — a plain string stays Inline, a `path` object stays
        // Spilled, and a `type:"image"` object lands on the Image variant.
        // The display summary carries the byte length, never the payload.
        let image = ToolResultRef::Image {
            kind: ImageRefKind::Image,
            media_type: "image/png".to_owned(),
            data: "aGVsbG8=".to_owned(),
            text: String::new(),
            width: Some(1661),
            height: Some(986),
        };
        let json = serde_json::to_string(&image).unwrap_or_default();
        assert!(
            json.contains(r#""type":"image""#) && json.contains(r#""media_type":"image/png""#),
            "wire shape: {json}"
        );
        let back: ToolResultRef = serde_json::from_str(&json).unwrap_or_else(|e| {
            panic!("image roundtrip failed: {e}");
        });
        assert_eq!(back, image);
        assert_eq!(ToolResultRef::Inline("ok".to_owned()).display_text(), "ok");
        assert_eq!(
            ToolResultRef::Spilled {
                path: "file:///tmp/x".to_owned()
            }
            .display_text(),
            "[result spilled to file:///tmp/x]"
        );
        assert_eq!(
            image.display_text(),
            "[image image/png 8 bytes]",
            "summary carries byte length, never base64"
        );
        assert!(image.as_image().is_some());
        assert!(image.as_inline().is_none());
        assert!(!image.is_spilled());
    }

    #[test]
    fn test_consolidate_reasoning_deltas_single_line() {
        // Three contiguous reasoning fragments collapse to one
        // whole-block line with order-preserving concatenation
        // (contract 155).
        let batch = [
            event(
                1,
                EventKind::ReasoningDelta {
                    text: "The".to_owned(),
                },
            ),
            event(
                2,
                EventKind::ReasoningDelta {
                    text: " user".to_owned(),
                },
            ),
            event(
                3,
                EventKind::ReasoningDelta {
                    text: " asks".to_owned(),
                },
            ),
        ];
        let out = consolidate_deltas(&batch);
        assert_eq!(kinds(&out), vec!["reasoning_text"]);
        assert_eq!(
            out[0].kind,
            EventKind::ReasoningText {
                text: "The user asks".to_owned()
            }
        );
        // Envelope comes from the run's FIRST event.
        assert_eq!(out[0].seq, 1);
        assert_eq!(out[0].turn_id, "turn-1");
    }

    #[test]
    fn test_consolidate_text_deltas_single_line() {
        // Same-branch text fragments collapse to one assistant_text line
        // carrying the branch index (contract 155).
        let batch = [
            event(
                1,
                EventKind::TextDelta {
                    index: 0,
                    text: "你好".to_owned(),
                },
            ),
            event(
                2,
                EventKind::TextDelta {
                    index: 0,
                    text: "，".to_owned(),
                },
            ),
            event(
                3,
                EventKind::TextDelta {
                    index: 0,
                    text: "世界".to_owned(),
                },
            ),
        ];
        let out = consolidate_deltas(&batch);
        assert_eq!(kinds(&out), vec!["assistant_text"]);
        assert_eq!(
            out[0].kind,
            EventKind::AssistantText {
                index: 0,
                text: "你好，世界".to_owned()
            }
        );
    }

    #[test]
    fn test_consolidate_tool_call_breaks_run() {
        // Any non-delta event cuts the run: the two text fragments stay
        // on their own lines around the tool call (contract 155).
        let batch = [
            event(
                1,
                EventKind::TextDelta {
                    index: 0,
                    text: "a".to_owned(),
                },
            ),
            event(
                2,
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::Value::Null,
                },
            ),
            event(
                3,
                EventKind::TextDelta {
                    index: 0,
                    text: "b".to_owned(),
                },
            ),
        ];
        let out = consolidate_deltas(&batch);
        assert_eq!(
            kinds(&out),
            vec!["assistant_text", "tool_call", "assistant_text"]
        );
        assert_eq!(
            out[0].kind,
            EventKind::AssistantText {
                index: 0,
                text: "a".to_owned()
            }
        );
        assert_eq!(
            out[2].kind,
            EventKind::AssistantText {
                index: 0,
                text: "b".to_owned()
            }
        );
    }

    #[test]
    fn test_consolidate_index_change_breaks_run() {
        // An index that neither repeats the head nor continues the
        // fragment sequence cuts the run: each piece keeps its own index
        // and text (contract 155). The ascending 0→1 pair is production
        // shape (the live driver numbers fragments increasingly) and
        // merges; a regression (2→1) or a jump (0→5) does not.
        let batch = [
            event(
                1,
                EventKind::TextDelta {
                    index: 0,
                    text: "a".to_owned(),
                },
            ),
            event(
                2,
                EventKind::TextDelta {
                    index: 1,
                    text: "b".to_owned(),
                },
            ),
        ];
        let out = consolidate_deltas(&batch);
        assert_eq!(kinds(&out), vec!["assistant_text"]);
        assert_eq!(
            out[0].kind,
            EventKind::AssistantText {
                index: 0,
                text: "ab".to_owned()
            }
        );
        let batch = [
            event(
                1,
                EventKind::TextDelta {
                    index: 2,
                    text: "a".to_owned(),
                },
            ),
            event(
                2,
                EventKind::TextDelta {
                    index: 1,
                    text: "b".to_owned(),
                },
            ),
        ];
        let out = consolidate_deltas(&batch);
        assert_eq!(kinds(&out), vec!["assistant_text", "assistant_text"]);
        let batch = [
            event(
                1,
                EventKind::TextDelta {
                    index: 0,
                    text: "a".to_owned(),
                },
            ),
            event(
                2,
                EventKind::TextDelta {
                    index: 5,
                    text: "b".to_owned(),
                },
            ),
        ];
        let out = consolidate_deltas(&batch);
        assert_eq!(kinds(&out), vec!["assistant_text", "assistant_text"]);
    }

    #[test]
    fn test_consolidate_single_delta_passthrough_shape() {
        // A lone reasoning delta still becomes the whole-block form —
        // the projection is shape-stable for any run length (contract 155).
        let batch = [event(
            1,
            EventKind::ReasoningDelta {
                text: "x".to_owned(),
            },
        )];
        let out = consolidate_deltas(&batch);
        assert_eq!(kinds(&out), vec!["reasoning_text"]);
        assert_eq!(
            out[0].kind,
            EventKind::ReasoningText {
                text: "x".to_owned()
            }
        );
    }

    #[test]
    fn test_consolidate_non_delta_batch_untouched() {
        // A batch with no deltas passes through event-for-event; no empty
        // merged line appears (contract 155).
        let batch = [
            event(
                1,
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::Value::Null,
                },
            ),
            event(
                2,
                EventKind::UserPrompt {
                    text: "hi".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
        ];
        let out = consolidate_deltas(&batch);
        assert_eq!(out, batch);
    }

    #[test]
    fn test_consolidate_preserves_turn_usage_line() {
        // The provider-truth usage row rides the projection untouched —
        // one line, same three counts (contracts 150/155), and the
        // contract-190 diagnostic fields (exclusion flags + prefix
        // fingerprint) ride it verbatim too: the persistence projection
        // must never strip what resume-side rebuild consumes.
        let usage = EventKind::TurnUsage {
            prompt_cache_hit_tokens: 7,
            prompt_cache_miss_tokens: 3,
            completion_tokens: 5,
            is_first: true,
            is_post_compact: false,
            prefix: TurnPrefixFingerprint {
                system_prompt: 11,
                tool_schema: 22,
                latches: 33,
                conversation: 44,
                model: "deepseek-v4-flash".to_owned(),
            },
        };
        let batch = [
            event(
                1,
                EventKind::ReasoningDelta {
                    text: "t".to_owned(),
                },
            ),
            event(2, usage.clone()),
        ];
        let out = consolidate_deltas(&batch);
        assert_eq!(kinds(&out), vec!["reasoning_text", "turn_usage"]);
        assert_eq!(out[1].kind, usage);
    }

    #[test]
    fn test_consolidate_scales_thousand_deltas_to_single_line() {
        // One thousand same-source reasoning fragments collapse to ONE
        // line — the user's 12,920-delta session shape converges from
        // O(delta) lines to O(block) lines (contract 155).
        let batch: Vec<Event> = (0..1000)
            .map(|i| {
                event(
                    u64::try_from(i).unwrap_or(u64::MAX) + 1,
                    EventKind::ReasoningDelta {
                        text: "w".to_owned(),
                    },
                )
            })
            .collect();
        let out = consolidate_deltas(&batch);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].kind,
            EventKind::ReasoningText {
                text: "w".repeat(1000)
            }
        );
    }

    #[test]
    fn test_consolidate_idempotent() {
        // Feeding the projection its own output changes nothing — the
        // whole-block forms are not re-merged and no duplication appears
        // (contract 155).
        let batch = [
            event(
                1,
                EventKind::ReasoningDelta {
                    text: "a".to_owned(),
                },
            ),
            event(
                2,
                EventKind::ReasoningDelta {
                    text: "b".to_owned(),
                },
            ),
            event(
                3,
                EventKind::TextDelta {
                    index: 0,
                    text: "c".to_owned(),
                },
            ),
            event(
                4,
                EventKind::ToolCall {
                    call_id: "c1".to_owned(),
                    tool_name: "bash".to_owned(),
                    arguments: serde_json::Value::Null,
                },
            ),
        ];
        let once = consolidate_deltas(&batch);
        let twice = consolidate_deltas(&once);
        assert_eq!(once, twice);
    }

    #[test]
    fn test_consolidated_jsonl_physical_line_shape() {
        // The merged event serializes to one JSON line: seq/ts/turn_id
        // envelope + kind object, snake_case tag, whole text, and no bare
        // newline inside the line (contract 155).
        let batch = [
            event(
                1,
                EventKind::ReasoningDelta {
                    text: "第一段".to_owned(),
                },
            ),
            event(
                2,
                EventKind::ReasoningDelta {
                    text: " second".to_owned(),
                },
            ),
        ];
        let out = consolidate_deltas(&batch);
        let line = serde_json::to_string(&out[0]).unwrap_or_default();
        assert!(line.starts_with(r#"{"seq":1,"ts":"#), "seq first: {line}");
        assert!(line.contains(r#""turn_id":"turn-1""#));
        assert!(line.contains(r#""kind":{"type":"reasoning_text""#));
        assert!(line.contains("第一段 second"));
        assert!(!line.contains('\n'), "one physical line, no bare newline");
    }

    #[test]
    fn test_consolidate_for_version_keeps_old_vocabulary() {
        // Version-aware projection (contract 155 review fix): a pre-v6
        // header downgrades the whole-block forms to one complete-text
        // delta line each — same merge, old vocabulary — while a v6
        // header keeps them. Nothing else changes shape.
        let batch = [
            event(
                1,
                EventKind::ReasoningDelta {
                    text: "a".to_owned(),
                },
            ),
            event(
                2,
                EventKind::ReasoningDelta {
                    text: "b".to_owned(),
                },
            ),
            event(
                3,
                EventKind::TextDelta {
                    index: 0,
                    text: "c".to_owned(),
                },
            ),
            event(
                4,
                EventKind::TurnUsage {
                    prompt_cache_hit_tokens: 1,
                    prompt_cache_miss_tokens: 2,
                    completion_tokens: 3,
                    is_first: false,
                    is_post_compact: false,
                    prefix: TurnPrefixFingerprint::default(),
                },
            ),
        ];
        let v6 = consolidate_deltas_for_version(&batch, 6);
        assert_eq!(
            kinds(&v6),
            vec!["reasoning_text", "assistant_text", "turn_usage"]
        );
        let v5 = consolidate_deltas_for_version(&batch, 5);
        assert_eq!(
            kinds(&v5),
            vec!["reasoning_delta", "text_delta", "turn_usage"]
        );
        assert_eq!(
            v5[0].kind,
            EventKind::ReasoningDelta {
                text: "ab".to_owned()
            }
        );
        assert_eq!(
            v5[1].kind,
            EventKind::TextDelta {
                index: 0,
                text: "c".to_owned()
            }
        );
        // The head envelope survives the downgrade (first event of the
        // run), and idempotence holds for a fixed header version.
        assert_eq!(v5[0].seq, 1);
        assert_eq!(consolidate_deltas_for_version(&v5, 5), v5);
    }

    #[test]
    fn test_consolidate_for_version_omits_newer_vocabulary() {
        // Pass 3 (contract 184 F9): kinds the destination header predates
        // ENTIRELY are omitted — never written foreign. The hook runtime
        // records (v9 HookFailed, v10 HookContextInjected) vanish from a
        // v8 file instead of landing as lines its schema never defined
        // (an old reader would Corrupt); a v9 header keeps HookFailed but
        // drops HookContextInjected; the current version keeps both.
        let batch = [
            event(
                1,
                EventKind::HookFailed {
                    hook: "hooks.pre_tool_use".to_owned(),
                    event: "pre_tool_use".to_owned(),
                    reason: "non-zero exit 7".to_owned(),
                },
            ),
            event(
                2,
                EventKind::HookContextInjected {
                    hook: "hooks.user_prompt_submit".to_owned(),
                    event: "user_prompt_submit".to_owned(),
                    content: "<system-reminder>x</system-reminder>".to_owned(),
                },
            ),
            event(
                3,
                EventKind::TurnUsage {
                    prompt_cache_hit_tokens: 1,
                    prompt_cache_miss_tokens: 2,
                    completion_tokens: 3,
                    is_first: false,
                    is_post_compact: false,
                    prefix: TurnPrefixFingerprint::default(),
                },
            ),
        ];
        let v8 = consolidate_deltas_for_version(&batch, 8);
        assert_eq!(kinds(&v8), vec!["turn_usage"]);
        let v9 = consolidate_deltas_for_version(&batch, 9);
        assert_eq!(kinds(&v9), vec!["hook_failed", "turn_usage"]);
        let v10 = consolidate_deltas_for_version(&batch, 10);
        assert_eq!(
            kinds(&v10),
            vec!["hook_failed", "hook_context_injected", "turn_usage"]
        );
    }

    #[test]
    fn test_consolidate_for_version_omits_newer_vocabulary_pre_v6() {
        // Contract 184 批2修订 (third-party review PR-1): the omission pass
        // covers EVERY return path. A pre-v6 header previously fell through
        // pass 2 WITHOUT the min_session_version filter — HookFailed(9),
        // LuaRunReport(27) etc. landed as foreign lines an old reader
        // Corrupts on (exactly the face F9 exists to prevent).
        let batch = [
            event(
                1,
                EventKind::HookFailed {
                    hook: "hooks.pre_tool_use".to_owned(),
                    event: "pre_tool_use".to_owned(),
                    reason: "non-zero exit 7".to_owned(),
                },
            ),
            event(
                2,
                EventKind::AssistantText {
                    index: 0,
                    text: "whole block".to_owned(),
                },
            ),
            event(
                3,
                EventKind::TurnUsage {
                    prompt_cache_hit_tokens: 1,
                    prompt_cache_miss_tokens: 2,
                    completion_tokens: 3,
                    is_first: false,
                    is_post_compact: false,
                    prefix: TurnPrefixFingerprint::default(),
                },
            ),
        ];
        let v5 = consolidate_deltas_for_version(&batch, 5);
        assert_eq!(
            kinds(&v5),
            vec!["text_delta", "turn_usage"],
            "the v9 kind is omitted while the v1 kinds survive the downgrade"
        );
        assert_eq!(
            v5[0].kind,
            EventKind::TextDelta {
                index: 0,
                text: "whole block".to_owned()
            },
            "pass 2's whole-block downgrade still runs"
        );
    }

    #[test]
    fn test_min_session_version_exhaustive_arms() {
        // The 2026-09-22 review fix: the `_ => 1` fallback is banned. A new
        // EventKind variant without an arm would silently count as v1
        // vocabulary and be written into any old-header file — the exact
        // Corrupt-on-old-reader face the omission pass (contract 184 F9)
        // exists to prevent. `type_name` gets its exhaustiveness from the
        // compiler; this face is pinned by source structure.
        let source = include_str!("event.rs");
        let start = source
            .find("pub fn min_session_version")
            .expect("min_session_version lives in event.rs");
        let rest = &source[start..];
        let end = rest
            .find("\n    ///")
            .expect("the next item's doc comment ends the function");
        let body = &rest[..end];
        assert!(
            !body.contains("_ =>"),
            "min_session_version must stay an exhaustive match (no `_` fallback)"
        );
    }

    #[test]
    fn test_min_session_version_pins_vocabulary_gates() {
        // The whole-block kinds are v6 vocabulary; the summary-bearing
        // Compaction is v7 (contract 027 revision); everything else has
        // been present since the first versioned file.
        assert_eq!(
            EventKind::ReasoningText {
                text: String::new()
            }
            .min_session_version(),
            6
        );
        assert_eq!(
            EventKind::AssistantText {
                index: 0,
                text: String::new()
            }
            .min_session_version(),
            6
        );
        assert_eq!(
            EventKind::Compaction {
                reason: String::new(),
                strategy: String::new(),
                tokens_before: 0,
                tokens_after: 0,
                summary: Some(String::new()),
                mode: None,
                pivot_seq: None,
                cleared: None,
            }
            .min_session_version(),
            7
        );
        assert_eq!(
            EventKind::ReasoningDelta {
                text: String::new()
            }
            .min_session_version(),
            1
        );
        assert_eq!(
            EventKind::TextDelta {
                index: 0,
                text: String::new()
            }
            .min_session_version(),
            1
        );
        // Contract 181: an image-bearing tool result is v8 vocabulary; a
        // text-only tool result stays v1.
        assert_eq!(
            EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: String::new(),
                ok: true,
                tool_name: None,
                budget_kind: None,
                reference: ToolResultRef::Image {
                    kind: ImageRefKind::Image,
                    media_type: "image/png".to_owned(),
                    data: String::new(),
                    text: String::new(),
                    width: None,
                    height: None,
                },
            }
            .min_session_version(),
            8
        );
        assert_eq!(
            EventKind::ToolResult {
                notice: None,
                call_id: String::new(),
                ok: true,
                tool_name: None,
                budget_kind: None,
                duration_ms: None,
                reference: ToolResultRef::Inline(String::new()),
            }
            .min_session_version(),
            1
        );
        // Contract 193: a file checkpoint is v15 vocabulary — writing into
        // a pre-v15 header file omits the line (downgrade discipline).
        assert_eq!(
            EventKind::FileCheckpoint {
                source: FILE_CHECKPOINT_SOURCE_TURN.to_owned(),
                files: Vec::new(),
            }
            .min_session_version(),
            15
        );
    }

    #[test]
    fn test_session_version6_registration_and_roundtrip() {
        // v6 pinned the constant at the time; contract 181 moves it to 8
        // (image tool results), contract 184 to 9 (the hook_failed record)
        // and to 10 (the hook additional-context record), contract 187 to
        // 11 (subagent observability), review fix 187-F23 to 12 (the
        // usage kind loses its duplicate attribution fields), contract
        // 190 to 13 (cache observability: the cache_break_alert kind and
        // the turn_usage diagnostic fields), contract 192 to 14 (the
        // resume-surface metadata kinds), contract 193 to 15 (the
        // file-checkpoint kind), contract 199 to 16 (the partial-compact
        // mode/pivot fields), contract 204 to 17 (the turn-boundary
        // lsp_diagnostics_injected kind) and contract 204's 2026-09-17
        // revision to 18 (the additive summary/preview fields on the same
        // kind), contract 205 to 19 (the startup_profile header field),
        // contract 187's 2026-09-18 fan-out attribution revision to 20
        // (the additive parent_call_id field on EventOrigin), contract
        // 216 to 21 (the `stream_retried` mid-stream retry face) and
        // contract 219 to 22 (the `tool_call_started` per-call start face)
        // and contract 217 to 23 (the `skill_activated` / `skill_tool_denied`
        // activation-boundary faces) and REQ-SHADOW-036 to 29 (the additive
        // `tool_result` `notice` field) and REQ-SHADOW-041 to 30 (the
        // `hook_rewake` asyncrewake completion kind).
        // Whole-block
        // kinds roundtrip
        // through serde snake_case tagging. The migration registry lives
        // in shadow-contract (checked there — protocol has no internal
        // dependencies).
        assert_eq!(crate::CURRENT_SESSION_VERSION, 36);
        // The IDE-digest constant names the vintage that introduced the
        // additive `user_prompt` `ide_summary` field (REQ-SHADOW-049-PILL)
        // and must never drift from this bump.
        assert_eq!(crate::SESSION_VERSION_IDE_SUMMARY, 35);
        // The tool-result notice constant names the vintage that introduced
        // the additive `tool_result` `notice` field (REQ-SHADOW-036) and
        // must never drift from this bump.
        assert_eq!(crate::SESSION_VERSION_TOOL_RESULT_NOTICE, 29);
        // The asyncrewake completion constant names the vintage that
        // introduced the `hook_rewake` kind (REQ-SHADOW-041) and must never
        // drift from this bump.
        assert_eq!(crate::SESSION_VERSION_HOOK_REWAKE, 30);
        // The diagnostics-rebuild gate constant rides the same pin (contract
        // 190 Phase 4 review fix): it names the vintage that introduced the
        // turn_usage diagnostic fields and must never drift from this bump.
        assert_eq!(crate::SESSION_VERSION_TURN_USAGE_DIAGNOSTICS, 13);
        // The resume-surface constant names the vintage that introduced the
        // title / clean-close metadata kinds (contract 192).
        assert_eq!(crate::SESSION_VERSION_RESUME_SURFACE, 14);
        // The checkpoint constant names the vintage that introduced the
        // file_checkpoint kind (contract 193).
        assert_eq!(crate::SESSION_VERSION_FILE_CHECKPOINT, 15);
        for kind in [
            EventKind::ReasoningText {
                text: "thought".to_owned(),
            },
            EventKind::AssistantText {
                index: 0,
                text: "reply".to_owned(),
            },
            EventKind::SessionTitleSet {
                title: "fix login bug".to_owned(),
                source: TITLE_SOURCE_USER.to_owned(),
            },
            EventKind::SessionTitleSet {
                title: "Investigate flaky test".to_owned(),
                source: TITLE_SOURCE_AUTO.to_owned(),
            },
            EventKind::SessionClosed {
                reason: CLOSE_REASON_QUIT.to_owned(),
            },
            EventKind::StreamRetried {
                attempt: 1,
                max_retries: 3,
            },
            EventKind::ToolCallStarted {
                call_id: "call_1".to_owned(),
                tool_name: "bash".to_owned(),
            },
        ] {
            let event = event(1, kind.clone());
            let json = serde_json::to_string(&event).unwrap_or_default();
            let tag = event.kind.type_name();
            assert!(json.contains(&format!(r#""type":"{tag}""#)), "{json}");
            let back: Event = serde_json::from_str(&json)
                .unwrap_or_else(|e| panic!("roundtrip failed for {tag}: {e}"));
            assert_eq!(back.kind, kind);
        }
    }

    #[test]
    fn test_tool_call_started_wire_shape() {
        // Contract 219: the start record's wire face — the inner tag, the
        // two identity fields, and the v22 vocabulary floor. The paired
        // duration rides `tool_result`: serialized when the call executed,
        // absent (never a key) when it did not.
        let record = event(
            1,
            EventKind::ToolCallStarted {
                call_id: "call_9".to_owned(),
                tool_name: "glob".to_owned(),
            },
        );
        let json = serde_json::to_string(&record).expect("serializes");
        assert!(json.contains(r#""type":"tool_call_started""#), "{json}");
        assert!(json.contains(r#""call_id":"call_9""#), "{json}");
        assert!(json.contains(r#""tool_name":"glob""#), "{json}");
        assert_eq!(record.kind.min_session_version(), 22);

        let executed = event(
            2,
            EventKind::ToolResult {
                notice: None,
                call_id: "call_9".to_owned(),
                ok: true,
                tool_name: Some("glob".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: ToolResultRef::Inline("out".to_owned()),
                duration_ms: Some(1500),
            },
        );
        let json = serde_json::to_string(&executed).expect("serializes");
        assert!(json.contains(r#""duration_ms":1500"#), "{json}");

        let refused = event(
            3,
            EventKind::ToolResult {
                notice: None,
                call_id: "call_9".to_owned(),
                ok: false,
                tool_name: None,
                budget_kind: Some("error".to_owned()),
                reference: ToolResultRef::Inline("denied".to_owned()),
                duration_ms: None,
            },
        );
        let json = serde_json::to_string(&refused).expect("serializes");
        assert!(!json.contains("duration_ms"), "{json}");
    }

    #[test]
    fn test_compaction_summary_field_version_gate_and_backcompat() {
        // Contract 027 revision: a summary-bearing Compaction is a v7 shape
        // (min_session_version 7); a summary-less one serializes exactly
        // like the v1..=6 shape and reads back from a v6 line with the
        // field missing.
        let with_body = EventKind::Compaction {
            reason: "manual".to_owned(),
            strategy: "full".to_owned(),
            tokens_before: 100,
            tokens_after: 20,
            summary: Some("the conversation".to_owned()),
            mode: None,
            pivot_seq: None,
            cleared: None,
        };
        let without_body = EventKind::Compaction {
            reason: "time".to_owned(),
            strategy: "micro".to_owned(),
            tokens_before: 10,
            tokens_after: 8,
            summary: None,
            mode: None,
            pivot_seq: None,
            cleared: None,
        };
        assert_eq!(with_body.min_session_version(), 7);
        assert_eq!(without_body.min_session_version(), 1);
        // The summary accessor is the single read path.
        assert_eq!(with_body.compaction_summary(), Some("the conversation"));
        assert_eq!(without_body.compaction_summary(), None);
        // A summary-bearing line round-trips; the JSON carries the field.
        let event = event(3, with_body.clone());
        let json = serde_json::to_string(&event).unwrap_or_default();
        assert!(json.contains(r#""summary":"the conversation""#), "{json}");
        let back: Event = serde_json::from_str(&json).expect("roundtrip");
        assert_eq!(back.kind, with_body);
        // A v6 line without the summary field reads as `None` (serde
        // default) — old files stay readable.
        let v6_line = r#"{"seq":1,"ts":"2026-08-14T00:00:00Z","turn_id":"compact-1","kind":{"type":"compaction","reason":"manual","strategy":"full","tokens_before":100,"tokens_after":20}}"#;
        let old: Event = serde_json::from_str(v6_line).expect("v6 compaction line reads");
        assert!(matches!(
            old.kind,
            EventKind::Compaction { summary: None, .. }
        ));
        assert_eq!(old.kind.compaction_summary(), None);
        // Summary-bearing Compaction events enter the audit projection.
        assert!(with_body.is_audit_event());
    }

    #[test]
    fn test_partial_mode_field_version_gate_and_backcompat() {
        // Contract 199: the mode/pivot pair is v16 vocabulary. A
        // mode-bearing round gates at 16; a full round (both fields `None`)
        // serializes byte-identically to the pre-v16 shape and a v15 line
        // without the fields reads through the serde defaults as the full
        // mode.
        let partial_from = EventKind::Compaction {
            reason: "manual".to_owned(),
            strategy: "full".to_owned(),
            tokens_before: 500,
            tokens_after: 120,
            summary: Some("kept prefix + tail summary".to_owned()),
            mode: Some("from".to_owned()),
            pivot_seq: Some(37),
            cleared: None,
        };
        let partial_up_to = EventKind::Compaction {
            reason: "manual".to_owned(),
            strategy: "full".to_owned(),
            tokens_before: 500,
            tokens_after: 120,
            summary: Some("head summary + kept tail".to_owned()),
            mode: Some("up_to".to_owned()),
            pivot_seq: Some(37),
            cleared: None,
        };
        let full = EventKind::Compaction {
            reason: "manual".to_owned(),
            strategy: "full".to_owned(),
            tokens_before: 500,
            tokens_after: 120,
            summary: Some("the conversation".to_owned()),
            mode: None,
            pivot_seq: None,
            cleared: None,
        };
        assert_eq!(partial_from.min_session_version(), 16);
        assert_eq!(partial_up_to.min_session_version(), 16);
        assert_eq!(full.min_session_version(), 7);
        // The accessors are the single read path: a missing field reads as
        // the full mode, never a hand-rolled unwrap_or at the consumer.
        assert_eq!(partial_from.compaction_mode(), "from");
        assert_eq!(partial_from.compaction_pivot_seq(), Some(37));
        assert_eq!(partial_up_to.compaction_mode(), "up_to");
        assert_eq!(full.compaction_mode(), "full");
        assert_eq!(full.compaction_pivot_seq(), None);
        // A full round carries NO mode keys on the wire (v15-identical
        // bytes); a partial round carries both.
        let full_json = serde_json::to_string(&event(1, full.clone())).unwrap_or_default();
        assert!(!full_json.contains("\"mode\""), "{full_json}");
        assert!(!full_json.contains("\"pivot_seq\""), "{full_json}");
        let partial_json =
            serde_json::to_string(&event(2, partial_from.clone())).unwrap_or_default();
        assert!(partial_json.contains(r#""mode":"from""#), "{partial_json}");
        assert!(partial_json.contains(r#""pivot_seq":37"#), "{partial_json}");
        // A v15 line (no mode/pivot keys) reads as the full mode.
        let v15_line = r#"{"seq":1,"ts":"2026-08-14T00:00:00Z","turn_id":"compact-1","kind":{"type":"compaction","reason":"manual","strategy":"full","tokens_before":100,"tokens_after":20,"summary":"old"}}"#;
        let old: Event = serde_json::from_str(v15_line).expect("v15 compaction line reads");
        assert_eq!(old.kind.compaction_mode(), "full");
        assert_eq!(old.kind.compaction_pivot_seq(), None);
    }

    // Contract 180 revision (2026-09-03 audit-in decision): the dream
    // lifecycle enters the audit projection through the single-source gate.
    // The projection-arm agreement is asserted on the shadow-audit side
    // (audit depends on protocol, never the reverse).
    #[test]
    fn test_hook_failed_min_session_version() {
        // Contract 184 F4: the hook-failure record is v9 vocabulary and
        // enters the audit projection — an operator-facing execution fact
        // from outside the permission gate and the sandbox.
        let kind = EventKind::HookFailed {
            hook: "hooks.pre_tool_use".to_owned(),
            event: "pre_tool_use".to_owned(),
            reason: "non-zero exit 7".to_owned(),
        };
        assert_eq!(kind.min_session_version(), 9);
        assert!(kind.is_audit_event());
        assert_eq!(kind.type_name(), "hook_failed");
        // The kind roundtrips through serde snake_case.
        let event = Event {
            seq: 1,
            ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch"),
            turn_id: "turn-1".to_owned(),
            kind,
            origin: None,
        };
        let line = serde_json::to_string(&event).expect("serializes");
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        assert_eq!(back, event);
    }

    #[test]
    fn test_dream_events_are_audit_events() {
        let started = EventKind::DreamStarted {
            trigger: "manual".to_owned(),
        };
        let finished = EventKind::DreamFinished {
            ok: true,
            summary: "merged 2 topics".to_owned(),
        };
        assert!(started.is_audit_event(), "DreamStarted is audited");
        assert!(finished.is_audit_event(), "DreamFinished is audited");
    }

    // REQ-SHADOW-041: the asyncrewake completion record is v30 vocabulary,
    // audit-in, and roundtrips through serde snake_case tagging. The
    // projection-arm agreement is asserted on the shadow-audit side (audit
    // depends on protocol, never the reverse).
    #[test]
    fn test_hook_rewake_event_version_gate() {
        let blocking = EventKind::HookRewake {
            hook: "hooks.session_start".to_owned(),
            event: "session_start".to_owned(),
            outcome: "failed: exit 2".to_owned(),
            blocking: true,
            output: Some("background failure detail".to_owned()),
        };
        assert_eq!(blocking.min_session_version(), 30);
        assert_eq!(crate::SESSION_VERSION_HOOK_REWAKE, 30);
        assert_eq!(crate::CURRENT_SESSION_VERSION, 36);
        assert_eq!(blocking.type_name(), "hook_rewake");
        assert!(blocking.is_audit_event());
        // A silent (non-blocking) completion is the same vocabulary — the
        // blocking bit only decides whether the HOST wakes the agent.
        let silent = EventKind::HookRewake {
            hook: "hooks.post_tool_use".to_owned(),
            event: "post_tool_use".to_owned(),
            outcome: "ok".to_owned(),
            blocking: false,
            output: None,
        };
        assert_eq!(silent.min_session_version(), 30);
        assert!(silent.is_audit_event());
    }

    #[test]
    fn test_hook_rewake_event_wire_roundtrip() {
        // Both field shapes roundtrip: the fully-populated record and the
        // output-less one (the wire omits nothing — `output` is a plain
        // Option serialized as null when absent).
        for kind in [
            EventKind::HookRewake {
                hook: "hooks.pre_tool_use".to_owned(),
                event: "pre_tool_use".to_owned(),
                outcome: "ok".to_owned(),
                blocking: true,
                output: Some("decision=blocked".to_owned()),
            },
            EventKind::HookRewake {
                hook: "hooks.post_tool_use".to_owned(),
                event: "post_tool_use".to_owned(),
                outcome: "timeout after 30s".to_owned(),
                blocking: false,
                output: None,
            },
        ] {
            let event = Event {
                seq: 7,
                ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch"),
                turn_id: "turn-1".to_owned(),
                kind,
                origin: None,
            };
            let line = serde_json::to_string(&event).expect("serializes");
            assert!(line.contains("\"hook_rewake\""), "{line}");
            let back: Event = serde_json::from_str(&line).expect("roundtrips");
            assert_eq!(back, event);
        }
    }

    #[test]
    fn test_lsp_diagnostics_injected_in_reminder_accessor() {
        // Contract 204: the new injection kind enters the single
        // dual-side accessor — outside it the projection/resume rebuild
        // would silently drop the body.
        let kind = EventKind::LspDiagnosticsInjected {
            server: "rust".to_owned(),
            content: "<new-diagnostics>The following new diagnostic issues were detected:\n\n/x.rs:\n  Error [Line 1:1] boom (rustc)\n</new-diagnostics>".to_owned(),
            summary: String::new(),
            preview: Vec::new(),
        };
        let text = kind
            .injected_reminder_text()
            .expect("the accessor covers the kind");
        assert!(text.contains("<new-diagnostics>"), "{text}");
        assert!(text.contains("Error [Line 1:1] boom"), "{text}");
        assert_eq!(kind.min_session_version(), 17);
        assert_eq!(kind.type_name(), "lsp_diagnostics_injected");
        // The kind roundtrips through serde snake_case tagging.
        let event = Event {
            seq: 1,
            ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch"),
            turn_id: "turn-1".to_owned(),
            kind,
            origin: None,
        };
        let line = serde_json::to_string(&event).expect("serializes");
        assert!(
            line.contains(r#""type":"lsp_diagnostics_injected""#),
            "{line}"
        );
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        assert_eq!(back, event);
    }

    #[test]
    fn test_lsp_diagnostics_injected_is_audit_event() {
        // Contract 204: harness-generated content the model received is
        // audit-visible (the same face 172/174/160 pin).
        let kind = EventKind::LspDiagnosticsInjected {
            server: "rust".to_owned(),
            content: "<new-diagnostics>x</new-diagnostics>".to_owned(),
            summary: String::new(),
            preview: Vec::new(),
        };
        assert!(kind.is_audit_event());
    }

    #[test]
    fn test_lsp_diagnostics_injected_event_carries_summary_preview() {
        // Contract 204 revision (wire v18): the TUI notice faces ride the
        // event — summary (severity counts + caps drops) and preview (the
        // first block lines, verbatim) roundtrip byte-stable beside the
        // untouched server/content pair.
        let preview = vec![
            "/a.rs:L1:1: [Error] boom (rustc)".to_owned(),
            "/b.rs:L2:1: [Warning] watch out".to_owned(),
        ];
        let event = Event {
            seq: 1,
            ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch"),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::LspDiagnosticsInjected {
                server: "rust".to_owned(),
                content: "<new-diagnostics>body</new-diagnostics>".to_owned(),
                summary: "1 error, 1 warning, 4 dropped by the caps".to_owned(),
                preview: preview.clone(),
            },
            origin: None,
        };
        let line = serde_json::to_string(&event).expect("serializes");
        assert!(line.contains(r#""summary":"1 error, 1 warning"#), "{line}");
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        match back.kind {
            EventKind::LspDiagnosticsInjected {
                server,
                summary,
                preview: back_preview,
                ..
            } => {
                assert_eq!(server, "rust");
                assert_eq!(summary, "1 error, 1 warning, 4 dropped by the caps");
                assert_eq!(back_preview, preview);
            }
            other => panic!("wrong kind: {other:?}"),
        }
    }

    #[test]
    fn test_lsp_wire_v18_deserializes_v17_diagnostics_event() {
        // Contract 204 revision back-compat: a v17-era line has no
        // summary/preview pair — the v18 reader fills the serde defaults
        // (empty), so old sessions resume and the TUI falls back to the
        // folded single-line notice.
        let v17_line = r#"{"seq":1,"ts":"2023-11-14T22:13:20Z","turn_id":"turn-1","kind":{"type":"lsp_diagnostics_injected","server":"rust","content":"<new-diagnostics>body</new-diagnostics>"}}"#;
        let back: Event = serde_json::from_str(v17_line).expect("v17 shape reads");
        match back.kind {
            EventKind::LspDiagnosticsInjected {
                server,
                content,
                summary,
                preview,
            } => {
                assert_eq!(server, "rust");
                assert_eq!(content, "<new-diagnostics>body</new-diagnostics>");
                assert!(summary.is_empty(), "summary defaults empty");
                assert!(preview.is_empty(), "preview defaults empty");
            }
            other => panic!("wrong kind: {other:?}"),
        }
    }

    // Contract 187: the origin attribution field and the subagent
    // observability kinds are v11 vocabulary, additive on every older line.

    #[test]
    fn test_origin_wire_v20_deserializes_v19_line() {
        // Fan-out attribution back-compat (wire v20): a v19-era origin has
        // no `parent_call_id` — the v20 reader fills the serde default
        // (None), so old sessions resume and presentation layers keep the
        // legacy FIFO row binding. The Some face serializes the key; the
        // None face omits it, so a v19 reader sees at most an unknown
        // field, which serde ignores.
        let v19_line = r#"{"seq":1,"ts":"2023-11-14T22:13:20Z","turn_id":"sub-1","kind":{"type":"subagent_start","agent_name":"reviewer","subagent_id":"sub-1","depth":1,"fingerprint":7},"origin":{"subagent_id":"sub-1","agent_name":"reviewer","depth":1}}"#;
        let back: Event = serde_json::from_str(v19_line).expect("v19 shape reads");
        let origin = back.origin.expect("origin present");
        assert_eq!(origin.parent_call_id, None, "the field defaults absent");
        let mut stamped = origin.clone();
        stamped.parent_call_id = Some("call-9".to_owned());
        let wire = serde_json::to_string(&stamped).expect("origin serializes");
        assert!(
            wire.contains("parent_call_id"),
            "Some carries the key: {wire}"
        );
        assert!(
            !serde_json::to_string(&origin)
                .expect("origin serializes")
                .contains("parent_call_id"),
            "None omits the key"
        );
    }

    fn v11_event(seq: u64, kind: EventKind, origin: Option<EventOrigin>) -> Event {
        Event {
            seq,
            ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch"),
            turn_id: "turn-1".to_owned(),
            kind,
            origin,
        }
    }

    #[test]
    fn test_origin_additive_serialization() {
        // A parent event carries no origin: the key never serializes, so a
        // pre-187 reader sees byte-identical lines.
        let parent = v11_event(
            1,
            EventKind::Steer {
                instruction: "go".to_owned(),
            },
            None,
        );
        let line = serde_json::to_string(&parent).expect("serializes");
        assert!(
            !line.contains("origin"),
            "a None origin must not serialize: {line}"
        );
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        assert_eq!(back.origin, None);
        assert_eq!(back, parent);

        // An origin-bearing event roundtrips with the full record.
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "general-purpose".to_owned(),
            depth: 1,
            parent_call_id: None,
        };
        let child = v11_event(
            2,
            EventKind::TextDelta {
                index: 0,
                text: "hi".to_owned(),
            },
            Some(origin),
        );
        let line = serde_json::to_string(&child).expect("serializes");
        assert!(
            line.contains("\"origin\""),
            "a Some origin always serializes: {line}"
        );
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        assert_eq!(back, child);
    }

    #[test]
    fn test_origin_absent_key_deserializes_none() {
        // A pre-v11 line (no origin key) reads back with origin = None —
        // the zero-migration compatibility face (contract 187).
        let legacy = r#"{"seq":1,"ts":"2023-11-14T22:13:20Z","turn_id":"turn-1","kind":{"type":"steer","instruction":"go"}}"#;
        let back: Event = serde_json::from_str(legacy).expect("reads");
        assert_eq!(back.origin, None);
        assert_eq!(
            back.kind,
            EventKind::Steer {
                instruction: "go".to_owned()
            }
        );
    }

    #[test]
    fn test_subagent_observability_kinds_v11() {
        // Review fix 187-F23: the usage kind is measurement-only — its
        // attribution lives on the envelope origin, so its shape is v12
        // while the cache guard stays v11 vocabulary.
        let usage = EventKind::SubagentUsage {
            prompt_cache_hit_tokens: 1_000,
            prompt_cache_miss_tokens: 200,
            completion_tokens: 350,
            rounds: 2,
            duration_ms: 4_500,
        };
        assert_eq!(usage.min_session_version(), 12);
        assert!(usage.is_audit_event());
        assert_eq!(usage.type_name(), "subagent_usage");

        let guard = EventKind::SubagentCacheGuard {
            agent_name: "reviewer".to_owned(),
            previous: 0xdead_beef,
            current: 0xfeed_face,
        };
        assert_eq!(guard.min_session_version(), 11);
        assert!(guard.is_audit_event());
        assert_eq!(guard.type_name(), "subagent_cache_guard");
    }

    #[test]
    fn test_persists_mid_turn_parent_events_unconditional() {
        // The contract-187 summary-persistence predicate (single source next
        // to is_audit_event / min_session_version): every parent event
        // (`None` origin) persists unconditionally.
        let parent_kinds = [
            EventKind::TurnStarted {
                model: "m".to_owned(),
                provider: "p".to_owned(),
            },
            EventKind::TextDelta {
                index: 0,
                text: "x".to_owned(),
            },
            EventKind::ReasoningDelta {
                text: "y".to_owned(),
            },
            EventKind::ToolCall {
                call_id: "c".to_owned(),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({}),
            },
            EventKind::ToolResult {
                notice: None,
                call_id: "c".to_owned(),
                ok: true,
                tool_name: Some("read".to_owned()),
                reference: ToolResultRef::Inline("ok".to_owned()),
                budget_kind: None,
                duration_ms: None,
            },
            EventKind::UserPrompt {
                text: "q".to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            EventKind::TurnUsage {
                prompt_cache_hit_tokens: 0,
                prompt_cache_miss_tokens: 0,
                completion_tokens: 0,
                is_first: false,
                is_post_compact: false,
                prefix: TurnPrefixFingerprint::default(),
            },
            // Contract 190: a parent-turn cache-break alert persists —
            // the resume replay must show the alert history.
            EventKind::CacheBreakAlert {
                from_hit_rate: 0.9,
                to_hit_rate: 0.1,
                drop_tokens: 4000,
                cause: "model changed".to_owned(),
            },
            EventKind::TurnCompleted {
                usage: None,
                failure: None,
            },
        ];
        for kind in &parent_kinds {
            assert!(
                kind.persists_mid_turn(None),
                "a parent {:?} always persists",
                kind.type_name()
            );
        }
    }

    #[test]
    fn test_persists_mid_turn_child_records_persist() {
        // Origin-bearing subagent lifecycle / usage / failure records
        // persist — the summary face the operator reads.
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: None,
        };
        let persisted_child_kinds = [
            EventKind::SubagentStart {
                subagent_id: "sub-1".to_owned(),
                agent_name: "worker".to_owned(),
                depth: 1,
                fingerprint: 42,
            },
            EventKind::SubagentStop {
                subagent_id: "sub-1".to_owned(),
                ok: true,
            },
            EventKind::SubagentUsage {
                prompt_cache_hit_tokens: 0,
                prompt_cache_miss_tokens: 0,
                completion_tokens: 0,
                rounds: 1,
                duration_ms: 0,
            },
            EventKind::SubagentCacheGuard {
                agent_name: "worker".to_owned(),
                previous: 0,
                current: 1,
            },
            // Contract 190: a subagent round shares the turn machinery,
            // so its cache-break alert persists like the usage rollup —
            // live-only would silently lose the child's break history.
            EventKind::CacheBreakAlert {
                from_hit_rate: 0.8,
                to_hit_rate: 0.2,
                drop_tokens: 2500,
                cause: "latch flipped".to_owned(),
            },
            EventKind::Error {
                kind: "provider".to_owned(),
                message: "boom".to_owned(),
            },
        ];
        for kind in &persisted_child_kinds {
            assert!(
                kind.persists_mid_turn(Some(&origin)),
                "a child {:?} record persists",
                kind.type_name()
            );
        }
    }

    #[test]
    fn test_file_change_notice_persists_for_subagent_origin() {
        // Contract 225 (2026-09-30b review fix): the child loop runs the
        // freshness scan, so an origin-bearing FileChangeNotice must
        // persist — live-only would lose the notice the model actually
        // received, breaking the injection family's replay promise (the
        // 190 F4 alert arm shape).
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: None,
        };
        let kind = EventKind::FileChangeNotice {
            path: "src/a.rs".to_owned(),
            content: "Note: src/a.rs was modified".to_owned(),
        };
        assert!(
            kind.persists_mid_turn(Some(&origin)),
            "a child file-change notice persists"
        );
        assert!(
            kind.persists_mid_turn(None),
            "the parent-face notice keeps persisting"
        );
    }

    #[test]
    fn test_lua_run_report_persists_from_child_origin() {
        // Contract 227 (2026-10-01 review fix): a Lua tool is reachable from
        // a subagent (`main_agent_only` is false), so its run report carries
        // a child origin — live-only would lose the report `is_audit_event`
        // declares audit-worthy, on the exact shape of the 190 F4 / 225 F7
        // arms above.
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: None,
        };
        let kind = EventKind::LuaRunReport {
            tool: "scraper".to_owned(),
            call_id: Some("c1".to_owned()),
            ok: true,
            wall_ms: 33,
            cpu_ms: Some(9),
            memory_bytes: 2048,
            error_kind: None,
            error: None,
            terminal_output: None,
        };
        assert!(
            kind.persists_mid_turn(Some(&origin)),
            "a child lua run report persists"
        );
        assert!(
            kind.persists_mid_turn(None),
            "the parent-face report keeps persisting"
        );
    }

    #[test]
    fn test_persists_mid_turn_child_payload_live_only() {
        // The origin-bearing payload stream (deltas, tool calls/results,
        // the child's own usage frames) stays live-only.
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: None,
        };
        let live_only_child_kinds = [
            EventKind::TextDelta {
                index: 0,
                text: "x".to_owned(),
            },
            EventKind::ReasoningDelta {
                text: "y".to_owned(),
            },
            EventKind::ToolCall {
                call_id: "c".to_owned(),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({}),
            },
            EventKind::ToolResult {
                notice: None,
                call_id: "c".to_owned(),
                ok: true,
                tool_name: Some("read".to_owned()),
                reference: ToolResultRef::Inline("ok".to_owned()),
                budget_kind: None,
                duration_ms: None,
            },
            EventKind::TurnUsage {
                prompt_cache_hit_tokens: 0,
                prompt_cache_miss_tokens: 0,
                completion_tokens: 0,
                is_first: false,
                is_post_compact: false,
                prefix: TurnPrefixFingerprint::default(),
            },
        ];
        for kind in &live_only_child_kinds {
            assert!(
                !kind.persists_mid_turn(Some(&origin)),
                "a child {:?} payload stays live-only",
                kind.type_name()
            );
        }
    }

    #[test]
    fn test_turn_usage_additive_fields_roundtrip_and_v12_default() {
        // Contract 190: the three diagnostic fields serialize on every v13
        // line, and a v12-shaped line (none of the new keys) deserializes
        // through the serde defaults — reading old files never errors. The
        // defaulted zero fingerprint is kept out of rebuilt windows by the
        // session-header gate, never by the parse.
        let kind = EventKind::TurnUsage {
            prompt_cache_hit_tokens: 9,
            prompt_cache_miss_tokens: 1,
            completion_tokens: 4,
            is_first: false,
            is_post_compact: true,
            prefix: TurnPrefixFingerprint {
                system_prompt: 1,
                tool_schema: 2,
                latches: 3,
                conversation: 4,
                model: "deepseek-v4-flash".to_owned(),
            },
        };
        let line = serde_json::to_string(&event(1, kind.clone())).expect("serializes");
        assert!(
            line.contains(r#""is_first":false"#)
                && line.contains(r#""is_post_compact":true"#)
                && line.contains(r#""prefix":"#),
            "the additive fields ride the JSON: {line}"
        );
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        assert_eq!(back.kind, kind);
        // The v12 shape: same counts, none of the new keys.
        let v12_line = r#"{"seq":2,"ts":"2026-08-14T00:00:00Z","turn_id":"turn-1","kind":{"type":"turn_usage","prompt_cache_hit_tokens":9,"prompt_cache_miss_tokens":1,"completion_tokens":4}}"#;
        let old: Event = serde_json::from_str(v12_line).expect("v12 line deserializes");
        let EventKind::TurnUsage {
            is_first,
            is_post_compact,
            prefix,
            ..
        } = old.kind
        else {
            unreachable!("parsed as turn_usage above")
        };
        assert!(!(is_first || is_post_compact), "v12 flags default false");
        assert_eq!(
            prefix,
            TurnPrefixFingerprint::default(),
            "v12 prefix defaults to the zero fingerprint"
        );
    }

    #[test]
    fn test_cache_break_alert_wire_shape_and_vocabulary_gates() {
        // Contract 190: the alert kind's full wire contract — the
        // discriminator, the field roundtrip, the v13 vocabulary gate,
        // persistence for BOTH the parent and a subagent origin, and
        // exclusion from the audit projection (the TurnUsage category,
        // not the audit face).
        let kind = EventKind::CacheBreakAlert {
            from_hit_rate: 0.95,
            to_hit_rate: 0.05,
            drop_tokens: 4200,
            cause: "system-prompt changed".to_owned(),
        };
        assert_eq!(kind.type_name(), "cache_break_alert");
        assert_eq!(kind.min_session_version(), 13);
        assert!(
            !kind.is_audit_event(),
            "cache diagnostics are not audit facts"
        );
        assert!(kind.persists_mid_turn(None), "a parent alert persists");
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: None,
        };
        assert!(
            kind.persists_mid_turn(Some(&origin)),
            "a subagent alert persists"
        );
        let line = serde_json::to_string(&event(1, kind.clone())).expect("serializes");
        assert!(
            line.contains(r#""type":"cache_break_alert""#)
                && line.contains(r#""cause":"system-prompt changed""#),
            "the wire carries the label text: {line}"
        );
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        assert_eq!(back.kind, kind);
        // The omission gate: an alert aimed at a pre-v13 header file is
        // dropped by the persistence projection (the established
        // downgrade discipline), while a v13 header keeps it.
        let projected = consolidate_deltas_for_version(&[event(1, kind.clone())], 12);
        assert!(projected.is_empty(), "v12 header omits the v13 kind");
        let projected = consolidate_deltas_for_version(&[event(1, kind)], 13);
        assert_eq!(projected.len(), 1, "v13 header keeps the kind");
    }

    #[test]
    fn test_debug_trace_wire_shape_and_live_only_gates() {
        // Contract 191: the live-only kind's full wire contract — the
        // discriminator, the field roundtrip, NO session-version step
        // (live-only vocabulary never rides a bump), exclusion from the
        // audit projection, and the persists_mid_turn negative arm for
        // ANY origin (the session JSONL can never carry the kind).
        let kind = EventKind::DebugTrace {
            category: DEBUG_CATEGORY_PROVIDER_REQUEST.to_owned(),
            message: "model=deepseek-v4-flash messages=3 tools=2".to_owned(),
        };
        assert_eq!(kind.type_name(), "debug_trace");
        assert_eq!(
            kind.min_session_version(),
            1,
            "live-only kind rides no version step"
        );
        assert!(!kind.is_audit_event(), "debug traces are not audit facts");
        assert!(
            !kind.persists_mid_turn(None),
            "a parent debug trace is live-only"
        );
        let origin = EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "worker".to_owned(),
            depth: 1,
            parent_call_id: None,
        };
        assert!(
            !kind.persists_mid_turn(Some(&origin)),
            "a subagent debug trace is live-only too"
        );
        let line = serde_json::to_string(&event(1, kind.clone())).expect("serializes");
        assert!(
            line.contains(r#""type":"debug_trace""#)
                && line.contains(r#""category":"provider_request""#)
                && line.contains(r#""message":"model"#),
            "the wire carries category and message: {line}"
        );
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        assert_eq!(back.kind, kind);
    }

    #[test]
    fn test_debug_categories_single_source() {
        // Contract 191: the category constants are the single vocabulary
        // (seven since the 2026-10-21 resource-alert trace). Traversal face:
        // the array enumerates exactly the seven distinct values.
        assert_eq!(DEBUG_CATEGORIES.len(), 7);
        assert_eq!(DEBUG_CATEGORY_PROVIDER_REQUEST, "provider_request");
        assert_eq!(DEBUG_CATEGORY_PROVIDER_RESPONSE, "provider_response");
        assert_eq!(DEBUG_CATEGORY_RETRY_BACKOFF, "retry_backoff");
        assert_eq!(DEBUG_CATEGORY_CONFIG_RELOAD, "config_reload");
        assert_eq!(DEBUG_CATEGORY_CACHE_USAGE, "cache_usage");
        assert_eq!(DEBUG_CATEGORY_PROVIDER_WARMUP, "provider_warmup");
        assert_eq!(DEBUG_CATEGORY_RESOURCE_ALERT, "resource_alert");
        let distinct: std::collections::HashSet<_> = DEBUG_CATEGORIES.iter().collect();
        assert_eq!(distinct.len(), 7, "no duplicate categories");
        // Structural face: no reporting consumer (provider adapters and
        // backoff, the config diff, the core bridge, the CLI assembly)
        // spells a category literal in production sources — they reference
        // these constants, so the vocabulary cannot drift.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        for dir in [
            "crates/shadow-provider/src",
            "crates/shadow-config/src",
            "crates/shadow-core/src/agent",
            "crates/shadow-cli/src",
            "crates/shadow-tui/src",
        ] {
            for path in rust_sources_under(&root.join(dir)) {
                let source = std::fs::read_to_string(&path).expect("source readable");
                let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
                for category in DEBUG_CATEGORIES {
                    // Match the QUOTED literal: a category spelled out in
                    // Rust source is always a string literal, while an
                    // identifier like `retry_backoff_report` must not trip
                    // the guard.
                    let literal = format!("{category:?}");
                    assert!(
                        !non_test.contains(&literal),
                        "{} must reference the DEBUG_CATEGORY_* constants, not the {category:?} literal",
                        path.display()
                    );
                }
            }
        }
    }

    /// Collects every `.rs` file under `dir`, recursively.
    fn rust_sources_under(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let entries = std::fs::read_dir(dir).expect("dir readable");
        for entry in entries {
            let path = entry.expect("entry readable").path();
            if path.is_dir() {
                out.extend(rust_sources_under(&path));
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
        out
    }

    #[test]
    fn test_subagent_start_depth_fingerprint_roundtrip_and_default() {
        // Review fix 187-F8: the additive depth/fingerprint fields serialize
        // on every line (the summary-persistence predicate puts the start on
        // disk, so the operator-facing values must be there) and read with
        // defaults from a line that lacks them (an old reader's shape —
        // Event has no `deny_unknown_fields`, so this is compatibility both
        // ways; findings appendix A #2).
        let kind = EventKind::SubagentStart {
            agent_name: "reviewer".to_owned(),
            subagent_id: "sub-9".to_owned(),
            depth: 2,
            fingerprint: 0xdead_beef,
        };
        let event = event(1, kind.clone());
        let line = serde_json::to_string(&event).expect("serializes");
        assert!(
            line.contains(r#""depth":2"#) && line.contains(r#""fingerprint":"#),
            "the additive fields ride the JSON: {line}"
        );
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        assert_eq!(back.kind, kind);
        // An old line (or a v11 line written before the fields existed)
        // deserializes to the defaults: depth 0 / fingerprint 0 — the
        // documented "unknown" faces, never a parse error.
        let old_line = r#"{"seq":1,"ts":"2026-08-14T00:00:00Z","turn_id":"sub-1","kind":{"type":"subagent_start","agent_name":"reviewer","subagent_id":"sub-9"}}"#;
        let legacy: Event = serde_json::from_str(old_line).expect("legacy shape reads");
        assert_eq!(
            legacy.kind,
            EventKind::SubagentStart {
                agent_name: "reviewer".to_owned(),
                subagent_id: "sub-9".to_owned(),
                depth: 0,
                fingerprint: 0,
            },
            "a line without the additive fields reads as the defaults"
        );
    }

    #[test]
    fn test_consolidate_deltas_cut_at_spawn_boundary() {
        // Findings 187 appendix A #1's live-rewrite follow-up: with live
        // forwarding a child's deltas can arrive ADJACENT to the parent's
        // (or another spawn's) in the stream. The run-cut predicate now
        // requires the run's turn_id to continue, so deltas from different
        // spawn trees never merge — the merged block keeps the run's own
        // identity.
        let parent_delta = |index: u32| Event {
            origin: None,
            ..event(
                index as u64,
                EventKind::TextDelta {
                    index,
                    text: format!("p{index}"),
                },
            )
        };
        let child = |index: u32, text: &str| {
            let origin = EventOrigin {
                subagent_id: "sub-1".to_owned(),
                agent_name: "worker".to_owned(),
                depth: 1,
                parent_call_id: None,
            };
            Event {
                turn_id: "sub-1".to_owned(),
                origin: Some(origin),
                ..event(
                    index as u64,
                    EventKind::TextDelta {
                        index,
                        text: text.to_owned(),
                    },
                )
            }
        };
        // Parent 0/1, then an adjacent child run with indices 2/3 (a naive
        // index predicate would swallow it into the parent run), then the
        // parent again at 4.
        let events = vec![
            parent_delta(0),
            parent_delta(1),
            child(2, "c0"),
            child(3, "c1"),
            parent_delta(2),
        ];
        let merged = consolidate_deltas(&events);
        let parent_runs: Vec<&Event> = merged.iter().filter(|e| e.origin.is_none()).collect();
        assert_eq!(
            parent_runs.len(),
            2,
            "the child run between them splits the parent stream: {merged:?}"
        );
        assert!(
            merged
                .iter()
                .any(|e| e.origin.is_some() && e.turn_id == "sub-1"),
            "the child run survives as its own block attributed to sub-1"
        );
    }

    #[test]
    fn test_v11_events_downgrade_to_v10_header() {
        // Writing into a v10-header file omits the v11 kinds (min_session_version
        // is the single downgrade source, contract 184 F9 discipline) and keeps
        // origin-bearing lines verbatim: origin is an Event FIELD, not a kind,
        // so the omission pass never sees it and old readers deserialize the
        // line with origin absent (serde default).
        let usage = v11_event(
            1,
            EventKind::SubagentUsage {
                prompt_cache_hit_tokens: 1,
                prompt_cache_miss_tokens: 2,
                completion_tokens: 3,
                rounds: 1,
                duration_ms: 4,
            },
            None,
        );
        let guarded = Event {
            origin: Some(EventOrigin {
                subagent_id: "sub-2".to_owned(),
                agent_name: "reviewer".to_owned(),
                depth: 1,
                parent_call_id: None,
            }),
            ..v11_event(
                2,
                EventKind::TextDelta {
                    index: 0,
                    text: "x".to_owned(),
                },
                None,
            )
        };
        let downgraded = consolidate_deltas_for_version(&[usage, guarded], 10);
        assert_eq!(downgraded.len(), 1, "only the v11-only kind is omitted");
        assert_eq!(
            downgraded[0].seq, 2,
            "the origin-bearing v1-kind line stays"
        );
        assert!(
            downgraded[0].origin.is_some(),
            "origin is an Event field: it survives the downgrade pass untouched"
        );
    }

    #[test]
    fn test_v12_usage_omitted_into_v11_header() {
        // Review fix 187-F23: the usage kind's shape is v12 (the in-kind
        // attribution fields are gone). Writing into a v11-header file
        // OMITS the usage line — a v11 reader would reject the new shape
        // as Corrupt — while the v11 cache guard and every v1-kind line
        // still pass through (min_session_version is the single downgrade
        // source, contract 184 F9 discipline).
        let usage = v11_event(
            1,
            EventKind::SubagentUsage {
                prompt_cache_hit_tokens: 1,
                prompt_cache_miss_tokens: 2,
                completion_tokens: 3,
                rounds: 1,
                duration_ms: 4,
            },
            None,
        );
        let guarded = v11_event(
            2,
            EventKind::SubagentCacheGuard {
                agent_name: "reviewer".to_owned(),
                previous: 1,
                current: 2,
            },
            None,
        );
        let downgraded = consolidate_deltas_for_version(&[usage, guarded], 11);
        assert_eq!(downgraded.len(), 1, "the v12-only kind is omitted");
        assert_eq!(downgraded[0].kind.type_name(), "subagent_cache_guard");
    }

    #[test]
    fn test_v11_usage_line_with_legacy_keys_reads_on_v12_reader() {
        // Review fix 187-F23: a v11 file's usage lines carry the removed
        // in-kind attribution keys. Event has no `deny_unknown_fields`, so
        // the v12 reader deserializes them as ignored unknown fields and
        // attribution falls back to the envelope origin the line has
        // carried since v11 — zero visibility loss on existing files.
        let legacy_line = serde_json::json!({
            "seq": 1,
            "ts": "2026-09-09T00:00:00Z",
            "turn_id": "sub-1",
            "kind": {
                "type": "subagent_usage",
                "subagent_id": "sub-1",
                "agent_name": "worker",
                "prompt_cache_hit_tokens": 10,
                "prompt_cache_miss_tokens": 20,
                "completion_tokens": 30,
                "rounds": 2,
                "duration_ms": 40
            },
            "origin": {
                "subagent_id": "sub-1",
                "agent_name": "worker",
                "depth": 1
            }
        });
        let event: Event = serde_json::from_value(legacy_line).expect("legacy v11 line parses");
        match event.kind {
            EventKind::SubagentUsage {
                prompt_cache_hit_tokens,
                completion_tokens,
                rounds,
                ..
            } => {
                assert_eq!(prompt_cache_hit_tokens, 10);
                assert_eq!(completion_tokens, 30);
                assert_eq!(rounds, 2);
            }
            other => panic!("wrong kind: {other:?}"),
        }
        let origin = event.origin.expect("the origin face carries attribution");
        assert_eq!(origin.subagent_id, "sub-1");
        assert_eq!(origin.agent_name, "worker");
    }

    #[test]
    fn test_frozen_wire_sample_archives_are_pinned() {
        // Review fix 187-F17: the contract-155 record sample used to be
        // rewritten in place on every version bump (v10 -> v11 -> v12),
        // destroying the historical snapshots. The v10 and v11 bytes are
        // restored from git history as frozen archives: their header
        // versions are pinned here so a future bump must create a new file
        // instead of rewriting evidence. The archives preserve the asset's
        // historical bytes verbatim — the asset family is a hand-authored
        // target-shape sample (its tool_call line carries `name`, not the
        // era wire's `tool_name`), so legacy-line compat guarantees stay
        // owned by the serde legacy-shape tests, not by these archives.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        for (rel, expected_version) in [
            (
                "specs/assets/shadow-155-session-record-sample.v10.jsonl",
                10,
            ),
            (
                "specs/assets/shadow-155-session-record-sample.v11.jsonl",
                11,
            ),
        ] {
            let asset = std::fs::read_to_string(root.join(rel)).expect("archive reads");
            let mut lines = asset.lines();
            let header: serde_json::Value = serde_json::from_str(lines.next().unwrap_or_default())
                .expect("archive header parses");
            assert_eq!(
                header.get("version").and_then(serde_json::Value::as_u64),
                Some(expected_version),
                "{rel} is a frozen snapshot: its header version never bumps"
            );
            let kinds: Vec<String> = lines
                .filter_map(|line| {
                    let value: serde_json::Value = serde_json::from_str(line).ok()?;
                    value
                        .pointer("/kind/type")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
                .collect();
            assert_eq!(
                kinds,
                vec![
                    "user_prompt",
                    "turn_started",
                    "reasoning_text",
                    "assistant_text",
                    "tool_call",
                    "tool_result",
                    "turn_usage",
                    "assistant_text",
                ],
                "{rel} keeps the contract-155 kind sequence"
            );
        }
    }
    #[test]
    fn test_wire_v24_additive_kinds_roundtrip() {
        // Contract 180 (2026-09-23 revision; the 2026-09-24 revision moved
        // the banner INTO the audit-in set — the audit projection always
        // had the arm, the set was missing it): the memory banner and stale
        // notice kinds are v24 vocabulary — serde roundtrip through the
        // snake_case tag, both are v1-readable per min_session_version's
        // additive rule, the stale notice rides the injected family (audit
        // + reminder text), and both carry the audit face.
        let saved = EventKind::MemorySaved {
            verb: "improved".to_owned(),
            topics: vec!["user-role".to_owned(), "api-gateway".to_owned()],
        };
        let json = serde_json::to_string(&saved).expect("serializes");
        assert!(json.contains(r#""type":"memory_saved""#), "{json}");
        let back: EventKind = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, saved);
        let stale = EventKind::MemoryStaleReminder {
            topics: vec!["user-role".to_owned()],
            content: "<system-reminder>stale</system-reminder>".to_owned(),
        };
        let json = serde_json::to_string(&stale).expect("serializes");
        assert!(json.contains(r#""type":"memory_stale_reminder""#), "{json}");
        let back: EventKind = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, stale);
        assert!(
            stale.is_audit_event(),
            "the stale notice is model-received content"
        );
        assert_eq!(
            stale.min_session_version(),
            1,
            "additive vocabulary reads at v1"
        );
        assert!(
            stale.injected_reminder_text().is_some(),
            "the stale notice rides the injected family's single accessor"
        );
        assert!(
            saved.is_audit_event(),
            "the banner is the same memory-store mutation fact as the dream lifecycle"
        );
    }

    #[test]
    fn test_wire_v25_todo_updated_roundtrip() {
        // Contract 174 revision (2026-09-24): the task-snapshot event is v25
        // vocabulary — serde roundtrip through the snake_case tag, a v24-era
        // line without the variant still deserializes (additive rule), the
        // snapshot never carries a description field, and the event is
        // projection-only (no audit face, no injected reminder text).
        let snap = TaskSnapshot {
            id: "1".to_owned(),
            subject: "ship it".to_owned(),
            status: "in_progress".to_owned(),
            active_form: Some("shipping it".to_owned()),
        };
        let updated = EventKind::TodoUpdated {
            tasks: vec![snap.clone()],
        };
        let json = serde_json::to_string(&updated).expect("serializes");
        assert!(json.contains(r#""type":"todo_updated""#), "{json}");
        assert!(!json.contains("description"), "{json}");
        let back: EventKind = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, updated);
        let v24_line = r#"{"type":"memory_saved","verb":"saved","topics":["t"]}"#;
        let legacy: EventKind = serde_json::from_str(v24_line).expect("v24 line reads");
        assert!(matches!(legacy, EventKind::MemorySaved { .. }));
        assert!(!updated.is_audit_event());
        assert!(updated.injected_reminder_text().is_none());
        assert_eq!(updated.min_session_version(), 25, "v25 vocabulary binding");
        assert_eq!(snap.active_form.as_deref(), Some("shipping it"));
    }

    #[test]
    fn test_resource_alert_wire_discipline() {
        // REQ-SHADOW-047: the resource alert is v32 persisted vocabulary —
        // harness self-observation, NOT an audit event (the same category as
        // CacheBreakAlert), persisting mid-turn for a parent origin so the
        // session time line keeps the incident.
        let kind = EventKind::ResourceAlert {
            alert: RESOURCE_ALERT_SPIN_SUSPECTED.to_owned(),
            cpu_milli_pct: Some(98_500),
            rss_bytes: None,
            duration_ms: 12_000,
            hot_thread: Some("tokio-runtime-worker".to_owned()),
        };
        assert_eq!(kind.type_name(), "resource_alert");
        assert_eq!(kind.min_session_version(), 32);
        assert_eq!(crate::SESSION_VERSION_RESOURCE_ALERT, 32);
        assert_eq!(crate::CURRENT_SESSION_VERSION, 36);
        assert!(!kind.is_audit_event(), "self-observation is not audited");
        assert!(kind.persists_mid_turn(None), "a parent alert persists");
        let EventKind::ResourceAlert { alert, .. } = &kind else {
            panic!("constructed as resource alert")
        };
        assert!(RESOURCE_ALERT_KINDS.contains(&alert.as_str()));
        let event = Event {
            seq: 9,
            ts: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("epoch"),
            turn_id: "turn-1".to_owned(),
            kind,
            origin: None,
        };
        let line = serde_json::to_string(&event).expect("serializes");
        assert!(line.contains("\"resource_alert\""), "{line}");
        let back: Event = serde_json::from_str(&line).expect("roundtrips");
        assert_eq!(back, event);
    }

    #[test]
    fn test_resource_alert_downgrade_omitted() {
        // Writing into a pre-v32 header file OMITS the alert line (the
        // established downgrade discipline) while a v1 kind still passes
        // through: a bounded observability loss, never a foreign line an
        // older reader would reject.
        let alert = v11_event(
            1,
            EventKind::ResourceAlert {
                alert: RESOURCE_ALERT_MEMORY_GROWTH.to_owned(),
                cpu_milli_pct: None,
                rss_bytes: Some(512 * 1024 * 1024),
                duration_ms: 60_000,
                hot_thread: None,
            },
            None,
        );
        let steer = v11_event(
            2,
            EventKind::Steer {
                instruction: "keep going".to_owned(),
            },
            None,
        );
        let downgraded = consolidate_deltas_for_version(&[alert, steer], 31);
        assert_eq!(downgraded.len(), 1, "the v32-only kind is omitted");
        assert_eq!(downgraded[0].kind.type_name(), "steer");
    }

    #[test]
    fn test_closed_run_prefix_cuts_across_turn_boundary() {
        // With live forwarding (contract 187 appendix A #1) a child's deltas
        // can arrive adjacent to the parent's. consolidate_deltas cuts the
        // run at the turn boundary; the flush gate must cut there too —
        // before the fix the whole buffer read as one unclosed run and a
        // crash inside the window lost text from BOTH turns.
        let batch = vec![
            ev(
                1,
                "parent",
                EventKind::TextDelta {
                    index: 0,
                    text: "a".to_owned(),
                },
            ),
            ev(
                2,
                "parent",
                EventKind::TextDelta {
                    index: 1,
                    text: "b".to_owned(),
                },
            ),
            ev(
                3,
                "child",
                EventKind::TextDelta {
                    index: 0,
                    text: "c".to_owned(),
                },
            ),
        ];
        let cut = super::closed_run_prefix(&batch);
        assert_eq!(
            cut,
            Some(2),
            "the turn boundary at position 2 closes the parent's run"
        );
        // The consolidated projection agrees: the prefix up to the cut is
        // exactly the first whole block.
        let consolidated = super::consolidate_deltas(&batch);
        assert_eq!(
            consolidated.len(),
            2,
            "parent run + child run are two blocks"
        );
        let prefix_consolidated = super::consolidate_deltas(&batch[..cut.unwrap()]);
        assert_eq!(
            prefix_consolidated.len(),
            1,
            "the cut prefix is one whole block"
        );
    }

    #[test]
    fn test_closed_run_prefix_cuts_reasoning_across_turn_boundary() {
        let batch = vec![
            ev(
                1,
                "turn-a",
                EventKind::ReasoningDelta {
                    text: "x".to_owned(),
                },
            ),
            ev(
                2,
                "turn-a",
                EventKind::ReasoningDelta {
                    text: "y".to_owned(),
                },
            ),
            ev(
                3,
                "turn-b",
                EventKind::ReasoningDelta {
                    text: "z".to_owned(),
                },
            ),
        ];
        let cut = super::closed_run_prefix(&batch);
        assert_eq!(
            cut,
            Some(2),
            "the reasoning run closes at the turn boundary"
        );
        let consolidated = super::consolidate_deltas(&batch);
        assert_eq!(
            consolidated.len(),
            2,
            "two reasoning blocks across the boundary"
        );
    }

    #[test]
    fn test_closed_run_prefix_same_index_different_turn_cuts() {
        // Same index numbering in two turns is the shape a fresh per-turn
        // producer emits; the turn_id dimension is what separates them.
        let batch = vec![
            ev(
                1,
                "t1",
                EventKind::TextDelta {
                    index: 0,
                    text: "one".to_owned(),
                },
            ),
            ev(
                2,
                "t2",
                EventKind::TextDelta {
                    index: 0,
                    text: "two".to_owned(),
                },
            ),
        ];
        assert_eq!(super::closed_run_prefix(&batch), Some(1));
    }

    #[test]
    fn test_closed_run_prefix_within_turn_ascending_run_stays_open() {
        // A strictly increasing 0→1→2 stream within one turn is ONE open
        // run: the cut stays None, so a flush holds the whole run (the
        // projection would merge it into one block; landing it piecemeal
        // would split the block).
        let batch = vec![
            ev(
                1,
                "t1",
                EventKind::TextDelta {
                    index: 0,
                    text: "a".to_owned(),
                },
            ),
            ev(
                2,
                "t1",
                EventKind::TextDelta {
                    index: 1,
                    text: "b".to_owned(),
                },
            ),
            ev(
                3,
                "t1",
                EventKind::TextDelta {
                    index: 2,
                    text: "c".to_owned(),
                },
            ),
        ];
        assert_eq!(super::closed_run_prefix(&batch), None);
        assert_eq!(
            super::consolidate_deltas(&batch).len(),
            1,
            "one whole block"
        );
    }

    #[test]
    fn test_closed_run_prefix_non_delta_closes_and_joins() {
        let batch = vec![
            ev(
                1,
                "t1",
                EventKind::TextDelta {
                    index: 0,
                    text: "a".to_owned(),
                },
            ),
            ev(
                2,
                "t1",
                EventKind::UserPrompt {
                    text: "q".to_owned(),
                    display_text: String::new(),
                    ide_summary: String::new(),
                    images: Vec::new(),
                },
            ),
        ];
        assert_eq!(
            super::closed_run_prefix(&batch),
            Some(2),
            "the non-delta joins the batch"
        );
    }
}
