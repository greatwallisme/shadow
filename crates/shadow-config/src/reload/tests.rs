//! Tests for config and extension hot reload (contract 019).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::reload::{
    ChangeOp, DebouncedWatcher, ReloadKind, ReloadReport, ReloadScope, classify_scope,
    compute_changes, config_changes, fingerprint, reload_agents, reload_commands, reload_skills,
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
    let watcher = DebouncedWatcher::watch(&[(root.clone(), true)], Duration::from_millis(500))
        .expect("watcher starts");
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
    // Contract 228 rewrite (the 019 anchor selector stays): the primitive
    // layer pins what the reload face reports for an agent definition
    // change — the change is REAL (attributed to the entry, not a phantom)
    // and classifies HotReload, which is exactly the property the
    // next-spawn semantics consume. The behavioral "running child keeps
    // its spawn-time spec" pin lives in shadow-core (228 scenario
    // `test_reload_running_subagent_keeps_spec`); a fingerprint constant
    // compared against itself here proved nothing.
    let old_agents = vec![("researcher".to_owned(), fingerprint(b"v1"))];
    let new_agents = vec![("researcher".to_owned(), fingerprint(b"v2"))];
    let changes = compute_changes(ReloadKind::Agent, &old_agents, &new_agents);
    assert_eq!(changes.len(), 1, "one attributed change: {changes:?}");
    assert_eq!(changes[0].op, ChangeOp::Modified);
    assert_eq!(changes[0].name, "researcher", "attributed to the entry");
    assert_eq!(
        classify_scope(ReloadKind::Agent, "researcher"),
        ReloadScope::HotReload,
        "an agent definition hot reloads — the next spawn resolves it"
    );
    assert_eq!(
        changes[0].scope,
        ReloadScope::HotReload,
        "the change carries its scope for the apply face"
    );
}

#[test]
fn test_reload_agents_diffs_and_rejects_invalid() {
    // Contract 228: the agent diff primitive fingerprints every spawn-path
    // field, and an unparsable candidate fails the whole reload (the old
    // definition set stays effective — the same rejection semantics as
    // skills).
    let dir = std::env::temp_dir();
    let valid = (
        dir.join("researcher.md"),
        "---\nname: researcher\ndescription: digs\n---\nbody v1\n".to_owned(),
    );
    let (entries, report) = reload_agents(&[], &[valid]).expect("valid candidate parses");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, "researcher");
    assert_eq!(report.count(ReloadKind::Agent, ChangeOp::Added), 1);
    assert!(report.prefix_rebuild(), "agents enter the system prompt");

    // A body edit changes the fingerprint (Modified), a description-only
    // edit too.
    let edited = (
        dir.join("researcher.md"),
        "---\nname: researcher\ndescription: digs\n---\nbody v2\n".to_owned(),
    );
    let (_, report) = reload_agents(&entries, &[edited]).expect("parses");
    assert_eq!(report.count(ReloadKind::Agent, ChangeOp::Modified), 1);

    // An invalid frontmatter (missing description) rejects the reload.
    let invalid = vec![(dir.join("broken.md"), "---\nname: broken\n---\n".to_owned())];
    let error = reload_agents(&entries, &invalid).expect_err("invalid rejected");
    assert!(error.contains("description"), "{error}");
}

#[test]
fn test_config_changes_classify_permission_vs_settings() {
    // Contract 228: dotted keys under `permissions.` classify as Permission
    // (Immediate scope); other keys classify as Settings whose scope the
    // requires-restart predicate resolves (credentials / sandbox → Restart).
    let old =
        "model = \"m1\"\n[provider.deepseek]\napi_key = \"sk-a\"\n[permissions]\nbash = \"ask\"\n";
    let new = "model = \"m2\"\n[provider.deepseek]\napi_key = \"sk-b\"\n[permissions]\nbash = \"allow\"\n";
    let changes = config_changes(old, new);
    let perm = changes
        .iter()
        .find(|c| c.name == "permissions.bash")
        .expect("permission key diffs");
    assert_eq!(perm.kind, ReloadKind::Permission);
    assert_eq!(perm.op, ChangeOp::Modified);
    assert_eq!(perm.scope, ReloadScope::Immediate);
    let model = changes
        .iter()
        .find(|c| c.name == "model")
        .expect("settings key diffs");
    assert_eq!(model.kind, ReloadKind::Settings);
    assert_eq!(model.scope, ReloadScope::HotReload);
    let key = changes
        .iter()
        .find(|c| c.name == "provider.deepseek.api_key")
        .expect("credential key diffs");
    assert_eq!(key.kind, ReloadKind::Settings);
    assert_eq!(key.scope, ReloadScope::Restart);
}

#[test]
fn test_reload_classifies_case_variant_keys_normalized() {
    // SC-2 (2026-10-05 批3c修订): the diff flatten lowercases key segments,
    // matching the loader's storage — a `[Sandbox]` case variant classifies
    // as restart, not hot-reload.
    let changes = super::config_changes("", "[Sandbox]\nmode = \"ask\"\n");
    let sandbox = changes
        .iter()
        .find(|c| c.name == "sandbox.mode")
        .expect("the case-variant key diffs under its lowered name");
    assert_eq!(sandbox.scope, ReloadScope::Restart);
}

#[test]
fn test_config_changes_added_removed_and_torn_file() {
    // Added and removed keys report; an unparseable side flattens to the
    // empty map (the caller rejects on the parse error before applying).
    let old = "[permissions]\nbash = \"ask\"\n";
    let added_text = "[permissions]\nbash = \"ask\"\nnetwork = [{ allow = \"curl\" }]\n";
    let changes = config_changes(old, added_text);
    let added = changes
        .iter()
        .find(|c| c.name == "permissions.network")
        .expect("added permission key diffs");
    assert_eq!(added.op, ChangeOp::Added);
    assert_eq!(added.kind, ReloadKind::Permission);

    let removed = config_changes(added_text, old);
    assert!(
        removed
            .iter()
            .any(|c| c.name == "permissions.network" && c.op == ChangeOp::Deleted),
        "removed key reports: {removed:?}"
    );

    // A torn NEW side reads as everything removed from it (the old keys
    // report Deleted); a torn OLD side conversely reports the new keys as
    // Added — either way the caller rejects on its own parse error before
    // applying anything.
    let torn = config_changes(old, "not toml at all [[");
    assert!(
        torn.iter()
            .any(|c| c.name == "permissions.bash" && c.op == ChangeOp::Deleted),
        "a torn new side reads as its keys removed: {torn:?}"
    );
}

#[test]
fn test_command_kind_rescan_reports_changes() {
    // REQ-SHADOW-043-CONFIG: the Command kind is a LIVE rescan scope —
    // an added and a removed command file each report through the same
    // change rows the skills and agents classes use (the reserved-primitive
    // forensics note retired with the production loader, REQ-SHADOW-043).
    let old = vec![
        ("deploy".to_owned(), fingerprint(b"deploy|old body")),
        ("gone".to_owned(), fingerprint(b"gone|body")),
    ];
    let candidates = vec![("deploy".to_owned(), "deploy|new body".to_owned())];
    let (entries, report) = reload_commands(&old, &candidates);
    assert_eq!(entries.len(), 1);
    let mut ops = report
        .changes
        .iter()
        .map(|change| (change.name.as_str(), change.op))
        .collect::<Vec<_>>();
    ops.sort_by(|a, b| a.0.cmp(b.0));
    assert_eq!(
        ops,
        vec![("deploy", ChangeOp::Modified), ("gone", ChangeOp::Deleted)],
        "the edit and the removal both report: {report:?}"
    );
    assert_eq!(report.changes[0].kind, ReloadKind::Command);
    let added = reload_commands(&[], &[("fresh".to_owned(), "fresh|body".to_owned())]).1;
    assert!(
        added
            .changes
            .iter()
            .any(|change| change.name == "fresh" && change.op == ChangeOp::Added),
        "an added file reports Added: {added:?}"
    );
}

#[test]
fn test_reload_summary_lists_commands() {
    // The summary face carries the commands detail row like every other
    // live class (the reserved-pinning assert rewritten as live behavior).
    let (_, report) = reload_commands(&[], &[("deploy".to_owned(), "deploy|body".to_owned())]);
    assert!(
        report.summary_text().contains("commands 1+0-0"),
        "{}",
        report.summary_text()
    );
    assert!(
        !report.prefix_rebuild(),
        "commands never enter the system prompt (the dispatcher face swaps in place)"
    );
}

#[test]
fn test_command_changes_classify_scope() {
    // Command changes hot-reload (the dispatcher swap is in-process) — the
    // scope the caller's swap face consumes.
    let (_, report) = reload_commands(
        &[("old".to_owned(), 1)],
        &[("new".to_owned(), "body".to_owned())],
    );
    assert_eq!(report.changes.len(), 2, "{report:?}");
    for change in &report.changes {
        assert_eq!(
            change.scope,
            ReloadScope::HotReload,
            "command changes hot-reload: {change:?}"
        );
    }
}

#[test]
fn test_summary_text_carries_per_class_detail_and_restart_keys() {
    // Contract 228: the headline counts stay stable; the per-class detail
    // names every class carrying changes; restart keys list the
    // requires-restart entries for the apply face to report.
    let old = "[provider.deepseek]\napi_key = \"a\"\n[permissions]\nbash = \"ask\"\n";
    let new = "[provider.deepseek]\napi_key = \"b\"\n[permissions]\nbash = \"allow\"\n";
    let mut changes = config_changes(old, new);
    changes.extend(compute_changes(
        ReloadKind::Hook,
        &[],
        &[("pre_tool_use".to_owned(), fingerprint(b"v1"))],
    ));
    let report = ReloadReport { changes };
    let summary = report.summary_text();
    assert!(
        summary.starts_with("reload: 1 added, 2 modified, 0 deleted"),
        "{summary}"
    );
    assert!(summary.contains("permissions 0+1-0"), "{summary}");
    assert!(summary.contains("settings 0+1-0"), "{summary}");
    assert!(summary.contains("hooks 1+0-0"), "{summary}");
    let restarts = report.restart_keys();
    assert_eq!(restarts, vec!["provider.deepseek.api_key".to_owned()]);
    // Zero-change report keeps the bare headline (no empty detail tail).
    let bare = ReloadReport::default().summary_text();
    assert_eq!(bare, "reload: 0 added, 0 modified, 0 deleted");
    assert!(bare.find('(').is_none(), "no empty detail tail: {bare}");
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
fn test_fingerprint_skill_covers_gate_fields() {
    // NEW-1 (2026-10-04 third-party review): the skill fingerprint must
    // cover every field the skill gate consumes — `allowed-tools`,
    // `user-invocable`, `disable-model-invocation` — not just the prose
    // fields. A frontmatter-only gate edit has to show up as a skill
    // diff, or the in-session gate silently keeps the stale whitelist
    // while the file on disk says otherwise.
    let base = "---\nname: gated\ndescription: gate probe\n---\nbody\n";
    let path = PathBuf::from("gated/SKILL.md");
    let parsed = |content: &str| shadow_skills::parse_skill(&path, content).expect("parses");
    let base_fp = super::fingerprint_skill(&parsed(base));
    // allowed-tools edit changes the fingerprint.
    let at = super::fingerprint_skill(&parsed(
        "---\nname: gated\ndescription: gate probe\nallowed-tools: [read]\n---\nbody\n",
    ));
    assert_ne!(
        base_fp, at,
        "allowed-tools edit must change the fingerprint"
    );
    // user-invocable: false changes the fingerprint.
    let ui = super::fingerprint_skill(&parsed(
        "---\nname: gated\ndescription: gate probe\nuser-invocable: false\n---\nbody\n",
    ));
    assert_ne!(
        base_fp, ui,
        "user-invocable edit must change the fingerprint"
    );
    // disable-model-invocation changes the fingerprint.
    let dmi = super::fingerprint_skill(&parsed(
        "---\nname: gated\ndescription: gate probe\ndisable-model-invocation: true\n---\nbody\n",
    ));
    assert_ne!(
        base_fp, dmi,
        "disable-model-invocation must change the fingerprint"
    );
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
    // 2026-10-06 批4a CF-1: ReloadKind::Plugin retired (zero producers —
    // no plugin reload face exists; the arm was test-only reachable).
}
