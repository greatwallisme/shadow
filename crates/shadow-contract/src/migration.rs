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

/// Migration steps for the session surface, oldest first.
///
/// Version 1 is the initial release; the list grows with every breaking
/// session-format change. Each step transforms one version into the next.
#[must_use]
pub fn session_migrations() -> Vec<MigrationStep> {
    vec![
        MigrationStep {
            change: BreakingChange {
                version: 1,
                surface: Surface::Session,
                description: "initial session JSONL schema".to_owned(),
            },
            // v0 (pre-release dev format) headers lack `model`; migration
            // defaults it so the v1 header shape is always present.
            automatic: "header gains model field; missing values default to \"\"".to_owned(),
        },
        MigrationStep {
            change: BreakingChange {
                version: 2,
                surface: Surface::Session,
                description: "event vocabulary gains reasoning_delta (contract 137)".to_owned(),
            },
            // v1 -> v2 is purely additive: a new EventKind variant appears in
            // EVENT lines, the HEADER shape is unchanged, so the step is an
            // identity on the header (the version rewrite below does the rest).
            automatic: "header unchanged; event lines gain an additive reasoning_delta kind"
                .to_owned(),
        },
        MigrationStep {
            change: BreakingChange {
                version: 3,
                surface: Surface::Session,
                description: "event vocabulary gains bash_exec (contract 141)".to_owned(),
            },
            // v2 -> v3 is purely additive like v1 -> v2: the new `bash_exec`
            // kind appears only in EVENT lines and the HEADER is untouched,
            // so the step is an identity on the header.
            automatic: "header unchanged; event lines gain an additive bash_exec kind".to_owned(),
        },
        MigrationStep {
            change: BreakingChange {
                version: 4,
                surface: Surface::Session,
                description: "event vocabulary gains turn_usage (contract 150)".to_owned(),
            },
            // v3 -> v4 is purely additive like its predecessors: the new
            // `turn_usage` kind appears only in EVENT lines, the HEADER is
            // untouched, and older readers reject v4 with VersionTooNew.
            automatic: "header unchanged; event lines gain an additive turn_usage kind".to_owned(),
        },
        MigrationStep {
            change: BreakingChange {
                version: 5,
                surface: Surface::Session,
                description: "permission_request event gains text field (contract 169)".to_owned(),
            },
            // v4 -> v5 is additive on EVENT lines only: `permission_request`
            // gains a `text` payload deserialized with an empty default on
            // older lines, and the HEADER is untouched.
            automatic: "header unchanged; permission_request events gain an additive text field"
                .to_owned(),
        },
        MigrationStep {
            change: BreakingChange {
                version: 6,
                surface: Surface::Session,
                description:
                    "event vocabulary gains reasoning_text + assistant_text (contract 155)"
                        .to_owned(),
            },
            // v5 -> v6 is additive on EVENT lines only: the two whole-block
            // kinds appear in files written through the persistence
            // projection (`consolidate_deltas` at the append boundary); the
            // HEADER is untouched and v5-and-older files read as-is.
            automatic:
                "header unchanged; event lines gain additive reasoning_text/assistant_text kinds"
                    .to_owned(),
        },
        MigrationStep {
            change: BreakingChange {
                version: 7,
                surface: Surface::Session,
                description:
                    "compaction event gains an optional summary field (contract 027 revision)"
                        .to_owned(),
            },
            // v6 -> v7 is additive on EVENT lines only: `compaction` events
            // carrying a summary body deserialize with a `None` default on
            // older lines, and the HEADER is untouched — every v6-and-older
            // file reads as-is.
            automatic: "header unchanged; compaction events gain an additive summary field"
                .to_owned(),
        },
        MigrationStep {
            change: BreakingChange {
                version: 8,
                surface: Surface::Session,
                description: "tool_result reference gains the image form (contract 181)".to_owned(),
            },
            // v7 -> v8 is additive on EVENT lines only: a `tool_result`
            // reference may now be the `{"type":"image", ...}` untagged form,
            // which older readers cannot express — the HEADER is untouched
            // and every v7-and-older file reads as-is (text-only lines
            // serialize byte-identically).
            automatic: "header unchanged; tool_result references gain the additive image form"
                .to_owned(),
        },
        MigrationStep {
            change: BreakingChange {
                version: 9,
                surface: Surface::Session,
                description: "event vocabulary gains hook_failed (contract 184)".to_owned(),
            },
            // v8 -> v9 is additive on EVENT lines only: the new
            // `hook_failed` kind appears only in EVENT lines and the HEADER
            // is untouched, so the step is an identity on the header.
            automatic: "header unchanged; event lines gain an additive hook_failed kind".to_owned(),
        },
        MigrationStep {
            change: BreakingChange {
                version: 10,
                surface: Surface::Session,
                description: "event vocabulary gains hook_context_injected (contract 184 revision)"
                    .to_owned(),
            },
            // v9 -> v10 is additive on EVENT lines only: the new
            // `hook_context_injected` kind appears only in EVENT lines and
            // the HEADER is untouched, so the step is an identity on the
            // header.
            automatic: "header unchanged; event lines gain an additive hook_context_injected kind"
                .to_owned(),
        },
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
