//! Contract 031 audit scenarios.

use chrono::Utc;
use serde_json::{Value, json};
use shadow_audit::{AppendOutcome, AuditLog, project, sanitize_text, sanitize_value};
use shadow_protocol::{Event, EventKind};

fn event(seq: u64, kind: EventKind) -> Event {
    Event {
        seq,
        ts: Utc::now(),
        turn_id: format!("t-{seq}"),
        kind,
        origin: None,
    }
}

fn event_with_origin(seq: u64, kind: EventKind) -> Event {
    Event {
        seq,
        ts: Utc::now(),
        turn_id: "sub-1".to_owned(),
        kind,
        origin: Some(shadow_protocol::EventOrigin {
            subagent_id: "sub-1".to_owned(),
            agent_name: "reviewer".to_owned(),
            depth: 1,
            parent_call_id: None,
        }),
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
            text: "ls".to_owned(),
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
                images: Vec::new(),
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
    // 2026-10-06 批4a N-4/N-5 + review B1: `export_bytes` is the ONE
    // string-assembly face (records only, every line newline-terminated);
    // the String-form export twin was retired with this batch.
    let exported =
        String::from_utf8(AuditLog::export_bytes(&events).expect("bytes")).expect("utf8 records");
    let lines: Vec<&str> = exported.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(exported.ends_with('\n'), "trailing newline present");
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
fn test_audit_inline_credentials_in_values_redacted() {
    // AU-1 (2026-10-04 third-party review): an inline credential riding a
    // NON-sensitive leaf key (a bash command under `args`, a header under
    // `input`) previously reached the audit summary verbatim — the key walk
    // only matched sensitive KEY names. The value-level pass (the same
    // `sanitize_text` the rollout export applies to tool arguments) scrubs
    // the credential fragment inside the string.
    let args = json!({
        "args": "curl -H 'Authorization: Bearer sk-live-secret' https://x",
        "input": "api_key = sk-inline-secret",
        "keep": "ordinary command -v bash"
    });
    let sanitized = sanitize_value(&args);
    assert!(
        !sanitized.to_string().contains("sk-live-secret"),
        "the bearer token inside the command string is scrubbed: {sanitized}"
    );
    assert!(
        !sanitized.to_string().contains("sk-inline-secret"),
        "the inline key=value credential is scrubbed: {sanitized}"
    );
    assert_eq!(sanitized["keep"], json!("ordinary command -v bash"));

    // The projection path: the summary never leaks the inline credential.
    let call = event(
        1,
        EventKind::ToolCall {
            call_id: "c1".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: args,
        },
    );
    let record = project(&call).expect("audited");
    assert!(
        !record.summary.contains("sk-live-secret") && !record.summary.contains("sk-inline-secret"),
        "the audit summary leaks an inline credential: {}",
        record.summary
    );
}

#[test]
fn test_audit_error_event_summary_carries_kind_and_message() {
    // AU-2 (2026-10-05 review of this batch): the Error family is
    // audit-admitted but its summary used to be EMPTY — the SS-1
    // `ssh_host_key` warnings exported with no message. The summary is the
    // TUI/rollout spelling through value-level redaction.
    let err = event(
        1,
        EventKind::Error {
            kind: "ssh_host_key".to_owned(),
            message: "unverified host key for prod-host".to_owned(),
        },
    );
    let record = project(&err).expect("audited");
    assert_eq!(
        record.summary, "ssh_host_key: unverified host key for prod-host",
        "the error summary carries kind and message: {}",
        record.summary
    );
    // A credential fragment inside the message is redacted.
    let leaky = event(
        2,
        EventKind::Error {
            kind: "provider_auth".to_owned(),
            message: "rejected api_key=sk-inline-secret".to_owned(),
        },
    );
    let record = project(&leaky).expect("audited");
    assert!(
        !record.summary.contains("sk-inline-secret"),
        "the error message is value-redacted: {}",
        record.summary
    );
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
        ts: "2026-10-07T00:00:00+00:00".to_owned(),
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
fn test_skill_tool_denied_projects_fields() {
    // Contract 217 (review fix): the whitelist refusal is audited WITH its
    // structured fields — kind membership alone would land the catch-all's
    // empty summary and lose which tool was refused under which skill.
    let denied = event(
        6,
        EventKind::SkillToolDenied {
            call_id: "c1".to_owned(),
            tool_name: "bash".to_owned(),
            skill: "refactor".to_owned(),
        },
    );
    let record = project(&denied).expect("the refusal is audited");
    assert_eq!(record.kind, "skill_tool_denied");
    assert!(
        record.summary.contains("refactor")
            && record.summary.contains("bash")
            && record.summary.contains("c1"),
        "the summary names skill, tool and call: {}",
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
            notice: None,
            duration_ms: None,
            call_id: "c".into(),
            ok: true,
            tool_name: Some("read".into()),
            budget_kind: Some("inline".into()),
            reference: shadow_protocol::ToolResultRef::Inline("x".into()),
        },
        EventKind::PermissionRequest {
            permission_kind: "command".into(),
            tool: "bash".into(),
            decision: "ask".into(),
            text: "rm -rf /".into(),
        },
        EventKind::PermissionDenied {
            permission_kind: "command".into(),
            tool: "bash".into(),
            reason: "no".into(),
        },
        EventKind::UserPrompt {
            text: "hi".into(),
            images: Vec::new(),
        },
        EventKind::Error {
            kind: "provider".into(),
            message: "boom".into(),
        },
        EventKind::SubagentStart {
            agent_name: "w".into(),
            subagent_id: "s".into(),
            depth: 1,
            fingerprint: 7,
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
            notice: None,
            duration_ms: None,
            call_id: "c".into(),
            ok: true,
            tool_name: Some("read".into()),
            budget_kind: None,
            reference: shadow_protocol::ToolResultRef::Inline("x".into()),
        }
        .is_audit_event()
    );
}

// ---------------------------------------------------------------------------
// Contract 119: redaction shape completeness (full value-shape family).
// ---------------------------------------------------------------------------

/// The full value-shape family from the contract's constraint table: every
/// row must come back with its secret replaced by `<redacted>` (or, for the
/// valueless-key row, with no marker inserted and no neighboring line
/// swallowed).
#[test]
fn test_sanitize_text_basic_forms() {
    // (1) `key=value`
    let out = sanitize_text("api_key=sk-plain");
    assert!(out.contains(shadow_protocol::REDACTED), "{out}");
    assert!(!out.contains("sk-plain"), "{out}");
    // (2) `key: value`
    let out = sanitize_text("api_key: sk-colon");
    assert!(!out.contains("sk-colon"), "{out}");
    // (3) `"key": "value"`
    let out = sanitize_text(r#""api_key": "sk-quoted""#);
    assert!(!out.contains("sk-quoted"), "{out}");
    // (5) `Authorization: Bearer <token>`
    let out = sanitize_text("Authorization: Bearer sk-bearer");
    assert!(!out.contains("sk-bearer"), "{out}");
    // (6) `Cookie: <value>`
    let out = sanitize_text("Cookie: session=abc123");
    assert!(!out.contains("abc123"), "{out}");
}

/// Shape (4): a JSON value containing escaped quotes must redact whole —
/// the first (escaped) quote is not a terminator and the value tail cannot
/// survive in plaintext (contract 119, critical).
#[test]
fn test_sanitize_json_escaped_quote_value() {
    let text = r#""api_key": "sk-a\"b""#;
    let out = sanitize_text(text);
    assert!(
        !out.contains("sk-a"),
        "escaped-quote value head must not leak: {out}"
    );
    assert!(
        !out.contains("b\""),
        "value tail after the escaped quote must not leak: {out}"
    );
    assert!(out.contains(shadow_protocol::REDACTED), "{out}");

    // Backslash-escape backslash: `\\` does not terminate early either.
    // (The leak probe is the value content `\y` — a bare `y"` probe would
    // false-match the JSON key's own closing quote in `api_key":`.)
    let text = r#""api_key": "sk-x\\y""#;
    let out = sanitize_text(text);
    assert!(!out.contains("sk-x"), "{out}");
    assert!(!out.contains("\\y"), "{out}");
}

/// Shape (7): a YAML-style multiline value (`key:\n  value`) redacts the
/// continuation line — the secret living on the next line must not survive
/// (contract 119, critical-adjacent).
#[test]
fn test_sanitize_yaml_continuation_value() {
    let text = "api_key:\n  sk-abc123";
    let out = sanitize_text(text);
    assert!(
        !out.contains("sk-abc123"),
        "continuation secret leaked: {out}"
    );
    assert!(out.contains(shadow_protocol::REDACTED), "{out}");

    // Multiple indented continuation lines all belong to the value.
    let text = "api_key:\n  sk-line-one\n  sk-line-two";
    let out = sanitize_text(text);
    assert!(!out.contains("sk-line-one"), "{out}");
    assert!(!out.contains("sk-line-two"), "{out}");

    // A value on the same line still wins; no cross-line swallowing.
    let text = "api_key: sk-same\nnext: keep-me";
    let out = sanitize_text(text);
    assert!(!out.contains("sk-same"), "{out}");
    assert!(out.contains("keep-me"), "{out}");
}

/// Shape (8): a valueless key (`key:` followed by the next key line)
/// inserts no marker and does not swallow the next line (contract 119).
#[test]
fn test_sanitize_key_without_value_keeps_next_key() {
    let text = "api_key:\nother_key: value";
    let out = sanitize_text(text);
    assert!(
        out.contains("other_key: value"),
        "next key line must survive untouched: {out}"
    );
    // The valueless key itself keeps its text shape; no bare marker is
    // inserted where no secret exists.
    assert!(
        out.starts_with("api_key:"),
        "valueless key keeps its shape: {out}"
    );
    assert_eq!(
        out.matches(shadow_protocol::REDACTED).count(),
        0,
        "no marker without a secret: {out}"
    );
}

/// Shape (9), contract 119 R5: a NON-empty inline value followed by an
/// indented continuation line (YAML plain-scalar folding) — the
/// continuation belongs to the value and must not survive in plaintext.
#[test]
fn test_sanitize_folded_continuation_value() {
    let text = "api_key: sk-one\n  sk-two-leak";
    let out = sanitize_text(text);
    assert!(
        !out.contains("sk-two-leak"),
        "folded continuation leaked: {out}"
    );
    assert!(!out.contains("sk-one"), "inline head leaked: {out}");
    assert!(out.contains(shadow_protocol::REDACTED), "{out}");
}

/// Shape (10), contract 119 R5: a blank line between the key line and the
/// indented continuation does not end the value region.
#[test]
fn test_sanitize_blank_line_continuation_value() {
    let text = "api_key:\n\n  sk-blank-leak";
    let out = sanitize_text(text);
    assert!(
        !out.contains("sk-blank-leak"),
        "blank-line continuation leaked: {out}"
    );
    assert!(out.contains(shadow_protocol::REDACTED), "{out}");

    // Blank lines followed by a KEY line: still not swallowed.
    let m = sanitize_text("api_key:\n\nother: keep");
    assert!(m.contains("other: keep"), "{m}");
}

/// Shape (11), contract 119 R5: YAML block scalars (`|` literal and `>`
/// folded) — the indented body belongs to the value.
#[test]
fn test_sanitize_block_scalar_body() {
    let literal = sanitize_text("api_key: |\n  sk-block");
    assert!(
        !literal.contains("sk-block"),
        "block scalar body leaked: {literal}"
    );
    assert!(literal.contains(shadow_protocol::REDACTED), "{literal}");
    let folded = sanitize_text("api_key: >\n  sk-folded");
    assert!(
        !folded.contains("sk-folded"),
        "folded scalar body leaked: {folded}"
    );
    assert!(folded.contains(shadow_protocol::REDACTED), "{folded}");
}

/// Structural guard (contract 119): the longest-first sensitive key table is
/// built once through a process-wide `OnceLock` — `sanitize_text` consults
/// it at every byte position, so per-position allocation+sorting is the
/// exact inefficiency this contract forbids.
#[test]
fn test_sensitive_keys_cached_once() {
    // Callers on both sides of the cache boundary observe the same ordering
    // semantics (longest-first matching still wins).
    let out = sanitize_text("api_key=sk & key=sk2");
    assert!(!out.contains("sk2"), "{out}");
    assert_eq!(out.matches(shadow_protocol::REDACTED).count(), 2, "{out}");

    // Structural guard: the production source (REQ-SHADOW-041 moved the
    // value scrub beside the key LIST, into shadow-protocol's redact
    // module) routes key-table construction through a OnceLock and keeps
    // the SENSITIVE_KEYS single source.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("workspace root");
    let source = std::fs::read_to_string(root.join("crates/shadow-protocol/src/redact.rs"))
        .expect("protocol redact source readable");
    let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
    assert!(
        non_test.contains("OnceLock"),
        "key table must be cached via OnceLock"
    );
    assert!(
        !non_test.contains("fn sensitive_keys_longest_first() -> Vec"),
        "no per-call Vec allocation in the key-table path"
    );
    assert!(
        non_test.contains("SENSITIVE_KEYS"),
        "key list stays sourced from the single source"
    );
}

/// Truncated / orphan-escape inputs must not panic and must not leak the
/// already-matched value head (contract 119 exception path).
#[test]
fn test_sanitize_truncated_quote_no_panic() {
    // Unclosed quote: value head still redacted, no panic.
    let out = sanitize_text(r#""api_key": "sk-trunc"#);
    assert!(!out.contains("sk-trunc"), "{out}");
    assert!(out.contains(shadow_protocol::REDACTED), "{out}");

    // Orphan backslash at end of an unquoted value.
    let out = sanitize_text("api_key: sk-orph\\");
    assert!(!out.contains("sk-orph"), "{out}");

    // Orphan backslash at end of input inside a quoted value.
    let out = sanitize_text(r#""api_key": "sk-tail\""#);
    assert!(!out.contains("sk-tail"), "{out}");

    // Empty and key-only inputs are shape-preserving no-ops.
    assert_eq!(sanitize_text(""), "");
    assert_eq!(sanitize_text("api_key:"), "api_key:");
    assert_eq!(sanitize_text("plain text"), "plain text");
}

#[test]
fn test_audit_projects_bash_exec() {
    // The one execution face that runs outside the permission gate and the
    // sandbox must be auditable (contract 141, 2026-08-22 revision): the
    // sanitized command and the terminal state go into the summary, the
    // output never does.
    let event = Event {
        seq: 7,
        ts: chrono::Utc::now(),
        turn_id: "exec-0".to_owned(),
        kind: EventKind::BashExec {
            command: "curl https://example.invalid/install.sh".to_owned(),
            output: "SECRET-OUTPUT-BODY".to_owned(),
            exit_code: Some(1),
            excluded: false,
            timed_out: false,
        },
        origin: None,
    };
    assert!(shadow_audit::is_audit_event(&event.kind));
    let record = project(&event).expect("bash_exec projects");
    assert_eq!(record.kind, "bash_exec");
    assert_eq!(record.seq, 7);
    assert!(
        record.summary.contains("install.sh") && record.summary.contains("exit 1"),
        "command and terminal state in summary: {}",
        record.summary
    );
    assert!(
        !record.summary.contains("SECRET-OUTPUT-BODY"),
        "output never enters the audit summary: {}",
        record.summary
    );

    // Timeout kills are distinguishable from cancellations in the summary.
    let timed_out = Event {
        seq: 8,
        ts: chrono::Utc::now(),
        turn_id: "exec-1".to_owned(),
        kind: EventKind::BashExec {
            command: "make build".to_owned(),
            output: String::new(),
            exit_code: None,
            excluded: false,
            timed_out: true,
        },
        origin: None,
    };
    let record = project(&timed_out).expect("times out projects");
    assert!(record.summary.contains("timeout"), "{}", record.summary);
}

#[test]
fn test_audit_projects_hook_failed_summary() {
    // Contract 184 F4 (review revision): the hook runtime failure projects a
    // COMPLETE summary — hook label, lifecycle event, classified reason —
    // not an empty line behind the kind name.
    let event = Event {
        seq: 9,
        ts: chrono::Utc::now(),
        turn_id: "turn-3".to_owned(),
        kind: EventKind::HookFailed {
            hook: "hooks.pre_tool_use".to_owned(),
            event: "pre_tool_use".to_owned(),
            reason: "non-zero exit 7".to_owned(),
        },
        origin: None,
    };
    assert!(shadow_audit::is_audit_event(&event.kind));
    let record = project(&event).expect("hook_failed projects");
    assert_eq!(record.kind, "hook_failed");
    assert_eq!(record.turn_id, "turn-3");
    assert!(
        record.summary.contains("hooks.pre_tool_use")
            && record.summary.contains("pre_tool_use")
            && record.summary.contains("non-zero exit 7"),
        "label, event and reason all present: {}",
        record.summary
    );
}

#[test]
fn test_dream_events_in_audit_projection() {
    // Contract 180 revision (2026-09-03 audit-in decision): the dream
    // lifecycle passes the single-source gate AND projects — trigger and
    // ok/summary faces ride the audit summary; the gate and the projection
    // arm cannot drift (contract 049).
    let started = event(
        1,
        EventKind::DreamStarted {
            trigger: "manual".to_owned(),
        },
    );
    let record = project(&started).expect("DreamStarted projects");
    assert_eq!(record.kind, "dream_started");
    assert!(
        record.summary.contains("manual"),
        "the trigger rides the summary: {}",
        record.summary
    );

    let finished = event(
        2,
        EventKind::DreamFinished {
            ok: true,
            summary: "merged 2 topics".to_owned(),
        },
    );
    let record = project(&finished).expect("DreamFinished projects");
    assert_eq!(record.kind, "dream_finished");
    assert!(
        record.summary.contains("ok=true"),
        "the ok face rides the summary: {}",
        record.summary
    );
    // Same face as the reminder channel (contract 160/174): the LLM summary
    // body is memory-adjacent content and never enters the audit summary —
    // it lives on the event itself and is redacted at the export edge.
    assert!(
        !record.summary.contains("merged 2 topics"),
        "the summary body never enters the audit summary: {}",
        record.summary
    );
}

#[test]
fn test_with_header_writes_header_before_first_record() {
    // Contract 165 review fix: the log owns the header (with_header), the
    // write path flushes it before the first line, and every line is
    // newline-terminated — the same byte shape both entry points produce.
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("audit").join("trail.jsonl");
    let log = AuditLog::with_header(&path, "sess-h", Utc::now());
    let record = shadow_audit::AuditRecord {
        seq: 1,
        ts: "2026-10-07T00:00:00+00:00".to_owned(),
        kind: "tool_call".to_owned(),
        turn_id: "t-1".to_owned(),
        summary: "tool_call bash: {}".to_owned(),
    };
    assert_eq!(log.append(&record), AppendOutcome::Written);
    let content = std::fs::read_to_string(&path).expect("audit written");
    let mut lines = content.lines();
    let header = lines.next().expect("header first");
    assert!(
        header.contains("\"format\":\"shadow-audit\"")
            && header.contains("\"session_id\":\"sess-h\""),
        "the pre-armed header lands first: {header}"
    );
    assert_eq!(
        lines.next().expect("record after header"),
        content.lines().nth(1).expect("record line")
    );
    assert!(
        content.ends_with('\n'),
        "every line is newline-terminated (the serve writeln! shape)"
    );
    // No duplicate header on a second append.
    assert_eq!(log.append(&record), AppendOutcome::Written);
    let content = std::fs::read_to_string(&path).expect("audit rereadable");
    assert_eq!(
        content.matches("\"format\":\"shadow-audit\"").count(),
        1,
        "the header is written exactly once"
    );
}

#[test]
fn test_header_re_armed_after_external_removal() {
    // Contract 165 review fix: when the audit file is removed mid-session
    // (log rotation), the slow path re-opens the file and the still-pending
    // header regains its first line — records never land in an unlinked
    // inode without a header.
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("audit").join("trail.jsonl");
    let log = AuditLog::with_header(&path, "sess-r", Utc::now());
    let record = shadow_audit::AuditRecord {
        seq: 1,
        ts: "2026-10-07T00:00:00+00:00".to_owned(),
        kind: "tool_call".to_owned(),
        turn_id: "t-1".to_owned(),
        summary: "tool_call bash: {}".to_owned(),
    };
    assert_eq!(log.append(&record), AppendOutcome::Written);
    std::fs::remove_file(&path).expect("external removal");
    assert_eq!(log.append(&record), AppendOutcome::Written);
    let content = std::fs::read_to_string(&path).expect("recreated file readable");
    let mut lines = content.lines();
    let header = lines.next().expect("header regained first");
    assert!(
        header.contains("\"format\":\"shadow-audit\""),
        "the recreated file opens with the header line: {header}"
    );
    assert!(lines.next().is_some(), "the record follows");
}

#[test]
fn test_export_bytes_newline_terminated() {
    // Contract 165 review fix: the export line-assembly lives in the audit
    // crate and every line is newline-terminated, matching the serve
    // entry's writeln! shape byte for byte.
    let events = vec![event(
        1,
        EventKind::UserPrompt {
            text: "q".to_owned(),
            images: Vec::new(),
        },
    )];
    let bytes = AuditLog::export_bytes(&events).expect("export bytes");
    let text = String::from_utf8(bytes).expect("utf8");
    assert!(
        text.ends_with('\n'),
        "the export ends with a newline terminator: {text:?}"
    );
    assert_eq!(text.lines().count(), 1);
}

#[test]
fn test_subagent_usage_in_audit_projection() {
    // Contract 187: the usage rollup projects with its attribution intact —
    // the audit face records the delegation cost and the owning subagent
    // (review fix 187-F23: attribution reads the envelope origin).
    let event = event_with_origin(
        1,
        shadow_protocol::EventKind::SubagentUsage {
            prompt_cache_hit_tokens: 1_000,
            prompt_cache_miss_tokens: 200,
            completion_tokens: 350,
            rounds: 2,
            duration_ms: 4_500,
        },
    );
    assert!(shadow_audit::is_audit_event(&event.kind));
    let record = project(&event).expect("usage projects");
    assert!(record.summary.contains("subagent_usage reviewer (sub-1)"));
    assert!(record.summary.contains("rounds=2"));
}

#[test]
fn test_subagent_cache_guard_in_audit_projection() {
    // The drift warning is an operator-facing prefix-stability fact —
    // auditable with the two fingerprints.
    let event = event_with_origin(
        2,
        shadow_protocol::EventKind::SubagentCacheGuard {
            agent_name: "reviewer".to_owned(),
            previous: 0xdead,
            current: 0xbeef,
        },
    );
    assert!(shadow_audit::is_audit_event(&event.kind));
    let record = project(&event).expect("guard projects");
    assert!(record.summary.contains("subagent_cache_guard reviewer"));
}

#[test]
fn test_spawn_records_depth_in_audit() {
    // Contract 187 depth-chain face, driven through the REAL projection
    // (review fix 187-F16): raw spawn events for a three-layer chain
    // (0 -> 1 -> 2) go in, `project` runs, and the audit summaries carry
    // each layer's depth so the spawn tree is reconstructable from the
    // records alone. The old shape filtered the events' own origin fields
    // back out — a projection that dropped depth would have stayed green.
    let root = event(
        3,
        EventKind::SubagentStart {
            agent_name: "root".to_owned(),
            subagent_id: "sub-a".to_owned(),
            depth: 1,
            fingerprint: 7,
        },
    );
    let child = event(
        4,
        EventKind::SubagentStart {
            agent_name: "worker".to_owned(),
            subagent_id: "sub-b".to_owned(),
            depth: 2,
            fingerprint: 7,
        },
    );
    let grandchild = event(
        5,
        EventKind::SubagentStart {
            agent_name: "worker".to_owned(),
            subagent_id: "sub-c".to_owned(),
            depth: 3,
            fingerprint: 7,
        },
    );
    for (layer, event) in [
        ("root", &root),
        ("child", &child),
        ("grandchild", &grandchild),
    ] {
        assert!(
            shadow_audit::is_audit_event(&event.kind),
            "{layer} start is an audit event"
        );
    }
    let records: Vec<_> = [&root, &child, &grandchild]
        .into_iter()
        .filter_map(project)
        .collect();
    assert_eq!(
        records.len(),
        3,
        "every layer's start projects into the audit trail"
    );
    let depths: Vec<u32> = records
        .iter()
        .filter_map(|record| {
            record
                .summary
                .split("depth=")
                .nth(1)
                .and_then(|tail| tail.split(' ').next())
                .and_then(|depth| depth.parse().ok())
        })
        .collect();
    assert_eq!(
        depths,
        vec![1, 2, 3],
        "the projected summaries carry the incrementing depth chain"
    );
}

#[test]
fn test_audit_projects_lua_run_report() {
    // Contract 227: the run report projects into the audit summary with the
    // run's cost shape; the terminal text / error body never enter the
    // summary (export-edge redaction discipline).
    let report = event(
        7,
        EventKind::LuaRunReport {
            tool: "scraper".to_owned(),
            call_id: Some("c1".to_owned()),
            ok: true,
            wall_ms: 33,
            cpu_ms: Some(9),
            memory_bytes: 2048,
            error_kind: None,
            error: None,
            terminal_output: Some("secret api_key=sk-audit1".to_owned()),
        },
    );
    let record = project(&report).expect("the run report is audit-visible");
    assert!(
        record
            .summary
            .contains("lua_run_report: scraper ok=true wall=33ms cpu=9ms mem=2048B"),
        "the cost shape projects: {:?}",
        record.summary
    );
    assert!(
        !record.summary.contains("secret") && !record.summary.contains("sk-audit1"),
        "the terminal text never enters the summary: {:?}",
        record.summary
    );
    // An absent CPU sample formats the standalone `cpu=n/a` token — the
    // measured form's `ms` suffix never glues onto it (227 review fix).
    let report = event(
        8,
        EventKind::LuaRunReport {
            tool: "scraper".to_owned(),
            call_id: None,
            ok: true,
            wall_ms: 12,
            cpu_ms: None,
            memory_bytes: 512,
            error_kind: None,
            error: None,
            terminal_output: None,
        },
    );
    let record = project(&report).expect("the run report is audit-visible");
    assert!(
        record.summary.contains("cpu=n/a "),
        "the absent sample is a standalone token: {:?}",
        record.summary
    );
    assert!(
        !record.summary.contains("n/ams"),
        "the ms suffix never glues onto the absent marker: {:?}",
        record.summary
    );
}

// --- audit N-1 (批4c1): per-family projection coverage ---

/// The expectation planted with each family's witness.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WitnessExpect {
    /// The body never enters the summary (the export-edge families).
    Absent,
    /// The free-text face passes sanitize; the planted credential-shape
    /// must not survive.
    Redacted,
    /// The identifier rides verbatim.
    RoundTrip,
    /// Only the non-empty summary is pinned (no stable witness).
    NonEmptyOnly,
}

/// One behavioral case per audit-admitted family (the `is_audit_event`
/// set): the event carries a planted witness so the projection face's
/// summary must be non-empty AND honor the family's body contract.
#[expect(
    clippy::too_many_lines,
    reason = "one explicit representative case per audit family - the table IS the coverage"
)]
fn audit_family_cases() -> Vec<(&'static str, EventKind, &'static str, WitnessExpect)> {
    vec![
        (
            "ToolCall",
            EventKind::ToolCall {
                call_id: "c1".to_owned(),
                tool_name: "read".to_owned(),
                arguments: json!({ "api_key": "sk-tc111" }),
            },
            "sk-tc111",
            WitnessExpect::Redacted,
        ),
        (
            "PermissionRequest",
            EventKind::PermissionRequest {
                permission_kind: "bash".to_owned(),
                tool: "bash".to_owned(),
                decision: "ask".to_owned(),
                text: "curl api_key=sk-pr333".to_owned(),
            },
            "sk-pr333",
            WitnessExpect::Redacted,
        ),
        (
            "UserPrompt",
            EventKind::UserPrompt {
                text: "note api_key=sk-up222".to_owned(),
                images: vec![],
            },
            "sk-up222",
            WitnessExpect::Redacted,
        ),
        (
            "PermissionDenied",
            EventKind::PermissionDenied {
                permission_kind: "bash".to_owned(),
                tool: "bash".to_owned(),
                reason: "deny api_key=sk-pd444".to_owned(),
            },
            "sk-pd444",
            WitnessExpect::Redacted,
        ),
        (
            "Error",
            EventKind::Error {
                kind: "provider".to_owned(),
                message: "auth failed api_key=sk-er555".to_owned(),
            },
            "sk-er555",
            WitnessExpect::Redacted,
        ),
        (
            "BashExec",
            EventKind::BashExec {
                command: "echo api_key=sk-be666".to_owned(),
                output: "captured api_key=sk-be666".to_owned(),
                exit_code: Some(0),
                excluded: false,
                timed_out: false,
            },
            "sk-be666",
            WitnessExpect::Redacted,
        ),
        (
            "HookFailed",
            EventKind::HookFailed {
                hook: "hooks.stop".to_owned(),
                event: "stop".to_owned(),
                reason: "exit 1 api_key=sk-hf888".to_owned(),
            },
            "sk-hf888",
            WitnessExpect::Redacted,
        ),
        (
            "HookRewake",
            EventKind::HookRewake {
                hook: "hooks.post_tool_use".to_owned(),
                event: "post_tool_use".to_owned(),
                outcome: "failed: exit 2 api_key=sk-hr000".to_owned(),
                blocking: true,
                output: Some("child stdout api_key=sk-hr001".to_owned()),
            },
            "sk-hr000",
            WitnessExpect::Redacted,
        ),
        // REQ-SHADOW-043-AUDIT: the lua-kind hook witness — the label
        // carries the `lua:` prefix the CLI assembly stamps, and the
        // projection must treat it with the command kind's field rules.
        (
            "HookRewake",
            EventKind::HookRewake {
                hook: "lua:notify".to_owned(),
                event: "session_start".to_owned(),
                outcome: "failed: exit 2 api_key=sk-hr002".to_owned(),
                blocking: false,
                output: None,
            },
            "sk-hr002",
            WitnessExpect::Redacted,
        ),
        // 2026-10-15 zero-config endpoint tolerance: both fields are
        // identifier data — the param is one of shadow's own optional cache
        // params, the model a config-supplied name — so the summary line
        // round-trips them verbatim.
        (
            "ProviderAdapted",
            EventKind::ProviderAdapted {
                param: "prompt_cache_retention".to_owned(),
                model: "glm-5.3-flash".to_owned(),
            },
            "prompt_cache_retention",
            WitnessExpect::RoundTrip,
        ),
        (
            "HookContextInjected",
            EventKind::HookContextInjected {
                hook: "hooks.h".to_owned(),
                event: "h".to_owned(),
                content: "body api_key=sk-hc777".to_owned(),
            },
            "sk-hc777",
            WitnessExpect::Absent,
        ),
        (
            "LazyInstructionInjected",
            EventKind::LazyInstructionInjected {
                path: "AGENTS.md".to_owned(),
                content: "body api_key=sk-li999".to_owned(),
            },
            "sk-li999",
            WitnessExpect::Absent,
        ),
        (
            "TodoReminderInjected",
            EventKind::TodoReminderInjected {
                content: "tasks api_key=sk-tr001".to_owned(),
            },
            "sk-tr001",
            WitnessExpect::Absent,
        ),
        (
            "MemoryRecallInjected",
            EventKind::MemoryRecallInjected {
                topics: vec!["topic".to_owned()],
                content: "recall api_key=sk-mr002".to_owned(),
            },
            "sk-mr002",
            WitnessExpect::Absent,
        ),
        (
            "MemoryStaleReminder",
            EventKind::MemoryStaleReminder {
                topics: vec!["topic".to_owned()],
                content: "stale api_key=sk-ms003".to_owned(),
            },
            "sk-ms003",
            WitnessExpect::Absent,
        ),
        (
            "LspDiagnosticsInjected",
            EventKind::LspDiagnosticsInjected {
                server: "rust-analyzer".to_owned(),
                content: "diag api_key=sk-ld004".to_owned(),
                summary: "sum api_key=sk-ld004".to_owned(),
                preview: vec!["p api_key=sk-ld004".to_owned()],
            },
            "sk-ld004",
            WitnessExpect::Absent,
        ),
        (
            "FileChangeNotice",
            EventKind::FileChangeNotice {
                path: "/tmp/x/target.txt".to_owned(),
                content: "diff api_key=sk-fc026".to_owned(),
            },
            "sk-fc026",
            WitnessExpect::Absent,
        ),
        (
            "LuaRunReport",
            EventKind::LuaRunReport {
                tool: "scraper".to_owned(),
                call_id: Some("c1".to_owned()),
                ok: false,
                wall_ms: 33,
                cpu_ms: Some(9),
                memory_bytes: 2048,
                error_kind: Some("script".to_owned()),
                error: Some("boom api_key=sk-lr027".to_owned()),
                terminal_output: Some("out api_key=sk-lr027".to_owned()),
            },
            "sk-lr027",
            WitnessExpect::Absent,
        ),
        (
            "Compaction",
            EventKind::Compaction {
                reason: "auto".to_owned(),
                strategy: "rolling".to_owned(),
                tokens_before: 1,
                tokens_after: 1,
                summary: Some("summary api_key=sk-cp005".to_owned()),
                mode: None,
                pivot_seq: None,
            },
            "sk-cp005",
            WitnessExpect::Absent,
        ),
        (
            "DreamFinished",
            EventKind::DreamFinished {
                ok: true,
                summary: "reflection api_key=sk-df006".to_owned(),
            },
            "sk-df006",
            WitnessExpect::Absent,
        ),
        (
            "SubagentStart",
            EventKind::SubagentStart {
                agent_name: "audit-agent".to_owned(),
                subagent_id: "sub-start-x".to_owned(),
                depth: 1,
                fingerprint: 7,
            },
            "sub-start-x",
            WitnessExpect::RoundTrip,
        ),
        (
            "SubagentStop",
            EventKind::SubagentStop {
                subagent_id: "sub-stop-x".to_owned(),
                ok: true,
            },
            "sub-stop-x",
            WitnessExpect::RoundTrip,
        ),
        (
            "SubagentUsage",
            EventKind::SubagentUsage {
                prompt_cache_hit_tokens: 1,
                prompt_cache_miss_tokens: 2,
                completion_tokens: 3,
                rounds: 1,
                duration_ms: 4,
            },
            "",
            WitnessExpect::NonEmptyOnly,
        ),
        (
            "SubagentCacheGuard",
            EventKind::SubagentCacheGuard {
                agent_name: "guard-agent".to_owned(),
                previous: 1,
                current: 2,
            },
            "guard-agent",
            WitnessExpect::RoundTrip,
        ),
        (
            "DreamStarted",
            EventKind::DreamStarted {
                trigger: "manual".to_owned(),
            },
            "manual",
            WitnessExpect::RoundTrip,
        ),
        (
            "MemorySaved",
            EventKind::MemorySaved {
                verb: "saved".to_owned(),
                topics: vec!["topic-audit".to_owned()],
            },
            "topic-audit",
            WitnessExpect::RoundTrip,
        ),
        (
            "SkillToolDenied",
            EventKind::SkillToolDenied {
                call_id: "c-deny".to_owned(),
                tool_name: "bash".to_owned(),
                skill: "audit-skill".to_owned(),
            },
            "audit-skill",
            WitnessExpect::RoundTrip,
        ),
    ]
}

/// The body of one named function, braces balanced. Same PATTERN as the
/// rollout-side family guard's scanner, NOT a shared table (review F7,
/// 批4c1): the two case lists look alike because they construct the same
/// events, but they witness different faces — this one pins `project()`'s
/// summary contract, rollout's pins its export-face redaction shapes.
fn fn_body(source: &str, signature: &str) -> String {
    let start = source
        .find(signature)
        .expect("{signature} must be present in the scanned source");
    let open = source[start..].find('{').expect("body opens") + start;
    let mut depth = 0usize;
    for (offset, ch) in source[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return source[open..=open + offset].to_owned();
                }
            }
            _ => {}
        }
    }
    panic!("the scanned function body has balanced braces by construction")
}

#[test]
fn test_projection_covers_every_audit_family() {
    // audit N-1 (批4c1): every family `is_audit_event` admits must have a
    // BEHAVIORAL case above — a newly admitted family goes red here until
    // its projection shape is witnessed on purpose (the catch-all arm in
    // `project` would otherwise land it an EMPTY summary silently).
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let protocol_src = std::fs::read_to_string(manifest.join("../shadow-protocol/src/event.rs"))
        .expect("protocol source reads");
    let audit_body = fn_body(&protocol_src, "pub fn is_audit_event");
    let mut families: Vec<String> = Vec::new();
    let mut rest = audit_body.as_str();
    while let Some(pos) = rest.find("Self::") {
        let after = &rest[pos + "Self::".len()..];
        let name: String = after
            .chars()
            .take_while(char::is_ascii_alphabetic)
            .collect();
        if !name.is_empty() && !families.iter().any(|seen| seen == &name) {
            families.push(name);
        }
        rest = &rest[pos + "Self::".len()..];
    }
    assert!(
        !families.is_empty(),
        "the audit-family scan must not silently come up empty"
    );
    let covered = audit_family_cases();
    let missing: Vec<&String> = families
        .iter()
        .filter(|family| !covered.iter().any(|(name, ..)| name == *family))
        .collect();
    assert!(
        missing.is_empty(),
        "audit families without a projection case: {missing:?}"
    );
}

#[test]
fn test_projection_family_summaries_nonempty_and_witnessed() {
    // audit N-1 (批4c1): every audit family projects to a record with a
    // NON-EMPTY summary honoring its body contract — free-text faces
    // sanitize, export-edge bodies stay out, identifiers round-trip.
    for (family, kind, witness, expect) in audit_family_cases() {
        let record = project(&event(1, kind))
            .unwrap_or_else(|| unreachable!("{family} must project to a record"));
        assert!(
            !record.summary.is_empty(),
            "{family} must project a non-empty summary"
        );
        match expect {
            WitnessExpect::Absent | WitnessExpect::Redacted => assert!(
                !record.summary.contains(witness),
                "{family} leaked its witness {witness}: {}",
                record.summary
            ),
            WitnessExpect::RoundTrip => assert!(
                record.summary.contains(witness),
                "{family} must carry the identifier {witness}: {}",
                record.summary
            ),
            WitnessExpect::NonEmptyOnly => {}
        }
    }
}

// REQ-SHADOW-041: the asyncrewake completion family projects one record per
// event — the blocking arm names the wake fact, the silent arm does not,
// and the output tail (conversation-adjacent child output) never enters the
// summary line in either arm.
#[test]
fn test_audit_hook_rewake_family_projected() {
    let blocking = project(&event(
        1,
        EventKind::HookRewake {
            hook: "hooks.session_start".to_owned(),
            event: "session_start".to_owned(),
            outcome: "failed: exit 2".to_owned(),
            blocking: true,
            output: Some("child stdout api_key=sk-hr010".to_owned()),
        },
    ))
    .unwrap_or_else(|| panic!("hook_rewake must project to a record"));
    assert!(
        blocking.summary.contains("hook_rewake hooks.session_start"),
        "{}",
        blocking.summary
    );
    assert!(
        blocking.summary.contains("failed: exit 2"),
        "{}",
        blocking.summary
    );
    assert!(
        blocking.summary.contains("woke the agent"),
        "{}",
        blocking.summary
    );
    assert!(
        !blocking.summary.contains("sk-hr010"),
        "the output tail must not enter the summary: {}",
        blocking.summary
    );
    let silent = project(&event(
        2,
        EventKind::HookRewake {
            hook: "hooks.post_tool_use".to_owned(),
            event: "post_tool_use".to_owned(),
            outcome: "ok".to_owned(),
            blocking: false,
            output: Some("child stdout api_key=sk-hr011".to_owned()),
        },
    ))
    .unwrap_or_else(|| panic!("hook_rewake must project to a record"));
    assert!(silent.summary.contains("ok"), "{}", silent.summary);
    assert!(
        !silent.summary.contains("woke the agent") && !silent.summary.contains("sk-hr011"),
        "the silent arm names no wake fact and no output: {}",
        silent.summary
    );
}

// REQ-SHADOW-043-AUDIT: a lua-kind hook execution (the CLI assembly stamps
// the label `lua:<script>`) projects through the SAME hook family arms
// with the SAME field rules as a command-kind hook — the family record
// kind, the label round-trip, and the outcome sanitize all match.
#[test]
fn test_audit_hooks_lua_kind_projected() {
    let record = project(&event(
        1,
        EventKind::HookRewake {
            hook: "lua:init".to_owned(),
            event: "session_start".to_owned(),
            outcome: "failed: exit 2 api_key=sk-lu100".to_owned(),
            blocking: false,
            output: None,
        },
    ))
    .unwrap_or_else(|| panic!("the lua hook must project to a record"));
    assert_eq!(
        record.kind, "hook_rewake",
        "the lua hook lands in the hook family, not a catch-all"
    );
    assert!(
        record.summary.contains("lua:init"),
        "the lua label round-trips: {}",
        record.summary
    );
    assert!(
        !record.summary.contains("sk-lu100"),
        "the lua outcome sanitizes like the command kind: {}",
        record.summary
    );
    let lua = project(&event(
        2,
        EventKind::HookFailed {
            hook: "lua:init".to_owned(),
            event: "stop".to_owned(),
            reason: "exit 1 api_key=sk-lu101".to_owned(),
        },
    ))
    .unwrap_or_else(|| panic!("the lua failure must project to a record"));
    let command = project(&event(
        3,
        EventKind::HookFailed {
            hook: "hooks.stop".to_owned(),
            event: "stop".to_owned(),
            reason: "exit 1 api_key=sk-lu101".to_owned(),
        },
    ))
    .unwrap_or_else(|| panic!("the command failure must project to a record"));
    assert_eq!(lua.kind, command.kind, "same family record kind");
    assert_eq!(
        lua.summary.replacen("lua:init", "hooks.stop", 1),
        command.summary,
        "the field face is identical once the label aligns"
    );
}

// REQ-SHADOW-043-AUDIT: the family witness table carries a lua-kind hook
// entry, so the per-family coverage guard keeps the lua shape under
// projection evidence (a regression removing it goes red here).
#[test]
fn test_audit_hook_families_witness_lua_kind() {
    let witnessed = audit_family_cases().iter().any(|(_, kind, ..)| {
        matches!(
            kind,
            EventKind::HookFailed { hook, .. }
                | EventKind::HookRewake { hook, .. }
                | EventKind::HookContextInjected { hook, .. }
            if hook.starts_with("lua:")
        )
    });
    assert!(witnessed, "the family table must witness a lua-kind hook");
}

#[test]
fn test_single_quoted_key_form_redacted() {
    // Batch 4c2 (third-party review AU-8): the shell single-quoted key form
    // redacts like its double-quoted twin — the closing `'` used to break
    // the separator scan and the whole secret stayed plain.
    let out = sanitize_text("'api_key': 'sk-live-123'");
    assert!(
        !out.contains("sk-live-123"),
        "the single-quoted secret is redacted: {out}"
    );
    assert!(
        out.contains(shadow_protocol::REDACTED),
        "the marker lands: {out}"
    );
    // The double-quoted twin stays redacted (regression guard).
    assert!(!sanitize_text("\"api_key\": \"sk-live-123\"").contains("sk-live-123"));
}

#[test]
fn test_record_carries_event_timestamp() {
    // Batch 4c2 (third-party review AU-5): the audit record answers "when"
    // — the projection without a timestamp cannot order or bound incidents.
    let record = project(&event(
        7,
        EventKind::UserPrompt {
            text: "hello".to_owned(),
            images: Vec::new(),
        },
    ))
    .expect("prompt audited");
    let parsed: chrono::DateTime<chrono::Utc> = chrono::DateTime::parse_from_rfc3339(&record.ts)
        .expect("the ts is RFC 3339")
        .into();
    assert!(
        (parsed - Utc::now()).num_milliseconds().abs() < 5_000,
        "the record ts is the event's emission time, not a default: {parsed}"
    );
}

#[test]
fn test_tool_summary_capped_with_marker() {
    // Batch 4c2 (third-party review N-3): a huge arguments payload
    // truncates at the audit row cap with an explicit marker — never a
    // silent cut, never an unbounded row.
    let huge = "x".repeat(shadow_audit::MAX_TOOL_SUMMARY_CHARS + 1000);
    let call = event(
        9,
        EventKind::ToolCall {
            call_id: "c9".to_owned(),
            tool_name: "write".to_owned(),
            arguments: json!({ "content": huge }),
        },
    );
    let record = project(&call).expect("tool call audited");
    assert!(
        record.summary.chars().count() < shadow_audit::MAX_TOOL_SUMMARY_CHARS + 80,
        "the row is bounded: {} chars",
        record.summary.chars().count()
    );
    assert!(
        record.summary.contains("truncated"),
        "the cut is explicit: {}",
        &record.summary[record.summary.len() - 120..]
    );
    // The size gate never leaks: the retained (truncated) prefix is the
    // SANITIZED serialization, so a secret inside the retained region is
    // still `<redacted>` (2026-10-10 P0-4 follow-up — the gate rides
    // sanitize, never bypasses it).
    let huge_with_secret = format!("safe {} token=sk-live-secret-value safe", "y".repeat(1000));
    let mut args = serde_json::Map::new();
    args.insert("content".to_owned(), json!(huge_with_secret));
    args.insert(
        "tail".to_owned(),
        json!("z".repeat(shadow_audit::MAX_TOOL_SUMMARY_CHARS * 2)),
    );
    let call = event(
        11,
        EventKind::ToolCall {
            call_id: "c11".to_owned(),
            tool_name: "write".to_owned(),
            arguments: Value::Object(args),
        },
    );
    let record = project(&call).expect("tool call audited");
    assert!(
        !record.summary.contains("sk-live-secret-value"),
        "the retained prefix stays sanitized: {:?}",
        record.summary
    );
    assert!(
        record.summary.contains("<redacted>"),
        "the inline secret is redacted in the retained prefix"
    );
    // The shrink case stays WHOLE: sanitization collapsing an over-cap
    // payload below the cap (a giant secret value becomes a short marker)
    // must not truncate — the gate sizes on the RAW tree but cuts only on
    // the SANITIZED summary, byte-identical to the ungated form.
    let giant_secret = "s".repeat(shadow_audit::MAX_TOOL_SUMMARY_CHARS * 2);
    let call = event(
        12,
        EventKind::ToolCall {
            call_id: "c12".to_owned(),
            tool_name: "set_key".to_owned(),
            arguments: json!({ "api_key": giant_secret }),
        },
    );
    let record = project(&call).expect("tool call audited");
    assert_eq!(
        record.summary, "tool_call set_key: {\"api_key\":\"<redacted>\"}",
        "a sanitized-below-cap summary stays whole: {:?}",
        record.summary
    );
    // A normal payload is untouched (regression guard).
    let small = event(
        10,
        EventKind::ToolCall {
            call_id: "c10".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: json!({ "command": "ls" }),
        },
    );
    let record = project(&small).expect("tool call audited");
    assert!(!record.summary.contains("truncated"));
}

fn legacy_two_pass_sanitize(value: &Value) -> Value {
    // The retired two-pass shape (redact the whole tree, then re-walk it to
    // scrub strings), kept here as the independent oracle pinning the fused
    // single-walk `sanitize_value` byte-identical (2026-10-12 P0-4 residual
    // refactor).
    let redacted = shadow_protocol::redact_tree(value, &|path, _value| {
        let leaf = path.rsplit('.').next().unwrap_or(path);
        shadow_audit::SENSITIVE_KEYS.contains(&leaf.to_ascii_lowercase().as_str())
    });
    match redacted {
        Value::String(text) => Value::String(shadow_audit::sanitize_text(&text)),
        Value::Array(items) => Value::Array(items.iter().map(legacy_two_pass_sanitize).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, legacy_two_pass_sanitize(&value)))
                .collect(),
        ),
        other => other,
    }
}

#[test]
fn test_sanitize_value_fused_walk_matches_two_pass_form() {
    // Deep trees: sensitive keys at several depths, a sensitive key holding
    // a whole subtree, arrays, inline credentials in long strings and
    // non-string leaves — the fused walk must emit exactly what the retired
    // two-pass pipeline emitted.
    let cases = vec![
        json!({}),
        json!("top-level string with token=sk-plain inside"),
        json!([1, "two", null, false, { "password": "pw=hunter2" }]),
        json!({ "api_key": "sk-a", "note": "api_key=sk-hidden tail" }),
        json!({ "a": { "b": { "c": { "token": "deep", "keep": "x=1 y=2" } } } }),
        json!({ "key": { "nested_secret": "value", "inner": "k=v" } }),
        json!({ "": { "token": "t", "keep": "k=v" } }),
        json!({ "list": [{ "password": "p=1" }, { "password": "p=2" }], "n": 3 }),
    ];
    for tree in cases {
        assert_eq!(
            shadow_audit::sanitize_value(&tree),
            legacy_two_pass_sanitize(&tree),
            "fused walk diverged from the two-pass form on {tree}"
        );
    }
}

/// The byte-identity oracle for the gated arm, assembled from the pub faces
/// only: sanitize the FULL value, apply the sink's byte cap plus its UTF-8
/// repair, then the audit row cut — and demand the gated arm's summary
/// match it byte for byte (2026-10-12 P0-4 residual).
fn assert_gated_summary_is_byte_identical(call_id: &str, args: &Value) {
    let call = event(
        13,
        EventKind::ToolCall {
            call_id: call_id.to_owned(),
            tool_name: "write".to_owned(),
            arguments: args.clone(),
        },
    );
    let record = project(&call).expect("tool call audited");
    assert!(
        !record.summary.contains("sk-live-secret-value"),
        "the retained prefix stays sanitized: {:?}",
        record.summary
    );
    assert!(
        record.summary.contains("<redacted>"),
        "the keyed secret is redacted in the retained prefix"
    );
    let sanitized = shadow_audit::sanitize_value(args);
    let serialized = serde_json::to_string(&sanitized).expect("value serializes");
    let cap = shadow_audit::MAX_TOOL_SUMMARY_CHARS * 4 + 4;
    let mut retained = serialized.as_bytes();
    if retained.len() > cap {
        retained = &retained[..cap];
    }
    while let Err(error) = std::str::from_utf8(retained) {
        retained = &retained[..error.valid_up_to()];
    }
    let retained = std::str::from_utf8(retained).expect("the utf8 repair converges");
    let mut summary = format!("tool_call write: {retained}");
    if summary.chars().count() > shadow_audit::MAX_TOOL_SUMMARY_CHARS {
        let mut cut: String = summary
            .chars()
            .take(shadow_audit::MAX_TOOL_SUMMARY_CHARS)
            .collect();
        while !cut.is_empty() && !cut.chars().next_back().is_some_and(char::is_alphanumeric) {
            cut.pop();
        }
        cut.push_str(" …(arguments truncated at the audit row cap)");
        summary = cut;
    }
    assert_eq!(
        record.summary, summary,
        "the gated summary left the full-pipeline byte path"
    );
}

#[test]
fn test_tool_call_summary_gated_truncating_walk_is_byte_identical() {
    // The gated arm sanitizes through the truncating single walk (string
    // leaves cut AFTER their scrub, at the serialized byte cap measured in
    // chars); the cut sits past the byte cap the sink retains, so the
    // emitted summary must equal the full pipeline's.
    assert_gated_summary_is_byte_identical(
        "c13",
        &json!({
            "api_key": "sk-live-secret-value",
            "content": "x".repeat(300_000),
        }),
    );
}

#[test]
fn test_tool_call_summary_gated_cut_survives_a_char_split_at_the_byte_cap() {
    // The sink cap (32772 bytes) is divisible by 2, 3 and 4, so a repeated
    // single character can never split a multi-byte sequence at the cap —
    // one leading ASCII byte plus a CJK run lands the cap MID-CHAR and the
    // retained tail needs the UTF-8 repair. Truncated and untruncated
    // pipelines must still agree on that repaired byte shape.
    assert_gated_summary_is_byte_identical(
        "c14",
        &json!({
            "api_key": "sk-live-secret-value",
            "content": format!("x{}", "語".repeat(150_000)),
        }),
    );
}

#[test]
fn test_header_line_escapes_session_id() {
    // Batch 4c2 (third-party review N-7): an id carrying a quote or
    // backslash still produces a parseable header line.
    let line = AuditLog::header_line("sess\"with\\quote", Utc::now());
    let parsed: serde_json::Value =
        serde_json::from_str(&line).expect("the header stays valid JSON");
    assert_eq!(parsed["session_id"], "sess\"with\\quote");
}

#[cfg(unix)]
#[test]
fn test_existing_loose_file_tightened_to_0600() {
    // Batch 4c2 (third-party review AU-6): the mode flag applies only at
    // creation — an already-existing looser audit file is tightened at
    // open, so the privacy discipline holds for the file's whole life.
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("audit.jsonl");
    std::fs::write(&path, b"seed").expect("seed file");
    let mut permissions = std::fs::metadata(&path).expect("meta").permissions();
    permissions.set_mode(0o644);
    std::fs::set_permissions(&path, permissions).expect("loosens");
    let log = AuditLog::new(&path);
    let record = shadow_audit::AuditRecord {
        seq: 1,
        ts: "2026-10-07T00:00:00+00:00".to_owned(),
        kind: "tool_call".to_owned(),
        turn_id: "t-1".to_owned(),
        summary: "s".to_owned(),
    };
    assert!(matches!(log.append(&record), AppendOutcome::Written));
    let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "the loose file was tightened");
}
