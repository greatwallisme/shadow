//! Lua-registered tools bridged into the shadow tool registry (contract 015).

use std::sync::Arc;

use futures::future::BoxFuture;
use shadow_core::tools::{
    InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput, ToolRegistry,
};

use crate::register::RegisteredTool;
use crate::sandbox::{LuaSandbox, SandboxError, SandboxLimits, SandboxTier};

/// A tool backed by a Lua function registered through `shadow.register_tool`.
///
/// Shares the sandbox with every other tool of the same script so calls
/// serialize on one Lua VM.
#[derive(Debug)]
pub struct LuaTool {
    sandbox: Arc<LuaSandbox>,
    definition: ToolDefinition,
    function: mlua::RegistryKey,
}

impl LuaTool {
    /// Wraps a registered tool into a runnable tool over `sandbox`.
    #[must_use]
    pub fn new(sandbox: Arc<LuaSandbox>, registered: RegisteredTool) -> Self {
        let definition = ToolDefinition {
            name: registered.name.clone(),
            description: registered.description,
            input_schema: registered.schema,
            // Lua state is shared and serialized by the sandbox mutex.
            is_concurrency_safe: false,
            interrupt_behavior: InterruptBehavior::Cancel,
            // Script output is external content (contract 033).
            external_output: true,
            // Script tools expose no per-call outer-timeout argument.
            outer_timeout_arg: None,
        };
        Self {
            sandbox,
            definition,
            function: registered.function,
        }
    }
}

impl Tool for LuaTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    fn run<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let lua_value = self
                .sandbox
                .json_to_lua(&args)
                .map_err(|e| lua_tool_error(&self.definition.name, &e))?;
            let result = self
                .sandbox
                .call(&self.function, lua_value)
                .map_err(|e| lua_tool_error(&self.definition.name, &e))?;
            let text = match result {
                mlua::Value::String(value) => value.to_string_lossy(),
                mlua::Value::Nil => String::new(),
                // Structured results (tables, numbers, booleans) are
                // JSON-serialized so the model receives usable data instead
                // of Lua's `table: 0x…` pointer string.
                other => {
                    let fallback = other.to_string().unwrap_or_default();
                    match self.sandbox.value_to_json(other) {
                        Ok(json) => serde_json::to_string(&json).unwrap_or(fallback),
                        Err(_) => fallback,
                    }
                }
            };
            Ok(ToolOutput::ok(text))
        })
    }
}

/// Registers every tool a sandbox script declared, after any existing tools.
///
/// Registration goes through the single-source extension guard
/// (`ToolRegistry::register_extension`, contract 077): a tool redeclaring a
/// built-in's name (`shadow.register_tool("bash", ...)`) is skipped, never
/// allowed to hijack the incumbent. Returns the skipped tool names.
pub fn register_lua_tools(
    registry: &mut ToolRegistry,
    sandbox: &Arc<LuaSandbox>,
    tools: Vec<RegisteredTool>,
) -> Vec<String> {
    tools
        .into_iter()
        .filter_map(|tool| {
            registry.register_extension(Arc::new(LuaTool::new(Arc::clone(sandbox), tool)))
        })
        .collect()
}

/// Maps a sandbox error into a tool error, carrying the tool name.
fn lua_tool_error(tool: &str, error: &SandboxError) -> ToolError {
    ToolError::Execution {
        tool: tool.to_owned(),
        message: error.to_string(),
    }
}

/// Loads every `*.lua` tool script in `dir` and registers its declared tools
/// into `registry` (contract 164). Each script runs in its OWN VM (one
/// sandbox per script, so registrations never collide) rooted at the shared
/// script directory, at the caller-chosen [`SandboxTier`]. The directory is
/// a TRUSTED-PROJECT face (the caller gates on project trust), so scripts
/// share one filesystem root: any script can read or rewrite its siblings
/// through `shadow.fs` — same trust tier as the directory itself, the same
/// assumption an AGENTS.md chain makes. A script that fails to build,
/// execute or produce a readable registration is skipped with a diagnostic
/// naming the file; the remaining scripts and the session are unaffected.
///
/// `shadow.terminal.write` is diverted into a host-side buffer (contract
/// 164 review fix F3): script text never reaches the process stdout, which
/// may be a protocol face or a TUI screen; collected text is surfaced as a
/// per-script diagnostic instead. Hooks and slash commands a script
/// registers are stored by the sandbox but have no consumer in the tools
/// channel — their presence is named in a diagnostic (review fix F9), never
/// silently dropped.
///
/// Returns per-script diagnostics (empty when every script loaded cleanly);
/// the caller surfaces them as startup warnings.
pub fn register_user_tools(
    registry: &mut ToolRegistry,
    dir: &std::path::Path,
    tier: SandboxTier,
    limits: &SandboxLimits,
) -> Vec<String> {
    register_user_tools_ext(registry, dir, tier, limits).warnings
}

/// The extended loader result: diagnostics plus the names this directory's
/// scripts REPLACED in the registry (contract 164 third revision — the
/// project layer loads after the global layer and wins same-name collisions,
/// so the caller can name the overridden global tool in a warning instead of
/// letting a silent shadowing hide it).
#[derive(Debug, Default)]
pub struct UserToolsLoad {
    /// Per-script diagnostics (empty when every script loaded cleanly).
    pub warnings: Vec<String>,
    /// Tool names whose earlier registration was replaced by this
    /// directory's scripts.
    pub overridden: Vec<String>,
}

/// [`register_user_tools`] with override reporting: same load semantics, but
/// tools register through the replace-capable extension path so a
/// later-loading layer takes over a same-name tool an earlier layer
/// registered (built-ins stay untouchable — a name owned by `register` is
/// still skipped and named).
pub fn register_user_tools_ext(
    registry: &mut ToolRegistry,
    dir: &std::path::Path,
    tier: SandboxTier,
    limits: &SandboxLimits,
) -> UserToolsLoad {
    let mut load = UserToolsLoad::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return load;
    };
    let mut scripts = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "lua"))
        .collect::<Vec<_>>();
    scripts.sort();
    let warnings = &mut load.warnings;
    for script in scripts {
        let root = script.parent().map_or_else(
            || std::path::PathBuf::from("."),
            std::path::Path::to_path_buf,
        );
        let sandbox = match LuaSandbox::with_terminal_sink(
            tier,
            root,
            limits.clone(),
            crate::sandbox::TerminalSink::Collected,
        ) {
            Ok(sandbox) => sandbox,
            Err(error) => {
                warnings.push(format!(
                    "{}: sandbox build failed: {error}",
                    script.display()
                ));
                continue;
            }
        };
        let Ok(source) = std::fs::read_to_string(&script) else {
            warnings.push(format!(
                "{}: script is not readable UTF-8",
                script.display()
            ));
            continue;
        };
        if let Err(error) = sandbox.exec(&source) {
            warnings.push(format!("{}: {error}", script.display()));
            continue;
        }
        // Terminal writes during load are surfaced as diagnostics, never raw
        // stdout bytes (contract 164 review fix F3 — the session stdout may
        // be a protocol face or a TUI alternate screen).
        let terminal_text = sandbox.take_terminal_text();
        if !terminal_text.is_empty() {
            warnings.push(format!(
                "{}: script wrote to shadow.terminal during load: {}",
                script.display(),
                terminal_text.trim_end()
            ));
        }
        let registrations = sandbox.take_registrations();
        if !registrations.hooks.is_empty() || !registrations.commands.is_empty() {
            warnings.push(format!(
                "{}: {} hook(s) and {} command(s) registered but ignored — the tools channel \
                 consumes shadow.register_tool only",
                script.display(),
                registrations.hooks.len(),
                registrations.commands.len()
            ));
        }
        let tools = registrations.tools;
        if tools.is_empty() {
            warnings.push(format!(
                "{}: no tool registered (scripts must call shadow.register_tool)",
                script.display()
            ));
            continue;
        }
        let sandbox = Arc::new(sandbox);
        for tool in tools {
            let name = tool.name.clone();
            let outcome = registry
                .register_extension_replacing(Arc::new(LuaTool::new(Arc::clone(&sandbox), tool)));
            match outcome {
                shadow_core::tools::ExtensionRegisterOutcome::Registered => {}
                // The name belonged to an earlier extension registration
                // (the global layer, for the project pass): replaced, and
                // the override is reported, never a silent shadowing.
                shadow_core::tools::ExtensionRegisterOutcome::Replaced(owned) => {
                    load.overridden.push(owned);
                }
                // A built-in owns the name: refused and named (077).
                shadow_core::tools::ExtensionRegisterOutcome::RefusedByBuiltIn(owned) => {
                    warnings.push(format!(
                        "{}: tool `{name}` not registered (a built-in tool owns that name)",
                        script.display()
                    ));
                    let _ = owned;
                }
            }
        }
    }
    load
}
