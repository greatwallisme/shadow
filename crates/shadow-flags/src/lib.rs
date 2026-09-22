//! Feature flag system (contract 024).
//!
//! Two-level gating for experimental, unreleased features:
//!
//! - **Build time** — dead-code elimination via the `demo-buildtime` Cargo
//!   feature (`#[cfg]`). The marker literal is compiled into the artifact only
//!   when the feature is enabled (see `shadow-flag-demo`).
//! - **Runtime** — a session-variable switch ([`FlagState`]) that can be
//!   browsed and toggled through the `/experimental` command
//!   ([`ExperimentalCommand`], wired onto the dispatcher by contract 221).
//!
//! A runtime flag flip never changes the request bytes: values live in an
//! out-of-band side table and never enter the system prompt or the stable
//! prefix (contract 005 latch discipline, §7.1 — the end-to-end guard is
//! `test_flag_flip_preserves_request_bytes`, contract 221). Expired flags
//! are removed from the toggleable surface and their runtime value is
//! ignored.

mod registry;

pub use registry::{
    ExperimentalCommand, FlagChange, FlagDefinition, FlagError, FlagRegistry, FlagState,
    FlagWiring, WIRED_FLAGS,
};

/// Build-time marker emitted only when the `demo-buildtime` feature is on.
///
/// The literal is dead-code-eliminated when the feature is off, which is what
/// the integration test asserts against the compiled binary.
#[cfg(feature = "demo-buildtime")]
pub const BUILD_TIME_DEMO_MARKER: &str = "SHADOW_BUILD_TIME_DEMO_MARKER";
