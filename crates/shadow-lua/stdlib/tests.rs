//! Tests for the cross-platform `shadow.*` stdlib (contract 016).

use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::sandbox::{LuaSandbox, SandboxLimits, SandboxTier};

/// Creates a unique temp root and returns a guard that removes it on drop.
fn temp_root() -> (PathBuf, TempRootGuard) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shadow-stdlib-{}-{n}", std::process::id()));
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

/// The 15 stdlib module names, in the contract's order.
const ALL_MODULES: [&str; 15] = [
    "fs",
    "path",
    "process",
    "http",
    "json",
    "regex",
    "glob",
    "time",
    "env",
    "terminal",
    "hashing",
    "strings",
    "compression",
    "os",
    "vault",
];

fn sandbox(tier: SandboxTier) -> (LuaSandbox, TempRootGuard) {
    let (root, guard) = temp_root();
    let sandbox = LuaSandbox::new(tier, &root, SandboxLimits::default()).expect("sandbox builds");
    (sandbox, guard)
}

#[test]
fn test_all_stdlib_modules_available_81() {
    test_all_stdlib_modules_available();
}

#[test]
fn test_all_stdlib_modules_available() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    for name in ALL_MODULES {
        let kind = sandbox
            .eval(&format!("type(shadow.{name})"))
            .expect("module type readable");
        assert!(
            matches!(&kind, mlua::Value::String(v) if v.to_string_lossy() == "table"),
            "module `{name}` loads as a table: {kind:?}"
        );
    }
    // A representative callable from a few modules proves the tables work.
    let platform = sandbox
        .eval("shadow.os.platform()")
        .expect("os.platform callable");
    assert!(matches!(platform, mlua::Value::String(_)), "{platform:?}");
    let now = sandbox
        .eval("shadow.time.now()")
        .expect("time.now callable");
    assert!(matches!(now, mlua::Value::String(_)), "{now:?}");
}

#[test]
fn test_shadow_fs_read_write() {
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    sandbox
        .exec(r#"shadow.fs.write_file("note.txt", "round trip")"#)
        .expect("writes through shadow.fs");
    let value = sandbox
        .eval(r#"shadow.fs.read_file("note.txt")"#)
        .expect("reads back");
    assert!(
        matches!(&value, mlua::Value::String(v) if v.to_string_lossy() == "round trip"),
        "content matches: {value:?}"
    );
    // The temp root is removed by the guard on drop (cleanup).
}

/// Builds a Project sandbox whose primary root is `script_dir` with `extra`
/// roots appended (REQ-SHADOW-037-FSROOTS).
fn sandbox_with_roots(script_dir: PathBuf, extra: Vec<PathBuf>) -> LuaSandbox {
    LuaSandbox::with_terminal_sink_and_roots(
        SandboxTier::Project,
        script_dir,
        extra,
        SandboxLimits::default(),
        crate::sandbox::TerminalSink::Stdout,
    )
    .expect("sandbox builds")
}

#[test]
fn test_fs_reads_resolve_across_roots() {
    // REQ-SHADOW-037-FSROOTS: with roots [script dir, project root], a
    // script reads project files by project-root-relative path.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    std::fs::write(project_dir.join("lib.txt"), "from project root").expect("project file writes");
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir]);
    let value = sandbox
        .eval(r#"shadow.fs.read_file("lib.txt")"#)
        .expect("the project file is readable across roots");
    assert!(
        matches!(&value, mlua::Value::String(v) if v.to_string_lossy() == "from project root"),
        "{value:?}"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_write_existing_file_in_place_across_roots() {
    // REQ-SHADOW-037-FSROOTS: an existing project file is rewritten in
    // place — no copy lands in the script directory.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    std::fs::write(project_dir.join("notes.txt"), "old").expect("project file writes");
    let sandbox = sandbox_with_roots(script_dir.clone(), vec![project_dir.clone()]);
    sandbox
        .exec(r#"shadow.fs.write_file("notes.txt", "new")"#)
        .expect("writes in place");
    assert_eq!(
        std::fs::read_to_string(project_dir.join("notes.txt")).expect("reads"),
        "new",
        "the original file is updated"
    );
    assert!(
        !script_dir.join("notes.txt").exists(),
        "no duplicate lands in the script directory"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_write_new_file_lands_primary_root() {
    // REQ-SHADOW-037-FSROOTS: a brand-new path lands in the PRIMARY root
    // (the script directory), keeping sibling-file writes where they were.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    let sandbox = sandbox_with_roots(script_dir.clone(), vec![project_dir.clone()]);
    sandbox
        .exec(r#"shadow.fs.write_file("brand-new.txt", "v")"#)
        .expect("writes");
    assert!(
        script_dir.join("brand-new.txt").exists(),
        "the new file lands in the script directory"
    );
    assert!(
        !project_dir.join("brand-new.txt").exists(),
        "the project root is not polluted"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
#[cfg(unix)]
fn test_fs_symlink_escape_rejected_across_roots() {
    // REQ-SHADOW-037-FSROOTS: the per-component symlink walk holds on EVERY
    // root — a link in the script dir pointing outside both roots is still
    // refused even though the project root is also a root.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    // The pid key disambiguates PROCESSES, not the threads one test binary
    // runs on: this file must also be unique per TEST (2026-10-21 flake —
    // the escape test below shared `shadow-secret-{pid}` and one's cleanup
    // deleted the other's fixture mid-read).
    let secret = std::env::temp_dir().join(format!("shadow-secret-roots-{}", std::process::id()));
    std::fs::write(&secret, "secret").expect("secret writes");
    std::os::unix::fs::symlink(&secret, script_dir.join("leak")).expect("link creates");
    std::fs::write(project_dir.join("ok.txt"), "visible").expect("project file writes");
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir.clone()]);
    let error = sandbox
        .eval(r#"shadow.fs.read_file("leak")"#)
        .expect_err("the out-of-bounds link is refused");
    assert!(
        error.to_string().contains("not found under any"),
        "the link never resolves to the outside file: {error}"
    );
    let value = sandbox
        .eval(r#"shadow.fs.read_file("ok.txt")"#)
        .expect("the project file reads across roots");
    assert!(
        matches!(&value, mlua::Value::String(v) if v.to_string_lossy() == "visible"),
        "{value:?}"
    );
    let _ = std::fs::remove_file(&secret);
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_glob_expands_across_roots() {
    // REQ-SHADOW-037-FSROOTS: glob expands under every root; results are
    // root-relative and cross-root duplicates merge.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    std::fs::write(script_dir.join("a.lua"), "return 1").expect("script-dir file writes");
    std::fs::write(project_dir.join("b.lua"), "return 2").expect("project file writes");
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir]);
    let value = sandbox
        .eval(r#"shadow.glob.expand("*.lua")"#)
        .expect("glob expands across roots");
    let matches = match value {
        mlua::Value::Table(table) => table
            .sequence_values::<String>()
            .filter_map(Result::ok)
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    assert!(
        matches.contains(&"a.lua".to_owned()) && matches.contains(&"b.lua".to_owned()),
        "both roots' matches are listed: {matches:?}"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_write_new_file_lands_in_existing_parent_directory() {
    // Branch 2 (REQ-SHADOW-037-FSROOTS): once a directory exists under the
    // project root, a NEW file inside it lands THERE — not in the primary
    // root. Without this branch a plugin could mkdir `.planning/<slug>/` and
    // still have its plan files written into the install directory.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    std::fs::create_dir_all(project_dir.join(".planning").join("probe")).expect("plan dir");
    let sandbox = sandbox_with_roots(script_dir.clone(), vec![project_dir.clone()]);
    sandbox
        .exec(r##"shadow.fs.write_file(".planning/probe/task_plan.md", "# Plan")"##)
        .expect("the nested new file writes");
    assert!(
        project_dir.join(".planning/probe/task_plan.md").exists(),
        "the file lands beside its existing parent, under the project root"
    );
    assert!(
        !script_dir.join(".planning").exists(),
        "nothing is created in the install directory"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_write_missing_parent_still_fails_without_creating_it() {
    // An absent parent still fails ENOENT on the PRIMARY-root branch — the
    // write face never creates parents implicitly (that is `mkdir`'s job).
    // This pins the legacy behaviour so a future "convenience" `create_dir_all`
    // inside `write_file` is caught here instead of silently changing where
    // every plugin's first write lands.
    //
    // Note this case cannot separate branch 2 from branch 3: with the parent
    // absent under every root, both resolve to `<primary>/no-such-parent/…`.
    // The mutation that drops branch 2's existence test is caught by
    // `test_fs_write_new_file_lands_in_existing_parent_directory` instead,
    // where the parent exists under the project root only.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    let sandbox = sandbox_with_roots(script_dir.clone(), vec![project_dir.clone()]);
    let error = sandbox
        .exec(r#"shadow.fs.write_file("no-such-parent/leaf.txt", "v")"#)
        .expect_err("an absent parent still fails, as it always did");
    let message = error.to_string();
    assert!(
        message.contains(&script_dir.display().to_string()),
        "the path resolved against the PRIMARY root: {message}"
    );
    assert!(
        !project_dir.join("no-such-parent").exists(),
        "the project root is not touched"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_mkdir_creates_multiple_levels_under_the_project_root() {
    // REQ-SHADOW-037-FSROOTS: the ANCHOR rule. When no component of the path
    // exists yet, "the nearest root" is meaningless — every root exists — so
    // creation anchors on the SESSION PROJECT ROOT (roots[1]) instead of the
    // module directory. Without this a plugin asking to create
    // `.planning/<slug>/` would create it inside its own install directory,
    // which is the very defect this face exists to fix.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    let sandbox = sandbox_with_roots(script_dir.clone(), vec![project_dir.clone()]);
    sandbox
        .exec(r#"shadow.fs.mkdir(".planning/2026-10-28-probe")"#)
        .expect("the nested directory chain is created");
    assert!(
        project_dir.join(".planning/2026-10-28-probe").is_dir(),
        "both levels land under the project root"
    );
    assert!(
        !script_dir.join(".planning").exists(),
        "the install directory is untouched"
    );
    // And a new file inside it now resolves there (branch 2 of resolve_write).
    sandbox
        .exec(r##"shadow.fs.write_file(".planning/2026-10-28-probe/task_plan.md", "# P")"##)
        .expect("the plan file writes beside its parent");
    assert!(
        project_dir
            .join(".planning/2026-10-28-probe/task_plan.md")
            .is_file(),
        "the plan file lands in the project, not the install directory"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_mkdir_is_idempotent_and_rejects_a_file_target() {
    // An existing directory is a success (plugins call this defensively);
    // an existing FILE at the path is a named error, not a silent no-op.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    std::fs::create_dir_all(project_dir.join("exists")).expect("dir");
    std::fs::write(project_dir.join("a-file"), "x").expect("file");
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir.clone()]);
    sandbox
        .exec(r#"shadow.fs.mkdir("exists")"#)
        .expect("an existing directory is idempotent success");
    let error = sandbox
        .exec(r#"shadow.fs.mkdir("a-file")"#)
        .expect_err("a file is not a directory");
    assert!(
        error.to_string().contains("not a directory"),
        "the refusal is named: {error}"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_mkdir_rejects_escape_shapes() {
    // The shape check is NOT relaxed for creation: absolute paths and parent
    // traversal are refused exactly as on the read/write faces.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    let sandbox = sandbox_with_roots(script_dir.clone(), vec![project_dir.clone()]);
    for code in [
        r#"shadow.fs.mkdir("../escape")"#,
        r#"shadow.fs.mkdir("/tmp/shadow-absolute-escape")"#,
    ] {
        let error = sandbox.exec(code).expect_err("the escape shape is refused");
        assert!(
            error.to_string().contains("escapes the sandbox root"),
            "`{code}` is refused by shape: {error}"
        );
    }
    assert!(
        !script_dir.join("..").join("escape").exists(),
        "nothing was created outside"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_mkdir_denies_protected_directories() {
    // The denylist rides CREATION too: a protected directory must not be
    // created by the sandbox, not merely be unwritable afterwards.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir.clone()]);
    for (path, tier) in [
        (".git/hooks", "git-execution-surface"),
        (".shadow/sessions", "evidence-store"),
    ] {
        let error = sandbox
            .exec(&format!(r#"shadow.fs.mkdir("{path}")"#))
            .expect_err("the protected directory is not created");
        assert!(
            error.to_string().contains(tier),
            "`{path}` is refused as {tier}: {error}"
        );
    }
    assert!(
        !project_dir.join(".git").join("hooks").exists(),
        "the git hooks directory was not created"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
#[cfg(unix)]
fn test_fs_mkdir_refuses_through_a_symlinked_ancestor_out_of_bounds() {
    // The deepest existing ancestor is canonicalized for real, so a link that
    // leaves the roots cannot carry a creation out with it.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    let outside = std::env::temp_dir().join(format!(
        "shadow-mkdir-outside-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&outside).expect("outside dir");
    std::os::unix::fs::symlink(&outside, project_dir.join("leak")).expect("link");
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir.clone()]);
    let error = sandbox
        .exec(r#"shadow.fs.mkdir("leak/deeper/still")"#)
        .expect_err("creation through an out-of-bounds link is refused");
    assert!(
        error.to_string().contains("escapes the sandbox root"),
        "the link is caught by the prefix canonicalization: {error}"
    );
    assert!(
        !outside.join("deeper").exists(),
        "nothing was created outside the roots"
    );
    let _ = std::fs::remove_dir_all(&outside);
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_mkdir_rolls_back_levels_created_before_a_refusal() {
    // The denylist rides EVERY level, not just the target, and a refusal in
    // the middle of a chain must not leave the levels already created behind.
    // `.planning/probe/.git/hooks` creates two ordinary levels and then hits
    // the protected `.git`, so the rollback path is exercised for real.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    let (project_clone, sandbox_dir) = (project_dir.clone(), script_dir);
    let sandbox = sandbox_with_roots(sandbox_dir, vec![project_clone]);
    let error = sandbox
        .exec(r#"shadow.fs.mkdir(".planning/probe/.git/hooks")"#)
        .expect_err("the protected component is refused mid-chain");
    assert!(
        error.to_string().contains("git-execution-surface"),
        "the refusal names the tier: {error}"
    );
    assert!(
        !project_dir.join(".planning").exists(),
        "the levels created before the refusal were rolled back"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_write_denies_git_execution_surface() {
    // Tier 1 of the write denylist: a file under `.git/hooks/` is executed by
    // the next git command, and `.git/config` carries `core.hooksPath` /
    // `core.pager` / `core.sshCommand` — also execution. Before this gate the
    // sandbox write face had NO denylist at all, so both were writable.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    std::fs::create_dir_all(project_dir.join(".git").join("hooks")).expect("git dirs");
    std::fs::write(project_dir.join(".git").join("config"), "[core]\n").expect("git config");
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir.clone()]);
    for (path, label) in [
        (".git/config", "git config (core.hooksPath et al.)"),
        (
            ".git/hooks/pre-commit",
            "git hook (runs on the next git command)",
        ),
    ] {
        let error = sandbox
            .exec(&format!(r#"shadow.fs.write_file("{path}", "x")"#))
            .expect_err("the git execution surface is refused");
        assert!(
            error.to_string().contains("git-execution-surface"),
            "{label} is named in the refusal: {error}"
        );
    }
    // The hook file must not have been created by the refused call.
    assert!(
        !project_dir.join(".git/hooks/pre-commit").exists(),
        "the refused write created nothing"
    );
    // A sibling that merely LOOKS like the protected name stays writable
    // (component-level matching, not substring).
    std::fs::create_dir_all(project_dir.join("my.git")).expect("lookalike dir");
    std::fs::write(project_dir.join("my.git").join("config"), "x").expect("lookalike file");
    sandbox
        .exec(r#"shadow.fs.write_file("my.git/config", "y")"#)
        .expect("`my.git` is an ordinary directory name and stays writable");
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_write_denies_credential_and_evidence_stores() {
    // Tier 2 (credentials) and tier 3 (evidence). `vault.enc` is the encrypted
    // credential store; `.shadow.local/` is the trusted layer whose
    // `shadow.toml` carries provider API keys; `.shadow/sessions/` and
    // `.shadow/audit/` ARE the record of what happened, so rewriting them
    // forges history and audit.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir.clone()]);
    for (path, tier) in [
        (".shadow/vault.enc", "credential-store"),
        (".shadow.local/shadow.toml", "credential-store"),
        (".shadow/sessions/abc.jsonl", "evidence-store"),
        (".shadow/audit/abc.jsonl", "evidence-store"),
    ] {
        let error = sandbox
            .exec(&format!(r#"shadow.fs.write_file("{path}", "x")"#))
            .expect_err("the protected store is refused");
        assert!(
            error.to_string().contains(tier),
            "`{path}` is refused as {tier}: {error}"
        );
    }
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_write_denylist_is_case_insensitive() {
    // NTFS is case-insensitive, so `.GIT` reaches the same file as `.git`.
    // Without the fold this rule would be Linux-only while looking correct.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    std::fs::create_dir_all(project_dir.join(".GIT").join("hooks")).expect("git dirs");
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir.clone()]);
    let error = sandbox
        .exec(r#"shadow.fs.write_file(".GIT/hooks/pre-commit", "x")"#)
        .expect_err("the case variant is refused");
    assert!(
        error.to_string().contains("git-execution-surface"),
        "the fold catches `.GIT`: {error}"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
#[cfg(unix)]
fn test_fs_write_denylist_cannot_be_laundered_through_a_symlink() {
    // The denylist runs on the CANONICAL probe, so an in-bounds link pointing
    // into `.git` is judged as `.git` — otherwise `ln -s .git g` would launder
    // the whole list.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    std::fs::create_dir_all(project_dir.join(".git")).expect("git dir");
    std::fs::write(project_dir.join(".git").join("config"), "[core]\n").expect("git config");
    std::os::unix::fs::symlink(project_dir.join(".git"), project_dir.join("g")).expect("link");
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir.clone()]);
    let error = sandbox
        .exec(r#"shadow.fs.write_file("g/config", "x")"#)
        .expect_err("the symlink does not launder the path");
    assert!(
        error.to_string().contains("git-execution-surface"),
        "the link resolves to `.git` and is refused: {error}"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_escape_shapes_still_rejected_multiroot() {
    // REQ-SHADOW-037-FSROOTS: the shape rejections hold against the whole
    // root sequence, not just the first root.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    let sandbox = sandbox_with_roots(script_dir, vec![project_dir]);
    for code in [
        r#"shadow.fs.read_file("../x")"#,
        r#"shadow.fs.read_file("/etc/passwd")"#,
    ] {
        let error = sandbox.exec(code).expect_err("the escape is rejected");
        assert!(error.to_string().contains("escapes"), "{code}: {error}");
    }
    drop(script_guard);
    drop(project_guard);
}

#[test]
fn test_fs_and_glob_name_unreadable_roots() {
    // 2026-10-10 review fix: with NO readable root, the read and glob faces
    // name the dead roots — the read face never misreports a removed root
    // as a missing path (the write face's discipline), and the glob face
    // never demotes a dead root to a silent empty match set.
    let (script_dir, script_guard) = temp_root();
    let (project_dir, project_guard) = temp_root();
    std::fs::write(project_dir.join("gone.txt"), "x").expect("project file writes");
    let sandbox = sandbox_with_roots(script_dir.clone(), vec![project_dir.clone()]);
    std::fs::remove_dir_all(&script_dir).expect("script dir removed");
    std::fs::remove_dir_all(&project_dir).expect("project dir removed");
    let error = sandbox
        .eval(r#"shadow.fs.read_file("gone.txt")"#)
        .expect_err("no readable root is a named error");
    assert!(
        error
            .to_string()
            .contains("none of the 2 sandbox roots is readable"),
        "{error}"
    );
    let error = sandbox
        .eval(r#"shadow.glob.expand("*.txt")"#)
        .expect_err("glob over dead roots is a named error, not an empty list");
    assert!(
        error
            .to_string()
            .contains("none of the 2 sandbox roots is readable"),
        "{error}"
    );
    drop(script_guard);
    drop(project_guard);
}

#[test]
#[cfg(unix)]
fn test_shadow_fs_symlink_escape_rejected() {
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    let root = sandbox.root().to_path_buf();
    // A secret file outside the sandbox root, and an in-root symlink to it.
    // The per-test suffix keeps this fixture disjoint from the across-roots
    // sibling above (same process, same pid, parallel threads).
    let secret = std::env::temp_dir().join(format!("shadow-secret-escape-{}", std::process::id()));
    std::fs::write(&secret, "secret-content").expect("secret writes");
    let link = root.join("leak");
    std::os::unix::fs::symlink(&secret, &link).expect("symlink creates");
    // Reading through the link must not return the outside content — and the
    // uniform not-found face keeps a script from probing whether an
    // out-of-bounds path exists at all (REQ-SHADOW-037-FSROOTS).
    let error = sandbox
        .eval(r#"shadow.fs.read_file("leak")"#)
        .expect_err("symlink read rejected");
    assert!(
        error.to_string().contains("not found under any"),
        "the linked read never resolves: {error}"
    );
    // Writing through the link must not write the outside target.
    let error = sandbox
        .eval(r#"shadow.fs.write_file("leak", "pwned")"#)
        .expect_err("symlink write rejected");
    assert!(
        error.to_string().contains("escapes"),
        "rejects the write escape: {error}"
    );
    assert_ne!(
        std::fs::read_to_string(&secret).expect("secret unchanged"),
        "pwned",
        "outside file untouched"
    );
    let _ = std::fs::remove_file(&secret);
}

#[test]
#[cfg(unix)]
fn test_shadow_fs_nested_symlink_escape_rejected() {
    // A symlink chain where the first link resolves IN-bounds but a link
    // beneath its target escapes: the walk must verify the remaining
    // components, not stop at the first in-bounds link.
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    let root = sandbox.root().to_path_buf();
    let outside = std::env::temp_dir().join(format!("shadow-outside-{}", std::process::id()));
    std::fs::create_dir_all(&outside).expect("outside dir creates");
    std::fs::write(outside.join("passwd"), "secret").expect("secret writes");
    std::fs::create_dir_all(root.join("vendor/real")).expect("vendor dir creates");
    // vendor/a -> vendor/real (in-bounds), vendor/real/leak -> outside.
    std::os::unix::fs::symlink(root.join("vendor/real"), root.join("vendor/a"))
        .expect("in-bounds link creates");
    std::os::unix::fs::symlink(&outside, root.join("vendor/real/leak"))
        .expect("escaping link creates");
    let error = sandbox
        .eval(r#"shadow.fs.read_file("vendor/a/leak/passwd")"#)
        .expect_err("nested symlink read rejected");
    assert!(
        error.to_string().contains("not found under any"),
        "the nested linked read never resolves: {error}"
    );
    let error = sandbox
        .eval(r#"shadow.fs.write_file("vendor/a/leak/pwn", "x")"#)
        .expect_err("nested symlink write rejected");
    assert!(
        error.to_string().contains("escapes"),
        "rejects the nested write escape: {error}"
    );
    assert!(
        !outside.join("pwn").exists(),
        "outside file untouched through the link chain"
    );
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
#[cfg(unix)]
fn test_shadow_glob_symlink_leak_rejected() {
    // glob.expand must not list the entries of an outside directory reached
    // through an in-root symlink (the walker follows links while listing).
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    let root = sandbox.root().to_path_buf();
    let outside = std::env::temp_dir().join(format!("shadow-glob-leak-{}", std::process::id()));
    std::fs::create_dir_all(&outside).expect("outside dir creates");
    std::fs::write(outside.join("secret.txt"), "s").expect("secret writes");
    std::os::unix::fs::symlink(&outside, root.join("link")).expect("link creates");
    let value = sandbox
        .eval(r#"shadow.glob.expand("link/*")"#)
        .expect("glob returns a value");
    assert!(
        matches!(value, mlua::Value::Table(_)),
        "glob returns a table: {value:?}"
    );
    let matches = match value {
        mlua::Value::Table(table) => table
            .sequence_values::<String>()
            .filter_map(Result::ok)
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    assert!(
        !matches.iter().any(|m| m.contains("secret")),
        "no outside entries leak through the link: {matches:?}"
    );
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
#[cfg(unix)]
fn test_shadow_process_grandchild_killed_on_timeout() {
    // A backgrounded grandchild holds the stdout pipe after sh exits; the
    // timeout must kill the whole tree so the call returns instead of
    // blocking on the pipe readers forever.
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    let start = std::time::Instant::now();
    let error = sandbox
        .exec(r#"shadow.process.run_with_timeout("sleep 30 &", 0.3)"#)
        .expect_err("grandchild-holding command times out");
    assert!(
        error.to_string().contains("timed out"),
        "timeout error surfaces: {error}"
    );
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "the call returns promptly instead of blocking on the pipe: {:?}",
        start.elapsed()
    );
}

#[test]
fn test_same_script_three_platforms() {
    // The script uses only the cross-platform abstractions (`shadow.fs` and
    // `shadow.path`); it produces the same result on linux / macOS / windows.
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    sandbox
        .exec(
            r#"
            local path = shadow.path.join("file.txt")
            shadow.fs.write_file(path, "content")
            assert(shadow.fs.read_file(path) == "content")
            return path
            "#,
        )
        .expect("the same script runs on every platform");
    let path = sandbox
        .eval(r#"shadow.path.join("dir", "file.txt")"#)
        .expect("join is callable");
    assert!(
        matches!(&path, mlua::Value::String(_)),
        "path joins through the abstraction: {path:?}"
    );
}

#[test]
fn test_no_platform_specific_dep() {
    // The public stdlib surface never hardcodes a platform command or path;
    // the only platform branches live in `process.rs` (the cmd-vs-sh
    // abstraction).
    let stdlib_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/stdlib");
    let needles = ["/bin/", "C:\\", ".exe", "cmd /C", "sh -c"];
    for entry in std::fs::read_dir(stdlib_dir).expect("stdlib dir readable") {
        let path = entry.expect("entry").path();
        let is_rs = path.extension().is_some_and(|e| e == "rs");
        let is_process = path.file_name().is_some_and(|name| name == "process.rs");
        let is_test = path.file_name().is_some_and(|name| name == "tests.rs");
        if is_rs && !is_process && !is_test {
            let content = std::fs::read_to_string(&path).expect("stdlib source readable");
            for needle in needles {
                assert!(
                    !content.contains(needle),
                    "platform-specific `{needle}` leaked into {}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn test_shadow_process_timeout_77() {
    test_shadow_process_timeout();
}

#[test]
fn test_shadow_process_timeout() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    let error = sandbox
        .exec(r#"shadow.process.run_with_timeout("sleep 5", 0.3)"#)
        .expect_err("a timed-out subprocess aborts");
    assert!(
        error.to_string().contains("timed out"),
        "clear timeout error: {error}"
    );
}

#[test]
#[cfg(unix)]
fn test_shadow_process_child_env_is_cleared_of_credentials() {
    const MARKER: &str = "SHADOW_LUA_CHILD_ENV_PROBE";
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // `shadow.process` spawns a LOWER-trust face than the host process: the
    // child must start from a cleared environment plus the operational
    // minimum (PATH + HOME), never the operator's full export list. A
    // credential-looking name planted in the parent environment must not
    // survive into the child (contract 079).
    let _guard = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: single-threaded relative to the marker variable for the
    // duration of this test (the lock serializes the sibling probe tests).
    unsafe { std::env::set_var(MARKER, "super-secret-probe-value") };
    let result = std::panic::catch_unwind(|| {
        let (sandbox, _guard) = sandbox(SandboxTier::Global);
        let value = sandbox
            .eval(r#"shadow.process.run("env")"#)
            .expect("env probe runs");
        // Extract the owned string INSIDE the closure: the mlua string
        // borrows the Lua instance, which the sandbox guard drops at scope
        // end.
        match value {
            mlua::Value::String(text) => text.to_string_lossy().clone(),
            other => panic!("string result: {other:?}"),
        }
    });
    // SAFETY: see above.
    unsafe { std::env::remove_var(MARKER) };
    let output = result.expect("probe unwinds cleanly");
    assert!(
        !output.contains(MARKER),
        "the planted credential name must not reach the child: {output}"
    );
    assert!(
        !output.contains("super-secret-probe-value"),
        "the planted credential value must not reach the child: {output}"
    );
}

#[test]
#[cfg(unix)]
fn test_shadow_process_run_failure_surfaces() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    // A non-zero exit is an error, consistent with run_with_timeout.
    let error = sandbox
        .exec(r#"shadow.process.run("false")"#)
        .expect_err("failing command errors");
    assert!(
        error.to_string().contains("exited with status"),
        "names the exit status: {error}"
    );
    // A failing command's stderr is surfaced too.
    let error = sandbox
        .exec(r#"shadow.process.run("echo boom >&2; exit 3")"#)
        .expect_err("failing command with stderr errors");
    assert!(
        error.to_string().contains("boom") && error.to_string().contains("status 3"),
        "includes stderr and status: {error}"
    );
}

#[test]
#[cfg(unix)]
fn test_shadow_process_timeout_not_false_positive() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    // Output beyond the ~64KB pipe buffer must not stall the child into a
    // false "timed out": the pipes are drained while the process runs.
    // Since the 127 R8 cap the collected stream is bounded at 64 KiB with
    // the truncation marker stamped — the run still completes (truncation
    // is not a failure), which is the property under test here.
    let value = sandbox
        .eval(r#"shadow.process.run_with_timeout("yes | head -c 200000", 5)"#)
        .expect("large output completes");
    let text = match value {
        mlua::Value::String(text) => Some(text),
        _ => None,
    }
    .expect("string result");
    let text = text.to_string_lossy();
    assert!(
        text.contains("[output truncated at 64 KiB]"),
        "the capped stream carries the truncation marker"
    );
    assert!(
        text.len() <= 64 * 1024 + 128,
        "the collected stream is bounded: {} bytes",
        text.len()
    );
}

// The target below is `cfg(unix)`, so the wrapper carries the same gate.
#[cfg(unix)]
#[test]
fn test_shadow_process_output_capped_128() {
    test_shadow_process_output_capped();
}

#[test]
#[cfg(unix)]
fn test_shadow_process_output_capped() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    // A finite 200 KB output outruns the 64 KiB per-stream cap: buffering
    // stops at the cap, the drain continues to EOF, and the run SUCCEEDS
    // with the truncation marker stamped — truncation is not a failure
    // (contract 127 R8 lua-in-family).
    let value = sandbox
        .eval(r#"shadow.process.run_with_timeout("yes | head -c 200000", 5)"#)
        .expect("capped run succeeds");
    let text = match value {
        mlua::Value::String(text) => Some(text),
        _ => None,
    }
    .expect("string result");
    let text = text.to_string_lossy();
    assert!(
        text.len() <= 64 * 1024 + 128,
        "output must be capped: {} bytes",
        text.len()
    );
    assert!(
        text.contains("[output truncated at 64 KiB]"),
        "truncation marker must be stamped"
    );
}

#[test]
#[cfg(unix)]
fn test_shadow_process_output_exact_cap_no_marker() {
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    // An output of EXACTLY 64 KiB is complete — the reader discarded no
    // bytes, so no truncation marker may be stamped (strict `>` semantics
    // matching core/hooks, contract 128 R9 F4).
    let value = sandbox
        .eval(
            r#"shadow.process.run_with_timeout("awk 'BEGIN{for(i=0;i<16384;i++)printf \"xxxx\"}'", 5)"#,
        )
        .expect("exact 64KiB output succeeds");
    let text = match value {
        mlua::Value::String(text) => Some(text),
        _ => None,
    }
    .expect("string result");
    let text = text.to_string_lossy();
    assert_eq!(text.len(), 64 * 1024, "exact 64KiB output is complete");
    assert!(
        !text.contains("[output truncated at 64 KiB]"),
        "no truncation marker on an exact-fit output"
    );
}

#[test]
fn test_shadow_compression_round_trip() {
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    // ASCII and non-ASCII content both round-trip through gzip; the compressed
    // value is a byte string, so no lossy UTF-8 corruption can occur.
    for (input, expected) in [
        ("hello world", "hello world"),
        (
            "中文内容 with \u{1F600} emoji and binary-safe bytes",
            "中文内容 with \u{1F600} emoji and binary-safe bytes",
        ),
    ] {
        let value = sandbox
            .eval(&format!(
                r#"shadow.compression.gzip_decompress(shadow.compression.gzip_compress("{}"))"#,
                input.replace('"', "\\\"")
            ))
            .expect("gzip round-trips");
        assert!(
            matches!(&value, mlua::Value::String(v) if v.to_string_lossy() == expected),
            "round trip: {value:?}"
        );
    }
}

#[test]
fn test_env_get_rejects_credential_vars() {
    // A sandbox script reading credential-shaped environment variables gets
    // nil, never the value (contract 077 env allowlist). DEEPSEEK_API_KEY is
    // the canonical leak path: provider credentials are env-injected.
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    for name in ["DEEPSEEK_API_KEY", "SHADOW_TEST_TOKEN"] {
        let value = sandbox
            .eval(&format!(r#"shadow.env.get("{name}")"#))
            .expect("env.get returns a value");
        assert!(
            matches!(value, mlua::Value::Nil),
            "{name} must not be readable: {value:?}"
        );
    }
}

#[test]
fn test_env_get_allows_whitelisted_vars() {
    // PATH is an allowlisted operational variable and stays readable.
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    let value = sandbox
        .eval(r#"shadow.env.get("PATH")"#)
        .expect("env.get returns a value");
    assert!(
        matches!(value, mlua::Value::String(_)),
        "PATH is readable: {value:?}"
    );
}

#[test]
fn test_env_get_default_deny_unknown() {
    // A variable outside the allowlist returns nil even though it exists in
    // the process environment (default-deny). SAFETY: tests run single-
    // threaded with respect to this variable; no other thread reads it.
    unsafe { std::env::set_var("SHADOW_UNLISTED_VAR", "unlisted-value") };
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    let value = sandbox
        .eval(r#"shadow.env.get("SHADOW_UNLISTED_VAR")"#)
        .expect("env.get returns a value");
    assert!(
        matches!(value, mlua::Value::Nil),
        "unlisted var is default-deny: {value:?}"
    );
}

#[test]
fn test_run_with_timeout_negative_falls_back_to_sandbox() {
    // A negative script timeout falls back to the sandbox timeout instead of
    // an unbounded deadline (contract 077 timeout floor). The command
    // outlives the sandbox timeout, so the call must come back as a timeout
    // error within the sandbox bound.
    let (root, guard) = temp_root();
    let limits = SandboxLimits {
        timeout: std::time::Duration::from_millis(500),
        ..Default::default()
    };
    let sandbox = LuaSandbox::new(SandboxTier::Global, &root, limits).expect("sandbox builds");
    let start = std::time::Instant::now();
    let error = sandbox
        .exec(r#"shadow.process.run_with_timeout("sleep 30", -1)"#)
        .expect_err("negative timeout must not be unbounded");
    assert!(
        error.to_string().contains("timed out"),
        "timeout error surfaces: {error}"
    );
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "returns within the sandbox bound: {:?}",
        start.elapsed()
    );
    drop(guard);
}

#[test]
fn test_run_with_timeout_huge_value_no_panic() {
    // 1e300 seconds is finite but overflows Duration; it must be clamped to
    // the sandbox timeout without panicking (contract 077).
    let (root, guard) = temp_root();
    let limits = SandboxLimits {
        timeout: std::time::Duration::from_millis(500),
        ..Default::default()
    };
    let sandbox = LuaSandbox::new(SandboxTier::Global, &root, limits).expect("sandbox builds");
    let start = std::time::Instant::now();
    // `true` completes immediately; the point is that the call returns at all
    // (no from_secs_f64 panic) and within the sandbox bound.
    let result = sandbox.exec(r#"shadow.process.run_with_timeout("true", 1e300)"#);
    assert!(
        result.is_ok(),
        "no panic and the fast command completes: {result:?}"
    );
    assert!(
        start.elapsed() < std::time::Duration::from_secs(5),
        "clamped to the sandbox timeout: {:?}",
        start.elapsed()
    );
    drop(guard);
}

#[test]
fn test_shadow_http_post_with_body_and_headers() {
    // The client keeps the socket open for the response, so the server
    // cannot read to EOF: locate the CRLFCRLF head terminator to know where
    // the Content-Length body starts.
    fn find_head_end(raw: &[u8]) -> Option<usize> {
        raw.windows(4).position(|w| w == b"\r\n\r\n")
    }
    // Contract 081 third revision: the Lua bridge exposes the full
    // method/header/body surface of the single source — a local echo server
    // proves the POST body and custom header actually reach the wire.
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener binds");
    let addr = listener.local_addr().expect("local addr");
    let server = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accepts");
        // The client keeps the socket open for the response, so the server
        // cannot read to EOF. Read the head first, then exactly
        // Content-Length body bytes.
        let mut request = Vec::new();
        let mut buf = [0_u8; 4096];
        let head_end = loop {
            let read = sock.read(&mut buf).expect("reads");
            request.extend_from_slice(&buf[..read]);
            if let Some(pos) = find_head_end(&request) {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&request[..head_end]).into_owned();
        let content_length = head
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        while request.len() < head_end + content_length {
            let read = sock.read(&mut buf).expect("reads");
            request.extend_from_slice(&buf[..read]);
        }
        let request = String::from_utf8_lossy(&request).into_owned();
        let has_tag = request.contains("X-Tag: probe");
        let has_body = request.contains("payload");
        let is_post = request.starts_with("POST ");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}",
            if is_post && has_tag && has_body {
                "ok"
            } else {
                "no"
            }
        );
        sock.write_all(response.as_bytes()).expect("writes");
        // The response carries Content-Length, so the client stops reading
        // before any reset can race it.
    });
    let script = format!(
        r#"return shadow.http.post("http://127.0.0.1:{}/x", "payload", {{["X-Tag"]="probe"}})"#,
        addr.port()
    );
    let value = sandbox.eval(&script).expect("post round trip succeeds");
    assert!(
        matches!(&value, mlua::Value::String(v) if v.to_string_lossy() == "ok"),
        "the server saw POST + body + header: {value:?}"
    );
    server.join().expect("server joins");
}

#[test]
fn test_shadow_http_forbidden_headers_rejected() {
    // Contract 081 third revision: Host / Content-Length / Connection are
    // derived by the single source; a script repeating them is named and
    // rejected before any bytes hit the wire.
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    for key in ["Host", "Content-Length", "Connection"] {
        let script =
            format!(r#"return shadow.http.post("http://127.0.0.1:1/x", nil, {{["{key}"]="x"}})"#);
        let error = sandbox
            .eval(&script)
            .expect_err("the framed header key is rejected");
        let message = error.to_string();
        assert!(
            message.contains(key),
            "the error names the offending key `{key}`: {message}"
        );
    }
}

#[test]
fn test_http_headers_absent_accepted() {
    // Contract 227 review fix: an ABSENT optional headers argument means "no
    // headers", not a shape error — the header-less call forms predate the
    // table-traversal revision and 081 pins the lua face as additive-only.
    // A local echo server proves the requests actually go out with no
    // headers attached.
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener binds");
    let addr = listener.local_addr().expect("local addr");
    let server = std::thread::spawn(move || {
        let mut request_lines = Vec::new();
        for _ in 0..3 {
            let (mut sock, _) = listener.accept().expect("accepts");
            // The client keeps the socket open for the response, so the head
            // terminator alone is not enough: drain the Content-Length body
            // too before responding, or the late body bytes RST the client's
            // response read.
            let mut request = Vec::new();
            let mut buf = [0_u8; 4096];
            let head_end = loop {
                let read = sock.read(&mut buf).expect("reads");
                request.extend_from_slice(&buf[..read]);
                if let Some(pos) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let head = String::from_utf8_lossy(&request[..head_end]).into_owned();
            let content_length = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            while request.len() < head_end + content_length {
                let read = sock.read(&mut buf).expect("reads");
                request.extend_from_slice(&buf[..read]);
            }
            request_lines.push(head.lines().next().expect("request line").to_owned());
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .expect("writes");
        }
        request_lines
    });
    let port = addr.port();
    for script in [
        format!(r#"return shadow.http.get("http://127.0.0.1:{port}/x")"#),
        format!(r#"return shadow.http.post("http://127.0.0.1:{port}/x", "payload")"#),
        format!(r#"return shadow.http.request("PUT", "http://127.0.0.1:{port}/x", "body")"#),
    ] {
        let value = sandbox
            .eval(&script)
            .expect("the header-less form executes (absent headers are empty, not an error)");
        assert!(
            matches!(&value, mlua::Value::String(v) if v.to_string_lossy() == "ok"),
            "the request round-trips: {value:?}"
        );
    }
    let request_lines = server.join().expect("server joins");
    assert_eq!(request_lines.len(), 3, "all three forms hit the wire");
    assert!(
        request_lines[0].starts_with("GET /x "),
        "get without headers: {request_lines:?}"
    );
    assert!(
        request_lines[1].starts_with("POST /x "),
        "post without headers: {request_lines:?}"
    );
    assert!(
        request_lines[2].starts_with("PUT /x "),
        "request without headers: {request_lines:?}"
    );
}

#[test]
fn test_http_error_url_prefixed_once() {
    // Contract 227 review fix: the single source prefixes its transport
    // errors with the URL, so the lua face must never stack a second copy —
    // the failure used to read `http://…: http://…: read failed`.
    let (sandbox, _guard) = sandbox(SandboxTier::Global);
    let error = sandbox
        .eval(r#"return shadow.http.get("http://127.0.0.1:1/x")"#)
        .expect_err("connection refused on the loopback discard port");
    let message = error.to_string();
    assert_eq!(
        message.matches("http://127.0.0.1:1/x").count(),
        1,
        "the URL prefix lands exactly once: {message}"
    );
}

// ---------------------------------------------------------------------------
// Third-party review 2026-10-05 (L-1 / LU-4): every blocking native face
// carries the sandbox deadline — the instruction hook cannot fire inside a
// native call, so the wall clock must be checked by the call itself.
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn test_fs_read_fifo_hits_native_deadline() {
    // L-1: a FIFO in the sandbox root fed by a live writer must trip the
    // NATIVE deadline (the instruction hook cannot fire during the read).
    // The error is the native-call timeout face, not a VM instruction
    // timeout, and the sandbox returns instead of hanging forever.
    let (root, _guard) = temp_root();
    let fifo = root.join("flood.pipe");
    std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo runs");
    let writer_path = fifo.clone();
    let writer = std::thread::spawn(move || {
        let Ok(mut file) = std::fs::OpenOptions::new().write(true).open(&writer_path) else {
            return;
        };
        // A SLOW writer: the deadline must fire while the byte cap is far
        // away — the point of L-1 is the wall clock, not a size proxy.
        let chunk = [b'x'; 8192];
        loop {
            if std::io::Write::write_all(&mut file, &chunk).is_err() {
                return; // the reader closed the pipe: done
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    });
    let limits = SandboxLimits {
        timeout: std::time::Duration::from_millis(400),
        ..SandboxLimits::default()
    };
    let sandbox = LuaSandbox::new(SandboxTier::Project, &root, limits).expect("sandbox builds");
    let started = std::time::Instant::now();
    let result = sandbox.eval(r#"shadow.fs.read_file("flood.pipe")"#);
    let elapsed = started.elapsed();
    let error = result.expect_err("the endless FIFO read is killed, not returned");
    let text = error.to_string();
    assert!(
        text.contains("sandbox timeout exceeded"),
        "the native deadline face fires: {text}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "the deadline (400ms) bounds the read well before any outer guard: {elapsed:?}"
    );
    drop(writer);
}

#[cfg(unix)]
#[test]
fn test_fs_read_file_over_cap_refused() {
    // LU-4: the Rust-side read allocation is capped — an over-cap regular
    // file is refused from its METADATA without any read.
    let (root, _guard) = temp_root();
    let big = root.join("big.txt");
    std::fs::write(&big, b"placeholder").expect("writes");
    // Grow the file past the cap without materializing 64MiB in the test:
    // setext-style hole is not portable, so write real bytes.
    let cap = 64 * 1024 * 1024;
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&big)
        .expect("opens");
    file.set_len(cap + 1).expect("file grows past the cap");
    drop(file);
    let sandbox = LuaSandbox::new(SandboxTier::Project, &root, SandboxLimits::default())
        .expect("sandbox builds");
    let error = sandbox
        .eval(r#"shadow.fs.read_file("big.txt")"#)
        .expect_err("the over-cap read is refused");
    let text = error.to_string();
    assert!(
        text.contains("read cap"),
        "the cap face names itself: {text}"
    );
}

#[test]
fn test_gzip_decompress_bomb_capped() {
    // LU-4: a decompression bomb's OUTPUT allocation sits outside the Lua
    // memory ceiling — the decompress face stops at the shared read cap.
    // The bomb's compressed input is built Rust-side and injected as a
    // global, exactly the shape an attacker needs: ~100 KiB of compressed
    // bytes decompressing past 64 MiB, comfortably inside the Lua memory
    // ceiling at every step except the capped output.
    let (sandbox, _guard) = sandbox(SandboxTier::Project);
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let zeros = vec![0_u8; 1024 * 1024];
    for _ in 0..70 {
        std::io::Write::write_all(&mut encoder, &zeros).expect("writes");
    }
    let bomb = encoder.finish().expect("finishes");
    assert!(
        bomb.len() < 1_000_000,
        "zeros compress tiny ({})",
        bomb.len()
    );
    // Inline the compressed bytes as a Lua number table (the Vec<u8>
    // parameter's Lua shape — the same shape `gzip_compress` hands back,
    // which is what makes the round-trip test work). A ~70 KiB payload is
    // a ~250 KiB script: no Lua memory pressure anywhere before the
    // capped Rust-side output allocation.
    let literal: String = bomb
        .iter()
        .map(std::string::ToString::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let script = format!("return shadow.compression.gzip_decompress({{{literal}}})");
    let error = sandbox
        .exec(&script)
        .expect_err("the bomb exceeds the output cap");
    assert!(
        error.to_string().contains("cap"),
        "the decompress cap names itself: {error}"
    );
}

#[test]
fn test_structural_native_faces_carry_deadline() {
    // The L-1 class invariant, pinned structurally: no stdlib source keeps
    // an unbounded blocking read face. `read_to_string` is the banned shape
    // (an atomic read cannot be deadline-checked); every blocking native
    // face must go through the Deadline helper. process/http were already
    // deadline-bounded (077); this guard covers fs/glob/compression.
    let fs_source = include_str!("fs.rs");
    assert!(
        !fs_source.contains("read_to_string"),
        "fs.rs must not use the unbounded atomic read shape"
    );
    assert!(
        fs_source.matches("Deadline::new").count() >= 3,
        "read_file/list_dir/write_file each arm their own deadline"
    );
    let text_source = include_str!("text.rs");
    assert!(
        !text_source.contains("read_to_string"),
        "text.rs must not use the unbounded atomic read shape"
    );
    // The `require` module-source face (2026-10-10 review fix: it had
    // reintroduced the banned atomic read outside this net) lives in src/
    // but shares the same class invariant — the chunked, deadline-checked
    // read shape is mandatory there too.
    let modules_source = include_str!("../src/modules.rs");
    assert!(
        !modules_source.contains("read_to_string"),
        "modules.rs must not use the unbounded atomic read shape"
    );
    assert!(
        modules_source.contains("Deadline::new"),
        "the module-source read arms its own deadline"
    );
    // The glob loop checks the deadline INSIDE the iteration.
    let glob_call = text_source.find("glob::glob(").expect("the glob call site");
    let glob_check = text_source[glob_call..]
        .find("deadline.check()")
        .expect("the loop re-checks the deadline");
    let glob_end = text_source[glob_call..]
        .find("matches.sort()")
        .expect("the loop end");
    assert!(
        glob_check < glob_end,
        "the deadline check lives inside the glob iteration"
    );
    // gzip_decompress re-checks the deadline inside its output loop.
    let decode_call = text_source
        .find("GzDecoder::new")
        .expect("the decoder call site");
    let decode_check = text_source[decode_call..]
        .find("deadline.check()")
        .expect("the decompress loop re-checks the deadline");
    let decode_end = text_source[decode_call..]
        .find("String::from_utf8(out)")
        .expect("the decompress loop end");
    assert!(
        decode_check < decode_end,
        "the deadline check lives inside the decompress loop"
    );
    // mkdir's per-level re-verification (REQ-SHADOW-037-FSROOTS). The race it
    // closes is a concurrent symlink swapped in between the in-bounds check
    // and `create_dir` — no deterministic black-box trigger exists, so the
    // shape is pinned structurally instead: the canonicalize + in-bounds
    // assertion must sit INSIDE the level loop, after the create and before
    // the next iteration. Collapsing it (or hoisting it out of the loop) is
    // exactly the mutation that leaves creation unverified.
    let mkdir_start = fs_source
        .find("fn mkdir_entry(")
        .expect("the mkdir body is present");
    let mkdir_body = &fs_source[mkdir_start..];
    let create_at = mkdir_body
        .find("std::fs::create_dir(&cursor)")
        .expect("the per-level create");
    let reverify_at = mkdir_body[create_at..]
        .find("std::fs::canonicalize(&cursor)")
        .expect("each created level is re-canonicalized");
    let rollback_at = mkdir_body[create_at..]
        .find("fn rollback_mkdir")
        .expect("the loop ends before the rollback helper");
    assert!(
        reverify_at < rollback_at,
        "the re-verification lives inside the level loop, not after it"
    );
    assert!(
        mkdir_body[create_at..reverify_at + create_at].contains("created.push("),
        "the level is recorded for rollback BEFORE it is re-verified"
    );
}

#[test]
fn test_process_script_timeout_without_sandbox_deadline() {
    // lua L-3 (2026-10-05 批3c修订): a zero sandbox timeout means "no
    // sandbox deadline" (the Deadline zero-check short-circuits), so the
    // script's own finite positive timeout applies VERBATIM — the old clamp
    // produced min(secs, 0) → ~1ns, "unbounded" inverted into an immediate
    // expiry.
    let zero = std::time::Duration::ZERO;
    assert_eq!(
        crate::stdlib::process::script_timeout(5.0, zero),
        std::time::Duration::from_secs(5),
        "zero sandbox deadline: the script timeout survives unclamped"
    );
    // A real sandbox deadline still caps the script timeout (016 语义不变).
    let deadline = std::time::Duration::from_secs(2);
    assert_eq!(
        crate::stdlib::process::script_timeout(30.0, deadline),
        deadline,
        "non-zero sandbox deadline still caps"
    );
    // Non-positive / non-finite still falls back to the sandbox value.
    assert_eq!(
        crate::stdlib::process::script_timeout(0.0, deadline),
        deadline,
        "non-positive falls back to the sandbox deadline"
    );
}

// ---- REQ-SHADOW-040-LUA: the shadow.vault module and its opaque secrets ----

/// A map-backed `vault://` resolver for hermetic tests.
#[derive(Debug)]
struct MapVaultResolver(BTreeMap<String, String>);

impl crate::sandbox::VaultResolver for MapVaultResolver {
    fn resolve(&self, reference: &shadow_vault::VaultReference) -> Result<String, String> {
        self.0
            .get(&reference.to_string())
            .cloned()
            .ok_or_else(|| format!("no entry {reference}"))
    }
}

/// Builds a Global sandbox with the injected resolver.
fn sandbox_with_vault(entries: BTreeMap<String, String>) -> (LuaSandbox, TempRootGuard) {
    let (root, guard) = temp_root();
    let resolver: Arc<dyn crate::sandbox::VaultResolver> = Arc::new(MapVaultResolver(entries));
    let sandbox = LuaSandbox::with_vault_resolver(
        SandboxTier::Global,
        &root,
        Vec::new(),
        SandboxLimits::default(),
        crate::sandbox::TerminalSink::Stdout,
        Some(&resolver),
    )
    .expect("sandbox builds");
    (sandbox, guard)
}

fn vault_entries() -> BTreeMap<String, String> {
    BTreeMap::from([("vault://user/tok".to_owned(), "tok-secret-value".to_owned())])
}

#[test]
fn test_lua_vault_get_opaque_tostring_reference_only() {
    let (sandbox, _guard) = sandbox_with_vault(vault_entries());
    let shown = sandbox
        .eval(r#"tostring(shadow.vault.get("vault://user/tok"))"#)
        .expect("tostring readable");
    assert!(
        matches!(&shown, mlua::Value::String(v) if v.to_string_lossy() == "vault://user/tok"),
        "tostring surfaces the reference only: {shown:?}"
    );
    // The print channel rides the same tostring face asserted above.
}

#[test]
fn test_lua_vault_concat_compare_rejected() {
    let (sandbox, _guard) = sandbox_with_vault(vault_entries());
    let concatenated = sandbox
        .eval(r#"tostring(shadow.vault.get("vault://user/tok") .. "-suffix")"#)
        .expect("concat evaluates");
    assert!(
        matches!(&concatenated, mlua::Value::String(v) if v.to_string_lossy() == "vault://user/tok"),
        "concatenation degrades to the reference name: {concatenated:?}"
    );
    let comparison = sandbox
        .eval(r#"shadow.vault.get("vault://user/tok") == "tok-secret-value""#)
        .expect("comparison evaluates");
    assert!(
        matches!(comparison, mlua::Value::Boolean(false)),
        "a secret never equals anything by value: {comparison:?}"
    );
    let leaked = sandbox
        .eval(r#"tostring(shadow.vault.get("vault://user/tok")):find("tok-secret-value") ~= nil"#)
        .expect("leak probe runs");
    assert!(
        matches!(leaked, mlua::Value::Boolean(false)),
        "the stringified face never contains the value: {leaked:?}"
    );
    // The RIGHT-operand concat (`"Bearer " .. secret`) cannot reach the
    // metamethod (mlua pins self to stack position one): it raises a
    // classified error — the value stays sealed on this path too.
    let rhs = sandbox.eval(r#""prefix-" .. shadow.vault.get("vault://user/tok")"#);
    let Err(rhs_error) = rhs else {
        panic!("right-operand concat must not evaluate to a value: {rhs:?}")
    };
    let rhs_text = rhs_error.to_string();
    assert!(
        !rhs_text.contains("tok-secret-value"),
        "the error never carries the value: {rhs_text}"
    );
}

#[test]
fn test_lua_vault_unknown_and_invalid_names_rejected() {
    let (sandbox, _guard) = sandbox_with_vault(vault_entries());
    let unknown = sandbox
        .eval(r#"shadow.vault.get("vault://user/missing")"#)
        .expect_err("unknown entry");
    let unknown = unknown.to_string();
    assert!(unknown.contains("vault://user/missing"), "{unknown}");
    let bare = sandbox
        .eval(r#"shadow.vault.get("vault://tok")"#)
        .expect_err("bare name");
    let bare = bare.to_string();
    assert!(bare.contains("malformed vault reference"), "{bare}");
}

#[test]
fn test_lua_vault_http_header_sink_resolves() {
    // The whitelisted sink: the http header face extracts the resolved
    // value at outbound-request construction; the mock asserts the header
    // while the script face only ever sees the reference.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accepts");
        let mut received = Vec::new();
        let mut buf = [0_u8; 4096];
        loop {
            let n = std::io::Read::read(&mut sock, &mut buf).expect("reads");
            received.extend_from_slice(&buf[..n]);
            if received.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let text = String::from_utf8_lossy(&received).into_owned();
        let body = "ok";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = std::io::Write::write_all(&mut sock, response.as_bytes());
        text
    });
    let (sandbox, _guard) = sandbox_with_vault(vault_entries());
    let script = format!(
        r#"shadow.http.get("http://127.0.0.1:{port}/", {{Authorization = shadow.vault.get("vault://user/tok")}})"#
    );
    sandbox.exec(&script).expect("http sink call succeeds");
    let captured = server.join().expect("server joins");
    assert!(
        captured.contains("Authorization: tok-secret-value"),
        "the resolved value rides the outbound header: {captured}"
    );
}

#[test]
fn test_hashing_sha256_matches_known_vector() {
    // The planning plugin's attestation and frame nonces ride this face; a
    // wrong digest silently breaks tamper detection, so pin a known vector.
    let (root, _guard) = temp_root();
    let sandbox = sandbox_with_roots(root, Vec::new());
    let digest = sandbox
        .eval(r#"shadow.hashing.sha256("abc")"#)
        .expect("eval");
    let text = digest.to_string().expect("string");
    assert_eq!(
        text, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "SHA-256 of \"abc\" is the canonical vector"
    );
}

#[test]
fn test_fs_stat_reports_mtime_and_size() {
    // The planning plugin's session ordering and mtime-aware resolution ride
    // this face; before it existed the only ordering available was the
    // filename, which is a proxy, not the real write time.
    let (root, _guard) = temp_root();
    let (project, project_guard) = temp_root();
    std::fs::write(project.join("probe.txt"), b"hello").expect("file writes");
    let sandbox = sandbox_with_roots(root, vec![project]);
    sandbox
        .exec(
            r#"
            local meta = shadow.fs.stat("probe.txt")
            assert(meta.kind == "file", "kind is file, got " .. tostring(meta.kind))
            assert(meta.size == 5, "size is 5, got " .. tostring(meta.size))
            assert(type(meta.mtime) == "number" and meta.mtime > 1e9,
                "mtime is epoch seconds, got " .. tostring(meta.mtime))
            assert(type(meta.mtime_ns) == "number", "mtime_ns is a number")
            assert(meta.mtime_ns >= 0 and meta.mtime_ns < 1e9, "mtime_ns is the sub-second part")
        "#,
        )
        .expect("stat works");
    drop(project_guard);
}

#[test]
fn test_fs_stat_reports_dir_kind() {
    let (root, _guard) = temp_root();
    let (project, project_guard) = temp_root();
    std::fs::create_dir_all(project.join("sub")).expect("dir creates");
    let sandbox = sandbox_with_roots(root, vec![project]);
    sandbox
        .exec(
            r#"
            local meta = shadow.fs.stat("sub")
            assert(meta.kind == "dir", "kind is dir, got " .. tostring(meta.kind))
        "#,
        )
        .expect("stat sees dirs");
    drop(project_guard);
}

#[test]
fn test_fs_stat_rejects_out_of_root_paths() {
    // Same boundary as the read face: an out-of-root target is a named error,
    // never an existence oracle.
    let (root, _guard) = temp_root();
    let sandbox = sandbox_with_roots(root, Vec::new());
    let error = sandbox
        .eval(r#"shadow.fs.stat("../escape.txt")"#)
        .expect_err("traversal is refused");
    assert!(
        error.to_string().contains("escapes the sandbox root"),
        "the refusal names the boundary: {error}"
    );
    let missing = sandbox
        .eval(r#"shadow.fs.stat("nope.txt")"#)
        .expect_err("missing target is an error");
    assert!(
        missing.to_string().contains("not found"),
        "a missing target is not-found, not a nil: {missing}"
    );
}
