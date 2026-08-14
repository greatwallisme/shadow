//! `shadow-sdk` — dual-track SDK (contract 022).
//!
//! Track A (in-process) exposes the agent core as a typed library API:
//! [`AgentHarness`] wraps a core [`AgentLoop`] with a `start` / `inject` /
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
