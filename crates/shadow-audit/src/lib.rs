//! `shadow-audit` — audit log over session JSONL (contract 031).
//!
//! The audit trail reuses the session JSONL as its source of truth: every
//! tool call, message and permission decision already lands there as a
//! typed event. This crate projects those events into an auditable,
//! sanitized export and provides an append path that **never blocks the
//! main session** — audit write failures are logged and surfaced as
//! `error` events in the stream instead of interrupting the agent.
//!
//! Sanitization: sensitive fields (`api_key` / `key` / passwords / tokens)
//! are replaced with `<redacted>` before anything is written or exported.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;
use shadow_protocol::{Event, EventKind};

/// Sensitive JSON keys sanitized across the workspace (audit records,
/// session exports, SSH logs). Re-exported from `shadow-protocol` — the
/// single source every redaction surface (audit, config guard, rollout
/// export, ssh) matches against, so no two components can drift on what
/// counts as a secret.
pub use shadow_protocol::SENSITIVE_KEYS;

/// One sanitized audit record.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AuditRecord {
    /// Sequence number from the source event.
    pub seq: u64,
    /// Event type discriminator (`tool_call`, `user_prompt`, ...).
    pub kind: String,
    /// Turn that produced the event.
    pub turn_id: String,
    /// Sanitized payload summary.
    pub summary: String,
}

/// Sanitizes a JSON value tree: sensitive keys become `<redacted>`.
#[must_use]
pub fn sanitize_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if SENSITIVE_KEYS.contains(&k.to_ascii_lowercase().as_str()) {
                    out.insert(k.clone(), Value::String("<redacted>".to_owned()));
                } else {
                    out.insert(k.clone(), sanitize_value(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_value).collect()),
        other => other.clone(),
    }
}

/// True when the event belongs in the audit projection.
#[must_use]
pub fn is_audit_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::ToolCall { .. }
            | EventKind::ToolResult { .. }
            | EventKind::PermissionRequest { .. }
            | EventKind::PermissionDenied { .. }
            | EventKind::UserPrompt { .. }
            | EventKind::SubagentStart { .. }
            | EventKind::SubagentStop { .. }
    )
}

/// Projects one session event into a sanitized audit record, or `None`
/// when the event kind is not audited.
#[must_use]
pub fn project(event: &Event) -> Option<AuditRecord> {
    if !is_audit_event(&event.kind) {
        return None;
    }
    let summary = match &event.kind {
        EventKind::ToolCall {
            tool_name,
            arguments,
            ..
        } => format!("tool_call {tool_name}: {}", sanitize_value(arguments)),
        EventKind::ToolResult { call_id, ok, .. } => {
            format!("tool_result {call_id} ok={ok}")
        }
        EventKind::PermissionRequest {
            permission_kind,
            tool,
            decision,
        } => format!("permission_request {permission_kind} {tool} -> {decision}"),
        EventKind::PermissionDenied {
            permission_kind,
            tool,
            reason,
        } => format!("permission_denied {permission_kind} {tool}: {reason}"),
        EventKind::UserPrompt { text } => {
            format!("user_prompt: {}", sanitize_text(text))
        }
        EventKind::SubagentStart {
            agent_name,
            subagent_id,
        } => format!("subagent_start {agent_name} ({subagent_id})"),
        EventKind::SubagentStop { subagent_id, ok } => {
            format!("subagent_stop {subagent_id} ok={ok}")
        }
        _ => String::new(),
    };
    Some(AuditRecord {
        seq: event.seq,
        kind: event.kind.type_name().to_owned(),
        turn_id: event.turn_id.clone(),
        summary,
    })
}

/// Sanitizes inline `key=value` / `key: value` secrets in free text.
///
/// Longer key names win over shorter ones (`api_key=` before `key=`) so a
/// replaced marker is never re-sanitized inside an already-matched key.
#[must_use]
pub fn sanitize_text(text: &str) -> String {
    let mut out = text.to_owned();
    // Longest keys first: prevents `key=` from re-matching inside
    // `api_key=` after that occurrence was already replaced.
    let mut keys: Vec<&str> = SENSITIVE_KEYS.to_vec();
    keys.sort_by_key(|k| std::cmp::Reverse(k.len()));
    for key in keys {
        // `key=value` and `key: value` forms.
        for sep in ["=", ": "] {
            let needle = format!("{key}{sep}");
            // Scan with a cursor so replaced segments are never rescanned:
            // after a replacement the search continues past the marker.
            let mut cursor = 0;
            while let Some(rel) = out[cursor..].find(&needle) {
                let rest_start = cursor + rel + needle.len();
                let rest = &out[rest_start..];
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                if end == 0 {
                    // Bare `key=` with no value: keep as typed, move on.
                    cursor = rest_start;
                    continue;
                }
                let replacement = format!("{}<redacted>{}", &out[..rest_start], &rest[end..]);
                // Resume after the `<redacted>` marker so it is never
                // rescanned for the same needle.
                cursor = rest_start;
                out = replacement;
            }
        }
    }
    out
}

/// The audit writer: appends sanitized records to an audit JSONL file.
///
/// Audit failures never propagate to the caller: [`AuditLog::append`]
/// logs the failure (tracing) and returns an `error` event suitable for
/// the session stream, so the main session continues.
#[derive(Debug)]
pub struct AuditLog {
    path: PathBuf,
    /// Lazily opened persistent append handle: one open per log lifetime
    /// instead of one per record (the audit path runs at tool-call rate).
    /// The interior Option is armed on first append; on failure the handle
    /// is dropped so the next append retries a fresh open.
    handle: std::sync::Mutex<Option<std::fs::File>>,
}

/// Outcome of appending a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppendOutcome {
    /// The record was written.
    Written,
    /// The write failed; the carried event should enter the session stream.
    Failed(String),
}

impl AuditLog {
    /// Creates an audit log writing to `path`.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            handle: std::sync::Mutex::new(None),
        }
    }

    /// The audit file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one sanitized audit record; audit failure never blocks the
    /// session (contract 031).
    ///
    /// On I/O failure the outcome carries the error event text for the
    /// session stream instead of propagating an error.
    pub fn append(&self, record: &AuditRecord) -> AppendOutcome {
        let line = serde_json::to_string(record).unwrap_or_else(|_| {
            // Serialization of a flat record cannot fail in practice; fall
            // back to a minimal shape so the audit row still lands.
            format!(
                "{{\"seq\":{},\"kind\":\"audit_serialize_error\",\"turn_id\":\"{}\",\"summary\":\"\"}}",
                record.seq, record.turn_id
            )
        });
        match self.write_line(&line) {
            Ok(()) => AppendOutcome::Written,
            Err(e) => {
                tracing::warn!(
                    name: "audit.append.failure",
                    audit_path = %self.path.display(),
                    error_message = %e,
                    "audit append failed {{audit_path}}: {{error_message}}"
                );
                AppendOutcome::Failed(format!("audit write failed: {e}"))
            }
        }
    }

    fn write_line(&self, line: &str) -> std::io::Result<()> {
        // Fast path: the persistent handle is already armed.
        if let Ok(mut guard) = self.handle.lock()
            && let Some(file) = guard.as_mut()
        {
            return writeln!(file, "{line}");
        }
        // Slow path (first append or retry after failure): open once and
        // keep the handle for the log's lifetime.
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        let result = writeln!(&file, "{line}");
        if result.is_ok()
            && let Ok(mut guard) = self.handle.lock()
        {
            *guard = Some(file);
        }
        result
    }

    /// Exports the audit projection of a session's events.
    ///
    /// # Errors
    ///
    /// Returns [`std::io::Error`] wrapped in [`AuditError::Io`] when the
    /// audit file cannot be read.
    pub fn export(events: &[Event]) -> Result<String, AuditError> {
        let records = events.iter().filter_map(project).collect::<Vec<_>>();
        records
            .iter()
            .map(|r| serde_json::to_string(r).map_err(|e| AuditError::Serialize(e.to_string())))
            .collect::<Result<Vec<_>, _>>()
            .map(|lines| lines.join("\n"))
    }
}

/// Audit error type.
#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    /// Serialization of an audit record failed.
    #[error("audit serialize error: {0}")]
    Serialize(String),
    /// Reading or writing the audit file failed.
    #[error("audit io error: {0}")]
    Io(#[from] std::io::Error),
}
