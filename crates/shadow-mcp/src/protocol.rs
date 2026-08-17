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
    /// result" (contract 089). Transports skip frames with a `method`.
    #[serde(default)]
    pub method: Option<String>,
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
