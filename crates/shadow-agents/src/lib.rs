//! Custom agent definitions and precedence (contract 018).

mod agent;
mod loader;

pub use agent::{AgentDefinition, AgentError, AgentPriority, parse_agent};
pub use loader::{AgentLoader, AgentRegistry};

#[cfg(test)]
mod tests;
