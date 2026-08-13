//! Error type shared by the render and environment adaptation layers.

use thiserror::Error;

/// Errors produced while entering or leaving terminal modes.
#[derive(Debug, Error)]
pub enum TuiError {
    /// An underlying terminal I/O operation failed.
    #[error("terminal I/O error: {0}")]
    Io(#[source] std::io::Error),
}
