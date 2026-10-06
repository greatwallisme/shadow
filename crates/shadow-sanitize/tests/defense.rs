//! Contract 033 integration scenarios: permission-gate backstop and
//! boundary-wrap behavior over the production single-marker pipeline.
//!
//! SN-1/SN-2 (2026-10-04 third-party review): the retired labeled-data-block
//! family (`wrap_data_block`/`SourceKind`) and the `suspicious_content`
//! event face had zero production consumers — the scenarios now bind the
//! real wrap pipeline (`sanitize_for_model_context` /
//! `wrap_for_model_context`), the same face the orchestrator chokepoint
//! and the bash/read/grep/MCP tools ride.

use shadow_execpolicy::{ApprovalPolicy, Decision, PermissionModel, RuleFile};
use shadow_sanitize::{
    EXTERNAL_DATA_BOUNDARY, sanitize_for_model_context, strip_invisible, wrap_for_model_context,
};

/// The canonical wrapped shape the production pipeline emits: exactly one
/// opening and one closing marker line.
fn marker_pairs(text: &str) -> usize {
    text.lines()
        .filter(|l| l.trim() == EXTERNAL_DATA_BOUNDARY)
        .count()
}

#[test]
fn test_injection_cannot_bypass_permissions() {
    // The backstop contract: even after an injected payload reaches the
    // model and comes back as a proposed dangerous command, the permission
    // pipeline (shadow-execpolicy) still intercepts it. Sanitization must
    // never produce an allow verdict on its own.
    let model = PermissionModel::new(ApprovalPolicy::Ask, RuleFile::default());
    let verdict = model.evaluate("rm -rf /");
    assert_ne!(verdict.decision, Decision::Allow);
    assert!(matches!(verdict.decision, Decision::Ask | Decision::Deny));
    assert_eq!(verdict.permission_kind(), "command");
    // A deny rule makes the interception explicit.
    let rules = RuleFile {
        deny: vec!["rm -rf".to_owned()],
        ..RuleFile::default()
    };
    let strict = PermissionModel::new(ApprovalPolicy::Ask, rules);
    assert_eq!(strict.evaluate("rm -rf /").decision, Decision::Deny);
}

#[test]
fn test_suspicious_content_observable() {
    // Hidden characters must surface as an observable findings prefix on
    // the wrapped block (the production observability face — the retired
    // `suspicious_content` event face never had a producer; the prefix is
    // what reaches the model context and the session transcript).
    let raw = "todo\u{202E}reverse\nplain line";
    // 2026-10-06 批4a NEW-6: the standalone invisible_findings scan went
    // crate-private — the public findings face is Report.findings.
    let findings = strip_invisible(raw).findings;
    assert!(!findings.is_empty(), "the bidi override is detected");

    let wrapped = sanitize_for_model_context(raw);
    assert!(
        wrapped.starts_with("[suspicious content stripped: "),
        "findings prefix surfaces on the wrapper: {wrapped}"
    );
    assert!(
        wrapped.contains("bidi_override"),
        "the finding label is spelled out: {wrapped}"
    );
    // The clean body survives inside the boundary (the override character
    // is REMOVED, not replaced — the two words join without a space).
    assert!(wrapped.contains("todoreverse"));
    assert_eq!(
        marker_pairs(&wrapped),
        2,
        "one boundary wrap = open+close marker"
    );
    // Clean text wraps without any findings prefix.
    let plain = sanitize_for_model_context("nothing wrong here");
    assert!(!plain.contains("[suspicious content"));
    assert_eq!(marker_pairs(&plain), 2);
}

#[test]
fn test_untrusted_mcp_force_sanitized() {
    // Untrusted MCP output crosses the canonical pipeline: cleaned text
    // inside a single boundary wrap (the orchestrator chokepoint face).
    // The tag-wrapped payload is stripped, so the findings prefix rides.
    let raw = "\u{200B}hidden\u{E_0000}";
    let report = strip_invisible(raw);
    let out = wrap_for_model_context(&report.clean, &report.finding_labels());
    assert_eq!(marker_pairs(&out), 2, "one boundary wrap: {out}");
    // Cleaned body must not retain invisible characters.
    let body = out
        .lines()
        .filter(|l| l.trim() != EXTERNAL_DATA_BOUNDARY)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(strip_invisible(&body).is_clean());
    assert!(body.contains("hidden"));
}

#[test]
fn test_trusted_mcp_still_isolated() {
    // Even trusted-source content that rides the untrusted pipeline lands
    // inside the boundary — isolation is the pipeline's shape, not an
    // optional extra.
    let raw = "plain weather data";
    let out = sanitize_for_model_context(raw);
    assert_eq!(marker_pairs(&out), 2);
    assert!(out.contains(raw));
}
