//! Agent Skills: SKILL.md parsing and the skill model (contract 017).

use std::collections::BTreeMap;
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
    /// `when_to_use` hint (the `when-to-use` spelling is accepted as an
    /// alias), rendered into the listing row (171 revision 2026-09-21) as
    /// the model-facing trigger hint. When both spellings appear in one
    /// frontmatter block, the first line in document order wins.
    pub when_to_use: Option<String>,
    /// `version`, rendered into the listing row (metadata for the model and
    /// the operator; no runtime behavior reads it).
    pub version: Option<String>,
    /// `license`: the license covering the skill, either an SPDX-style name
    /// or a reference to a bundled license file (Agent Skills spec). Like
    /// `version` this is DECLARATIVE metadata — no runtime path reads it,
    /// and it is deliberately not rendered into the model-facing listing row
    /// (it would spend listing budget on a provenance fact the model never
    /// acts on). An absent field is `None`, not an empty string.
    pub license: Option<String>,
    /// `compatibility`: the skill's environment requirements — intended
    /// product, required system packages, network access (Agent Skills
    /// spec, ≤ 500 characters). Declarative like `license`: no runtime
    /// path reads it and it is deliberately not rendered into the
    /// model-facing listing row (the model never acts on it before loading
    /// the skill; the body states what the procedure actually needs). An
    /// absent or empty value is `None`.
    pub compatibility: Option<String>,
    /// `metadata`: the Agent Skills spec's free-form `string -> string`
    /// mapping for properties the spec does not define (author, homepage,
    /// tags, ...). DECLARATIVE like `license`/`compatibility`: no runtime
    /// path reads it and it is not rendered into the listing row. Absent
    /// (or an empty block) is an empty map. Keys keep their authored
    /// spelling; the map is ordered so a fingerprint over it is stable.
    ///
    /// The value is the spec's INDENTED block form (`metadata:` followed by
    /// two-space-indented `key: value` lines — see [`parse_fields`]); values
    /// are kept verbatim (quotes included, like `description`), an entry
    /// with an empty key or value is dropped, and a duplicate key follows
    /// the same last-assignment-wins rule as the scalar fields. An inline
    /// value (`metadata: {author: x}`), a JSON-style nested object, or a
    /// block scalar (`|` / `>`) is NOT parsed and leaves the map empty —
    /// the spec vocabulary here is a flat string map, and silently inventing
    /// a wider grammar would misread authored content.
    pub metadata: BTreeMap<String, String>,
    /// `allowed-tools`: a DECLARATIVE list of the tools the skill's own
    /// procedure relies on. Contract 234 retired the enforcement contract
    /// 217 had built on it, so **no runtime path gates a tool call on this
    /// field**: the activation record carries it for the timeline and audit,
    /// and the skill body's instructions are followed by the model, not
    /// enforced by the harness. A missing or empty field is simply "no
    /// declaration". (Subagent tool surfaces are a different mechanism —
    /// `SubagentSpec::allowed_tools` in shadow-agents, contract 018 — and
    /// remain enforced.)
    pub allowed_tools: Vec<String>,
    /// `paths`: conditional-activation path scopes. A skill with a non-empty
    /// scope activates only when the project tree holds a matching entry
    /// (evaluated once per assembly over a gitignore-respecting walk).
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
    /// empty scope matches everything). Scopes follow the gitignore-flavored
    /// subset documented on [`path_in_scope`]: a bare prefix such as `docs`
    /// matches the entry itself and everything beneath it, so
    /// `paths: [docs]` activates for `docs/guide.md`.
    #[must_use]
    pub fn active_for(&self, candidate: &Path) -> bool {
        self.paths.is_empty()
            || self
                .paths
                .iter()
                .any(|pattern| path_in_scope(pattern, candidate))
    }

    /// True when any entry of `candidates` is inside the skill's declared
    /// path scope — the activation test the assembly scan runs over the
    /// project-tree walk (an empty scope is unconditionally active).
    #[must_use]
    pub fn active_for_any(&self, candidates: &[std::path::PathBuf]) -> bool {
        self.paths.is_empty()
            || candidates
                .iter()
                .any(|candidate| self.active_for(candidate))
    }

    /// True when the model may auto-invoke this skill (dual gating).
    #[must_use]
    pub fn model_invocable(&self) -> bool {
        !self.disable_model_invocation
    }
}

/// True when `candidate` matches a scope `pattern` — the gitignore-FLAVORED
/// subset skills support, documented exactly (the SKILL.md field may not
/// over-promise full gitignore semantics):
///
/// - Bare prefix (`docs`): matches the entry itself, its subtree, and a
///   same-named component at ANY depth (`paths: [docs]` activates for
///   `docs/guide.md` and for `src/docs/guide.md` alike).
/// - Glob subset (when the pattern carries metacharacters): `*` / `?` /
///   `[...]` within ONE component and recursive `**` across components
///   (`src/**/*.rs` matches `src/a/b/main.rs`, while `src/*.rs` never
///   reaches `src/a/main.rs`). Matching runs with
///   `require_literal_separator(true)` so a single `*` cannot cross a
///   directory boundary.
/// - Separators are platform-neutral: the candidate is normalized to `/`
///   before glob matching, so a `/`-written scope behaves identically on
///   Windows (whose native candidates carry `\`).
/// - A leading `/` is normalized away, so `/docs` and `docs` are the same
///   root-relative scope (candidates are evaluated relative to the scan
///   root; a gitignore-anchored spelling keeps working instead of silently
///   never matching).
/// - NOT supported, and refused at PARSE time like invalid globs (see
///   `parse_paths`) so neither can silently deactivate a skill:
///   `!` negation patterns (a leading `!` is a literal character that can
///   never match — writing one used to parse fine and never activate,
///   skills NEW-4) and case-folding (matching is byte-sensitive on every
///   platform, unlike gitignore's case-insensitive default on Windows).
fn path_in_scope(pattern: &str, candidate: &Path) -> bool {
    let pattern = pattern.trim_end_matches('/');
    let pattern = pattern.strip_prefix('/').unwrap_or(pattern);
    if pattern.is_empty() {
        return false;
    }
    // A bare prefix has no glob metacharacters: match the entry, its subtree,
    // and a same-named component at any depth (native Path comparison —
    // separator-agnostic by construction).
    if !pattern.contains(['*', '?', '[', ']']) {
        let scope = Path::new(pattern);
        if candidate == scope || candidate.starts_with(scope) {
            return true;
        }
        return candidate
            .components()
            .any(|component| component.as_os_str() == scope.as_os_str());
    }
    // Glob branch: compare inside a `/`-separated candidate space so the
    // `/`-written pattern meets the same separators on every platform.
    let normalized = candidate
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    glob::Pattern::new(pattern).is_ok_and(|compiled| {
        compiled.matches_with(
            &normalized,
            glob::MatchOptions {
                case_sensitive: true,
                require_literal_separator: true,
                require_literal_leading_dot: false,
            },
        )
    })
}

/// The metadata fields parsed from a SKILL.md frontmatter block.
#[derive(Debug, Clone, Default)]
struct SkillMeta {
    name: Option<String>,
    description: Option<String>,
    when_to_use: Option<String>,
    version: Option<String>,
    license: Option<String>,
    compatibility: Option<String>,
    metadata: BTreeMap<String, String>,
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
        license: meta.license.filter(|l| !l.is_empty()),
        compatibility: meta.compatibility.filter(|c| !c.is_empty()),
        metadata: meta.metadata,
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
/// checked out with Windows line endings parses identically to a Unix one
/// (shared splitting rules: `shadow-frontmatter`).
fn parse_frontmatter(path: &Path, content: &str) -> Result<(SkillMeta, String), SkillError> {
    let Some((frontmatter, body)) = shadow_frontmatter::split(content) else {
        return Err(SkillError::MissingFrontmatter {
            path: path.to_path_buf(),
        });
    };
    let meta = parse_fields(path, frontmatter)?;
    Ok((meta, body.to_owned()))
}

/// Parses `key: value` frontmatter lines into metadata.
///
/// One key has a BLOCK form: `metadata:` opens a block whose entries are
/// `key: value` lines indented under it (the Agent Skills spec's flat
/// `string -> string` map). A top-level line closes the block. Blank lines
/// neither open nor close it. Lines indented DEEPER than the block's own
/// entries are a nested value the flat map cannot hold, so they are not
/// flattened into bogus keys.
fn parse_fields(path: &Path, frontmatter: &str) -> Result<SkillMeta, SkillError> {
    let mut meta = SkillMeta::default();
    // `metadata:` block state: whether one is open, and the indentation depth
    // of its first entry (learned from that line, since the header itself is
    // unindented).
    let mut in_metadata = false;
    let mut metadata_base: Option<usize> = None;
    for raw in frontmatter.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let indent = leading_indent(raw);
        if in_metadata {
            if indent == 0 {
                in_metadata = false;
                metadata_base = None;
            } else {
                let base = *metadata_base.get_or_insert(indent);
                // An entry indented deeper than the block's first entry is a
                // nested value the flat map cannot hold: not flattened into
                // bogus keys.
                if indent <= base
                    && let Some((entry_key, entry_value)) = line.split_once(':')
                {
                    let entry_key = entry_key.trim();
                    let entry_value = entry_value.trim();
                    // A value-less entry has nothing to carry; the map's
                    // "absent means empty" state covers it.
                    if !entry_key.is_empty() && !entry_value.is_empty() {
                        meta.metadata
                            .insert(entry_key.to_owned(), entry_value.to_owned());
                    }
                }
                continue;
            }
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
            "when-to-use" | "when_to_use" => {
                // Unlike the other optional keys (last assignment wins), this
                // field locks on first occurrence in document order regardless
                // of spelling: a file carrying both forms resolves predictably
                // instead of whichever line happens to come last.
                if meta.when_to_use.is_none() {
                    meta.when_to_use = Some(value.to_owned());
                }
            }
            "version" => meta.version = Some(value.to_owned()),
            "license" => meta.license = Some(value.to_owned()),
            "compatibility" => meta.compatibility = Some(value.to_owned()),
            "metadata" => {
                // The header carries no inline value in the spec's block
                // form. A non-empty value here is an inline mapping the flat
                // grammar does not read; the block (if any) still parses
                // below, so the header neither errors nor invents entries.
                in_metadata = value.is_empty();
                metadata_base = None;
            }
            "allowed-tools" | "allowed_tools" => {
                meta.allowed_tools = shadow_frontmatter::parse_list(value);
            }
            "paths" => meta.paths = parse_paths(path, value)?,
            "user-invocable" | "user_invocable" => {
                meta.user_invocable =
                    Some(shadow_frontmatter::parse_bool(value).ok_or_else(|| {
                        SkillError::InvalidValue {
                            path: path.to_path_buf(),
                            field: key.to_owned(),
                            detail: format!("expected a boolean, got `{value}`"),
                        }
                    })?);
            }
            "disable-model-invocation" | "disable_model_invocation" => {
                meta.disable_model_invocation =
                    Some(shadow_frontmatter::parse_bool(value).ok_or_else(|| {
                        SkillError::InvalidValue {
                            path: path.to_path_buf(),
                            field: key.to_owned(),
                            detail: format!("expected a boolean, got `{value}`"),
                        }
                    })?);
            }
            _ => {}
        }
    }
    Ok(meta)
}

/// Counts a raw frontmatter line's leading whitespace in COLUMNS (a tab
/// advances to the next multiple of 8), so an all-tab file and an all-space
/// file order their entries the same way. Only the relative depth matters
/// here: entries of one `metadata:` block must land at the same depth.
fn leading_indent(line: &str) -> usize {
    line.chars()
        .take_while(|ch| ch.is_whitespace())
        .fold(0, |column, ch| {
            if ch == '\t' {
                column + 8 - column % 8
            } else {
                column + 1
            }
        })
}

/// Parses the `paths` field through the shared list syntax and validates
/// every glob-flavored pattern up front: a pattern the glob compiler rejects
/// (an unclosed `[` class) refuses the SKILL.md here instead of silently
/// never activating at assembly time (contract 086: no silent never-match).
///
/// # Errors
///
/// Returns [`SkillError::InvalidValue`] naming the offending pattern.
fn parse_paths(path: &Path, value: &str) -> Result<Vec<String>, SkillError> {
    let patterns = shadow_frontmatter::parse_list(value);
    for pattern in &patterns {
        // A `!`-negation pattern is a literal that can never match: it used
        // to parse fine and silently deactivate the skill (skills NEW-4,
        // 2026-10-05 批3c修订). Refused at parse time like an invalid glob.
        if pattern.trim_start().starts_with('!') {
            return Err(SkillError::InvalidValue {
                path: path.to_path_buf(),
                field: "paths".to_owned(),
                detail: format!(
                    "negation pattern `{pattern}` is not supported: `!` is a literal \
                     that can never match (the skill would silently never activate)"
                ),
            });
        }
        if let Err(error) = glob::Pattern::new(pattern) {
            return Err(SkillError::InvalidValue {
                path: path.to_path_buf(),
                field: "paths".to_owned(),
                detail: format!("invalid glob pattern `{pattern}`: {error}"),
            });
        }
    }
    Ok(patterns)
}
