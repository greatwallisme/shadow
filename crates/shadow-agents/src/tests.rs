//! Tests for custom agent definitions (contract 018).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{AgentLoader, AgentPriority, parse_agent};

/// Creates a unique temp root and returns a guard.
fn temp_root() -> (PathBuf, TempRootGuard) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shadow-agents-unit-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir creates");
    (dir.clone(), TempRootGuard { path: dir })
}

/// Removes a temp root on drop.
struct TempRootGuard {
    path: PathBuf,
}

impl Drop for TempRootGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Writes a file, creating parent directories.
fn write(root: &Path, name: &str, content: &str) {
    let path = root.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent creates");
    }
    std::fs::write(&path, content).expect("file writes");
}

#[test]
fn test_agent_file_parsed() {
    let path = PathBuf::from("researcher.md");
    let definition = parse_agent(
        &path,
        "---\nname: researcher\ndescription: Digs into codebases\npermissionMode: never\nmaxTurns: 8\n---\nprompt body\n",
    )
    .expect("agent parses");
    assert_eq!(definition.name, "researcher");
    assert_eq!(definition.description, "Digs into codebases");
    assert_eq!(definition.permission_mode(), "never");
    assert_eq!(definition.max_turns, Some(8));
    assert_eq!(definition.prompt_body, "prompt body");
}

#[test]
fn test_agent_priority_override() {
    let (root, _guard) = temp_root();
    let user = root.join("user");
    let project = root.join("project");
    write(
        &user,
        "helper.md",
        "---\nname: helper\ndescription: user version\n---\nbody\n",
    );
    write(
        &project,
        "helper.md",
        "---\nname: helper\ndescription: project version\n---\nbody\n",
    );
    let loader = AgentLoader::new()
        .with_source(&user, AgentPriority::User)
        .with_source(&project, AgentPriority::Project);
    let (registry, diagnostics) = loader.load();
    let helper = registry.get("helper").expect("helper registered");
    assert_eq!(
        helper.description, "project version",
        "project layer beats user layer (built-in > plugin > project > user > flag > managed)"
    );
    assert_eq!(
        diagnostics,
        vec![
            "agent `helper`: the project layer definition replaced the user layer definition"
                .to_owned()
        ],
        "the cross-layer override is reported, not silent (AG-5): {diagnostics:?}"
    );
}

#[test]
fn test_no_temperature_field() {
    let path = PathBuf::from("agent.md");
    let definition = parse_agent(
        &path,
        "---\nname: x\ndescription: y\ntemperature: 0.7\n---\nbody\n",
    )
    .expect("parses with an ignored temperature");
    let value = serde_json::to_value(&definition).expect("serializes");
    assert!(
        value.get("temperature").is_none(),
        "no temperature field exists: {value}"
    );
}

#[test]
fn test_retired_keys_rejected_loudly() {
    // AG-2: `model` / `memory` / `isolation` / `effort` / `skills` / `hooks`
    // were declared in the format but never had a consumer. Writing one must
    // fail loudly — with unknown keys ignored by design, silence would make
    // a retired key indistinguishable from a typo.
    for key in ["model", "memory", "isolation", "effort", "skills", "hooks"] {
        let content = format!("---\nname: a\ndescription: d\n{key}: x\n---\nbody");
        let error = parse_agent(std::path::Path::new("/tmp/a.md"), &content).expect_err("rejected");
        assert!(error.to_string().contains(key), "names the key: {error}");
        assert!(error.to_string().contains("retired"), "names why: {error}");
    }
}

#[test]
fn test_duplicate_frontmatter_key_rejected_loudly() {
    // NA-9 (batch 4c2, third-party review): a repeated frontmatter key no
    // longer silently keeps the last value — the duplicate fails loudly,
    // naming the key, matching the AG-2 retired-key discipline. Hand-merged
    // agent files (`name: a` twice) cannot silently override themselves.
    let content = "---\nname: a\nname: b\ndescription: d\n---\nbody";
    let error = parse_agent(std::path::Path::new("/tmp/dup.md"), content)
        .expect_err("duplicate key rejected");
    assert!(error.to_string().contains("name"), "names the key: {error}");
    assert!(
        error.to_string().contains("duplicate"),
        "names why: {error}"
    );
    // A non-duplicated file is untouched.
    let ok = "---\nname: a\ndescription: d\n---\nbody";
    parse_agent(std::path::Path::new("/tmp/ok.md"), ok).expect("non-duplicated file parses");
}

#[test]
fn test_missing_name_rejected() {
    let path = PathBuf::from("bad.md");
    let error = parse_agent(&path, "---\ndescription: no name\n---\n").expect_err("missing name");
    assert!(
        matches!(&error, crate::AgentError::MissingField { field, .. } if field == "name"),
        "{error}"
    );
    let error = parse_agent(&path, "---\nname: x\n---\n").expect_err("missing description");
    assert!(
        matches!(&error, crate::AgentError::MissingField { field, .. } if field == "description"),
        "{error}"
    );
    let error = parse_agent(&path, "no frontmatter").expect_err("missing frontmatter");
    assert!(matches!(
        error,
        crate::AgentError::MissingFrontmatter { .. }
    ));
}

#[test]
fn test_agent_crlf_frontmatter_parses() {
    // A Windows-checked-out agent.md (CRLF line endings) parses identically.
    let path = PathBuf::from("win/agent.md");
    let definition = parse_agent(
        &path,
        "---\r\nname: win\r\ndescription: Windows agent\r\n---\r\nbody\r\n",
    )
    .expect("CRLF frontmatter parses");
    assert_eq!(definition.name, "win");
    assert_eq!(definition.description, "Windows agent");
}

#[test]
fn test_invalid_permission_mode_rejected_at_parse() {
    // A typo in permissionMode must fail loudly instead of silently
    // relaxing to `ask`.
    let content = "---\nname: a\ndescription: d\npermissionMode: nerver\n---\nbody";
    let error = crate::agent::parse_agent(std::path::Path::new("/tmp/a.md"), content)
        .expect_err("invalid permissionMode rejected");
    assert!(
        error.to_string().contains("nerver"),
        "names the invalid value: {error}"
    );
    assert!(
        error.to_string().contains("allow/ask/never"),
        "names the valid set: {error}"
    );
    // The valid values still parse.
    for valid in ["allow", "ask", "never"] {
        let content = format!("---\nname: a\ndescription: d\npermissionMode: {valid}\n---\nbody");
        let agent = crate::agent::parse_agent(std::path::Path::new("/tmp/a.md"), &content)
            .expect("valid permissionMode parses");
        assert_eq!(agent.permission_mode(), valid);
    }
}

#[test]
fn test_agent_frontmatter_close_at_eof() {
    // A closing `---` at EOF without a trailing newline must still parse (same
    // rule as shadow-skills and shadow-instructions).
    let content = "---\nname: a\ndescription: d\n---\nbody";
    let agent = crate::agent::parse_agent(std::path::Path::new("/tmp/a.md"), content)
        .expect("EOF-closed frontmatter parses");
    assert_eq!(agent.name, "a");
}

#[test]
fn test_space_separated_tool_list_parses() {
    // The shared frontmatter list syntax (comma OR whitespace entries):
    // `tools: [read write]` used to parse as ONE entry "read write" that
    // matched no tool name — leaving the agent with zero tools (agents
    // audit AG-3, merged with the skills SK-7 single-source convergence).
    let content = "---\nname: a\ndescription: d\ntools: [read write]\ndisallowedTools: [bash, edit]\n---\nbody";
    let agent =
        crate::agent::parse_agent(std::path::Path::new("/tmp/a.md"), content).expect("parses");
    assert_eq!(agent.tools, vec!["read".to_owned(), "write".to_owned()]);
    assert_eq!(
        agent.disallowed_tools,
        vec!["bash".to_owned(), "edit".to_owned()],
        "the comma shape keeps working"
    );
}

#[test]
fn test_missing_directory_stays_quiet() {
    // The normal default — no agents configured — must not produce noise;
    // only an UNEXPECTED directory read failure is reported (AG-4).
    let (root, _guard) = temp_root();
    let loader = AgentLoader::new().with_source(root.join("nope"), AgentPriority::Project);
    let (registry, diagnostics) = loader.load();
    assert!(registry.is_empty());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
}

#[test]
fn test_unreadable_directory_reported() {
    // AG-4: a directory path that cannot be read (here: a regular file in
    // the directory's place) used to masquerade as "no agents defined".
    let (root, _guard) = temp_root();
    let blocker = root.join("agents");
    std::fs::write(&blocker, "not a directory").expect("blocker writes");
    let loader = AgentLoader::new().with_source(&blocker, AgentPriority::Project);
    let (registry, diagnostics) = loader.load();
    assert!(registry.is_empty());
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert!(
        diagnostics[0].contains("cannot read agent directory"),
        "{diagnostics:?}"
    );
}

#[test]
fn test_unreadable_file_reported() {
    // AG-4: a non-UTF-8 agent file (an editor's "Unicode" save) used to be
    // skipped in silence — indistinguishable from the file not existing.
    let (root, _guard) = temp_root();
    std::fs::write(root.join("broken.md"), b"---\nname: x\n---\n\xff\xfe").expect("bytes write");
    let loader = AgentLoader::new().with_source(&root, AgentPriority::Project);
    let (_registry, diagnostics) = loader.load();
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert!(
        diagnostics[0].contains("cannot read agent definition"),
        "{diagnostics:?}"
    );
}

#[test]
fn test_same_layer_override_reported() {
    // AG-5: `a.md` and `z.md` at the same layer — the later file wins, and
    // the takeover is named instead of silent.
    let (root, _guard) = temp_root();
    write(
        &root,
        "a.md",
        "---\nname: reviewer\ndescription: first\n---\nbody\n",
    );
    write(
        &root,
        "z.md",
        "---\nname: reviewer\ndescription: second\n---\nbody\n",
    );
    let loader = AgentLoader::new().with_source(&root, AgentPriority::Project);
    let (registry, diagnostics) = loader.load();
    assert_eq!(
        registry.get("reviewer").expect("winner").description,
        "second"
    );
    assert_eq!(
        diagnostics,
        vec![
            "agent `reviewer`: a second project layer definition replaced the earlier one"
                .to_owned()
        ],
        "{diagnostics:?}"
    );
}

#[test]
fn test_body_is_the_identity_prompt() {
    // AG-1: the body IS the system prompt; `initialPrompt` wins when both
    // are present; neither means no identity layer. A PRESENT-but-empty
    // key counts as absent — the body stays the identity layer.
    let path = std::path::Path::new("/tmp/a.md");
    let body_only = parse_agent(
        path,
        "---\nname: a\ndescription: d\n---\nYou are a reviewer.\n",
    )
    .expect("parses");
    assert_eq!(
        body_only.identity_prompt().as_deref(),
        Some("You are a reviewer.")
    );
    let both = parse_agent(
        path,
        "---\nname: a\ndescription: d\ninitialPrompt: key wins\n---\nbody",
    )
    .expect("parses");
    assert_eq!(both.identity_prompt().as_deref(), Some("key wins"));
    // NA-6 (2026-10-05 批3c修订): neither identity source at all is a parse
    // error — an identity-less definition used to register and dispatch
    // into silence.
    let neither = parse_agent(path, "---\nname: a\ndescription: d\n---")
        .expect_err("an identity-less definition is rejected");
    assert!(neither.to_string().contains("no identity"), "{neither}");
    let empty_key = parse_agent(
        path,
        "---\nname: a\ndescription: d\ninitialPrompt: \n---\nbody prompt",
    )
    .expect("parses");
    assert_eq!(
        empty_key.identity_prompt().as_deref(),
        Some("body prompt"),
        "an empty initialPrompt is absent, not a blank identity layer"
    );
}

#[test]
fn test_lower_layer_ignored_reported() {
    // AG-5, the loser arm: a definition that LOSES the precedence merge (the
    // project layer arrived first, the user layer second) is named in the
    // diagnostics — a silently-unused file must stay distinguishable from a
    // missing one.
    let (project, _guard) = temp_root();
    write(
        &project,
        "helper.md",
        "---\nname: helper\ndescription: project version\n---\nbody\n",
    );
    let (user, _guard2) = temp_root();
    write(
        &user,
        "helper.md",
        "---\nname: helper\ndescription: user version\n---\nbody\n",
    );
    let loader = AgentLoader::new()
        .with_source(&project, AgentPriority::Project)
        .with_source(&user, AgentPriority::User);
    let (registry, diagnostics) = loader.load();
    assert_eq!(
        registry.get("helper").expect("winner").description,
        "project version",
        "the first-arriving higher layer keeps the name"
    );
    assert_eq!(
        diagnostics,
        vec![
            "agent `helper`: the incoming user layer definition was ignored — the project layer definition owns the name"
                .to_owned()
        ],
        "the ignored definition is reported, not silent (AG-5): {diagnostics:?}"
    );
}

#[test]
fn test_agent_definition_initial_prompt_snake_alias() {
    // NA-3 (2026-10-05 批3c修订): `initial_prompt` is the same field as
    // `initialPrompt` — the camelCase-only spelling silently ignored the
    // snake spelling while every other dual field accepted both.
    let path = std::path::Path::new("/tmp/a.md");
    let agent = parse_agent(
        path,
        "---\nname: a\ndescription: d\ninitial_prompt: snake wins\n---\nbody",
    )
    .expect("parses");
    assert_eq!(agent.identity_prompt().as_deref(), Some("snake wins"));
}

#[test]
fn test_agent_definition_explicit_empty_tools_rejected() {
    // NA-4 (2026-10-05 批3c修订): an EXPLICIT empty `tools:` is a config
    // error — it used to parse like an absent key and the child read both
    // as "every tool allowed". Absent stays the allow-all spelling.
    let path = std::path::Path::new("/tmp/a.md");
    let error = parse_agent(path, "---\nname: a\ndescription: d\ntools: []\n---\nbody")
        .expect_err("explicit empty tools rejects");
    assert!(
        error.to_string().contains("tools") && error.to_string().contains("empty list"),
        "{error}"
    );
    let absent = parse_agent(path, "---\nname: a\ndescription: d\n---\nbody").expect("parses");
    assert!(
        absent.tools.is_empty(),
        "absent tools still means allow-all"
    );
}

#[test]
fn test_agent_definition_max_turns_zero_rejected() {
    // NA-5 (2026-10-05 批3c修订): `maxTurns: 0` is a config error — it used
    // to pass validation and the child silently did nothing.
    let path = std::path::Path::new("/tmp/a.md");
    let error = parse_agent(path, "---\nname: a\ndescription: d\nmaxTurns: 0\n---\nbody")
        .expect_err("zero turns rejects");
    assert!(
        error.to_string().contains("maxTurns") && error.to_string().contains(">= 1"),
        "{error}"
    );
}

#[test]
fn test_agent_definition_empty_identity_rejected() {
    // NA-6 (2026-10-05 批3c修订): an empty body without `initialPrompt` is a
    // config error — the definition used to register and dispatch a child
    // with no identity layer at all.
    let path = std::path::Path::new("/tmp/a.md");
    let error = parse_agent(path, "---\nname: a\ndescription: d\n---\n   \n").expect_err("rejects");
    assert!(error.to_string().contains("no identity"), "{error}");
}
