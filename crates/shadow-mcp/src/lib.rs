//! MCP client (contract 012).
//!
//! Connects to Model Context Protocol servers over three transports — `stdio`,
//! `streamable HTTP` and `SSE` — and exposes their tools through the same
//! [`shadow_core::Tool`] schema and approval pipeline as built-in tools.
//!
//! Trust tiers: an `untrusted` server's returned content is sanitized and
//! wrapped in a data boundary before it can reach the model context
//! (contract 012 安全边界). Transport failures surface as typed
//! [`McpError`]s that map to session error events.

pub mod catalog;
pub mod client;
pub mod error;
pub mod protocol;
pub mod tool;
pub mod transport;
pub mod wiring;

pub use client::{McpClient, McpServerConfig, TransportKind};
pub use error::{McpError, McpErrorKind};
pub use protocol::{McpToolInfo, RpcRequest, RpcResponse};
pub use shadow_sanitize::EXTERNAL_DATA_BOUNDARY as DATA_BOUNDARY;
pub use tool::{McpTool, McpToolSkipReason, register_mcp_tools, sanitize_for_context};
pub use wiring::{
    HandshakeOutcome, MCP_CONNECT_CONCURRENCY, McpServerReport, McpToolSummary, McpWiringServer,
    McpWiringWarning, ReservedHandle, handshake_all, register_from_catalog, register_wired,
    wire_mcp_servers, wire_mcp_servers_with_reports,
};

#[cfg(test)]
mod tests;
