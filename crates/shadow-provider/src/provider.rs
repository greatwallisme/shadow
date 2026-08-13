//! The [`Provider`] abstraction the agent core depends on.
//!
//! Contract 002 requires the core loop to depend only on this trait and
//! [`crate::capability::ProviderCapability`] — never on a vendor HTTP client.

use std::pin::Pin;

use futures::Stream;
use futures::future::BoxFuture;
use serde::Serialize;

use crate::capability::ProviderCapability;
use crate::error::ProviderError;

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
    /// Associates a `role: "tool"` message with the assistant call it answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Present only on assistant messages that request tool invocations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
}

impl ChatMessage {
    /// A plain text message (user / assistant / system).
    #[must_use]
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: Some(content.into()),
            tool_call_id: None,
            tool_calls: None,
        }
    }

    /// An assistant message announcing tool invocations.
    #[must_use]
    pub fn assistant_tool_calls(text: Option<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: "assistant".to_owned(),
            content: text,
            tool_call_id: None,
            tool_calls: Some(tool_calls),
        }
    }

    /// A tool-result message answering a specific assistant call.
    #[must_use]
    pub fn tool_result(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: "tool".to_owned(),
            content: Some(content.into()),
            tool_call_id: Some(call_id.into()),
            tool_calls: None,
        }
    }
}

/// A tool invocation requested by an assistant message.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolCall {
    pub id: String,
    pub function: ToolCallFunction,
}

/// The function reference inside a [`ToolCall`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ToolCallFunction {
    pub name: String,
    pub arguments: serde_json::Value,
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
}

/// A chunk emitted by a provider stream.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderChunk {
    /// A piece of assistant text.
    Text { text: String },
    /// The model requested a tool invocation.
    ToolCall {
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
    /// Terminal chunk carrying cache hit/miss usage counts.
    Usage {
        prompt_cache_hit_tokens: u64,
        prompt_cache_miss_tokens: u64,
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

    /// Streams a chat completion.
    ///
    /// # Errors
    ///
    /// Returns an error before any chunk is yielded when the request cannot be
    /// dispatched (auth, retries exhausted, circuit open).
    fn stream_chat(&self, request: ChatRequest) -> BoxFuture<'_, Result<Streaming, ProviderError>>;
}

/// Builds a pinned, `Send` future for a provider stream implementation.
pub fn stream_future(
    fut: impl std::future::Future<Output = Result<Streaming, ProviderError>> + Send + 'static,
) -> BoxFuture<'static, Result<Streaming, ProviderError>> {
    Box::pin(fut)
}
