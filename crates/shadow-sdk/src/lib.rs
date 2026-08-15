//! `shadow-sdk` — dual-track SDK (contract 022).
//!
//! Track A (in-process) exposes the agent core as a typed library API:
//! [`AgentHarness`] wraps a core agent loop with a `start` / `inject` /
//! `cancel` / `steer` control plane and a typed event stream.
//!
//! Track B (out-of-process) exposes the JSON-RPC 2.0 protocol over stdio
//! ([`handle_rpc`]) that `shadow rpc` speaks, plus a language-agnostic
//! conformance suite ([`ConformanceSuite`]) with JSON fixtures any client
//! implementation can be checked against.
//!
//! The protocol contract is documented in `docs/protocol/protocol.md`.

pub mod conformance;
pub mod harness;
pub mod rpc;

pub use conformance::{
    ConformanceCase, ConformanceSuite, ExpectedOutcome, SuiteReport, default_suite,
};
pub use harness::{AgentHarness, SdkError};
pub use rpc::handle_rpc;

/// Builds the SDK tool context with the shared permission gate attached
/// (contract 032: every entry point — CLI, SDK — gates state-changing tools
/// through the same pipeline; embedders pass their own gate via
/// [`shadow_core::tools::ToolContext::with_permission`] when they need
/// custom policy).
///
/// # Errors
///
/// Never fails; the `Result`-free signature keeps parity with the CLI
/// assembly. Sandbox routing is attached by the embedder through
/// [`shadow_core::tools::ToolContext::with_sandbox`] when isolation is
/// configured.
#[must_use]
pub fn gated_context(cwd: std::path::PathBuf, spill_dir: std::path::PathBuf) -> ToolContext {
    ToolContext::new(cwd, spill_dir).with_permission(std::sync::Arc::new(
        shadow_core::PolicyGate::new(shadow_execpolicy::PermissionModel::default()),
    ))
}

/// Re-exported so embedders can build custom gates against the same types.
pub use shadow_core::tools::ToolContext;
