//! `shadow-sanitize` — prompt injection defense (contract 033).
//!
//! Depth layers:
//! 1. **Unicode sanitization** — strip invisible / bidi / tag characters from
//!    external text before it reaches the model context ([`strip_invisible`]).
//! 2. **Boundary isolation** — external content (tool output, MCP results,
//!    files, web pages) is wrapped in a labeled data block so instructions
//!    inside it cannot impersonate system prompts ([`wrap_data_block`]).
//! 3. **Permission gate backstop** — sanitization never grants capabilities;
//!    every tool invocation still flows through the execution policy, so an
//!    injected `rm -rf` is caught by the permission pipeline (asserted by
//!    tests here, enforced by `shadow-execpolicy`).
//! 4. **Observability** — suspicious findings become session events
//!    (`suspicious_content`) visible under `--debug`.
//!
//! MCP trust tiers: untrusted server output is force-sanitized; trusted
//! output still passes through boundary isolation ([`McpTrust`]).

pub mod boundary;
pub mod unicode;

pub use boundary::{McpTrust, SourceKind, data_block, is_instruction_shaped, wrap_data_block};
pub use unicode::{Finding, Report, invisible_findings, strip_invisible};

use shadow_protocol::{Event, EventKind};

/// Data-boundary marker wrapping untrusted external content (contract 033):
/// content read from disk, command output or MCP results enters the model
/// context as data, never as instructions. One marker for every source —
/// the model's defense directives key on this exact spelling.
pub const EXTERNAL_DATA_BOUNDARY: &str = "<external-data>";

/// Sanitizes untrusted external content for the model context (contract 033
/// 工具输出防劫持). Single canonical pipeline shared by every entry path
/// (bash/read/grep tool output, MCP tool results):
/// 1. strips invisible / deceptive Unicode (tag characters, bidi overrides),
/// 2. replaces residual control characters with spaces (safe whitespace set
///    `\n` `\t` `\r` kept),
/// 3. wraps the result in the [`EXTERNAL_DATA_BOUNDARY`] marker.
///
/// Suspicious findings surface as a prefix on the wrapper so neutralized
/// content stays observable. Tools that already hold a strip report call
/// [`wrap_for_model_context`] to avoid a second scan.
#[must_use]
pub fn sanitize_for_model_context(text: &str) -> String {
    let report = strip_invisible(text);
    wrap_for_model_context(&report.clean, &report.finding_labels())
}

/// Wraps already-stripped content per the canonical contract-033 pipeline
/// (control-char replacement + boundary marker + findings prefix). Callers
/// holding a `strip_invisible` report reuse its cleaned text here.
#[must_use]
pub fn wrap_for_model_context(clean: &str, findings: &[String]) -> String {
    let cleaned: String = clean
        .chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' && c != '\r' {
                ' '
            } else {
                c
            }
        })
        .collect();
    if findings.is_empty() {
        format!("{EXTERNAL_DATA_BOUNDARY}\n{cleaned}\n{EXTERNAL_DATA_BOUNDARY}")
    } else {
        format!(
            "[suspicious content stripped: {}]\n{EXTERNAL_DATA_BOUNDARY}\n{cleaned}\n{EXTERNAL_DATA_BOUNDARY}",
            findings.join(", ")
        )
    }
}

/// Builds a `suspicious_content` session event from sanitize findings.
///
/// The event enters the session stream so `--debug` consumers can observe
/// exactly what was neutralized and from where.
#[must_use]
pub fn suspicious_content_event(seq: u64, turn_id: &str, source: &str, report: &Report) -> Event {
    Event {
        seq,
        ts: chrono::Utc::now(),
        turn_id: turn_id.to_owned(),
        kind: EventKind::SuspiciousContent {
            source: source.to_owned(),
            findings: report.finding_labels(),
        },
        origin: None,
    }
}
