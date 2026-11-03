//! MCP tools exposed through the built-in tool registry and approval pipeline
//! (contract 012).

use std::sync::Arc;

use futures::future::BoxFuture;
use shadow_core::toolkit::{
    InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput, ToolRegistry,
};
use shadow_execpolicy::Decision;

use crate::client::McpClient;
use crate::protocol::McpToolInfo;

/// A tool backed by one MCP server method. Shares the server client across all
/// of that server's tools so requests serialize on one connection.
#[derive(Debug)]
pub struct McpTool {
    server_name: String,
    client: ClientSlot,
    definition: ToolDefinition,
    trusted: bool,
}

/// The shared client behind one server's tools (contract 186 revision):
/// `Connected` is the historical shape; `Reserved` is the T0 face a
/// catalog-cache hit registers with — the advertised definition is
/// complete from the first request (the wire prefix never changes), and
/// the client fills the slot when the handshake lands. A call racing the
/// handshake (or hitting a server that never completes) fails with the
/// named-unreachable execution error, never a panic.
#[derive(Clone)]
enum ClientSlot {
    Connected(Arc<tokio::sync::Mutex<McpClient>>),
    Reserved,
}

impl std::fmt::Debug for ClientSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connected(_) => f.write_str("Connected"),
            Self::Reserved => f.write_str("Reserved"),
        }
    }
}

impl McpTool {
    /// Wraps one advertised tool.
    #[must_use]
    pub fn new(
        server_name: impl Into<String>,
        client: Arc<tokio::sync::Mutex<McpClient>>,
        info: McpToolInfo,
        trusted: bool,
    ) -> Self {
        Self::with_slot(server_name, ClientSlot::Connected(client), info, trusted)
    }

    /// Wraps one advertised tool over a RESERVED slot (contract 186
    /// revision): the definition rides the catalog cache (identical bytes
    /// to the eventual connected form, so the wire prefix is stable). The
    /// landing does NOT mutate this tool — the registry holds
    /// `Arc<dyn Tool>` — the wiring face builds a fresh connected
    /// [`McpTool::new`] and `ReservedHandle::connect` registers it over
    /// the same name (contract 186 revision; review finding MC-7 retired
    /// the unused in-place swap that implied a `&mut` path).
    #[must_use]
    pub fn reserved(server_name: impl Into<String>, info: McpToolInfo, trusted: bool) -> Self {
        Self::with_slot(server_name, ClientSlot::Reserved, info, trusted)
    }

    /// The shared constructor: the definition is IDENTICAL for both slot
    /// shapes — the catalog path must produce byte-stable wire entries.
    fn with_slot(
        server_name: impl Into<String>,
        client: ClientSlot,
        info: McpToolInfo,
        trusted: bool,
    ) -> Self {
        let definition = ToolDefinition {
            name: info.name.clone(),
            description: info.description,
            input_schema: info.input_schema,
            // Remote calls serialize on the shared client connection.
            is_concurrency_safe: false,
            interrupt_behavior: InterruptBehavior::Cancel,
            // MCP results are external server content.
            external_output: true,
            // Remote MCP tools expose no per-call outer-timeout argument.
            outer_timeout_arg: None,
            parks_on_operator: false,
            self_bounded: false,
            main_agent_only: false,
        };
        Self {
            server_name: server_name.into(),
            client,
            definition,
            trusted,
        }
    }
}

impl Tool for McpTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            // MCP tools are external extensions: they go through the same
            // approval pipeline as state-changing built-ins. A `Deny`/`Ask`
            // verdict blocks the call before any server request is made.
            if let Some(gate) = ctx.permission() {
                let verdict = gate.evaluate(&format!("mcp:{}", self.definition.name));
                match verdict.decision {
                    Decision::Deny => {
                        return Err(ToolError::PermissionRequired {
                            tool: self.definition.name.clone(),
                            reason: format!("{} (decision: deny)", verdict.permission_kind()),
                        });
                    }
                    Decision::Ask => {
                        return Err(ToolError::PermissionRequired {
                            tool: self.definition.name.clone(),
                            reason: format!("{} (decision: ask)", verdict.permission_kind()),
                        });
                    }
                    Decision::Allow => {}
                }
            }
            // The reserved face (contract 186 revision): a call before the
            // handshake landed (or against a server that never completes)
            // reports the named server as unreachable — the model can
            // retry later in the session, and the wire prefix is untouched.
            let ClientSlot::Connected(client) = &self.client else {
                return Err(ToolError::Execution {
                    tool: self.definition.name.clone(),
                    message: format!(
                        "server {} is not reachable yet (handshake pending or failed)",
                        self.server_name
                    ),
                });
            };
            let mut client = client.lock().await;
            // REQ-SHADOW-DEBUG: an MCP call is a network round inside a
            // tool — the tool card shows total time, this row names the
            // server and isolates the round-trip.
            let started = std::time::Instant::now();
            let called = client.call_tool(&self.definition.name, args).await;
            let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            let ok = called.is_ok();
            shadow_core::toolkit::debug::emit(ctx, || {
                shadow_core::toolkit::debug::DebugEvent::new(
                    shadow_core::toolkit::debug::DebugChannel::Tools,
                    format!(
                        "mcp server={} tool={} ok={ok} duration_ms={elapsed_ms}",
                        self.server_name, self.definition.name
                    ),
                )
                .field("server", &self.server_name)
                .field("tool", &self.definition.name)
                .field(shadow_core::toolkit::debug::FIELD_DURATION_MS, elapsed_ms)
                .field(shadow_core::toolkit::debug::FIELD_OK, ok)
            });
            let text = called.map_err(|e| ToolError::Execution {
                tool: self.definition.name.clone(),
                message: format!("{}: {e}", self.server_name),
            })?;
            let text = if self.trusted {
                text
            } else {
                // Untrusted output: the canonical contract-033 pipeline
                // (strip + control-char + <external-data> wrap); findings
                // surface in the wrapper so the neutralized content stays
                // observable in the model context and every tool_result
                // audit projection.
                let report = shadow_sanitize::strip_invisible(&text);
                let labels = report.finding_labels();
                let mut sanitized = shadow_sanitize::wrap_for_model_context(&report.clean, &labels);
                if !labels.is_empty() {
                    // MF-1 (2026-10-04 third-party review): the MCP
                    // attribution rides INSIDE the canonical findings
                    // prefix line — one prefix line, one wrapped block.
                    // The former shape prepended an attribution LINE over
                    // the canonical prefix line; the two-line stack was
                    // not recognized by the orchestrator chokepoint's
                    // wrapped-shape guard and re-wrapped to four markers,
                    // reproducing the 2026-09-12 double-wrap defect.
                    // `sanitized` here starts with the canonical prefix
                    // line (non-empty labels), so the server name is
                    // injected before its closing bracket — the resulting
                    // first line still starts with
                    // `SUSPICIOUS_CONTENT_PREFIX` and the second line is
                    // the boundary marker, exactly the shape the guard
                    // recognizes.
                    let attribution = format!(" (source: mcp:{})", self.server_name);
                    if let Some(closing) = sanitized.find("]\n") {
                        sanitized.insert_str(closing, &attribution);
                    }
                }
                sanitized
            };
            Ok(ToolOutput::ok(text))
        })
    }
}

/// The rejection diagnostic for an out-of-shape advertised name (review
/// round fix): ONE wording for both registration faces — the direct
/// [`register_mcp_tools`] path and the catalog
/// `register_from_catalog` path — so the two diagnostics cannot drift.
pub(crate) fn warn_invalid_tool_name(server: &str, tool: &str) {
    tracing::warn!(
        server = %server,
        tool = %tool,
        "mcp tool rejected: name violates [A-Za-z0-9_-]{{1,64}}"
    );
}

/// Reports one extension-tool takeover through the MCP face (review fix
/// V-3): a wired server's tool took a name a LOWER-tier extension tool
/// held — both sides named, never a silent shadowing (the same principle
/// the lua channel's `OverriddenTool` report enforces in the other
/// direction).
pub(crate) fn warn_replaced_extension(server: &str, tool: &str, incumbent: &str) {
    tracing::warn!(
        server = %server,
        tool = %tool,
        incumbent = %incumbent,
        "mcp tool replaced a lower-tier extension tool at the same name"
    );
}

/// One server's registration report: the refusals (each with its REAL
/// reason) and the takeovers (the MCP tool replaced a lower-tier extension
/// tool — named for the operator, never silent, contract 164 fourth
/// revision / review fix V-3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct McpRegistrationReport {
    /// Refused tools with why they were refused.
    pub skipped: Vec<(String, McpToolSkipReason)>,
    /// Tools that landed by REPLACING a lower-tier extension tool, paired
    /// with the replaced side's tier label.
    pub replaced: Vec<(String, &'static str)>,
}

/// Why a server-advertised tool was skipped at registration (review round
/// fix): the operator-facing wiring warning names the REAL reason instead
/// of folding every skip into the name-collision wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpToolSkipReason {
    /// The bare name collided with an already-registered tool (a built-in,
    /// an earlier server's tool, or two tools from one server — contract
    /// 077).
    NameCollision,
    /// The name violates the extension-tool shape `[A-Za-z0-9_-]{1,64}`
    /// (contract 012 revision, review fix PR-2/D2③).
    InvalidName,
}

/// Registers every advertised tool after the existing (built-in) tools,
/// preserving registration order (内建 → 扩展 → MCP, contract 012).
///
/// Registration goes through the tier-arbitrated extension guard
/// (`ToolRegistry::register_extension_replacing`, contract 077 + 164 fourth
/// revision): a name owned by a BUILT-IN is refused — a server advertising
/// `read` can never hijack the built-in file reader — a name owned by an
/// equal-or-higher extension tier (an earlier server's tool, or two tools
/// from one server) is refused, and a name owned by a LOWER-tier extension
/// tool (a lua script tool) is TAKEN OVER, reported through
/// [`McpRegistrationReport::replaced`] so the displacement is never silent
/// (review fix V-3). A tool whose name violates the shared extension-name
/// shape ([`shadow_core::toolkit::is_valid_extension_tool_name`], contract
/// 012 revision, review fix PR-2/D2③) is rejected with a warn diagnostic:
/// the name rides VERBATIM into the wire tool table and the prompt listing
/// (no server prefix), so rewriting would desynchronize the call name from
/// the server's expectation — rejection is the only self-consistent arm.
pub fn register_mcp_tools(
    registry: &ToolRegistry,
    server_name: &str,
    client: &Arc<tokio::sync::Mutex<McpClient>>,
    tools: Vec<McpToolInfo>,
    trusted: bool,
) -> McpRegistrationReport {
    let mut report = McpRegistrationReport::default();
    for info in tools {
        if !shadow_core::toolkit::is_valid_extension_tool_name(&info.name) {
            warn_invalid_tool_name(server_name, &info.name);
            report
                .skipped
                .push((info.name, McpToolSkipReason::InvalidName));
            continue;
        }
        let name = info.name.clone();
        match registry.register_extension_replacing(
            Arc::new(McpTool::new(server_name, Arc::clone(client), info, trusted)),
            shadow_core::toolkit::ExtensionTier::Mcp,
        ) {
            shadow_core::toolkit::ExtensionRegisterOutcome::Registered => {}
            shadow_core::toolkit::ExtensionRegisterOutcome::Replaced(incumbent) => {
                warn_replaced_extension(server_name, &name, incumbent);
                report.replaced.push((name, incumbent));
            }
            shadow_core::toolkit::ExtensionRegisterOutcome::RefusedByBuiltIn(_)
            | shadow_core::toolkit::ExtensionRegisterOutcome::RefusedByTier(_) => {
                report
                    .skipped
                    .push((name, McpToolSkipReason::NameCollision));
            }
        }
    }
    report
}
