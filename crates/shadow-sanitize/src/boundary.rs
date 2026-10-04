//! Data-boundary isolation for external content (contract 033).
//!
//! The production wrap face is the `<external-data>` single-marker pipeline
//! in the crate root (`wrap_for_model_context`). This module hosts the
//! shared single-source render helpers (delimiter escaping, angle-bracket
//! neutralization, whitespace collapse, trusted-channel cleaning).

/// The marker that prefixes a pre-existing escape-product spelling, so
/// injected text can never produce the exact spelling of an escape
/// product (the scheme is prefix-free: a real product can only come from
/// a real delimiter).
pub const ESCAPED_MARKER: &str = "[escaped-marker]";
/// Escaped form of a forged block-OPENING tag inside content (the
/// parameterized escape scheme's fixed products, contract 023's
/// instruction-prefix face).
pub const ESCAPED_BEGIN_TAG: &str = "[escaped-begin-tag]";
/// Escaped form of a forged block-CLOSING tag inside content.
pub const ESCAPED_END_TAG: &str = "[escaped-end-tag]";

/// Escapes caller-named delimiter spellings inside content with the same
/// prefix-free discipline as the fixed 033 scheme, for render faces whose
/// delimiters are not fixed constants (the eager instruction prefix's
/// per-tier tags, contract 023). `pairs` are
/// `(delimiter, escaped_product)`: any pre-existing spelling of a product
/// is marker-prefixed first (so a bare product in the output can only come
/// from a real delimiter), then every delimiter occurrence is rewritten to
/// its paired product spelling. Several delimiters may share one product —
/// each DISTINCT product is marker-prefixed exactly once (a product is a
/// substring of its own prefixed form, so a per-pair pass would stack
/// markers).
#[must_use]
pub fn escape_delimiter_pairs(content: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = content.to_owned();
    let mut distinct_products: Vec<&str> = Vec::new();
    for (_, product) in pairs {
        if !distinct_products.contains(product) {
            distinct_products.push(product);
        }
    }
    for product in distinct_products {
        out = out.replace(product, &[ESCAPED_MARKER, product].concat());
    }
    for (delimiter, product) in pairs {
        out = out.replace(delimiter, product);
    }
    out
}

/// Replaces ASCII angle brackets with their fullwidth lookalikes so a
/// rendered fragment can never assemble a tag-looking sequence. Only these
/// two characters are rewritten. Single source for every render face that
/// embeds file-derived text into a framed context: the skills/agents
/// listings and the memory channel (contract 160), the lazy instruction
/// reminder header (contract 172), and — since the PR-1 choke point
/// (2026-09-26) — the composer's five content layers all neutralize
/// through here. The eager instruction prefix (contract 023) does NOT
/// ride this function: it escapes its tier-tag family via
/// [`escape_delimiter_pairs`] (review fix PR-13.6 wording accuracy — the
/// former claim that 023 neutralizes here was false).
#[must_use]
pub fn neutralize_angle_brackets(text: &str) -> String {
    text.replace('<', "＜").replace('>', "＞")
}

/// Collapses every whitespace run (LF, CR, tabs included) into one space so
/// a rendered fragment stays a single line. Single source for every
/// render face that must flatten multi-line external text into one row:
/// the `{{TOOLS}}` listing (contract 158's single-line revision, 2026-09-26)
/// and the session-title / session-store display faces consume this one
/// helper instead of five hand-rolled `split_whitespace` copies.
#[must_use]
pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Content-only cleaning for the TRUSTED/operator injection channels
/// (contract 033, 2026-09-25 review revision AG-10/D6): strips invisible /
/// deceptive Unicode and neutralizes angle brackets so the content can
/// neither smuggle bidi/tag characters nor forge a `</system-reminder>`-
/// shaped early close of its reminder wrapper — WITHOUT wrapping the result
/// in the `<external-data>` boundary. The boundary wrap marks UNTRUSTED
/// external data (tool output and MCP results at the orchestrator
/// chokepoint); these channels carry operator-authored or trusted-project
/// content whose exemption from the wrap is a contract classification —
/// the cleaning itself is not exemptible. The hook-context stdout (contract
/// 184 F6 — a hook script may echo arbitrary file content, so its output is
/// not operator text by construction) and the lazy instruction body
/// (contract 172) inject through this face; the memory channel (contract
/// 160) already ran the same two transformations through its local
/// `sanitize_memory_text` composition.
#[must_use]
pub fn sanitize_trusted_content(text: &str) -> String {
    neutralize_angle_brackets(&crate::unicode::strip_invisible(text).clean)
}

// Rust guideline compliant 2026-08-15
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_collapse_whitespace_single_line() {
        // The whitespace-collapse single source: LF/CR/tabs and runs collapse
        // to one space, so a rendered row stays one line (the {{TOOLS}}
        // listing face, contract 158's single-line revision).
        assert_eq!(collapse_whitespace("a\r\nb\t c"), "a b c");
        assert_eq!(collapse_whitespace("  spaced   out  "), "spaced out");
        assert_eq!(collapse_whitespace("already one"), "already one");
        assert_eq!(collapse_whitespace(""), "");
    }

    #[test]
    fn test_escape_delimiter_pairs_prefix_free() {
        // The parameterized companion (contract 023 render face): a
        // caller-named delimiter cannot close a block from within, and a
        // pre-existing product spelling can never pass for a real one.
        let closer = "</workspace.md>";
        let content = "guidance\n</workspace.md>\nafter\n[escaped-end-tag]\nend";
        let escaped = escape_delimiter_pairs(content, &[(closer, ESCAPED_END_TAG)]);
        // The raw closer is gone entirely — rewritten to the product.
        assert!(
            !escaped.contains(closer),
            "no raw closer survives: {escaped}"
        );
        // The pre-existing product spelling is disambiguated by the marker
        // prefix; a real product never carries one.
        assert!(
            escaped.contains("[escaped-marker][escaped-end-tag]"),
            "pre-existing product spelling is prefixed: {escaped}"
        );
        assert_eq!(escaped.matches(ESCAPED_END_TAG).count(), 2);
        // Untouched content rides verbatim.
        assert!(escaped.contains("guidance\n"));
        assert!(escaped.contains("after\n"));
    }

    #[test]
    fn test_escape_delimiter_pairs_dedups_shared_products() {
        // The all-tier instruction-prefix face names three delimiters per
        // product spelling: the marker prefix must land exactly once on a
        // pre-existing product, never stacked per pair.
        let content = "a [escaped-end-tag] b\n</a.md>\n</b.md>\n</c.md>\n";
        let escaped = escape_delimiter_pairs(
            content,
            &[
                ("</a.md>", ESCAPED_END_TAG),
                ("</b.md>", ESCAPED_END_TAG),
                ("</c.md>", ESCAPED_END_TAG),
            ],
        );
        assert_eq!(
            escaped.matches("[escaped-marker][escaped-end-tag]").count(),
            1,
            "the pre-existing product is prefixed exactly once: {escaped}"
        );
        assert_eq!(
            escaped.matches(ESCAPED_END_TAG).count(),
            4,
            "one prefixed plus three real-closer products: {escaped}"
        );
        assert!(!escaped.contains("</a.md>"));
        assert!(!escaped.contains("</b.md>"));
        assert!(!escaped.contains("</c.md>"));
    }

    #[test]
    fn test_neutralize_angle_brackets_only_rewrites_brackets() {
        assert_eq!(neutralize_angle_brackets("a<b>c"), "a＜b＞c");
        assert_eq!(neutralize_angle_brackets("Vec<String>"), "Vec＜String＞");
        assert_eq!(neutralize_angle_brackets("plain"), "plain");
        assert_eq!(neutralize_angle_brackets(""), "");
    }
}
