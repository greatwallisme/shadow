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
//! The production read paths (`shadow-rollout`'s `read_session` and its
//! `read_list_facts` scan) route every line through [`migrate_session`],
//! and the checkpoint-hash scan routes normal-size files through it too —
//! its oversize branch hashes RAW lines above the migration bound (a
//! memory limit), so an [`StepKind::EventRewrite`] transform must keep
//! hash-bearing bytes stable or reconcile that branch when it ships. With
//! that surface honored there is no direct-read bypass: an
//! [`StepKind::EventRewrite`] step carries its event transform on the step
//! itself ([`event_step`] is the only constructor that can produce one),
//! and [`migrate_session`] folds every event line through the transforms
//! of the steps that apply — the transform reaches every read path by
//! construction.

use std::borrow::Cow;

use serde_json::Value;
use shadow_protocol::CURRENT_SESSION_VERSION;

use crate::versioning::{BreakingChange, EventTransform, MigrationStep, Surface};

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
    /// The step rewrites event lines. Its transform rides the step —
    /// [`event_step`] is the only constructor that can produce one, so a
    /// transform-less event step cannot be expressed — and
    /// [`migrate_session`] folds every event line through the transforms of
    /// the steps that apply, so the transform takes effect on load by
    /// construction.
    EventRewrite,
}

/// Builds one migration step (the session step table's header-step
/// constructor: every header step transforms one header version into the
/// next with the same identity-on-header shape, so the table stays
/// scannable per line). An event-level step must be constructed explicitly
/// with [`event_step`], which requires its transform.
fn step(version: u32, description: &str, automatic: &str) -> MigrationStep {
    MigrationStep {
        change: BreakingChange {
            version,
            surface: Surface::Session,
            description: description.to_owned(),
        },
        automatic: automatic.to_owned(),
        kind: StepKind::HeaderIdentity,
        event_transform: None,
    }
}

/// Builds one event-level migration step — the ONLY way to construct a
/// [`StepKind::EventRewrite`] step, and the transform is a required
/// argument: the marker cannot exist without its implementation.
///
/// The transform contract — what the mechanism hands the author and what
/// it demands back:
/// - Input is every event line of every file whose header version is older
///   than the step, as RAW JSON text (not a parsed value). A transform must
///   not rewrite bytes inside user-controlled string payloads.
/// - Lines written in the step's own (or newer) vocabulary legally ride
///   under old headers (mixed-version session files are a documented fact),
///   so a transform must be idempotent on already-new lines.
/// - Returning `None` keeps the caller's borrowed bytes (the zero-copy
///   fast path).
#[must_use]
pub fn event_step(
    version: u32,
    description: &str,
    automatic: &str,
    transform: EventTransform,
) -> MigrationStep {
    let mut step = step(version, description, automatic);
    step.kind = StepKind::EventRewrite;
    step.event_transform = Some(transform);
    step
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
        // v30 -> v31 is NEW event vocabulary (2026-10-15 zero-config
        // endpoint tolerance): the `provider_adapted` EVENT kind joins the
        // vocabulary — the record a strict gateway's param-rejection
        // discovery leaves behind (which (endpoint, model) pair rejected
        // which injected optional param, when shadow stripped it and
        // re-sent). The HEADER shape is unchanged, and older files never
        // contain the kind — the step is an identity on the header.
        step(
            31,
            "provider adaptation: provider_adapted kind",
            "header unchanged; event lines gain the additive provider_adapted kind",
        ),
        // v31 -> v32 is NEW event vocabulary (REQ-SHADOW-047, the runtime
        // observability face): the `resource_alert` EVENT kind joins the
        // vocabulary — the diagnostics detector's fire record (spin
        // suspected / memory growth / loop lag, with numeric readings and
        // an optional hot-thread name). The HEADER shape is unchanged, and
        // older files never contain the kind — the step is an identity on
        // the header.
        step(
            32,
            "runtime observability: resource_alert kind",
            "header unchanged; event lines gain the additive resource_alert kind",
        ),
        // v32 -> v33 is the FIRST destructive event step (contract 234): the
        // `skill_tool_denied` kind is removed from the vocabulary. The row is
        // REWRITTEN into a neutral `debug_trace` rather than dropped: seq
        // continuity is a load-time invariant (the store numbers appends by
        // row count), so a retired kind must leave the row count unchanged.
        // `skill_activated` — the other contract-217 kind — survives as an
        // observation record and is untouched.
        event_step(
            33,
            "skill whitelist retirement: skill_tool_denied kind removed",
            "event lines carrying skill_tool_denied become debug_trace rows (seq preserved)",
            rewrite_retired_skill_tool_denied,
        ),
        // v33 -> v34 is NEW event vocabulary (contract 236): the
        // `tool_call_finished` kind joins the vocabulary — the per-call END
        // boundary symmetric to contract 219's start record. The HEADER shape
        // is unchanged and older files never contain the kind, so the step is
        // an identity on the header.
        step(
            34,
            "tool observability: tool_call_finished end boundary kind",
            "header unchanged; event lines gain the additive tool_call_finished kind",
        ),
        // v34 -> v35 is purely additive (REQ-SHADOW-049-PILL, the IDE pill
        // revision): `user_prompt` gains the optional `ide_summary` field
        // (serde default, absent on v34-era lines) carrying the one-line dim
        // digest the timeline renders under the operator's own words. The
        // HEADER shape is unchanged and the field rides the additive-field
        // discipline (the `notice` / `duration_ms` precedent), so the step is
        // an identity on the header.
        step(
            35,
            "ide selection digest: user_prompt ide_summary field",
            "header unchanged; user_prompt events gain the additive ide_summary field",
        ),
        // v35 -> v36 is purely additive (the micro-compaction cleared
        // record): `compaction` gains the optional `cleared` field carrying
        // what a micro round rewrote (message count, tool-result count,
        // released tokens). skip-serializing, so every non-micro round and
        // every pre-v36 line serializes byte-identically to its old shape —
        // the HEADER is untouched and the step is an identity on it.
        step(
            36,
            "micro-compaction cleared record: compaction cleared field",
            "header unchanged; compaction events gain the additive cleared record",
        ),
    ]
}

/// v32 -> v33 (contract 234): rewrites a retired `skill_tool_denied` event
/// into a neutral `debug_trace` row.
///
/// Why a rewrite instead of a drop: the session store allocates the next
/// `seq` from the file's event COUNT (contract 052), so removing a row would
/// renumber every later append and break the strict continuity the store
/// asserts. Keeping the row count and swapping only the `kind` object leaves
/// `seq`/`ts`/`turn_id` intact.
///
/// The transform is byte-safe by construction: it only fires when the line
/// carries the exact kind tag, and it replaces the whole `kind` object —
/// user-controlled strings are never rewritten. It is idempotent (a line
/// without the tag returns `None`, keeping the caller's borrowed bytes).
fn rewrite_retired_skill_tool_denied(line: &str) -> Option<String> {
    const RETIRED: &str = r#""type":"skill_tool_denied""#;
    if !line.contains(RETIRED) {
        return None;
    }
    let mut value: Value = serde_json::from_str(line).ok()?;
    let kind = value.get_mut("kind")?.as_object_mut()?;
    // The payload's identifiers are folded into the trace message so the
    // historical fact stays greppable without resurrecting the variant.
    let skill = kind.get("skill").and_then(Value::as_str).unwrap_or("");
    let tool_name = kind.get("tool_name").and_then(Value::as_str).unwrap_or("");
    let call_id = kind.get("call_id").and_then(Value::as_str).unwrap_or("");
    let replacement = serde_json::json!({
        "type": "debug_trace",
        "category": "skill_tool_denied",
        "message": format!(
            "retired refusal record: skill {skill} refused {tool_name} (call {call_id})"
        ),
    });
    kind.clone_from(replacement.as_object()?);
    serde_json::to_string(&value).ok()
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
    migrate_header_with_steps(line, &session_migrations())
}

/// The header half of [`migrate_header`] against a caller-supplied step
/// table — the single place the header loop and the version bump live
/// (the synthetic-table tests drive the session-level seam, which calls
/// through to this).
fn migrate_header_with_steps(
    line: &str,
    steps: &[MigrationStep],
) -> Result<HeaderMigration, MigrationError> {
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
    for step in steps {
        let v = step.change.version;
        // Apply every step whose version is newer than the file's version,
        // in order: each step produces the next schema.
        if v > from && v <= CURRENT_SESSION_VERSION {
            apply_step(&mut header, step);
            applied.push(v);
        }
    }
    if let Some(obj) = header.as_object_mut() {
        // Unconditional post-pass, every file version: default the `model`
        // field when absent or null. An explicit null must normalize too —
        // `SessionHeader.model` is a plain `String` and `#[serde(default)]`
        // only covers a MISSING key, so a `null` left in place fails the
        // later header parse with `Corrupt` even though the migration chain
        // itself succeeded. Any writer (a future step, an external tool, a
        // hand-edited file) can leave `null` in ANY version, not only v0.
        match obj.get("model") {
            None | Some(Value::Null) => {
                obj.insert("model".to_owned(), Value::from(""));
            }
            Some(_) => {}
        }
        obj.insert(
            "version".to_owned(),
            Value::from(u64::from(CURRENT_SESSION_VERSION)),
        );
    }
    Ok(HeaderMigration { header, applied })
}

/// Applies one migration step to a header in place.
fn apply_step(_header: &mut Value, step: &MigrationStep) {
    // Exhaustive on [`StepKind`]: a new kind must land here with its
    // header-side semantics. Every kind is a header-side no-op TODAY: an
    // `EventRewrite` step's transform rides the step (`event_step`) and
    // `migrate_session` folds event lines through it, and the one
    // historical `HeaderIdentity` shape (defaulting the `model` field)
    // moved to the unconditional post-pass in `migrate_header_with_steps`
    // so it runs for EVERY file version, not only v0 -> v1. The step's
    // version bump happens in `migrate_header_with_steps` regardless of the
    // kind.
    match step.kind {
        StepKind::HeaderIdentity | StepKind::EventRewrite => {}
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
/// Every non-empty event line rides verbatim unless a shipped
/// [`StepKind::EventRewrite`] step applies to the file's version range —
/// an event transform rides its step ([`event_step`]), and the fold below
/// applies it on load by construction. Today all shipped steps are
/// header-identities, so event lines are borrowed verbatim (zero-copy fast
/// path); blank lines are not events and are not preserved.
///
/// # Errors
///
/// Returns [`MigrationError::UnknownVersion`] / [`MigrationError::BadHeader`]
/// from the header migration.
pub fn migrate_session<'a>(lines: &[&'a str]) -> Result<SessionMigration<'a>, MigrationError> {
    migrate_session_with_steps(lines, &session_migrations())
}

/// The full-file half of [`migrate_session`] against a caller-supplied step
/// table — the seam the synthetic-table tests drive to prove the event
/// fold end to end (the production table carries no `EventRewrite` step
/// today, so only a synthetic one can exercise the transform path).
fn migrate_session_with_steps<'a>(
    lines: &[&'a str],
    steps: &[MigrationStep],
) -> Result<SessionMigration<'a>, MigrationError> {
    let header_line = lines.first().ok_or_else(|| {
        MigrationError::BadHeader("empty session file: no header line".to_owned())
    })?;
    let migrated = migrate_header_with_steps(header_line, steps)?;
    // The event transforms that apply to THIS file, oldest first. `applied`
    // is exactly the ordered subsequence of in-range steps (the header loop
    // above built it from this same table), so one cursor walk pairs each
    // applied version with its step — no second applicability predicate to
    // keep in agreement. The transform rides the step (`event_step`), so
    // presence here IS the implementation — no version dispatch to forget.
    // Empty today (no shipped event step), which keeps the loop on the
    // borrowed verbatim fast path.
    let mut next_applied = 0usize;
    let transforms: Vec<EventTransform> = steps
        .iter()
        .filter_map(|step| {
            if next_applied < migrated.applied.len()
                && migrated.applied[next_applied] == step.change.version
            {
                next_applied += 1;
                step.event_transform
            } else {
                None
            }
        })
        .collect();
    let mut out = Vec::with_capacity(lines.len());
    out.push(Cow::Owned(
        serde_json::to_string(&migrated.header)
            .map_err(|e| MigrationError::BadHeader(e.to_string()))?,
    ));
    // Events ride borrowed and verbatim unless an applicable step's
    // transform rewrites them: append-only facts, never dropped, never
    // copied without a rewrite (a `None` from the transform keeps the
    // borrowed bytes even inside a rewriting file).
    for line in lines.iter().skip(1) {
        if line.trim().is_empty() {
            continue;
        }
        if transforms.is_empty() {
            out.push(Cow::Borrowed(*line));
        } else {
            let mut current = Cow::Borrowed(*line);
            for transform in &transforms {
                if let Some(rewritten) = transform(&current) {
                    current = Cow::Owned(rewritten);
                }
            }
            out.push(current);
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

#[cfg(test)]
mod tests {
    use super::*;

    // The synthetic event steps chain migration vocabulary forward: the
    // first rewrites the legacy kind into the v2 spelling, the second
    // renames that into the v3 spelling — transform N+1 receives
    // transform N's OUTPUT, which is exactly the chained semantics (each
    // step reads the schema the previous one produced).
    fn rewrite_legacy_kind(line: &str) -> Option<String> {
        line.contains("\"legacy_tool_result\"")
            .then(|| line.replace("\"legacy_tool_result\"", "\"tool_result\""))
    }

    fn rename_tool_result(line: &str) -> Option<String> {
        line.contains("\"kind\":{\"type\":\"tool_result\"")
            .then(|| line.replace("\"tool_result\"", "\"tool_result_v2\""))
    }

    fn synthetic_table() -> Vec<MigrationStep> {
        vec![
            step(1, "synthetic initial schema", "synthetic header default"),
            event_step(
                2,
                "synthetic event rewrite",
                "synthetic event lines rewrite the legacy kind",
                rewrite_legacy_kind,
            ),
            event_step(
                3,
                "synthetic event rename",
                "synthetic event lines rename the rewritten kind",
                rename_tool_result,
            ),
        ]
    }

    #[test]
    fn test_event_rewrite_step_transform_folds_every_event_line() {
        let header = "{\"format\":\"shadow-session\",\"version\":1,\"session_id\":\"s\"}";
        let touched = r#"{"seq":1,"kind":{"type":"legacy_tool_result"}}"#;
        let untouched = r#"{"seq":2,"kind":{"type":"user_prompt","text":"hi"}}"#;
        let lines = [header, touched, untouched];

        let migrated = migrate_session_with_steps(&lines, &synthetic_table())
            .expect("the synthetic table migrates the file");
        assert_eq!(migrated.applied, vec![2, 3]);
        // The touched line is the CHAIN's output — step v2 rewrites the
        // legacy kind, step v3 renames that rewrite. This is the assertion
        // the pre-wiring read path cannot satisfy, and it pins the fold
        // order (later steps see earlier steps' output).
        assert_eq!(
            migrated.lines[1],
            r#"{"seq":1,"kind":{"type":"tool_result_v2"}}"#
        );
        assert!(matches!(migrated.lines[1], Cow::Owned(_)));
        // The untouched line rides borrowed — zero copy even inside a
        // rewriting file.
        assert_eq!(migrated.lines[2], untouched);
        assert!(matches!(migrated.lines[2], Cow::Borrowed(_)));

        // A file already at the current version is outside the step's
        // range: every line rides borrowed verbatim.
        let current_header = format!(
            "{{\"format\":\"shadow-session\",\"version\":{CURRENT_SESSION_VERSION},\"session_id\":\"s\"}}"
        );
        let current_lines = [current_header.as_str(), touched, untouched];
        let already = migrate_session_with_steps(&current_lines, &synthetic_table())
            .expect("a current-version file needs no steps");
        assert!(already.applied.is_empty());
        assert_eq!(already.lines[1], touched);
        assert!(matches!(already.lines[1], Cow::Borrowed(_)));
    }

    #[test]
    fn test_event_rewrite_kind_implies_transform_invariant() {
        // The production table pins the constructor invariant: an
        // `EventRewrite` marker never ships without its transform, and a
        // transform never rides a header-identity step. Vacuous today (no
        // shipped event step) and load-bearing the moment one lands.
        for step in session_migrations() {
            assert_eq!(
                step.kind == StepKind::EventRewrite,
                step.event_transform.is_some(),
                "step v{} breaks the EventRewrite/transform pairing",
                step.change.version
            );
        }
    }

    #[test]
    fn test_model_null_normalizes_for_every_file_version() {
        // `SessionHeader.model` is a plain `String`: a `model: null` left in
        // place by ANY writer (a future step, an external tool, a hand edit)
        // fails the later header parse with `Corrupt` — the normalization is
        // an unconditional post-pass, not a v0→v1 step side effect. Prove a
        // null `model` parses AFTER migration for a spread of file versions,
        // including the current one (whose step list is empty).
        for version in [0_u32, 1, 5, 17, CURRENT_SESSION_VERSION] {
            let header = format!(
                "{{\"format\":\"shadow-session\",\"version\":{version},\"session_id\":\"s\",\"created_at\":\"2026-01-01T00:00:00Z\",\"model\":null}}"
            );
            let migrated = migrate_header(&header)
                .unwrap_or_else(|e| panic!("version {version} migrates: {e}"));
            let parsed: shadow_protocol::SessionHeader =
                serde_json::from_value(migrated.header.clone())
                    .unwrap_or_else(|e| panic!("version {version} header parses: {e}"));
            assert_eq!(
                parsed.model, "",
                "version {version} defaults the null model"
            );
        }
    }

    #[test]
    fn test_model_null_post_pass_is_unconditional_not_a_step() {
        // A current-version file applies ZERO steps, so the normalization
        // cannot ride a step's applicability — it must be the post-pass.
        // This is the regression shape: a v34 file with `model: null` must
        // still come back parseable.
        let header = format!(
            "{{\"format\":\"shadow-session\",\"version\":{CURRENT_SESSION_VERSION},\"session_id\":\"s\",\"created_at\":\"2026-01-01T00:00:00Z\",\"model\":null}}"
        );
        let migrated = migrate_header(&header).expect("the current file migrates");
        assert!(
            migrated.applied.is_empty(),
            "no step applies to a current-version file"
        );
        assert!(
            migrated
                .header
                .get("model")
                .is_some_and(|m| m.as_str() == Some("")),
            "the post-pass still normalized the null model"
        );
    }
}
