//! MCP client (contract 012).
//!
//! Connects to Model Context Protocol servers over three transports — `stdio`,
//! `streamable HTTP` and `SSE` — and exposes their tools through the same
//! [`shadow_core::Tool`] schema and approval pipeline as built-in tools.
//!
//! Trust tiers: an `untrusted` server's returned content is sanitized and
//! prefixed at the MCP face; every MCP tool result — trusted or not —
//! crosses the orchestrator's contract-033 chokepoint and reaches the
//! model context boundary-wrapped (review finding MC-5: trusted skips the
//! local pass, not the boundary). Wiring failures surface as typed
//! [`McpError`]s / [`McpWiringWarning`]s that map to session error events
//! (contract 012 事件流, review finding MC-4).

pub mod catalog;
pub mod client;
pub mod error;
pub mod protocol;
pub mod resource_tool;
pub mod tool;
pub mod transport;
pub mod wiring;

pub use client::{McpClient, McpServerConfig, ServerCapabilities, TransportKind};
pub use error::{McpError, McpErrorKind};
pub use protocol::{
    McpPromptArgument, McpPromptInfo, McpPromptMessage, McpResourceContent, McpResourceInfo,
    McpToolInfo, RpcRequest, RpcResponse,
};
pub use resource_tool::{
    McpResourceTool, McpResourcesHub, persist_blob_for_test, register_mcp_resource_tools,
};
pub use tool::{McpTool, McpToolSkipReason, register_mcp_tools};
pub use wiring::{
    HandshakeOutcome, MCP_CONNECT_CONCURRENCY, McpCapabilityFace, McpPromptCommand,
    McpServerReport, McpToolSummary, McpWiringServer, McpWiringWarning, REGISTRATION_WARNING_LABEL,
    ReservedHandle, handshake_all, is_sse_dialect, register_from_catalog, register_wired,
    register_wired_with_capabilities, wire_mcp_servers, wire_mcp_servers_with_reports,
};

#[cfg(test)]
mod tests;
