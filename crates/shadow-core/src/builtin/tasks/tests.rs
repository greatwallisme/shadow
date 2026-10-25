//! Store and tool tests for the session task system (contract 174
//! revision). Every scenario selector in the contract's store / tools /
//! autoclear rules lands here; the harness-side faces (sweep-at-close,
//! carry-over wiring, fork-site guard) live with their drivers.

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{Duration as ChronoDuration, Utc};

use super::{TaskEntry, TaskStatus, TaskStore, TaskStoreFile, render_task_row};
use crate::toolkit::{Tool, ToolContext};

/// A fresh guarded cwd plus a session-wired tool context — the session id
/// is set so the tools address the session companion store.
fn task_sandbox(session_id: &str) -> (ToolContext, PathBuf, crate::agent::testutil::TempDirGuard) {
    let (dir, guard) = temp_dir();
    let ctx = ToolContext::new(dir.clone(), std::env::temp_dir());
    ctx.set_session_id(Some(session_id.to_owned()));
    let path = TaskStore::path(&dir, session_id);
    (ctx, path, guard)
}

/// The four tools straight from the built-in registry (insertion order is
/// the 006 contract's face; `TaskUpdate` answers through the same table
/// the permission and registry guards exercise).
fn registry_tool(name: &str) -> Arc<dyn Tool> {
    crate::builtin::builtin_registry()
        .get(name)
        .expect("registered")
}

fn read_store(path: &std::path::Path) -> TaskStoreFile {
    let text = std::fs::read_to_string(path).expect("store file reads");
    serde_json::from_str(&text).expect("store file parses")
}

// --- Rule: store ----------------------------------------------------------

#[tokio::test]
async fn test_task_store_session_file_shape() {
    let (ctx, path, _guard) = task_sandbox("s1");
    let out = registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "ship it", "description": "land the fix"}),
        )
        .await
        .expect("creates");
    assert!(
        out.text.contains("Task #1 created successfully: ship it"),
        "{}",
        out.text
    );
    let raw = std::fs::read_to_string(&path).expect("store written");
    let parsed: TaskStoreFile = serde_json::from_str(&raw).expect("parses");
    assert_eq!(parsed.next_id, 2, "watermark advanced");
    assert_eq!(parsed.tasks.len(), 1);
    assert_eq!(parsed.tasks[0].id, "1");
    assert_eq!(parsed.tasks[0].status, TaskStatus::Pending);
    assert_eq!(
        parsed.tasks[0].active_form, None,
        "absent field not materialized"
    );
    let siblings: Vec<_> = std::fs::read_dir(path.parent().expect("dir"))
        .expect("dir reads")
        .flatten()
        .collect();
    assert!(
        siblings
            .iter()
            .all(|e| !e.file_name().to_string_lossy().contains(".tmp")),
        "no temp residue: {siblings:?}"
    );
}

#[tokio::test]
async fn test_task_tools_require_session_identity() {
    let (dir, _guard) = temp_dir();
    let ctx = ToolContext::new(dir.clone(), std::env::temp_dir());
    let err = registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "s", "description": "d"}),
        )
        .await
        .expect_err("classified error without a session id");
    assert!(err.to_string().contains("no session identity"), "{err}");
    let sessions = dir.join(".shadow").join("sessions");
    assert!(
        !sessions.exists(),
        "no store file appears: {:?}",
        std::fs::read_dir(&sessions).ok()
    );
}

#[tokio::test]
async fn test_task_store_resume_restores() {
    let (_ctx, path, _guard) = task_sandbox("s1");
    // A store written under s1, read back as a fresh store for the same
    // session id: field-for-field recovery.
    let file = TaskStoreFile {
        next_id: 4,
        completed_since: None,
        tasks: vec![
            TaskEntry {
                id: "1".into(),
                subject: "open".into(),
                description: "d".into(),
                status: TaskStatus::Pending,
                active_form: None,
            },
            TaskEntry {
                id: "2".into(),
                subject: "doing".into(),
                description: "d".into(),
                status: TaskStatus::InProgress,
                active_form: Some("doing work".into()),
            },
            TaskEntry {
                id: "3".into(),
                subject: "done".into(),
                description: "d".into(),
                status: TaskStatus::Completed,
                active_form: None,
            },
        ],
    };
    TaskStore::store(&path, &file).expect("stores");
    let restored = TaskStore::load(&path).expect("restores");
    assert_eq!(
        restored, file,
        "field-for-field recovery on the same session id"
    );
}

// --- Rule: tools ----------------------------------------------------------

#[tokio::test]
async fn test_task_create_pending_with_id() {
    let (ctx, path, _guard) = task_sandbox("s1");
    let out = registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "ship it", "description": "land it"}),
        )
        .await
        .expect("creates");
    assert!(out.text.contains("#1"), "{}", out.text);
    let store = read_store(&path);
    assert_eq!(store.tasks[0].status, TaskStatus::Pending);
    assert_eq!(store.tasks[0].active_form, None);
}

#[tokio::test]
async fn test_task_create_subject_not_policy_gated() {
    // Contract 174 revision (2026-09-24 review fix): the task tools do NOT
    // feed their model-authored free-text targets into the shell-policy
    // string gate — the gate's `<tool> <target>` shape is for path and
    // command faces, and a deny word inside a subject segment must never
    // block a pure local store write.
    let (dir, guard) = temp_dir();
    let rules = shadow_execpolicy::rules::RuleFile {
        deny: vec!["rm".to_owned()],
        ..Default::default()
    };
    let ctx = ToolContext::new(dir.clone(), std::env::temp_dir()).with_permission(Arc::new(
        crate::toolkit::PolicyGate::new(shadow_execpolicy::PermissionModel::new(
            shadow_execpolicy::ApprovalPolicy::Ask,
            rules,
        )),
    ));
    ctx.set_session_id(Some("s1".to_owned()));
    let out = registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({
                "subject": "port the build to Nix; rm the stale Makefile",
                "description": "the deny word rides inside the subject"
            }),
        )
        .await
        .expect("a deny word inside a subject never denies the create");
    assert!(out.text.contains("#1"), "{}", out.text);
    assert!(read_store(&TaskStore::path(&dir, "s1")).tasks.len() == 1);
    drop(guard);
}

#[cfg(unix)]
#[tokio::test]
async fn test_task_store_sessions_dir_is_private() {
    // 2026-09-25 cleanup: the companion store seeds the shared sessions
    // root through rollout's creation face — the directory inherits the
    // 0700 private-permission discipline (contract 046), never default
    // permissions.
    let (ctx, path, _guard) = task_sandbox("s-perm");
    registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "perm probe", "description": "d"}),
        )
        .await
        .expect("creates");
    let mode = std::fs::metadata(path.parent().expect("dir has a parent"))
        .expect("sessions dir exists")
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o777,
        0o700,
        "the sessions root is created private: {mode:o}"
    );
}

#[tokio::test]
async fn test_task_update_fields_and_status() {
    let (ctx, _path, _guard) = task_sandbox("s1");
    registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "orig", "description": "body"}),
        )
        .await
        .expect("creates");
    let out = registry_tool("TaskUpdate")
        .run(&ctx, serde_json::json!({"task_id": "1", "active_form": "shipping it", "status": "in_progress"}))
        .await
        .expect("updates");
    assert!(out.text.contains("Updated task #1"), "{}", out.text);
    let fresh = registry_tool("TaskGet")
        .run(&ctx, serde_json::json!({"task_id": "1"}))
        .await
        .expect("gets");
    assert!(
        fresh.text.contains("subject: orig"),
        "untouched subject kept: {}",
        fresh.text
    );
    assert!(
        fresh.text.contains("description: body"),
        "untouched description kept: {}",
        fresh.text
    );
    assert!(fresh.text.contains("status: in_progress"), "{}", fresh.text);
    assert!(
        fresh.text.contains("active_form: shipping it"),
        "{}",
        fresh.text
    );
}

#[tokio::test]
async fn test_task_update_deleted_removes() {
    let (ctx, path, _guard) = task_sandbox("s1");
    for subject in ["one", "two"] {
        registry_tool("TaskCreate")
            .run(
                &ctx,
                serde_json::json!({"subject": subject, "description": "d"}),
            )
            .await
            .expect("creates");
    }
    let out = registry_tool("TaskUpdate")
        .run(
            &ctx,
            serde_json::json!({"task_id": "1", "status": "deleted"}),
        )
        .await
        .expect("deletes");
    assert!(out.text.contains("Task #1 deleted"), "{}", out.text);
    let created = registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "three", "description": "d"}),
        )
        .await
        .expect("creates");
    assert!(
        created.text.contains("#3"),
        "id never reused after delete: {}",
        created.text
    );
    let store = read_store(&path);
    let ids: Vec<_> = store.tasks.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["2", "3"], "deleted row gone, watermark holds");
}

#[tokio::test]
async fn test_task_update_unknown_id_error() {
    let (ctx, path, _guard) = task_sandbox("s1");
    registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "keep", "description": "d"}),
        )
        .await
        .expect("creates");
    let before = std::fs::read_to_string(&path).expect("reads");
    let err = registry_tool("TaskUpdate")
        .run(
            &ctx,
            serde_json::json!({"task_id": "99", "status": "completed"}),
        )
        .await
        .expect_err("unknown id classified");
    assert!(err.to_string().contains("no task with id `99`"), "{err}");
    let after = std::fs::read_to_string(&path).expect("reads");
    assert_eq!(before, after, "zero writes on unknown id");
}

#[tokio::test]
async fn test_task_list_renders_id_status_subject() {
    let (ctx, path, _guard) = task_sandbox("s1");
    let file = TaskStoreFile {
        next_id: 4,
        completed_since: None,
        tasks: vec![
            TaskEntry {
                id: "1".into(),
                subject: "a".into(),
                description: String::new(),
                status: TaskStatus::Completed,
                active_form: None,
            },
            TaskEntry {
                id: "2".into(),
                subject: "b".into(),
                description: String::new(),
                status: TaskStatus::InProgress,
                active_form: None,
            },
            TaskEntry {
                id: "3".into(),
                subject: "c".into(),
                description: String::new(),
                status: TaskStatus::Pending,
                active_form: None,
            },
        ],
    };
    TaskStore::store(&path, &file).expect("seeds");
    let out = registry_tool("TaskList")
        .run(&ctx, serde_json::json!({}))
        .await
        .expect("lists");
    let lines: Vec<&str> = out.text.lines().collect();
    assert_eq!(
        lines,
        ["#1 [completed] a", "#2 [in_progress] b", "#3 [pending] c"],
        "{}",
        out.text
    );
}

#[tokio::test]
async fn test_task_get_full_details() {
    let (ctx, path, _guard) = task_sandbox("s1");
    let file = TaskStoreFile {
        next_id: 2,
        completed_since: None,
        tasks: vec![TaskEntry {
            id: "1".into(),
            subject: "ship".into(),
            description: "the whole thing".into(),
            status: TaskStatus::Pending,
            active_form: Some("shipping".into()),
        }],
    };
    TaskStore::store(&path, &file).expect("seeds");
    let out = registry_tool("TaskGet")
        .run(&ctx, serde_json::json!({"task_id": "1"}))
        .await
        .expect("gets");
    for needle in [
        "id: 1",
        "subject: ship",
        "description: the whole thing",
        "status: pending",
        "active_form: shipping",
    ] {
        assert!(out.text.contains(needle), "{needle} missing: {}", out.text);
    }
}

#[tokio::test]
async fn test_task_update_allows_parallel_in_progress() {
    let (ctx, _path, _guard) = task_sandbox("s1");
    for subject in ["one", "two"] {
        registry_tool("TaskCreate")
            .run(
                &ctx,
                serde_json::json!({"subject": subject, "description": "d"}),
            )
            .await
            .expect("creates");
    }
    for id in ["1", "2"] {
        registry_tool("TaskUpdate")
            .run(
                &ctx,
                serde_json::json!({"task_id": id, "status": "in_progress"}),
            )
            .await
            .expect("updates");
    }
    let list = registry_tool("TaskList")
        .run(&ctx, serde_json::json!({}))
        .await
        .expect("lists");
    assert_eq!(
        list.text
            .lines()
            .filter(|l| l.contains("[in_progress]"))
            .count(),
        2,
        "{}",
        list.text
    );
}

#[test]
fn test_task_tools_main_agent_only() {
    for name in ["TaskCreate", "TaskUpdate", "TaskGet", "TaskList"] {
        let tool = registry_tool(name);
        assert!(
            tool.definition().main_agent_only,
            "{name} must stay out of the subagent face"
        );
    }
}

// --- Rule: autoclear ------------------------------------------------------

#[tokio::test]
async fn test_all_completed_sweep_after_dwell() {
    let (_ctx, path, _guard) = task_sandbox("s1");
    let now = Utc::now();
    let file = TaskStoreFile {
        next_id: 3,
        completed_since: Some(now - ChronoDuration::seconds(2)),
        tasks: vec![
            TaskEntry {
                id: "1".into(),
                subject: "a".into(),
                description: String::new(),
                status: TaskStatus::Completed,
                active_form: None,
            },
            TaskEntry {
                id: "2".into(),
                subject: "b".into(),
                description: String::new(),
                status: TaskStatus::Completed,
                active_form: None,
            },
        ],
    };
    TaskStore::store(&path, &file).expect("seeds");
    let (cleared, _) = TaskStore::sweep(&path, now).expect("sweeps");
    assert!(!cleared, "inside the dwell window the rows hold");
    assert_eq!(read_store(&path).tasks.len(), 2);
    let (cleared, swept) =
        TaskStore::sweep(&path, now + ChronoDuration::seconds(3)).expect("sweeps");
    assert!(cleared, "past the dwell window the rows clear");
    assert!(
        swept.tasks.is_empty() && swept.next_id == 3,
        "the returned state is the cleared store"
    );
    let swept = read_store(&path);
    assert!(swept.tasks.is_empty());
    assert_eq!(swept.next_id, 3, "watermark survives the clear");
}

#[tokio::test]
async fn test_task_store_carries_over_continuation_forks() {
    let (dir, _guard) = temp_dir();
    let old_store = TaskStore::path(&dir, "old");
    let file = TaskStoreFile {
        next_id: 2,
        completed_since: None,
        tasks: vec![TaskEntry {
            id: "1".into(),
            subject: "keep me".into(),
            description: "d".into(),
            status: TaskStatus::InProgress,
            active_form: None,
        }],
    };
    TaskStore::store(&old_store, &file).expect("seeds");
    let moved = TaskStore::carry_over(&dir, "old", "new").expect("carries");
    assert!(moved);
    assert_eq!(
        TaskStore::load(&TaskStore::path(&dir, "new")).expect("reads"),
        file
    );
    assert!(
        old_store.exists(),
        "the source file stays for the retention sweep"
    );
}

#[tokio::test]
async fn test_task_store_not_carried_over_clear() {
    let (dir, _guard) = temp_dir();
    let file = TaskStoreFile {
        next_id: 2,
        completed_since: None,
        tasks: vec![TaskEntry {
            id: "1".into(),
            subject: "pre-clear".into(),
            description: "d".into(),
            status: TaskStatus::Pending,
            active_form: None,
        }],
    };
    TaskStore::store(&TaskStore::path(&dir, "before-clear"), &file).expect("seeds");
    // /clear semantics: NO carry_over call — the new session id simply has
    // no store file, so the fresh list is empty.
    let fresh = TaskStore::load(&TaskStore::path(&dir, "after-clear")).expect("reads");
    assert!(fresh.tasks.is_empty(), "a cleared screen starts empty");
    assert!(
        !TaskStore::path(&dir, "after-clear").exists(),
        "and no file materializes on a pure read"
    );
}

// --- migrated 043 / 040 selectors ------------------------------------------

#[tokio::test]
async fn test_task_store_rebuilds_corrupt_file() {
    let (ctx, path, _guard) = task_sandbox("s1");
    std::fs::create_dir_all(path.parent().expect("dir")).expect("dir");
    std::fs::write(&path, "{ not json").expect("corrupts");
    let out = registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "fresh", "description": "d"}),
        )
        .await
        .expect("rebuilds");
    assert!(out.text.contains("#1"), "{}", out.text);
    let store = read_store(&path);
    assert_eq!(
        store.tasks.len(),
        1,
        "corrupt content not carried into the rebuild"
    );
    assert_eq!(store.tasks[0].subject, "fresh");
}

#[tokio::test]
async fn test_task_store_write_is_atomic() {
    let (ctx, path, _guard) = task_sandbox("s1");
    for index in 0..4 {
        registry_tool("TaskCreate")
            .run(
                &ctx,
                serde_json::json!({"subject": format!("t{index}"), "description": "d"}),
            )
            .await
            .expect("creates");
        let raw = std::fs::read_to_string(&path).expect("reads");
        let parsed: TaskStoreFile =
            serde_json::from_str(&raw).expect("every write leaves valid json");
        assert_eq!(parsed.tasks.len(), index + 1);
    }
    let siblings: Vec<_> = std::fs::read_dir(path.parent().expect("dir"))
        .expect("dir reads")
        .flatten()
        .collect();
    assert!(
        siblings
            .iter()
            .all(|e| !e.file_name().to_string_lossy().contains(".tmp")),
        "no temp residue after writes"
    );
}

#[test]
fn test_task_store_corrupt_read_never_writes() {
    let (dir, _guard) = temp_dir();
    let path = TaskStore::path(&dir, "s1");
    std::fs::create_dir_all(path.parent().expect("dir")).expect("dir");
    std::fs::write(&path, "{ not json").expect("corrupts");
    let before = std::fs::read_to_string(&path).expect("reads");
    let loaded = TaskStore::load(&path);
    assert!(
        matches!(loaded, Err(super::TaskStoreError::Corrupt(_))),
        "boundary read reports, not rewrites"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("reads"),
        before,
        "bytes untouched"
    );
}

#[test]
fn test_task_store_valid_json_roundtrip() {
    let (_ctx, path, _guard) = task_sandbox("s1");
    let file = TaskStoreFile {
        next_id: 3,
        completed_since: None,
        tasks: vec![
            TaskEntry {
                id: "1".into(),
                subject: "one".into(),
                description: "d".into(),
                status: TaskStatus::Completed,
                active_form: None,
            },
            TaskEntry {
                id: "2".into(),
                subject: "two".into(),
                description: "d".into(),
                status: TaskStatus::Pending,
                active_form: None,
            },
        ],
    };
    TaskStore::store(&path, &file).expect("stores");
    let mut round = TaskStore::load(&path).expect("loads");
    round.tasks.push(TaskEntry {
        id: "3".into(),
        subject: "three".into(),
        description: "d".into(),
        status: TaskStatus::Pending,
        active_form: None,
    });
    round.next_id = 4;
    TaskStore::store(&path, &round).expect("stores again");
    let back = TaskStore::load(&path).expect("loads");
    assert_eq!(back.tasks.len(), 3);
    assert_eq!(back.tasks[0], file.tasks[0], "original rows survive");
    assert_eq!(back.tasks[2].subject, "three");
}

// --- render source ----------------------------------------------------------

#[test]
fn test_render_task_row_shape() {
    let entry = TaskEntry {
        id: "7".into(),
        subject: "ship it".into(),
        description: String::new(),
        status: TaskStatus::InProgress,
        active_form: None,
    };
    assert_eq!(render_task_row(&entry), "#7 [in_progress] ship it");
}

/// A guarded temporary directory removed on drop (the shared shadow-core
/// test fixture pattern, contract 040).
fn temp_dir() -> (PathBuf, crate::agent::testutil::TempDirGuard) {
    let guard = crate::agent::testutil::TempDirGuard::new();
    (guard.path().to_path_buf(), guard)
}

// --- session-close + retention + archive faces (contract 174 revision) ----

#[test]
fn test_open_tasks_survive_session_close() {
    let (dir, _guard) = temp_dir();
    let file = TaskStoreFile {
        next_id: 2,
        completed_since: None,
        tasks: vec![TaskEntry {
            id: "1".into(),
            subject: "still open".into(),
            description: String::new(),
            status: TaskStatus::Pending,
            active_form: None,
        }],
    };
    let path = TaskStore::path(&dir, "s1");
    TaskStore::store(&path, &file).expect("seeds");
    // The close arm runs the same sweep the turn boundary runs.
    TaskStore::sweep(&path, Utc::now()).expect("sweeps");
    let after = TaskStore::load(&path).expect("reads");
    assert_eq!(after.tasks.len(), 1, "open work survives the close arm");
    assert!(path.exists(), "the file itself stays for resume");
}

#[test]
fn test_completed_tasks_cleared_on_session_close() {
    let (dir, _guard) = temp_dir();
    let file = TaskStoreFile {
        next_id: 2,
        completed_since: Some(Utc::now() - ChronoDuration::seconds(6)),
        tasks: vec![TaskEntry {
            id: "1".into(),
            subject: "done".into(),
            description: String::new(),
            status: TaskStatus::Completed,
            active_form: None,
        }],
    };
    let path = TaskStore::path(&dir, "s1");
    TaskStore::store(&path, &file).expect("seeds");
    TaskStore::sweep(&path, Utc::now()).expect("sweeps");
    let after = TaskStore::load(&path).expect("reads");
    assert!(
        after.tasks.is_empty(),
        "a fully-completed dwell list clears"
    );
}

#[tokio::test]
async fn test_legacy_todo_json_archived_no_migration() {
    let (dir, _guard) = temp_dir();
    let legacy = dir.join(".shadow").join("todo.json");
    std::fs::create_dir_all(legacy.parent().expect("dir")).expect("dir");
    std::fs::write(&legacy, "[\"stale entry from an old session\"]").expect("writes legacy");
    let ctx = ToolContext::new(dir.clone(), std::env::temp_dir());
    ctx.set_session_id(Some("s1".to_owned()));
    let out = registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({ "subject": "new session task", "description": "d" }),
        )
        .await
        .expect("creates");
    let _ = out.text.contains("#1");
    let legacy_after = std::fs::read_to_string(&legacy).expect("legacy untouched");
    assert_eq!(
        legacy_after, "[\"stale entry from an old session\"]",
        "the legacy file is never read, never migrated, never deleted at runtime"
    );
}

/// One day in seconds (the backdating arithmetic unit: a plain product
/// keeps the day factor legible without reaching for the unstable
/// `Duration::from_days`).
const DAY_SECS: u64 = 24 * 3_600;

#[test]
fn test_retention_sweep_scopes_todo_files() {
    let (dir, _guard) = temp_dir();
    let sessions = dir.join(".shadow").join("sessions");
    std::fs::create_dir_all(&sessions).expect("dir");
    std::fs::write(sessions.join("old.todo.json"), "{}").expect("old store");
    std::fs::write(sessions.join("old.jsonl"), "{\"seq\":1}").expect("old transcript");
    std::fs::write(sessions.join("fresh.todo.json"), "{}").expect("fresh store");
    // Every file is brand-new here, so an age floor of zero deletes ONLY the
    // companion stores (the transcript is never a candidate).
    let removed =
        TaskStore::retention_sweep(&dir, ChronoDuration::zero(), Utc::now(), None).expect("sweeps");
    assert_eq!(
        removed, 2,
        "both companion stores expired under a zero floor"
    );
    assert!(
        sessions.join("old.jsonl").exists(),
        "session transcripts untouched"
    );
    // The 30-day floor must DISCRIMINATE: a fresh companion survives it
    // while a companion whose mtime sits past the retention window goes.
    // (The previous second pass ran on an empty directory — zero
    // discriminating power: a reversed age comparison stayed green.)
    std::fs::write(sessions.join("fresh.todo.json"), "{}").expect("re-seeds fresh");
    std::fs::write(sessions.join("aged.todo.json"), "{}").expect("aged store");
    let aged_path = sessions.join("aged.todo.json");
    let expired_mtime =
        std::time::SystemTime::now() - std::time::Duration::from_secs(31 * DAY_SECS);
    let handle = std::fs::File::options()
        .write(true)
        .open(&aged_path)
        .expect("opens for backdating");
    handle
        .set_times(std::fs::FileTimes::new().set_modified(expired_mtime))
        .expect("backdates the mtime past the retention window");
    drop(handle);
    let removed =
        TaskStore::retention_sweep(&dir, super::TASK_RETENTION, Utc::now(), None).expect("sweeps");
    assert_eq!(
        removed, 1,
        "exactly the expired companion goes under the 30-day floor"
    );
    assert!(!aged_path.exists(), "the aged companion is swept");
    assert!(
        sessions.join("fresh.todo.json").exists(),
        "the fresh companion survives the 30-day floor"
    );
    assert!(
        sessions.join("old.jsonl").exists(),
        "session transcripts are never sweep candidates"
    );
}

#[test]
fn test_retention_sweep_skips_session() {
    // Contract 174 revision (2026-09-25 third-campaign fixes): the long-lived
    // serve janitor skips THIS session's own live store — a month of task
    // idleness must not age the serving session's list out from under it —
    // while every other expired companion still goes.
    let (dir, _guard) = temp_dir();
    let sessions = dir.join(".shadow").join("sessions");
    std::fs::create_dir_all(&sessions).expect("dir");
    std::fs::write(sessions.join("live.todo.json"), "{}").expect("live store");
    std::fs::write(sessions.join("old.todo.json"), "{}").expect("old store");
    let expired_mtime =
        std::time::SystemTime::now() - std::time::Duration::from_secs(31 * DAY_SECS);
    for name in ["live.todo.json", "old.todo.json"] {
        let handle = std::fs::File::options()
            .write(true)
            .open(sessions.join(name))
            .expect("opens for backdating");
        handle
            .set_times(std::fs::FileTimes::new().set_modified(expired_mtime))
            .expect("backdates the mtime past the retention window");
        drop(handle);
    }
    let removed = TaskStore::retention_sweep(&dir, super::TASK_RETENTION, Utc::now(), Some("live"))
        .expect("sweeps");
    assert_eq!(removed, 1, "only the non-exempt expired companion goes");
    assert!(
        sessions.join("live.todo.json").exists(),
        "the exempted live store survives its own expiry"
    );
    assert!(
        !sessions.join("old.todo.json").exists(),
        "the other store is swept"
    );
}

// --- 2026-09-25 conformance-review fixes (F-12/13/14/15/16/18) ------------

#[tokio::test]
async fn test_task_store_rejects_invalid_session_identity() {
    // The id becomes a path component under the sessions root: an id
    // outside the shared charset is a classified argument error with ZERO
    // writes — it can neither escape the 0700 root nor dodge the retention
    // scan (contract 046 rule on the 174 store face).
    let (dir, guard) = temp_dir();
    let ctx = ToolContext::new(dir.clone(), std::env::temp_dir());
    ctx.set_session_id(Some("../escape".to_owned()));
    let out = registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "sneaky", "description": "x"}),
        )
        .await;
    assert!(out.is_err(), "crafted id must be refused: {out:?}");
    let sessions = dir.join(".shadow").join("sessions");
    // `../escape` under the sessions root normalizes to `.shadow/` — the
    // traversal target one level ABOVE the sessions dir — so that is the
    // path the outer pin asserts; the interior is covered by the
    // zero-files check below.
    let escaped = dir.join(".shadow").join("escape.todo.json");
    assert!(!escaped.exists(), "no file outside the sessions root");
    if sessions.exists() {
        assert!(
            std::fs::read_dir(&sessions).expect("dir").count() == 0,
            "zero files inside the sessions root"
        );
    }
    drop(guard);
}

#[test]
fn test_task_store_default_starts_at_one() {
    // Hand-written Default (not derived): the derived u64 zero would start
    // id allocation at "0", breaking the from-1 monotonic rule.
    assert_eq!(TaskStoreFile::default().next_id, 1);
    assert!(TaskStoreFile::default().tasks.is_empty());
}

#[tokio::test]
async fn test_task_update_deleted_reports_ignored_fields() {
    let (ctx, path, _guard) = task_sandbox("s1");
    registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "gone", "description": "d"}),
        )
        .await
        .expect("creates");
    let out = registry_tool("TaskUpdate")
        .run(
            &ctx,
            serde_json::json!({
                "task_id": "1",
                "status": "deleted",
                "subject": "renamed-then-deleted"
            }),
        )
        .await
        .expect("deletes");
    assert!(
        out.text.contains("ignored fields: subject"),
        "the delete reply names dropped fields: {}",
        out.text
    );
    assert!(read_store(&path).tasks.is_empty());
}

#[tokio::test]
async fn test_task_update_active_form_clears_on_null() {
    let (ctx, path, _guard) = task_sandbox("s1");
    registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "task", "description": "d", "active_form": "doing it"}),
        )
        .await
        .expect("creates");
    registry_tool("TaskUpdate")
        .run(
            &ctx,
            serde_json::json!({"task_id": "1", "active_form": null}),
        )
        .await
        .expect("clears");
    let file = read_store(&path);
    assert_eq!(
        file.tasks[0].active_form, None,
        "explicit null clears the present-continuous copy"
    );
}

#[tokio::test]
async fn test_task_update_noop_skips_write() {
    let (ctx, path, _guard) = task_sandbox("s1");
    registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "same", "description": "d"}),
        )
        .await
        .expect("creates");
    let before = std::fs::read_to_string(&path).expect("store reads");
    let before_mtime = std::fs::metadata(&path)
        .expect("meta")
        .modified()
        .expect("mtime");
    let out = registry_tool("TaskUpdate")
        .run(&ctx, serde_json::json!({"task_id": "1"}))
        .await
        .expect("no-op succeeds");
    assert!(
        out.text.contains("unchanged"),
        "a field-less update says so: {}",
        out.text
    );
    let after = std::fs::read_to_string(&path).expect("store reads");
    assert_eq!(before, after, "a no-op update never rewrites the store");
    // The spec pins the mtime, not just the bytes: a same-byte rewrite
    // would still refresh the retention-sweep freshness signal.
    assert_eq!(
        std::fs::metadata(&path)
            .expect("meta")
            .modified()
            .expect("mtime"),
        before_mtime,
        "a no-op update never refreshes the retention freshness signal"
    );
}

#[tokio::test]
async fn test_task_update_same_values_is_noop() {
    // Contract 174 revision (2026-09-25 third-campaign fixes): a
    // re-submission of identical values is a no-op — same as a field-less
    // call. The mtime is the retention-sweep freshness signal, so a model
    // that habitually re-sends the same fields must not keep a dead
    // session's store forever young; clearing an ABSENT active_form is
    // equally empty of information.
    let (ctx, path, _guard) = task_sandbox("s1");
    registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "same", "description": "d"}),
        )
        .await
        .expect("creates");
    for args in [
        serde_json::json!({"task_id": "1", "subject": "same", "description": "d"}),
        serde_json::json!({"task_id": "1", "status": "pending"}),
        serde_json::json!({"task_id": "1", "active_form": null}),
    ] {
        let before = std::fs::read_to_string(&path).expect("store reads");
        let before_mtime = std::fs::metadata(&path)
            .expect("meta")
            .modified()
            .expect("mtime");
        let out = registry_tool("TaskUpdate")
            .run(&ctx, args)
            .await
            .expect("noop");
        assert!(
            out.text.contains("unchanged"),
            "a same-value update says so: {}",
            out.text
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("store reads"),
            before,
            "a same-value update never rewrites the store"
        );
        assert_eq!(
            std::fs::metadata(&path)
                .expect("meta")
                .modified()
                .expect("mtime"),
            before_mtime,
            "a same-value update never refreshes the freshness signal"
        );
    }
}

#[tokio::test]
async fn test_task_create_rides_approval_orchestration() {
    // F7's contract claim, pinned: task tools skip the PATH-STRING gate but
    // still ride the 006 permission pipeline — an Ask-policy context with
    // an empty rule file lets the call through (no approval stall, no
    // PermissionRequired), and the store lands.
    let (dir, guard) = temp_dir();
    let gate = Arc::new(crate::toolkit::PolicyGate::new(
        shadow_execpolicy::PermissionModel::new(
            shadow_execpolicy::ApprovalPolicy::Ask,
            shadow_execpolicy::rules::RuleFile::default(),
        ),
    ));
    let ctx = ToolContext::new(dir.clone(), std::env::temp_dir()).with_permission(gate);
    ctx.set_session_id(Some("s-ask".to_owned()));
    let out = registry_tool("TaskCreate")
        .run(
            &ctx,
            serde_json::json!({"subject": "orchestrated", "description": "d"}),
        )
        .await
        .expect("ask-policy context does not stall a task tool");
    assert!(out.text.contains("created successfully"));
    let path = TaskStore::path(&dir, "s-ask");
    assert_eq!(read_store(&path).tasks[0].subject, "orchestrated");
    drop(guard);
}
