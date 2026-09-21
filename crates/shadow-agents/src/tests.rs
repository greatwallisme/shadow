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
        "---\nname: researcher\ndescription: Digs into codebases\nmodel: inherit\npermissionMode: never\nmaxTurns: 8\n---\nprompt\n",
    )
    .expect("agent parses");
    assert_eq!(definition.name, "researcher");
    assert_eq!(definition.description, "Digs into codebases");
    assert_eq!(definition.permission_mode(), "never");
    assert_eq!(definition.max_turns, Some(8));
    assert_eq!(definition.model, "inherit");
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
    let (registry, errors) = loader.load();
    assert!(errors.is_empty(), "{errors:?}");
    let helper = registry.get("helper").expect("helper registered");
    assert_eq!(
        helper.description, "project version",
        "project layer beats user layer (built-in > plugin > project > user > flag > managed)"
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
fn test_task_tool_spawns_agent() {
    let (root, _guard) = temp_root();
    write(
        &root,
        "guard.md",
        "---\nname: guard\ndescription: Restricted reviewer\npermissionMode: never\nmaxTurns: 3\n---\n",
    );
    let loader = AgentLoader::new().with_source(&root, AgentPriority::Project);
    let (registry, errors) = loader.load();
    assert!(errors.is_empty(), "{errors:?}");
    // The Task tool spawns by name; the agent starts with its definition and
    // the permission restriction applied.
    let spawned = registry.spawn("guard").expect("spawns by name");
    assert_eq!(spawned.name, "guard");
    assert_eq!(spawned.permission_mode(), "never");
    assert_eq!(spawned.max_turns, Some(3));
    let missing = registry.spawn("nope").expect_err("unknown agent");
    assert!(format!("{missing}").contains("nope"));
}

#[test]
fn test_file_wins_over_toml() {
    let (root, _guard) = temp_root();
    write(
        &root,
        "agent.md",
        "---\nname: worker\ndescription: from file\npermissionMode: ask\n---\n",
    );
    let toml_agent = crate::parse_agent(
        &PathBuf::from("toml"),
        "---\nname: worker\ndescription: from toml\npermissionMode: never\n---\n",
    )
    .expect("toml agent parses");
    let loader = AgentLoader::new()
        .with_toml(vec![toml_agent])
        .with_source(&root, AgentPriority::Project);
    let (registry, _errors) = loader.load();
    let worker = registry.get("worker").expect("worker registered");
    assert_eq!(
        worker.description, "from file",
        "the .md file wins over the shadow.toml fallback"
    );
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
