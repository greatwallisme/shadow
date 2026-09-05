//! Hooks system over lifecycle events (contract 013).
//!
//! shadow opens lifecycle hooks to external scripts / commands / services.
//! A hook is attached to one of the 16 v1 core [`HookEvent`]s and executes one
//! of the four [`HookCommand`] kinds (`command` / `prompt` / `http` / `agent`).
//!
//! Decision semantics: a `pre_tool_use` hook may `block` a tool or `rewrite`
//! its input; a `config_change` hook that exits 2 vetoes the change; a
//! `blocked` decision is softened to `continue` when the hook sets
//! `continue_on_block`. Failure semantics: `FailedAbort` stops the operation
//! and later hooks, `FailedContinue` keeps going.
//!
//! Hooks run `sync` (awaited) or `async`/`asyncRewake` (background), support a
//! `once` quota and a per-hook `timeout`, and only ever see the environment
//! variables whitelisted in [`crate::registry::HookSpec::allowed_env_vars`] so
//! secrets never leak to hook commands.

mod event;
mod http;
mod registry;
mod runner;

pub use event::reachable_events;
pub use event::{
    FailurePolicy, HookCommand, HookContext, HookEvent, HookMode, HttpHook, TimeoutPolicy,
};
pub use registry::{Hook, HookRegistry, HookSpec};
pub use runner::{
    AgentHookRunner, EnvSource, HookDecision, HookError, HookExecution, HookRunSummary, HookRunner,
    HookStatus, RewakeRecord, Rewakes, SystemEnv,
};

#[cfg(test)]
mod tests;
