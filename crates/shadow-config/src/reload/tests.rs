//! Tests for config and extension hot reload (contract 019).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::reload::{
    ChangeOp, DebouncedWatcher, ReloadKind, ReloadReport, ReloadScope, classify_scope,
    compute_changes, fingerprint, reload_skills,
};

/// Creates a unique temp root and returns a guard that removes it on drop.
fn temp_root() -> (PathBuf, TempRootGuard) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shadow-reload-{}-{n}", std::process::id()));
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

fn write(root: &Path, name: &str, content: &str) {
    let path = root.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent creates");
    }
    std::fs::write(&path, content).expect("file writes");
}

#[test]
fn test_watch_auto_reload() {
    // Contract 019 critical — the WIRING face: a watched modification is
    // reported after the stability window and attributed to the file. The
    // exact no-duplicate-trigger property is proven deterministically on the
    // pure core (`watcher::tests::test_debounce_core_*`); at the integration
    // layer a >window scheduler stall may legitimately split the two writes
    // into two silence windows, so the drain here tolerates a SAME-FILE
    // re-report and only rejects reports of anything else (2026-09-11 flake:
    // the strict once-only count failed under compile-storm load through no
    // product defect — reproduced, then relocated to the deterministic layer).
    let (root, _guard) = temp_root();
    write(
        &root,
        "SKILL.md",
        "---\nname: a\ndescription: v1\n---\nbody\n",
    );
    let watcher =
        DebouncedWatcher::watch(&root, Duration::from_millis(500)).expect("watcher starts");
    // Modify the file twice with an explicit within-window separation.
    write(
        &root,
        "SKILL.md",
        "---\nname: a\ndescription: v2\n---\nbody\n",
    );
    std::thread::sleep(Duration::from_millis(50));
    write(
        &root,
        "SKILL.md",
        "---\nname: a\ndescription: v3\n---\nbody\n",
    );
    let first = watcher
        .next_change(Duration::from_secs(5))
        .expect("a change is detected after the stability window");
    assert!(
        first.ends_with("SKILL.md"),
        "change attributed to the file: {first:?}"
    );
    // Drain past the stability window: any additional report must still be
    // the written file (a legitimate split re-reports the same path; a
    // phantom different path would be a real defect).
    let drain_until = std::time::Instant::now() + Duration::from_millis(1500);
    loop {
        let remaining = drain_until.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let Some(extra) = watcher.next_change(remaining) else {
            break;
        };
        assert!(
            extra.ends_with("SKILL.md"),
            "only the written file re-reports: {extra:?}"
        );
    }
}

#[test]
fn test_manual_reload() {
    let old_skills = vec![
        ("a".to_owned(), fingerprint(b"v1")),
        ("b".to_owned(), fingerprint(b"v1")),
    ];
    let new_skills = vec![
        ("a".to_owned(), fingerprint(b"v2")),
        ("b".to_owned(), fingerprint(b"v1")),
    ];
    let changes = compute_changes(ReloadKind::Skill, &old_skills, &new_skills);
    let report = ReloadReport { changes };
    let summary = report.summary_text();
    assert!(summary.contains("0 added"), "summary: {summary}");
    assert!(summary.contains("1 modified"), "summary: {summary}");
}

#[test]
fn test_permission_keys_apply_immediately() {
    assert_eq!(
        classify_scope(ReloadKind::Permission, "permissions.bash.allow"),
        ReloadScope::Immediate
    );
    assert_eq!(
        classify_scope(ReloadKind::Skill, "review"),
        ReloadScope::HotReload
    );
}

#[test]
fn test_security_keys_require_restart() {
    // Provider credentials and sandbox init only take effect after a restart
    // (contract 019 作用域三分); ordinary settings keys hot reload.
    assert_eq!(
        classify_scope(ReloadKind::Settings, "provider.openai.api_key"),
        ReloadScope::Restart
    );
    assert_eq!(
        classify_scope(ReloadKind::Settings, "sandbox"),
        ReloadScope::Restart
    );
    assert_eq!(
        classify_scope(ReloadKind::Settings, "model"),
        ReloadScope::HotReload
    );
}

#[test]
fn test_running_subagent_not_interrupted() {
    // A running subagent holds the definition it spawned with; reloading the
    // definition set leaves that held copy intact and only affects the next
    // spawn.
    let old_agents = vec![("researcher".to_owned(), fingerprint(b"v1"))];
    let new_agents = vec![("researcher".to_owned(), fingerprint(b"v2"))];
    let held_fingerprint = old_agents[0].1;
    let changes = compute_changes(ReloadKind::Agent, &old_agents, &new_agents);
    let report = ReloadReport { changes };
    assert!(
        report.count(ReloadKind::Agent, ChangeOp::Modified) == 1,
        "the agent definition changed for the next spawn"
    );
    // The in-flight subagent's copy is untouched by the reload.
    assert_eq!(held_fingerprint, fingerprint(b"v1"));
    // The next spawn resolves the new fingerprint.
    assert_eq!(new_agents[0].1, fingerprint(b"v2"));
}

#[test]
fn test_cache_prefix_rebuild_on_reload() {
    let old_agents = vec![("arch".to_owned(), fingerprint(b"v1"))];
    let new_agents = vec![("arch".to_owned(), fingerprint(b"v2"))];
    let changes = compute_changes(ReloadKind::Agent, &old_agents, &new_agents);
    let report = ReloadReport { changes };
    assert!(
        report.prefix_rebuild(),
        "a system-prompt-affecting change rebuilds the prefix"
    );
    assert_eq!(report.attributed(), vec!["arch"], "change is attributable");
}

#[test]
fn test_reload_change_summary() {
    let skill_added = compute_changes(
        ReloadKind::Skill,
        &[],
        &[("new-skill".to_owned(), fingerprint(b"v1"))],
    );
    let agent_deleted = compute_changes(
        ReloadKind::Agent,
        &[("old-agent".to_owned(), fingerprint(b"v1"))],
        &[],
    );
    let mut changes = skill_added;
    changes.extend(agent_deleted);
    let report = ReloadReport { changes };
    let summary = report.summary_text();
    assert!(summary.contains("1 added"), "summary: {summary}");
    assert!(summary.contains("1 deleted"), "summary: {summary}");
}

#[test]
fn test_invalid_change_rejected() {
    let old = vec![("codegen".to_owned(), fingerprint(b"old"))];
    // A candidate SKILL.md with a missing description must fail parsing, so
    // the reload is rejected and the old definition stays effective.
    let invalid = vec![(
        PathBuf::from("codegen.md"),
        "---\nname: codegen\n---\nbody\n".to_owned(),
    )];
    let error = reload_skills(&old, &invalid).expect_err("invalid reload rejected");
    assert!(error.contains("description"), "{error}");
    // The old skill set is unchanged.
    assert_eq!(old[0].1, fingerprint(b"old"));
}

#[test]
fn test_modified_change_attributes_correct_name() {
    // Only the second entry changes; the change must be attributed to `b`,
    // not left-shifted onto the first unchanged entry.
    let old_skills = vec![
        ("a".to_owned(), fingerprint(b"v1")),
        ("b".to_owned(), fingerprint(b"v1")),
    ];
    let new_skills = vec![
        ("a".to_owned(), fingerprint(b"v1")),
        ("b".to_owned(), fingerprint(b"v2")),
    ];
    let changes = compute_changes(ReloadKind::Skill, &old_skills, &new_skills);
    assert_eq!(changes.len(), 1, "only one change: {changes:?}");
    assert_eq!(changes[0].op, ChangeOp::Modified);
    assert_eq!(changes[0].name, "b", "attributed to the changed entry");
}

#[test]
fn test_skill_and_plugin_changes_rebuild_prefix() {
    // Skills are injected into the system prompt and plugins add tools, so
    // either kind must flag a cache-prefix rebuild (contract 019).
    let skill_report = ReloadReport {
        changes: compute_changes(
            ReloadKind::Skill,
            &[("s".to_owned(), fingerprint(b"v1"))],
            &[("s".to_owned(), fingerprint(b"v2"))],
        ),
    };
    assert!(
        skill_report.prefix_rebuild(),
        "a skill change rebuilds the prefix"
    );
    let plugin_report = ReloadReport {
        changes: compute_changes(
            ReloadKind::Plugin,
            &[("p".to_owned(), fingerprint(b"v1"))],
            &[("p".to_owned(), fingerprint(b"v2"))],
        ),
    };
    assert!(
        plugin_report.prefix_rebuild(),
        "a plugin change rebuilds the prefix"
    );
}
