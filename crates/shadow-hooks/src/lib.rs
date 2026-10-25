//! Hooks system over lifecycle events (contract 013).
//!
//! shadow opens lifecycle hooks to external scripts / commands / services.
//! A hook is attached to one of the [`HookEvent`]s (`HookEvent::all()`, 23
//! events since the 229/230/232 expansions) and executes one
//! of the four [`HookCommand`] kinds (`command` / `prompt` / `http` / `agent`).
//!
//! Decision semantics: a `pre_tool_use` hook may `block` a tool or `rewrite`
//! its input, and a `blocked` decision is softened to `continue` when the
//! hook sets `continue_on_block`. A decision announcement must be the WHOLE
//! stdout — one JSON object; any other output goes to stderr. Failure
//! semantics: `FailedAbort` stops the operation and later hooks,
//! `FailedContinue` keeps going. (The `config_change` exit-2 veto is
//! retired: the event has no dispatch face in v1.)
//!
//! Hooks run `sync` (awaited) or `async`/`asyncrewake` (background), support a
//! `once` quota and a per-hook `timeout`, and only ever see the environment
//! variables whitelisted in [`crate::registry::HookSpec::allowed_env_vars`] so
//! secrets never leak to hook commands.

mod event;
mod http;
mod registry;
mod runner;

pub use event::allowed_decisions;
pub use event::externally_produced_events;
pub use event::reachable_events;
pub use event::{
    EventPayload, FailurePolicy, HookCallable, HookCallableOutcome, HookCommand, HookContext,
    HookEvent, HookMode, HttpHook, TimeoutPolicy,
};
pub use registry::{Hook, HookRegistry, HookSpec};
pub use runner::{
    AgentHookRunner, EnvSource, HookDecision, HookError, HookExecution, HookRewakeNotice,
    HookRunSummary, HookRunner, HookStatus, REWAKE_NOTICE_CAP, REWAKE_OUTPUT_TAIL_CAP_BYTES,
    REWAKE_RECORD_CAP, RewakeRecord, Rewakes, SystemEnv, VaultResolver,
};

#[cfg(test)]
mod tests;
