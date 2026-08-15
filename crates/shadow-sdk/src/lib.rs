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
/// through the same pipeline). The permission model is the caller's choice:
/// [`gated_context`] keeps a hard-coded default, so embedders whose host
/// carries a `--no-approve`-style policy cannot express it and silently get
/// the default-ask model instead — pass the model explicitly.
///
/// # Errors
///
/// Never fails; the `Result`-free signature keeps parity with the CLI
/// assembly. Sandbox routing is attached by the embedder through
/// [`shadow_core::tools::ToolContext::with_sandbox`] when isolation is
/// configured.
#[must_use]
pub fn gated_context_with_model(
    cwd: std::path::PathBuf,
    spill_dir: std::path::PathBuf,
    model: shadow_execpolicy::PermissionModel,
) -> ToolContext {
    ToolContext::new(cwd, spill_dir)
        .with_permission(std::sync::Arc::new(shadow_core::PolicyGate::new(model)))
}

/// Convenience wrapper: the default permission model (explicit for
/// callers that genuinely want default-ask semantics; everything else
/// should call [`gated_context_with_model`] with its host policy).
#[must_use]
pub fn gated_context(cwd: std::path::PathBuf, spill_dir: std::path::PathBuf) -> ToolContext {
    gated_context_with_model(
        cwd,
        spill_dir,
        shadow_execpolicy::PermissionModel::default(),
    )
}

/// Re-exported so embedders can build custom gates against the same types.
pub use shadow_core::tools::ToolContext;
