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
        "---\nname: helper\ndescription: user version\n---\n",
    );
    write(
        &project,
        "helper.md",
        "---\nname: helper\ndescription: project version\n---\n",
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
fn test_crlf_frontmatter_parses() {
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
fn test_frontmatter_close_at_eof() {
    // A closing `---` at EOF without a trailing newline must still parse (same
    // rule as shadow-skills and shadow-instructions).
    let content = "---\nname: a\ndescription: d\n---";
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
        "---\nname: reviewer\ndescription: first\n---\n",
    );
    write(
        &root,
        "z.md",
        "---\nname: reviewer\ndescription: second\n---\n",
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
            "agent `reviewer`: the project layer definition replaced the project layer definition"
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
    let neither = parse_agent(path, "---\nname: a\ndescription: d\n---").expect("parses");
    assert_eq!(neither.identity_prompt(), None);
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
        "---\nname: helper\ndescription: project version\n---\n",
    );
    let (user, _guard2) = temp_root();
    write(
        &user,
        "helper.md",
        "---\nname: helper\ndescription: user version\n---\n",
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
