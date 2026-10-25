//! `shadow-sdk` — dual-track SDK (contract 022).
//!
//! Track A (in-process) exposes the agent core as a typed library API:
//! [`AgentHarness`] wraps a core agent loop with a `start` / `inject` /
//! `cancel` / `steer` control plane and a typed event stream.
//!
//! Track B (out-of-process) covers the JSON-RPC 2.0 protocol over stdio
//! documented in `docs/protocol/protocol.md`: [`RpcClient`] is the official
//! Rust protocol client (spawn `shadow rpc`, correlate replies by id, route
//! notification frames); [`handle_rpc`] and [`serve`] are the reference
//! server dispatches — the wire envelope, method vocabulary and pinned error
//! texts are single-sourced in `shadow_protocol::rpc` so both transports and
//! the CLI cannot drift (SD-1); plus a language-agnostic conformance suite
//! ([`ConformanceSuite`]) with JSON fixtures any client implementation can be
//! checked against.

pub mod client;
pub mod conformance;
pub mod harness;
pub mod rpc;

pub use client::{RpcClient, RpcClientError};
pub use conformance::{
    ConformanceCase, ConformanceSuite, ExpectedOutcome, SuiteReport, default_suite,
};
pub use harness::{AgentHarness, SdkError};
pub use rpc::{handle_rpc, serve};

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
/// [`shadow_core::toolkit::ToolContext::with_sandbox`] when isolation is
/// configured.
#[must_use]
pub fn gated_context_with_model(
    cwd: std::path::PathBuf,
    spill_dir: std::path::PathBuf,
    model: shadow_execpolicy::PermissionModel,
) -> ToolContext {
    ToolContext::new(cwd, spill_dir)
        .with_permission(std::sync::Arc::new(shadow_core::PolicyGate::new(model)))
        // Read-before-write freshness ledger (contract 225): ALWAYS wired —
        // the disk-safety discipline itself, not a config-gated capability.
        // The CLI factory (run::gated_context) wires the same face for its
        // modes; the structural guard
        // `test_read_state_wired_at_production_assembly` pins both.
        .with_read_state(shadow_core::toolkit::read_state::ReadStateTracker::new_shared())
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
pub use shadow_core::toolkit::ToolContext;
/// The tool registry type embedders assemble and hand to [`AgentHarness`]
/// (contract 022 facade re-export, SD-8): the official-library face, so a
/// client of this crate does not need a direct `shadow-core` dependency to
/// name the type.
pub use shadow_core::toolkit::ToolRegistry;
/// The hook registry type (contract 022 facade re-export, SD-8): re-exported
/// through the new `shadow-sdk` → `shadow-hooks` dependency edge for the same
/// facade reason.
pub use shadow_hooks::HookRegistry;
