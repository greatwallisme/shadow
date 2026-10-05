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
        // The `contains` guard skips the allocation on the (common) case of
        // a spelling absent from this layer — the composer fans 12+
        // delimiters over each of five layers per compose (review round 2,
        // efficiency finding).
        if out.contains(product) {
            out = out.replace(product, &[ESCAPED_MARKER, product].concat());
        }
    }
    for (delimiter, product) in pairs {
        if out.contains(delimiter) {
            out = out.replace(delimiter, product);
        }
    }
    out
}

/// Replaces ASCII angle brackets with their fullwidth lookalikes so a
/// rendered fragment can never assemble a tag-looking sequence. Only these
/// two characters are rewritten. Single source for every render face that
/// embeds file-derived text into a framed context: the skills/agents
/// listings and the memory channel (contract 160), the lazy instruction
/// reminder header (contract 172). The composer's content layers rode
/// this function between the PR-1 choke point (2026-09-26) and the
/// 2026-10-05 批3b修订: the composer now escapes the marker family via
/// [`sanitize_trusted_content_with`] instead — full neutralization on the
/// composer face ended there. The eager instruction prefix (contract 023)
/// does NOT ride this function: it escapes its tier-tag family via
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

/// Replaces C0/C1 control characters with spaces, keeping the safe
/// whitespace set (`\n` `\t` `\r`). The SINGLE definition for both
/// pipelines — the untrusted wrap ([`crate::wrap_for_model_context`]) and
/// the trusted cleaner ([`sanitize_trusted_content_with`]) draw their
/// "symmetric control-char treatment" from this one map, so a policy tweak
/// cannot land on one side only (review round 2, NEW-4 reuse finding).
#[must_use]
pub(crate) fn replace_control_chars(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' && c != '\r' {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// The harness-authoritative tag family every trusted channel escapes
/// (contract 158 批3b修订, third-party review NF-2): a layer cannot forge
/// the reminder wrapper's open or close tags, so `</system-reminder>`-shaped
/// content can neither close a reminder early nor open a fake one.
pub const AUTHORITATIVE_TAG_PAIRS: &[(&str, &str)] = &[
    ("<system-reminder>", ESCAPED_BEGIN_TAG),
    ("</system-reminder>", ESCAPED_END_TAG),
];

/// Content-only cleaning for the TRUSTED/operator injection channels
/// (contract 033, 2026-09-25 review revision AG-10/D6; 2026-10-05 批3b修订
/// NEW-4 + 158 批3b修订 NF-2): strips invisible / deceptive Unicode, replaces
/// C0/C1 control characters with spaces (symmetric with the untrusted
/// pipeline — the hook stdout channel may echo arbitrary file content, so
/// ESC/BEL no longer rides into the reminder context), and escapes the
/// authoritative tag family — WITHOUT wrapping the result in the
/// `<external-data>` boundary and WITHOUT rewriting ordinary angle brackets.
/// Code fragments in trusted instructions (`Vec<String>`, `<div>`, `a < b`)
/// pass through verbatim; the forge-proof promise now rests on escaping the
/// marker vocabulary instead of mutilating every `<`/`>` (contract 158:
/// structural fidelity on the highest-fidelity channel). The boundary wrap
/// marks UNTRUSTED external data (tool output and MCP results at the
/// orchestrator chokepoint); these channels carry operator-authored or
/// trusted-project content whose exemption from the wrap is a contract
/// classification — the cleaning itself is not exemptible. The hook-context
/// stdout (contract 184 F6) and the lazy instruction body (contract 172)
/// inject through this face; the memory channel (contract 160) runs its
/// local `sanitize_memory_text` composition.
#[must_use]
pub fn sanitize_trusted_content(text: &str) -> String {
    sanitize_trusted_content_with(text, &[])
}

/// The PRODUCER-side render face (contract 033 批3b修订; 158 keeps
/// producer-side neutralization as defense in depth): the trusted cleaning
/// PLUS full angle-bracket neutralization, for the faces whose payload has
/// no legitimate code fragments and must not assemble ANY tag shape — the
/// memory channel, the image meta line, the lazy reminder header. Running
/// the neutralize AFTER the shared cleaner is safe: the escape products
/// carry no angle brackets. One composition instead of three hand-rolled
/// copies (the AG-10 single-source discipline, re-converged after the 批3b
/// narrowing scattered it).
#[must_use]
pub fn sanitize_trusted_content_neutralized(text: &str) -> String {
    neutralize_angle_brackets(&sanitize_trusted_content(text))
}

/// The composer variant (contract 158 批3b修订): the same trusted cleaning
/// with caller-named structural tag pairs escaped in the SAME pass — one
/// product set, so the marker-prefix discipline applies once and the
/// authoritative-escape products are never re-prefixed by a second call.
/// The composer passes its WHOLE five-layer marker family, not just the
/// current layer's tags: a forged section opener of any layer must not
/// survive anywhere.
#[must_use]
pub fn sanitize_trusted_content_with(text: &str, extra_pairs: &[(&str, &str)]) -> String {
    let control_free = replace_control_chars(&crate::unicode::strip_invisible(text).clean);
    let mut pairs: Vec<(&str, &str)> = AUTHORITATIVE_TAG_PAIRS.to_vec();
    pairs.extend_from_slice(extra_pairs);
    escape_delimiter_pairs(&control_free, &pairs)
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
    fn test_sanitize_trusted_content_replaces_control_chars() {
        // Contract 033 批3b修订 (third-party review NEW-4): the trusted
        // cleaner replaces C0/C1 controls with spaces — symmetric with the
        // untrusted pipeline — so a hook stdout that echoed an arbitrary
        // binary file cannot ride ESC/BEL into the reminder context.
        // Newline/tab/CR stay (the layers are multi-line).
        let cleaned = sanitize_trusted_content("a\u{1b}[31mb\u{7}c\nd\te");
        assert!(!cleaned.contains('\u{1b}'), "ESC replaced: {cleaned:?}");
        assert!(!cleaned.contains('\u{7}'), "BEL replaced: {cleaned:?}");
        assert_eq!(
            cleaned, "a [31mb c\nd\te",
            "controls became spaces: {cleaned:?}"
        );
    }

    #[test]
    fn test_trusted_sanitize_preserves_code_angle_brackets() {
        // Contract 158 批3b修订 (third-party review NF-2, user verdict =
        // narrow the escape family): ordinary angle brackets in trusted
        // instruction fragments ride verbatim — the highest-fidelity
        // channel no longer rewrites code into fullwidth lookalikes.
        let cleaned = sanitize_trusted_content("let v: Vec<String> = if a < b { <div/> }");
        assert_eq!(
            cleaned, "let v: Vec<String> = if a < b { <div/> }",
            "ordinary brackets untouched: {cleaned}"
        );
    }

    #[test]
    fn test_trusted_sanitize_escapes_authoritative_tags() {
        // Contract 158 批3b修订: the forge-proof promise survives the
        // narrowing — the reminder wrapper's open AND close tags are
        // rewritten to the escape products, and a pre-existing product
        // spelling in the content is marker-prefixed so only a real
        // delimiter can produce a bare product.
        let cleaned = sanitize_trusted_content("x<system-reminder>y</system-reminder>z");
        assert!(
            !cleaned.contains("<system-reminder>") && !cleaned.contains("</system-reminder>"),
            "authority tags escaped: {cleaned}"
        );
        assert!(
            cleaned.contains("[escaped-begin-tag]") && cleaned.contains("[escaped-end-tag]"),
            "escape products present: {cleaned}"
        );
        let prefixed = sanitize_trusted_content("seed [escaped-end-tag] here");
        assert!(
            prefixed.contains("[escaped-marker][escaped-end-tag]"),
            "pre-existing product is prefixed: {prefixed}"
        );
    }

    #[test]
    fn test_sanitize_trusted_content_with_escapes_layer_tags() {
        // The composer variant: caller-named structural pairs escape in the
        // SAME pass — the authoritative products from step one are never
        // re-prefixed by a second call, and a forged marker of any layer
        // becomes the product.
        let cleaned = sanitize_trusted_content_with(
            "a <system-reminder> b </memory> c [escaped-begin-tag]",
            &[
                ("<memory>", ESCAPED_BEGIN_TAG),
                ("</memory>", ESCAPED_END_TAG),
            ],
        );
        assert!(
            !cleaned.contains("<memory>") && !cleaned.contains("</memory>"),
            "layer tag escaped: {cleaned}"
        );
        assert!(
            !cleaned.contains("<system-reminder>"),
            "authority tag escaped: {cleaned}"
        );
        assert_eq!(
            cleaned.matches("[escaped-marker]").count(),
            1,
            "exactly one pre-existing product prefix — step-one products are \
             not re-prefixed: {cleaned}"
        );
    }

    #[test]
    fn test_neutralize_angle_brackets_only_rewrites_brackets() {
        assert_eq!(neutralize_angle_brackets("a<b>c"), "a＜b＞c");
        assert_eq!(neutralize_angle_brackets("Vec<String>"), "Vec＜String＞");
        assert_eq!(neutralize_angle_brackets("plain"), "plain");
        assert_eq!(neutralize_angle_brackets(""), "");
    }
}
