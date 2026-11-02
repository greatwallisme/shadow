//! Registration collector: tools / hooks / commands a script declares through
//! the `shadow.*` whitelist entry point (contract 015).

use serde_json::Value;

/// A tool a script registered via `shadow.register_tool`.
#[derive(Debug)]
pub struct RegisteredTool {
    /// Tool name.
    pub name: String,
    /// Human-readable description.
    pub description: String,
    /// The tool's JSON argument schema.
    pub schema: Value,
    /// Registry handle to the Lua callable backing the tool.
    pub function: mlua::RegistryKey,
}

/// A hook a script registered via `shadow.register_hook`.
#[derive(Debug)]
pub struct RegisteredHook {
    /// Hook event name, e.g. `user_prompt_submit`.
    pub event: String,
    /// Registry handle to the Lua callable.
    pub function: mlua::RegistryKey,
    /// The optional THIRD argument naming the hook within its module
    /// (`shadow.register_hook(event, fn, "lint")`). A module may register
    /// several hooks on one event, and without a name the operator-facing
    /// label could only say "this module ran on post_tool_use" — the same
    /// sentence for every one of them. `None` falls back to the module name
    /// alone.
    pub name: Option<String>,
    /// What the host does when this hook RUNS BUT FAILS, declared through
    /// the optional FOURTH argument
    /// (`shadow.register_hook(event, fn, name, { failure = "block" })`).
    ///
    /// The default is `FailedContinue` — the operation proceeds, which is
    /// the only sane default for an advisory hook (a broken planning hook
    /// must not strand every turn). A veto gate is the opposite case: read
    /// as "no objection", a failed guard is indistinguishable from a clean
    /// one, so a guard opts into `FailedAbort` and the host refuses the
    /// operation instead of guessing.
    pub failure: shadow_hooks::FailurePolicy,
    /// What the host does when this hook exceeds its timeout, from the same
    /// fourth argument (`on_timeout = "block"`). A hung guard has the same
    /// shape as a broken one: the decision never arrives, so "no objection"
    /// would be a guess.
    pub on_timeout: shadow_hooks::TimeoutPolicy,
}

/// A slash command a script registered via `shadow.register_command`.
#[derive(Debug)]
pub struct RegisteredCommand {
    /// Command name, e.g. `status`.
    pub name: String,
    /// Registry handle to the Lua callable.
    pub function: mlua::RegistryKey,
}

/// Everything a sandbox script declared for the host to consume.
#[derive(Debug, Default)]
pub struct Registrations {
    /// Registered tools in declaration order.
    pub tools: Vec<RegisteredTool>,
    /// Registered hooks in declaration order.
    pub hooks: Vec<RegisteredHook>,
    /// Registered slash commands in declaration order.
    pub commands: Vec<RegisteredCommand>,
}

/// A borrow-free summary of a sandbox's registrations, for inspection without
/// moving the (non-`Clone`) registry handles out of the sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RegistrationSummary {
    /// Registered tool names.
    pub tool_names: Vec<String>,
    /// Registered hook events.
    pub hook_events: Vec<String>,
    /// Registered command names.
    pub command_names: Vec<String>,
}
