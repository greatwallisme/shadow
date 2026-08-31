//! shadow-tui — ratatui block-streaming TUI framework and terminal adaptation.
//!
//! Two concerns are kept strictly separate:
//!
//! - [`mod@render`] (contract 010) projects the `shadow-protocol` event stream
//!   into screen state — streaming text, collapsible tool-call cards and diff
//!   previews — with no business logic. It is fully testable without a real
//!   terminal through `ratatui::backend::TestBackend`.
//! - [`mod@env`] (contract 011) adapts the harness to its environment: TTY
//!   detection, color negotiation, `TERM`/`NO_COLOR` degrades, stderr routing,
//!   raw-mode/alternate-screen lifecycle and signal handling.
//!
//! The TUI only subscribes to typed `Event` values and renders them; it never
//! decides. Business logic lives in `shadow-core`.

pub mod complete;
pub mod env;
pub mod error;
pub mod render;

pub use complete::{CompletionItem, CompletionState};
pub use env::{ColorMode, CrosstermControl, Mode, OutputRouter, TermContext, TerminalGuard};
pub use error::TuiError;
pub use render::{
    DiffLine, DiffLineKind, Model, Palette, Renderer, TextBuffer, ToolCard, ToolResultView,
    command_digest,
};
