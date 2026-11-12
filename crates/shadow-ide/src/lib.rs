//! `shadow-ide` — IDE integration: shadow CLI senses the editor's active file
//! and selection via WebSocket (contract REQ-SHADOW-049).
//!
//! The VSCode extension hosts a WebSocket server on `127.0.0.1:0` and writes
//! a lock file to `~/.shadow/ide/<port>.lock`. This crate scans the lock
//! directory, connects to every live server with the auth token from the
//! lock file, and caches the most recent `selection_changed` notification.
//! When the user submits a prompt the host reads the cached selection and
//! injects it as context.
//!
//! The lock directory is MACHINE-WIDE, so a connected window may be another
//! project's. [`WorkspaceScope`] carries the session's working directories and
//! the cache refuses every snapshot outside them (REQ-SHADOW-049-SCOPE).

pub mod client;
pub mod lock;
pub mod protocol;
pub mod scope;
pub mod selection;

#[cfg(test)]
#[path = "tests/ws_integration.rs"]
mod ws_integration_tests;

pub use client::{
    IdeClient, spawn_connections, spawn_from_locks, spawn_inner, spawn_with_discover,
};
pub use lock::{
    DiscoveredLock, LockFile, LockFileError, default_lock_dir, discover_lock_files,
    scan_lock_directory,
};
pub use protocol::{JsonRpcMessage, SelectionChangedParams};
pub use scope::WorkspaceScope;
pub use selection::{
    CachedSelection, IDE_TEXT_BUDGET_CHARS, PILL_INNER_CHARS, SelectionSnapshot, pill_label,
    render_ide_context, timeline_summary,
};

/// The directory (under the user's home) where IDE extensions write lock
/// files.
pub const LOCK_DIR: &str = ".shadow/ide";

/// The HTTP header the client sends on the WebSocket handshake to
/// authenticate against the IDE extension.
pub const AUTH_HEADER: &str = "x-shadow-ide-authorization";
