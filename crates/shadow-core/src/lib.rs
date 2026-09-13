//! `shadow-core` — the agent core (contracts 002 / 005 / 006).
//!
//! A UI-free state machine: the agent main loop (002), the context / cache
//! discipline layer (005) and the tool system (006). TUI, headless CLI, remote
//! control and SDK are all projections of this core.
//!
//! Module map (HLD §1.3):
//! - `agent` — main loop + control plane (002)
//! - `context` — prefix-stability discipline + context budget (005)
//! - `tools` — tool registry + four-layer orchestration (006)
//! - `tooling` — built-in tool implementations (006)

pub mod agent;
pub mod compaction;
pub mod context;
pub mod diagnostics;
pub mod filehistory;
pub mod memory;
pub mod prompt;
pub mod subagent;
pub mod tooling;
pub mod tools;

pub use agent::{AgentLoop, Clock, ControlCommand, LoopError, SystemClock};
pub use tools::{
    InterruptBehavior, PermissionGate, PolicyGate, Tool, ToolContext, ToolDefinition, ToolError,
    ToolOutput, ToolRegistry,
};
