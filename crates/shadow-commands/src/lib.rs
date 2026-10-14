//! Slash command system (contract 014).

mod commands;
mod loader;

pub use commands::{
    Builtin, Command, CommandDispatcher, CommandError, CommandResult, PLUGIN_SEPARATOR,
    RenderCells, lua_command, mcp_prompt_command_name, parse_command_line, zip_prompt_arguments,
};
pub use loader::{
    MarkdownCommand, MarkdownScan, invalid_command_name_reason, scan_markdown_commands,
};

#[cfg(test)]
mod tests;
