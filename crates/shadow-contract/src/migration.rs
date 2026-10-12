//! Session JSONL migration on load (contract 034).
//!
//! Session files carry a `version` field in their header line. Loading a
//! file older than [`CURRENT_SESSION_VERSION`] migrates it forward
//! automatically through the single transform in this module ([`migrate_session`]);
//! a file newer than the current version is rejected with an explicit
//! error (versions that do not even fit `u32` are rejected too, never
//! truncated, and a PRESENT non-integer version is a malformed header). Every
//! shipped step is a header-identity: event lines ride verbatim, and blank
//! lines — which are not events — are not preserved.
//! The production read paths (`shadow-rollout`'s `read_session` AND its
//! `read_list_facts` scan — every consumer that parses session event lines)
//! route ALL lines through [`migrate_session`], so there is no direct-read
//! bypass: a [`StepKind::EventRewrite`] step may only ship together with its
//! event transform in `apply_step`, which those read paths then apply by
//! construction.

use std::borrow::Cow;

use serde_json::Value;
use shadow_protocol::CURRENT_SESSION_VERSION;

use crate::versioning::{BreakingChange, MigrationStep, Surface};

/// What kind of transform one migration step performs — the
/// machine-checkable marker the read-path wiring discipline keys on
/// (contract 034). A step that rewrites event lines may only ship when the
/// read path routes event lines through [`migrate_session`]; the marker
/// makes that discipline a data fact rather than a comment to be found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// The step reshapes the header only (or nothing at all); event lines
    /// ride verbatim and the read path may continue to copy them through.
    HeaderIdentity,
    /// The step rewrites event lines. Shipping one requires the matching
    /// event transform in `apply_step`; the rollout read paths route every
    /// line through [`migrate_session`], so the transform takes effect on
    /// load by construction.
    EventRewrite,
}

/// Builds one migration step (the session step table's single constructor:
/// every step transforms one header version into the next with the same
/// identity-on-header shape, so the table stays scannable per line). A
/// future event-level step must be constructed explicitly with
/// [`StepKind::EventRewrite`] and carry its transform in `apply_step`.
fn step(version: u32, description: &str, automatic: &str) -> MigrationStep {
    MigrationStep {
        change: BreakingChange {
            version,
            surface: Surface::Session,
            description: description.to_owned(),
        },
        automatic: automatic.to_owned(),
        kind: StepKind::HeaderIdentity,
    }
}

/// Migration steps for the session surface, oldest first.
///
/// Version 1 is the initial release; the list grows with every breaking
/// session-format change. Each step transforms one version into the next.
/// Descriptions stay identifier-free for operators; the per-step contract
/// provenance lives in the step comments and the implementation ledger
/// (doc/dev-plan.md).
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one step block per shipped schema version; the migration chain reads as a linear ledger"
)]
pub fn session_migrations() -> Vec<MigrationStep> {
    vec![
        // v0 (pre-release dev format) headers lack `model`; migration
        // defaults it so the v1 header shape is always present.
        step(
            1,
            "initial session JSONL schema",
            "header gains model field; missing values default to \"\"",
        ),
        // v1 -> v2 is purely additive: a new EventKind variant appears in
        // EVENT lines, the HEADER shape is unchanged, so the step is an
        // identity on the header (the version rewrite below does the rest).
        step(
            2,
            "event vocabulary gains reasoning_delta",
            "header unchanged; event lines gain an additive reasoning_delta kind",
        ),
        // v2 -> v3 is purely additive like v1 -> v2: the new `bash_exec`
        // kind appears only in EVENT lines and the HEADER is untouched,
        // so the step is an identity on the header.
        step(
            3,
            "event vocabulary gains bash_exec",
            "header unchanged; event lines gain an additive bash_exec kind",
        ),
        // v3 -> v4 is purely additive like its predecessors: the new
        // `turn_usage` kind appears only in EVENT lines, the HEADER is
        // untouched, and older readers reject v4 with VersionTooNew.
        step(
            4,
            "event vocabulary gains turn_usage",
            "header unchanged; event lines gain an additive turn_usage kind",
        ),
        // v4 -> v5 is additive on EVENT lines only: `permission_request`
        // gains a `text` payload deserialized with an empty default on
        // older lines, and the HEADER is untouched.
        step(
            5,
            "permission_request event gains text field",
            "header unchanged; permission_request events gain an additive text field",
        ),
        // v5 -> v6 is additive on EVENT lines only: the two whole-block
        // kinds appear in files written through the persistence
        // projection (`consolidate_deltas` at the append boundary); the
        // HEADER is untouched and v5-and-older files read as-is.
        step(
            6,
            "event vocabulary gains reasoning_text + assistant_text",
            "header unchanged; event lines gain additive reasoning_text/assistant_text kinds",
        ),
        // v6 -> v7 is additive on EVENT lines only: `compaction` events
        // carrying a summary body deserialize with a `None` default on
        // older lines, and the HEADER is untouched — every v6-and-older
        // file reads as-is.
        step(
            7,
            "compaction event gains an optional summary field",
            "header unchanged; compaction events gain an additive summary field",
        ),
        // v7 -> v8 is additive on EVENT lines only: a `tool_result`
        // reference may now be the `{"type":"image", ...}` untagged form,
        // which older readers cannot express — the HEADER is untouched
        // and every v7-and-older file reads as-is (text-only lines
        // serialize byte-identically).
        step(
            8,
            "tool_result reference gains the image form",
            "header unchanged; tool_result references gain the additive image form",
        ),
        // v8 -> v9 is additive on EVENT lines only: the new
        // `hook_failed` kind appears only in EVENT lines and the HEADER
        // is untouched, so the step is an identity on the header.
        step(
            9,
            "event vocabulary gains hook_failed",
            "header unchanged; event lines gain an additive hook_failed kind",
        ),
        // v9 -> v10 is additive on EVENT lines only: the new
        // `hook_context_injected` kind appears only in EVENT lines and
        // the HEADER is untouched, so the step is an identity on the
        // header.
        step(
            10,
            "event vocabulary gains hook_context_injected",
            "header unchanged; event lines gain an additive hook_context_injected kind",
        ),
        // v10 -> v11 is additive on EVENT lines only: the new kinds and
        // the `origin` event field appear only in EVENT lines (absent
        // keys deserialize to defaults on every older line) and the
        // HEADER is untouched, so the step is an identity on the header.
        step(
            11,
            "subagent observability: event origin field + usage/cache-guard kinds",
            "header unchanged; event lines gain the additive origin field and two additive subagent kinds",
        ),
        // v11 -> v12 (review fix 187-F23): the `subagent_usage` kind loses
        // its in-kind `subagent_id` / `agent_name` (the envelope `origin`
        // record is the single attribution face). Reading is compatible in
        // BOTH directions — removed keys deserialize as ignored unknown
        // fields, so v11 usage lines still load — and the HEADER is
        // untouched, so the step is an identity on the header.
        step(
            12,
            "subagent_usage drops in-kind attribution fields (review fix)",
            "header unchanged; subagent_usage events attribute through the origin record only",
        ),
        // v12 -> v13 (contract 190): cache observability joins the wire —
        // the new `cache_break_alert` kind (min_session_version 13: a
        // pre-v13 header file omits the line on downgrade) and three
        // additive `turn_usage` diagnostic fields (`is_first` /
        // `is_post_compact` / `prefix` fingerprint). A v12 usage line
        // without the keys deserializes through the serde defaults, and
        // the HEADER is untouched, so the step is an identity on the
        // header.
        step(
            13,
            "cache observability: cache_break_alert kind + turn_usage diagnostic fields",
            "header unchanged; turn_usage events gain additive diagnostic fields and a new alert kind",
        ),
        // v13 -> v14 is additive on EVENT lines only (contract 192): the
        // host-written `session_title_set` and `session_closed` metadata
        // kinds appear only in files written by the resume-surface hosts,
        // the HEADER is untouched, and older files never contain them —
        // the step is an identity on the header.
        step(
            14,
            "resume surface: session_title_set + session_closed kinds",
            "header unchanged; event lines gain additive session_title_set/session_closed kinds",
        ),
        // v14 -> v15 is additive on EVENT lines only (contract 193): the
        // host-written `file_checkpoint` kind appears only in files written
        // by checkpointing-enabled hosts, the HEADER is untouched, and
        // older files never contain it — the step is an identity on the
        // header.
        step(
            15,
            "checkpointing: file_checkpoint kind",
            "header unchanged; event lines gain the additive file_checkpoint kind",
        ),
        // v15 -> v16 is additive on EVENT lines only (contract 199): the
        // `compaction` kind gains the optional `mode` / `pivot_seq` fields
        // (serde defaults; a missing pair reads as the full mode), the
        // HEADER is untouched, and older files never contain them — the
        // step is an identity on the header.
        step(
            16,
            "partial compact: compaction mode + pivot_seq fields",
            "header unchanged; compaction events gain additive mode/pivot_seq fields",
        ),
        // v16 -> v17 is additive on EVENT lines only (contract 204): the
        // `lsp_diagnostics_injected` kind appears in files written by hosts
        // with an LSP manager wired, the HEADER is untouched, and older
        // files never contain it — the step is an identity on the header.
        step(
            17,
            "turn-boundary LSP diagnostics: lsp_diagnostics_injected kind",
            "header unchanged; event lines gain the additive lsp_diagnostics_injected kind",
        ),
        // v17 -> v18 is additive FIELDS on one EVENT kind (contract 204's
        // 2026-09-17 revision): `lsp_diagnostics_injected` gains the
        // serde-default `summary`/`preview` pair (TUI notice faces), the
        // HEADER is untouched, and v17-era lines read with both fields
        // empty — the step is an identity on the header.
        step(
            18,
            "LSP diagnostics notice faces: summary/preview fields",
            "header unchanged; lsp_diagnostics_injected lines gain additive summary/preview fields",
        ),
        // v18 -> v19 is an additive FIELDS change on the HEADER (contract
        // 205): `SessionHeader` gains `startup_profile` (serde default =
        // Full), the resume-time single source of the session's startup
        // profile. Older headers deserialize with the default — the step is
        // a default-fill identity — and EVENT lines are untouched.
        step(
            19,
            "startup profile: SessionHeader startup_profile field",
            "header gains the additive startup_profile field; missing values default to full",
        ),
        // v19 -> v20 is purely additive: `EventOrigin` gains
        // `parent_call_id` on EVENT lines only, the HEADER shape is
        // unchanged, so the step is an identity on the header.
        step(
            20,
            "fan-out attribution: EventOrigin parent_call_id field",
            "header unchanged; origin records gain an additive parent_call_id field",
        ),
        // v20 -> v21 is purely additive: the `stream_retried` EVENT kind
        // (contract 216) joins the vocabulary, the HEADER shape is
        // unchanged, and older files never contain it — the step is an
        // identity on the header.
        step(
            21,
            "stream idle re-dispatch: stream_retried kind",
            "header unchanged; event lines gain the additive stream_retried kind",
        ),
        // v21 -> v22 is purely additive (contract 219): the
        // `tool_call_started` EVENT kind joins the vocabulary (the per-call
        // queued/running boundary) and `tool_result` gains the additive
        // `duration_ms` field (serde default, absent on v21-era lines). The
        // HEADER shape is unchanged, so the step is an identity on the
        // header.
        step(
            22,
            "tool start observability: tool_call_started kind + duration_ms field",
            "header unchanged; event lines gain the additive tool_call_started kind and tool_result gains an additive duration_ms field",
        ),
        // v22 -> v23 is purely additive (contract 217): the
        // `skill_activated` / `skill_tool_denied` EVENT kinds join the
        // vocabulary (the skill activation boundary and its whitelist
        // refusal face). The HEADER shape is unchanged, and older files
        // never contain the kinds — the step is an identity on the header.
        step(
            23,
            "skill activation boundary: skill_activated + skill_tool_denied kinds",
            "header unchanged; event lines gain the additive skill_activated and skill_tool_denied kinds",
        ),
        // v23 -> v24 is purely additive (contract 180, the 2026-09-23
        // revision): the `memory_saved` / `memory_stale_reminder` EVENT
        // kinds join the vocabulary (the memory banner and the post-dream
        // stale notice the model actually receives), and the
        // `dream_started` trigger vocabulary gains the `turn_end` value (a
        // String field). The HEADER shape is unchanged, and older files
        // never contain the kinds — the step is an identity on the header.
        step(
            24,
            "memory banner + stale notice: memory_saved + memory_stale_reminder kinds",
            "header unchanged; event lines gain the additive memory_saved and memory_stale_reminder kinds",
        ),
        // v24 -> v25 is purely additive (contract 174, the 2026-09-24
        // audit revision): the session task-snapshot EVENT kind joins the
        // vocabulary (the panel projection the TUI folds). The HEADER
        // shape is unchanged, and older files never contain the kind —
        // the step is an identity on the header.
        step(
            25,
            "task panel snapshot: session task-snapshot kind",
            "header unchanged; event lines gain the additive session task-snapshot kind",
        ),
        // v25 -> v26 is purely additive (contract 225, the read-before-write
        // freshness revision): the `file_change_notice` EVENT kind joins the
        // vocabulary (the externally-changed-file injection the turn loop
        // emits when the freshness scan finds the disk past a tracked
        // read). The HEADER shape is unchanged, and older files never
        // contain the kind — the step is an identity on the header.
        step(
            26,
            "read-before-write freshness: file_change_notice kind",
            "header unchanged; event lines gain the additive file_change_notice kind",
        ),
        // v26 -> v27 is purely additive (contract 227, the lua sandbox
        // hardening revision): the `lua_run_report` EVENT kind joins the
        // vocabulary (the per-run wall/CPU/memory/error report the turn
        // loop emits after a script tool completes). The HEADER shape is
        // unchanged, and older files never contain the kind — the step is
        // an identity on the header.
        step(
            27,
            "lua sandbox run report: lua_run_report kind",
            "header unchanged; event lines gain the additive lua_run_report kind",
        ),
        // v27 -> v28 is purely additive (contract 232, the additional
        // working-dirs revision): the `workspace_dirs_changed` EVENT kind
        // joins the vocabulary (the full-set snapshot the assembly seed
        // face and the `/add-dir` apply face append — the resume-time
        // single truth for the session's additional working directories).
        // The HEADER shape is unchanged, and older files never contain the
        // kind — the step is an identity on the header.
        step(
            28,
            "workspace dirs snapshot: workspace_dirs_changed kind",
            "header unchanged; event lines gain the additive workspace_dirs_changed kind",
        ),
        // v28 -> v29 is purely additive (REQ-SHADOW-036, the shell cwd-reset
        // notice revision): `tool_result` gains the optional `notice` field
        // (serde default, absent on v28-era lines) carrying the structured
        // harness notice — the `cwd_reset` face with the reset target — for
        // the TUI result card and the WebUI timeline. The HEADER shape is
        // unchanged, and the field rides the additive-field discipline (the
        // duration_ms precedent), so the step is an identity on the header.
        step(
            29,
            "tool result notice: cwd_reset field",
            "header unchanged; tool_result events gain the additive notice field",
        ),
        // v29 -> v30 is NEW event vocabulary (REQ-SHADOW-041, the
        // asyncrewake completion record): the `hook_rewake` EVENT kind joins
        // the vocabulary — the background-completion record the host drains
        // to observe every `asyncrewake` hook and to wake the agent on the
        // blocking arm. The HEADER shape is unchanged, and older files never
        // contain the kind — the step is an identity on the header.
        step(
            30,
            "asyncrewake completion: hook_rewake kind",
            "header unchanged; event lines gain the additive hook_rewake kind",
        ),
    ]
}

/// Outcome of migrating a header line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderMigration {
    /// The migrated header JSON.
    pub header: Value,
    /// Schema versions applied, oldest first.
    pub applied: Vec<u32>,
}

/// Migrates a session header line to the current version.
///
/// # Errors
///
/// Returns [`MigrationError::UnknownVersion`] when the header version is
/// newer than the current supported version (including versions that do
/// not fit `u32`, reported at full width), or [`MigrationError::BadHeader`]
/// when the line is not a JSON object or its `version` is present but not
/// a non-negative integer.
pub fn migrate_header(line: &str) -> Result<HeaderMigration, MigrationError> {
    let mut header: Value =
        serde_json::from_str(line).map_err(|e| MigrationError::BadHeader(e.to_string()))?;
    if !header.is_object() {
        return Err(MigrationError::BadHeader("not a JSON object".to_owned()));
    }
    let obj = header
        .as_object_mut()
        .ok_or_else(|| MigrationError::BadHeader("not a JSON object".to_owned()))?;
    // Reject, never fold and never truncate. A MISSING (or null) `version`
    // reads as the v0 legacy — the field predates the schema's own
    // bookkeeping. A PRESENT non-integer version (negative, float, string,
    // bool) is a malformed header, and an `unwrap_or(0)` fold would migrate
    // it from the oldest schema; symmetrically, an `as u32` cast would fold
    // a `version >= 2^32` into a small historical number. Both silently run
    // formats the guard exists to refuse through the migration chain.
    let raw = match obj.get("version") {
        None | Some(Value::Null) => 0,
        Some(value) => value.as_u64().ok_or_else(|| {
            MigrationError::BadHeader("version is not a non-negative integer".to_owned())
        })?,
    };
    let Some(from) = u32::try_from(raw).ok() else {
        return Err(MigrationError::UnknownVersion {
            found: raw,
            current: CURRENT_SESSION_VERSION,
        });
    };
    if from > CURRENT_SESSION_VERSION {
        return Err(MigrationError::UnknownVersion {
            found: u64::from(from),
            current: CURRENT_SESSION_VERSION,
        });
    }
    let mut applied = Vec::new();
    for step in session_migrations() {
        let v = step.change.version;
        // Apply every step whose version is newer than the file's version,
        // in order: each step produces the next schema.
        if v > from && v <= CURRENT_SESSION_VERSION {
            apply_step(&mut header, &step);
            applied.push(v);
        }
    }
    if let Some(obj) = header.as_object_mut() {
        obj.insert(
            "version".to_owned(),
            Value::from(u64::from(CURRENT_SESSION_VERSION)),
        );
    }
    Ok(HeaderMigration { header, applied })
}

/// Applies one migration step to a header in place.
fn apply_step(header: &mut Value, step: &MigrationStep) {
    // Exhaustive on [`StepKind`]: a new kind (or an `EventRewrite` step)
    // must land here with its concrete transform — the read path routes
    // every line through this table by construction, so an unhandled kind
    // is a compile error, not a silent skip.
    match step.kind {
        StepKind::HeaderIdentity => {
            let Some(obj) = header.as_object_mut() else {
                return;
            };
            if step.change.version == 1 {
                // v0 -> v1: default the `model` field when absent or null (an
                // explicit null must normalize too: `#[serde(default)]` does not
                // apply to present-but-null values, so leaving null would fail the
                // later header parse).
                match obj.get("model") {
                    None | Some(Value::Null) => {
                        obj.insert("model".to_owned(), Value::from(""));
                    }
                    Some(_) => {}
                }
            }
        }
        // No shipped step rewrites event lines yet. The first one ships its
        // event transform HERE (keyed on `step.change.version`); the rollout
        // read paths pass event lines through `migrate_session`, so the
        // transform reaches every load and list path without further wiring.
        StepKind::EventRewrite => {}
    }
}

/// The full migration output for one session file: the migrated lines
/// (header first, event lines after) plus the schema versions applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMigration<'a> {
    /// Migrated lines, header first. The header line is the transformed
    /// line (owned); every event line borrows the caller's bytes verbatim
    /// today, so routing a read path through the transform never copies
    /// the file body.
    pub lines: Vec<Cow<'a, str>>,
    /// Schema versions applied, oldest first.
    pub applied: Vec<u32>,
}

/// Migrates a full session file (header + event lines) to the current
/// version — the single transform every read path routes session lines
/// through (contract 034).
///
/// Every non-empty event line is preserved verbatim today (events are
/// append-only facts; all shipped steps are header-identities), so no
/// events are lost; blank lines are not events and are not preserved.
///
/// # Errors
///
/// Returns [`MigrationError::UnknownVersion`] / [`MigrationError::BadHeader`]
/// from the header migration.
pub fn migrate_session<'a>(lines: &[&'a str]) -> Result<SessionMigration<'a>, MigrationError> {
    let header_line = lines.first().ok_or_else(|| {
        MigrationError::BadHeader("empty session file: no header line".to_owned())
    })?;
    let migrated = migrate_header(header_line)?;
    let mut out = Vec::with_capacity(lines.len());
    out.push(Cow::Owned(
        serde_json::to_string(&migrated.header)
            .map_err(|e| MigrationError::BadHeader(e.to_string()))?,
    ));
    // Events ride borrowed and verbatim: append-only, never dropped, never
    // copied unless a step rewrites them.
    for line in lines.iter().skip(1) {
        if !line.trim().is_empty() {
            out.push(Cow::Borrowed(*line));
        }
    }
    Ok(SessionMigration {
        lines: out,
        applied: migrated.applied,
    })
}

/// Migrates a full session file (header + event lines) to the current
/// version, returning the migrated lines.
///
/// # Errors
///
/// Returns [`MigrationError::UnknownVersion`] / [`MigrationError::BadHeader`]
/// from the header migration.
pub fn migrate_session_lines(lines: &[&str]) -> Result<Vec<String>, MigrationError> {
    migrate_session(lines).map(|migrated| migrated.lines.into_iter().map(Cow::into_owned).collect())
}

/// Errors from session migration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MigrationError {
    /// Header line is not parseable as a session header object.
    #[error("bad session header: {0}")]
    BadHeader(String),
    /// File version is newer than the current supported version. `found` is
    /// the raw header number (u64-wide): a version that does not even fit
    /// `u32` is rejected here too, never truncated into a historical one.
    #[error("session version {found} is newer than supported {current}; refusing to load")]
    UnknownVersion {
        /// Version found in the file header.
        found: u64,
        /// Maximum version this build understands.
        current: u32,
    },
}
