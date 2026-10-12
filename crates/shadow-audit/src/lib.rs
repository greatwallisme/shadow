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

#[cfg(unix)]
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};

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
    /// RFC 3339 timestamp of the source event (batch 4c2, third-party
    /// review AU-5): without it the audit artifact cannot answer "when" —
    /// the projection's whole point. Additive and `#[serde(default)]`, so
    /// pre-AU-5 audit files (format version 1) still deserialize.
    #[serde(default)]
    pub ts: String,
    /// Event type discriminator (`tool_call`, `user_prompt`, ...).
    pub kind: String,
    /// Turn that produced the event.
    pub turn_id: String,
    /// Sanitized payload summary.
    pub summary: String,
}

/// Sanitizes a JSON value tree: sensitive keys become `<redacted>`, and
/// credential-shaped fragments INSIDE the string values (`api_key=…`,
/// `"api_key": "…"`, `token: …`) are scrubbed too.
///
/// The recursive key-matching walk is owned by `shadow-protocol` (contract
/// 041): every redaction surface (audit, config display guard, session export)
/// delegates here, so the traversal structure cannot drift between copies.
/// AU-1 (2026-10-04 third-party review): key-name redaction alone leaked
/// inline credentials riding under a NON-sensitive leaf key (e.g. a bash
/// command string under `args`) into the audit summary — the value-level
/// pass is the same `sanitize_text` single source the rollout export face
/// applies to tool arguments, so both faces redact identically.
///
/// 2026-10-12 P0-4 residual: the whole sanitize is ONE protocol walk — the
/// text scrub rides `redact_tree_mapped` instead of re-walking the redacted
/// tree, so a large payload is duplicated exactly once instead of once per
/// nesting level. Output is byte-identical to the retired two-pass form
/// (both redaction and the scrub are idempotent, and the `<redacted>`
/// marker flows through the scrub in both forms).
#[must_use]
pub fn sanitize_value(value: &Value) -> Value {
    shadow_protocol::redact_tree_mapped(value, &sensitive_leaf, &mut sanitize_text)
}

/// The gated-arm form of [`sanitize_value`]: the same single walk with
/// string leaves cut to `max_string_chars` chars AFTER their scrub — the
/// cut never precedes sanitization, so the retained prefix stays scrubbed
/// text (the audit red line). This bounds the sanitized copy of an
/// over-cap payload: the walk's output holds at most ~4 bytes per kept
/// char per string leaf instead of a full-size duplicate of the arguments.
/// The bound is per string leaf — a tree of MANY small leaves still
/// duplicates at output size; capping that shape needs a streaming
/// serializer (recorded future work, not a walk fix).
fn sanitize_value_truncated(value: &Value, max_string_chars: usize) -> Value {
    shadow_protocol::redact_tree_mapped(value, &sensitive_leaf, &mut |text: &str| {
        truncate_chars(sanitize_text(text), max_string_chars)
    })
}

/// Char-boundary-safe cut to `max_chars` chars, no marker appended: the
/// gated arm's byte cap sits at or below the cut length in bytes (a char
/// costs at least one byte), so a cut tail can never reach the serialized
/// region the capped sink retains — the output cannot tell the truncated
/// walk from the untruncated one. One in-place pass (`char_indices` +
/// `truncate`): no second buffer, so the cut never holds a full sanitized
/// leaf and its copy alive at the same time.
fn truncate_chars(mut text: String, max_chars: usize) -> String {
    if let Some((boundary, _)) = text.char_indices().nth(max_chars) {
        text.truncate(boundary);
    }
    text
}

/// The SENSITIVE_KEYS leaf-name predicate used by the audit surface.
fn sensitive_leaf(path: &str, _value: &Value) -> bool {
    let leaf = path.rsplit('.').next().unwrap_or(path);
    SENSITIVE_KEYS.contains(&leaf.to_ascii_lowercase().as_str())
}

/// True when the event belongs in the audit projection (HLD §2.4).
///
/// Delegates to [`EventKind::is_audit_event`] — the single source shared with
/// the rollout export surface, so the two projections cannot drift (contract
/// 049: the set includes `error` and excludes `tool_result`).
#[must_use]
pub fn is_audit_event(kind: &EventKind) -> bool {
    kind.is_audit_event()
}

/// Projects one session event into a sanitized audit record, or `None`
/// when the event kind is not audited.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one arm per audited event kind is the projection's single-source shape; splitting arms into helpers would scatter the kind table"
)]
pub fn project(event: &Event) -> Option<AuditRecord> {
    if !is_audit_event(&event.kind) {
        return None;
    }
    let summary = match &event.kind {
        EventKind::ToolCall {
            tool_name,
            arguments,
            ..
        } => tool_call_summary(tool_name, arguments),
        EventKind::ToolResult { call_id, ok, .. } => {
            format!("tool_result {call_id} ok={ok}")
        }
        EventKind::PermissionRequest {
            permission_kind,
            tool,
            decision,
            ..
        } => format!(
            "permission_request {permission_kind} {tool} -> {}",
            sanitize_text(decision)
        ),
        EventKind::PermissionDenied {
            permission_kind,
            tool,
            reason,
        } => format!(
            "permission_denied {permission_kind} {tool}: {}",
            sanitize_text(reason)
        ),
        // Contract 217: the whitelist-refusal fact projects like its
        // permission-denied family — the three fields are identifiers
        // (frontmatter skill name, registry tool name, correlation id), so
        // no free-text sanitization applies. Omitting the arm would drop
        // them into the catch-all and land an EMPTY summary in the export.
        EventKind::SkillToolDenied {
            call_id,
            tool_name,
            skill,
        } => format!("skill_tool_denied {skill}: refused {tool_name} (call {call_id})"),
        EventKind::UserPrompt { text, .. } => {
            // The `images` carrier is intentionally ignored here (contract
            // 181 audit red line): the audit face never lands image bytes.
            format!("user_prompt: {}", sanitize_text(text))
        }
        EventKind::LazyInstructionInjected { path, .. } => {
            // The path is the auditable fact; the reminder body is the
            // file's own content and never enters the summary (contract
            // 172 audit face).
            format!("lazy_instruction_injected: {path}")
        }
        EventKind::TodoReminderInjected { .. } => {
            // The fact recorded is THAT the reminder was delivered; the
            // task-list body is session state and never enters the summary
            // (contract 174 audit face).
            "task_list_reminder_injected".to_owned()
        }
        EventKind::MemoryRecallInjected { topics, .. } => {
            // Same face as the reminder channel: the fact is WHICH topic
            // files were injected; the recalled bodies are memory content
            // and never enter the summary (contract 160 revision).
            format!("memory_recall_injected: {}", topics.join(", "))
        }
        EventKind::MemorySaved { verb, topics } => {
            // The banner verb and the written-file list are the auditable
            // facts; there is no body to redact (contract 180 2026-09-23).
            format!("memory_{verb}: {}", topics.join(", "))
        }
        EventKind::MemoryStaleReminder { topics, .. } => {
            // The stale notice rides the 172/174 audit face: the fact is
            // WHICH rewritten files were announced; the reminder body never
            // enters the summary (contract 180 2026-09-23 导出边 redaction).
            format!("memory_stale_reminder: {}", topics.join(", "))
        }
        EventKind::LspDiagnosticsInjected { server, .. } => {
            // The 172/174 audit face again: the fact is WHICH servers pushed
            // the injected block; the diagnostics body itself never enters
            // the summary (contract 204 导出边 redaction).
            format!("lsp_diagnostics_injected: {server}")
        }
        EventKind::FileChangeNotice { path, .. } => {
            // The 225 audit face: the fact is WHICH file was announced as
            // externally changed; the change snippet never enters the
            // summary (contract 225 导出边 redaction).
            format!("file_change_notice: {path}")
        }
        EventKind::LuaRunReport {
            tool,
            ok,
            wall_ms,
            cpu_ms,
            memory_bytes,
            ..
        } => {
            // The 227 audit face: the fact is the script run's cost shape
            // (wall / CPU / memory, success or classified failure); the
            // error body and terminal text never enter the summary
            // (contract 227 导出边 redaction). An absent CPU sample formats
            // as the standalone token `cpu=n/a` — the `ms` suffix belongs to
            // the measured form only and must never glue onto the absent
            // marker (contract 227 review fix).
            let cpu = match cpu_ms {
                Some(ms) => format!("cpu={ms}ms"),
                None => "cpu=n/a".to_owned(),
            };
            format!("lua_run_report: {tool} ok={ok} wall={wall_ms}ms {cpu} mem={memory_bytes}B")
        }
        EventKind::DreamStarted { trigger } => {
            format!("dream_started ({trigger})")
        }
        EventKind::DreamFinished { ok, .. } => {
            format!("dream_finished ok={ok}")
        }
        EventKind::SubagentStart {
            agent_name,
            subagent_id,
            depth,
            fingerprint,
        } => {
            format!("subagent_start {agent_name} ({subagent_id}) depth={depth} fp={fingerprint:#x}")
        }
        EventKind::SubagentStop { subagent_id, ok } => {
            format!("subagent_stop {subagent_id} ok={ok}")
        }
        // Contract 187: the usage rollup and the cache-guard warning are
        // operator-facing execution facts — the cost and the prefix-stability
        // law both audit. Review fix 187-F23: attribution reads the envelope
        // `origin` record — the same face the TUI uses — because the kind
        // no longer carries its own copy. A usage line without origin
        // cannot exist (the runtime always stamps one), but the fallback
        // keeps the projection total over hand-built or legacy lines.
        EventKind::SubagentUsage {
            prompt_cache_hit_tokens,
            prompt_cache_miss_tokens,
            completion_tokens,
            rounds,
            duration_ms,
        } => {
            let (agent_name, subagent_id) = match event.origin.as_ref() {
                Some(origin) => (origin.agent_name.as_str(), origin.subagent_id.as_str()),
                None => ("?", "?"),
            };
            format!(
                "subagent_usage {agent_name} ({subagent_id}) rounds={rounds} in={prompt_cache_hit_tokens}+{prompt_cache_miss_tokens} out={completion_tokens} ms={duration_ms}"
            )
        }
        EventKind::SubagentCacheGuard {
            agent_name,
            previous,
            current,
        } => format!("subagent_cache_guard {agent_name} {previous:#x}->{current:#x}"),
        EventKind::BashExec {
            command,
            exit_code,
            excluded,
            timed_out,
            ..
        } => {
            // The one ungated execution face must be auditable: the command
            // (sanitized) and the terminal state go in; the output never
            // does (contract 141, 2026-08-22 revision).
            let status = match (exit_code, timed_out) {
                (Some(code), _) => format!("exit {code}"),
                (None, true) => "timeout".to_owned(),
                (None, false) => "cancelled".to_owned(),
            };
            let excluded_mark = if *excluded { " excluded" } else { "" };
            format!(
                "bash_exec{}: {} -> {}",
                excluded_mark,
                sanitize_text(command),
                status
            )
        }
        EventKind::Compaction {
            reason,
            strategy,
            tokens_before,
            tokens_after,
            ..
        } => {
            // The auditable fact is THAT a compaction round ran, its token
            // delta and — for a partial round (contract 199) — WHICH mode
            // around WHICH pivot; the summary body is session state and
            // never enters the summary line (contract 027 revision audit
            // face — the body still reaches the audit export through the
            // rollout redaction arm, sanitized there). The accessor keeps
            // the full-mode default in one place.
            let scope = match event.kind.compaction_mode() {
                "full" => String::new(),
                // A partial line without a pivot records NO pivot: a
                // fabricated "@0" would assert a pivot that does not exist
                // in the tamper-evident face (contract 199 revision).
                partial => match event.kind.compaction_pivot_seq() {
                    Some(pivot) => format!(" {partial}@{pivot}"),
                    None => format!(" {partial}"),
                },
            };
            format!(
                "compaction {reason}/{strategy}{scope}: {tokens_before} -> {tokens_after} tokens"
            )
        }
        EventKind::HookFailed {
            hook,
            event,
            reason,
        } => {
            // The auditable fact is the hook runtime failure itself: which
            // hook, on which lifecycle event, and why (contract 184 F4).
            // The reason is the runner's classified message (exit code /
            // timeout / transport), not raw child output.
            format!("hook_failed {hook} on {event}: {}", sanitize_text(reason))
        }
        EventKind::HookContextInjected { hook, event, .. } => {
            // Same face as the lazy/reminder/recall injection channel: the
            // auditable fact is WHICH hook injected context after the
            // prompt; the injected body is conversation content and never
            // enters the summary line (contract 184 F6 revision audit face —
            // the body reaches the export through the rollout redaction arm
            // if ever, not here).
            format!("hook_context_injected {hook} on {event}")
        }
        EventKind::Error { kind, message } => {
            // AU-2 (2026-10-05 review of this batch): the Error family IS
            // audit-admitted (`is_audit_event`) but had no summary arm —
            // every error exported with an EMPTY summary, and the SS-1
            // `ssh_host_key` warnings rode that hole (the compliance face
            // recorded the unverified-host-key signal with no message).
            // The summary is the TUI/rollout spelling (`{kind}: {message}`)
            // through the value-level redaction.
            format!("{kind}: {}", sanitize_text(message))
        }
        _ => String::new(),
    };
    Some(AuditRecord {
        seq: event.seq,
        ts: event.ts.to_rfc3339(),
        kind: event.kind.type_name().to_owned(),
        turn_id: event.turn_id.clone(),
        summary,
    })
}

/// The cap on one ToolCall audit summary line (batch 4c2, third-party
/// review N-3): the arm inlines the full arguments JSON, and an unbounded
/// payload (a huge write, a pasted blob) bloats the audit file with a
/// single row. 8 KiB keeps the audit file the COMPACT projection of the
/// session — well below the 50k-char `SINGLE_RESULT_LIMIT_CHARS` the
/// session tool-result face spills at — and the tail carries an explicit
/// truncation marker, never a silent cut.
pub const MAX_TOOL_SUMMARY_CHARS: usize = 8 * 1024;

/// Caps a ToolCall audit summary at [`MAX_TOOL_SUMMARY_CHARS`] chars,
/// recording the cut explicitly. Char-boundary safe: the cut walks back to
/// a `char` boundary before appending the marker.
fn truncate_tool_summary(summary: String) -> String {
    if summary.chars().count() <= MAX_TOOL_SUMMARY_CHARS {
        return summary;
    }
    let mut cut: String = summary.chars().take(MAX_TOOL_SUMMARY_CHARS).collect();
    while !cut.is_empty() && !cut.chars().next_back().is_some_and(char::is_alphanumeric) {
        cut.pop();
    }
    cut.push_str(" …(arguments truncated at the audit row cap)");
    cut
}

/// Byte cap for the capped serialization arm of [`tool_call_summary`]: the
/// summary cut keeps `MAX_TOOL_SUMMARY_CHARS` chars, and a char costs at
/// most 4 UTF-8 bytes, so retaining `4 * cap + 4` bytes always holds the
/// whole cut region (the first 8192 chars never exceed 32768 bytes) plus
/// slack for a trailing partial char.
const TOOL_SUMMARY_SERIALIZED_CAP: usize = MAX_TOOL_SUMMARY_CHARS * 4 + 4;
// The gated arm's byte-identity argument leans on the retained window
// covering the whole row-cut region (the first MAX chars, each >= 1 byte);
// pin it so an edit to the cap formula cannot silently move the truncating
// walk's cut inside the serialized prefix the sink keeps.
const _: () = assert!(TOOL_SUMMARY_SERIALIZED_CAP >= MAX_TOOL_SUMMARY_CHARS);

/// Builds one ToolCall audit summary with a size gate ahead of the full
/// format (the N-3 cap follow-up). For a within-cap arguments tree the
/// sanitize-and-format path is bounded anyway; for an over-cap tree the
/// sanitized value is serialized straight into a byte-capped sink, so the
/// intermediate never materializes a summary string proportional to the
/// arguments. Both arms end at the same [`truncate_tool_summary`] cut, so
/// the emitted summary is byte-identical to the ungated form — including
/// the shrink case where sanitization collapses a huge payload below the
/// cap (a giant secret value becomes `<redacted>`): that summary stays
/// whole. The gate never skips sanitization — the audit red line requires
/// `<redacted>` on disk, so the capped arm serializes the SANITIZED value
/// and the retained prefix cannot leak a secret.
fn tool_call_summary(tool_name: &str, arguments: &Value) -> String {
    if json_byte_len(arguments) <= MAX_TOOL_SUMMARY_CHARS {
        return truncate_tool_summary(format!(
            "tool_call {tool_name}: {}",
            sanitize_value(arguments)
        ));
    }
    let mut sink = CappedSink::new(TOOL_SUMMARY_SERIALIZED_CAP);
    // The capped arm sanitizes through the truncating walk: string leaves
    // are cut at the serialized byte cap AFTER their scrub, so the
    // sanitized tree never duplicates a huge payload at full size. The cut
    // length sits at/after the byte cap (a char costs >= 1 byte), so the
    // serialized prefix the sink retains is byte-identical to the
    // untruncated form — the summary below cannot tell the two apart.
    let sanitized = sanitize_value_truncated(arguments, TOOL_SUMMARY_SERIALIZED_CAP);
    // Serializing a `serde_json::Value` is infallible; the only error
    // source is the sink itself, which never fails by construction.
    let _unused = serde_json::to_writer(&mut sink, &sanitized);
    truncate_tool_summary(format!("tool_call {tool_name}: {}", sink.into_string()))
}

/// Counts the compact JSON byte length of `value` without materializing
/// the string — the gate must not pay the allocation it exists to avoid.
fn json_byte_len(value: &Value) -> usize {
    struct CountingSink(usize);
    impl std::io::Write for CountingSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut sink = CountingSink(0);
    let _unused = serde_json::to_writer(&mut sink, value);
    sink.0
}

/// A `std::io::Write` sink that retains at most `cap` bytes and silently
/// discards the rest. [`Self::into_string`] drops a partial trailing char
/// (the cap can split a multi-byte sequence) so the result is valid UTF-8.
struct CappedSink {
    buf: Vec<u8>,
    cap: usize,
}

impl CappedSink {
    fn new(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
            cap,
        }
    }

    fn into_string(self) -> String {
        let mut buf = self.buf;
        // serde_json output of valid UTF-8 strings is valid UTF-8 end to
        // end; the only invalidity possible here is the partial trailing
        // char the cap split, so one truncate to the valid prefix always
        // converges — the expect guards that invariant, it does not fall
        // back (a silently mangled output would hide a broken cap).
        while let Err(error) = std::str::from_utf8(&buf) {
            buf.truncate(error.valid_up_to());
        }
        String::from_utf8(buf).expect("the truncate loop converges to valid UTF-8")
    }
}

impl std::io::Write for CappedSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let remaining = self.cap.saturating_sub(self.buf.len());
        let retain = buf.len().min(remaining);
        self.buf.extend_from_slice(&buf[..retain]);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The sensitive keys as lowercase strings, longest first (a longer key must
/// win so `api_key` is matched before `key`, and a replaced marker is never
/// re-scanned inside an already-matched key).
///
/// The table is cached process-wide in a `OnceLock`: the sanitize loop
/// consults it at every byte position, so it is sorted exactly once instead
/// of being re-allocated and re-sorted per position.
fn sensitive_keys_longest_first() -> &'static [&'static str] {
    static CACHE: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let mut keys: Vec<&'static str> = SENSITIVE_KEYS.to_vec();
        keys.sort_by_key(|k| std::cmp::Reverse(k.len()));
        keys
    })
}

/// The case-folded set of first bytes any sensitive key can start with, as
/// a `u128` bitmask. The sanitize loop consults it at every byte position:
/// a byte outside the set cannot start a match, so it skips the whole
/// key-table walk — the per-position hot cost on large free-text payloads.
fn sensitive_key_first_bytes() -> u128 {
    static CACHE: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| {
        let mut mask = 0u128;
        for key in sensitive_keys_longest_first() {
            let first = key.as_bytes()[0].to_ascii_lowercase();
            mask |= 1u128 << first;
        }
        mask
    })
}

/// Sanitizes inline `key=value` / `key: value` / `"key": "value"` /
/// `Authorization: Bearer <token>` secrets in free text.
///
/// A key is matched only at a word boundary (the character before it is not
/// alphanumeric or `_`), so `monkey=banana` / `turnkey=value` / `hockey=stick`
/// are not over-redacted, while `api_key = sk`, `"api_key": "sk"` and
/// `Authorization: Bearer sk` all redact their value (contract 049).
#[must_use]
pub fn sanitize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // The mask is loop-invariant: read it once, not once per byte.
    let first_bytes = sensitive_key_first_bytes();
    let mut i = 0usize;
    while i < text.len() {
        // First-byte pre-filter: a byte that cannot start any sensitive key
        // skips the key-table scan. Pure short-circuit — the scan itself
        // and its matching semantics are unchanged.
        let folded = text.as_bytes()[i].to_ascii_lowercase();
        if folded.is_ascii()
            && first_bytes & (1u128 << folded) != 0
            && let Some((key, key_bytes)) = sensitive_key_at(&text[i..])
        {
            {
                let before_ok = i == 0
                    || !(text.as_bytes()[i - 1].is_ascii_alphanumeric()
                        || text.as_bytes()[i - 1] == b'_');
                if before_ok {
                    let bytes = text.as_bytes();
                    // Skip a closing quote (the JSON key form `"api_key"` or
                    // the shell/single-quoted form `'api_key'` — batch 4c2,
                    // third-party review AU-8: the closing quote broke the
                    // separator scan and the whole secret stayed plain), then
                    // spaces, then the `=` / `:` separator.
                    let mut j = i + key_bytes;
                    if bytes.get(j) == Some(&b'"') || bytes.get(j) == Some(&b'\'') {
                        j += 1;
                    }
                    while j < bytes.len() && (bytes[j] == b' ' || bytes[j] == b'\t') {
                        j += 1;
                    }
                    if j < bytes.len() && (bytes[j] == b'=' || bytes[j] == b':') {
                        let mut k = j + 1;
                        while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
                            k += 1;
                        }
                        let value_end = redact_value_end(text, k, key);
                        out.push_str(&text[i..k]);
                        // A valueless key (`key:` at line end with no
                        // continuation) gets no marker: there is no secret to
                        // hide and a bare marker would corrupt the text shape.
                        if value_end > k {
                            out.push_str(shadow_protocol::REDACTED);
                        }
                        i = value_end;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().expect("char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// True when `text` starts with a sensitive key (case-insensitive), returned
/// as `(key, byte_length)`. The key must end at a word boundary so a longer
/// word is not misread as a key.
fn sensitive_key_at(text: &str) -> Option<(&'static str, usize)> {
    let bytes = text.as_bytes();
    for key in sensitive_keys_longest_first() {
        let key_bytes = key.as_bytes();
        if bytes.len() >= key_bytes.len()
            && bytes[..key_bytes.len()].eq_ignore_ascii_case(key_bytes)
        {
            let after = bytes.get(key_bytes.len());
            let after_ok = after.is_none_or(|b| !b.is_ascii_alphanumeric() && *b != b'_');
            if after_ok {
                return Some((key, key_bytes.len()));
            }
        }
    }
    None
}

/// The byte index where a redacted value ends, starting at `start`.
///
/// A JSON-quoted value runs to its closing quote, honoring backslash
/// escapes (`\"` is not a terminator, `\\` does not truncate) so a value
/// like `"sk-a\"b"` is redacted whole; an authorization-style header
/// (`Authorization: Bearer <token>`, `Cookie: <value>`) runs to the end of
/// the line so the token after `Bearer ` is redacted too; any other value
/// runs to the next whitespace / structural delimiter — except that the
/// value region continues onto indented YAML-style continuation lines
/// (`key:\n  value`, folded `key: value\n  cont`, blank-line-separated
/// `key:\n\n  cont`, block scalars `key: |\n  body`) instead of leaving
/// the secret in plaintext on a later line. Continuation swallowing stops
/// at the first following line that does not start with whitespace
/// indentation (the next key) or at end of input.
fn redact_value_end(text: &str, start: usize, key: &str) -> usize {
    let bytes = text.as_bytes();
    if bytes.get(start) == Some(&b'"') {
        // Scan for the closing quote; a backslash escapes the next byte, so
        // `\"` inside the value is not a terminator. A trailing lone `\`
        // before end of input simply ends the scan (no panic).
        let mut i = start + 1;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                b'"' => return i + 1,
                _ => i += 1,
            }
        }
        return text.len();
    }
    let to_line_end = matches!(key, "authorization" | "bearer" | "cookie");
    let mut end = start;
    let mut at_eol = false;
    while end < bytes.len() {
        let b = bytes[end];
        if to_line_end {
            if b == b'\n' || b == b'\r' {
                at_eol = true;
                break;
            }
        } else if b == b'\n' || b == b'\r' {
            // A line terminator ends the inline value region. Any following
            // indented line joins the value (YAML continuation semantics,
            // empty or not); a non-indented line (the next key) does not.
            at_eol = true;
            break;
        } else if b == b' ' || b == b'\t' || b == b'"' || b == b'}' || b == b']' || b == b',' {
            break;
        }
        end += 1;
    }
    if at_eol {
        return yaml_continuation_end(bytes, end);
    }
    end
}

/// The end of a YAML-style continuation value: from a line terminator at
/// `nl` (with the inline value region having started at `start`), the
/// following line joins the value region when it starts with whitespace
/// indentation (the continuation body); a line that does not start with
/// whitespace (the next key) or end of input ends the region. Blank lines
/// between the key line and an indented continuation are stepped over
/// (`key:\n\n  cont` still belongs to the value). Returns `nl` itself when
/// no continuation line follows (empty value, next key, or only blank
/// lines).
fn yaml_continuation_end(bytes: &[u8], nl: usize) -> usize {
    let mut i = nl;
    // End of the value region consumed so far: `nl` until at least one
    // continuation line has been included.
    let mut end = nl;
    loop {
        // Step over the line terminator at i.
        if i >= bytes.len() {
            return end;
        }
        i += if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            2
        } else {
            1
        };
        // A blank line does not join the value but does not end it either
        // (`key:\n\n  cont` still belongs to the value); an indented line
        // joins; anything else (the next key) or end of input ends it.
        if i >= bytes.len() {
            return end;
        }
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            continue;
        }
        if bytes[i] != b' ' && bytes[i] != b'\t' {
            return end;
        }
        // Consume the indented line body; another terminator may introduce
        // a further continuation line.
        while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
            i += 1;
        }
        end = i;
        if i >= bytes.len() {
            return end;
        }
    }
}

/// The shared write state one [`AuditLog`] family (original + clones) keeps:
/// the lazily opened append handle and the pending header line. Clones share
/// one state through the `Arc` — a fresh open per clone would interleave
/// buffers and corrupt line order, and a per-clone header would rewrite the
/// header line once per clone.
#[derive(Debug, Default)]
struct SharedState {
    /// Lazily opened persistent append handle: one open per log lifetime
    /// instead of one per record (the audit path runs at tool-call rate).
    /// The interior Option is armed on first append; on failure the handle
    /// is dropped so the next append retries a fresh open.
    handle: Option<std::fs::File>,
    /// Whether the CURRENT file (the one `handle` points at) has its header
    /// line yet. Reset whenever the handle is dropped or found unlinked, so
    /// a reopened file regains its header (contract 165 review fix).
    header_written: bool,
    /// The single-source header line, pre-armed by [`AuditLog::with_header`]
    /// (contract 165 review fix). `None` for a plain `AuditLog::new` log.
    header: Option<String>,
}

/// The audit writer: appends sanitized records to an audit JSONL file.
///
/// Audit failures never propagate to the caller: [`AuditLog::append`]
/// logs the failure (tracing) and returns an `error` event suitable for
/// the session stream, so the main session continues.
///
/// `Clone` shares the append state behind an `Arc` (contract 165: the serve
/// harness clones the log into each turn task — one open file, many turn
/// tasks, no per-task reopen).
#[derive(Clone, Debug)]
pub struct AuditLog {
    path: PathBuf,
    state: std::sync::Arc<std::sync::Mutex<SharedState>>,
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
    /// The audit file format label (contract 165): one source so the writer
    /// face and any reader-side validation cannot drift on the magic string.
    pub const FORMAT: &str = "shadow-audit";

    /// The audit file format version (contract 165): bumped only when the
    /// header line or record shape changes incompatibly.
    pub const VERSION: u32 = 1;

    /// Creates an audit log writing to `path`.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            state: std::sync::Arc::new(std::sync::Mutex::new(SharedState::default())),
        }
    }

    /// Creates an audit log at `path` with the single-source header line
    /// pre-armed (contract 165 review fix): the log owns the header decision
    /// instead of every consumer re-deriving it, so the serve entry's
    /// per-turn header probe cannot drift from the export entry's
    /// unconditional header. The path is a PARAMETER (batch 4c2, third-party
    /// review AU-7): the former `with_header(..)` + `set_path(..)` two-step
    /// made a missed `set_path` an empty-path `open` failure; the shape can
    /// no longer be expressed wrong.
    #[must_use]
    pub fn with_header(
        path: impl Into<PathBuf>,
        session_id: &str,
        generated_at: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        let log = Self::new(path);
        if let Ok(mut state) = log.state.lock() {
            state.header = Some(Self::header_line(session_id, generated_at));
        }
        log
    }

    /// The audit file's first line (contract 165 single source): format,
    /// version, session id and the RFC 3339 generation stamp. Both production
    /// entry points — the serve auto-append and `shadow audit` export — call
    /// this one constructor, so the two file shapes cannot drift.
    #[must_use]
    pub fn header_line(session_id: &str, generated_at: chrono::DateTime<chrono::Utc>) -> String {
        // The session id is JSON-escaped, not format-interpolated (batch
        // 4c2, third-party review N-7): an id carrying a quote or backslash
        // must produce a still-parseable header line, not a broken one.
        let session_id = serde_json::to_string(session_id).unwrap_or_else(|_| "\"\"".to_owned());
        format!(
            "{{\"format\":\"{}\",\"version\":{},\"session_id\":{session_id},\"generated_at\":\"{}\"}}",
            Self::FORMAT,
            Self::VERSION,
            generated_at.to_rfc3339()
        )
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
    #[must_use = "the outcome carries the failure diagnostic; dropping it hides an audit outage"]
    pub fn append(&self, record: &AuditRecord) -> AppendOutcome {
        let line = serde_json::to_string(record).unwrap_or_else(|_| {
            // Serialization of a flat record cannot fail in practice; fall
            // back to a minimal shape so the audit row still lands. The
            // turn id is JSON-escaped, not format-interpolated (batch 4c2,
            // third-party review N-7).
            let turn_id =
                serde_json::to_string(record.turn_id.as_str()).unwrap_or_else(|_| "\"\"".to_owned());
            format!(
                "{{\"seq\":{},\"kind\":\"audit_serialize_error\",\"turn_id\":{turn_id},\"summary\":\"\"}}",
                record.seq
            )
        });
        self.append_raw(&line)
    }

    /// Appends one pre-serialized line (contract 165: the header line from
    /// [`AuditLog::header_line`] rides the same write path as records, with
    /// the same never-propagate failure semantics).
    #[must_use = "the outcome carries the failure diagnostic; dropping it hides an audit outage"]
    pub fn append_raw(&self, line: &str) -> AppendOutcome {
        match self.write_line(line) {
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
        // The whole write (header-if-needed + the line) runs under one lock:
        // clones share the state, so no interleaving can split a header from
        // its first record. The header is flushed before the first line of
        // the CURRENT file — the "needed" check happens INSIDE write_once
        // after the reopen decision, so a file removed mid-session regains
        // its header (contract 165 review fix).
        let mut state = self
            .state
            .lock()
            .map_err(|poisoned| std::io::Error::other(poisoned.to_string()))?;
        self.write_once(&mut state, line)
    }

    /// One writeln against the current handle state: fast path on the armed
    /// handle, slow path opening the file (private 0700/0600, contract 046
    /// review fix) and arming the handle for the log's lifetime. A file
    /// (re)opened here receives the pre-armed header first, so the header
    /// always precedes the first record of the current file.
    fn write_once(&self, state: &mut SharedState, line: &str) -> std::io::Result<()> {
        if let Some(file) = state.handle.as_mut() {
            // An externally removed (unlinked) file keeps the open handle
            // writing into a detached inode: the write "succeeds" while the
            // data vanishes with the file (review fix). Detect it through
            // the link count and fall through to the slow path, which
            // reopens (and thereby recreates) the file.
            #[cfg(unix)]
            {
                if file.metadata().is_ok_and(|m| m.nlink() == 0) {
                    state.handle = None;
                    state.header_written = false;
                } else {
                    return writeln!(file, "{line}");
                }
            }
            #[cfg(not(unix))]
            {
                return writeln!(file, "{line}");
            }
        }
        let mut file = open_audit_file(&self.path)?;
        let mut result = Ok(());
        if !state.header_written
            && let Some(header) = state.header.clone()
        {
            result = writeln!(file, "{header}");
            if result.is_ok() {
                state.header_written = true;
            }
        }
        if result.is_ok() {
            result = writeln!(file, "{line}");
        }
        if result.is_ok() {
            state.handle = Some(file);
        }
        result
    }

    // (2026-10-06 批4a review B1: the String-form `export` was retired —
    // zero production consumers, its only caller being this batch's own
    // shape test. `export_bytes` is the single string-assembly face; a
    // String view is `String::from_utf8(export_bytes(..)?)`, and the
    // synthetic unreachable-utf8 error arm died with it.)
    /// Builds the full export file bytes for a stored session's events
    /// (contract 165 review fix: the single line-assembly face). The header
    /// line comes first and EVERY line is newline-terminated — the same
    /// byte shape the serve entry's `writeln!` produces, so the two entry
    /// points' files compare equal for the same projection (a missing
    /// trailing newline reads as a torn tail, the rollout store's own
    /// `ensure_newline_terminated` contract).
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Serialize`] when a record cannot be serialized.
    pub fn export_bytes(events: &[Event]) -> Result<Vec<u8>, AuditError> {
        // One pass: project, serialize, emit (2026-10-12 sweep). The retired
        // record `Vec` bought nothing — this loop was its only consumer —
        // and held every projected record in memory at once. Byte shape
        // unchanged: same order, same newline termination.
        let mut bytes = Vec::new();
        for event in events {
            if let Some(record) = project(event) {
                let line = serde_json::to_string(&record)
                    .map_err(|e| AuditError::Serialize(e.to_string()))?;
                bytes.extend_from_slice(line.as_bytes());
                bytes.push(b'\n');
            }
        }
        Ok(bytes)
    }
}

/// Audit error type.
#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    /// Serialization of an audit record failed.
    #[error("audit serialize error: {0}")]
    Serialize(String),
}

/// Opens (or creates) the audit file append-only. On unix the parent
/// directory is created private (0700) and the file 0600 — the audit
/// payload class matches the session store's privacy discipline (contract
/// 046 review fix: the audit face must not be more readable than the data
/// face it projects).
#[cfg(unix)]
fn open_audit_file(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(parent)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    // The `.mode()` flag applies only at CREATION (batch 4c2, third-party
    // review AU-6): an audit file that already exists with looser
    // permissions keeps them forever. Tighten it here so the privacy
    // discipline holds for the file's whole life, not just its birth.
    let metadata = file.metadata()?;
    if metadata.permissions().mode() & 0o777 != 0o600 {
        let mut permissions = metadata.permissions();
        permissions.set_mode(0o600);
        file.set_permissions(permissions)?;
    }
    Ok(file)
}

/// Non-unix variant: umask governs both the directory and the file.
#[cfg(not(unix))]
fn open_audit_file(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}
