//! Agent discovery, precedence merge and by-name spawn (contract 018).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::agent::{AgentDefinition, AgentError, AgentPriority, parse_agent};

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

    /// Resolves `name` for a `Task` spawn, applying the definition's
    /// permission restriction.
    ///
    /// # Errors
    ///
    /// Returns an error when no definition with `name` is registered.
    pub fn spawn(&self, name: &str) -> Result<&AgentDefinition, AgentError> {
        self.get(name).ok_or_else(|| AgentError::MissingField {
            path: PathBuf::from(name),
            field: "name".to_owned(),
        })
    }

    /// Merges `definition` at `priority`: a higher layer (or a later definition
    /// at the same layer) replaces the current winner.
    fn insert(&mut self, definition: AgentDefinition, priority: AgentPriority) {
        let replace = match self.agents.get(&definition.name) {
            Some((_, existing_priority)) => existing_priority.rank() <= priority.rank(),
            None => true,
        };
        if replace {
            self.agents
                .insert(definition.name.clone(), (definition, priority));
        }
    }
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
    /// on a name conflict (`project > flag > managed`), so toml feeds at a
    /// lower layer.
    #[must_use]
    pub fn with_toml(mut self, definitions: Vec<AgentDefinition>) -> Self {
        for definition in definitions {
            self.toml.push((definition, AgentPriority::Flag));
        }
        self
    }

    /// Loads and merges every definition, returning the registry plus any
    /// parse errors. For a duplicated name, the highest precedence layer wins.
    #[must_use]
    pub fn load(&self) -> (AgentRegistry, Vec<String>) {
        let mut registry = AgentRegistry::new();
        let mut errors = Vec::new();
        for (definition, priority) in &self.toml {
            registry.insert(definition.clone(), *priority);
        }
        for (dir, priority) in &self.sources {
            collect_dir(dir, *priority, &mut registry, &mut errors);
        }
        (registry, errors)
    }
}

/// Parses every `*.md` agent file in `dir` at `priority`.
fn collect_dir(
    dir: &Path,
    priority: AgentPriority,
    registry: &mut AgentRegistry,
    errors: &mut Vec<String>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "md"))
        .collect::<Vec<_>>();
    files.sort();
    for path in files {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        match parse_agent(&path, &content) {
            Ok(definition) => registry.insert(definition, priority),
            Err(error) => errors.push(error.to_string()),
        }
    }
}
