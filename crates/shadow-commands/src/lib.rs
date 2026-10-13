//! Slash command system (contract 014).

mod commands;

pub use commands::{
    Builtin, Command, CommandDispatcher, CommandError, CommandResult, PLUGIN_SEPARATOR,
    RenderCells, lua_command, mcp_prompt_command_name, parse_command_line, zip_prompt_arguments,
};

#[cfg(test)]
mod tests;
