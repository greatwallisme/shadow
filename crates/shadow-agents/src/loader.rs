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

    /// The number of registered agents.
    #[must_use]
    pub fn len(&self) -> usize {
        self.agents.len()
    }

    /// True when no agents are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// Merges `definition` at `priority`: a higher layer (or a later definition
    /// at the same layer) replaces the current winner. Returns the precedence
    /// layer of the REPLACED definition, or `None` when nothing was replaced —
    /// the loader surfaces a replacement as a diagnostic (agents audit AG-5:
    /// agent shadowing used to be the workspace's only silent override path,
    /// while lua tool takeovers and built-in collisions both warn).
    fn insert(
        &mut self,
        definition: AgentDefinition,
        priority: AgentPriority,
    ) -> Option<AgentPriority> {
        let replace = match self.agents.get(&definition.name) {
            Some((_, existing_priority)) => existing_priority.rank() <= priority.rank(),
            None => true,
        };
        if replace {
            self.agents
                .insert(definition.name.clone(), (definition, priority))
                .map(|(_, previous)| previous)
        } else {
            None
        }
    }
}

/// The name-override diagnostic (agents audit AG-5).
fn override_message(name: &str, previous: AgentPriority, current: AgentPriority) -> String {
    format!(
        "agent `{name}`: the {} layer definition replaced the {} layer definition",
        current.label(),
        previous.label()
    )
}

/// Discovers and merges agent definitions from layered sources.
#[derive(Debug, Default)]
pub struct AgentLoader {
    sources: Vec<(PathBuf, AgentPriority)>,
    toml: Vec<(AgentDefinition, AgentPriority)>,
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

    /// Adds lightweight agents defined in `shadow.toml`. Files win over toml
    /// on a name conflict (`project > flag > managed`), so toml feeds at the
    /// `flag` layer (see [`AgentPriority::Flag`] for the label's history).
    #[must_use]
    pub fn with_toml(mut self, definitions: Vec<AgentDefinition>) -> Self {
        for definition in definitions {
            self.toml.push((definition, AgentPriority::Flag));
        }
        self
    }

    /// Loads and merges every definition, returning the registry plus
    /// diagnostics: parse errors, unreadable directories / files (agents
    /// audit AG-4) and name-override notices (AG-5). For a duplicated name,
    /// the highest precedence layer wins.
    #[must_use]
    pub fn load(&self) -> (AgentRegistry, Vec<String>) {
        let mut registry = AgentRegistry::new();
        let mut diagnostics = Vec::new();
        for (definition, priority) in &self.toml {
            let name = definition.name.clone();
            if let Some(previous) = registry.insert(definition.clone(), *priority) {
                diagnostics.push(override_message(&name, previous, *priority));
            }
        }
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
    let mut files = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "md"))
        .collect::<Vec<_>>();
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
                if let Some(previous) = registry.insert(definition, priority) {
                    diagnostics.push(override_message(&name, previous, priority));
                }
            }
            Err(error) => diagnostics.push(error.to_string()),
        }
    }
}
