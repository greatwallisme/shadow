//! The operator-invoked long runs (`#[ignore]` — the contract 233
//! measurement protocol) plus the mechanism's structural and doc-truth
//! guards, which run in the normal suite.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::drivers::{self, InProcessConfig};
use crate::{gates, mock, sampler};

/// Default soak turn count (`SHADOW_SOAK_TURNS` overrides).
pub const DEFAULT_SOAK_TURNS: u32 = 40;
/// Default post-turn idle window in seconds (`SHADOW_SOAK_IDLE_SECONDS`).
pub const DEFAULT_SOAK_IDLE_SECS: u64 = 180;
/// The soak sampling cadence.
pub const SOAK_SAMPLE_EVERY: Duration = Duration::from_millis(250);

/// Resolves the turn count from the override value (or the default).
#[must_use]
pub fn turns_from_env(raw: Option<&str>) -> u32 {
    raw.and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_SOAK_TURNS)
}

/// Resolves the idle seconds from the override value (or the default).
#[must_use]
pub fn idle_secs_from_env(raw: Option<&str>) -> u64 {
    raw.and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_SOAK_IDLE_SECS)
}

#[tokio::test]
#[ignore = "contract 233 measurement protocol: operator-invoked long run"]
async fn soak_child_face_longrun() {
    let gateway = mock::start().await.expect("mock gateway");
    let home = tempfile::tempdir().expect("temp home");
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).expect("project dir");
    let mut face = drivers::spawn_child_face(&gateway, home.path(), &project, SOAK_SAMPLE_EVERY)
        .expect("child face spawns");
    let turns = turns_from_env(std::env::var("SHADOW_SOAK_TURNS").ok().as_deref());
    for turn in 0..turns {
        face.drive_turn(
            &format!("soak turn {turn}: inspect the workspace and summarize"),
            u64::from(turn) + 1,
        )
        .await
        .expect("rpc turn completes");
    }
    let idle_secs = idle_secs_from_env(std::env::var("SHADOW_SOAK_IDLE_SECONDS").ok().as_deref());
    tokio::time::sleep(Duration::from_secs(idle_secs)).await;
    assert!(
        gateway
            .task_serves
            .load(std::sync::atomic::Ordering::SeqCst)
            > 0,
        "the heavy workload actually served task spawns"
    );
    let samples = face.take_samples();
    let pid = face.pid();
    face.shutdown().await.expect("child shutdown");
    assert!(!sampler::proc_exists(pid), "the child was reaped");
    finish_report(gates::Face::Child, &samples, "child-face");
}

#[tokio::test]
#[ignore = "contract 233 measurement protocol: operator-invoked long run"]
async fn soak_inprocess_face_longrun() {
    let turns = turns_from_env(std::env::var("SHADOW_SOAK_TURNS").ok().as_deref());
    let idle_secs = idle_secs_from_env(std::env::var("SHADOW_SOAK_IDLE_SECONDS").ok().as_deref());
    let config = InProcessConfig {
        turns,
        sample_every: SOAK_SAMPLE_EVERY,
        inter_turn_idle: Duration::from_millis(200),
        tail_idle: Duration::from_secs(idle_secs),
        width: 100,
        height: 40,
    };
    let run = drivers::drive_inprocess(&config);
    finish_report(gates::Face::InProcess, &run.samples, "in-process-face");
}

#[tokio::test]
#[ignore = "contract 233 measurement protocol: operator-invoked long run"]
async fn soak_interactive_face_longrun() {
    let gateway = mock::start().await.expect("mock gateway");
    let home = tempfile::tempdir().expect("temp home");
    let project = home.path().join("proj");
    std::fs::create_dir_all(&project).expect("project dir");
    let mut face = drivers::spawn_interactive_face(
        &gateway,
        home.path(),
        &project,
        SOAK_SAMPLE_EVERY,
        Duration::from_secs(20),
    )
    .expect("interactive face spawns");
    let turns = turns_from_env(std::env::var("SHADOW_SOAK_TURNS").ok().as_deref());
    let prompts: Vec<String> = (0..turns)
        .map(|turn| format!("soak turn {turn}: inspect the workspace and summarize"))
        .collect();
    face.feed_turns(&prompts, Duration::from_secs(3), Duration::from_secs(150))
        .expect("prompts fed at operator pacing");
    // Task-active wait: the run ends when the TUI output has been silent
    // for 90s (all queued turns drained) or a 600s cap trips.
    let deadline = std::time::Instant::now() + Duration::from_secs(590);
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if face.idle_for() >= Duration::from_secs(90) || std::time::Instant::now() > deadline {
            break;
        }
    }
    let idle_secs = idle_secs_from_env(std::env::var("SHADOW_SOAK_IDLE_SECONDS").ok().as_deref());
    tokio::time::sleep(Duration::from_secs(idle_secs)).await;
    let task_serves = gateway
        .task_serves
        .load(std::sync::atomic::Ordering::SeqCst);
    if task_serves == 0 {
        // Autopsy before the failure: what did the gateway actually see?
        let dir = samples_dir().join(format!("interactive-debug-{}", run_id()));
        std::fs::create_dir_all(&dir).expect("debug dir");
        std::fs::write(
            dir.join("diag.txt"),
            format!(
                "hits: {}\ntask_serves: {task_serves}\nidle_for: {:?}\n--- last body (first 2000) ---\n{}\n--- pty tail ---\n{}",
                gateway.hits.load(std::sync::atomic::Ordering::SeqCst),
                face.idle_for(),
                gateway
                    .last_body
                    .lock()
                    .expect("body lock")
                    .get(..2000)
                    .unwrap_or("")
                    .to_owned(),
                face.output_text()
            ),
        )
        .expect("diag dump");
    }
    assert!(
        task_serves > 0,
        "the heavy workload actually served task spawns"
    );
    let samples = face.take_samples();
    let pid = face.shadow_pid();
    face.shutdown().await.expect("interactive shutdown");
    assert!(!sampler::proc_exists(pid), "the TUI process was reaped");
    finish_report(gates::Face::Child, &samples, "interactive-face");
}

/// Writes the artifacts (samples JSONL + summary text), prints the report,
/// and fails the run when any gate breached. Artifacts land before the
/// assertion so a failing run is always autopsiable.
fn finish_report(face: gates::Face, samples: &[sampler::Sample], tag: &str) {
    let summary = gates::summarize(samples, false, gates::STEADY_WINDOW_SECS);
    let gate_reports = gates::evaluate(&summary, face);
    let report = gates::render(&summary, &gate_reports);
    let dir = samples_dir().join(format!("{tag}-{}", run_id()));
    sampler::write_samples_jsonl(&dir.join("samples.jsonl"), samples).expect("samples jsonl");
    std::fs::write(dir.join("summary.txt"), &report).expect("summary write");
    assert!(
        gates::all_pass(&gate_reports),
        "resource gates failed (artifacts: {}):\n{report}",
        dir.join("summary.txt").display()
    );
}

fn samples_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/profile")
}

fn run_id() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
        .to_string()
}

#[test]
fn test_soak_env_overrides_scale_workload() {
    assert_eq!(turns_from_env(Some("5")), 5);
    assert_eq!(idle_secs_from_env(Some("2")), 2);
    assert_eq!(turns_from_env(None), DEFAULT_SOAK_TURNS);
    assert_eq!(idle_secs_from_env(None), DEFAULT_SOAK_IDLE_SECS);
    assert_eq!(turns_from_env(Some("not-a-number")), DEFAULT_SOAK_TURNS);
    assert_eq!(idle_secs_from_env(Some("")), DEFAULT_SOAK_IDLE_SECS);
}

#[test]
fn test_soak_budget_timeout_marks_partial() {
    let samples = vec![sampler::Sample {
        ts_ms: 0,
        phase: sampler::Phase::Idle,
        fields: sampler::ProcFields {
            rss_kb: Some(40_000),
            write_bytes: Some(0),
            ..sampler::ProcFields::default()
        },
    }];
    let partial = gates::summarize(&samples, true, gates::STEADY_WINDOW_SECS);
    assert!(partial.partial, "the partial flag survives the summary");
    let report = gates::render(&partial, &gates::evaluate(&partial, gates::Face::Child));
    assert!(
        report.contains("partial=true"),
        "the report marks partial runs: {report}"
    );
}

#[test]
fn test_soak_fails_when_gate_fails() {
    // An over-budget idle tail: steady RSS 60000 KB against the 51200 KB budget.
    let breach = |ts_ms: u64| sampler::Sample {
        ts_ms,
        phase: sampler::Phase::Idle,
        fields: sampler::ProcFields {
            rss_kb: Some(60_000),
            utime: Some(0),
            stime: Some(0),
            write_bytes: Some(0),
            ..sampler::ProcFields::default()
        },
    };
    let samples = vec![breach(1_000), breach(2_000)];
    let summary = gates::summarize(&samples, false, gates::STEADY_WINDOW_SECS);
    let gate_reports = gates::evaluate(&summary, gates::Face::Child);
    assert!(
        !gates::all_pass(&gate_reports),
        "the breach fails the gate set: {gate_reports:?}"
    );
    let report = gates::render(&summary, &gate_reports);
    assert!(
        report.contains("[FAIL] steady_rss_kb"),
        "the FAIL line names the breached gate: {report}"
    );
}

#[test]
fn test_structural_soak_entry_ignored() {
    let source = include_str!("soak.rs");
    let lines: Vec<&str> = source.lines().collect();
    let ignore_count = lines
        .iter()
        .filter(|line| line.trim().starts_with("#[ignore"))
        .count();
    assert_eq!(
        ignore_count, 3,
        "exactly the three long-run entries carry #[ignore]"
    );
    for (index, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("async fn soak_") {
            let previous = lines[..index]
                .iter()
                .rev()
                .find(|candidate| !candidate.trim().is_empty());
            assert_eq!(
                previous.map(|candidate| candidate.trim()),
                Some(
                    "#[ignore = \"contract 233 measurement protocol: operator-invoked long run\"]"
                ),
                "long-run entry {line} carries #[ignore]"
            );
        }
    }
}

#[test]
fn test_structural_global_allocator_pinned() {
    let main_rs = include_str!("../../src/main.rs");
    assert!(
        main_rs.contains("#[global_allocator]"),
        "the entry point carries the global allocator"
    );
    assert!(
        main_rs.contains("mimalloc::MiMalloc"),
        "the allocator is mimalloc MiMalloc (contract 233 decision B)"
    );
}

#[test]
fn test_prd_memory_metric_line_50mb() {
    let prd = include_str!("../../../../doc/prd.md");
    let hld = include_str!("../../../../doc/hld.md");
    // The workspace contract's metric scenarios moved into the shadow-cli
    // capability during the M3 migration; the presence check rides the
    // capability copy, while the retired-value bans target the two living
    // docs (the capability legitimately cites the retired values as prose).
    // 2026-10-19: the ceiling moved 50MB -> 60MB; 50MB joins 80MB as a
    // retired value the living docs must not still assert.
    let workspace_cap = include_str!("../../../../specs/capabilities/shadow-cli.spec.md");
    for (name, document) in [
        ("doc/prd.md", prd),
        ("doc/hld.md", hld),
        ("specs/capabilities/shadow-cli.spec.md", workspace_cap),
    ] {
        assert!(document.contains("60MB"), "{name} carries the 60MB metric");
    }
    for (name, document) in [("doc/prd.md", prd), ("doc/hld.md", hld)] {
        let lowered = document.to_lowercase();
        assert!(!lowered.contains("80mb"), "{name} has no 80MB remnant");
        assert!(
            !lowered.contains("≤ 50mb") && !lowered.contains("≤50mb"),
            "{name} has no 50MB remnant"
        );
    }
    assert!(
        prd.contains("稳态会话 RSS ≤ 60MB"),
        "the REQ-SHADOW-005 acceptance pins the 60MB steady form"
    );
}
