//! Config and extension hot reload (contract 019).
//!
//! Dual trigger: a debounced file watcher ([`DebouncedWatcher`]) for automatic
//! reloads and a manual `/reload` path. Changes are classified by scope
//! (hot-reload / immediate / restart), reported with added / modified /
//! deleted counts, and flagged for cache-prefix rebuild when the system prompt
//! or toolset is affected.

pub mod diff;
pub mod report;
pub mod watcher;

pub use diff::settings_diff_summary;
pub use report::{
    ChangeOp, ReloadChange, ReloadKind, ReloadReport, ReloadScope, classify_config_key,
    classify_scope, compute_changes, config_changes, diff_named, fingerprint, fingerprint_skill,
    reload_agents, reload_commands, reload_skills,
};
pub use watcher::DebouncedWatcher;

#[cfg(test)]
mod tests;
