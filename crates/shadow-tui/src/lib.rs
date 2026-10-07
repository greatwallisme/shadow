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

// No root re-exports: every consumer in the workspace imports through the
// module paths (`shadow_tui::render::Model`, `env::TerminalGuard`,
// `complete::fuzzy_score`), so the former flat re-export list was an
// unused parallel public face (third-party review 2026-10-07, tui TU-10).
