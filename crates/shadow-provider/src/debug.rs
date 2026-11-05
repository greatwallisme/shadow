//! Provider-side debug reporting (REQ-SHADOW-DEBUG).
//!
//! Adapters report a redacted request summary before dispatch, a response
//! summary when the terminal usage chunk arrives, and a retry decision at every
//! backoff step — all through the ONE `shadow-debug` sink the host installed.
//! There is no provider-local sink type: a second implementation would drift
//! from the one that owns the file, the socket and the bounds.
//!
//! `report` runs the builder ONLY when the sink emits traces, so an unarmed
//! session never serializes a request body.

use std::pin::Pin;
use std::task::{Context, Poll};

use futures::Stream;
use shadow_debug::{DebugEvent, DebugLevel, SinkHandle};
use shadow_protocol::{DebugChannel, strip_sensitive_leaves};

use crate::ProviderError;
use crate::provider::{ChatRequest, ProviderChunk, Streaming};

/// The provider's debug sink: the `shadow-debug` handle, re-exported so
/// adapters name one type.
pub type DebugSink = SinkHandle;

/// Fires `build()`'s report at the sink, and ONLY when the sink emits traces.
///
/// The closure is the point: without a sink (or at `silent`) the builder never
/// runs — building a request report is the expensive half (a whole-request
/// serialization).
pub fn report<R: shadow_debug::DebugReport>(
    sink: &Option<SinkHandle>,
    build: impl FnOnce(DebugLevel) -> R,
) {
    let Some(sink) = sink.as_deref().filter(|sink| sink.is_armed()) else {
        return;
    };
    // The build receives the armed level: the request row needs it to decide
    // whether the physical payload belongs in the message (`verbose` only).
    // `DebugReport::report` projects the typed report onto the wire row.
    let report: DebugEvent =
        shadow_debug::DebugReport::report(&build(shadow_debug::DebugSink::level(sink)));
    sink.emit(report);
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

/// The request summary (contract 191): model, message and tool counts and,
/// at `verbose` only, the FULL body field-stripped through the
/// shadow-protocol single source — a credential-shaped FIELD (neither name nor
/// value) inside tool schemas never reaches the trace.
///
/// The body is built INSIDE the `verbose` arm. Serializing the whole history
/// and tool schema is the expensive half of this report, and at `trace` the
/// result used to be thrown away immediately — the exact cost the lazy
/// `report` builder exists to avoid (and `--debug` raises a session to
/// `trace`, so the default armed session paid it on every dispatch).
#[must_use]
pub fn request_report(request: &ChatRequest, level: DebugLevel) -> DebugEvent {
    // PN-5 (batch 4c2, third-party review): the raw body serialized every
    // image's full base64 into the trace — a multi-megabyte line per image
    // turn, and a face contradicting the contract-181 red line (image
    // bytes never leave the request path in byte form). Image parts
    // project as counted placeholders before the sensitive-leaf strip;
    // everything else keeps the full body.
    let body = if level == DebugLevel::Verbose {
        let mut value = serde_json::to_value(request).unwrap_or_else(|_| serde_json::json!({}));
        scrub_trace_images(&mut value);
        format!(" body={}", strip_sensitive_leaves(&value))
    } else {
        String::new()
    };
    let event = DebugEvent::new(
        DebugChannel::Provider,
        format!(
            "request model={} messages={} tools={}{body}",
            request.model,
            request.messages.len(),
            request.tools.as_ref().map_or(0, Vec::len),
        ),
    )
    .field("model", &request.model)
    .field("messages", request.messages.len())
    .field("tools", request.tools.as_ref().map_or(0, Vec::len));
    // REQ-SHADOW-050: the conversation identity is transport metadata (never
    // serialized into the body), so this field is the only place an operator
    // can confirm WHICH session header value a dispatch carried when an
    // upstream routes or throttles by it.
    match request.session_id.as_deref() {
        Some(session_id) => event.field("session", session_id),
        None => event.field("session", "none"),
    }
}

/// The response summary (contract 191): the terminal usage chunk's counts.
#[must_use]
pub fn response_report(
    prompt_cache_hit_tokens: u64,
    prompt_cache_miss_tokens: u64,
    completion_tokens: u64,
) -> DebugEvent {
    DebugEvent::new(
        DebugChannel::Provider,
        format!(
            "response hit={prompt_cache_hit_tokens} miss={prompt_cache_miss_tokens} \
             completion={completion_tokens}"
        ),
    )
    .field("cache_hit", prompt_cache_hit_tokens)
    .field("cache_miss", prompt_cache_miss_tokens)
    .field("completion", completion_tokens)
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
) -> DebugEvent {
    let detail = error.map_or_else(String::new, |e| format!(" error={e}"));
    DebugEvent::new(
        DebugChannel::Provider,
        format!("warmup status={status:?}{detail}"),
    )
    .field("status", format!("{status:?}"))
}

/// Wraps a provider stream, reporting the terminal usage chunk through the
/// sink (contract 191). Pass-through otherwise — chunk order and contents
/// are unchanged, and an unattached sink returns the inner stream verbatim
/// (zero wrapper cost).
pub(crate) struct ReportingStream {
    inner: Streaming,
    sink: Option<SinkHandle>,
}

impl ReportingStream {
    /// Boxes the reporting wrapper around `inner`, or returns `inner`
    /// verbatim when no sink is attached.
    #[must_use]
    pub fn box_stream(inner: Streaming, sink: Option<SinkHandle>) -> Streaming {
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
                report(&self.sink, |_level| {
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
    use shadow_debug::{BroadcastSink, DebugLevel, SinkHandle};
    use shadow_protocol::DebugChannel;

    use super::{request_report, response_report};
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
            session_id: None,
        }
    }

    /// The recording face is `shadow-debug`'s broadcast sink — a test double
    /// implemented here would be exactly the second sink implementation the
    /// contract forbids.
    fn recording_sink() -> (
        SinkHandle,
        tokio::sync::broadcast::Receiver<shadow_debug::DebugEvent>,
    ) {
        let sink = BroadcastSink::new(DebugLevel::Trace, 64);
        let rx = sink.subscribe();
        (std::sync::Arc::new(sink), rx)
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
            session_id: None,
        };
        let report = request_report(&request, DebugLevel::Verbose);
        assert!(
            !report.message().contains("QUJD"),
            "the base64 never reaches the trace"
        );
        assert!(
            report.message().contains("image/png"),
            "the media type and size survive as the placeholder: {:?}",
            report.message().chars().take(400).collect::<String>()
        );
    }

    #[test]
    fn test_request_report_carries_the_conversation_identity() {
        // REQ-SHADOW-050: the session id is transport metadata and never
        // reaches the serialized body, so this field is the operator's only
        // way to see which routing identity a dispatch used — and the only
        // way to notice an internal one-shot request that lost it.
        let mut request = request_with_secret_tool();
        request.session_id = Some("sess-debug".to_owned());
        let report = request_report(&request, DebugLevel::Trace);
        let session = report
            .fields()
            .iter()
            .find(|field| field.key == "session")
            .map(|field| field.value.clone());
        assert_eq!(session.as_deref(), Some("sess-debug"));
        request.session_id = None;
        let report = request_report(&request, DebugLevel::Trace);
        let session = report
            .fields()
            .iter()
            .find(|field| field.key == "session")
            .map(|field| field.value.clone());
        assert_eq!(
            session.as_deref(),
            Some("none"),
            "an absent identity is stated, never omitted"
        );
    }

    #[test]
    fn test_request_report_strips_and_counts() {
        // Contract 191: the request trace names the model and the message
        // count, and credential-shaped FIELDS are stripped wholesale —
        // neither the sensitive leaf name nor its value reaches the message.
        let report = request_report(&request_with_secret_tool(), DebugLevel::Trace);
        assert_eq!(report.channel(), DebugChannel::Provider);
        assert!(report.message().contains("model=deepseek-v4-flash"));
        assert!(report.message().contains("messages=1"));
        assert!(report.message().contains("tools=1"));
        assert!(
            !report.message().contains("api_key"),
            "the sensitive field name must not appear: {report:?}"
        );
    }

    #[test]
    fn test_response_report_shape() {
        let report = response_report(10, 5, 7);
        assert_eq!(report.channel(), DebugChannel::Provider);
        assert_eq!(report.message(), "response hit=10 miss=5 completion=7");
        let keys: Vec<&str> = report
            .fields()
            .iter()
            .map(|field| field.key.as_str())
            .collect();
        assert_eq!(keys, ["cache_hit", "cache_miss", "completion"]);
    }

    #[test]
    fn test_warmup_report_shape() {
        // Review 2026-09-25 PR-2/PR-10: the warm-up outcome report names the
        // status and, on failure, carries the provider error — the diagnostic
        // face a rejected pre-write reaches the `--debug` panel through.
        let report = super::warmup_report(crate::anthropic::WarmupStatus::Warmed, None);
        assert_eq!(report.channel(), DebugChannel::Provider);
        assert_eq!(report.message(), "warmup status=Warmed");
        let failed = super::warmup_report(
            crate::anthropic::WarmupStatus::Failed,
            Some(&crate::ProviderError::Auth(
                "no API key configured".to_owned(),
            )),
        );
        assert!(failed.message().contains("status=Failed"), "{failed:?}");
        assert!(failed.message().contains("error="), "{failed:?}");
    }

    #[test]
    fn test_report_never_runs_builder_without_sink() {
        // With no sink attached the builder must never run — the eager-call
        // shape serialized the WHOLE request body on every dispatch.
        let mut built = false;
        super::report(&None, |level| {
            built = true;
            request_report(&request_with_secret_tool(), level)
        });
        assert!(!built, "the builder must not run without a sink");
    }

    #[test]
    fn test_request_body_is_verbose_only() {
        // The level vocabulary's second half: `trace` carries the counts,
        // `verbose` adds the physical payload. Without this, a trace-level
        // session pays a whole-request serialization for a body the summary
        // already duplicates.
        let request = request_with_secret_tool();
        let trace = super::request_report(&request, DebugLevel::Trace);
        assert!(
            !trace.message().contains("body="),
            "trace carries counts only: {trace:?}"
        );
        let verbose = super::request_report(&request, DebugLevel::Verbose);
        assert!(
            verbose.message().contains("body="),
            "verbose carries the payload: {verbose:?}"
        );
        assert!(
            !verbose.message().contains("api_key"),
            "the payload is still redacted: {verbose:?}"
        );
    }

    #[test]
    fn test_report_never_runs_builder_at_silent() {
        // An installed-but-silent sink is the default session shape: the
        // builder must not run there either (one virtual call, no allocation).
        let sink = std::sync::Arc::new(BroadcastSink::new(DebugLevel::Silent, 8));
        let mut built = false;
        super::report(&Some(sink), |level| {
            built = true;
            request_report(&request_with_secret_tool(), level)
        });
        assert!(!built, "silent never builds a request body");
    }

    #[test]
    fn test_report_reaches_an_armed_sink() {
        let (sink, mut rx) = recording_sink();
        super::report(&Some(sink), |_level| response_report(1, 2, 3));
        let row = rx.try_recv().expect("the row reaches the sink");
        assert_eq!(row.channel(), DebugChannel::Provider);
        assert!(row.message().contains("hit=1"));
    }
}
