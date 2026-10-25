//! The `report_findings` tool: the terminal reporting face of the
//! code-review workflow.
//!
//! The model calls this ONCE at the end of a review (and again after a
//! `--fix` pass) with the verified findings as a typed list. The tool's own
//! result text is a single count line — the structured payload reaches its
//! consumers through the tool-call arguments already recorded on the
//! `tool_call` event, which the TUI folds into the findings card. (Shape
//! provenance: the Claude Code `ReportFindings` tool, `agents/3494.js` +
//! `provider/3493.js` in the 2.1.212 tree; the name is localized to the
//! built-in lowercase family.)
//!
//! Deliberately NOT capped: the operator caps a report at invocation time
//! (`--max-findings N` on the code-review skill); the host imposes no
//! default ceiling (2026-10-11 用户定夺 — no level-based default cap).

use serde::Deserialize;

use crate::toolkit::{InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};

/// The effort level the review ran at, echoed on the card head.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewLevel {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

/// The verify pass's per-finding verdict. `REFUTED` findings never reach
/// this tool (they are dropped by the review pipeline before reporting),
/// so the two-value ladder is the whole truth here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReviewVerdict {
    Confirmed,
    Plausible,
}

/// What happened to a finding on the post-`--fix` re-report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOutcome {
    Fixed,
    Skipped,
    NoChangeNeeded,
}

/// One verified finding. `file` is repo-relative; `line` is the 1-indexed
/// anchor. `short_summary` is the compact card label (the claim alone, no
/// rationale clause); `category` is a kebab-case slug of the review angle.
/// Fields are public: the TUI's findings card is the reading consumer — it
/// parses the call arguments back through this type so the payload shape
/// has ONE definition (the render face never re-derives it ad hoc).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewFinding {
    pub file: String,
    pub line: Option<u32>,
    pub summary: String,
    pub short_summary: Option<String>,
    pub failure_scenario: String,
    pub category: Option<String>,
    pub verdict: Option<ReviewVerdict>,
    pub outcome: Option<ReviewOutcome>,
}

/// The tool's full argument payload.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportFindingsArgs {
    pub level: Option<ReviewLevel>,
    pub findings: Vec<ReviewFinding>,
}

/// Compact-UI bound on the one-line claim label (the CC `short_summary`
/// `.max(60)` face): the card's collapsed rows stay scannable because the
/// label cannot smuggle a paragraph.
const MAX_SHORT_SUMMARY_CHARS: usize = 60;

/// Kebab-slug bound on `category` (the CC `.max(40)` face).
const MAX_CATEGORY_CHARS: usize = 40;

/// The card-head label: `{level} · {count phrase}`, CC `renderToolUseMessage`
/// parity (CC pluralizes through its `finding(s)` helper: `1 finding` /
/// `N findings`). The phrase rides the protocol count single-source, the same
/// one the result body uses. Levelless re-reports (the `--fix` flow's second
/// call) degrade to `review`. Shared with the TUI summary arm through the
/// payload type so the two faces cannot drift.
impl ReportFindingsArgs {
    /// The single-line head label.
    #[must_use]
    pub fn head_label(&self) -> String {
        let level = match self.level {
            Some(ReviewLevel::Low) => "low",
            Some(ReviewLevel::Medium) => "medium",
            Some(ReviewLevel::High) => "high",
            Some(ReviewLevel::Xhigh) => "xhigh",
            Some(ReviewLevel::Max) => "max",
            None => "review",
        };
        format!(
            "{level} \u{b7} {}",
            shadow_protocol::count_phrase(self.findings.len(), "finding", "findings")
        )
    }
}

/// Validates the per-finding length faces the schema declares. The provider
/// schema is advisory on some adapters, so the runtime re-checks the two
/// bounded fields instead of trusting the wire.
fn validate_lengths(finding_index: usize, finding: &ReviewFinding) -> Result<(), ToolError> {
    if let Some(short) = &finding.short_summary
        && short.chars().count() > MAX_SHORT_SUMMARY_CHARS
    {
        return Err(ToolError::InvalidArguments {
            tool: ReportFindingsTool::NAME.to_owned(),
            detail: format!(
                "findings[{finding_index}].short_summary exceeds {MAX_SHORT_SUMMARY_CHARS} characters"
            ),
        });
    }
    if let Some(category) = &finding.category
        && category.chars().count() > MAX_CATEGORY_CHARS
    {
        return Err(ToolError::InvalidArguments {
            tool: ReportFindingsTool::NAME.to_owned(),
            detail: format!(
                "findings[{finding_index}].category exceeds {MAX_CATEGORY_CHARS} characters"
            ),
        });
    }
    Ok(())
}

/// The code-review findings reporting tool (main-agent-only: a subagent has
/// no host UI to render into).
#[derive(Debug)]
pub struct ReportFindingsTool;

impl ReportFindingsTool {
    /// The registry name (built-in lowercase family).
    pub const NAME: &'static str = "report_findings";

    /// The JSON schema the model sees, byte-mirroring the runtime
    /// [`ReportFindingsArgs`] shape (deny-unknown on both sides).
    fn schema() -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["findings"],
            "properties": {
                "level": {
                    "type": "string",
                    "enum": ["low", "medium", "high", "xhigh", "max"],
                    "description": "Effort level the review ran at"
                },
                "findings": {
                    "type": "array",
                    "description": "Verified findings, most-severe first; empty if none survived",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["file", "summary", "failure_scenario"],
                        "properties": {
                            "file": {
                                "type": "string",
                                "description": "Repo-relative path of the file the finding is in"
                            },
                            "line": {
                                "type": "integer",
                                "description": "1-indexed line the finding anchors to"
                            },
                            "summary": {
                                "type": "string",
                                "description": "One-sentence statement of the defect"
                            },
                            "short_summary": {
                                "type": "string",
                                "maxLength": MAX_SHORT_SUMMARY_CHARS,
                                "description": "Compressed label for compact UI (<=60 chars): the claim alone, no rationale or consequence clause"
                            },
                            "failure_scenario": {
                                "type": "string",
                                "description": "Concrete inputs/state -> wrong output/crash"
                            },
                            "category": {
                                "type": "string",
                                "maxLength": MAX_CATEGORY_CHARS,
                                "description": "Short kebab-case slug of the finding type, e.g. correctness, simplification, efficiency, test-coverage"
                            },
                            "verdict": {
                                "type": "string",
                                "enum": ["CONFIRMED", "PLAUSIBLE"],
                                "description": "Set when a verify pass ran; absent on unverified reviews"
                            },
                            "outcome": {
                                "type": "string",
                                "enum": ["fixed", "skipped", "no_change_needed"],
                                "description": "Set ONLY when re-reporting after applying fixes: what happened to this finding"
                            }
                        }
                    }
                }
            }
        })
    }
}

impl Tool for ReportFindingsTool {
    fn definition(&self) -> &ToolDefinition {
        static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEF.get_or_init(|| ToolDefinition {
            name: Self::NAME.to_owned(),
            description: "Report code-review findings as a typed list so the host UI can render \
                them. Call this tool ONLY when the active code-review instructions tell you to \
                report findings with it; otherwise follow whatever output format those \
                instructions specify. When reporting a review's results, call it once with the \
                verified findings ranked most-severe first (empty array if nothing survived \
                verification) and do not also print the findings as text. When re-reporting \
                after applying fixes (only if the apply instructions ask for it), set `outcome` \
                on each finding to what actually happened."
                .to_owned(),
            input_schema: Self::schema(),
            // Read-only and side-effect-free: the payload is model-authored
            // review content, nothing is executed and no external system is
            // touched, so parallel dispatch is safe and the 033 sanitize
            // chokepoint (external_output) does not apply.
            is_concurrency_safe: true,
            interrupt_behavior: InterruptBehavior::Cancel,
            external_output: false,
            outer_timeout_arg: None,
            parks_on_operator: false,
            self_bounded: false,
            // Available to subagents too (2026-10-20 revision): a finder's
            // report IS its terminal action, exactly as in Claude Code where
            // `ReportFindings` is the finder's last call. Keeping it
            // main-agent-only left a delegated finder with no way to signal
            // "delivered": its only stop condition was its own judgement that
            // it had searched enough, which is how two finders burned 110+
            // model rounds over 53 minutes without producing a report. The
            // tool is side-effect-free (a typed payload, nothing executed),
            // so a child calling it is safe; the host still decides what to
            // render, and only a loop armed with
            // `with_round_terminating_tools` treats the call as terminal.
            main_agent_only: false,
        })
    }

    /// The finder's terminal action (2026-10-20): a successful report ends
    /// the caller's tool-round loop, so "delivered" becomes a state the
    /// executor can check instead of a judgement the model must make.
    fn terminates_round(&self) -> bool {
        true
    }

    fn run<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> futures::future::BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let payload: ReportFindingsArgs =
                serde_json::from_value(args.clone()).map_err(|error| {
                    ToolError::InvalidArguments {
                        tool: Self::NAME.to_owned(),
                        detail: error.to_string(),
                    }
                })?;
            let canonical_findings = payload
                .findings
                .iter()
                .map(|finding| {
                    serde_json::json!({
                        "file": finding.file,
                        "line": finding.line,
                        "summary": finding.summary,
                        "short_summary": finding.short_summary,
                        "failure_scenario": finding.failure_scenario,
                        "category": finding.category,
                        "verdict": finding.verdict,
                        "outcome": finding.outcome,
                    })
                })
                .collect::<Vec<_>>();
            for (index, finding) in payload.findings.iter().enumerate() {
                if finding.file.trim().is_empty() {
                    return Err(ToolError::InvalidArguments {
                        tool: Self::NAME.to_owned(),
                        detail: format!("findings[{index}].file is empty"),
                    });
                }
                if finding.line.is_some_and(|line| line == 0) {
                    return Err(ToolError::InvalidArguments {
                        tool: Self::NAME.to_owned(),
                        detail: format!("findings[{index}].line is 1-indexed; 0 is invalid"),
                    });
                }
                if finding.summary.trim().is_empty() {
                    return Err(ToolError::InvalidArguments {
                        tool: Self::NAME.to_owned(),
                        detail: format!("findings[{index}].summary is empty"),
                    });
                }
                if finding.failure_scenario.trim().is_empty() {
                    return Err(ToolError::InvalidArguments {
                        tool: Self::NAME.to_owned(),
                        detail: format!("findings[{index}].failure_scenario is empty"),
                    });
                }
                validate_lengths(index, finding)?;
            }
            // The body carries the count line AND the canonical payload.
            //
            // The count-only body was correct while this tool was a
            // main-agent-only UI face (the payload reached the card through
            // the call arguments). It stops being correct now that a
            // delegated finder uses it as its TERMINAL deliverable
            // (2026-10-20): a child that ends on this call produces no text,
            // so the delegation's product is aggregated from its tool
            // results — and a count line would hand the parent "6 findings
            // reported." with the findings themselves missing. The payload
            // is therefore part of the result text: the card still renders
            // from the call arguments, and the parent receives the report.
            Ok(ToolOutput::ok(if payload.findings.is_empty() {
                "No findings reported.".to_owned()
            } else {
                // Re-serialize the VALIDATED findings (not the raw args) so
                // the delivered payload is the checked one.
                let canonical = serde_json::to_string(&canonical_findings).map_err(|error| {
                    ToolError::Execution {
                        tool: Self::NAME.to_owned(),
                        message: format!("the report payload could not be serialized: {error}"),
                    }
                })?;
                format!(
                    "{} reported:\n{canonical}",
                    shadow_protocol::count_phrase(payload.findings.len(), "finding", "findings")
                )
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding_json(summary: &str) -> serde_json::Value {
        serde_json::json!({
            "file": "src/lib.rs",
            "line": 7,
            "summary": summary,
            "failure_scenario": "empty input -> panic"
        })
    }

    #[test]
    fn test_count_line_faces() {
        let ctx = ToolContext::new(std::path::PathBuf::from("."), std::path::PathBuf::from("."));
        let tool = ReportFindingsTool;
        let empty = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(tool.run(&ctx, serde_json::json!({ "findings": [] })))
            .expect("empty report runs");
        assert_eq!(empty.text, "No findings reported.");
        let some = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(tool.run(
                &ctx,
                serde_json::json!({ "level": "high", "findings": [finding_json("a"), finding_json("b")] }),
            ))
            .expect("report runs");
        // The body now carries the canonical payload after the count line
        // (2026-10-20): a delegated finder ends on this call and produces no
        // text, so the delegation's product is aggregated from tool results
        // — a count-only body would hand the parent "2 findings reported."
        // with the findings themselves missing.
        assert!(
            some.text.starts_with("2 findings reported:"),
            "count line leads: {:?}",
            some.text
        );
        let delivered: serde_json::Value = serde_json::from_str(
            some.text
                .split_once('\n')
                .map(|(_, json)| json)
                .expect("the payload follows the count line"),
        )
        .expect("the delivered payload is JSON");
        assert_eq!(
            delivered.as_array().map(Vec::len),
            Some(2),
            "the report itself reaches the parent: {delivered}"
        );
        assert_eq!(delivered[0]["summary"], "a");
    }

    #[test]
    fn test_schema_rejects_unknown_fields_and_bad_enums() {
        let ctx = ToolContext::new(std::path::PathBuf::from("."), std::path::PathBuf::from("."));
        let tool = ReportFindingsTool;
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let unknown = runtime
            .block_on(tool.run(&ctx, serde_json::json!({ "findings": [], "unexpected": 1 })))
            .expect_err("unknown field rejected");
        assert!(matches!(unknown, ToolError::InvalidArguments { .. }));
        let bad_verdict = runtime
            .block_on(tool.run(
                &ctx,
                serde_json::json!({
                    "findings": [{
                        "file": "a.rs",
                        "summary": "s",
                        "failure_scenario": "f",
                        "verdict": "REFUTED"
                    }]
                }),
            ))
            .expect_err("REFUTED never reaches the report face");
        assert!(matches!(bad_verdict, ToolError::InvalidArguments { .. }));
    }

    #[test]
    fn test_bounded_fields_enforced_at_runtime() {
        let ctx = ToolContext::new(std::path::PathBuf::from("."), std::path::PathBuf::from("."));
        let tool = ReportFindingsTool;
        let long = "x".repeat(MAX_SHORT_SUMMARY_CHARS + 1);
        let error = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(tool.run(
                &ctx,
                serde_json::json!({
                    "findings": [{
                        "file": "a.rs",
                        "summary": "s",
                        "failure_scenario": "f",
                        "short_summary": long
                    }]
                }),
            ))
            .expect_err("over-long short_summary rejected");
        let ToolError::InvalidArguments { detail, .. } = error else {
            panic!("expected InvalidArguments, got {error:?}")
        };
        assert!(
            detail.contains("short_summary"),
            "names the field: {detail}"
        );
    }

    #[test]
    fn test_head_label_faces() {
        let payload: ReportFindingsArgs = serde_json::from_value(
            serde_json::json!({ "level": "xhigh", "findings": [finding_json("a")] }),
        )
        .expect("parses");
        assert_eq!(payload.head_label(), "xhigh \u{b7} 1 finding");
        let levelless: ReportFindingsArgs =
            serde_json::from_value(serde_json::json!({ "findings": [] })).expect("parses");
        assert_eq!(levelless.head_label(), "review \u{b7} 0 findings");
    }

    #[test]
    fn test_definition_orchestration_attributes() {
        let definition = ReportFindingsTool.definition();
        assert_eq!(definition.name, "report_findings");
        assert!(definition.is_concurrency_safe);
        // 2026-10-20: a finder must be able to submit its report — the tool
        // is the delegation's terminal action, not a host-only face.
        assert!(
            !definition.main_agent_only,
            "report_findings must reach a delegated finder"
        );
        assert!(
            ReportFindingsTool.terminates_round(),
            "a successful report ends the round loop"
        );
        assert!(!definition.external_output);
        assert!(!definition.parks_on_operator);
        assert!(!definition.self_bounded);
    }
}
