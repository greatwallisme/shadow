//! Tests for Agent Skills (contract 017).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{SkillLoader, parse_skill};

// REQ-SHADOW-042-SKILLS scenario pins: discovery renders body and
// allowed-tools through the protocol single source; unknown forms and the
// session-id/effort forms ride verbatim (discovery carries no session).

#[test]
fn test_skill_body_renders_shadow_variables() {
    let root = std::env::temp_dir().join("shadow-042-skill-render");
    let dir = root.join(".shadow").join("skills").join("probe");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&dir).expect("skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: probe\ndescription: probe skill\n---\n\nRun ${SHADOW_SKILL_DIR}/run.sh from ${SHADOW_PROJECT_DIR}.\n",
    )
    .expect("skill written");
    let (skills, errors) = SkillLoader::new(&root, None, true).discover();
    assert!(errors.is_empty(), "{errors:?}");
    let skill = skills.iter().find(|s| s.name == "probe").expect("found");
    assert!(
        skill.body.contains(&format!("{}/run.sh", dir.display())),
        "{}",
        skill.body
    );
    assert!(skill.body.contains(root.to_string_lossy().as_ref()));
    assert!(!skill.body.contains("${SHADOW_PROJECT_DIR}"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_skill_allowed_tools_renders_variables() {
    let root = std::env::temp_dir().join("shadow-042-skill-tools");
    let dir = root.join(".shadow").join("skills").join("probe");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&dir).expect("skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: probe\ndescription: d\nallowed-tools: read,write\n---\nbody\n",
    )
    .expect("skill written");
    let (skills, errors) = SkillLoader::new(&root, None, true).discover();
    assert!(errors.is_empty(), "{errors:?}");
    let skill = skills.iter().find(|s| s.name == "probe").expect("found");
    assert_eq!(
        skill.allowed_tools,
        vec!["read".to_owned(), "write".to_owned()]
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_skill_body_undefined_variable_kept_verbatim() {
    let root = std::env::temp_dir().join("shadow-042-skill-unknown");
    let dir = root.join(".shadow").join("skills").join("probe");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&dir).expect("skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: probe\ndescription: d\n---\nkeep ${NOT_A_SHADOW_VAR} as-is\n",
    )
    .expect("skill written");
    let (skills, errors) = SkillLoader::new(&root, None, true).discover();
    assert!(errors.is_empty(), "{errors:?}");
    let skill = skills.iter().find(|s| s.name == "probe").expect("found");
    assert!(skill.body.contains("${NOT_A_SHADOW_VAR}"), "{}", skill.body);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn test_skill_render_session_forms_ride_verbatim() {
    // Discovery has no session: the session-id / effort forms are the REQ's
    // "no source" arm — verbatim, never emptied.
    let root = std::env::temp_dir().join("shadow-042-skill-session");
    let dir = root.join(".shadow").join("skills").join("probe");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&dir).expect("skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: probe\ndescription: d\n---\n${SHADOW_SESSION_ID}|${SHADOW_EFFORT}\n",
    )
    .expect("skill written");
    let (skills, errors) = SkillLoader::new(&root, None, true).discover();
    assert!(errors.is_empty(), "{errors:?}");
    let skill = skills.iter().find(|s| s.name == "probe").expect("found");
    assert!(
        skill.body.contains("${SHADOW_SESSION_ID}") && skill.body.contains("${SHADOW_EFFORT}"),
        "{}",
        skill.body
    );
    let _ = std::fs::remove_dir_all(&root);
}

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
fn test_project_skill_discovery_80() {
    test_project_skill_discovery();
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
fn test_when_to_use_kebab_alias() {
    let (root, _guard) = temp_root();
    write(
        &root,
        "SKILL.md",
        "---\nname: hint\ndescription: d\nwhen-to-use: Kebab form\n---\nbody\n",
    );
    let content = std::fs::read_to_string(root.join("SKILL.md")).expect("fixture reads");
    let skill = parse_skill(&root.join("SKILL.md"), &content).expect("skill parses");
    assert_eq!(skill.when_to_use.as_deref(), Some("Kebab form"));
}

#[test]
fn test_when_to_use_first_occurrence_wins() {
    let (root, _guard) = temp_root();
    // Both spellings present: document order decides, in both directions.
    write(
        &root,
        "SKILL.md",
        "---\nname: hint\ndescription: d\nwhen-to-use: Kebab first\nwhen_to_use: Snake second\n---\nbody\n",
    );
    let content = std::fs::read_to_string(root.join("SKILL.md")).expect("fixture reads");
    let skill = parse_skill(&root.join("SKILL.md"), &content).expect("skill parses");
    assert_eq!(skill.when_to_use.as_deref(), Some("Kebab first"));

    write(
        &root,
        "other.md",
        "---\nname: hint\ndescription: d\nwhen_to_use: Snake first\nwhen-to-use: Kebab second\n---\nbody\n",
    );
    let content = std::fs::read_to_string(root.join("other.md")).expect("fixture reads");
    let skill = parse_skill(&root.join("other.md"), &content).expect("skill parses");
    assert_eq!(skill.when_to_use.as_deref(), Some("Snake first"));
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
fn test_none_global_dir_untrusted_collects_nothing_171() {
    test_none_global_dir_untrusted_collects_nothing();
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
fn test_untrusted_skip_diagnostic_reports_skipped() {
    // The untrusted face reports which project skills exist on disk but
    // were NOT collected, so a silent skip cannot masquerade as "no skills
    // exist"; the trusted face reports nothing (nothing was skipped). The
    // message body is single-sourced on the loader — both CLI assembly
    // points render it verbatim.
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/greet/SKILL.md",
        &sample_skill("greet", "Greet someone"),
    );
    let untrusted = SkillLoader::new(&root, None, false);
    let hint = untrusted
        .untrusted_skip_diagnostic()
        .expect("the skip hint is present for an untrusted project");
    assert!(
        hint.contains("1 project skill(s) skipped")
            && hint.contains("greet")
            && hint.contains("SHADOW_TRUST_PROJECT=1"),
        "the hint names the skill and the escape hatch: {hint}"
    );
    assert!(
        untrusted.discover().0.is_empty(),
        "and it is still not collected"
    );
    let trusted = SkillLoader::new(&root, None, true);
    assert!(
        trusted.untrusted_skip_diagnostic().is_none(),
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
    // The no-evidence drop is named (skills NEW-3, 2026-10-05 批3c修订).
    assert!(
        errors
            .iter()
            .any(|error| error.contains("conditional") && error.contains("no matching file")),
        "{errors:?}"
    );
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

#[test]
fn test_paths_activation_includes_hidden_entries() {
    // Dot-directories are legitimate project content for activation
    // purposes (gitignore semantics match dotfiles): a scope such as
    // `.github/workflows` finds its evidence even though the entry is
    // hidden. The walk's default hidden() skip used to blind every
    // dot-path scope.
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/ci/SKILL.md",
        "---\nname: ci\ndescription: scoped to workflows\npaths: [.github/workflows]\n---\nbody",
    );
    let (skills, errors) = SkillLoader::new(&root, None, true).discover();
    // The no-evidence drop is named (skills NEW-3, 2026-10-05 批3c修订).
    assert!(
        errors
            .iter()
            .any(|error| error.contains("ci") && error.contains("no matching file")),
        "{errors:?}"
    );
    assert!(
        skills.is_empty(),
        "no evidence yet: the scoped skill stays inactive"
    );
    write(&root, ".github/workflows/ci.yml", "on: push\n");
    let (skills, _) = SkillLoader::new(&root, None, true).discover();
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["ci"],
        "a hidden entry counts as activation evidence: {names:?}"
    );
}

#[test]
fn test_single_star_stays_within_one_component() {
    // `*` must not cross a directory separator (the documented
    // gitignore-flavored subset): `src/*.rs` matches src/main.rs but never
    // src/a/main.rs, and never swallows a differently-suffixed name.
    let skill = crate::skill::parse_skill(
        std::path::Path::new("/tmp/SKILL.md"),
        "---\nname: s\ndescription: d\npaths: [src/*.rs]\n---\n",
    )
    .expect("parses");
    assert!(skill.active_for(std::path::Path::new("src/main.rs")));
    assert!(
        !skill.active_for(std::path::Path::new("src/a/main.rs")),
        "a single `*` does not cross a component boundary"
    );
    assert!(
        !skill.active_for(std::path::Path::new("src/main.rs.bak")),
        "the literal `.rs` tail is still matched exactly"
    );
}

#[test]
fn test_recursive_glob_still_crosses_components() {
    // Guard for the separator-literal switch: `**` keeps matching across
    // components; only a single `*` became component-bound.
    let skill = crate::skill::parse_skill(
        std::path::Path::new("/tmp/SKILL.md"),
        "---\nname: s\ndescription: d\npaths: [src/**/*.rs]\n---\n",
    )
    .expect("parses");
    assert!(skill.active_for(std::path::Path::new("src/a/b/main.rs")));
    assert!(skill.active_for(std::path::Path::new("src/main.rs")));
}

#[test]
fn test_invalid_glob_pattern_rejected_at_parse() {
    // A pattern the glob compiler rejects (an unclosed `[` class) refuses
    // the SKILL.md at parse time instead of silently never activating at
    // assembly time (contract 086: no silent never-match).
    let error = crate::skill::parse_skill(
        std::path::Path::new("bad/SKILL.md"),
        "---\nname: s\ndescription: d\npaths: docs/[abc\n---\n",
    )
    .expect_err("an unclosed bracket class is invalid");
    assert!(
        matches!(&error, crate::SkillError::InvalidValue { field, .. } if field == "paths"),
        "{error}"
    );
}

#[test]
fn test_conditional_twin_inactive_leaves_global_twin_listed() {
    // Resolution order: activation runs BEFORE the name dedup, so the
    // winner is resolved among ACTIVE skills — a project twin that is
    // inactive under its `paths` scope never suppresses the global
    // unconditional twin (dedup-first used to let an inactive shadow kill
    // the name entirely).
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
        "---\nname: deploy\ndescription: project deploy\npaths: [docs]\n---\nbody",
    )
    .expect("project skill writes");
    let (skills, errors) =
        SkillLoader::new(&project_dir, Some(global_dir.clone()), true).discover();
    // The no-evidence drop is named (skills NEW-3, 2026-10-05 批3c修订).
    assert!(
        errors
            .iter()
            .any(|error| error.contains("deploy") && error.contains("no matching file")),
        "{errors:?}"
    );
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["deploy"],
        "the name survives via the global twin: {names:?}"
    );
    assert_eq!(skills[0].description, "global deploy");
    // Once the evidence appears (a matching FILE — an empty directory is
    // not tree evidence), the project twin wins wholesale.
    write(&project_dir, "docs/runbook.md", "runbook\n");
    let (skills, _) = SkillLoader::new(&project_dir, Some(global_dir), true).discover();
    assert_eq!(skills.len(), 1, "one deploy, not two: {skills:?}");
    assert_eq!(
        skills[0].description, "project deploy",
        "an ACTIVE project twin shadows the global one"
    );
}

#[test]
fn test_untrusted_scoped_global_skill_reports_inactivity() {
    // An untrusted project drops every path-scoped skill — including the
    // operator's own global ones (no evidence may be read) — and each
    // dropped skill is NAMED in the diagnostics with the escape hatch
    // (contract 086: the inactivity must not masquerade as an absent
    // skill).
    let (root, _guard) = temp_root();
    let global_dir = root.join("global");
    std::fs::create_dir_all(global_dir.join("scoped")).expect("global skill dir");
    std::fs::write(
        global_dir.join("scoped").join("SKILL.md"),
        "---\nname: scoped\ndescription: global scoped\npaths: [src/**]\n---\nbody",
    )
    .expect("global skill writes");
    let (skills, errors) = SkillLoader::new(&root, Some(global_dir), false).discover();
    assert!(skills.is_empty(), "no evidence, no activation: {skills:?}");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("scoped") && error.contains("SHADOW_TRUST_PROJECT=1")),
        "the inactivity is named with the escape hatch: {errors:?}"
    );
}

#[test]
fn test_activation_evidence_requires_files_under_the_scope() {
    // Evidence is FILE entries (review: the walker used to feed directory
    // entries too, so a bare scope was answered by an empty directory
    // alone); a file inside re-activates the skill. The scope name is
    // chosen to not collide with the skill's own directory: a bare scope
    // matches a path component at any depth, and the manifest's own
    // `.shadow/skills/<name>/` chain must not be its own evidence.
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/gen/SKILL.md",
        "---\nname: gen\ndescription: d\npaths: [reports]\n---\nbody",
    );
    std::fs::create_dir_all(root.join("reports")).expect("empty reports dir");
    let (skills, _) = SkillLoader::new(&root, None, true).discover();
    assert!(
        skills.is_empty(),
        "an empty reports/ dir is no evidence: {skills:?}"
    );
    write(&root, "reports/summary.md", "content\n");
    let (skills, _) = SkillLoader::new(&root, None, true).discover();
    assert_eq!(skills.len(), 1, "a file inside activates: {skills:?}");
}

#[test]
fn test_activation_gitignore_respected_without_repository() {
    // VCS ignores must not switch off exactly in the no-repository case
    // (the walk root IS the cwd subtree there): a .gitignore'd generated
    // tree is no activation evidence even outside any repository.
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/gen/SKILL.md",
        "---\nname: gen\ndescription: d\npaths: [generated/**]\n---\nbody",
    );
    write(&root, ".gitignore", "generated/\n");
    write(&root, "generated/out.txt", "artifact\n");
    let (skills, _) = SkillLoader::new(&root, None, true).discover();
    assert!(
        skills.is_empty(),
        "a gitignored artifact is no evidence outside a repo: {skills:?}"
    );
}

#[test]
fn test_skill_self_scoped_paths_not_self_certifying() {
    // skills NEW-2 (2026-10-05 批3c修订): a skill whose `paths` scope is its
    // own directory name can no longer be activated by its own SKILL.md —
    // the scope gate must not certify itself. Only a foreign matching file
    // in the tree activates it.
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/foo/SKILL.md",
        "---\nname: foo\ndescription: self scoped\npaths: [foo]\n---\nbody",
    );
    let (skills, errors) = SkillLoader::new(&root, None, true).discover();
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert!(
        !names.contains(&"foo"),
        "the skill's own file must not self-certify: {names:?}"
    );
    assert!(
        errors.iter().any(|error| error.contains("foo")),
        "the no-evidence drop is named: {errors:?}"
    );
    write(&root, "docs/foo/readme.md", "evidence\n");
    let (skills, _) = SkillLoader::new(&root, None, true).discover();
    let names: Vec<&str> = skills.iter().map(|skill| skill.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["foo"],
        "a foreign matching file activates it: {names:?}"
    );
}

#[test]
fn test_trusted_scoped_skill_drop_reports_diagnostic() {
    // skills NEW-3 (2026-10-05 批3c修订): under trust a scoped skill with no
    // matching evidence is dropped WITH a naming diagnostic — the same
    // observability the untrusted arm already had, never a silent retain.
    let (root, _guard) = temp_root();
    write(
        &root,
        ".shadow/skills/scoped/SKILL.md",
        "---\nname: scoped\ndescription: scoped\npaths: [src/**]\n---\nbody",
    );
    let (skills, errors) = SkillLoader::new(&root, None, true).discover();
    assert!(skills.is_empty(), "no evidence: skill stays inactive");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("scoped") && error.contains("no matching file")),
        "the drop names the skill and the reason: {errors:?}"
    );
}

#[test]
fn test_skill_negation_pattern_rejected_at_parse() {
    // skills NEW-4 (2026-10-05 批3c修订): a `!`-negation pattern is refused
    // at parse time (it is a literal that can never match — the old shape
    // parsed fine and silently deactivated the skill).
    let error = parse_skill(
        Path::new("/tmp/SKILL.md"),
        "---\nname: s\ndescription: d\npaths: [!docs]\n---\n",
    )
    .expect_err("negation pattern must be rejected");
    let text = error.to_string();
    assert!(text.contains("negation"), "{text}");
    assert!(text.contains("!docs"), "{text}");
}

#[test]
fn test_skill_activation_tree_errors_and_cap_visible() {
    // skills NEW-8 (2026-10-05 批3c修订): a scan-cap hit leaves a truncation
    // note (undercounted evidence must not stay silent), and the walk's IO
    // error arm surfaces through the same errors channel (structural pin —
    // a deterministic unreadable entry is not constructible as root).
    let (root, _guard) = temp_root();
    write(&root, "a.txt", "x\n");
    write(&root, "b.txt", "x\n");
    let mut errors = Vec::new();
    let files = crate::discovery::collect_tree_files_capped(&root, 1, &mut errors);
    assert_eq!(files.len(), 1, "the cap stops the collection");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("capped at 1") && error.contains("missing evidence")),
        "the cap hit is named: {errors:?}"
    );
    // Structural pin on the walk error arm (root bypasses permission-based
    // unreadability, so the arm is not behaviorally reachable here).
    let source = include_str!("discovery.rs");
    let start = source
        .find("fn collect_tree_files_capped")
        .expect("capped walk defined");
    let body = &source[start..source.find("/// Collects every").expect("next fn")];
    assert!(
        body.contains("\"activation tree walk error at {at}: {error}\""),
        "walk IO errors surface through the errors channel"
    );
}

#[test]
fn test_license_field_parses() {
    // `license` is part of the Agent Skills spec and used to fall into the
    // silent unknown-key arm. It parses verbatim (a name or a reference to a
    // bundled license file) and stays declarative: absent means `None`, and
    // an empty value collapses to `None` rather than an empty string.
    let path = Path::new("/tmp/SKILL.md");
    let skill = parse_skill(
        path,
        "---\nname: licensed\ndescription: d\nlicense: Apache-2.0\n---\nbody\n",
    )
    .expect("parses");
    assert_eq!(skill.license.as_deref(), Some("Apache-2.0"));

    let absent = parse_skill(path, "---\nname: n\ndescription: d\n---\nbody\n").expect("parses");
    assert_eq!(absent.license, None, "absent field is None");

    let empty =
        parse_skill(path, "---\nname: e\ndescription: d\nlicense:\n---\nbody\n").expect("parses");
    assert_eq!(empty.license, None, "an empty value collapses to None");

    // A prose license reference (the spec's `Proprietary. LICENSE.txt has
    // complete terms` shape) survives intact — the value is not a list.
    let prose = parse_skill(
        path,
        "---\nname: p\ndescription: d\nlicense: Proprietary. LICENSE.txt has complete terms\n---\n",
    )
    .expect("parses");
    assert_eq!(
        prose.license.as_deref(),
        Some("Proprietary. LICENSE.txt has complete terms")
    );
}

#[test]
fn test_compatibility_field_parses() {
    // `compatibility` is the Agent Skills spec's environment-requirement
    // field (intended product, system packages, network access). Same
    // three-state contract as `license`: declared means verbatim, absent and
    // empty both collapse to `None`; no consumer gates on it.
    let path = Path::new("/tmp/SKILL.md");
    let skill = parse_skill(
        path,
        "---\nname: c\ndescription: d\ncompatibility: Requires git, docker, jq, and access to the internet\n---\nbody\n",
    )
    .expect("parses");
    assert_eq!(
        skill.compatibility.as_deref(),
        Some("Requires git, docker, jq, and access to the internet")
    );

    let absent = parse_skill(path, "---\nname: n\ndescription: d\n---\nbody\n").expect("parses");
    assert_eq!(absent.compatibility, None, "absent field is None");

    let empty = parse_skill(
        path,
        "---\nname: e\ndescription: d\ncompatibility:\n---\nbody\n",
    )
    .expect("parses");
    assert_eq!(
        empty.compatibility, None,
        "an empty value collapses to None"
    );
}

#[test]
fn test_metadata_block_parses_flat_entries() {
    // The spec's `metadata` is a flat `string -> string` map written as an
    // INDENTED block. Entries keep their authored spelling and value verbatim
    // (quotes included, like `description`); the map is ordered so a
    // fingerprint over it is stable.
    let path = Path::new("/tmp/SKILL.md");
    let skill = parse_skill(
        path,
        "---\nname: m\ndescription: d\nmetadata:\n  author: Ada\n  homepage: https://example.test\n---\nbody\n",
    )
    .expect("parses");
    assert_eq!(
        skill.metadata.get("author").map(String::as_str),
        Some("Ada")
    );
    assert_eq!(
        skill.metadata.get("homepage").map(String::as_str),
        Some("https://example.test")
    );
    // Ordered map: a fingerprint over it must not depend on hash iteration.
    let keys: Vec<&str> = skill.metadata.keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["author", "homepage"], "the map is ordered");
}

#[test]
fn test_metadata_block_closes_at_a_top_level_key() {
    // A non-indented line ENDS the block: the lines after it are ordinary
    // top-level fields, never metadata entries. This is the arm that makes
    // `version` after a `metadata:` block parse as `version` and not as a
    // metadata key.
    let path = Path::new("/tmp/SKILL.md");
    let skill = parse_skill(
        path,
        "---\nname: m\ndescription: d\nmetadata:\n  author: Ada\nversion: 2.1\n---\nbody\n",
    )
    .expect("parses");
    assert_eq!(
        skill.metadata.get("author").map(String::as_str),
        Some("Ada")
    );
    assert!(
        !skill.metadata.contains_key("version"),
        "a top-level key after the block is not absorbed: {:?}",
        skill.metadata
    );
    assert_eq!(skill.version.as_deref(), Some("2.1"));
}

#[test]
fn test_metadata_block_drops_nested_and_valueless_entries() {
    // Two shapes the flat map cannot hold, both silently narrowed rather than
    // flattened into bogus keys: an entry indented DEEPER than the block's
    // first entry is a nested value, and an entry with no value carries
    // nothing.
    let path = Path::new("/tmp/SKILL.md");
    let skill = parse_skill(
        path,
        "---\nname: m\ndescription: d\nmetadata:\n  author: Ada\n    nested: value\n  empty:\n  tags: rust\n---\nbody\n",
    )
    .expect("parses");
    assert_eq!(
        skill.metadata.get("author").map(String::as_str),
        Some("Ada")
    );
    assert_eq!(
        skill.metadata.get("tags").map(String::as_str),
        Some("rust"),
        "an entry at the block's own depth still lands"
    );
    assert!(
        !skill.metadata.contains_key("nested"),
        "a deeper-indented line is a nested value, not a flat entry: {:?}",
        skill.metadata
    );
    assert!(
        !skill.metadata.contains_key("empty"),
        "a value-less entry is dropped: {:?}",
        skill.metadata
    );
}

#[test]
fn test_metadata_absent_is_an_empty_map() {
    // Three-state contract like `license`/`compatibility`, except the empty
    // state is an empty MAP rather than `None`: absent, a bare header, and an
    // inline JSON-style value all leave the map empty (the block grammar is
    // the only accepted form; inventing a wider one would misread authored
    // content).
    let path = Path::new("/tmp/SKILL.md");
    let absent = parse_skill(path, "---\nname: m\ndescription: d\n---\nbody\n").expect("parses");
    assert!(
        absent.metadata.is_empty(),
        "absent metadata is an empty map"
    );

    let bare = parse_skill(path, "---\nname: m\ndescription: d\nmetadata:\n---\n").expect("parses");
    assert!(bare.metadata.is_empty(), "a bare header carries no entries");

    let inline = parse_skill(
        path,
        "---\nname: m\ndescription: d\nmetadata: {author: Ada}\n---\n",
    )
    .expect("parses");
    assert!(
        inline.metadata.is_empty(),
        "an inline JSON-style value is NOT parsed as a block: {:?}",
        inline.metadata
    );
}
