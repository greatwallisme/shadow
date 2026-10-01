//! Lua-registered tools bridged into the shadow tool registry (contract 015).

use std::sync::Arc;

use futures::future::BoxFuture;
use shadow_core::tools::{
    InterruptBehavior, LuaRunReport, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
    ToolRegistry,
};

use crate::register::RegisteredTool;
use crate::sandbox::{
    LuaSandbox, SandboxError, SandboxLimits, SandboxRunErrorKind, SandboxRunReport, SandboxTier,
};

/// A tool backed by a Lua function registered through `shadow.register_tool`.
///
/// Shares the sandbox with every other tool of the same script so calls
/// serialize on one Lua VM.
#[derive(Debug)]
pub struct LuaTool {
    sandbox: Arc<LuaSandbox>,
    definition: ToolDefinition,
    /// The registered function, shared through an `Arc` so the blocking
    /// closure can own a handle (contract 227: `RegistryKey` is `Send +
    /// Sync` under mlua's `send` feature but is not `Clone`).
    function: Arc<mlua::RegistryKey>,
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
            parks_on_operator: false,
            self_bounded: false,
            main_agent_only: false,
        };
        Self {
            sandbox,
            definition,
            function: Arc::new(registered.function),
        }
    }
}

impl Tool for LuaTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let sandbox = Arc::clone(&self.sandbox);
            let function = Arc::clone(&self.function);
            // Contract 227 blocking discipline: the WHOLE VM face — the json
            // conversion, the sandboxed call and the result render — runs on
            // the blocking pool. Every step serializes on the VM mutex, so
            // any part left on the async worker could pin that worker for a
            // full sandbox timeout (a Global-tier script calling
            // `shadow.http` does exactly that).
            let executed = tokio::task::spawn_blocking(move || {
                let lua_value = sandbox.json_to_lua(&args)?;
                let result = sandbox.call(&function, lua_value)?;
                let text = match result {
                    mlua::Value::String(value) => value.to_string_lossy(),
                    mlua::Value::Nil => String::new(),
                    // Structured results (tables, numbers, booleans) are
                    // JSON-serialized so the model receives usable data
                    // instead of Lua's `table: 0x…` pointer string.
                    other => {
                        let fallback = other.to_string().unwrap_or_default();
                        match sandbox.value_to_json(other) {
                            Ok(json) => serde_json::to_string(&json).unwrap_or(fallback),
                            Err(_) => fallback,
                        }
                    }
                };
                let report = sandbox.take_run_report();
                Ok((text, report))
            })
            .await;
            match executed {
                Ok(Ok((text, report))) => {
                    if let Some(report) = report
                        && let Ok(mut slot) = ctx.lua_run_report.lock()
                    {
                        *slot = Some(channel_report(
                            &self.definition.name,
                            ctx.call_id.clone(),
                            report,
                        ));
                    }
                    Ok(ToolOutput::ok(text))
                }
                Ok(Err(error)) => Err(lua_tool_error(&self.definition.name, &error)),
                Err(join) => Err(ToolError::Execution {
                    tool: self.definition.name.clone(),
                    message: format!("blocking task failed: {join}"),
                }),
            }
        })
    }
}

/// Projects the sandbox run report into the tool-channel face (contract
/// 227): wall / CPU / memory plus the classified error and the byte-capped
/// terminal text. The tool name comes from the definition, the call id from
/// the per-call context.
fn channel_report(name: &str, call_id: Option<String>, run: SandboxRunReport) -> LuaRunReport {
    LuaRunReport {
        tool: name.to_owned(),
        call_id,
        ok: run.error.is_none(),
        wall_ms: u64::try_from(run.wall.as_millis()).unwrap_or(u64::MAX),
        cpu_ms: run
            .cpu
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        memory_bytes: u64::try_from(run.memory_used).unwrap_or(u64::MAX),
        error_kind: run
            .error
            .as_ref()
            .map(|(kind, _)| match kind {
                SandboxRunErrorKind::Limit => "limit",
                SandboxRunErrorKind::Script => "script",
            })
            .map(str::to_owned),
        error: run.error.map(|(_, message)| message),
        terminal_output: (!run.terminal.is_empty()).then_some(run.terminal),
    }
}

/// Registers every tool a sandbox script declared, after any existing tools.
///
/// Registration goes through the single-source extension guard
/// (`ToolRegistry::register_extension`, contract 077): a tool redeclaring a
/// built-in's name (`shadow.register_tool("bash", ...)`) is skipped, never
/// allowed to hijack the incumbent. Returns the skipped tool names.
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

/// One replacement this loader performed, with BOTH sides named (contract
/// 164 fourth revision): a bare tool name forced the caller to guess the
/// incumbent's origin, misattributing intra-pass collisions to the other
/// layer and hiding MCP-tool replacements entirely.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverriddenTool {
    /// The tool name both sides registered.
    pub name: String,
    /// Human label of the tier the REPLACED tool came from.
    pub incumbent: &'static str,
    /// The script file that performed the replacement.
    pub replaced_by: String,
}

/// The extended loader result: diagnostics plus every replacement this
/// directory's scripts performed, fully attributed.
#[derive(Debug, Default)]
pub struct UserToolsLoad {
    /// Per-script diagnostics (empty when every script loaded cleanly).
    pub warnings: Vec<String>,
    /// Replacements performed by this directory's scripts.
    pub overridden: Vec<OverriddenTool>,
}

/// The registry tier matching a sandbox tier: the project directory speaks
/// with project authority, the global directory with the operator's own.
fn registry_tier(tier: SandboxTier) -> shadow_core::tools::ExtensionTier {
    match tier {
        SandboxTier::Project => shadow_core::tools::ExtensionTier::LuaProject,
        SandboxTier::Global => shadow_core::tools::ExtensionTier::LuaGlobal,
    }
}

/// [`register_user_tools`] with tier-aware registration and attributed
/// replacement reporting: every tool enters through
/// `register_extension_replacing` at this directory's registry tier, so the
/// REGISTRY decides same-name arbitration (built-ins and MCP tools are
/// refused by tier and named; a strictly lower incumbent is replaced and
/// reported with both sides' origins).
/// Names the stored-but-unconsumed hook/command registrations (review fix
/// F9): they are recorded by the sandbox yet have no consumer in the tools
/// channel, so their presence is surfaced, never silently dropped.
fn report_stored_registrations(
    registrations: &crate::register::Registrations,
    script: &std::path::Path,
    warnings: &mut Vec<String>,
) {
    if !registrations.hooks.is_empty() || !registrations.commands.is_empty() {
        warnings.push(format!(
            "{}: {} hook(s) and {} command(s) registered but ignored — the tools channel \
             consumes shadow.register_tool only",
            script.display(),
            registrations.hooks.len(),
            registrations.commands.len()
        ));
    }
}

pub fn register_user_tools_ext(
    registry: &mut ToolRegistry,
    dir: &std::path::Path,
    tier: SandboxTier,
    limits: &SandboxLimits,
) -> UserToolsLoad {
    let registry_tier = registry_tier(tier);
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
        report_stored_registrations(&registrations, &script, warnings);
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
            // Name-shape gate (contract 012 revision single source, review
            // round fix): an out-of-shape script-side name never reaches the
            // wire tool table or the prompt listing — the same rejection
            // semantics as the MCP faces, through the ONE shared predicate
            // (`is_valid_extension_tool_name`). Rewriting would desync the
            // call name from the script's expectation; the skip is named in
            // a per-script diagnostic like every other registration refusal.
            if !shadow_core::tools::is_valid_extension_tool_name(&name) {
                warnings.push(format!(
                    "{}: tool `{name}` not registered (name violates [A-Za-z0-9_-]{{1,64}})",
                    script.display()
                ));
                continue;
            }
            let outcome = registry.register_extension_replacing(
                Arc::new(LuaTool::new(Arc::clone(&sandbox), tool)),
                registry_tier,
            );
            match outcome {
                shadow_core::tools::ExtensionRegisterOutcome::Registered => {}
                // A strictly lower-tier incumbent yielded: reported with
                // BOTH sides' origins — never a silent or misattributed
                // shadowing.
                shadow_core::tools::ExtensionRegisterOutcome::Replaced(incumbent) => {
                    load.overridden.push(OverriddenTool {
                        name,
                        incumbent,
                        replaced_by: script.display().to_string(),
                    });
                }
                // A built-in owns the name: refused and named (077).
                shadow_core::tools::ExtensionRegisterOutcome::RefusedByBuiltIn(_) => {
                    warnings.push(format!(
                        "{}: tool `{name}` not registered (a built-in tool owns that name)",
                        script.display()
                    ));
                }
                // A same-or-higher-tier extension owns the name (an MCP
                // server tool, or a script at this directory's own tier):
                // refused and named with the incumbent's tier.
                shadow_core::tools::ExtensionRegisterOutcome::RefusedByTier(incumbent) => {
                    warnings.push(format!(
                        "{}: tool `{name}` not registered (owned by {incumbent})",
                        script.display()
                    ));
                }
            }
        }
    }
    load
}
