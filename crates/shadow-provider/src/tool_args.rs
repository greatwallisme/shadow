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
    /// The stream completed with a "the tool call finished" signal
    /// (`tool_calls` on the chat-completions wire, `tool_use` on Anthropic's)
    /// — the tool call is supposed to be complete.
    Completed,
    /// The stream completed with a "the output hit the ceiling" signal
    /// (`length` on the chat-completions wire, `max_tokens` on Anthropic's).
    Length,
    /// The stream ended with no usable finish reason (only `[DONE]`, a bare
    /// close, or an unrecognized spelling).
    Absent,
}

/// A classified termination signal plus the verbatim spelling the upstream
/// sent.
///
/// The spelling travels beside the classification because the diagnostic must
/// quote what the vendor actually said: an operator grepping a session log for
/// `max_tokens` (the Anthropic term, and what their docs call it) must not
/// find a rewritten `length`. Classification drives the verdict; the spelling
/// drives the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlushedSignal {
    /// Which verdict arm this signal selects.
    pub cause: FlushCause,
    /// The upstream's own spelling, or `None` when it sent no finish reason.
    pub spelling: Option<String>,
}

impl FlushedSignal {
    /// Classifies an upstream `finish_reason`/`stop_reason` value, keeping the
    /// verbatim spelling for the diagnostic.
    ///
    /// `None` (no finish reason was ever seen) and any unrecognized spelling
    /// both select [`FlushCause::Absent`]: the conservative direction, because
    /// `Absent` is the arm that keeps a cut retryable.
    #[must_use]
    pub fn from_finish_reason(reason: Option<&str>) -> Self {
        let cause = match reason {
            Some("tool_calls" | "tool_use") => FlushCause::Completed,
            Some("length" | "max_tokens") => FlushCause::Length,
            _ => FlushCause::Absent,
        };
        Self {
            cause,
            spelling: reason.map(str::to_owned),
        }
    }

    /// A block that closed normally with no reason reported: the model really
    /// emitted it, so malformed arguments are its own output.
    #[must_use]
    pub fn completed_block() -> Self {
        Self {
            cause: FlushCause::Completed,
            spelling: None,
        }
    }

    /// The spelling carried into the error's diagnostic: the upstream's own
    /// when it sent one, else the explicit `"<absent>"` marker.
    #[must_use]
    pub fn diagnostic_spelling(&self) -> &str {
        self.spelling.as_deref().unwrap_or("<absent>")
    }
}

impl FlushCause {
    /// Classifies an upstream `finish_reason` string, discarding the spelling.
    ///
    /// Used where only the verdict matters (a block that closed normally).
    /// [`FlushedSignal::from_finish_reason`] is the diagnostic-carrying form.
    #[must_use]
    pub fn from_finish_reason(reason: Option<&str>) -> Self {
        FlushedSignal::from_finish_reason(reason).cause
    }
}

/// Decides which error an incomplete tool-call argument payload produces.
///
/// `tool` names the call for the diagnostic; `signal` is the stream's
/// termination signal (classification + the upstream's own spelling);
/// `detail` is the underlying `serde_json` error.
///
/// Returns [`ProviderError::BadFrame`] only for [`FlushCause::Completed`];
/// the other two arms are cuts and yield
/// [`ProviderError::TruncatedToolArguments`] (retryable). The diagnostic
/// quotes the VERBATIM upstream spelling, so an operator grepping for the
/// vendor's term (`max_tokens`) finds it.
#[must_use]
pub fn verdict(tool: &str, signal: &FlushedSignal, detail: &str) -> ProviderError {
    match signal.cause {
        FlushCause::Completed => ProviderError::BadFrame(format!(
            "tool `{tool}` arguments are not valid JSON after a completed tool call: {detail}"
        )),
        FlushCause::Length | FlushCause::Absent => ProviderError::TruncatedToolArguments {
            tool: tool.to_owned(),
            finish_reason: signal.diagnostic_spelling().to_owned(),
            detail: detail.to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{FlushCause, FlushedSignal, verdict};
    use crate::backoff::is_retryable;
    use crate::error::ProviderError;

    #[test]
    fn test_truncated_tool_arguments_is_retryable() {
        // The whole point of the split: a cut is repaired by replaying the
        // same request, so the retry predicates must say so.
        for spelling in ["length", "max_tokens", "stop", ""] {
            let reason = (!spelling.is_empty()).then_some(spelling);
            let signal = FlushedSignal::from_finish_reason(reason);
            assert_ne!(signal.cause, FlushCause::Completed, "{spelling}");
            let error = verdict("report_findings", &signal, "expected `,` or `}`");
            assert!(
                matches!(error, ProviderError::TruncatedToolArguments { .. }),
                "{spelling} must be a truncation, got {error:?}"
            );
            assert!(
                is_retryable(&error),
                "{spelling} truncation must be retryable"
            );
        }
    }

    #[test]
    fn test_truncation_is_not_counted_toward_the_breaker() {
        // Retryable but deterministic: an oversized payload must not open the
        // circuit for the whole session (the PromptTooLong/RequestTooLarge
        // precedent).
        let signal = FlushedSignal::from_finish_reason(Some("length"));
        let error = verdict("report_findings", &signal, "expected `,`");
        assert!(is_retryable(&error));
        assert!(
            !crate::backoff::counts_toward_breaker(&error),
            "a deterministic cut must not count as upstream unhealthiness"
        );
        // The genuine upstream-unhealthy classes still count.
        assert!(crate::backoff::counts_toward_breaker(
            &ProviderError::RateLimited {
                status: 429,
                message: "slow down".to_owned(),
            }
        ));
        // 502/504/500 are the retryable 5xx family; 503 is RateLimited's
        // sibling and is exercised through its own variant below.
        assert!(crate::backoff::counts_toward_breaker(
            &ProviderError::Upstream {
                status: 502,
                message: "bad gateway".to_owned(),
            }
        ));
    }

    #[test]
    fn test_diagnostic_preserves_the_upstream_spelling() {
        // An Anthropic cut says `max_tokens`; the message must say so rather
        // than rewriting it to the OpenAI term.
        let signal = FlushedSignal::from_finish_reason(Some("max_tokens"));
        let error = verdict("report_findings", &signal, "expected `,`");
        let rendered = error.to_string();
        assert!(
            rendered.contains("max_tokens"),
            "the vendor spelling survives: {rendered}"
        );
        assert!(
            !rendered.contains("finish_reason: length"),
            "no rewrite to the other wire's term: {rendered}"
        );
        // No finish reason at all still gets an explicit marker.
        let absent = FlushedSignal::from_finish_reason(None);
        let error = verdict("report_findings", &absent, "expected `,`");
        assert!(error.to_string().contains("<absent>"));
    }

    #[test]
    fn test_malformed_tool_arguments_with_tool_calls_finish_is_bad_frame() {
        // The model completed its tool call and still produced bad JSON:
        // replaying the request reproduces it, so it stays permanent.
        let signal = FlushedSignal::from_finish_reason(Some("tool_calls"));
        let error = verdict("report_findings", &signal, "expected `,`");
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
    fn test_flushed_signal_diagnostic_spelling() {
        // The spelling is the upstream's own; only "no reason at all" gets a
        // synthesized marker.
        assert_eq!(
            FlushedSignal::from_finish_reason(Some("tool_calls")).diagnostic_spelling(),
            "tool_calls"
        );
        assert_eq!(
            FlushedSignal::from_finish_reason(Some("max_tokens")).diagnostic_spelling(),
            "max_tokens"
        );
        assert_eq!(
            FlushedSignal::from_finish_reason(None).diagnostic_spelling(),
            "<absent>"
        );
    }
}
