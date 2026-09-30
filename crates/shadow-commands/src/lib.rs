//! Slash command system (contract 014).

mod commands;

pub use commands::{
    Builtin, Command, CommandDispatcher, CommandError, CommandResult, PLUGIN_SEPARATOR,
    lua_command, mcp_prompt_command_name, zip_prompt_arguments,
};

#[cfg(test)]
mod tests;
