//! Subagent run-log file header (contract 211).
//!
//! A subagent's full transcript lives in its own JSONL file under
//! `sessions/<parent_session_id>/subagents/<subagent_id>.jsonl`. The first
//! line is a [`SubagentLogHeader`]; every following line is one
//! [`Event`](crate::Event). The format is deliberately NOT the session-file
//! format: the session header's `parent_id` means fork lineage (HLD §2.1),
//! and a child run log must never be readable as a forked session — hence
//! its own format id, independent of [`FORMAT_ID`](crate::session::FORMAT_ID)
//! and of `CURRENT_SESSION_VERSION`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// File format identifier for a subagent run-log file (contract 211).
pub const SUBAGENT_LOG_FORMAT_ID: &str = "shadow-subagent-log";

/// Current version of the subagent run-log file format (contract 211).
/// Independent of the session schema version: the child log is a separate
/// file family whose only line vocabulary is the [`Event`](crate::Event)
/// wire schema it inherits verbatim.
pub const SUBAGENT_LOG_VERSION: u32 = 1;

/// The first line of a subagent run-log `.jsonl` file (contract 211).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SubagentLogHeader {
    /// File format identifier; always [`SUBAGENT_LOG_FORMAT_ID`].
    pub format: String,
    /// Run-log format version; starts at [`SUBAGENT_LOG_VERSION`].
    pub version: u32,
    /// The parent session this child run belongs to — the correlation key
    /// that ties the child log back to the main session log even when the
    /// file is read in isolation.
    pub parent_session_id: String,
    /// The spawned subagent's id (the value its events carry as `turn_id`
    /// and in `origin.subagent_id`).
    pub subagent_id: String,
    /// The agent definition name the child spawned from.
    pub agent_name: String,
    /// The spawning `task` tool call's correlation id (wire v20); `null`
    /// on v19-era rows.
    pub parent_call_id: Option<String>,
    /// Timestamp of the child's first logged event.
    pub created_at: DateTime<Utc>,
}

impl SubagentLogHeader {
    /// Creates a header for one child run from its first attributed event's
    /// binding fields.
    #[must_use]
    pub fn new(
        parent_session_id: String,
        subagent_id: String,
        agent_name: String,
        parent_call_id: Option<String>,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            format: SUBAGENT_LOG_FORMAT_ID.to_owned(),
            version: SUBAGENT_LOG_VERSION,
            parent_session_id,
            subagent_id,
            agent_name,
            parent_call_id,
            created_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SUBAGENT_LOG_FORMAT_ID, SUBAGENT_LOG_VERSION, SubagentLogHeader};
    use chrono::Utc;

    #[test]
    fn test_subagent_log_header_roundtrip() {
        // The header's serde shape is the file's first line: a roundtrip
        // must preserve every binding field, and the format id / version
        // must be stamped by the constructor (never caller-supplied).
        let header = SubagentLogHeader::new(
            "parent-session".to_owned(),
            "child-1".to_owned(),
            "general-purpose".to_owned(),
            Some("call-9".to_owned()),
            Utc::now(),
        );
        let line = serde_json::to_string(&header).expect("header serializes");
        let parsed: SubagentLogHeader = serde_json::from_str(&line).expect("header parses");
        assert_eq!(parsed, header);
        assert_eq!(parsed.format, SUBAGENT_LOG_FORMAT_ID);
        assert_eq!(parsed.version, SUBAGENT_LOG_VERSION);
        assert_eq!(parsed.parent_session_id, "parent-session");
        assert_eq!(parsed.parent_call_id.as_deref(), Some("call-9"));
    }

    #[test]
    fn test_subagent_log_header_v19_null_call_id() {
        // A v19-era origin carries no parent_call_id: the field must stay
        // PRESENT on the wire as null (never skipped) so readers can tell
        // "pre-v20 row" from "older header schema".
        let header = SubagentLogHeader::new(
            "p".to_owned(),
            "c".to_owned(),
            "worker".to_owned(),
            None,
            Utc::now(),
        );
        let line = serde_json::to_string(&header).expect("header serializes");
        assert!(
            line.contains("\"parent_call_id\":null"),
            "null call id stays an explicit wire null: {line}"
        );
    }
}
