//! Agent Skills: SKILL.md parsing and the skill model (contract 017).

use std::path::{Path, PathBuf};

use thiserror::Error;

/// Errors produced while parsing a SKILL.md file.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SkillError {
    /// The file is missing its frontmatter block.
    #[error("skill `{path}` is missing frontmatter")]
    MissingFrontmatter { path: PathBuf },
    /// A required field (`name` / `description`) is absent.
    #[error("skill `{path}` is missing required field `{field}`")]
    MissingField { path: PathBuf, field: String },
    /// A frontmatter value could not be parsed.
    #[error("skill `{path}` has invalid `{field}` value: {detail}")]
    InvalidValue {
        path: PathBuf,
        field: String,
        detail: String,
    },
}

/// One discovered skill (contract 017).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// Frontmatter `name` (required).
    pub name: String,
    /// Frontmatter `description` (required).
    pub description: String,
    /// `when_to_use` hint.
    pub when_to_use: Option<String>,
    /// `version`.
    pub version: Option<String>,
    /// `allowed-tools`: tools the skill may use.
    pub allowed_tools: Vec<String>,
    /// `paths`: gitignore-style path scopes that activate the skill.
    pub paths: Vec<String>,
    /// `user-invocable`: true unless explicitly disabled.
    pub user_invocable: bool,
    /// `disable-model-invocation`: model auto-invocation is blocked when set.
    pub disable_model_invocation: bool,
    /// The on-disk source path.
    pub source_path: PathBuf,
    /// The skill body (after frontmatter), available to attached scripts.
    pub body: String,
}

impl Skill {
    /// True when `candidate` is inside the skill's declared path scope (an
    /// empty scope matches everything). Paths follow gitignore conventions: a
    /// bare prefix such as `docs` matches the entry itself and everything
    /// beneath it, so `paths: [docs]` activates for `docs/guide.md`.
    #[must_use]
    pub fn active_for(&self, candidate: &Path) -> bool {
        self.paths.is_empty()
            || self
                .paths
                .iter()
                .any(|pattern| path_in_scope(pattern, candidate))
    }

    /// True when the model may auto-invoke this skill (dual gating).
    #[must_use]
    pub fn model_invocable(&self) -> bool {
        !self.disable_model_invocation
    }
}

/// True when `candidate` matches a gitignore-style scope `pattern`.
///
/// A bare prefix matches its entry, its subtree, and — per the documented
/// gitignore convention — any same-named directory at ANY depth (`paths:
/// [docs]` activates for `docs/guide.md` and for `src/docs/guide.md` alike).
fn path_in_scope(pattern: &str, candidate: &Path) -> bool {
    let pattern = pattern.trim_end_matches('/');
    if pattern.is_empty() {
        return false;
    }
    // A bare prefix has no glob metacharacters: match the entry, its subtree,
    // and a same-named component at any depth.
    if !pattern.contains(['*', '?', '[', ']', '{', '}']) {
        let scope = Path::new(pattern);
        if candidate == scope || candidate.starts_with(scope) {
            return true;
        }
        return candidate
            .components()
            .any(|component| component.as_os_str() == scope);
    }
    glob::Pattern::new(pattern).is_ok_and(|p| p.matches_path(candidate))
}

/// The metadata fields parsed from a SKILL.md frontmatter block.
#[derive(Debug, Clone, Default)]
struct SkillMeta {
    name: Option<String>,
    description: Option<String>,
    when_to_use: Option<String>,
    version: Option<String>,
    allowed_tools: Vec<String>,
    paths: Vec<String>,
    user_invocable: Option<bool>,
    disable_model_invocation: Option<bool>,
}

/// Parses a SKILL.md file into a [`Skill`].
///
/// # Errors
///
/// Returns an error when frontmatter is missing, a required field is absent,
/// or a value cannot be parsed.
pub fn parse_skill(path: &Path, content: &str) -> Result<Skill, SkillError> {
    let (meta, body) = parse_frontmatter(path, content)?;
    let name = meta
        .name
        .filter(|n| !n.is_empty())
        .ok_or_else(|| SkillError::MissingField {
            path: path.to_path_buf(),
            field: "name".to_owned(),
        })?;
    let description =
        meta.description
            .filter(|d| !d.is_empty())
            .ok_or_else(|| SkillError::MissingField {
                path: path.to_path_buf(),
                field: "description".to_owned(),
            })?;
    Ok(Skill {
        name,
        description,
        when_to_use: meta.when_to_use,
        version: meta.version,
        allowed_tools: meta.allowed_tools,
        paths: meta.paths,
        user_invocable: meta.user_invocable.unwrap_or(true),
        disable_model_invocation: meta.disable_model_invocation.unwrap_or(false),
        source_path: path.to_path_buf(),
        body,
    })
}

/// Extracts the frontmatter block and body, returning the parsed metadata.
/// The `---` delimiters tolerate CRLF line endings (`---\r\n`) so a file
/// checked out with Windows line endings parses identically to a Unix one.
fn parse_frontmatter(path: &Path, content: &str) -> Result<(SkillMeta, String), SkillError> {
    let Some(open_len) = frontmatter_open_len(content) else {
        return Err(SkillError::MissingFrontmatter {
            path: path.to_path_buf(),
        });
    };
    let rest = &content[open_len..];
    let Some((end, sep_len)) = find_frontmatter_close(rest) else {
        return Err(SkillError::MissingFrontmatter {
            path: path.to_path_buf(),
        });
    };
    let frontmatter = &rest[..end];
    let body = rest[end + sep_len..].to_owned();
    let meta = parse_fields(path, frontmatter)?;
    Ok((meta, body))
}

/// The byte length of the opening `---` line plus its terminator.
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

/// Finds the closing `---` line in the frontmatter body, returning its start
/// offset and the terminator length (`\n` or `\r\n`). A closing `---` on the
/// final line without a trailing newline still closes the block.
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

/// Parses `key: value` frontmatter lines into metadata.
fn parse_fields(path: &Path, frontmatter: &str) -> Result<SkillMeta, SkillError> {
    let mut meta = SkillMeta::default();
    for line in frontmatter.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            return Err(SkillError::InvalidValue {
                path: path.to_path_buf(),
                field: line.to_owned(),
                detail: "expected `key: value`".to_owned(),
            });
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "name" => meta.name = Some(value.to_owned()),
            "description" => meta.description = Some(value.to_owned()),
            "when_to_use" => meta.when_to_use = Some(value.to_owned()),
            "version" => meta.version = Some(value.to_owned()),
            "allowed-tools" | "allowed_tools" => {
                meta.allowed_tools = parse_list(value);
            }
            "paths" => meta.paths = parse_list(value),
            "user-invocable" | "user_invocable" => {
                meta.user_invocable =
                    Some(parse_bool(value).ok_or_else(|| SkillError::InvalidValue {
                        path: path.to_path_buf(),
                        field: key.to_owned(),
                        detail: format!("expected a boolean, got `{value}`"),
                    })?);
            }
            "disable-model-invocation" | "disable_model_invocation" => {
                meta.disable_model_invocation =
                    Some(parse_bool(value).ok_or_else(|| SkillError::InvalidValue {
                        path: path.to_path_buf(),
                        field: key.to_owned(),
                        detail: format!("expected a boolean, got `{value}`"),
                    })?);
            }
            _ => {}
        }
    }
    Ok(meta)
}

/// Parses a comma / bracket / space separated list.
#[must_use]
fn parse_list(value: &str) -> Vec<String> {
    let inner = value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    // Whitespace-separated entries need no commas at all (`[src lib]`).
    if !inner.contains(',') {
        return inner
            .split_whitespace()
            .map(|item| item.trim_matches('"').trim_matches('\'').to_owned())
            .filter(|item| !item.is_empty())
            .collect();
    }
    inner
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(|item| item.trim_matches('"').trim_matches('\'').to_owned())
        .collect()
}

/// Parses a boolean literal.
#[must_use]
fn parse_bool(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Some(true),
        "false" | "no" | "0" => Some(false),
        _ => None,
    }
}
