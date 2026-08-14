//! Project instruction file override layer (contract 023).
//!
//! Discovers `AGENTS.md` / `CLAUDE.md` instruction files and builds the stable
//! system-prompt prefix (HLD §7.1). The `loader` module holds the discovery
//! and precedence semantics.

mod loader;

pub use loader::{
    InstructionDoc, InstructionError, InstructionLoader, InstructionSet, InstructionTier,
};

#[cfg(test)]
mod tests;
