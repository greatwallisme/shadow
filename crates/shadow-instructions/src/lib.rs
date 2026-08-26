//! Project instruction file override layer (contracts 023 / 159).
//!
//! Discovers `AGENTS.md` / `CLAUDE.md` instruction files and builds the stable
//! system-prompt prefix (HLD §7.1). The `loader` module holds the discovery
//! and precedence semantics; contract 159 wires the discovered chain into the
//! composed system prompt's `<project-context>` layer (same-directory mutual
//! exclusion, root→cwd injection order, a 256KiB per-document cap).

mod loader;

pub use loader::{
    InstructionDoc, InstructionError, InstructionLoader, InstructionSet, InstructionTier,
    MAX_DOC_BYTES,
};

#[cfg(test)]
mod tests;
