//! `shadow-protocol` — typed event contract and session wire schema.
//!
//! This crate is the single source of truth for the event model shared by the
//! agent core, the TUI, the CLI, the SDK and remote control (HLD §2). Every
//! component renders the same [`Event`] stream; no component may invent its own
//! event vocabulary.
//!
//! # Wire format
//!
//! Each event serializes to one JSON line: a shared envelope
//! (`seq` / `ts` / `turn_id`) plus the variant fields. The `type` discriminator
//! is produced by [`EventKind`] internal tagging (`rename_all = "snake_case"`).

pub mod event;
pub mod session;

pub use event::{Event, EventKind, ToolResultRef};
pub use session::{SessionFormat, SessionHeader, SessionVersion};

/// Current session file format version.
///
/// Bump whenever the on-disk schema changes and add a migration function in
/// `shadow-rollout` (HLD §2.5).
pub const CURRENT_SESSION_VERSION: u32 = 1;
