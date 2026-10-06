//! Agent discovery, layered precedence merge and diagnostics (contract 018).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::agent::{AgentDefinition, AgentPriority, parse_agent};

/// A registry of resolved agent definitions, one winner per name.
#[derive(Debug, Clone, Default)]
pub struct AgentRegistry {
    agents: BTreeMap<String, (AgentDefinition, AgentPriority)>,
}

impl AgentRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The winning definition for `name`, if any.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&AgentDefinition> {
        self.agents.get(name).map(|(definition, _)| definition)
    }

    /// Registered agent names in alphabetical order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.agents.keys().map(String::as_str)
    }

    /// True when no agents are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// Merges `definition` at `priority`: a higher layer (or a later definition
    /// at the same layer) replaces the current winner. Returns which arm fired —
    /// the loader surfaces BOTH arms as diagnostics (agents audit AG-5: agent
    /// shadowing used to be the workspace's only silent override path, and the
    /// ignored-loser arm stayed silent after the winner arm was fixed, so a
    /// lower layer arriving after a higher one still masqueraded as "no such
    /// agent").
    fn insert(&mut self, definition: AgentDefinition, priority: AgentPriority) -> InsertOutcome {
        match self.agents.get(&definition.name).map(|(_, rank)| *rank) {
            None => {
                self.agents
                    .insert(definition.name.clone(), (definition, priority));
                InsertOutcome::First
            }
            Some(existing) if existing.rank() <= priority.rank() => {
                self.agents
                    .insert(definition.name.clone(), (definition, priority));
                InsertOutcome::Replaced(existing)
            }
            Some(existing) => InsertOutcome::Ignored(existing),
        }
    }
}

/// The outcome of one precedence-merge insert: every arm is observable so no
/// merge decision can stay silent (agents audit AG-5).
enum InsertOutcome {
    /// First definition under this name — nothing to report.
    First,
    /// The incoming definition won; the payload is the replaced layer.
    Replaced(AgentPriority),
    /// The existing winner held; the payload is its layer.
    Ignored(AgentPriority),
}

/// The name-override diagnostic (agents audit AG-5, the winner arm).
fn override_message(name: &str, previous: AgentPriority, current: AgentPriority) -> String {
    // NA-12 (批4c1): a same-layer replacement means a SECOND file in one
    // layer took the name — "X replaced X" reads like a bug, so the branch
    // says what happened instead.
    if previous == current {
        return format!(
            "agent `{name}`: a second {} layer definition replaced the earlier one",
            current.label()
        );
    }
    format!(
        "agent `{name}`: the {} layer definition replaced the {} layer definition",
        current.label(),
        previous.label()
    )
}

/// The name-ignored diagnostic (agents audit AG-5, the loser arm): a
/// silently-unused definition file must stay distinguishable from a
/// missing one.
fn ignored_message(name: &str, kept: AgentPriority, incoming: AgentPriority) -> String {
    format!(
        "agent `{name}`: the incoming {} layer definition was ignored — the {} layer \
         definition owns the name",
        incoming.label(),
        kept.label()
    )
}

/// Discovers and merges agent definitions from layered `.shadow/agents`
/// directories — the SINGLE definition surface (the former `shadow.toml`
/// lightweight fallback was removed unwired on 2026-09-22: no production
/// call site ever existed, and a toml value cannot carry the body that is
/// the agent's identity layer).
#[derive(Debug, Default)]
pub struct AgentLoader {
    sources: Vec<(PathBuf, AgentPriority)>,
}

impl AgentLoader {
    /// An empty loader.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a `.shadow/agents` directory at a precedence layer.
    #[must_use]
    pub fn with_source(mut self, dir: impl Into<PathBuf>, priority: AgentPriority) -> Self {
        self.sources.push((dir.into(), priority));
        self
    }

    /// Loads and merges every definition, returning the registry plus
    /// diagnostics: parse errors, unreadable directories / files (agents
    /// audit AG-4) and both precedence-merge arms — the replacement AND the
    /// ignored-loser notices (AG-5). For a duplicated name, the highest
    /// precedence layer wins.
    #[must_use]
    pub fn load(&self) -> (AgentRegistry, Vec<String>) {
        let mut registry = AgentRegistry::new();
        let mut diagnostics = Vec::new();
        for (dir, priority) in &self.sources {
            collect_dir(dir, *priority, &mut registry, &mut diagnostics);
        }
        (registry, diagnostics)
    }
}

/// Parses every `*.md` agent file in `dir` at `priority`.
fn collect_dir(
    dir: &Path,
    priority: AgentPriority,
    registry: &mut AgentRegistry,
    diagnostics: &mut Vec<String>,
) {
    // A missing directory is the normal default (no agents configured) and
    // stays quiet; any OTHER read failure is reported instead of masquerading
    // as "no agents defined" (agents audit AG-4, the skills-discovery
    // discipline).
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                diagnostics.push(format!(
                    "cannot read agent directory {}: {error}",
                    dir.display()
                ));
            }
            return;
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "md") {
                    files.push(path);
                }
            }
            // A read_dir ITERATION error (a concurrent mutation, a per-entry
            // permission failure) used to be swallowed by
            // `filter_map(Result::ok)` — a partial listing masqueraded as the
            // complete one (AG-4, the same discipline as the open failure).
            Err(error) => diagnostics.push(format!(
                "cannot enumerate agent directory {}: {error}",
                dir.display()
            )),
        }
    }
    files.sort();
    for path in files {
        // A permission failure or a non-UTF-8 file used to be skipped in
        // silence — indistinguishable from the file not existing (AG-4).
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) => {
                diagnostics.push(format!(
                    "cannot read agent definition {}: {error}",
                    path.display()
                ));
                continue;
            }
        };
        match parse_agent(&path, &content) {
            Ok(definition) => {
                let name = definition.name.clone();
                match registry.insert(definition, priority) {
                    InsertOutcome::First => {}
                    InsertOutcome::Replaced(previous) => {
                        diagnostics.push(override_message(&name, previous, priority));
                    }
                    InsertOutcome::Ignored(kept) => {
                        diagnostics.push(ignored_message(&name, kept, priority));
                    }
                }
            }
            Err(error) => diagnostics.push(error.to_string()),
        }
    }
}
