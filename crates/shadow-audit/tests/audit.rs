//! Contract 031 audit scenarios.

use chrono::Utc;
use serde_json::json;
use shadow_audit::{AppendOutcome, AuditLog, project, sanitize_text, sanitize_value};
use shadow_protocol::{Event, EventKind};

fn event(seq: u64, kind: EventKind) -> Event {
    Event {
        seq,
        ts: Utc::now(),
        turn_id: format!("t-{seq}"),
        kind,
    }
}

#[test]
fn test_tool_call_audited() {
    let call = event(
        3,
        EventKind::ToolCall {
            call_id: "c1".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: json!({"command": "ls"}),
        },
    );
    // The permission decision on the same turn is audited too.
    let decision = event(
        4,
        EventKind::PermissionRequest {
            permission_kind: "command".to_owned(),
            tool: "bash".to_owned(),
            decision: "allow".to_owned(),
        },
    );
    let record = project(&call).expect("tool call audited");
    assert_eq!(record.kind, "tool_call");
    assert!(record.summary.contains("bash"));
    assert!(record.summary.contains("ls"));
    let perm = project(&decision).expect("permission decision audited");
    assert_eq!(perm.kind, "permission_request");
    assert!(perm.summary.contains("allow"));
}

#[test]
fn test_audit_export() {
    let events = vec![
        event(
            1,
            EventKind::UserPrompt {
                text: "hello".to_owned(),
            },
        ),
        event(
            2,
            EventKind::ToolCall {
                call_id: "c1".to_owned(),
                tool_name: "read".to_owned(),
                arguments: json!({"path": "/tmp/x"}),
            },
        ),
        event(
            3,
            EventKind::PermissionDenied {
                permission_kind: "filesystem".to_owned(),
                tool: "write".to_owned(),
                reason: "outside cwd".to_owned(),
            },
        ),
        // Non-audit events are excluded from the projection.
        event(
            4,
            EventKind::TextDelta {
                index: 0,
                text: "streaming".to_owned(),
            },
        ),
    ];
    let exported = AuditLog::export(&events).expect("export succeeds");
    let lines: Vec<&str> = exported.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines.iter().any(|l| l.contains("user_prompt")));
    assert!(lines.iter().any(|l| l.contains("tool_call")));
    assert!(lines.iter().any(|l| l.contains("permission_denied")));
    assert!(!exported.contains("text_delta"));
}

#[test]
fn test_audit_sensitive_fields_sanitized() {
    let args = json!({
        "command": "curl -H api_key",
        "api_key": "sk-secret-value",
        "nested": {"token": "tok-123", "note": "keep"}
    });
    let sanitized = sanitize_value(&args);
    assert_eq!(sanitized["api_key"], json!("<redacted>"));
    assert_eq!(sanitized["nested"]["token"], json!("<redacted>"));
    assert_eq!(sanitized["nested"]["note"], json!("keep"));
    assert!(!sanitized.to_string().contains("sk-secret-value"));
    assert!(!sanitized.to_string().contains("tok-123"));

    // Inline key=value secrets in free text.
    let text = "connect with api_key=abc123 now";
    assert_eq!(sanitize_text(text), "connect with api_key=<redacted> now");

    // Projection path: a tool call carrying a key lands sanitized.
    let call = event(
        1,
        EventKind::ToolCall {
            call_id: "c1".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: args,
        },
    );
    let record = project(&call).expect("audited");
    assert!(!record.summary.contains("sk-secret-value"));
    assert!(record.summary.contains("<redacted>"));
}

#[test]
fn test_audit_failure_non_blocking() {
    // A path that cannot be created (a file used as a directory component)
    // forces an append failure; the outcome carries the failure text and
    // the caller keeps running.
    let temp = tempfile::tempdir().expect("tempdir");
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, b"file").expect("write blocker");
    let audit = AuditLog::new(blocker.join("sub").join("audit.jsonl"));
    let record = shadow_audit::AuditRecord {
        seq: 1,
        kind: "tool_call".to_owned(),
        turn_id: "t-1".to_owned(),
        summary: "tool_call bash: {}".to_owned(),
    };
    let outcome = audit.append(&record);
    match &outcome {
        AppendOutcome::Failed(msg) => assert!(msg.starts_with("audit write failed")),
        AppendOutcome::Written => panic!("append must fail against a file-as-dir path"),
    }

    // Successful path writes the record and never errors.
    let ok_log = AuditLog::new(temp.path().join("audit").join("audit.jsonl"));
    assert_eq!(ok_log.append(&record), AppendOutcome::Written);
    let written = std::fs::read_to_string(ok_log.path()).expect("audit written");
    assert!(written.contains("tool_call"));
}
