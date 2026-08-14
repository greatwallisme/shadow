//! Feature flag system (contract 024).
//!
//! Two-level gating for experimental, unreleased features:
//!
//! - **Build time** — dead-code elimination via the `demo-buildtime` Cargo
//!   feature (`#[cfg]`). The marker literal is compiled into the artifact only
//!   when the feature is enabled (see `shadow-flag-demo`).
//! - **Runtime** — a session-variable switch ([`FlagState`]) that can be
//!   browsed and toggled through the `/experimental` command
//!   ([`ExperimentalCommand`]).
//!
//! A runtime flag flip never changes the cache key: [`FlagState::cache_key`]
//! fingerprints only the flag *names*, so toggling a value leaves the stable
//! prefix untouched (contract 005 latch discipline, §7.1). Expired flags are
//! removed from the toggleable surface and their runtime value is ignored.

mod registry;

pub use registry::{
    ExperimentalCommand, FlagChange, FlagDefinition, FlagError, FlagRegistry, FlagState,
};

/// Build-time marker emitted only when the `demo-buildtime` feature is on.
///
/// The literal is dead-code-eliminated when the feature is off, which is what
/// the integration test asserts against the compiled binary.
#[cfg(feature = "demo-buildtime")]
pub const BUILD_TIME_DEMO_MARKER: &str = "SHADOW_BUILD_TIME_DEMO_MARKER";
