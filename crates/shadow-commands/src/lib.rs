//! Slash command system (contract 014).

mod commands;

pub use commands::{
    Builtin, Command, CommandDispatcher, CommandError, CommandResult, PLUGIN_SEPARATOR, lua_command,
};

#[cfg(test)]
mod tests;
