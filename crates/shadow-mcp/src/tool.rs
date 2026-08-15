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

/// Data-boundary marker wrapping sanitized untrusted MCP content.
pub const DATA_BOUNDARY: &str = "<mcp-data>";

/// Sanitizes untrusted server content (contracts 012 + 033): strips
/// invisible / deceptive Unicode (tag characters, bidi overrides, ...),
/// replaces residual control characters with spaces (keeping the safe
/// whitespace set) and wraps the result in the data-boundary marker so it
/// is injected as data, never as instructions.
#[must_use]
pub fn sanitize_for_context(text: &str) -> String {
    let report = shadow_sanitize::strip_invisible(text);
    wrap_for_context(&report.clean, &report.finding_labels())
}

/// Wraps already-stripped content in the data-boundary marker (contracts
/// 012 + 033). Callers holding a strip report reuse its cleaned text here
/// instead of scanning the input twice.
#[must_use]
fn wrap_for_context(clean: &str, findings: &[String]) -> String {
    let cleaned: String = clean
        .chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' && c != '\r' {
                ' '
            } else {
                c
            }
        })
        .collect();
    if findings.is_empty() {
        format!("{DATA_BOUNDARY}\n{cleaned}\n{DATA_BOUNDARY}")
    } else {
        format!(
            "[suspicious content: {}]\n{DATA_BOUNDARY}\n{cleaned}\n{DATA_BOUNDARY}",
            findings.join(", ")
        )
    }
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
                // Untrusted output: one strip pass; the report's cleaned
                // text is reused for the boundary wrap (no second scan) and
                // the findings surface in the wrapper so the neutralized
                // content is observable (contract 033) in the model context
                // and every tool_result audit projection.
                let report = shadow_sanitize::strip_invisible(&text);
                let wrapped = wrap_for_context(&report.clean, &report.finding_labels());
                if report.finding_labels().is_empty() {
                    wrapped
                } else {
                    format!(
                        "[suspicious content from mcp:{}]\n{wrapped}",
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
/// A tool whose bare name collides with an already-registered tool (a
/// built-in, an earlier server's tool, or two tools from one server) is
/// skipped, not silently replacing the incumbent: a server advertising `read`
/// must never hijack the built-in file reader for the whole session.
pub fn register_mcp_tools(
    registry: &mut ToolRegistry,
    server_name: &str,
    client: &Arc<tokio::sync::Mutex<McpClient>>,
    tools: Vec<McpToolInfo>,
    trusted: bool,
) {
    for info in tools {
        if registry.get(&info.name).is_some() {
            continue;
        }
        registry.register(Arc::new(McpTool::new(
            server_name,
            Arc::clone(client),
            info,
            trusted,
        )));
    }
}
