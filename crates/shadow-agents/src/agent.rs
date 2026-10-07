//! Custom agent definitions (contract 018).
//!
//! `.shadow/agents/*.md` frontmatter defines agents with a fixed precedence
//! (`built-in > plugin > project > user > flag > managed`; the same name in a
//! higher layer wins). The markdown body below the frontmatter block is the
//! agent's system prompt; the `initialPrompt` key, when present, takes
//! precedence over the body (agents audit AG-1). There is deliberately no
//! `temperature` field — the model does not expose that parameter.

use std::path::{Path, PathBuf};

use thiserror::Error;

/// Frontmatter keys that were once part of the declared format but never had
/// a consumer anywhere in the workspace (agents audit AG-2). Writing one is
/// rejected at parse time instead of being silently ignored — the same
/// fail-loudly discipline as an invalid `permissionMode` — because "unknown
/// keys are ignored" would otherwise make a retired key and a typo behave
/// identically.
const RETIRED_KEYS: [&str; 6] = ["model", "memory", "isolation", "effort", "skills", "hooks"];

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
/// The priority order is `built-in > plugin > project > user > flag > managed`;
/// when two definitions share a name, the higher layer wins. The DECLARATION
/// order of the variants is not the precedence — [`AgentPriority::rank`] is
/// the single authority, so a variant added here must state its rank
/// explicitly instead of relying on its position.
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
    /// A feature-flag-gated definition. A reserved layer — like `Plugin`
    /// and `Managed`, no production source feeds it today (the former toml
    /// fallback that fed here was removed unwired on 2026-09-22).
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
            Self::Project => 4,
            Self::User => 3,
            Self::Flag => 2,
            Self::Managed => 1,
        }
    }

    /// The lower-case layer label used in override diagnostics (AG-5).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in",
            Self::Plugin => "plugin",
            Self::User => "user",
            Self::Project => "project",
            Self::Flag => "flag",
            Self::Managed => "managed",
        }
    }
}

/// A resolved custom agent definition (contract 018). The spawn-surface
/// fingerprint consumed by the hot-reload diff lives in shadow-config's
/// `reload_agents` (contract 228) — a field added to the spawn path extends
/// that fingerprint in the same round.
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
    /// `permissionMode`: `allow` / `ask` / `never`.
    pub permission_mode: String,
    /// `maxTurns`: optional turn cap.
    pub max_turns: Option<u32>,
    /// `initialPrompt`: the agent's system prompt; takes precedence over the
    /// body when both are present (AG-1).
    pub initial_prompt: Option<String>,
    /// `mcpServers`: MCP servers the agent may reach.
    pub mcp_servers: Vec<String>,
    /// The markdown body below the frontmatter block — contract 018: the
    /// body IS the system prompt. Trimmed; empty when the file has no body.
    pub prompt_body: String,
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

    /// The identity layer the bridge hands to the child (AG-1):
    /// `initialPrompt` when present and non-empty, else the markdown body.
    #[must_use]
    pub fn identity_prompt(&self) -> Option<String> {
        self.initial_prompt
            .as_deref()
            .filter(|prompt| !prompt.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| (!self.prompt_body.is_empty()).then(|| self.prompt_body.clone()))
    }
}

/// Parses a `.shadow/agents/<name>.md` definition.
///
/// Unknown frontmatter keys — including `temperature`, which the model does
/// not expose — are ignored; the six retired keys in [`RETIRED_KEYS`] are the
/// one exception and fail loudly (AG-2).
///
/// # Errors
///
/// Returns an error when frontmatter is missing, a required field is absent,
/// a retired key is used, or a validated field holds an invalid value.
pub fn parse_agent(path: &Path, content: &str) -> Result<AgentDefinition, AgentError> {
    let Some((frontmatter, body)) = shadow_frontmatter::split(content) else {
        return Err(AgentError::MissingFrontmatter {
            path: path.to_path_buf(),
        });
    };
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
        let key = key.trim();
        let value = value.trim();
        // A repeated key fails loudly (batch 4c2, third-party review NA-9):
        // silently keeping the LAST value (BTreeMap::insert) let a
        // hand-merged or edited frontmatter quietly override itself, against
        // the AG-2 fail-loudly discipline the retired-key pass already
        // enforces.
        if fields.insert(key.to_owned(), value.to_owned()).is_some() {
            return Err(AgentError::InvalidValue {
                path: path.to_path_buf(),
                field: key.to_owned(),
                detail: "duplicate key".to_owned(),
            });
        }
    }
    for key in RETIRED_KEYS {
        if fields.contains_key(key) {
            return Err(AgentError::InvalidValue {
                path: path.to_path_buf(),
                field: key.to_owned(),
                detail: "retired — it was declared before wiring and never had any effect \
                         (agents audit AG-2); remove the key"
                    .to_owned(),
            });
        }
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
    let max_turns = parse_max_turns(path, &fields)?;
    let tools = parse_tools(path, &fields)?;
    // NA-3 (2026-10-05 批3c修订): the snake_case spelling joins the other
    // dual-spelled fields instead of being silently ignored.
    let initial_prompt = fields
        .get("initialPrompt")
        .or_else(|| fields.get("initial_prompt"))
        .cloned();
    let prompt_body = body.trim().to_owned();
    ensure_identity(path, initial_prompt.as_deref(), &prompt_body)?;
    Ok(AgentDefinition {
        name,
        description,
        tools,
        disallowed_tools: list(
            fields
                .get("disallowedTools")
                .or_else(|| fields.get("disallowed_tools")),
        ),
        permission_mode,
        max_turns,
        initial_prompt,
        mcp_servers: list(
            fields
                .get("mcpServers")
                .or_else(|| fields.get("mcp_servers")),
        ),
        prompt_body,
    })
}

/// Parses an optional list field through the shared frontmatter list syntax
/// — comma OR whitespace separated entries, quotes stripped. The local
/// comma-only splitter this used to be silently turned `tools: [read write]`
/// into a single entry matching no tool name (agents audit AG-3, merged with
/// the skills audit SK-7 single-source convergence).
#[must_use]
fn list(value: Option<&String>) -> Vec<String> {
    value
        .map(|value| shadow_frontmatter::parse_list(value))
        .unwrap_or_default()
}

/// Parses `maxTurns`: a zero budget would let the child run to its natural
/// stop with no turn cap at all — a definition that silently does nothing
/// (NA-5, 2026-10-05 批3c修订).
fn parse_max_turns(
    path: &Path,
    fields: &std::collections::BTreeMap<String, String>,
) -> Result<Option<u32>, AgentError> {
    match fields.get("maxTurns").or_else(|| fields.get("max_turns")) {
        Some(value) => {
            let turns = value
                .parse::<u32>()
                .map_err(|_parse| AgentError::InvalidValue {
                    path: path.to_path_buf(),
                    field: "maxTurns".to_owned(),
                    detail: format!("invalid number `{value}`"),
                })?;
            if turns == 0 {
                return Err(AgentError::InvalidValue {
                    path: path.to_path_buf(),
                    field: "maxTurns".to_owned(),
                    detail: "must be >= 1".to_owned(),
                });
            }
            Ok(Some(turns))
        }
        None => Ok(None),
    }
}

/// Parses the `tools` field: an EXPLICIT empty list is a config error — it
/// used to parse like an absent key and the child read both as "every tool
/// allowed", so an operator trying to deny everything got everything (NA-4,
/// 2026-10-05 批3c修订). Omitting the key stays the allow-all spelling;
/// denying specific tools is `disallowedTools`.
fn parse_tools(
    path: &Path,
    fields: &std::collections::BTreeMap<String, String>,
) -> Result<Vec<String>, AgentError> {
    match fields.get("tools") {
        Some(value) => {
            let parsed = list(Some(value));
            if parsed.is_empty() {
                return Err(AgentError::InvalidValue {
                    path: path.to_path_buf(),
                    field: "tools".to_owned(),
                    detail: "explicit empty list: omit `tools` to allow all tools, or use \
                             `disallowedTools` to deny specific ones"
                        .to_owned(),
                });
            }
            Ok(parsed)
        }
        None => Ok(Vec::new()),
    }
}

/// Rejects an identity-less definition: an empty body without `initialPrompt`
/// used to register fine and dispatch a child with no system prompt at all —
/// silence (NA-6, 2026-10-05 批3c修订). The same emptiness rule
/// [`AgentDefinition::identity_prompt`] applies.
fn ensure_identity(
    path: &Path,
    initial_prompt: Option<&str>,
    prompt_body: &str,
) -> Result<(), AgentError> {
    let has_identity =
        !prompt_body.is_empty() || initial_prompt.is_some_and(|prompt| !prompt.trim().is_empty());
    if has_identity {
        return Ok(());
    }
    Err(AgentError::InvalidValue {
        path: path.to_path_buf(),
        field: "body".to_owned(),
        detail: "the definition has no identity: an empty body without `initialPrompt` cannot \
                 drive a child"
            .to_owned(),
    })
}
