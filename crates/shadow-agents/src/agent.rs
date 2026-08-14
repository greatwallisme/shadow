//! Custom agent definitions (contract 018).
//!
//! `.shadow/agents/*.md` frontmatter defines agents with a fixed precedence
//! (`built-in > plugin > user > project > flag > managed`; the same name in a
//! higher layer wins). There is deliberately no `temperature` field — the
//! model does not expose that parameter.

use std::path::{Path, PathBuf};

use thiserror::Error;

/// Errors produced while parsing an agent definition.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AgentError {
    /// The file is missing its frontmatter block.
    #[error("agent `{path}` is missing frontmatter")]
    MissingFrontmatter { path: PathBuf },
    /// A required field (`name` / `description`) is absent.
    #[error("agent `{path}` is missing required field `{field}`")]
    MissingField { path: PathBuf, field: String },
    /// A frontmatter value could not be parsed.
    #[error("agent `{path}` has invalid `{field}` value: {detail}")]
    InvalidValue {
        path: PathBuf,
        field: String,
        detail: String,
    },
}

/// Precedence layer of an agent definition (contract 018).
///
/// The priority order is `built-in > plugin > user > project > flag > managed`;
/// when two definitions share a name, the higher layer wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentPriority {
    /// Built into the binary.
    BuiltIn,
    /// Provided by a plugin.
    Plugin,
    /// The user's global configuration.
    User,
    /// The current project.
    Project,
    /// A feature-flag-gated definition.
    Flag,
    /// A managed / policy-provided definition.
    Managed,
}

impl AgentPriority {
    /// The precedence rank: higher wins (`built-in` is highest).
    #[must_use]
    pub fn rank(self) -> u8 {
        match self {
            Self::BuiltIn => 6,
            Self::Plugin => 5,
            Self::User => 4,
            Self::Project => 3,
            Self::Flag => 2,
            Self::Managed => 1,
        }
    }
}

/// A resolved custom agent definition (contract 018).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AgentDefinition {
    /// `name` (required).
    pub name: String,
    /// `description` (required; doubles as the whenToUse hint).
    pub description: String,
    /// `tools`: allowed tools (empty = all built-ins allowed).
    pub tools: Vec<String>,
    /// `disallowedTools`: tools the agent may never call.
    pub disallowed_tools: Vec<String>,
    /// `model`: a concrete model, or `inherit` to use the session default.
    pub model: String,
    /// `memory`: whether the agent persists memory.
    pub memory: bool,
    /// `isolation`: optional sandbox/worktree isolation name.
    pub isolation: Option<String>,
    /// `effort`: optional reasoning effort override.
    pub effort: Option<String>,
    /// `permissionMode`: `allow` / `ask` / `never`.
    pub permission_mode: String,
    /// `maxTurns`: optional turn cap.
    pub max_turns: Option<u32>,
    /// `skills`: skills attached to the agent.
    pub skills: Vec<String>,
    /// `initialPrompt`: the agent's system prompt.
    pub initial_prompt: Option<String>,
    /// `mcpServers`: MCP servers the agent may reach.
    pub mcp_servers: Vec<String>,
    /// `hooks`: hook names attached to the agent.
    pub hooks: Vec<String>,
}

impl AgentDefinition {
    /// The effective permission mode (`ask` default). Values are validated at
    /// parse time, so the coercion here only covers a default-constructed
    /// definition that skipped parsing.
    #[must_use]
    pub fn permission_mode(&self) -> &str {
        match self.permission_mode.as_str() {
            "allow" | "ask" | "never" => self.permission_mode.as_str(),
            _ => "ask",
        }
    }
}

/// The byte length of a leading `---` frontmatter line plus its terminator,
/// tolerating CRLF line endings so a Windows checkout parses identically.
fn frontmatter_open_len(content: &str) -> Option<usize> {
    let after = content.strip_prefix("---")?;
    if after.starts_with('\n') {
        Some(3 + 1)
    } else if after.starts_with("\r\n") {
        Some(3 + 2)
    } else {
        None
    }
}

/// Finds a closing `---` line in the frontmatter body, returning its start
/// offset and terminator length (`\n` or `\r\n`). A closing `---` on the
/// final line without a trailing newline still closes the block (same rule
/// as `shadow-skills`, so the same file parses everywhere).
fn find_frontmatter_close(rest: &str) -> Option<(usize, usize)> {
    if let Some(pos) = rest.find("\n---\n") {
        return Some((pos, "\n---\n".len()));
    }
    if let Some(pos) = rest.find("\n---\r\n") {
        return Some((pos, "\n---\r\n".len()));
    }
    // EOF right after the closing `---`: the delimiter is `...<LF>---` (an
    // optional CR may precede the EOF).
    let trimmed = rest.trim_end_matches('\r');
    if trimmed.ends_with("\n---") {
        let start = trimmed.len() - "\n---".len();
        return Some((start, trimmed.len() - start));
    }
    None
}

/// Parses a `.shadow/agents/<name>.md` definition.
///
/// Unknown frontmatter keys — including `temperature`, which the model does
/// not expose — are ignored.
///
/// # Errors
///
/// Returns an error when frontmatter is missing or a required field is absent.
#[expect(
    clippy::too_many_lines,
    reason = "one coherent frontmatter-to-definition mapping with many optional fields"
)]
pub fn parse_agent(path: &Path, content: &str) -> Result<AgentDefinition, AgentError> {
    let Some(open_len) = frontmatter_open_len(content) else {
        return Err(AgentError::MissingFrontmatter {
            path: path.to_path_buf(),
        });
    };
    let rest = &content[open_len..];
    let Some((end, _sep_len)) = find_frontmatter_close(rest) else {
        return Err(AgentError::MissingFrontmatter {
            path: path.to_path_buf(),
        });
    };
    let frontmatter = &rest[..end];
    let mut fields = std::collections::BTreeMap::new();
    for line in frontmatter.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(AgentError::InvalidValue {
                path: path.to_path_buf(),
                field: line.to_owned(),
                detail: "expected `key: value`".to_owned(),
            });
        };
        fields.insert(key.trim().to_owned(), value.trim().to_owned());
    }
    let name = fields
        .get("name")
        .filter(|v| !v.is_empty())
        .cloned()
        .ok_or_else(|| AgentError::MissingField {
            path: path.to_path_buf(),
            field: "name".to_owned(),
        })?;
    let description = fields
        .get("description")
        .filter(|v| !v.is_empty())
        .cloned()
        .ok_or_else(|| AgentError::MissingField {
            path: path.to_path_buf(),
            field: "description".to_owned(),
        })?;
    let model = fields
        .get("model")
        .cloned()
        .unwrap_or_else(|| "inherit".to_owned());
    let permission_mode = match fields
        .get("permissionMode")
        .or_else(|| fields.get("permission_mode"))
    {
        Some(value) => {
            // Validate at parse time so a typo (e.g. `nerver` for `never`)
            // fails loudly instead of silently relaxing to `ask`.
            if !matches!(value.as_str(), "allow" | "ask" | "never") {
                return Err(AgentError::InvalidValue {
                    path: path.to_path_buf(),
                    field: "permissionMode".to_owned(),
                    detail: format!("expected allow/ask/never, got `{value}`"),
                });
            }
            value.clone()
        }
        None => "ask".to_owned(),
    };
    let memory = match fields.get("memory") {
        Some(value) => match value.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => true,
            "false" | "0" | "no" => false,
            other => {
                return Err(AgentError::InvalidValue {
                    path: path.to_path_buf(),
                    field: "memory".to_owned(),
                    detail: format!("expected a boolean, got `{other}`"),
                });
            }
        },
        None => false,
    };
    let max_turns = match fields.get("maxTurns").or_else(|| fields.get("max_turns")) {
        Some(value) => Some(
            value
                .parse::<u32>()
                .map_err(|_parse| AgentError::InvalidValue {
                    path: path.to_path_buf(),
                    field: "maxTurns".to_owned(),
                    detail: format!("invalid number `{value}`"),
                })?,
        ),
        None => None,
    };
    Ok(AgentDefinition {
        name,
        description,
        tools: list(fields.get("tools")),
        disallowed_tools: list(
            fields
                .get("disallowedTools")
                .or_else(|| fields.get("disallowed_tools")),
        ),
        model,
        memory,
        isolation: fields.get("isolation").cloned(),
        effort: fields.get("effort").cloned(),
        permission_mode,
        max_turns,
        skills: list(fields.get("skills")),
        initial_prompt: fields.get("initialPrompt").cloned(),
        mcp_servers: list(
            fields
                .get("mcpServers")
                .or_else(|| fields.get("mcp_servers")),
        ),
        hooks: list(fields.get("hooks")),
    })
}

/// Parses a comma / bracket separated list.
#[must_use]
fn list(value: Option<&String>) -> Vec<String> {
    value
        .map(|value| {
            value
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(|item| item.trim_matches('"').trim_matches('\'').to_owned())
                .collect()
        })
        .unwrap_or_default()
}
