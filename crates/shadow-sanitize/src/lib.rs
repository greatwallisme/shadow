//! `shadow-sanitize` — prompt injection defense (contract 033).
//!
//! Depth layers (SN-1/SN-2 revision, 2026-10-04 third-party review): the
//! retired labeled-data-block family (`wrap_data_block`/`SourceKind`) and
//! the observability event face (`suspicious_content_event`) never had a
//! production consumer — production wraps through the
//! `<external-data>` single-marker pipeline ([`wrap_for_model_context`])
//! and findings surface as the `[suspicious content …]` text prefix, not
//! a session event. Both families are removed.
//!
//! 1. **Unicode sanitization** — strip invisible / bidi / tag characters from
//!    external text before it reaches the model context ([`strip_invisible`]).
//! 2. **Boundary isolation** — external content enters the model context
//!    wrapped in the [`EXTERNAL_DATA_BOUNDARY`] marker, findings prefixed
//!    ([`wrap_for_model_context`] / [`sanitize_for_model_context`]).
//! 3. **Permission gate backstop** — sanitization never grants capabilities;
//!    every tool invocation still flows through the execution policy, so an
//!    injected `rm -rf` is caught by the permission pipeline (asserted by
//!    tests here, enforced by `shadow-execpolicy`).
//!
//! MCP trust tiers: untrusted server output is force-sanitized and
//! attributed; trusted output skips only the MCP-local pass — every MCP
//! result still crosses the orchestrator chokepoint and arrives
//! boundary-wrapped (the `McpTrust` enum retired 2026-09-27, review
//! finding MC-5: the real trust face is one `McpTool.trusted` bool).

pub mod boundary;
pub mod unicode;

pub use boundary::{
    ESCAPED_BEGIN_TAG, ESCAPED_END_TAG, collapse_whitespace, escape_delimiter_pairs,
    neutralize_angle_brackets, sanitize_trusted_content,
};
pub use unicode::{Finding, Report, invisible_findings, strip_invisible};

/// Data-boundary marker wrapping untrusted external content (contract 033):
/// content read from disk, command output or MCP results enters the model
/// context as data, never as instructions. One marker for every source —
/// the model's defense directives key on this exact spelling.
pub const EXTERNAL_DATA_BOUNDARY: &str = "<external-data>";

/// Findings-prefix stem shared by every face that labels stripped content
/// over a wrapped block (contract 033): the canonical pipeline writes
/// `{SUSPICIOUS_CONTENT_PREFIX}stripped: <labels>]` (the MCP attribution
/// rides INSIDE that same line since MF-1, 2026-10-04: `stripped: <labels>]
/// (source: mcp:<server>)`). The wrapped-shape guard keys on this stem, so
/// the producers and the guard cannot drift apart — a wording change here
/// moves both together. The former separate `from mcp:<server>]` line is
/// retired (it stacked over the canonical prefix and broke the guard).
pub const SUSPICIOUS_CONTENT_PREFIX: &str = "[suspicious content ";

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

/// Detects text that already carries the canonical contract-033 boundary:
/// the last line is the marker and the head is either the marker line or
/// a findings-prefix line introducing the marker — the head check accepts
/// any line starting with the shared stem [`SUSPICIOUS_CONTENT_PREFIX`]
/// (the canonical `stripped: …` spelling and, historically, the retired
/// two-line MCP attribution shape — kept so a pre-MF-1 transcript row
/// stays a fixpoint). Wrapping such text is a no-op
/// apart from a fresh findings prefix — the orchestrator chokepoint
/// re-applies the pipeline over in-tool wraps (read/grep/bash/ssh,
/// untrusted MCP), and without this guard every such result was stacked
/// under a second marker pair (2026-09-12 double-wrap fix; the previous
/// "re-wrapped unchanged" claim in the chokepoint comment was false; the
/// same-day review extended the head check from the canonical spelling
/// alone to the shared stem after the MCP attribution shape was
/// reproduced still double-wrapped).
fn is_data_block_wrapped(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 3 {
        return false;
    }
    let opens = lines[0].trim() == EXTERNAL_DATA_BOUNDARY
        || (lines[0].trim().starts_with(SUSPICIOUS_CONTENT_PREFIX)
            && lines[1].trim() == EXTERNAL_DATA_BOUNDARY);
    let closes = lines
        .last()
        .is_some_and(|l| l.trim() == EXTERNAL_DATA_BOUNDARY);
    opens && closes
}

/// Wraps already-stripped content per the canonical contract-033 pipeline
/// (control-char replacement + boundary marker + findings prefix). Callers
/// holding a `strip_invisible` report reuse its cleaned text here. The
/// wrapped shape is the pipeline's fixpoint: text that already carries the
/// boundary is returned as-is (plus a fresh findings prefix when the
/// re-scan strips something new), never under a second marker pair.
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
    if is_data_block_wrapped(&cleaned) {
        return if findings.is_empty() {
            cleaned
        } else {
            format!(
                "{SUSPICIOUS_CONTENT_PREFIX}stripped: {}]\n{}",
                findings.join(", "),
                cleaned
            )
        };
    }
    if findings.is_empty() {
        format!("{EXTERNAL_DATA_BOUNDARY}\n{cleaned}\n{EXTERNAL_DATA_BOUNDARY}")
    } else {
        format!(
            "{SUSPICIOUS_CONTENT_PREFIX}stripped: {}]\n{EXTERNAL_DATA_BOUNDARY}\n{cleaned}\n{EXTERNAL_DATA_BOUNDARY}",
            findings.join(", ")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_data_block_wrap_idempotent() {
        // Contract 033 revision (2026-09-12): the orchestrator chokepoint
        // re-applies the pipeline over in-tool wraps (read/grep/bash/ssh,
        // untrusted MCP). The wrapped shape is the pipeline's fixpoint —
        // exactly one marker pair — not a stacked second pair.
        let once = sanitize_for_model_context("hello");
        assert_eq!(once.matches(EXTERNAL_DATA_BOUNDARY).count(), 2);
        assert_eq!(
            sanitize_for_model_context(&once),
            once,
            "wrapped text is the fixpoint"
        );

        // The findings-prefixed shape is equally stable.
        let prefixed = format!("[suspicious content stripped: bidi]\n{once}");
        assert_eq!(sanitize_for_model_context(&prefixed), prefixed);

        // The RETIRED two-line MCP attribution shape (pre-MF-1) is still a
        // fixpoint — shadow-mcp now writes the attribution inside the
        // canonical prefix line, but an old transcript row carrying this
        // spelling must not re-wrap (2026-09-12 review fix lineage).
        let mcp_prefixed = format!("{SUSPICIOUS_CONTENT_PREFIX}from mcp:srv]\n{once}");
        assert_eq!(
            sanitize_for_model_context(&mcp_prefixed),
            mcp_prefixed,
            "the MCP attribution shape is the fixpoint"
        );

        // Cleaning still runs inside an already-wrapped block: a bidi
        // character smuggled past the first wrap is stripped and reported,
        // and the marker count stays at one pair.
        let poisoned =
            format!("{EXTERNAL_DATA_BOUNDARY}\nbad\u{202E}file\n{EXTERNAL_DATA_BOUNDARY}");
        let resanitized = sanitize_for_model_context(&poisoned);
        assert!(
            !resanitized.contains('\u{202E}'),
            "invisible bidi text is stripped even inside the boundary: {resanitized}"
        );
        assert!(
            resanitized.starts_with("[suspicious content stripped:"),
            "the fresh finding is surfaced on the prefix: {resanitized}"
        );
        assert_eq!(
            resanitized.matches(EXTERNAL_DATA_BOUNDARY).count(),
            2,
            "no second marker pair: {resanitized}"
        );
    }
}
