//! Lua 5.4 sandbox runtime and stdlib (contracts 015 / 016).
//!
//! [`LuaSandbox`] builds a `mlua` VM compiled from the vendored Lua 5.4 sources
//! (`feature = "vendored"`), exposes a single `shadow.*` whitelist entry point
//! and hides the dangerous standard globals. Scripts register tools / hooks /
//! commands through `shadow.register_*`; the host bridges them into the shadow
//! tool registry ([`LuaTool`]).

mod modules;
mod register;
mod sandbox;
mod tool;

/// Cross-platform `shadow.*` stdlib modules (contract 016), kept outside `src/`
/// per the contract's allowed-change boundary.
#[path = "../stdlib/mod.rs"]
mod stdlib;

pub use register::{
    RegisteredCommand, RegisteredHook, RegisteredTool, RegistrationSummary, Registrations,
};
pub use sandbox::{
    LuaSandbox, SandboxError, SandboxLimits, SandboxRunErrorKind, SandboxRunReport, SandboxTier,
    TerminalSink, VaultResolver, thread_cpu_time,
};
pub use tool::{
    LuaCommandBinding, LuaHookBinding, LuaHookCallable, LuaTool, UserToolsLoad,
    register_user_tools, register_user_tools_ext, render_result, unconsumed_registration_warnings,
};

/// True when this build links the vendored Lua 5.4 sources (contract 015).
///
/// The `vendored` feature is a default dependency feature: it compiles the
/// embedded Lua source instead of linking a system Lua development library, so
/// linux / macOS / windows all run the same runtime.
pub const LUA_VENDORED: bool = cfg!(feature = "vendored");

/// The Lua version this crate builds against.
pub const LUA_VERSION: &str = "5.4";

#[cfg(test)]
mod tests;
