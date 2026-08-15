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
    }
}
