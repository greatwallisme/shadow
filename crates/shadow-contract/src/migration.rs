//! Session JSONL migration on load (contract 034).
//!
//! Session files carry a `version` field in their header line. Loading a
//! file older than [`CURRENT_SESSION_VERSION`] migrates it forward
//! automatically, event-by-event, with nothing dropped; a file newer than
//! the current version is rejected with an explicit error. There is no
//! direct-read path around migration by construction: these helpers are
//! the only transform, and they never drop events.

use serde_json::Value;
use shadow_protocol::CURRENT_SESSION_VERSION;

use crate::versioning::{BreakingChange, MigrationStep, Surface};

/// Builds one migration step (the session step table's single constructor:
/// every step transforms one header version into the next with the same
/// identity-on-header shape, so the table stays scannable per line).
fn step(version: u32, description: &str, automatic: &str) -> MigrationStep {
    MigrationStep {
        change: BreakingChange {
            version,
            surface: Surface::Session,
            description: description.to_owned(),
        },
        automatic: automatic.to_owned(),
    }
}

/// Migration steps for the session surface, oldest first.
///
/// Version 1 is the initial release; the list grows with every breaking
/// session-format change. Each step transforms one version into the next.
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
            "event vocabulary gains reasoning_delta (contract 137)",
            "header unchanged; event lines gain an additive reasoning_delta kind",
        ),
        // v2 -> v3 is purely additive like v1 -> v2: the new `bash_exec`
        // kind appears only in EVENT lines and the HEADER is untouched,
        // so the step is an identity on the header.
        step(
            3,
            "event vocabulary gains bash_exec (contract 141)",
            "header unchanged; event lines gain an additive bash_exec kind",
        ),
        // v3 -> v4 is purely additive like its predecessors: the new
        // `turn_usage` kind appears only in EVENT lines, the HEADER is
        // untouched, and older readers reject v4 with VersionTooNew.
        step(
            4,
            "event vocabulary gains turn_usage (contract 150)",
            "header unchanged; event lines gain an additive turn_usage kind",
        ),
        // v4 -> v5 is additive on EVENT lines only: `permission_request`
        // gains a `text` payload deserialized with an empty default on
        // older lines, and the HEADER is untouched.
        step(
            5,
            "permission_request event gains text field (contract 169)",
            "header unchanged; permission_request events gain an additive text field",
        ),
        // v5 -> v6 is additive on EVENT lines only: the two whole-block
        // kinds appear in files written through the persistence
        // projection (`consolidate_deltas` at the append boundary); the
        // HEADER is untouched and v5-and-older files read as-is.
        step(
            6,
            "event vocabulary gains reasoning_text + assistant_text (contract 155)",
            "header unchanged; event lines gain additive reasoning_text/assistant_text kinds",
        ),
        // v6 -> v7 is additive on EVENT lines only: `compaction` events
        // carrying a summary body deserialize with a `None` default on
        // older lines, and the HEADER is untouched — every v6-and-older
        // file reads as-is.
        step(
            7,
            "compaction event gains an optional summary field (contract 027 revision)",
            "header unchanged; compaction events gain an additive summary field",
        ),
        // v7 -> v8 is additive on EVENT lines only: a `tool_result`
        // reference may now be the `{"type":"image", ...}` untagged form,
        // which older readers cannot express — the HEADER is untouched
        // and every v7-and-older file reads as-is (text-only lines
        // serialize byte-identically).
        step(
            8,
            "tool_result reference gains the image form (contract 181)",
            "header unchanged; tool_result references gain the additive image form",
        ),
        // v8 -> v9 is additive on EVENT lines only: the new
        // `hook_failed` kind appears only in EVENT lines and the HEADER
        // is untouched, so the step is an identity on the header.
        step(
            9,
            "event vocabulary gains hook_failed (contract 184)",
            "header unchanged; event lines gain an additive hook_failed kind",
        ),
        // v9 -> v10 is additive on EVENT lines only: the new
        // `hook_context_injected` kind appears only in EVENT lines and
        // the HEADER is untouched, so the step is an identity on the
        // header.
        step(
            10,
            "event vocabulary gains hook_context_injected (contract 184 revision)",
            "header unchanged; event lines gain an additive hook_context_injected kind",
        ),
        // v10 -> v11 is additive on EVENT lines only: the new kinds and
        // the `origin` event field appear only in EVENT lines (absent
        // keys deserialize to defaults on every older line) and the
        // HEADER is untouched, so the step is an identity on the header.
        step(
            11,
            "subagent observability: event origin field + usage/cache-guard kinds (contract 187)",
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
            "subagent_usage drops in-kind attribution fields (review fix 187-F23)",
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
            "cache observability: cache_break_alert kind + turn_usage diagnostic fields (contract 190)",
            "header unchanged; turn_usage events gain additive diagnostic fields and a new alert kind",
        ),
        // v13 -> v14 is additive on EVENT lines only (contract 192): the
        // host-written `session_title_set` and `session_closed` metadata
        // kinds appear only in files written by the resume-surface hosts,
        // the HEADER is untouched, and older files never contain them —
        // the step is an identity on the header.
        step(
            14,
            "resume surface: session_title_set + session_closed kinds (contract 192)",
            "header unchanged; event lines gain additive session_title_set/session_closed kinds",
        ),
        // v14 -> v15 is additive on EVENT lines only (contract 193): the
        // host-written `file_checkpoint` kind appears only in files written
        // by checkpointing-enabled hosts, the HEADER is untouched, and
        // older files never contain it — the step is an identity on the
        // header.
        step(
            15,
            "checkpointing: file_checkpoint kind (contract 193)",
            "header unchanged; event lines gain the additive file_checkpoint kind",
        ),
        // v15 -> v16 is additive on EVENT lines only (contract 199): the
        // `compaction` kind gains the optional `mode` / `pivot_seq` fields
        // (serde defaults; a missing pair reads as the full mode), the
        // HEADER is untouched, and older files never contain them — the
        // step is an identity on the header.
        step(
            16,
            "partial compact: compaction mode + pivot_seq fields (contract 199)",
            "header unchanged; compaction events gain additive mode/pivot_seq fields",
        ),
        // v16 -> v17 is additive on EVENT lines only (contract 204): the
        // `lsp_diagnostics_injected` kind appears in files written by hosts
        // with an LSP manager wired, the HEADER is untouched, and older
        // files never contain it — the step is an identity on the header.
        step(
            17,
            "turn-boundary LSP diagnostics: lsp_diagnostics_injected kind (contract 204)",
            "header unchanged; event lines gain the additive lsp_diagnostics_injected kind",
        ),
        // v17 -> v18 is additive FIELDS on one EVENT kind (contract 204's
        // 2026-09-17 revision): `lsp_diagnostics_injected` gains the
        // serde-default `summary`/`preview` pair (TUI notice faces), the
        // HEADER is untouched, and v17-era lines read with both fields
        // empty — the step is an identity on the header.
        step(
            18,
            "LSP diagnostics notice faces: summary/preview fields (contract 204 revision)",
            "header unchanged; lsp_diagnostics_injected lines gain additive summary/preview fields",
        ),
        // v18 -> v19 is an additive FIELDS change on the HEADER (contract
        // 205): `SessionHeader` gains `startup_profile` (serde default =
        // Full), the resume-time single source of the session's startup
        // profile. Older headers deserialize with the default — the step is
        // a default-fill identity — and EVENT lines are untouched.
        step(
            19,
            "startup profile: SessionHeader startup_profile field (contract 205)",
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
            "stream idle re-dispatch: stream_retried kind (contract 216)",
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
            "tool start observability: tool_call_started kind + duration_ms field (contract 219)",
            "header unchanged; event lines gain the additive tool_call_started kind and tool_result gains an additive duration_ms field",
        ),
        // v22 -> v23 is purely additive (contract 217): the
        // `skill_activated` / `skill_tool_denied` EVENT kinds join the
        // vocabulary (the skill activation boundary and its whitelist
        // refusal face). The HEADER shape is unchanged, and older files
        // never contain the kinds — the step is an identity on the header.
        step(
            23,
            "skill activation boundary: skill_activated + skill_tool_denied kinds (contract 217)",
            "header unchanged; event lines gain the additive skill_activated and skill_tool_denied kinds",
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
/// newer than the current supported version, or
/// [`MigrationError::BadHeader`] when the line is not a JSON object.
pub fn migrate_header(line: &str) -> Result<HeaderMigration, MigrationError> {
    let mut header: Value =
        serde_json::from_str(line).map_err(|e| MigrationError::BadHeader(e.to_string()))?;
    if !header.is_object() {
        return Err(MigrationError::BadHeader("not a JSON object".to_owned()));
    }
    let obj = header
        .as_object_mut()
        .ok_or_else(|| MigrationError::BadHeader("not a JSON object".to_owned()))?;
    let from = obj.get("version").and_then(Value::as_u64).unwrap_or(0) as u32;
    if from > CURRENT_SESSION_VERSION {
        return Err(MigrationError::UnknownVersion {
            found: from,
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

/// Migrates a full session file (header + event lines) to the current
/// version.
///
/// Every non-empty event line is preserved verbatim (events are
/// append-only facts; v1 does not rewrite them), so no events are lost.
///
/// # Errors
///
/// Returns [`MigrationError::UnknownVersion`] / [`MigrationError::BadHeader`]
/// from the header migration.
pub fn migrate_session_lines(lines: &[&str]) -> Result<Vec<String>, MigrationError> {
    let header_line = lines.first().ok_or_else(|| {
        MigrationError::BadHeader("empty session file: no header line".to_owned())
    })?;
    let migrated = migrate_header(header_line)?;
    let mut out = vec![
        serde_json::to_string(&migrated.header)
            .map_err(|e| MigrationError::BadHeader(e.to_string()))?,
    ];
    // Events are copied verbatim: append-only, never dropped.
    for line in lines.iter().skip(1) {
        if !line.trim().is_empty() {
            out.push((*line).to_owned());
        }
    }
    Ok(out)
}

/// Errors from session migration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MigrationError {
    /// Header line is not parseable as a session header object.
    #[error("bad session header: {0}")]
    BadHeader(String),
    /// File version is newer than the current supported version.
    #[error("session version {found} is newer than supported {current}; refusing to load")]
    UnknownVersion {
        /// Version found in the file header.
        found: u32,
        /// Maximum version this build understands.
        current: u32,
    },
}
