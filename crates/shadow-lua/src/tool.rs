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
                other => other.to_string().unwrap_or_default(),
            };
            Ok(ToolOutput::ok(text))
        })
    }
}

/// Registers every tool a sandbox script declared, after any existing tools.
pub fn register_lua_tools(
    registry: &mut ToolRegistry,
    sandbox: &Arc<LuaSandbox>,
    tools: Vec<RegisteredTool>,
) {
    for tool in tools {
        registry.register(Arc::new(LuaTool::new(Arc::clone(sandbox), tool)));
    }
}

/// Maps a sandbox error into a tool error, carrying the tool name.
fn lua_tool_error(tool: &str, error: &SandboxError) -> ToolError {
    ToolError::Execution {
        tool: tool.to_owned(),
        message: error.to_string(),
    }
}
