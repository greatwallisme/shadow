//! Lua-registered tools bridged into the shadow tool registry (contract 015).

use std::sync::Arc;

use futures::future::BoxFuture;
use shadow_core::tools::{
    InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput, ToolRegistry,
};

use crate::register::RegisteredTool;
use crate::sandbox::{LuaSandbox, SandboxError};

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
