//! LSP client (contract 202).
//!
//! Speaks the Language Server Protocol to servers such as rust-analyzer or
//! gopls over stdio with `Content-Length` header framing (deliberately NOT
//! shadow-mcp's newline framing — the protocols frame differently).
//!
//! Layers: [`frame`] (codec) → [`connection`] (read loop, id routing, death
//! detection) → [`client`] (handshake, 9-operation surface, document sync).
//! Errors classify Transport / Protocol / Handshake ([`LspError`]) and map to
//! session error events.

pub mod client;
pub mod connection;
pub mod diagnostics;
pub mod error;
pub mod frame;
pub mod manager;
pub mod protocol;
pub mod tool;

pub use client::{
    ClientState, DEFAULT_REQUEST_TIMEOUT, DEFAULT_SHUTDOWN_TIMEOUT, DEFAULT_STARTUP_TIMEOUT,
    LspClient, LspClientConfig, MAX_CONTENT_MODIFIED_RETRIES,
};
pub use connection::{Connection, ConnectionState, NotificationHandler, ServerRequestHandler};
pub use diagnostics::{
    DiagnosticsBuffer, MAX_BLOCK_CHARS, MAX_DELIVERED_URIS, MAX_PER_FILE, MAX_PER_ROUND,
    PushOutcome,
};
pub use error::{LspError, LspErrorKind};
pub use frame::{FrameDecoder, FrameError, MAX_FRAME_BYTES, encode_frame};
pub use manager::{
    DiagnosticsListener, LspManager, LspServerConfig, LspServerState, MAX_FILE_BYTES, OpenDocument,
    ServerStatus, extension_of, path_for_uri, uri_for_path,
};
pub use protocol::{
    CallHierarchyItem, Diagnostic, DocumentSymbol, HoverResult, IncomingCall, Location,
    OutgoingCall, Position, PublishDiagnostics, Range, Severity, WorkspaceSymbol,
};
pub use tool::{LspTool, MAX_TOOL_OUTPUT_CHARS};
