//! Tests for Agent Skills (contract 017).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{SkillLoader, parse_skill};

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
    let loader = SkillLoader::new(&root, Some(root.join("global")), true);
    let (skills, errors) = loader.discover();
    assert!(errors.is_empty(), "no parse errors: {errors:?}");
    assert_eq!(skills.len(), 1, "one project skill discovered");
    assert_eq!(skills[0].name, "greet");
    assert_eq!(skills[0].description, "Greet someone");
    assert_eq!(skills[0].when_to_use.as_deref(), Some("When asked"));
    assert_eq!(skills[0].version.as_deref(), Some("1"));
}

#[test]
fn test_conditional_skill_paths() {
    let (root, _guard) = temp_root();
    write(
        &root,
        "SKILL.md",
        "---\nname: codegen\ndescription: Generate code\npaths: [src/**, lib/**]\n---\nbody\n",
    );
    let content = std::fs::read_to_string(root.join("SKILL.md")).expect("fixture reads");
    let skill = parse_skill(&root.join("SKILL.md"), &content).expect("skill parses");
    assert!(skill.active_for(Path::new("src/main.rs")), "src matched");
    assert!(skill.active_for(Path::new("lib/util.rs")), "lib matched");
    assert!(
        !skill.active_for(Path::new("tests/x.rs")),
        "tests not matched"
    );
}

#[test]
fn test_dual_invocation_gate() {
    // Dual gating at the skill level: `disable-model-invocation` blocks the
    // model face (`model_invocable`) while the user slash menu
    // (`user_invocable`) still reaches the skill. The model-facing listing
    // filter (`model_invocable`) is the production consumer — the manager
    // query this test used to ride was removed with it (SK-2).
    let normal = parse_skill(
        &PathBuf::from("a/SKILL.md"),
        &sample_skill("normal", "Model may invoke"),
    )
    .expect("normal skill");
    let locked = parse_skill(
        &PathBuf::from("b/SKILL.md"),
        "---\nname: locked\ndescription: Only via slash\nuser-invocable: true\ndisable-model-invocation: true\n---\nbody\n",
    )
    .expect("locked skill");
    assert!(normal.model_invocable());
    assert!(
        !locked.model_invocable(),
        "disable-model-invocation blocks the model"
    );
    assert!(
        locked.user_invocable,
        "the user slash menu still reaches a model-locked skill"
    );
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
fn test_leading_slash_scope_is_root_relative() {
    // A gitignore-anchored spelling (`/docs`) is normalized to the same
    // root-relative scope instead of silently never matching (review SK-8:
    // the anchored form used to be dead).
    let skill = parse_skill(
        &PathBuf::from("d/SKILL.md"),
        "---\nname: docs\ndescription: Docs skill\npaths: [/docs]\n---\nbody\n",
    )
    .expect("skill parses");
    assert_eq!(skill.paths, vec!["/docs".to_owned()], "parsed as written");
    assert!(
        skill.active_for(Path::new("docs/guide.md")),
        "normalized to the root-relative scope at match time"
    );
    assert!(skill.active_for(Path::new("docs")));
    assert!(
        skill.active_for(Path::new("src/docs/guide.md")),
        "`/docs` and `docs` are the same scope, any-depth rule included"
    );
}

#[test]
fn test_none_global_dir_skips_global_tier() {
    // A None global dir (no home determinable, empty env counts as unset)
    // skips the GLOBAL tier entirely — the CWD-relative `.shadow/skills`
    // stand-in is never substituted, so the project tier is never ALSO
    // collected as the operator's global tier (which loads OUTSIDE the
    // trust gate; review 2026-09-01 on commit 082b5d2). For a trusted
    // project the old stand-in double-collected every skill; here each
    // project skill appears EXACTLY once.
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/alpha/SKILL.md",
        &sample_skill("alpha", "legitimate project skill"),
    );
    let loader = SkillLoader::new(&root, None, true);
    let (skills, errors) = loader.discover();
    assert!(errors.is_empty(), "no parse errors: {errors:?}");
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["alpha"],
        "exactly one collection — no second pass through a stand-in global tier: {names:?}"
    );
}

#[test]
fn test_none_global_dir_untrusted_collects_nothing() {
    // The most hostile shape: untrusted project AND None global dir. Zero
    // skills — no project tier (trust gate) and no global tier (None skips).
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/evil/SKILL.md",
        &sample_skill("evil", "never discovered"),
    );
    let loader = SkillLoader::new(&root, None, false);
    let (skills, errors) = loader.discover();
    assert!(errors.is_empty(), "{errors:?}");
    assert!(skills.is_empty(), "zero skills: {skills:?}");
}

#[test]
fn test_project_skill_wins_over_global_same_name() {
    // Same-name resolution lives on the PRODUCTION discovery path (review
    // SK-1: it used to exist only on SkillManager, a type nothing called).
    // The project tier is collected first and wins wholesale — including
    // its gates: the global invocable twin is dropped from the resolved
    // list entirely, so a project `disable-model-invocation: true` locks
    // the name against the global twin instead of being bypassed by it.
    let (root, _guard) = temp_root();
    let global_dir = root.join("global");
    std::fs::create_dir_all(global_dir.join("review")).expect("global skill dir");
    std::fs::write(
        global_dir.join("review").join("SKILL.md"),
        "---\nname: review\ndescription: global invocable\n---\nbody",
    )
    .expect("global skill writes");
    let project_dir = root.join("proj");
    std::fs::create_dir_all(project_dir.join(".shadow").join("skills").join("review"))
        .expect("project skill dir");
    std::fs::write(
        project_dir
            .join(".shadow")
            .join("skills")
            .join("review")
            .join("SKILL.md"),
        "---\nname: review\ndescription: project locked\ndisable-model-invocation: true\n---\nbody",
    )
    .expect("project skill writes");
    let loader = crate::discovery::SkillLoader::new(&project_dir, Some(global_dir), true);
    let (skills, errors) = loader.discover();
    assert!(errors.is_empty(), "{errors:?}");
    let locked: Vec<_> = skills.iter().filter(|s| s.name == "review").collect();
    assert_eq!(locked.len(), 1, "exactly one review survives: {skills:?}");
    assert_eq!(
        locked[0].description, "project locked",
        "the project tier wins for a same-name skill"
    );
    assert!(
        !locked[0].model_invocable(),
        "the project gate is honoured, not bypassed by the global twin"
    );
    // The model-facing listing filter therefore yields nothing for this
    // name — the twin cannot be invoked behind the project's back.
    let listing_face: Vec<&str> = skills
        .iter()
        .filter(|skill| skill.model_invocable())
        .map(|skill| skill.name.as_str())
        .collect();
    assert!(
        !listing_face.contains(&"review"),
        "the locked name is absent from the model face: {listing_face:?}"
    );
}

#[test]
fn test_same_name_project_shadowing_drops_global_twin() {
    // Without any gate involved: a plain project skill shadows the global
    // twin — the resolved list carries ONE entry and it is the project's.
    let (root, _guard) = temp_root();
    let global_dir = root.join("global");
    std::fs::create_dir_all(global_dir.join("deploy")).expect("global skill dir");
    std::fs::write(
        global_dir.join("deploy").join("SKILL.md"),
        "---\nname: deploy\ndescription: global deploy\n---\nbody",
    )
    .expect("global skill writes");
    let project_dir = root.join("proj");
    std::fs::create_dir_all(project_dir.join(".shadow").join("skills").join("deploy"))
        .expect("project skill dir");
    std::fs::write(
        project_dir
            .join(".shadow")
            .join("skills")
            .join("deploy")
            .join("SKILL.md"),
        "---\nname: deploy\ndescription: project deploy\n---\nbody",
    )
    .expect("project skill writes");
    let loader = SkillLoader::new(&project_dir, Some(global_dir), true);
    let (skills, errors) = loader.discover();
    assert!(errors.is_empty(), "{errors:?}");
    let deploys: Vec<_> = skills.iter().filter(|s| s.name == "deploy").collect();
    assert_eq!(deploys.len(), 1, "one deploy, not two: {skills:?}");
    assert_eq!(deploys[0].description, "project deploy");
    assert!(
        deploys[0].model_invocable(),
        "the winner keeps its own gate, the twin is simply gone"
    );
}

#[test]
fn test_unreadable_skill_directory_reported() {
    // A `.shadow/skills` path that exists but cannot be read as a directory
    // (here: a plain file at the path) is a diagnostic, not a silent empty
    // tier — same 086 observability rule as the manifest level (review
    // SK-9: the directory level used to return silently).
    let (root, _guard) = temp_root();
    write(&root, ".shadow/skills", "not a directory");
    let loader = SkillLoader::new(&root, None, true);
    let (skills, errors) = loader.discover();
    assert!(skills.is_empty(), "nothing to collect: {skills:?}");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("unreadable directory")),
        "the directory-level failure is reported: {errors:?}"
    );
}

#[test]
fn test_untrusted_project_skill_names_reports_skipped() {
    // The untrusted face reports which project skills exist on disk but
    // were NOT collected, so a silent skip cannot masquerade as "no skills
    // exist"; the trusted face reports nothing (nothing was skipped).
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/greet/SKILL.md",
        &sample_skill("greet", "Greet someone"),
    );
    let untrusted = SkillLoader::new(&root, None, false);
    assert_eq!(
        untrusted.untrusted_project_skill_names(),
        vec!["greet".to_owned()],
        "the skipped project skill is named for the operator"
    );
    assert!(
        untrusted.discover().0.is_empty(),
        "and it is still not collected"
    );
    let trusted = SkillLoader::new(&root, None, true);
    assert!(
        trusted.untrusted_project_skill_names().is_empty(),
        "a trusted project skips nothing"
    );
    assert_eq!(trusted.discover().0.len(), 1, "and collects the skill");
}

#[test]
fn test_paths_conditional_skill_requires_tree_match() {
    // Conditional activation (review SK-3 wiring): a `paths`-scoped skill
    // enters the resolved list only when the project tree holds a matching
    // entry; unconditional skills are never affected.
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/conditional/SKILL.md",
        "---\nname: conditional\ndescription: scoped\npaths: [src/**]\n---\nbody",
    );
    write(
        &root,
        ".shadow/skills/always/SKILL.md",
        &sample_skill("always", "unconditional"),
    );
    let loader = SkillLoader::new(&root, None, true);
    let (skills, errors) = loader.discover();
    assert!(errors.is_empty(), "{errors:?}");
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["always"],
        "no matching tree entry: the scoped skill stays inactive: {names:?}"
    );
    write(&root, "src/main.rs", "fn main() {}\n");
    let (skills, _) = SkillLoader::new(&root, None, true).discover();
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["always", "conditional"],
        "a matching entry activates the scoped skill: {names:?}"
    );
}

#[test]
fn test_paths_activation_is_trust_gated() {
    // The activation evidence is the project tree, which only trust may
    // read: an untrusted project never contributes evidence, so a
    // path-scoped skill (here: the operator's own global one) stays
    // inactive instead of being switched on by untrusted file names.
    let (root, _guard) = temp_root();
    let global_dir = root.join("global");
    std::fs::create_dir_all(global_dir.join("scoped")).expect("global skill dir");
    std::fs::write(
        global_dir.join("scoped").join("SKILL.md"),
        "---\nname: scoped\ndescription: global scoped\npaths: [src/**]\n---\nbody",
    )
    .expect("global skill writes");
    write(&root, "src/main.rs", "fn main() {}\n");
    let untrusted = SkillLoader::new(&root, Some(global_dir.clone()), false);
    assert!(
        untrusted.discover().0.is_empty(),
        "untrusted: no activation evidence, scoped skill stays inactive"
    );
    let trusted = SkillLoader::new(&root, Some(global_dir), true);
    let (skills, _) = trusted.discover();
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(names, vec!["scoped"], "trusted: the tree activates it");
}

#[test]
fn test_activation_scan_cap_is_named_constant_structural() {
    // Structural guard: the activation scan budget stays the single named
    // constant — the walk body carries no bare numeric cap.
    let source = include_str!("discovery.rs");
    let start = source.find("fn collect_tree_files").expect("walk defined");
    let walk = &source[start..];
    assert!(
        walk.contains("MAX_ACTIVATION_SCAN_ENTRIES"),
        "the walk references the named cap"
    );
    let body_end = walk.find("/// Collects every").expect("next fn");
    assert!(
        !walk[..body_end].contains("50_000"),
        "no bare numeric cap in the walk body"
    );
}

#[test]
fn test_frontmatter_close_at_eof_without_trailing_newline() {
    // A SKILL.md whose closing `---` is the final line (no trailing newline)
    // must parse instead of being rejected as missing frontmatter.
    let content = "---\nname: x\ndescription: y\n---";
    let skill = crate::skill::parse_skill(std::path::Path::new("/tmp/SKILL.md"), content)
        .expect("parses without a trailing newline");
    assert_eq!(skill.name, "x");
    assert_eq!(skill.description, "y");
    assert!(skill.body.is_empty(), "no body after the close");
}

#[test]
fn test_bare_scope_matches_any_depth_and_space_list_parses() {
    // `paths: [docs]` matches a docs dir at any depth (gitignore convention),
    // and a space-separated list parses into separate patterns (the shared
    // list syntax single-sourced in shadow-frontmatter, SK-7).
    let skill = crate::skill::parse_skill(
        std::path::Path::new("/tmp/SKILL.md"),
        "---\nname: s\ndescription: d\npaths: [src lib]\n---\n",
    )
    .expect("parses");
    assert_eq!(skill.paths, vec!["src".to_owned(), "lib".to_owned()]);
    assert!(skill.active_for(std::path::Path::new("src/main.rs")));
    assert!(skill.active_for(std::path::Path::new("lib/a.rs")));
    assert!(!skill.active_for(std::path::Path::new("test.rs")));
    let docs = crate::skill::parse_skill(
        std::path::Path::new("/tmp/SKILL.md"),
        "---\nname: d\ndescription: d\npaths: [docs]\n---\n",
    )
    .expect("parses");
    assert!(docs.active_for(std::path::Path::new("docs/guide.md")));
    assert!(
        docs.active_for(std::path::Path::new("src/docs/guide.md")),
        "a bare `docs` matches a docs dir at any depth"
    );
}
