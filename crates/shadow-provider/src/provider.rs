//! The [`Provider`] abstraction the agent core depends on.
//!
//! Contract 002 requires the core loop to depend only on this trait and
//! [`crate::capability::ProviderCapability`] — never on a vendor HTTP client.

use std::fmt::Write as _;
use std::pin::Pin;

use futures::Stream;
use futures::future::BoxFuture;
use serde::Serialize;

use crate::capability::ProviderCapability;
use crate::error::ProviderError;

/// One multimodal content part of a [`ChatMessage`] (contract 181).
///
/// A message is EITHER plain text (`content: Option<String>`) OR carries
/// `content_parts` — the two faces are mutually exclusive and both are
/// `skip_serializing_if`-guarded, so a plain-text message serializes to
/// exactly the same bytes as before contract 181.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    /// A plain text segment.
    Text {
        /// The text body.
        text: String,
    },
    /// A base64-encoded image (contract 181). The bytes entered the message
    /// history already downscaled/downgraded by the tool layer; history is
    /// immutable afterwards (contracts 005/044). `width`/`height` carry the
    /// DISPLAYED pixel dimensions for the ctx estimator's vision formula
    /// (contract 181 revision: `(w×h)/750`) — they are internal metadata,
    /// never serialized (the wire image block is media_type + data only).
    Image {
        /// IANA media type (`image/png`, `image/jpeg`, `image/gif`,
        /// `image/webp` — the wire vocabulary CC's tool_result uses).
        media_type: String,
        /// Raw base64 (no `data:` prefix — the adapters add their wire form).
        data: String,
        /// Displayed pixel width, when known (contract 181 revision).
        #[serde(skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        /// Displayed pixel height, when known (contract 181 revision).
        #[serde(skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
    },
}

impl ContentPart {
    /// The text body of a [`ContentPart::Text`], if this is one.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            Self::Image { .. } => None,
        }
    }

    /// The image fields, if this is an [`ContentPart::Image`].
    #[must_use]
    pub const fn as_image(&self) -> Option<(&str, &str)> {
        match self {
            Self::Text { .. } => None,
            Self::Image {
                media_type, data, ..
            } => Some((media_type.as_str(), data.as_str())),
        }
    }

    /// The displayed `(width, height)` of an image part, when both are
    /// known (contract 181 revision). `None` for text parts and for
    /// images whose dimensions were never resolved.
    #[must_use]
    pub const fn as_image_dimensions(&self) -> Option<(u32, u32)> {
        match (self,) {
            (Self::Image {
                width: Some(width),
                height: Some(height),
                ..
            },) => Some((*width, *height)),
            _ => None,
        }
    }
}

/// A chat message in OpenAI-compatible request shape.
///
/// `content` is optional because assistant messages that carry `tool_calls`
/// must omit content, and tool messages must pair a `tool_call_id` with the
/// result (contract 002 tool loop).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Multimodal content parts (contract 181). Mutually exclusive with
    /// `content`: a message carries EITHER the plain-text face OR parts.
    /// Omitted from the wire when absent, so every pre-181 serialization
    /// (DeepSeek bodies, plain sessions, the SDK fixture surface) stays
    /// byte-identical.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_parts: Option<Vec<ContentPart>>,
    /// Associates a `role: "tool"` message with the assistant call it answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Present only on assistant messages that request tool invocations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    /// DeepSeek thinking-mode chain of thought replayed on assistant
    /// tool-call messages (official thinking-mode contract: required on all
    /// follow-up requests after a tool round, else the API returns 400).
    /// Never set on plain rounds; omitted from the wire when absent so
    /// existing request bytes stay identical (contract 136).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
}

/// Serializes one message onto the Chat-Completions wire and strips the
/// core model's internal carrier (`content_parts`) — the SINGLE skeleton
/// both adapters project over (contract 181: zero internal fields on the
/// wire). The per-provider PARTS projection (openai's image split,
/// deepseek's text-only reduction) stays local to each adapter; a future
/// internal field added to [`ChatMessage`] strips here once, not once per
/// adapter copy.
#[must_use]
pub fn wire_message_base(message: &ChatMessage) -> serde_json::Value {
    // PN-8 (batch 4c2, third-party review): the former
    // `unwrap_or_else(|_| json!({}))` silently dropped the whole message
    // from the request on a serialization failure — a request that LOOKED
    // well-formed and quietly lost a turn. `ChatMessage` is plain data
    // (strings, integers, options) and cannot fail to serialize; if that
    // invariant ever breaks, the loud panic at the message-build face is
    // the honest failure, not an empty object on the wire.
    let mut value = serde_json::to_value(message)
        .expect("ChatMessage serializes: plain data, no fallible fields");
    if let Some(object) = value.as_object_mut() {
        object.remove("content_parts");
    }
    value
}

impl ChatMessage {
    /// A plain text message (user / assistant / system).
    #[must_use]
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: Some(content.into()),
            content_parts: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
        }
    }

    /// A user message carrying multimodal content parts (contract 181).
    ///
    /// The parts become the message's whole content face: `content` stays
    /// `None` so the two faces remain mutually exclusive.
    #[must_use]
    pub fn user_parts(parts: Vec<ContentPart>) -> Self {
        Self {
            role: "user".to_owned(),
            content: None,
            content_parts: Some(parts),
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
        }
    }

    /// An assistant message announcing tool invocations.
    #[must_use]
    pub fn assistant_tool_calls(text: Option<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: "assistant".to_owned(),
            content: text,
            content_parts: None,
            tool_call_id: None,
            tool_calls: Some(tool_calls),
            reasoning_content: None,
        }
    }

    /// A tool-result message answering a specific assistant call.
    #[must_use]
    pub fn tool_result(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_owned(),
            content: Some(content.into()),
            content_parts: None,
            tool_call_id: Some(call_id.into()),
            tool_calls: None,
            reasoning_content: None,
        }
    }

    /// A tool-result message carrying an image part alongside its text
    /// (contract 181). The tool layer has already downscaled/downgraded the
    /// image; the message enters history immutable.
    #[must_use]
    pub fn tool_result_parts(call_id: impl Into<String>, parts: Vec<ContentPart>) -> Self {
        Self {
            role: "tool".to_owned(),
            content: None,
            content_parts: Some(parts),
            tool_call_id: Some(call_id.into()),
            tool_calls: None,
            reasoning_content: None,
        }
    }

    /// The message's whole text content across BOTH faces: the plain-text
    /// face verbatim, the parts face with its `Text` segments joined and
    /// `Image` segments summarized. THE single read-side normalizer —
    /// consumers that need text (estimation, display, audit) read through
    /// this and never re-enumerate the faces.
    #[must_use]
    pub fn content_text(&self) -> String {
        match &self.content_parts {
            None => self.content.clone().unwrap_or_default(),
            Some(parts) => {
                let mut joined = String::new();
                for part in parts {
                    match part {
                        ContentPart::Text { text } => {
                            joined.push_str(text);
                        }
                        ContentPart::Image {
                            media_type, data, ..
                        } => {
                            let _ = write!(joined, "[image {media_type} {} bytes]", data.len());
                        }
                    }
                }
                joined
            }
        }
    }
}

/// A tool invocation requested by an assistant message.
///
/// The `type` discriminator and a JSON-encoded `arguments` string are required
/// by the OpenAI-compatible tool-call wire contract (the API rejects entries
/// that omit `type` or carry object arguments).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub r#type: String,
    pub function: ToolCallFunction,
}

/// The function reference inside a [`ToolCall`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolCallFunction {
    pub name: String,
    /// The JSON-encoded arguments string the API expects, e.g. `{"path":"a"}`.
    pub arguments: String,
}

/// A chat completion request.
///
/// Serialization order is fixed by the struct field order so the wire prefix is
/// byte-stable across turns (contract 005).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<serde_json::Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// Streaming is always on for shadow; the adapter emits a terminal usage
    /// chunk.
    #[serde(skip_serializing)]
    pub stream: bool,
    /// Anti-pollution flag (contract 027): when set, the request must not
    /// leave a cache write behind — the anthropic adapter places NO
    /// message-level marker at all (contract 190 root cause: the one-shot
    /// summary request drops the system prompt and sends no tools, and the
    /// Messages API renders the prefix as tools → system → messages, so the
    /// request diverges from the main cache entry at byte 0 and the old
    /// penultimate marker never produced a read hit — every summary paid
    /// the 1.25x write premium for a dead entry; uncached at 1x is strictly
    /// cheaper). One-shot internal requests (compaction summaries, memory
    /// extraction) are the intended setters; the wire shape is unchanged
    /// (never serialized), so this cannot break any byte-stable prefix.
    #[serde(skip_serializing)]
    pub skip_cache_write: bool,
    /// The stable conversation identity the adapters put into the configured
    /// session header (REQ-SHADOW-050). Transport metadata only: never
    /// serialized into the body and never part of the cache-prefix
    /// fingerprint. `None` means the request belongs to no conversation
    /// (no session header is sent).
    #[serde(skip_serializing)]
    pub session_id: Option<String>,
}

/// A chunk emitted by a provider stream.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderChunk {
    /// A piece of assistant text.
    Text { text: String },
    /// A piece of the model's chain of thought (DeepSeek thinking mode's
    /// `reasoning_content`). The core accumulates it for replay on the
    /// assistant tool-call message; it is never merged into visible text
    /// (contract 136).
    Reasoning { text: String },
    /// The model requested a tool invocation.
    ToolCall {
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
    /// Terminal chunk carrying the provider's real usage counts: cache
    /// hit/miss on the prompt side plus the completion (output) token count
    /// (contract 150 — the output count used to be dropped at the adapter
    /// boundary, leaving consumers to estimate from text deltas).
    Usage {
        prompt_cache_hit_tokens: u64,
        prompt_cache_miss_tokens: u64,
        completion_tokens: u64,
    },
}

/// An asynchronous stream of provider chunks.
pub type Streaming = Pin<Box<dyn Stream<Item = Result<ProviderChunk, ProviderError>> + Send>>;

/// Capability-driven chat provider.
///
/// Implementations must be cheaply cloneable/Arc-shareable and never log
/// credentials.
pub trait Provider: Send + Sync + std::fmt::Debug {
    /// The provider's immutable capability description.
    fn capability(&self) -> &ProviderCapability;

    /// The model name served by this provider.
    fn model(&self) -> &str;

    /// The provider adapter's stable identity (e.g. `deepseek`, `openai`,
    /// `anthropic`, `fixture`). Recorded on `EventKind::TurnStarted`
    /// so consumers see the real adapter rather than a fixed string
    /// (contract 044).
    fn name(&self) -> &'static str;

    /// Streams a chat completion.
    ///
    /// # Errors
    ///
    /// Returns an error before any chunk is yielded when the request cannot be
    /// dispatched (auth, retries exhausted, circuit open).
    fn stream_chat(&self, request: ChatRequest) -> BoxFuture<'_, Result<Streaming, ProviderError>>;

    /// Swaps the reasoning effort for the rest of the session (contract 182):
    /// the TUI `/effort` command's single write path. The next request the
    /// adapter builds carries the new level; nothing is persisted. The
    /// default is a deliberate no-op for adapters without an effort concept
    /// (the scripted fixture): the call has no behavior to change there.
    fn set_effort(&self, _effort: crate::effort::EffortLevel) {}

    /// Background prefix warm-up support (contract 228): the reload face
    /// calls this after a prompt-affecting reload so the next real turn
    /// finds a warm cache. Default: unsupported — the reload face skips
    /// the warm-up and its notice entirely.
    fn warm_up_supported(&self) -> bool {
        false
    }

    /// Runs the background warm-up. Only called when
    /// [`Provider::warm_up_supported`] returned true; the default no-op
    /// keeps non-warming implementors honest without an unreachable arm.
    fn warm_up<'a>(
        &'a self,
        _request: &'a ChatRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), ProviderError>> + Send + 'a>>
    {
        Box::pin(async { Ok(()) })
    }
}

/// Builds a pinned, `Send` future for a provider stream implementation.
pub fn stream_future(
    fut: impl std::future::Future<Output = Result<Streaming, ProviderError>> + Send + 'static,
) -> BoxFuture<'static, Result<Streaming, ProviderError>> {
    Box::pin(fut)
}

#[cfg(test)]
mod tests {
    use super::{ChatMessage, ToolCall, ToolCallFunction};

    #[test]
    fn test_assistant_tool_calls_wire_shape() {
        // The echo must carry `type: "function"` and string-encoded arguments
        // (OpenAI-compatible tool-call contract).
        let message = ChatMessage::assistant_tool_calls(
            None,
            vec![ToolCall {
                id: "call_1".to_owned(),
                r#type: "function".to_owned(),
                function: ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: "{\"path\":\"a.txt\"}".to_owned(),
                },
            }],
        );
        let json = serde_json::to_value(&message).expect("serializes");
        assert_eq!(json["role"], "assistant");
        assert!(json.get("content").is_none(), "content omitted when None");
        let call = &json["tool_calls"][0];
        assert_eq!(call["type"], "function");
        assert_eq!(call["id"], "call_1");
        assert_eq!(call["function"]["name"], "read");
        assert_eq!(
            call["function"]["arguments"], "{\"path\":\"a.txt\"}",
            "arguments must be a JSON string, not an object"
        );
    }

    #[test]
    fn test_tool_result_wire_shape() {
        let message = ChatMessage::tool_result("call_1", "ok");
        let json = serde_json::to_value(&message).expect("serializes");
        assert_eq!(json["role"], "tool");
        assert_eq!(json["tool_call_id"], "call_1");
        assert_eq!(json["content"], "ok");
    }

    #[test]
    fn test_chat_message_reasoning_content_wire_shape() {
        // An assistant tool-call message carrying the thinking-mode chain of
        // thought serializes it verbatim (contract 136: the replay field the
        // DeepSeek API requires after a tool round).
        let mut message = ChatMessage::assistant_tool_calls(None, Vec::new());
        message.reasoning_content = Some("chain of thought".to_owned());
        let json = serde_json::to_value(&message).expect("serializes");
        assert_eq!(json["reasoning_content"], "chain of thought");
    }

    #[test]
    fn test_chat_message_without_reasoning_omits_key() {
        // Absent reasoning must not introduce the key at all: every
        // non-thinking request keeps byte-identical serialization (contract
        // 136, cache-prefix discipline).
        let message = ChatMessage::assistant_tool_calls(None, Vec::new());
        let json = serde_json::to_value(&message).expect("serializes");
        assert!(
            json.get("reasoning_content").is_none(),
            "absent reasoning must be omitted: {json}"
        );
    }
}
