//! The single verdict for "a stream ended with incomplete tool-call
//! arguments".
//!
//! Two adapters accumulate tool-call argument fragments frame by frame
//! (`chat_completions_sse` on the OpenAI/DeepSeek wire, `anthropic::sse` on
//! the Messages wire). Both end up holding a `String` that must be valid JSON
//! before the call can be dispatched, and both face the same question when it
//! is not: **was the output CUT, or did the model emit bad JSON?**
//!
//! The distinction decides whether a retry can help, so it must not be spelled
//! out twice — a divergence between the adapters would make one of them
//! silently non-retryable. [`verdict`] is that single source.
//!
//! The discriminator is the stream's own termination signal:
//!
//! - `finish_reason: "tool_calls"` — the upstream says the tool call finished
//!   normally, so incomplete arguments are the model's own bad output:
//!   [`ProviderError::BadFrame`], never retried (a replay reproduces it).
//! - `finish_reason: "length"` — the output hit the token ceiling mid-JSON:
//!   a cut, so [`ProviderError::TruncatedToolArguments`], retryable.
//! - no finish reason at all — the server sent `[DONE]` or simply closed. The
//!   parser flushes whatever fragments it has (see
//!   `chat_completions_sse::flush_tool_fragments`), so incomplete arguments
//!   here are also a cut: [`ProviderError::TruncatedToolArguments`].
//!
//! This is why the finish reason must travel into the flush call: it is the
//! only evidence separating "the model was wrong" from "the wire was cut".

use crate::error::ProviderError;

/// The termination signal a stream gave before its tool-call fragments were
/// flushed.
///
/// A dedicated enum rather than `Option<String>` because the three arms have
/// different verdicts and only these three are meaningful: an unknown upstream
/// spelling is grouped with [`FlushCause::Absent`] (treated as a cut) so a
/// vendor that invents a new finish reason cannot make a real truncation look
/// permanent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlushCause {
    /// The stream completed with `finish_reason: "tool_calls"` — the tool call
    /// is supposed to be complete.
    Completed,
    /// The stream completed with `finish_reason: "length"` — the output hit
    /// the token ceiling.
    Length,
    /// The stream ended with no usable finish reason (only `[DONE]`, a bare
    /// close, or an unrecognized spelling).
    Absent,
}

impl FlushCause {
    /// Classifies an upstream `finish_reason` string.
    ///
    /// `None` (no finish reason was ever seen) and any unrecognized spelling
    /// both map to [`FlushCause::Absent`]: the conservative direction, because
    /// `Absent` is the arm that keeps a cut retryable.
    #[must_use]
    pub fn from_finish_reason(reason: Option<&str>) -> Self {
        match reason {
            Some("tool_calls" | "tool_use") => Self::Completed,
            Some("length" | "max_tokens") => Self::Length,
            _ => Self::Absent,
        }
    }

    /// The spelling carried into the error's diagnostic.
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "tool_calls",
            Self::Length => "length",
            Self::Absent => "<absent>",
        }
    }
}

/// Decides which error an incomplete tool-call argument payload produces.
///
/// `tool` names the call for the diagnostic; `cause` is the stream's
/// termination signal; `detail` is the underlying `serde_json` error.
///
/// Returns [`ProviderError::BadFrame`] only for [`FlushCause::Completed`];
/// the other two arms are cuts and yield
/// [`ProviderError::TruncatedToolArguments`] (retryable).
#[must_use]
pub fn verdict(tool: &str, cause: &FlushCause, detail: &str) -> ProviderError {
    match cause {
        FlushCause::Completed => ProviderError::BadFrame(format!(
            "tool `{tool}` arguments are not valid JSON after a completed tool call: {detail}"
        )),
        FlushCause::Length | FlushCause::Absent => ProviderError::TruncatedToolArguments {
            tool: tool.to_owned(),
            finish_reason: cause.as_str().to_owned(),
            detail: detail.to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{FlushCause, verdict};
    use crate::backoff::is_retryable;
    use crate::error::ProviderError;

    #[test]
    fn test_truncated_tool_arguments_is_retryable() {
        // The whole point of the split: a cut is repaired by replaying the
        // same request, so the retry predicates must say so.
        for cause in [FlushCause::Length, FlushCause::Absent] {
            let error = verdict("report_findings", &cause, "expected `,` or `}`");
            assert!(
                matches!(error, ProviderError::TruncatedToolArguments { .. }),
                "{cause:?} must be a truncation, got {error:?}"
            );
            assert!(
                is_retryable(&error),
                "{cause:?} truncation must be retryable"
            );
        }
    }

    #[test]
    fn test_malformed_tool_arguments_with_tool_calls_finish_is_bad_frame() {
        // The model completed its tool call and still produced bad JSON:
        // replaying the request reproduces it, so it stays permanent.
        let error = verdict("report_findings", &FlushCause::Completed, "expected `,`");
        assert!(
            matches!(error, ProviderError::BadFrame(_)),
            "a completed-but-malformed call must be BadFrame, got {error:?}"
        );
    }

    #[test]
    fn test_bad_frame_stays_non_retryable() {
        assert!(!is_retryable(&ProviderError::BadFrame(
            "malformed".to_owned()
        )));
    }

    #[test]
    fn test_finish_reason_classification_keeps_unknown_retryable() {
        // An unrecognized upstream spelling must fall into the retryable arm:
        // a vendor inventing a new token must not turn a real cut permanent.
        assert_eq!(
            FlushCause::from_finish_reason(Some("tool_calls")),
            FlushCause::Completed
        );
        assert_eq!(
            FlushCause::from_finish_reason(Some("tool_use")),
            FlushCause::Completed
        );
        assert_eq!(
            FlushCause::from_finish_reason(Some("length")),
            FlushCause::Length
        );
        assert_eq!(
            FlushCause::from_finish_reason(Some("max_tokens")),
            FlushCause::Length
        );
        assert_eq!(FlushCause::from_finish_reason(None), FlushCause::Absent);
        assert_eq!(
            FlushCause::from_finish_reason(Some("stop")),
            FlushCause::Absent
        );
        assert_eq!(
            FlushCause::from_finish_reason(Some("some_new_vendor_reason")),
            FlushCause::Absent
        );
    }

    #[test]
    fn test_tool_args_flush_verdict_is_single_source() {
        // The truncation-vs-malformed decision must exist in exactly one
        // place: two adapters holding their own copy is how one of them ends
        // up silently non-retryable. Both adapters must route through
        // `tool_args::verdict`.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for rel in ["chat_completions_sse.rs", "anthropic/sse.rs"] {
            let path = root.join(rel);
            let source = std::fs::read_to_string(&path).expect("adapter source readable");
            let production = source.split("#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                production.contains("crate::tool_args::verdict("),
                "{rel} must classify through tool_args::verdict"
            );
            // Doc comments legitimately name the variant; only a CODE
            // construction counts as a duplicate decision.
            let constructs = production.lines().any(|line| {
                let code = line.trim_start();
                !code.starts_with("//") && line.contains("ProviderError::TruncatedToolArguments")
            });
            assert!(
                !constructs,
                "{rel} must not construct the truncation error itself"
            );
        }
    }

    #[test]
    fn test_flush_cause_diagnostic_spelling() {
        assert_eq!(FlushCause::Completed.as_str(), "tool_calls");
        assert_eq!(FlushCause::Length.as_str(), "length");
        assert_eq!(FlushCause::Absent.as_str(), "<absent>");
    }
}
