//! Extension wiring: web tools, MCP, LSP, Lua — the ONE home for the four
//! entries' extension assembly (opt-cli §2.1, batch B17 phase 2).
//!
//! # Why the order is per-entry and not one sequence
//!
//! `ToolRegistry` is an `indexmap::IndexMap`, so the provider's `tools` array is
//! emitted in REGISTRATION order (contract 006 §7.1, pinned by shadow-core's
//! `schema order follows registration order`). Reordering two registrations
//! therefore moves the cache prefix and burns the steady-state hit rate — the
//! `AGENTS.md` red line. The entries do not share one order:
//!
//! - `interactive` wires LSP **before** starting the background MCP handshake;
//! - `run` / `rpc` / `serve` await the MCP aggregate **before** wiring LSP.
//!
//! So there are two functions, [`wire_interactive`] and [`wire_headless`], each
//! transcribing one frozen sequence. Collapsing them into one would silently
//! move three entries' wire bytes — the simplification this batch forbids.
//!
//! # Contract 207: one gate, four entries
//!
//! What the entries DO differ on is whether any extension face runs at all:
//! under the Minimal profile every face (web tools, MCP, LSP, Lua) stands
//! down, because Minimal's tool set is the six-tool core and nothing else.
//! That is a property of the PROFILE, so [`extension_gates_open`] reads the
//! profile and nothing else. `rpc` used to be exempt (it had no profile
//! parameter when contract 207 landed); the parameter exists now and the
//! exemption is gone, so a future entry cannot reintroduce one by calling with
//! a different flag.
//!
//! # What stays with each entry
//!
//! Everything that differs in CONTENT rather than in position: the approval and
//! question gates, `without_file_history`, the additional-dir seed, the
//! persistence faces, and each entry's error reporter. The stage takes an owned
//! [`ToolContext`] and hands one back, so an entry may prepare its gates before
//! the call (rpc / serve) or after it (interactive) exactly as it did before.

use std::sync::Arc;

use shadow_core::toolkit::{ToolContext, ToolRegistry};

use crate::run::McpBackgroundWiring;

/// What the caller knows before wiring extensions.
pub(crate) struct ExtensionFaces<'a> {
    pub config: Option<&'a shadow_config::Config>,
    pub profile: shadow_protocol::StartupProfile,
    pub cwd: &'a std::path::Path,
    /// Whether the caller consumes script-registered commands. `interactive`
    /// does (its dispatcher registers them); the headless faces do not, so they
    /// report the script-registered commands once per script through the shared
    /// narrowing diagnostic.
    pub consumes_lua_commands: bool,
}

/// Everything the extension stage produced, minus the background handle.
pub(crate) struct WiredExtensions {
    /// The FINAL registry: every extension face has registered by the time this
    /// is returned (the background-MCP case is the exception — see
    /// [`wire_interactive`], whose landing arm grows the table later).
    pub registry: Arc<ToolRegistry>,
    /// The context with the contract-204 LSP faces attached.
    pub context: ToolContext,
    /// Contract 204: the session-exit reaping face.
    pub lsp_manager: Option<Arc<shadow_lsp::LspManager>>,
    /// Contract 012: wiring failures for the session event stream. Only `run`
    /// owns a session at wiring time; the other entries route them to stderr.
    pub mcp_wiring_warnings: Vec<shadow_mcp::McpWiringWarning>,
    /// The MCP server reports (`mcp.servers` on the rpc frame, contract 183).
    pub mcp_reports: Vec<shadow_mcp::McpServerReport>,
    /// Contract 221: the runtime flag state the loop holds for `/experimental`
    /// (`None` when the experimental channel is closed, contract 207).
    pub flags: Option<Arc<shadow_flags::FlagState>>,
    /// REQ-SHADOW-043-CLI: the resolved Lua payloads (commands + hook specs).
    pub lua_load: shadow_lua::UserToolsLoad,
}

/// The interactive face's result: also carries the background wiring handle the
/// event loop lands (contract 186).
pub(crate) struct InteractiveExtensions {
    pub wired: WiredExtensions,
    pub background: McpBackgroundWiring,
}

/// Wires the interactive entry's extensions: web tools, the LSP route table,
/// the LSP context faces, then the BACKGROUND MCP handshake start.
///
/// This body IS the frozen registration sequence; anything that reads as
/// "tidying" here is a cache-prefix change.
pub(crate) async fn wire_interactive(
    mut registry: ToolRegistry,
    context: ToolContext,
    faces: &ExtensionFaces<'_>,
) -> Result<InteractiveExtensions, String> {
    register_web_tools(&mut registry, &context, faces);
    let (lsp_manager, context) = wire_lsp(&registry, context, faces);
    // Contract 186: declared MCP servers never block the first frame — the
    // handshakes start only now, after the T0 table is complete, and land from
    // the event loop's wiring arm.
    let background =
        crate::run::mcp_background_wiring_for_profile(&registry, faces.config, faces.profile);
    let (flags, lua_load) = wire_lua(&mut registry, faces).await?;
    Ok(InteractiveExtensions {
        wired: WiredExtensions {
            registry: Arc::new(registry),
            context,
            lsp_manager,
            mcp_wiring_warnings: Vec::new(),
            mcp_reports: Vec::new(),
            flags,
            lua_load,
        },
        background,
    })
}

/// Wires a one-shot entry's extensions: web tools, the AWAITED MCP aggregate,
/// then LSP plus its context faces.
///
/// This body IS the frozen registration sequence for `run` / `rpc` / `serve`.
pub(crate) async fn wire_headless(
    mut registry: ToolRegistry,
    context: ToolContext,
    faces: &ExtensionFaces<'_>,
) -> Result<WiredExtensions, String> {
    register_web_tools(&mut registry, &context, faces);
    let mut mcp_reports = Vec::new();
    let mut mcp_wiring_warnings = Vec::new();
    if extension_gates_open(faces) {
        let (reports, _failed, warnings) =
            crate::run::wire_mcp_into_registry(&registry, faces.config).await;
        mcp_reports = reports;
        mcp_wiring_warnings = warnings;
    }
    let (lsp_manager, context) = wire_lsp(&registry, context, faces);
    let (flags, lua_load) = wire_lua(&mut registry, faces).await?;
    Ok(WiredExtensions {
        registry: Arc::new(registry),
        context,
        lsp_manager,
        mcp_wiring_warnings,
        mcp_reports,
        flags,
        lua_load,
    })
}

/// Contract 156 / 206 / 207: `web_search` and `web_fetch` enter the table only
/// with a resolved provider credential, and only when the extension gates are
/// open — both sit outside the Minimal core six.
fn register_web_tools(
    registry: &mut ToolRegistry,
    context: &ToolContext,
    faces: &ExtensionFaces<'_>,
) {
    if extension_gates_open(faces) {
        shadow_core::builtin::register_web_tools(registry, context.web_search().is_some());
    }
}

/// Contract 203/204/207: the `lsp` route tool plus its two context faces
/// (edit-sync hook + turn-boundary diagnostics source). Zero `[lsp]` config
/// leaves everything untouched — the zero-surface face.
fn wire_lsp(
    registry: &ToolRegistry,
    context: ToolContext,
    faces: &ExtensionFaces<'_>,
) -> (Option<Arc<shadow_lsp::LspManager>>, ToolContext) {
    if !extension_gates_open(faces) {
        return (None, context);
    }
    let lsp_manager = crate::run::wire_lsp_into_registry(registry, faces.config);
    let context = crate::run::attach_lsp_faces(context, lsp_manager.as_ref());
    (lsp_manager, context)
}

/// Contract 164 / 207 / 221 and REQ-SHADOW-043-CLI: user Lua tool scripts
/// register LAST — a double-gated (config + flag) experimental channel behind
/// every first-class face. Under Minimal the flag state is neither computed nor
/// validated, so no `[flags]` parse failure and no expired-flag warning can
/// exist where the channel never opens.
async fn wire_lua(
    registry: &mut ToolRegistry,
    faces: &ExtensionFaces<'_>,
) -> Result<
    (
        Option<Arc<shadow_flags::FlagState>>,
        shadow_lua::UserToolsLoad,
    ),
    String,
> {
    if !extension_gates_open(faces) {
        return Ok((None, shadow_lua::UserToolsLoad::default()));
    }
    let flags = crate::run::flag_state_from(faces.config)?;
    let lua_load =
        crate::run::wire_lua_into_registry(registry, &flags, faces.config, faces.cwd).await?;
    if !faces.consumes_lua_commands {
        // The load warnings print inside the wire (one sink); a face with no
        // command dispatcher still has the script-registered commands as its
        // unconsumed channel — reported once per script.
        crate::run::warn_unconsumed_lua_commands(&lua_load);
    }
    Ok((Some(flags), lua_load))
}

/// Whether this entry's extension wiring is open. Contract 207: ALL FOUR
/// entries close every extension face under the Minimal profile — the gate is
/// a property of the profile alone, never of the entry, so no face can drift
/// into its own treatment.
fn extension_gates_open(faces: &ExtensionFaces<'_>) -> bool {
    !faces.profile.is_minimal()
}
