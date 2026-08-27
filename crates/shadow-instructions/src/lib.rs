//! Project instruction file override layer (contracts 023 / 159).
//!
//! Discovers `AGENTS.md` / `CLAUDE.md` instruction files and builds the stable
//! system-prompt prefix (HLD §7.1). The `loader` module holds the discovery
//! and precedence semantics; contract 159 wires the discovered chain into the
//! composed system prompt's `<project-context>` layer (same-directory mutual
//! exclusion on exact byte names, root→cwd injection order, a 256KiB
//! per-document cap, a 1MiB chain aggregate cap, and containment of
//! project-chain documents — links included — inside their root).

mod lazy;
mod loader;

pub use lazy::{LazyDoc, LazyTracker, REMINDER_CLOSE, REMINDER_OPEN};
pub use loader::{
    InstructionDoc, InstructionError, InstructionLoader, InstructionSet, InstructionTier,
    MAX_CHAIN_BYTES, MAX_DOC_BYTES,
};

#[cfg(test)]
mod tests;
