//! Tests for Agent Skills (contract 017).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::manager::SkillManager;
use crate::{LISTING_MARKER, SkillLoader, parse_skill};

/// Creates a unique temp root with a `.git` marker and returns a guard.
fn temp_root() -> (PathBuf, TempRootGuard) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shadow-skills-unit-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir creates");
    std::fs::create_dir_all(dir.join(".git")).expect("git marker creates");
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

fn sample_skill(name: &str, description: &str) -> String {
    format!(
        "---\nname: {name}\ndescription: {description}\nwhen_to_use: When asked\nversion: 1\n---\n\n{name} body\n"
    )
}

#[test]
fn test_project_skill_discovery() {
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/greet/SKILL.md",
        &sample_skill("greet", "Greet someone"),
    );
    let loader = SkillLoader::new(&root, root.join("global"), true);
    let (skills, errors) = loader.discover();
    assert!(errors.is_empty(), "no parse errors: {errors:?}");
    assert_eq!(skills.len(), 1, "one project skill discovered");
    assert_eq!(skills[0].name, "greet");
    // The discovered skill is injectable through a manager.
    let mut manager = SkillManager::new(skills);
    let listing = manager.inject_skill_listing();
    assert!(listing.text.contains("greet"), "listing: {}", listing.text);
}

#[test]
fn test_conditional_skill_paths() {
    let (root, _guard) = temp_root();
    write(
        &root,
        "SKILL.md",
        "---\nname: codegen\ndescription: Generate code\npaths: [src/**, lib/**]\n---\nbody\n",
    );
    let skill = parse_skill(
        &root.join("SKILL.md"),
        &std::fs::read_to_string(root.join("SKILL.md")).unwrap(),
    )
    .expect("skill parses");
    assert!(skill.active_for(Path::new("src/main.rs")), "src matched");
    assert!(skill.active_for(Path::new("lib/util.rs")), "lib matched");
    assert!(
        !skill.active_for(Path::new("tests/x.rs")),
        "tests not matched"
    );
}

#[test]
fn test_skill_listing_incremental_inject() {
    let mut manager = SkillManager::new(vec![
        crate::parse_skill(
            &PathBuf::from("a/SKILL.md"),
            &sample_skill("alpha", "Does alpha"),
        )
        .expect("skill a"),
        crate::parse_skill(
            &PathBuf::from("b/SKILL.md"),
            &sample_skill("beta", "Does beta"),
        )
        .expect("skill b"),
    ]);
    let first = manager.inject_skill_listing();
    assert!(
        first.text.starts_with(LISTING_MARKER),
        "listing is a skill_listing attachment: {}",
        first.text
    );
    assert!(first.text.contains("alpha") && first.text.contains("beta"));
    assert_eq!(first.names, vec!["alpha".to_owned(), "beta".to_owned()]);
    // The second injection is deduped: nothing re-sent.
    let second = manager.inject_skill_listing();
    assert!(
        second.text.is_empty(),
        "sentSkillNames dedupes: {}",
        second.text
    );
}

#[test]
fn test_skill_change_incremental_announce() {
    let mut manager = SkillManager::new(vec![
        crate::parse_skill(&PathBuf::from("a/SKILL.md"), &sample_skill("alpha", "v1"))
            .expect("skill a"),
        crate::parse_skill(&PathBuf::from("b/SKILL.md"), &sample_skill("beta", "v1"))
            .expect("skill b"),
    ]);
    let _ = manager.inject_skill_listing();
    // Hot reload changes alpha's body; beta stays identical.
    manager.replace(vec![
        crate::parse_skill(&PathBuf::from("a/SKILL.md"), &sample_skill("alpha", "v2"))
            .expect("skill a changed"),
        crate::parse_skill(&PathBuf::from("b/SKILL.md"), &sample_skill("beta", "v1"))
            .expect("skill b unchanged"),
    ]);
    let listing = manager.inject_skill_listing();
    assert_eq!(
        listing.names,
        vec!["alpha".to_owned()],
        "only the changed skill is re-announced: {}",
        listing.text
    );
    assert!(!listing.text.contains("beta"));
}

#[test]
fn test_dual_invocation_gate() {
    let mut manager = SkillManager::new(vec![
        crate::parse_skill(
            &PathBuf::from("a/SKILL.md"),
            &sample_skill("normal", "Model may invoke"),
        )
        .expect("normal skill"),
        crate::parse_skill(
            &PathBuf::from("b/SKILL.md"),
            "---\nname: locked\ndescription: Only via slash\nuser-invocable: true\ndisable-model-invocation: true\n---\nbody\n",
        )
        .expect("locked skill"),
    ]);
    assert!(manager.model_can_invoke("normal"));
    assert!(
        !manager.model_can_invoke("locked"),
        "disable-model-invocation blocks the model"
    );
    // resetSentSkillNames makes the next round announce everything again.
    let _ = manager.inject_skill_listing();
    manager.reset_sent_skill_names();
    let listing = manager.inject_skill_listing();
    assert_eq!(listing.names.len(), 2, "reset announces all skills");
}

#[test]
fn test_invalid_frontmatter_rejected() {
    // Missing description is rejected.
    let path = PathBuf::from("bad/SKILL.md");
    let error =
        parse_skill(&path, "---\nname: broken\n---\nbody\n").expect_err("missing description");
    assert!(
        matches!(&error, crate::SkillError::MissingField { field, .. } if field == "description"),
        "{error}"
    );
    // Missing frontmatter entirely is rejected.
    let error = parse_skill(&path, "no frontmatter here\n").expect_err("missing frontmatter");
    assert!(matches!(
        error,
        crate::SkillError::MissingFrontmatter { .. }
    ));
    // A malformed value is rejected.
    let error = parse_skill(
        &path,
        "---\nname: x\ndescription: y\ndisable-model-invocation: maybe\n---\nbody\n",
    )
    .expect_err("invalid boolean");
    assert!(matches!(error, crate::SkillError::InvalidValue { .. }));
}

#[test]
fn test_crlf_frontmatter_parses() {
    // A Windows-checked-out SKILL.md (CRLF line endings) parses identically.
    let path = PathBuf::from("win/SKILL.md");
    let content = "---\r\nname: win\r\ndescription: Windows skill\r\n---\r\nbody\r\n";
    let skill = parse_skill(&path, content).expect("CRLF frontmatter parses");
    assert_eq!(skill.name, "win");
    assert_eq!(skill.description, "Windows skill");
    assert_eq!(skill.body, "body\r\n");
}

#[test]
fn test_bare_prefix_path_matches_subtree() {
    // gitignore-style `paths: [docs]` activates for files under docs/.
    let path = PathBuf::from("d/SKILL.md");
    let skill = parse_skill(
        &path,
        "---\nname: docs\ndescription: Docs skill\npaths: [docs]\n---\nbody\n",
    )
    .expect("skill parses");
    assert!(
        skill.active_for(Path::new("docs/guide.md")),
        "docs subtree matched"
    );
    assert!(
        skill.active_for(Path::new("docs")),
        "the dir itself matches"
    );
    assert!(
        !skill.active_for(Path::new("src/main.rs")),
        "unrelated path not matched"
    );
}

#[test]
fn test_same_name_different_source_not_reannounced() {
    // Two skills with the same name from different tiers (global + project)
    // are keyed by source path, so both are announced once and stay announced.
    let mut manager = SkillManager::new(vec![
        parse_skill(
            &PathBuf::from("global/SKILL.md"),
            &sample_skill("review", "Global review"),
        )
        .expect("global skill"),
        parse_skill(
            &PathBuf::from("project/SKILL.md"),
            &sample_skill("review", "Project review"),
        )
        .expect("project skill"),
    ]);
    let first = manager.inject_skill_listing();
    assert_eq!(first.names.len(), 2, "both tiers announced once");
    let second = manager.inject_skill_listing();
    assert!(
        second.text.is_empty(),
        "no re-announce churn: {:?}",
        second.text
    );
}

#[test]
fn test_replace_prunes_sent() {
    let mut manager = SkillManager::new(vec![
        parse_skill(&PathBuf::from("a/SKILL.md"), &sample_skill("fmt", "v1")).expect("skill"),
    ]);
    let _ = manager.inject_skill_listing();
    // Hot reload removes the skill, then re-adds it with identical content.
    manager.replace(vec![]);
    manager.replace(vec![
        parse_skill(&PathBuf::from("a/SKILL.md"), &sample_skill("fmt", "v1")).expect("skill"),
    ]);
    let listing = manager.inject_skill_listing();
    assert_eq!(
        listing.names,
        vec!["fmt".to_owned()],
        "re-added skill is announced again"
    );
}

#[test]
fn test_unknown_name_not_model_invocable() {
    let manager = SkillManager::new(vec![
        parse_skill(
            &PathBuf::from("a/SKILL.md"),
            &sample_skill("known", "Known"),
        )
        .expect("skill"),
    ]);
    assert!(
        !manager.model_can_invoke("nope"),
        "missing names are never auto-invocable"
    );
    assert!(manager.model_can_invoke("known"));
}
