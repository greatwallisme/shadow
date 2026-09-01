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
    client: Arc<tokio::sync::Mutex<McpClient>>,
    definition: ToolDefinition,
    trusted: bool,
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
            let mut client = self.client.lock().await;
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
                    format!(
                        "[suspicious content from mcp:{}]\n{sanitized}",
                        self.server_name
                    )
                }
            };
            Ok(ToolOutput::ok(text))
        })
    }
}

/// Registers every advertised tool after the existing (built-in) tools,
/// preserving registration order (内建 → 扩展 → MCP, contract 012).
///
/// Registration goes through the single-source extension guard
/// (`ToolRegistry::register_extension`, contract 077): a tool whose bare name
/// collides with an already-registered tool (a built-in, an earlier server's
/// tool, or two tools from one server) is skipped, never silently replacing
/// the incumbent — a server advertising `read` must never hijack the built-in
/// file reader for the whole session. Returns the skipped tool names.
pub fn register_mcp_tools(
    registry: &mut ToolRegistry,
    server_name: &str,
    client: &Arc<tokio::sync::Mutex<McpClient>>,
    tools: Vec<McpToolInfo>,
    trusted: bool,
) -> Vec<String> {
    tools
        .into_iter()
        .filter_map(|info| {
            registry.register_extension(Arc::new(McpTool::new(
                server_name,
                Arc::clone(client),
                info,
                trusted,
            )))
        })
        .collect()
}
