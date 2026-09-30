//! JSON-RPC 2.0 message types shared by all MCP transports (contract 012).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The JSON-RPC version string used by MCP.
pub const JSONRPC_VERSION: &str = "2.0";

/// MCP method: capability negotiation.
pub const METHOD_INITIALIZE: &str = "initialize";
/// MCP notification: handshake completion. The client MUST send it after the
/// `initialize` response and before any other request (MCP lifecycle).
pub const NOTIFICATION_INITIALIZED: &str = "notifications/initialized";
/// MCP method: enumerate the server's tools.
pub const METHOD_TOOLS_LIST: &str = "tools/list";
/// MCP method: invoke one tool.
pub const METHOD_TOOLS_CALL: &str = "tools/call";
/// MCP method: enumerate the server's resources (contract 226).
pub const METHOD_RESOURCES_LIST: &str = "resources/list";
/// MCP method: read one resource's contents (contract 226).
pub const METHOD_RESOURCES_READ: &str = "resources/read";
/// MCP method: enumerate the server's prompt templates (contract 226).
pub const METHOD_PROMPTS_LIST: &str = "prompts/list";
/// MCP method: render one prompt template (contract 226).
pub const METHOD_PROMPTS_GET: &str = "prompts/get";
/// MCP server-to-client method: enumerate the client's filesystem roots
/// (contract 226). The client answers it through the transport reverse
/// dispatcher, never by issuing it itself.
pub const METHOD_ROOTS_LIST: &str = "roots/list";
/// JSON-RPC standard error code: the method is not known to the responder.
pub const METHOD_NOT_FOUND_CODE: i64 = -32601;
/// JSON-RPC standard error code: the responder failed while serving a
/// well-formed request.
pub const INTERNAL_ERROR_CODE: i64 = -32603;

/// An outbound JSON-RPC request (never a notification: every request carries
/// an `id` the client awaits).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl RpcRequest {
    /// Builds a request with the fixed JSON-RPC version.
    #[must_use]
    pub fn new(id: u64, method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            method: method.into(),
            params,
        }
    }
}

/// An inbound JSON-RPC response.
#[derive(Debug, Clone, Deserialize)]
pub struct RpcResponse {
    pub jsonrpc: String,
    /// `null` when the message is a server-to-client notification (no id);
    /// transports skip those instead of treating them as malformed.
    #[serde(default)]
    pub id: Value,
    /// Present when the frame is a server-to-client REQUEST or notification
    /// (it carries a `method`) rather than a response — an id collision with
    /// a pending request must not misclassify it as "a response with no
    /// result" (contract 089). Transports route such frames to the reverse
    /// dispatcher, never into the pending-response table (contract 226).
    #[serde(default)]
    pub method: Option<String>,
    /// The server-to-client request's parameters. Only meaningful when
    /// `method` is present; responses never carry it.
    #[serde(default)]
    pub params: Option<Value>,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<RpcErrorBody>,
}

/// An outbound JSON-RPC notification: a message with a method and no `id`,
/// which the client does not await a response for (e.g.
/// `notifications/initialized` after the `initialize` response). A separate
/// type from [`RpcRequest`] — the request shape keeps its always-present id
/// (contract 078).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl RpcNotification {
    /// Builds a notification with the fixed JSON-RPC version.
    #[must_use]
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            method: method.into(),
            params,
        }
    }
}

/// The `error` object of a JSON-RPC response.
#[derive(Debug, Clone, Deserialize)]
pub struct RpcErrorBody {
    pub code: i64,
    pub message: String,
}

/// A tool advertised by an MCP server's `tools/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInfo {
    /// Tool name.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// The JSON schema for `arguments`.
    pub input_schema: Value,
}

/// A resource advertised by an MCP server's `resources/list` (contract 226).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceInfo {
    /// The resource URI.
    pub uri: String,
    /// Human-readable name.
    pub name: String,
    /// Human-readable description, when the server provides one.
    #[serde(default)]
    pub description: Option<String>,
    /// The MIME type, when the server declares one.
    #[serde(default)]
    pub mime_type: Option<String>,
}

/// One content entry of a `resources/read` result (contract 226). A server
/// returns text content inline, or binary content as base64 in `blob`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceContent {
    /// The resource URI this content belongs to.
    pub uri: String,
    /// The MIME type, when the server declares one.
    #[serde(default)]
    pub mime_type: Option<String>,
    /// The text content, when the resource is textual.
    #[serde(default)]
    pub text: Option<String>,
    /// The base64-encoded binary content, when the resource is binary.
    #[serde(default)]
    pub blob: Option<String>,
}

/// One declared argument of an MCP prompt (contract 226).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPromptArgument {
    /// The argument name.
    pub name: String,
    /// Human-readable description, when the server provides one.
    #[serde(default)]
    pub description: Option<String>,
    /// Whether the argument must be supplied.
    #[serde(default)]
    pub required: bool,
}

/// A prompt advertised by an MCP server's `prompts/list` (contract 226).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPromptInfo {
    /// The prompt name.
    pub name: String,
    /// Human-readable description, when the server provides one.
    #[serde(default)]
    pub description: Option<String>,
    /// The declared arguments, in the server's declaration order.
    #[serde(default)]
    pub arguments: Vec<McpPromptArgument>,
}

/// One message of a `prompts/get` result (contract 226). Only text content
/// is modeled: a non-text content block makes the whole result an error
/// rather than being silently dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpPromptMessage {
    /// `user` or `assistant`.
    pub role: String,
    /// The message text.
    pub text: String,
}
