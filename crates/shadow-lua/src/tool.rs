//! Lua-registered tools bridged into the shadow tool registry (contract 015).

use std::sync::Arc;

use futures::future::BoxFuture;
use shadow_core::toolkit::{
    InterruptBehavior, LuaRunReport, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
    ToolRegistry,
};

use crate::register::RegisteredTool;
use crate::sandbox::{
    LuaSandbox, RUN_ERROR_DRAIN_CAP, SandboxError, SandboxLimits, SandboxRunErrorKind,
    SandboxRunReport, SandboxTier, cap_text_bytes,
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
            let started = std::time::Instant::now();
            let sandbox = Arc::clone(&self.sandbox);
            let function = Arc::clone(&self.function);
            // Contract 227 blocking discipline: the WHOLE VM face — the json
            // conversion, the sandboxed call and the result render — runs on
            // the blocking pool. Every step serializes on the VM mutex, so
            // any part left on the async worker could pin that worker for a
            // full sandbox timeout (a Global-tier script calling
            // `shadow.http` does exactly that).
            //
            // Contract 227 review fix: the run report is drained
            // UNCONDITIONALLY, success or failure alike. A failed run owns
            // its own report (the classified error and the terminal text);
            // leaving it in the sandbox used to mean no report event at all
            // for the failure, unbounded terminal-text growth across
            // repeated failures, and the accumulated text bleeding into the
            // NEXT successful run's report.
            let executed = tokio::task::spawn_blocking(move || {
                let result = sandbox
                    .json_to_lua(&args)
                    .and_then(|lua_value| sandbox.call(&function, lua_value))
                    .map(|value| render_result(&sandbox, value));
                ExecutedCall {
                    result,
                    report: sandbox.take_run_report(),
                }
            })
            .await;
            // REQ-SHADOW-DEBUG: script tools are user code, so nothing else
            // measures them — one row per call, built only when the session
            // emits traces.
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            match executed {
                // The report parks on every arm: success, script failure and
                // blocking-task failure each own their run's report.
                Ok(executed) => {
                    park_report(ctx, &self.definition.name, executed.report);
                    let ok = executed.result.is_ok();
                    shadow_core::toolkit::debug::emit(ctx, || {
                        shadow_core::toolkit::debug::DebugEvent::new(
                            shadow_core::toolkit::debug::DebugChannel::Tools,
                            format!(
                                "lua tool={} ok={ok} duration_ms={elapsed_ms}",
                                self.definition.name
                            ),
                        )
                        .field("tool", &self.definition.name)
                        .field(shadow_core::toolkit::debug::FIELD_DURATION_MS, elapsed_ms)
                        .field(shadow_core::toolkit::debug::FIELD_OK, ok)
                    });
                    match executed.result {
                        Ok(text) => Ok(ToolOutput::ok(text)),
                        Err(error) => Err(lua_tool_error(&self.definition.name, &error)),
                    }
                }
                // The blocking task panicked mid-run: drain whatever report
                // the run had already written so it cannot bleed into a later
                // call either.
                Err(join) => {
                    park_report(ctx, &self.definition.name, self.sandbox.take_run_report());
                    Err(ToolError::Execution {
                        tool: self.definition.name.clone(),
                        message: format!("blocking task failed: {join}"),
                    })
                }
            }
        })
    }
}

/// One blocking closure outcome: the call result (rendered text or the
/// sandbox error) plus the always-drained run report. A plain struct — not a
/// `Result` — so the report rides both faces without a large error variant.
struct ExecutedCall {
    result: Result<String, SandboxError>,
    report: Option<SandboxRunReport>,
}

/// Renders a successful call result into the tool text: strings pass
/// through; structured results (tables, numbers, booleans) are
/// JSON-serialized so the model receives usable data instead of Lua's
/// `table: 0x…` pointer string — with the tostring form as the fallback when
/// the JSON pipeline cannot represent the value.
pub(crate) fn render_result(sandbox: &LuaSandbox, result: mlua::Value) -> String {
    match result {
        mlua::Value::String(value) => {
            // L-5 (batch 4c2, third-party review): a binary return rendered
            // through `to_string_lossy` silently corrupted every non-UTF-8
            // byte into U+FFFD — the model received corrupted data with no
            // signal. Valid UTF-8 passes byte-identical; anything else
            // renders as an explicit length+hex form (capped), never a
            // silent rewrite.
            match std::str::from_utf8(&value.as_bytes()) {
                Ok(text) => text.to_owned(),
                Err(_) => render_binary_bytes(&value.as_bytes()),
            }
        }
        mlua::Value::Nil => String::new(),
        other => {
            let fallback = other.to_string().unwrap_or_default();
            match sandbox.value_to_json(other) {
                Ok(json) => serde_json::to_string(&json).unwrap_or(fallback),
                Err(_) => fallback,
            }
        }
    }
}

/// The byte-faithful rendering for a non-UTF-8 Lua string return (L-5):
/// length plus the first 256 bytes in hex, visibly marked as binary.
fn render_binary_bytes(bytes: &[u8]) -> String {
    let shown = bytes.iter().take(256);
    let hex: String = shown
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    let more = if bytes.len() > 256 {
        format!(" …(+{} more)", bytes.len() - 256)
    } else {
        String::new()
    };
    format!("<binary: {} bytes: {hex}{more}>", bytes.len())
}

/// Parks the drained run report into the per-call context slot (contract
/// 227); the turn loop emits it as the `lua_run_report` event. Shared by the
/// success, failure and join-failure arms so every run reports exactly once.
fn park_report(ctx: &ToolContext, name: &str, report: Option<SandboxRunReport>) {
    if let Some(report) = report
        && let Ok(mut slot) = ctx.lua_run_report().lock()
    {
        *slot = Some(channel_report(
            name,
            ctx.call_id().map(str::to_owned),
            report,
        ));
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
        // The message rides the wire (redacted at the export edge) and must
        // not be unbounded: byte-capped like the terminal text (contract 227
        // review fix).
        error: run
            .error
            .map(|(_, message)| cap_text_bytes(&message, RUN_ERROR_DRAIN_CAP)),
        terminal_output: (!run.terminal.is_empty()).then_some(run.terminal),
    }
}

/// Maps a sandbox error into a tool error, carrying the tool name.
///
/// (Review LU-5, batch 4b: this slot previously carried a stale
/// `register_extension`-era doc block — the registration face is
/// `register_extension_replacing` with tier arbitration, documented on
/// [`register_user_tools_ext`] below, and the loader reports per-script
/// diagnostics, not skipped-name lists.)
fn lua_tool_error(tool: &str, error: &SandboxError) -> ToolError {
    ToolError::Execution {
        tool: tool.to_owned(),
        message: error.to_string(),
    }
}

/// Loads every lua tool module in `dir` and registers its declared tools
/// into `registry` (contract 164; layout per REQ-SHADOW-037-LAYOUT: one
/// module per direct subdirectory, entry `<dir>/init.lua`). Each module
/// runs in its OWN VM (one sandbox per module, so registrations never
/// collide) rooted at the MODULE directory at the caller-chosen
/// [`SandboxTier`] — sibling modules are outside every root, so cross-module
/// file access and requires are structurally impossible and removing a
/// directory removes the module whole. The directory is a TRUSTED-PROJECT
/// face (the caller gates on project trust). A module that fails to build,
/// execute or produce a readable registration is skipped with a diagnostic
/// naming the entry file; the remaining modules and the session are
/// unaffected.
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
    register_user_tools_ext(registry, dir, &[], tier, limits, None).warnings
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

/// A command a script registered via `shadow.register_command`
/// (REQ-SHADOW-043-LUA): the sandbox arc and the shared registry-key arc
/// ride the binding — the key dies with the VM, so a dropped sandbox would
/// strand it. `Clone` because both handles are arcs: the host assembly may
/// keep a binding for the reload swap face while a [`Command`] arm holds
/// the same key.
#[derive(Clone)]
pub struct LuaCommandBinding {
    /// The command name the script chose.
    pub name: String,
    /// The module script that registered it (diagnostics attribution).
    pub script: std::path::PathBuf,
    /// The VM the callable lives in.
    pub sandbox: std::sync::Arc<LuaSandbox>,
    /// Registry handle to the Lua callable (one shared arc per key).
    pub function: std::sync::Arc<mlua::RegistryKey>,
}

impl std::fmt::Debug for LuaCommandBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LuaCommandBinding")
            .field("name", &self.name)
            .field("script", &self.script)
            .finish_non_exhaustive()
    }
}

/// A hook a script registered via `shadow.register_hook`
/// (REQ-SHADOW-043-LUA): same lifetime discipline as the command binding.
#[derive(Clone)]
pub struct LuaHookBinding {
    /// The event name the script declared (host-resolved against the hook
    /// vocabulary — an unknown name is a loud assembly diagnostic).
    pub event: String,
    /// The module script that registered it.
    pub script: std::path::PathBuf,
    /// The VM the callable lives in.
    pub sandbox: std::sync::Arc<LuaSandbox>,
    /// Registry handle to the Lua callable (one shared arc per key).
    pub function: std::sync::Arc<mlua::RegistryKey>,
    /// The optional third `shadow.register_hook` argument naming this hook
    /// inside its module. A module registering several hooks on one event
    /// would otherwise produce identical operator-facing labels.
    pub name: Option<String>,
    /// The optional fourth `shadow.register_hook` argument: what the host
    /// does when this hook RUNS BUT FAILS. Carried to the assembly verbatim
    /// so it can reach `HookSpec::failure` — a guard declares `FailedAbort`
    /// so a broken gate never reads as "no objection".
    pub failure: shadow_hooks::FailurePolicy,
    /// What the host does when this hook exceeds its timeout (same fourth
    /// argument, `on_timeout = "block"`). A hung guard is the same hazard as
    /// a broken one.
    pub on_timeout: shadow_hooks::TimeoutPolicy,
}

impl LuaHookBinding {
    /// The operator-facing identity: `<module>#<hook>` when the script named
    /// the hook, `<module>` alone otherwise.
    ///
    /// The MODULE is the plugin the operator installed (`…/lua/planning/
    /// init.lua` → `planning`), never the absolute path — a timeline row that
    /// reads `/home/me/.shadow/lua/planning/init.lua` names the machine's
    /// layout instead of the plugin. A path with no usable directory segment
    /// falls back to the whole rendered path so the row is never blank.
    #[must_use]
    pub fn operator_label(&self) -> String {
        let module = self
            .script
            .parent()
            .and_then(std::path::Path::file_name)
            .and_then(std::ffi::OsStr::to_str)
            .filter(|segment| !segment.is_empty())
            .map_or_else(|| self.script.display().to_string(), str::to_owned);
        match self.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => format!("{module}#{name}"),
            _ => module,
        }
    }
}

impl std::fmt::Debug for LuaHookBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LuaHookBinding")
            .field("event", &self.event)
            .field("script", &self.script)
            .finish_non_exhaustive()
    }
}

/// The extended loader result: diagnostics plus every replacement this
/// directory's scripts performed, fully attributed, plus the command and
/// hook registrations drained into host-consumable payloads
/// (REQ-SHADOW-043-LUA — nothing a script declares is ignored anymore).
#[derive(Debug, Default)]
pub struct UserToolsLoad {
    /// Per-script diagnostics (empty when every script loaded cleanly).
    pub warnings: Vec<String>,
    /// Replacements performed by this directory's scripts.
    pub overridden: Vec<OverriddenTool>,
    /// Commands the loaded scripts registered, declaration order.
    pub commands: Vec<LuaCommandBinding>,
    /// Hooks the loaded scripts registered, declaration order.
    pub hooks: Vec<LuaHookBinding>,
}

/// The registry tier matching a sandbox tier: the project directory speaks
/// with project authority, the global directory with the operator's own.
fn registry_tier(tier: SandboxTier) -> shadow_core::toolkit::ExtensionTier {
    match tier {
        SandboxTier::Project => shadow_core::toolkit::ExtensionTier::LuaProject,
        SandboxTier::Global => shadow_core::toolkit::ExtensionTier::LuaGlobal,
    }
}

/// The unconsumed-channel diagnostic (REQ-SHADOW-043-LUA; the successor of
/// review fix F9's "registered but ignored"): names ONLY the channels the
/// calling host did not consume. The loader drains both channels into
/// payloads, so nothing is ignored at load time; a host without a consumer
/// for one channel (e.g. no command face in a headless mode) reports just
/// that channel — never a blanket "everything was dropped" line.
#[must_use]
pub fn unconsumed_registration_warnings(
    script: &std::path::Path,
    commands_total: usize,
    commands_consumed: usize,
    hooks_total: usize,
    hooks_consumed: usize,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if commands_consumed < commands_total {
        warnings.push(format!(
            "{}: {} command(s) registered but not consumed — this mode has no command channel",
            script.display(),
            commands_total - commands_consumed
        ));
    }
    if hooks_consumed < hooks_total {
        warnings.push(format!(
            "{}: {} hook(s) registered but not consumed — this mode has no hook channel",
            script.display(),
            hooks_total - hooks_consumed
        ));
    }
    warnings
}

/// Consumes the load exec's throwaway report and returns the terminal text
/// it carried: the load exec is a full run, so its `shadow.terminal` banner
/// rides the report's per-run drain (lua L-4, 2026-10-05 批3c修订) — read
/// here for the diagnostic face, and the throwaway report is consumed so the
/// first tool call never inherits it.
fn load_terminal_text(sandbox: &LuaSandbox) -> String {
    sandbox
        .take_run_report()
        .map(|report| report.terminal)
        .unwrap_or_default()
}

/// [`register_user_tools`] with tier-aware registration and attributed
/// replacement reporting: every tool enters through
/// `register_extension_replacing` at this directory's registry tier, so the
/// REGISTRY decides same-name arbitration (built-ins and MCP tools are
/// refused by tier and named; a strictly lower incumbent is replaced and
/// reported with both sides' origins). `extra_roots` are the filesystem
/// roots appended after the module directory (the session project root and
/// configured `lua.fs_roots`, REQ-SHADOW-037-FSROOTS); `require` still
/// searches only the module directory.
///
/// Layout (REQ-SHADOW-037-LAYOUT): one module per direct subdirectory — the
/// entry is `<dir>/init.lua`, each module gets its own VM, and the module
/// directory is that VM's primary `shadow.fs`/`shadow.glob`/`require` root,
/// so sibling modules are structurally unreachable (removing a directory
/// removes the module whole). Top-level `*.lua` files are no longer loaded:
/// each one is a named migration diagnostic. A subdirectory without
/// `init.lua` is a named skip; deeper nesting is module-internal code.
pub fn register_user_tools_ext(
    registry: &mut ToolRegistry,
    dir: &std::path::Path,
    extra_roots: &[std::path::PathBuf],
    tier: SandboxTier,
    limits: &SandboxLimits,
    vault: Option<&std::sync::Arc<dyn crate::sandbox::VaultResolver>>,
) -> UserToolsLoad {
    let registry_tier = registry_tier(tier);
    let mut load = UserToolsLoad::default();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return load;
    };
    let mut modules = Vec::new();
    let mut legacy = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.is_dir() {
            modules.push(path);
        } else if path.extension().is_some_and(|e| e == "lua") {
            legacy.push(path);
        }
    }
    modules.sort();
    legacy.sort();
    for path in legacy {
        load.warnings.push(format!(
            "{}: top-level scripts are no longer loaded — move it into a \
             subdirectory as `init.lua` (one module per directory)",
            path.display()
        ));
    }
    for module in modules {
        let entry = module.join("init.lua");
        if !entry.is_file() {
            load.warnings.push(format!(
                "{}: no `init.lua` entry — skipped (one module per directory, \
                 the entry must be `<dir>/init.lua`)",
                module.display()
            ));
            continue;
        }
        load_user_script(
            registry,
            &entry,
            registry_tier,
            extra_roots,
            tier,
            limits,
            vault,
            &mut load,
        );
    }
    load
}

/// Loads ONE module entry (`<dir>/init.lua`): builds its own VM (primary
/// root = the module directory plus `extra_roots`), executes it under the
/// load watchdog, surfaces load diagnostics and bridges the registered tools
/// into the registry at `registry_tier`. Every refusal is a named per-module
/// diagnostic; the module — never the session — is the blast radius.
#[expect(
    clippy::too_many_arguments,
    reason = "the eight inputs are the per-script load vocabulary (registry, entry, tiering, roots, limits, resolver, diagnostics); bundling them would obscure the call sites"
)]
#[expect(
    clippy::too_many_lines,
    reason = "one module load reads as one pipeline (sandbox build, exec, payload drain, tool bridge); splitting it would scatter the per-module blast-radius commentary"
)]
fn load_user_script(
    registry: &mut ToolRegistry,
    script: &std::path::Path,
    registry_tier: shadow_core::toolkit::ExtensionTier,
    extra_roots: &[std::path::PathBuf],
    tier: SandboxTier,
    limits: &SandboxLimits,
    vault: Option<&std::sync::Arc<dyn crate::sandbox::VaultResolver>>,
    load: &mut UserToolsLoad,
) {
    let warnings = &mut load.warnings;
    let root = script.parent().map_or_else(
        || std::path::PathBuf::from("."),
        std::path::Path::to_path_buf,
    );
    let sandbox = match LuaSandbox::with_vault_resolver(
        tier,
        root,
        extra_roots.to_vec(),
        limits.clone(),
        crate::sandbox::TerminalSink::Collected,
        vault,
    ) {
        Ok(sandbox) => sandbox,
        Err(error) => {
            warnings.push(format!(
                "{}: sandbox build failed: {error}",
                script.display()
            ));
            return;
        }
    };
    let Ok(source) = std::fs::read_to_string(script) else {
        warnings.push(format!(
            "{}: script is not readable UTF-8",
            script.display()
        ));
        return;
    };
    if let Err(error) = sandbox.exec(&source) {
        warnings.push(format!("{}: {error}", script.display()));
        return;
    }
    // Terminal writes during load are surfaced as diagnostics, never raw
    // stdout bytes (contract 164 review fix F3 — the session stdout may
    // be a protocol face or a TUI alternate screen).
    let terminal_text = load_terminal_text(&sandbox);
    if !terminal_text.is_empty() {
        warnings.push(format!(
            "{}: script wrote to shadow.terminal during load: {}",
            script.display(),
            terminal_text.trim_end()
        ));
    }
    let registrations = sandbox.take_registrations();
    let sandbox = Arc::new(sandbox);
    // REQ-SHADOW-043-LUA: commands and hooks drain into host-consumable
    // payloads. The sandbox arc rides every binding — the registry keys die
    // with the VM, so a dropped sandbox would strand them.
    let commands_loaded = registrations.commands.len();
    for command in registrations.commands {
        load.commands.push(LuaCommandBinding {
            name: command.name,
            script: script.to_path_buf(),
            sandbox: Arc::clone(&sandbox),
            function: std::sync::Arc::new(command.function),
        });
    }
    let hooks_loaded = registrations.hooks.len();
    for hook in registrations.hooks {
        load.hooks.push(LuaHookBinding {
            event: hook.event,
            script: script.to_path_buf(),
            sandbox: Arc::clone(&sandbox),
            function: std::sync::Arc::new(hook.function),
            name: hook.name,
            failure: hook.failure,
            on_timeout: hook.on_timeout,
        });
    }
    let tools = registrations.tools;
    if tools.is_empty() {
        // A module producing only commands and/or hooks has extension
        // surface — the "no tool registered" diagnostic is for a module
        // that registered nothing at all.
        if commands_loaded == 0 && hooks_loaded == 0 {
            warnings.push(format!(
                "{}: no tool registered (scripts must call shadow.register_tool)",
                script.display()
            ));
        }
        return;
    }
    for tool in tools {
        let name = tool.name.clone();
        // Name-shape gate (contract 012 revision single source, review
        // round fix): an out-of-shape script-side name never reaches the
        // wire tool table or the prompt listing — the same rejection
        // semantics as the MCP faces, through the ONE shared predicate
        // (`is_valid_extension_tool_name`). Rewriting would desync the
        // call name from the script's expectation; the skip is named in
        // a per-script diagnostic like every other registration refusal.
        if !shadow_core::toolkit::is_valid_extension_tool_name(&name) {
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
            shadow_core::toolkit::ExtensionRegisterOutcome::Registered => {}
            // A strictly lower-tier incumbent yielded: reported with
            // BOTH sides' origins — never a silent or misattributed
            // shadowing.
            shadow_core::toolkit::ExtensionRegisterOutcome::Replaced(incumbent) => {
                load.overridden.push(OverriddenTool {
                    name,
                    incumbent,
                    replaced_by: script.display().to_string(),
                });
            }
            // A built-in owns the name: refused and named (077).
            shadow_core::toolkit::ExtensionRegisterOutcome::RefusedByBuiltIn(_) => {
                warnings.push(format!(
                    "{}: tool `{name}` not registered (a built-in tool owns that name)",
                    script.display()
                ));
            }
            // A same-or-higher-tier extension owns the name (an MCP
            // server tool, or a script at this directory's own tier):
            // refused and named with the incumbent's tier.
            shadow_core::toolkit::ExtensionRegisterOutcome::RefusedByTier(incumbent) => {
                warnings.push(format!(
                    "{}: tool `{name}` not registered (owned by {incumbent})",
                    script.display()
                ));
            }
        }
    }
}

/// The hooks-host adapter (REQ-SHADOW-043-LUA): wraps one hook binding's
/// sandbox and registry key as a [`shadow_hooks::HookCallable`]. The
/// projection rule: a string (or nil) return is exit 0 with that stdout; a
/// table return serializes to JSON as the stdout, with exit 2 when its
/// `decision` field reads `block` or `blocked` (both spellings the hooks
/// decision parser already treats as one); any other return is a named
/// failure. The VM call runs under the sandbox deadline (`call` arms the
/// watchdog); the runner owns the blocking pool and the hook timeout.
pub struct LuaHookCallable {
    sandbox: std::sync::Arc<LuaSandbox>,
    function: std::sync::Arc<mlua::RegistryKey>,
}

// A registry key has no Debug face (the bindings carry the same
// hand-written shape) — the struct prints its name only.
impl std::fmt::Debug for LuaHookCallable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LuaHookCallable").finish_non_exhaustive()
    }
}

impl LuaHookCallable {
    /// Builds the adapter from a loaded hook binding's handles.
    #[must_use]
    pub fn new(
        sandbox: std::sync::Arc<LuaSandbox>,
        function: std::sync::Arc<mlua::RegistryKey>,
    ) -> Self {
        Self { sandbox, function }
    }
}

impl shadow_hooks::HookCallable for LuaHookCallable {
    fn call(&self, context_json: &str) -> Result<shadow_hooks::HookCallableOutcome, String> {
        // The context document rides one table argument; the callable reads
        // `args.context` (JSON text) — the same document a command hook
        // receives on stdin.
        let args = serde_json::json!({ "context": context_json });
        let lua_args = self
            .sandbox
            .json_to_lua(&args)
            .map_err(|error| format!("lua hook arguments: {error}"))?;
        let returned = self
            .sandbox
            .call(&self.function, lua_args)
            .map_err(|error| error.to_string())?;
        match &returned {
            mlua::Value::Nil => Ok(shadow_hooks::HookCallableOutcome {
                exit_code: 0,
                stdout: String::new(),
            }),
            // A string return is projected byte-faithfully. The UTF-8 check is
            // EXPLICIT and separately named: routing it through
            // `value_to_json` collapsed "the text is not UTF-8" into the
            // generic type error below, which sends every reader looking at
            // the hook's logic while the real cause is its encoding.
            mlua::Value::String(text) => {
                let bytes = text.as_bytes();
                let text = std::str::from_utf8(&bytes).map_err(|error| {
                    format!(
                        "lua hook returned a string that is not valid UTF-8 ({error}); \
                         hook text must be UTF-8"
                    )
                })?;
                Ok(shadow_hooks::HookCallableOutcome {
                    exit_code: 0,
                    stdout: text.to_owned(),
                })
            }
            other => {
                let kind = lua_type_name(other);
                let json = self.sandbox.value_to_json(returned).map_err(|error| {
                    format!("lua hook returned a {kind} that could not be serialized: {error}")
                })?;
                if !json.is_object() {
                    // A table that serializes to an array is the one shape
                    // worth spelling out: the script DID return a table, so
                    // "returned a table" alone would not tell its author what
                    // is wrong.
                    let detail = if kind == "table" {
                        format!(
                            "returned a table that is not a decision table: it serializes to a \
                             JSON {}",
                            json_type_name(&json)
                        )
                    } else {
                        format!("returned a {kind}")
                    };
                    return Err(format!(
                        "lua hook must return a string, nil or a decision table ({detail})"
                    ));
                }
                // A decision table whose `decision` is not a string would
                // project exit 0 and be read as "no objection" by every
                // consumer of the announcement — a typo (`true`, `1`) must
                // fail loudly instead of disarming the hook.
                if let Some(decision) = json.get("decision")
                    && !decision.is_string()
                {
                    return Err(format!(
                        "lua hook decision table field `decision` must be a string (got a JSON {})",
                        json_type_name(decision)
                    ));
                }
                let blocking = json
                    .get("decision")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|decision| decision == "block" || decision == "blocked");
                let stdout = serde_json::to_string(&json)
                    .map_err(|error| format!("lua hook return serialization: {error}"))?;
                Ok(shadow_hooks::HookCallableOutcome {
                    exit_code: if blocking { 2 } else { 0 },
                    stdout,
                })
            }
        }
    }
}

/// The Lua type name of a value, in the vocabulary a plugin author already
/// knows (`type(v)`): Lua 5.4 reports both integers and floats as `number`,
/// while mlua's own `type_name` splits them — a hook author who wrote `42`
/// should read "returned a number", not "returned a integer".
fn lua_type_name(value: &mlua::Value) -> &'static str {
    match value {
        mlua::Value::Integer(_) | mlua::Value::Number(_) => "number",
        other => other.type_name(),
    }
}

/// The JSON type name of a value, for diagnostics that must say WHICH shape
/// arrived instead of "another type".
fn json_type_name(value: &serde_json::Value) -> &'static str {
    match value {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}
