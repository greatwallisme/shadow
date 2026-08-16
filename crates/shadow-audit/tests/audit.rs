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

#[test]
fn test_common_credential_spellings_redacted() {
    // Common credential spellings are all redacted by the key walk (contract
    // 049): the SENSITIVE_KEYS single source covers the usual variants.
    let value = json!({
        "access_token": "a",
        "auth_token": "b",
        "client_secret": "c",
        "private_key": "d",
        "secret_key": "e",
        "authorization": "f",
        "cookie": "g",
        "bearer": "h",
        "api-key": "i",
        "x-api-key": "j",
    });
    let redacted = sanitize_value(&value);
    for key in [
        "access_token",
        "auth_token",
        "client_secret",
        "private_key",
        "secret_key",
        "authorization",
        "cookie",
        "bearer",
        "api-key",
        "x-api-key",
    ] {
        assert_eq!(
            redacted[key],
            shadow_protocol::REDACTED,
            "`{key}` value is redacted"
        );
    }
}

#[test]
fn test_sanitize_matches_spaced_key_value() {
    // Spaced, JSON-quoted and Authorization: Bearer forms are all matched
    // (contract 049).
    let spaced = sanitize_text("api_key = sk-live-abcdef");
    assert!(
        !spaced.contains("sk-live-abcdef"),
        "spaced value redacted: {spaced}"
    );
    assert!(spaced.contains(shadow_protocol::REDACTED));
    let quoted = sanitize_text(r#""api_key": "sk-quoted""#);
    assert!(
        !quoted.contains("sk-quoted"),
        "JSON quoted value redacted: {quoted}"
    );
    let header = sanitize_text("Authorization: Bearer sk-bearer-token");
    assert!(
        !header.contains("sk-bearer-token"),
        "Authorization bearer token redacted: {header}"
    );
}

#[test]
fn test_sanitize_no_false_positive_on_substring() {
    // A key that is only a substring of a larger word is not over-redacted
    // (contract 049): the match requires a word boundary.
    for input in ["monkey=banana", "turnkey=value", "hockey=stick"] {
        let out = sanitize_text(input);
        assert_eq!(out, input, "{input} stays untouched");
    }
}

#[test]
fn test_permission_denied_reason_sanitized() {
    // A deny reason embedding a credential must not leak into the audit
    // summary (contract 049).
    let denied = event(
        5,
        EventKind::PermissionDenied {
            permission_kind: "command".to_owned(),
            tool: "bash".to_owned(),
            reason: "denied because api_key=sk-live-xyz".to_owned(),
        },
    );
    let record = project(&denied).expect("denied audited");
    assert!(
        !record.summary.contains("sk-live-xyz"),
        "deny reason credential scrubbed: {}",
        record.summary
    );
}

#[test]
fn test_audit_rollout_projection_same_set() {
    // The audit and rollout projection predicates agree on every event kind
    // (single source, contract 049): includes `error`, excludes `tool_result`.
    let kinds = [
        EventKind::ToolCall {
            call_id: "c".into(),
            tool_name: "read".into(),
            arguments: json!({}),
        },
        EventKind::ToolResult {
            call_id: "c".into(),
            ok: true,
            budget_kind: Some("inline".into()),
            reference: shadow_protocol::ToolResultRef::Inline("x".into()),
        },
        EventKind::PermissionRequest {
            permission_kind: "command".into(),
            tool: "bash".into(),
            decision: "ask".into(),
        },
        EventKind::PermissionDenied {
            permission_kind: "command".into(),
            tool: "bash".into(),
            reason: "no".into(),
        },
        EventKind::UserPrompt { text: "hi".into() },
        EventKind::Error {
            kind: "provider".into(),
            message: "boom".into(),
        },
        EventKind::SubagentStart {
            agent_name: "w".into(),
            subagent_id: "s".into(),
        },
        EventKind::SubagentStop {
            subagent_id: "s".into(),
            ok: true,
        },
        EventKind::TextDelta {
            index: 0,
            text: "t".into(),
        },
    ];
    for kind in &kinds {
        let audit = shadow_audit::is_audit_event(kind);
        // Rollout's predicate is the same single source on EventKind.
        assert_eq!(
            audit,
            kind.is_audit_event(),
            "audit predicate matches the single source for {kind:?}"
        );
    }
    // HLD §2.4: error is audited, tool_result is not.
    assert!(
        EventKind::Error {
            kind: "provider".into(),
            message: "m".into()
        }
        .is_audit_event()
    );
    assert!(
        !EventKind::ToolResult {
            call_id: "c".into(),
            ok: true,
            budget_kind: None,
            reference: shadow_protocol::ToolResultRef::Inline("x".into()),
        }
        .is_audit_event()
    );
}
