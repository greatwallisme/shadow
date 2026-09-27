//! MCP tools exposed through the built-in tool registry and approval pipeline
//! (contract 012).

use std::sync::Arc;

use futures::future::BoxFuture;
use shadow_core::tools::{
    InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput, ToolRegistry,
};
use shadow_execpolicy::Decision;

use crate::client::McpClient;
use crate::protocol::McpToolInfo;

/// Sanitizes untrusted server content (contracts 012 + 033). Delegates to
/// the workspace-canonical pipeline in `shadow-sanitize` — the same
/// function, marker and findings format the built-in tool outputs use, so
/// the MCP path can never drift from the bash/read/grep path.
#[must_use]
pub fn sanitize_for_context(text: &str) -> String {
    shadow_sanitize::sanitize_for_model_context(text)
}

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
    /// to the eventual connected form, so the wire prefix is stable); the
    /// handshake swaps the slot through [`McpTool::connect_reserved`].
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

    /// Swaps a reserved slot to its connected client (the landing path).
    /// The definition is untouched: the wire face never changes.
    pub fn connect_reserved(&mut self, client: Arc<tokio::sync::Mutex<McpClient>>) {
        debug_assert!(
            matches!(self.client, ClientSlot::Reserved),
            "connect_reserved on an already-connected tool"
        );
        self.client = ClientSlot::Connected(client);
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
            if let Some(gate) = &ctx.permission {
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
            let text = client
                .call_tool(&self.definition.name, args)
                .await
                .map_err(|e| ToolError::Execution {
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
                let sanitized = shadow_sanitize::sanitize_for_model_context(&text);
                if shadow_sanitize::strip_invisible(&text)
                    .finding_labels()
                    .is_empty()
                {
                    sanitized
                } else {
                    // The attribution prefix shares the shadow-sanitize
                    // findings stem, so the wrapped-shape guard recognizes
                    // this shape at the orchestrator chokepoint.
                    format!(
                        "{}from mcp:{}]\n{sanitized}",
                        shadow_sanitize::SUSPICIOUS_CONTENT_PREFIX,
                        self.server_name
                    )
                }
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
/// Registration goes through the single-source extension guard
/// (`ToolRegistry::register_extension`, contract 077): a tool whose bare name
/// collides with an already-registered tool (a built-in, an earlier server's
/// tool, or two tools from one server) is skipped, never silently replacing
/// the incumbent — a server advertising `read` must never hijack the built-in
/// file reader for the whole session. A tool whose name violates the shared
/// extension-name shape ([`shadow_core::tools::is_valid_extension_tool_name`],
/// contract 012 revision, review fix PR-2/D2③) is rejected with a warn
/// diagnostic: the name rides VERBATIM into the wire tool table and the
/// prompt listing (no server prefix), so rewriting would desynchronize the
/// call name from the server's expectation — rejection is the only
/// self-consistent arm. Returns each skipped tool's name with the REAL
/// reason, so the wiring warning cannot misreport a shape rejection as a
/// collision.
pub fn register_mcp_tools(
    registry: &ToolRegistry,
    server_name: &str,
    client: &Arc<tokio::sync::Mutex<McpClient>>,
    tools: Vec<McpToolInfo>,
    trusted: bool,
) -> Vec<(String, McpToolSkipReason)> {
    tools
        .into_iter()
        .filter_map(|info| {
            if !shadow_core::tools::is_valid_extension_tool_name(&info.name) {
                warn_invalid_tool_name(server_name, &info.name);
                return Some((info.name, McpToolSkipReason::InvalidName));
            }
            registry
                .register_extension(
                    Arc::new(McpTool::new(server_name, Arc::clone(client), info, trusted)),
                    shadow_core::tools::ExtensionTier::Mcp,
                )
                .map(|name| (name, McpToolSkipReason::NameCollision))
        })
        .collect()
}
