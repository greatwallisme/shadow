//! Debug reporting sink (contract 191): the `--debug` surface's provider
//! side. Adapters report a redacted request summary before dispatch, a
//! response summary when the terminal usage chunk arrives, and a retry
//! decision at every backoff step — all through one sink, all redacted
//! through the shadow-protocol single source. No sink attached (the default
//! no-`--debug` assembly) makes every report a no-op that never even runs
//! the report builder.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use futures::Stream;
use shadow_protocol::{
    DEBUG_CATEGORY_PROVIDER_REQUEST, DEBUG_CATEGORY_PROVIDER_RESPONSE,
    DEBUG_CATEGORY_PROVIDER_WARMUP, strip_sensitive_leaves,
};

use crate::ProviderError;
use crate::provider::{ChatRequest, ProviderChunk, Streaming};

/// One debug trace report handed to a [`DebugSink`]: a category from the
/// `shadow_protocol::DEBUG_CATEGORY_*` vocabulary plus the redacted summary
/// line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugTraceReport {
    /// The reporting surface (`provider_request` / `provider_response` /
    /// `retry_backoff` / ...).
    pub category: &'static str,
    /// The redacted, human-readable summary.
    pub message: String,
}

/// The adapter-side debug sink (contract 191): a shared closure the CLI
/// installs to forward reports onto the live event bus. Constructor
/// injection only — the `Provider` trait shape is unchanged. A newtype
/// over the closure so the adapters' derived `Debug` never renders the
/// callable (M-PUBLIC-DEBUG: the sink is an opaque handle).
#[derive(Clone)]
pub struct DebugSink(Arc<dyn Fn(DebugTraceReport) + Send + Sync>);

impl DebugSink {
    /// Builds a sink from a forwarding closure.
    pub fn new(forward: impl Fn(DebugTraceReport) + Send + Sync + 'static) -> Self {
        Self(Arc::new(forward))
    }

    fn fire(&self, report: DebugTraceReport) {
        (self.0)(report);
    }
}

impl std::fmt::Debug for DebugSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DebugSink(..)")
    }
}

/// Fires `build()`'s report at the sink when one is attached; NEVER runs
/// the builder otherwise (the default no-`--debug` assembly attaches none,
/// so the summaries cost nothing to skip — building them is the expensive
/// half: a whole-request serialization for [`request_report`]). Callers
/// pass the builder as a closure, not a pre-built report.
pub fn report<F: FnOnce() -> DebugTraceReport>(sink: &Option<DebugSink>, build: F) {
    if let Some(sink) = sink {
        sink.fire(build());
    }
}

/// Replaces serialized image parts with byte-count placeholders, in place
/// (PN-5): the trace keeps the STRUCTURE (a message carried an image, its
/// media type and its length) without carrying the megabytes.
fn scrub_trace_images(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            for (key, inner) in map.iter_mut() {
                if key == "content_parts" {
                    if let Some(parts) = inner.as_array_mut() {
                        for part in parts.iter_mut() {
                            if let Some(data) = part.get("data").and_then(Value::as_str) {
                                let media = part
                                    .get("media_type")
                                    .and_then(Value::as_str)
                                    .unwrap_or("unknown");
                                *part = serde_json::json!({
                                    "image": format!("{media} ({} base64 chars, bytes omitted from the trace)", data.len())
                                });
                            }
                        }
                    }
                } else {
                    scrub_trace_images(inner);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub_trace_images),
        _ => {}
    }
}

/// The request summary (contract 191): model, message and tool counts and
/// the FULL body, field-stripped through the shadow-protocol single source
/// — a credential-shaped FIELD (neither name nor value) inside tool schemas
/// never reaches the trace.
#[must_use]
pub fn request_report(request: &ChatRequest) -> DebugTraceReport {
    // PN-5 (batch 4c2, third-party review): the raw body serialized every
    // image's full base64 into the trace — a multi-megabyte line per image
    // turn, and a face contradicting the contract-181 red line (image
    // bytes never leave the request path in byte form). Image parts
    // project as counted placeholders before the sensitive-leaf strip;
    // everything else keeps the full body.
    let mut value = serde_json::to_value(request).unwrap_or_else(|_| serde_json::json!({}));
    scrub_trace_images(&mut value);
    let body = strip_sensitive_leaves(&value).to_string();
    DebugTraceReport {
        category: DEBUG_CATEGORY_PROVIDER_REQUEST,
        message: format!(
            "request model={} messages={} tools={} body={body}",
            request.model,
            request.messages.len(),
            request.tools.as_ref().map_or(0, Vec::len),
        ),
    }
}

/// The response summary (contract 191): the terminal usage chunk's counts.
#[must_use]
pub fn response_report(
    prompt_cache_hit_tokens: u64,
    prompt_cache_miss_tokens: u64,
    completion_tokens: u64,
) -> DebugTraceReport {
    DebugTraceReport {
        category: DEBUG_CATEGORY_PROVIDER_RESPONSE,
        message: format!(
            "response hit={prompt_cache_hit_tokens} miss={prompt_cache_miss_tokens} \
             completion={completion_tokens}"
        ),
    }
}

/// The warm-up outcome summary (review 2026-09-25 PR-2/PR-10): the anthropic
/// pre-write's terminal status — sourced through the public
/// [`crate::anthropic::AnthropicProvider::warmup_status`] observability face,
/// which is its production consumer — plus the provider error when the
/// attempt failed.
#[must_use]
pub fn warmup_report(
    status: crate::anthropic::WarmupStatus,
    error: Option<&ProviderError>,
) -> DebugTraceReport {
    let detail = error.map_or_else(String::new, |e| format!(" error={e}"));
    DebugTraceReport {
        category: DEBUG_CATEGORY_PROVIDER_WARMUP,
        message: format!("warmup status={status:?}{detail}"),
    }
}

/// Wraps a provider stream, reporting the terminal usage chunk through the
/// sink (contract 191). Pass-through otherwise — chunk order and contents
/// are unchanged, and an unattached sink returns the inner stream verbatim
/// (zero wrapper cost).
pub(crate) struct ReportingStream {
    inner: Streaming,
    sink: Option<DebugSink>,
}

impl ReportingStream {
    /// Boxes the reporting wrapper around `inner`, or returns `inner`
    /// verbatim when no sink is attached.
    #[must_use]
    pub fn box_stream(inner: Streaming, sink: Option<DebugSink>) -> Streaming {
        if sink.is_none() {
            return inner;
        }
        Box::pin(Self { inner, sink })
    }
}

impl Stream for ReportingStream {
    type Item = Result<ProviderChunk, ProviderError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.inner.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(
                chunk @ ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                    completion_tokens,
                },
            ))) => {
                report(&self.sink, || {
                    response_report(
                        prompt_cache_hit_tokens,
                        prompt_cache_miss_tokens,
                        completion_tokens,
                    )
                });
                Poll::Ready(Some(Ok(chunk)))
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use shadow_protocol::{
        DEBUG_CATEGORY_PROVIDER_REQUEST, DEBUG_CATEGORY_PROVIDER_RESPONSE,
        DEBUG_CATEGORY_PROVIDER_WARMUP,
    };

    use super::{DebugTraceReport, request_report, response_report};
    use crate::provider::{ChatMessage, ChatRequest};

    fn request_with_secret_tool() -> ChatRequest {
        ChatRequest {
            model: "deepseek-v4-flash".to_owned(),
            messages: vec![ChatMessage::text("user", "hi")],
            tools: Some(vec![serde_json::json!({
                "name": "t",
                "parameters": { "properties": { "api_key": { "type": "string" } } }
            })]),
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
        }
    }

    #[test]
    fn test_request_report_omits_image_bytes() {
        // Batch 4c2 (third-party review PN-5): the trace used to carry the
        // FULL request body — every image's base64 included, a
        // multi-megabyte line per image turn and a face contradicting the
        // contract-181 red line. Image parts project as counted
        // placeholders; the base64 never reaches the message.
        let image = crate::provider::ContentPart::Image {
            media_type: "image/png".to_owned(),
            data: "QUJD".repeat(1000),
            width: Some(64),
            height: Some(64),
        };
        let request = ChatRequest {
            model: "deepseek-v4-flash".to_owned(),
            messages: vec![ChatMessage {
                content_parts: Some(vec![
                    crate::provider::ContentPart::Text {
                        text: "look".to_owned(),
                    },
                    image,
                ]),
                ..ChatMessage::text("user", "look")
            }],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
        };
        let report = request_report(&request);
        assert!(
            !report.message.contains("QUJD"),
            "the base64 never reaches the trace"
        );
        assert!(
            report.message.contains("image/png"),
            "the media type and size survive as the placeholder: {:?}",
            report.message.chars().take(400).collect::<String>()
        );
    }

    #[test]
    fn test_request_report_strips_and_counts() {
        // Contract 191: the request trace names the model and the message
        // count, and credential-shaped FIELDS are stripped wholesale —
        // neither the sensitive leaf name nor its value reaches the message.
        let report = request_report(&request_with_secret_tool());
        assert_eq!(report.category, DEBUG_CATEGORY_PROVIDER_REQUEST);
        assert!(report.message.contains("model=deepseek-v4-flash"));
        assert!(report.message.contains("messages=1"));
        assert!(report.message.contains("tools=1"));
        assert!(
            !report.message.contains("api_key"),
            "the sensitive field name must not appear: {report:?}"
        );
    }

    #[test]
    fn test_response_report_shape() {
        let report = response_report(10, 5, 7);
        assert_eq!(report.category, DEBUG_CATEGORY_PROVIDER_RESPONSE);
        assert_eq!(report.message, "response hit=10 miss=5 completion=7");
    }

    #[test]
    fn test_warmup_report_shape() {
        // Review 2026-09-25 PR-2/PR-10: the warm-up outcome report names the
        // status and, on failure, carries the provider error — the diagnostic
        // face a rejected pre-write reaches the `--debug` panel through.
        let report = super::warmup_report(crate::anthropic::WarmupStatus::Warmed, None);
        assert_eq!(report.category, DEBUG_CATEGORY_PROVIDER_WARMUP);
        assert_eq!(report.message, "warmup status=Warmed");
        let failed = super::warmup_report(
            crate::anthropic::WarmupStatus::Failed,
            Some(&crate::ProviderError::Auth(
                "no API key configured".to_owned(),
            )),
        );
        assert!(failed.message.contains("status=Failed"), "{failed:?}");
        assert!(failed.message.contains("error="), "{failed:?}");
    }

    #[test]
    fn test_report_takes_static_category() {
        // The category travels as &'static str: the wire vocabulary cannot
        // be forged by a caller-owned String.
        let report = DebugTraceReport {
            category: DEBUG_CATEGORY_PROVIDER_REQUEST,
            message: String::new(),
        };
        assert_eq!(report.category, "provider_request");
    }

    #[test]
    fn test_report_never_runs_builder_without_sink() {
        // Contract 191 review fix: with no sink attached the builder must
        // never run — the eager-call shape serialized the WHOLE request
        // body on every no-`--debug` dispatch and threw it away.
        let mut built = false;
        super::report(&None, || {
            built = true;
            DebugTraceReport {
                category: DEBUG_CATEGORY_PROVIDER_REQUEST,
                message: String::new(),
            }
        });
        assert!(!built, "the builder must not run without a sink");
    }
}
