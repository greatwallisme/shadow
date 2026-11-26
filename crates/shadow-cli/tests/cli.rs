//! Contract 009 CLI mode verification tests.
//!
//! These spawn the real `shadow` binary and drive its three modes: one-shot
//! `run`, programmatic `rpc` and session `resume`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use shadow_protocol::{
    CURRENT_SESSION_VERSION, Event, EventKind, SessionFormat, SessionHeader, SessionVersion,
};
use shadow_sdk::conformance::evaluate_response;
use shadow_sdk::{ExpectedOutcome, RpcClient, default_suite};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader as AsyncBufReader};
use tokio::process::Command as AsyncCommand;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_shadow")
}

fn temp_root() -> (PathBuf, TempGuard) {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shadow-cli-tests-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir creates");
    (dir.clone(), TempGuard { path: dir })
}

struct TempGuard {
    path: PathBuf,
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A one-turn transcript fixture: one turn with a single text chunk.
fn write_fixture(dir: &Path) -> PathBuf {
    let path = dir.join("transcript.json");
    std::fs::write(&path, r#"[[{"type":"text","text":"hello from fixture"}]]"#)
        .expect("fixture writes");
    path
}

fn temp_root_with_config(config: &str) -> (PathBuf, TempGuard) {
    // The global layer is the ONLY path here that needs no project trust and
    // no provider key: `$HOME/.shadow/shadow.toml` (HOME redirected to the
    // temp root isolates the machine's real config).
    let (dir, guard) = temp_root();
    let shadow_dir = dir.join(".shadow");
    std::fs::create_dir_all(&shadow_dir).expect("shadow dir");
    std::fs::write(shadow_dir.join("shadow.toml"), config).expect("writes global layer");
    (dir, guard)
}

#[test]
fn test_session_end_hook_config_accepted() {
    // Contract 229: `session_end` gained its producer (the host exit
    // funnel), so the 184 F5 producer-less rejection no longer fires for
    // it — the launch proceeds past hook validation (it fails later, at
    // the provider credential gate, with an error that is NOT the hook
    // rejection; the rejection set itself is empty).
    let (dir, _guard) = temp_root_with_config("[hooks.session_end]\ncommand = \"echo x\"\n");
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json"])
        .output()
        .expect("shadow run spawns");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    let combined = format!("{stdout}{stderr}");
    assert!(
        !combined.contains("would never fire") && !combined.contains("hooks.session_end"),
        "the producer-less rejection stays retired: {combined}"
    );
}

/// Polls for a spawned hook's marker file (contract 229): the hook process
/// races the parent's exit, so the test polls instead of assuming order.
fn poll_marker(marker: &Path, want_lines: usize) -> String {
    for _ in 0..200 {
        if let Ok(recorded) = std::fs::read_to_string(marker)
            && recorded.lines().count() >= want_lines
        {
            return recorded;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!(
        "marker {} never reached {want_lines} lines: {:?}",
        marker.display(),
        std::fs::read_to_string(marker)
    );
}

#[test]
fn test_run_exit_harvest_persists_rewake_events() {
    // REQ-SHADOW-041: a headless run persists EVERY completed asyncrewake
    // hook as a `hook_rewake` event at the exit harvest — blocking or not —
    // and wakes nothing (run has no next-turn semantics). The sync `stop`
    // hook parks the flow for 2s at turn end (the awaited stop anchor), so
    // the instant `user_prompt_submit` asyncrewake hook — spawned at
    // submit — is deterministically complete by harvest time. (Measured
    // anchors: session_start does NOT gate the run-mode flow — 89ms total
    // with a sleep-2 sync hook; stop does — 2090ms.) The
    // `decision=blocked` announcement exercises the blocking arm end to
    // end.
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".shadow")).expect("shadow dir");
    std::fs::write(
        dir.join(".shadow/shadow.toml"),
        "[hooks.user_prompt_submit]\ncommand = \"echo '{\\\"decision\\\":\\\"blocked\\\",\\\"reason\\\":\\\"harvest\\\"}'\"\nmode = \"asyncrewake\"\ntimeout_ms = 30000\n\n[hooks.stop]\ncommand = \"sleep 2\"\ntimeout_ms = 30000\n",
    )
    .expect("writes global layer");
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert!(
        output.status.success(),
        "the fixture run succeeds: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let report: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("the json report parses");
    let session_id = report
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .expect("the report carries the session id");
    let session_path = dir
        .join(".shadow/sessions")
        .join(format!("{session_id}.jsonl"));
    let mut recorded = String::new();
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&session_path)
            && text.contains("\"hook_rewake\"")
        {
            recorded = text;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        recorded.contains("\"hook_rewake\""),
        "the completion persists as a hook_rewake event: {}",
        std::fs::read_to_string(&session_path).unwrap_or_default()
    );
    let rewake_line = recorded
        .lines()
        .find(|line| line.contains("\"hook_rewake\""))
        .expect("the rewake line");
    assert!(
        rewake_line.contains("\"blocking\":true"),
        "the blocked announcement wakes: {rewake_line}"
    );
    assert!(
        rewake_line.contains("\"outcome\":\"ok\""),
        "exit 0 keeps the v1 outcome shape: {rewake_line}"
    );
}

#[test]
fn test_session_end_fires_on_headless_run_exit() {
    // Contract 229: the host-produced session_end hook fires once when the
    // headless run's session closes cleanly — even on the fixture face
    // (no provider), which still owns a session id.
    let (dir, _guard) = temp_root();
    let marker = dir.join("session-end-marker");
    std::fs::create_dir_all(dir.join(".shadow")).expect("shadow dir");
    std::fs::write(
        dir.join(".shadow/shadow.toml"),
        format!(
            "[hooks.session_end]\ncommand = \"echo fired >> {}\"\n",
            marker.display()
        ),
    )
    .expect("writes global layer");
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert!(
        output.status.success(),
        "the fixture run succeeds: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let recorded = poll_marker(&marker, 1);
    assert_eq!(
        recorded.lines().count(),
        1,
        "one fire for the one clean exit: {recorded}"
    );
}

#[test]
fn test_session_end_not_fired_in_rpc_mode() {
    // Contract 229: rpc keeps zero session JSONL (065) — the
    // host-produced session_end has no face here: EOF closes the process
    // and no hook ever runs.
    let (dir, _guard) = temp_root();
    let marker = dir.join("rpc-session-end-marker");
    std::fs::create_dir_all(dir.join(".shadow")).expect("shadow dir");
    std::fs::write(
        dir.join(".shadow/shadow.toml"),
        format!(
            "[hooks.session_end]\ncommand = \"echo fired >> {}\"\n",
            marker.display()
        ),
    )
    .expect("writes global layer");
    let mut child = sandboxed_shadow(&dir, &["rpc"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("shadow rpc spawns");
    drop(child.stdin.take());
    let _unused = child.wait().expect("rpc exits on EOF");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        !marker.exists(),
        "rpc never fires the host-produced session_end"
    );
}

#[test]
fn test_config_change_hook_without_producer_warns() {
    // Contract 228 (2026-10-02 review fix): the config_change acceptance is
    // global (the rejection retired), but the producer lives only in the
    // interactive / rpc faces — the run face surfaces a startup warning
    // instead of loading a hook that would never fire (the 184 F2
    // observability, restored without reverting the acceptance).
    let (dir, _guard) = temp_root_with_config("[hooks.config_change]\ncommand = \"echo x\"\n");
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("`config_change` hook will not fire")
            && stderr.contains("`/reload` in interactive or rpc sessions"),
        "the producer-less face warns on stderr: {stderr}"
    );
}

#[test]
fn test_broken_toml_surfaces_parse_error() {
    // Contract 184 F5 revision: a broken local-layer TOML is a HARD error —
    // the launch reports the config failure instead of masking it with the
    // provider's "no API key configured".
    let (dir, _guard) = temp_root_with_config("not valid toml =====");
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json"])
        .output()
        .expect("shadow run spawns");
    assert_eq!(output.status.code(), Some(2), "classified exit");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("config error") || combined.to_lowercase().contains("toml"),
        "the parse error names the config problem: {combined}"
    );
    assert!(
        !combined.contains("no API key"),
        "the provider mask must not appear: {combined}"
    );
}

#[test]
fn test_run_json_structured_output() {
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = Command::new(binary())
        .args(["run", "读取 README", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert!(output.status.success(), "exit code 0");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout is JSON");
    assert_eq!(report["ok"], true);
    assert_eq!(report["text"], "hello from fixture");
}

#[test]
fn test_interactive_degrade_goes_to_stderr_without_ansi() {
    // 2026-10-06 批4a review A4 (spec 011 TU-2): with the OutputRouter unit
    // tests retired, the degrade face's invariant — interactive-degraded
    // text on stderr, stdout stays EMPTY, zero ANSI escapes — is pinned at
    // the production entry: a terminal-less run with TERM=dumb must refuse
    // on stderr and never print an escape sequence to stdout.
    let (dir, _guard) = temp_root();
    let output = Command::new(binary())
        .current_dir(&dir)
        .env("TERM", "dumb")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("shadow spawns");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stdout.trim().is_empty(),
        "degraded stdout stays empty: {stdout:?}"
    );
    assert!(
        stderr.contains("interactive mode requires a terminal"),
        "the degrade notice lands on stderr: {stderr:?}"
    );
    assert!(
        !stdout.contains('\u{1b}') && !stderr.contains('\u{1b}'),
        "TERM=dumb degrade must not emit ANSI escapes"
    );
}

#[test]
fn test_run_debug_stderr_output_191() {
    test_run_debug_stderr_output();
}

#[test]
fn test_run_debug_stderr_output() {
    // REQ-SHADOW-DEBUG: `run --debug` prints ONE pointer line on stderr and
    // writes the rows to `<project>/.shadow/debug/events.jsonl`. The old face
    // dumped each row on stderr, which put an 80 KB request body in the
    // operator channel; stdout stays data-only.
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["run", "读取 README", "--fixture"])
        .arg(&fixture)
        .arg("--debug")
        .output()
        .expect("shadow run spawns");
    assert!(output.status.success(), "exit code 0");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("debug: level=trace"),
        "the pointer line names the level: {stderr}"
    );
    assert!(
        !stderr.contains("request model="),
        "the row bodies stay in the file: {stderr}"
    );
    assert!(
        !stdout.contains("debug: level="),
        "stdout stays data-only: {stdout}"
    );
    let events = dir.join(".shadow").join("debug").join("events.jsonl");
    assert!(events.is_file(), "the event log is written");
    let body = std::fs::read_to_string(&events).expect("events reads");
    assert!(
        body.lines()
            .any(|line| line.contains("\"channel\":\"provider\"")),
        "the provider request row lands in the file: {body}"
    );
}

#[test]
fn test_cli_runs_beyond_legacy_iteration_cap() {
    // A fixture with MORE tool rounds than the deleted legacy cap of 10 runs
    // to completion: the CLI reports `ok:true` with the final text and every
    // round executed — there is no per-turn iteration ceiling (shadow-143).
    let (dir, _guard) = temp_root();
    let rounds = 14;
    let mut turns: Vec<String> = (0..rounds)
        .map(|i| {
            format!(
                r#"[{{"type":"tool_call","call_id":"c{i}","tool_name":"read","arguments":{{"path":"missing.txt"}}}}]"#
            )
        })
        .collect();
    turns.push(r#"[{"type":"text","text":"done after 14 tool rounds"}]"#.to_owned());
    let fixture = dir.join("beyond-cap.json");
    std::fs::write(&fixture, format!("[{}]", turns.join(","))).expect("fixture writes");
    let output = Command::new(binary())
        .args(["run", "go", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert!(output.status.success(), "no ceiling may abort the run");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout is JSON");
    assert_eq!(report["ok"], true, "the turn completes: {report}");
    assert!(
        report["text"]
            .as_str()
            .is_some_and(|t| t.contains("done after 14 tool rounds")),
        "the final text surfaces: {report}"
    );
}

#[test]
fn test_empty_stream_cli_json_fails() {
    // An empty provider stream (no text, no tool calls) must surface as
    // `ok:false` with a non-zero exit, not a silent success (contract 052).
    let (dir, _guard) = temp_root();
    let fixture = dir.join("empty.json");
    std::fs::write(&fixture, "[[]]").expect("fixture writes");
    let output = Command::new(binary())
        .args(["run", "go", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert!(!output.status.success(), "empty stream exits non-zero");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout is JSON");
    assert_eq!(
        report["ok"], false,
        "empty stream reports failure: {report}"
    );
    assert!(
        report["error"]
            .as_str()
            .is_some_and(|e| e.contains("empty")),
        "error names the empty response: {report}"
    );
}

#[test]
fn test_production_task_tool_invokes_subagent() {
    // The production `task` tool must NOT report SubagentUnavailable: the CLI
    // wires a default subagent runtime into the tool context (contract 101).
    // The fixture drives: turn 1 = the parent model calls `task`; turn 2 = the
    // subagent's internal reply; turn 3 = the parent's final text.
    let (dir, _guard) = temp_root();
    let fixture = dir.join("task.json");
    std::fs::write(
        &fixture,
        r#"[
            [{"type":"tool_call","call_id":"t0","tool_name":"task","arguments":{"description":"summarize","prompt":"summarize"}}],
            [{"type":"text","text":"subagent did the work"}],
            [{"type":"text","text":"parent final answer"}]
        ]"#,
    )
    .expect("fixture writes");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["run", "delegate work", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    // The task tool ran the subagent rather than failing with
    // SubagentUnavailable — neither stdout nor stderr carries that error.
    assert!(
        !stdout.contains("SubagentUnavailable") && !stderr.contains("SubagentUnavailable"),
        "production task tool must not be SubagentUnavailable: stdout={stdout} stderr={stderr}"
    );
    // Contract 211: the same delegation also lands a self-contained child
    // run log under the session's own directory — the real chain's on-disk
    // face, binary and store included.
    let sessions = dir.join(".shadow").join("sessions");
    let session_files: Vec<_> = std::fs::read_dir(&sessions)
        .expect("sessions dir reads")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        .collect();
    assert_eq!(session_files.len(), 1, "exactly one session ran");
    let session_id = session_files[0]
        .path()
        .file_stem()
        .expect("session file stem")
        .to_string_lossy()
        .into_owned();
    let subagents = sessions.join(&session_id).join("subagents");
    let child_logs: Vec<_> = std::fs::read_dir(&subagents)
        .expect("subagents dir reads")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(child_logs.len(), 1, "one delegation writes one child log");
    let log = std::fs::read_to_string(child_logs[0].path()).expect("child log reads");
    assert!(
        log.contains("subagent did the work"),
        "the child's transcript body is on disk: {log}"
    );
    assert!(
        log.contains("subagent_start") && log.contains("subagent_stop"),
        "the child log is self-contained: {log}"
    );
}

#[test]
fn test_run_json_resume_failure_emits_report() {
    // `--resume` of an unknown session emits a structured ok:false report on
    // stdout, never a zero-byte stdout (contract 052).
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = Command::new(binary())
        .current_dir(&dir)
        .args([
            "run",
            "hi",
            "--json",
            "--resume",
            "no-such-session",
            "--fixture",
        ])
        .arg(&fixture)
        .output()
        .expect("spawns");
    assert!(!output.status.success(), "resume failure exits non-zero");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.trim().is_empty(), "stdout is not zero-byte");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout is JSON");
    assert_eq!(
        report["ok"], false,
        "resume failure emits ok:false: {report}"
    );
}

#[test]
fn test_run_json_all_pre_turn_failures_emit_report() {
    // Every pre-turn failure path of `shadow run --json` emits a
    // `{"ok":false,...}` report on stdout and exits non-zero — provider
    // build, rules load, sandbox init and empty input (contract 052). This
    // body spawns exactly these FOUR; the resume-class failures have their
    // own dedicated scenarios (the `--resume` lexing refusals and the
    // empty-`--continue` face) — the earlier five-class list claimed a
    // resume spawn this body never made (6f5c037 review F-2).
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);

    // Provider build failure: a missing fixture path.
    let output = Command::new(binary())
        .current_dir(&dir)
        .args([
            "run",
            "hi",
            "--json",
            "--fixture",
            "/nonexistent/fixture.json",
        ])
        .output()
        .expect("spawns");
    assert!(!output.status.success(), "provider failure exits non-zero");
    let report: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("stdout is JSON");
    assert_eq!(
        report["ok"], false,
        "provider failure emits ok:false: {report}"
    );

    // Rules load failure: a corrupt shadow.rules in the cwd.
    std::fs::write(dir.join("shadow.rules"), "not [valid toml\n").expect("writes bad rules");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("spawns");
    assert!(!output.status.success(), "rules failure exits non-zero");
    let report: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("stdout is JSON");
    assert_eq!(
        report["ok"], false,
        "rules failure emits ok:false: {report}"
    );
    std::fs::remove_file(dir.join("shadow.rules")).expect("removes bad rules");

    // Sandbox init failure: an invalid sandbox mode. `sandbox.enabled` /
    // `sandbox.mode` are security-sensitive isolation switches stripped
    // from the project layer, so the invalid mode rides the operator's
    // global layer (HOME redirected into the temp root isolates the real
    // machine config).
    let home = dir.join(".home-sandbox");
    let shadow_dir = home.join(".shadow");
    std::fs::create_dir_all(&shadow_dir).expect("home shadow dir");
    std::fs::write(
        shadow_dir.join("shadow.toml"),
        "[sandbox]\nenabled = true\nmode = \"bogus\"\n",
    )
    .expect("writes global sandbox config");
    let output = Command::new(binary())
        .current_dir(&dir)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .args(["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("spawns");
    assert!(!output.status.success(), "sandbox failure exits non-zero");
    let report: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("stdout is JSON");
    assert_eq!(
        report["ok"], false,
        "sandbox failure emits ok:false: {report}"
    );
    std::fs::remove_dir_all(&home).expect("removes sandbox home");

    // Empty input: an empty prompt is rejected pre-turn.
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["run", "", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("spawns");
    assert!(!output.status.success(), "empty input exits non-zero");
    let report: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
            .expect("stdout is JSON");
    assert_eq!(report["ok"], false, "empty input emits ok:false: {report}");
}

#[test]
fn test_run_json_success_stdout_only_json() {
    // A successful `--json` run emits exactly one JSON document on stdout,
    // with no log/status lines mixed in (contract 052).
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["run", "go", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("spawns");
    assert!(output.status.success(), "success exits zero");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.matches('\n').count(),
        1,
        "exactly one JSON line on stdout: {stdout}"
    );
    let report: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("a single JSON document");
    assert_eq!(report["ok"], true);
}

/// A config-isolated doctor invocation: HOME pointed at an empty sandbox so
/// the real global config cannot interfere, cwd set to `dir`. A test that
/// needs its own global config writes it at `dir/.home` and passes
/// `home_dir` explicitly.
fn doctor_in(dir: &Path) -> std::process::Command {
    doctor_in_with_home(dir, &dir.join(".home-empty"))
}

/// [`doctor_in`] with an explicit HOME sandbox directory (created here).
/// Both HOME and USERPROFILE are pointed at the same sandbox: windows
/// resolves the global layer from USERPROFILE only, unix from HOME only —
/// setting one would leave the other platform reading the operator's real
/// global config (review 2026-09-01 on commit 082b5d2).
fn doctor_in_with_home(dir: &Path, home_dir: &Path) -> std::process::Command {
    let mut cmd = Command::new(binary());
    cmd.current_dir(dir)
        .arg("doctor")
        .env("HOME", home_dir)
        .env("USERPROFILE", home_dir);
    std::fs::create_dir_all(home_dir).expect("home dir creates");
    cmd
}

#[test]
fn test_doctor_reads_project_layer() {
    // `doctor` loads the project layer, so its reported config matches what
    // `run` would execute (contract 048).
    let (dir, _guard) = temp_root();
    std::fs::write(
        dir.join("shadow.toml"),
        "[provider]\ndefault = \"openai\"\n",
    )
    .expect("writes project config");
    let output = doctor_in(&dir).output().expect("shadow doctor spawns");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("default provider: openai"),
        "doctor reflects the project layer: {stdout}"
    );
}

#[test]
fn test_doctor_detects_env_credential() {
    // A credential supplied via the conventional `*_API_KEY` env var is
    // reported present, not missing (contract 048).
    let (dir, _guard) = temp_root();
    std::fs::write(
        dir.join("shadow.toml"),
        "[provider]\ndefault = \"deepseek\"\n",
    )
    .expect("writes project config");
    let output = doctor_in(&dir)
        .env("DEEPSEEK_API_KEY", "sk-env-test")
        .output()
        .expect("shadow doctor spawns");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("credentials: ok (deepseek configured)"),
        "env credential detected: {stdout}"
    );
}

#[test]
fn test_doctor_reports_proxy_source() {
    // Contract 234: `doctor` reports the resolved proxy with its source and
    // a REDACTED endpoint — a credential must never reach the report.
    let (dir, _guard) = temp_root();
    std::fs::write(
        dir.join("shadow.toml"),
        "[provider]\ndefault = \"deepseek\"\n",
    )
    .expect("writes project config");
    let (home, _home_guard) = temp_root();
    std::fs::create_dir_all(home.join(".shadow")).expect("global dir creates");
    std::fs::write(
        home.join(".shadow").join("shadow.toml"),
        "[proxy]\nurl = \"http://user:secret@proxy.corp:8080\"\n",
    )
    .expect("writes global config");
    let output = doctor_in_with_home(&dir, &home)
        .output()
        .expect("shadow doctor spawns");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("proxy:") && stdout.contains("source: config"),
        "doctor reports the proxy source: {stdout}"
    );
    assert!(
        stdout.contains("<redacted>"),
        "the proxy credentials are redacted: {stdout}"
    );
    assert!(
        !stdout.contains("secret"),
        "the proxy password never appears: {stdout}"
    );
}

#[test]
fn test_doctor_reports_upstream_api() {
    // The environment fact a bug report can use: which upstream API each
    // provider adapter targets. Operator report 2026-11-06: doctor stopped
    // printing the frozen-surface version ledger and the guard inventory
    // (contract ids, adapter source paths) — internal bookkeeping a reader
    // cannot act on.
    let (dir, _guard) = temp_root();
    std::fs::write(
        dir.join("shadow.toml"),
        "[provider]\ndefault = \"deepseek\"\n",
    )
    .expect("writes project config");
    let output = doctor_in(&dir).output().expect("shadow doctor spawns");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    for provider in ["deepseek", "openai", "anthropic"] {
        assert!(
            stdout.contains(&format!("upstream api: {provider} — ")),
            "the upstream API is reported for {provider}: {stdout}"
        );
    }
    assert!(
        !stdout.contains("surfaces:")
            && !stdout.contains("contract:")
            && !stdout.contains("upstream baseline:"),
        "the runtime face carries no internal ledger: {stdout}"
    );
}

#[test]
fn test_doctor_output_carries_no_internal_bookkeeping() {
    // Operator report 2026-11-06 (bug2.md): doctor is a runtime face read
    // line by line. Contract ids, requirement ids, batch names and review
    // tags belong in source comments; a reader cannot act on them. The
    // upstream-API line stays — it is an environment fact a bug report can
    // use — but no internal ledger vocabulary may ride along.
    let (dir, _guard) = temp_root();
    std::fs::write(
        dir.join("shadow.toml"),
        "[provider]\ndefault = \"deepseek\"\n",
    )
    .expect("writes project config");
    let output = doctor_in(&dir).output().expect("shadow doctor spawns");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let markers = [
        "contract",
        "REQ-SHADOW",
        "第三方评审",
        "评审",
        "批次",
        "合约",
        "契约",
        "§",
        "PRD",
        "HLD",
    ];
    for marker in markers {
        assert!(
            !stdout.contains(marker),
            "doctor prints internal bookkeeping ({marker}): {stdout}"
        );
    }
}

#[test]
fn test_doctor_detects_auth_file_credential() {
    // A credential supplied via an auth file is reported present (contract
    // 048). `auth_file` is a security key, so it must come from a trusted
    // layer — here the global config under the isolated HOME sandbox.
    let (dir, _guard) = temp_root();
    std::fs::write(dir.join("auth.toml"), "api_key = \"sk-file-test\"\n").expect("writes auth");
    let home = dir.join(".home");
    std::fs::create_dir_all(home.join(".shadow")).expect("home dir creates");
    std::fs::write(
        home.join(".shadow/shadow.toml"),
        format!(
            "[provider.deepseek]\nauth_file = \"{}\"\n",
            dir.join("auth.toml").display()
        ),
    )
    .expect("writes global config");
    std::fs::write(
        dir.join("shadow.toml"),
        "[provider]\ndefault = \"deepseek\"\n",
    )
    .expect("writes project config");
    let output = doctor_in_with_home(&dir, &home)
        .output()
        .expect("shadow doctor spawns");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("credentials: ok (deepseek configured)"),
        "auth-file credential detected: {stdout}"
    );
}

#[test]
fn test_rpc_resume_flag_not_silently_dropped() {
    // `--resume` is not supported in rpc mode: it must error, not be silently
    // ignored (contract 048). Both placements refuse: the subcommand
    // placement is a native clap usage error (rpc does not declare it),
    // and the top-level placement reaches the dispatch refusal face.
    let (dir, _guard) = temp_root();
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["rpc", "--resume", "some-session"])
        .stdin(Stdio::null())
        .output()
        .expect("shadow rpc spawns");
    assert!(!output.status.success(), "unsupported flag errors");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("--resume"),
        "names the dropped flag: {stderr}"
    );
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["--resume", "some-session", "rpc"])
        .stdin(Stdio::null())
        .output()
        .expect("shadow rpc spawns");
    assert!(!output.status.success(), "unsupported flag errors");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("--resume") && stderr.contains("not supported in rpc mode"),
        "the dispatch refusal names the flag and the mode: {stderr}"
    );
}

#[test]
fn test_run_cross_placement_resume_continue_conflict_refused() {
    // 2026-10-09 review F1: a cross-placement --resume/--continue
    // disagreement must refuse like the same-placement one — the old fold
    // silently DISCARDED the top-level id (`shadow --resume=x run
    // --continue` opened the most-recent session with zero output), the
    // exact silent-drop defect class this face exists to refuse. Both
    // mirror shapes report the same usage error; the agreeing shape
    // (identical id on both placements) still folds.
    let (dir, _guard) = temp_root();
    for args in [
        vec!["--resume=x", "run", "--continue", "hi"],
        vec!["--continue", "run", "--resume=y", "hi"],
    ] {
        let output = sandboxed_shadow(&dir, &args)
            .stdin(Stdio::null())
            .output()
            .expect("shadow run spawns");
        assert_eq!(output.status.code(), Some(2), "usage refusal: {args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("conflict across placements"),
            "names the cross-placement conflict: {stderr}"
        );
    }
    // The agreeing shape folds to the one selection without an error.
    let output = sandboxed_shadow(&dir, &["--resume=z", "run", "--resume=z", "hi"])
        .stdin(Stdio::null())
        .output()
        .expect("shadow run spawns");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("conflict"),
        "identical ids on both placements fold: {stderr}"
    );
}

#[test]
fn test_serve_no_approve_not_silently_dropped() {
    // `--no-approve` is not silently ignored in serve mode: it errors
    // (contract 048). The subcommand placement is refused natively (serve
    // does not declare it); the top-level placement reaches the dispatch
    // refusal face.
    let (dir, _guard) = temp_root();
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["serve", "--no-approve"])
        .stdin(Stdio::null())
        .output()
        .expect("shadow serve spawns");
    assert!(!output.status.success(), "unsupported flag errors");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("--no-approve"),
        "names the dropped flag: {stderr}"
    );
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["--no-approve", "serve"])
        .stdin(Stdio::null())
        .output()
        .expect("shadow serve spawns");
    assert!(!output.status.success(), "unsupported flag errors");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("--no-approve") && stderr.contains("not supported in serve mode"),
        "the dispatch refusal names the flag and the mode: {stderr}"
    );
}

#[test]
fn test_serve_fires_session_end_on_server_exit() {
    // Contract 229 review fix: the server-future exit arm fires the same
    // session_end funnel — a bind failure (the occupied port) exits through
    // it, and the pre-fix shape left the session without the fire.
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".shadow.local")).expect("local layer");
    let marker = dir.join("session-end-marker");
    std::fs::write(
        dir.join(".shadow.local/shadow.toml"),
        format!(
            "[hooks.session_end]\ncommand = \"echo fired >> {}\"\n",
            marker.display()
        ),
    )
    .expect("writes local layer");
    // Occupy the port: the serve future fails its bind and exits through
    // the server-future arm.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("occupies a port");
    let port = listener.local_addr().expect("addr").port();
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["serve", "--addr", &format!("127.0.0.1:{port}")])
        .env("SHADOW_TRUST_PROJECT", "1")
        .env("DEEPSEEK_API_KEY", "dummy-key-for-bind-test")
        .stdin(Stdio::null())
        .output()
        .expect("shadow serve spawns");
    drop(listener);
    assert!(
        !output.status.success(),
        "a bind failure exits non-zero: {:?}",
        output.status.code()
    );
    let recorded = std::fs::read_to_string(&marker).unwrap_or_default();
    assert!(
        recorded.contains("fired"),
        "the session_end fire rides the server-exit arm: {recorded:?}"
    );
}

// Unix-only: graceful shutdown is delivered with `libc::kill(SIGTERM)`, the
// documented signal for the serve entry on unix. Windows has no `kill` and no
// SIGTERM, and `serve` shutdown there is not signal-driven.
#[cfg(unix)]
#[test]
fn test_serve_reports_failed_session_end_hook() {
    // Contract 229 review fix: the funnel surfaces execution-level failures
    // — the pre-fix `Ok(Ok(_)) => {}` arm swallowed them, so a failing
    // session_end hook was invisible on the serve funnel alone.
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".shadow.local")).expect("local layer");
    std::fs::write(
        dir.join(".shadow.local/shadow.toml"),
        "[hooks.session_end]\ncommand = \"exit 2\"\n",
    )
    .expect("writes local layer");
    // A FREE port: the server binds and runs until the SIGTERM shutdown.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("reserves a port");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let child = Command::new(binary())
        .current_dir(&dir)
        .args(["serve", "--addr", &format!("127.0.0.1:{port}")])
        .env("SHADOW_TRUST_PROJECT", "1")
        .env("DEEPSEEK_API_KEY", "dummy-key-for-hook-test")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("shadow serve spawns");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the server binds");
        std::thread::sleep(Duration::from_millis(100));
    }
    // The graceful shutdown: SIGTERM reaches the signal arm, which fires
    // session_end and reports the failing run.
    // SAFETY: the child handle owns a live pid; SIGTERM is the documented
    // graceful-shutdown signal for the serve entry.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let output = child.wait_with_output().expect("serve exits");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("session_end hook"),
        "the failing run surfaces as a warning line: {stderr}"
    );
}

#[test]
fn test_plain_stdout_clean() {
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = Command::new(binary())
        .args(["run", "hi", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert!(output.status.success(), "exit code 0");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    // stdout carries the assistant text, not a JSON wrapper.
    assert!(stdout.contains("hello from fixture"));
    assert!(
        !stdout.trim_start().starts_with('{'),
        "no JSON wrapper on plain stdout"
    );
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(stderr.contains("turn completed"), "progress goes to stderr");
}

#[test]
fn test_unknown_cli_flag_rejected() {
    let output = Command::new(binary())
        .arg("--definitely-not-a-real-flag")
        .output()
        .expect("shadow spawns");
    assert!(!output.status.success(), "invalid flag exits non-zero");
}

#[test]
fn test_minimal_flag_rejected_on_non_session_modes() {
    // 205 review F9, tightened by the 2026-10-09 placement revision: the
    // profile switch is a session-face input — the non-session subcommands
    // do not even declare it (the help face stays honest), so clap refuses
    // the subcommand placement natively; the top-level placement still
    // reaches the dispatch refusal face, which names the mode.
    let output = Command::new(binary())
        .args(["doctor", "--minimal"])
        .output()
        .expect("shadow spawns");
    assert_eq!(
        output.status.code(),
        Some(2),
        "the refusal is the classified usage exit"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--minimal"),
        "the refusal names the flag: {stderr:?}"
    );
    let output = Command::new(binary())
        .args(["--minimal", "doctor"])
        .output()
        .expect("shadow spawns");
    assert_eq!(output.status.code(), Some(2), "top-level placement refused");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--minimal") && stderr.contains("not supported in doctor mode"),
        "the dispatch refusal names the flag and the mode: {stderr:?}"
    );
}

#[test]
fn test_rpc_over_stdio() {
    let mut child = Command::new(binary())
        .arg("rpc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("shadow rpc spawns");
    let mut stdin = child.stdin.take().expect("child stdin");
    let mut stdout = child.stdout.take().expect("child stdout");
    stdin
        .write_all(br#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#.as_slice())
        .expect("writes request");
    stdin.write_all(b"\n").expect("writes newline");
    // Close stdin so the server reaches EOF and exits after replying.
    drop(stdin);
    let mut response = String::new();
    stdout
        .read_to_string(&mut response)
        .expect("reads response");
    let _ = child.wait();
    let line = response.lines().next().expect("a response line");
    let value: serde_json::Value = serde_json::from_str(line).expect("response is JSON");
    assert_eq!(value["id"], 7);
    assert_eq!(value["result"]["ok"], true);
}

#[test]
fn test_cli_resume_session() {
    let (dir, _guard) = temp_root();
    // Persist a session with one event under <dir>/.shadow.
    let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
    let session_id = store
        .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
        .expect("session creates");
    store
        .append(
            &session_id,
            &Event {
                seq: 1,
                ts: chrono::Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::TextDelta {
                    index: 0,
                    text: "restored".to_owned(),
                },
                origin: None,
            },
        )
        .expect("event appends");

    let output = Command::new(binary())
        .arg("--resume")
        .arg(&session_id)
        .current_dir(&dir)
        .output()
        .expect("shadow resume spawns");
    assert!(output.status.success(), "resume exits 0 in non-TTY");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("\"type\":\"text_delta\""),
        "restored history is emitted to stdout"
    );
}

/// Seeds one session carrying a `user` title into `<dir>/.shadow`.
fn seed_titled_session(dir: &Path, title: &str) -> String {
    let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
    let session_id = store
        .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
        .expect("session creates");
    store
        .append(
            &session_id,
            &Event {
                seq: 1,
                ts: chrono::Utc::now(),
                turn_id: "turn-1".to_owned(),
                kind: EventKind::SessionTitleSet {
                    title: title.to_owned(),
                    source: "user".to_owned(),
                },
                origin: None,
            },
        )
        .expect("title appends");
    session_id
}

/// The env operation both spawner types share, so the ambient sweep is
/// written once for the std and tokio `Command` twins (review 6f5c037 F-1).
trait SandboxEnv {
    fn remove_sandbox_env(&mut self, key: &str);
}

impl SandboxEnv for Command {
    fn remove_sandbox_env(&mut self, key: &str) {
        self.env_remove(key);
    }
}

impl SandboxEnv for AsyncCommand {
    fn remove_sandbox_env(&mut self, key: &str) {
        self.env_remove(key);
    }
}

/// Removes every ambient `SHADOW_*` variable from the child's environment:
/// a stale trust flag, a developer's `SHADOW_MINIMAL`, an exported serve
/// token or policy file must never reach a sandboxed test — the F-12
/// machine-dependence class has more doors than the trust flag alone
/// (review 6f5c037 F-1: `SHADOW_SERVE_TOKEN` aborts serve before its
/// config precheck, `SHADOW_POLICY_FILE` injects a managed layer, generic
/// `SHADOW_*` keys ride the env merge layer).
fn strip_ambient_shadow_env(command: &mut impl SandboxEnv) {
    for (key, _) in std::env::vars() {
        if key.starts_with("SHADOW_") {
            command.remove_sandbox_env(&key);
        }
    }
}

/// Spawns `shadow` inside the CLI-test sandbox: every ambient `SHADOW_*`
/// variable is REMOVED (the sweep above), HOME and USERPROFILE are BOTH
/// pinned to `dir` — windows resolves the global layer from USERPROFILE
/// only, unix from HOME only, the suite-wide sandbox rule (the earlier
/// `SHADOW_CONFIG_DIR` pin was an inert variable no production code reads;
/// the home pair is the actual isolation) — with the caller's args
/// pre-set. One env set for every run-face test, never a per-test hand
/// copy: a misnamed variable silently no-ops and makes the suite
/// machine-dependent (77ec1b2 review F-12).
fn sandboxed_shadow(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(binary());
    strip_ambient_shadow_env(&mut command);
    command
        .env("HOME", dir)
        .env("USERPROFILE", dir)
        .current_dir(dir)
        .args(args);
    command
}

#[test]
fn test_run_json_features_misconfig_reports() {
    // shadow-cli review CLI-1: a `[features]` misconfiguration is a
    // classified startup failure through the single reporter — `--json`
    // emits `{"ok":false,...}` and exits 2, never the gated_context
    // factory panic (exit 101 with a zero-byte stdout).
    let (dir, _guard) = temp_root_with_config("[features]\ncheckpointing = 3\n");
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert_eq!(output.status.code(), Some(2), "classified exit 2");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("\"ok\":false"),
        "the json report is emitted: {stdout}"
    );
}

#[test]
fn test_run_config_error_single_prefix() {
    // shadow-cli review CLI-7: the error string is bare at the source — the
    // non-json face gets exactly one `shadow: ` prefix (from the single
    // reporter), and the json face's error field carries none (the same
    // face the precheck path presents after its strip).
    let (dir, _guard) =
        temp_root_with_config("[web.search.tavily]\napi_key_env = \"SHADOW_CLI_TEST_UNSET_KEY\"\n");
    let fixture = write_fixture(&dir);
    let spawn = |args: &[&str]| {
        sandboxed_shadow(&dir, args)
            .arg(&fixture)
            .output()
            .expect("shadow run spawns")
    };
    let plain = spawn(&["run", "hi", "--fixture"]);
    assert_eq!(plain.status.code(), Some(2), "classified exit");
    let stderr = String::from_utf8(plain.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("shadow: web search config error"),
        "the classified error is present: {stderr}"
    );
    assert!(
        !stderr.contains("shadow: shadow:"),
        "exactly one prefix, never doubled: {stderr}"
    );
    let json = spawn(&["run", "hi", "--json", "--fixture"]);
    assert_eq!(json.status.code(), Some(2), "classified exit");
    let stdout = String::from_utf8(json.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("\"ok\":false"),
        "the json report is emitted: {stdout}"
    );
    assert!(
        !stdout.contains("shadow: "),
        "the json error field carries no prefix: {stdout}"
    );
}

#[test]
fn test_run_json_continue_empty_store_reports() {
    // shadow-cli review CLI-3: a selection-class failure with no resumable
    // session reports through the single reporter — `--json` stdout carries
    // the report (the zero-byte stdout form is retired), exit 2.
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--continue", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert_eq!(output.status.code(), Some(2), "classified exit 2");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(stdout.contains("\"ok\":false"), "report emitted: {stdout}");
}

#[test]
fn test_run_json_bare_resume_reports() {
    // shadow-cli review CLI-3: the bare `--resume` refusal in run mode is a
    // selection-class failure through the single reporter — `--json` stdout
    // carries `{"ok":false,...}` (the bare stderr-only exit is retired).
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--resume", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert_eq!(output.status.code(), Some(2), "classified exit 2");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(stdout.contains("\"ok\":false"), "report emitted: {stdout}");
}

#[test]
fn test_run_resume_title_unique_resumes() {
    // shadow-cli review CLI-2 / contract 192: the startup `--resume <title>`
    // rides the same lexer as `/resume` — a unique user title resumes that
    // session (previously the raw string went straight to store.resume and
    // always failed).
    let (dir, _guard) = temp_root();
    let session_id = seed_titled_session(&dir, "my pretty title");
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(
        &dir,
        &[
            "run",
            "hi",
            "--json",
            "--resume",
            "my pretty title",
            "--fixture",
        ],
    )
    .arg(&fixture)
    .output()
    .expect("shadow run spawns");
    assert!(output.status.success(), "the titled resume succeeds");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout is JSON");
    assert_eq!(
        report["session_id"], session_id,
        "the title resolved to its session: {report}"
    );
}

#[test]
fn test_run_resume_title_ambiguous_lists_candidates() {
    // shadow-cli review CLI-2: a title shared by two sessions is a
    // classified selection failure in the UI-less run face — the report
    // lists every candidate id (it never silently picks one).
    let (dir, _guard) = temp_root();
    let first = seed_titled_session(&dir, "shared title");
    let second = seed_titled_session(&dir, "shared title");
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--resume", "shared title"])
        .output()
        .expect("shadow run spawns");
    assert_eq!(output.status.code(), Some(2), "classified exit 2");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("\"ok\":false") && stdout.contains("matches multiple sessions"),
        "the ambiguity is reported: {stdout}"
    );
    assert!(
        stdout.contains(&first) && stdout.contains(&second),
        "both candidate ids are listed: {stdout}"
    );
}

#[test]
fn test_run_resume_title_unknown_reports() {
    // shadow-cli review CLI-2: an unknown title is the classified
    // selection failure — `--json` carries the report instead of the old
    // "resume failed: session id ... is not valid" store face.
    let (dir, _guard) = temp_root();
    seed_titled_session(&dir, "some other title");
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--resume", "no such title"])
        .output()
        .expect("shadow run spawns");
    assert_eq!(output.status.code(), Some(2), "classified exit 2");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    // The single no-match wording the lexer owns (77ec1b2 review F-5): the
    // same sentence the interactive face and the TUI notice show.
    assert!(
        stdout.contains("\"ok\":false") && stdout.contains("no session matches"),
        "the no-hit selection failure is reported: {stdout}"
    );
}

#[test]
fn test_run_resume_unreadable_session_reports_store_refusal() {
    // 77ec1b2 review F-3: `--resume <uuid>` naming a PRESENT session the
    // store cannot serve reports the store's own classified refusal
    // (the corruption vocabulary rides the report) — never the false
    // "no session matches", which hid the remedy for a file that IS in
    // the project.
    let (dir, _guard) = temp_root();
    let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
    let session_id = store
        .create("deepseek-v4-flash", shadow_protocol::StartupProfile::Full)
        .expect("session creates");
    let path = store.sessions_dir().join(format!("{session_id}.jsonl"));
    let content = std::fs::read_to_string(&path).expect("reads the session file");
    std::fs::write(
        &path,
        content.lines().next().expect("header").to_owned() + "\nnot an event line\n",
    )
    .expect("writes the corrupted file");
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--resume", &session_id])
        .output()
        .expect("shadow run spawns");
    assert_eq!(output.status.code(), Some(2), "classified exit 2");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("corrupt"),
        "the store's own refusal rides the report: {stdout}"
    );
    assert!(
        !stdout.contains("no session matches"),
        "the falsehood is retired: {stdout}"
    );
}

#[test]
fn test_serve_broken_config_reports_once() {
    // 77ec1b2 review F-2: a broken config file is the serve face's
    // classified startup failure, reported ONCE with ONE `shadow: `
    // prefix — the precheck arm no longer prints and then lets the
    // caller print again (the doubled line and doubled prefix are
    // retired, the same discipline the run face already held).
    let (dir, _guard) = temp_root_with_config("not valid toml =====");
    let output = sandboxed_shadow(&dir, &["serve"])
        .output()
        .expect("shadow serve spawns");
    assert_eq!(output.status.code(), Some(2), "classified exit 2");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("shadow: config error"),
        "the classified error is present: {stderr}"
    );
    assert!(
        !stderr.contains("shadow: shadow:"),
        "exactly one prefix, never doubled: {stderr}"
    );
    let reports = stderr
        .lines()
        .filter(|line| line.contains("config error"))
        .count();
    assert_eq!(reports, 1, "the diagnostic prints exactly once: {stderr}");
}

#[test]
fn test_run_persists_prompt_and_continues_turn() {
    // `shadow run` must persist the prompt as a user_prompt event and give the
    // resumed turn a non-colliding turn id.
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    let first = Command::new(binary())
        .current_dir(&dir)
        .args(["run", "第一次", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("first run spawns");
    assert!(first.status.success());
    let report: serde_json::Value =
        serde_json::from_str(String::from_utf8(first.stdout).expect("utf8").trim())
            .expect("stdout is JSON");
    let session_id = report["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();
    assert_eq!(report["events"][0]["turn_id"], "turn-1");

    let resumed = Command::new(binary())
        .current_dir(&dir)
        .args(["run", "第二次", "--json", "--fixture"])
        .arg(&fixture)
        .arg("--resume")
        .arg(&session_id)
        .output()
        .expect("resume spawns");
    assert!(resumed.status.success());
    let report: serde_json::Value =
        serde_json::from_str(String::from_utf8(resumed.stdout).expect("utf8").trim())
            .expect("stdout is JSON");
    assert_eq!(
        report["events"][0]["turn_id"], "turn-2",
        "resumed turn continues ids"
    );

    let session = std::fs::read_to_string(
        dir.join(".shadow")
            .join("sessions")
            .join(format!("{session_id}.jsonl")),
    )
    .expect("session file exists");
    assert!(
        session.contains("\"type\":\"user_prompt\""),
        "prompts are persisted"
    );
    assert!(session.contains("第一次") && session.contains("第二次"));
}

#[test]
fn test_run_degrades_without_persistence() {
    // When the session store cannot be created (e.g. a read-only cwd or a
    // `.shadow` entry that is not a directory), `shadow run` must warn and
    // still complete the turn instead of hard-failing.
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    std::fs::write(dir.join(".shadow"), "blocked").expect("blocks the store dir");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("run spawns");
    assert!(output.status.success(), "turn still completes");
    let report: serde_json::Value =
        serde_json::from_str(String::from_utf8(output.stdout).expect("utf8").trim())
            .expect("stdout is JSON");
    assert_eq!(report["ok"], true);
    assert_eq!(report["persisted"], false);
    assert!(report["session_id"].is_null());
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("warning"),
        "degradation is surfaced on stderr"
    );
}

// --- Contract 165: the `shadow audit` export entry point ---

/// Seeds one stored session with a tool call whose arguments carry a
/// credential-shaped key plus a user prompt (the export fixture). The file
/// is written through the real store (the CLI resolves its own store from
/// the cwd, so the fixture only creates the file the store would).
fn seed_session(dir: &Path, session_id: &str) {
    // The store always mints a UUID on create; a deterministic id keeps the
    // export assertions exact, so the fixture writes the session file
    // directly in the store's own shape (header line + stamped events).
    let sessions = dir.join(".shadow/sessions");
    std::fs::create_dir_all(&sessions).expect("sessions dir creates");
    let header = SessionHeader {
        format: SessionFormat::default(),
        version: SessionVersion(CURRENT_SESSION_VERSION),
        session_id: session_id.to_owned(),
        created_at: chrono::Utc::now(),
        parent_id: None,
        model: "deepseek-v4-flash".to_owned(),
        startup_profile: shadow_protocol::StartupProfile::Full,
    };
    let events = [
        Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::UserPrompt {
                text: "audited question".to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        },
        Event {
            seq: 2,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::ToolCall {
                call_id: "call-1".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({ "command": "run deploy", "api_key": "sk-seed-secret" }),
            },
            origin: None,
        },
    ];
    let mut lines = serde_json::to_string(&header).expect("header serializes");
    for event in &events {
        lines.push('\n');
        lines.push_str(&serde_json::to_string(event).expect("event serializes"));
    }
    std::fs::write(sessions.join(format!("{session_id}.jsonl")), lines)
        .expect("session file writes");
}

/// The contract 165 / AU-3 privacy pin shared by the audit export tests:
/// every export artifact is owner-only no matter the process umask.
#[cfg(unix)]
fn assert_owner_only_export(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(path)
        .expect("export metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "the export is owner-only: {mode:o}");
}

#[test]
fn test_audit_export_command_writes_file() {
    let (dir, _guard) = temp_root();
    seed_session(&dir, "seeded-session");
    let out_path = dir.join("exported-audit.jsonl");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["audit", "seeded-session", "--out"])
        .arg(&out_path)
        .output()
        .expect("shadow audit spawns");
    assert!(
        output.status.success(),
        "export succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let content = std::fs::read_to_string(&out_path).expect("audit file written");
    let mut lines = content.lines();
    let header = lines.next().expect("header line");
    assert!(
        header.contains("\"format\":\"shadow-audit\"")
            && header.contains("\"version\":1")
            && header.contains("\"session_id\":\"seeded-session\"")
            && header.contains("\"generated_at\":\""),
        "the header line is complete: {header}"
    );
    let records: Vec<serde_json::Value> = lines
        .map(|line| serde_json::from_str(line).expect("record parses"))
        .collect();
    assert_eq!(records.len(), 2, "prompt + tool call audited: {records:?}");
    assert_eq!(records[0]["kind"], "user_prompt");
    assert_eq!(records[1]["kind"], "tool_call");
    let summary = records[1]["summary"].as_str().expect("summary");
    assert!(
        !content.contains("sk-seed-secret"),
        "the credential never reaches the export: {content}"
    );
    assert!(
        summary.contains("<redacted>"),
        "the credential shape is the redaction marker: {summary}"
    );
    // Contract 165 批2修订 (third-party review AU-3): the export matches the
    // serve face's privacy word — the FILE is 0600 (never group/world
    // readable), no matter the process umask.
    #[cfg(unix)]
    assert_owner_only_export(&out_path);
}

#[test]
fn test_audit_export_file_output_shape() {
    // With --out the file lands exactly there; without it the export falls
    // to the default audit directory inside the project store. Both carry
    // the header line.
    let (dir, _guard) = temp_root();
    seed_session(&dir, "seeded-two");
    let explicit = dir.join("chosen-name.jsonl");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["audit", "seeded-two", "--out"])
        .arg(&explicit)
        .output()
        .expect("shadow audit spawns");
    assert!(output.status.success(), "explicit export succeeds");
    let content = std::fs::read_to_string(&explicit).expect("explicit file written");
    assert!(
        content.starts_with("{\"format\":\"shadow-audit\""),
        "the explicit export opens with the header line"
    );

    let (dir2, _guard2) = temp_root();
    seed_session(&dir2, "seeded-default");
    let output = Command::new(binary())
        .current_dir(&dir2)
        .args(["audit", "seeded-default"])
        .output()
        .expect("shadow audit spawns");
    assert!(
        output.status.success(),
        "default export succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let default_path = dir2.join(".shadow/audit/seeded-default.jsonl");
    assert!(
        default_path.is_file(),
        "the default export lands in .shadow/audit at {}",
        default_path.display()
    );
    let content = std::fs::read_to_string(&default_path).expect("default export readable");
    assert!(
        content.starts_with("{\"format\":\"shadow-audit\""),
        "the default export opens with the header line"
    );
}

#[test]
fn test_audit_export_missing_session_classified() {
    let (dir, _guard) = temp_root();
    seed_session(&dir, "the-real-one");
    let out_path = dir.join("should-not-exist.jsonl");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["audit", "no-such-session", "--out"])
        .arg(&out_path)
        .output()
        .expect("shadow audit spawns");
    assert!(
        !output.status.success(),
        "a missing session is a classified error"
    );
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("no-such-session"),
        "the error names the requested id: {stderr}"
    );
    assert!(
        stderr.contains("the-real-one"),
        "the error lists the available sessions: {stderr}"
    );
    assert!(
        !out_path.exists(),
        "no empty file is left behind by the failed export"
    );
}

#[test]
fn test_audit_export_refuses_overwrite() {
    let (dir, _guard) = temp_root();
    seed_session(&dir, "overwrite-target");
    let out_path = dir.join("existing.jsonl");
    std::fs::write(&out_path, "precious bytes").expect("target pre-exists");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["audit", "overwrite-target", "--out"])
        .arg(&out_path)
        .output()
        .expect("shadow audit spawns");
    assert!(
        !output.status.success(),
        "an existing file is never overwritten"
    );
    let content = std::fs::read_to_string(&out_path).expect("file survives");
    assert_eq!(content, "precious bytes", "the existing file is untouched");
}

#[test]
fn test_audit_export_csv_format_writes_summary() {
    // HLD §2.4 / 批6 设计差距 #4: `--format csv` exports the rollout
    // seq,type,turn_id summary (one row per audited event, payload-free)
    // while the default jsonl face keeps the shadow-audit record projection.
    let (dir, _guard) = temp_root();
    seed_session(&dir, "csv-session");
    let out_path = dir.join("exported-audit.csv");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["audit", "csv-session", "--format", "csv", "--out"])
        .arg(&out_path)
        .output()
        .expect("shadow audit spawns");
    assert!(
        output.status.success(),
        "csv export succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let content = std::fs::read_to_string(&out_path).expect("csv file written");
    let mut lines = content.lines();
    assert_eq!(
        lines.next(),
        Some("seq,type,turn_id"),
        "the csv opens with the summary header"
    );
    let rows: Vec<&str> = lines.collect();
    assert_eq!(
        rows,
        vec!["1,user_prompt,turn-1", "2,tool_call,turn-1"],
        "one row per audited event, in event order: {rows:?}"
    );
    assert!(
        !content.contains("sk-seed-secret"),
        "the csv summary carries no payload, only seq/type/turn_id: {content}"
    );
    // The CSV face rides the same private-file discipline as the JSONL
    // face (contract 165 / AU-3): the export is owner-only regardless of
    // the process umask.
    #[cfg(unix)]
    assert_owner_only_export(&out_path);
}

#[test]
fn test_audit_export_csv_default_path_extension() {
    // Without --out the export lands in the default audit directory with
    // the format's own extension, and the csv face carries no shadow-audit
    // header line (the summary header row replaces it).
    let (dir, _guard) = temp_root();
    seed_session(&dir, "csv-default");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["audit", "csv-default", "--format", "csv"])
        .output()
        .expect("shadow audit spawns");
    assert!(
        output.status.success(),
        "default csv export succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let default_path = dir.join(".shadow/audit/csv-default.csv");
    assert!(
        default_path.is_file(),
        "the default csv export rides the csv extension at {}",
        default_path.display()
    );
    let content = std::fs::read_to_string(&default_path).expect("default csv readable");
    assert!(
        content.starts_with("seq,type,turn_id\n"),
        "the summary header row replaces the shadow-audit header line: {content}"
    );
}

#[test]
fn test_audit_export_unknown_format_rejected() {
    // A spelling outside the jsonl|csv vocabulary is a loud per-face error
    // that names the offending value and the valid ones, and never touches
    // the filesystem.
    let (dir, _guard) = temp_root();
    seed_session(&dir, "fmt-guard");
    let out_path = dir.join("should-not-exist.csv");
    let output = Command::new(binary())
        .current_dir(&dir)
        .args(["audit", "fmt-guard", "--format", "yaml", "--out"])
        .arg(&out_path)
        .output()
        .expect("shadow audit spawns");
    assert!(
        !output.status.success(),
        "an unknown format is a loud error"
    );
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("yaml"),
        "the error names the offending spelling: {stderr}"
    );
    assert!(
        stderr.contains("jsonl") && stderr.contains("csv"),
        "the error lists the valid values: {stderr}"
    );
    assert!(
        !out_path.exists(),
        "no file is left behind by the rejected format"
    );
}

// --- Contract 205: the minimal startup profile ---

#[test]
fn test_minimal_run_assembles_with_profile() {
    // `shadow run --minimal` folds the Minimal profile at dispatch and
    // records it on the fresh session's header (the --fixture provider
    // keeps the run offline; the session lands under the temp root's
    // project store).
    let (dir, guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = Command::new(binary())
        .args(["run", "--minimal", "--fixture"])
        .arg(&fixture)
        .arg("hello")
        .current_dir(&dir)
        .env("HOME", &dir)
        .output()
        .expect("run spawns");
    assert!(
        output.status.success(),
        "run --minimal succeeds: {:?} {:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let sessions = dir.join(".shadow/sessions");
    let mut minimal_headers = 0;
    for entry in std::fs::read_dir(&sessions).expect("sessions dir reads") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let first = std::fs::read_to_string(&path)
            .expect("session reads")
            .lines()
            .next()
            .expect("header line")
            .to_owned();
        let header: serde_json::Value = serde_json::from_str(&first).expect("header parses");
        assert_eq!(
            header["startup_profile"], "minimal",
            "the fresh session records the minimal profile: {first}"
        );
        minimal_headers += 1;
    }
    assert_eq!(minimal_headers, 1, "exactly the one run session exists");
    drop(guard);
}

#[test]
fn test_minimal_env_var_run_records_profile() {
    // `SHADOW_MINIMAL=1` folds the same Minimal profile with no flag.
    let (dir, guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = Command::new(binary())
        .args(["run", "--fixture"])
        .arg(&fixture)
        .arg("hello")
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("SHADOW_MINIMAL", "1")
        .output()
        .expect("run spawns");
    assert!(output.status.success(), "env run succeeds");
    let sessions = dir.join(".shadow/sessions");
    for entry in std::fs::read_dir(&sessions).expect("sessions dir reads") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let first = std::fs::read_to_string(&path)
            .expect("session reads")
            .lines()
            .next()
            .expect("header line")
            .to_owned();
        let header: serde_json::Value = serde_json::from_str(&first).expect("header parses");
        assert_eq!(
            header["startup_profile"], "minimal",
            "the env variable folds Minimal on the header"
        );
    }
    drop(guard);
}

#[test]
fn test_minimal_resume_of_full_session_stays_full() {
    // The header is the resume-time single source: --minimal resuming a
    // Full session runs Full with a zero-error process (exit code 0). The
    // resumed session file's header line is never rewritten (append-only).
    let (dir, guard) = temp_root();
    let fixture = write_fixture(&dir);
    // Seed a Full-profile session through a plain run.
    let first = Command::new(binary())
        .args(["run", "--fixture"])
        .arg(&fixture)
        .arg("hello")
        .current_dir(&dir)
        .env("HOME", &dir)
        .env_remove("SHADOW_MINIMAL")
        .output()
        .expect("first run spawns");
    assert!(first.status.success(), "first run succeeds");
    let sessions = dir.join(".shadow/sessions");
    let mut full_id = String::new();
    for entry in std::fs::read_dir(&sessions).expect("sessions dir reads") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let first_line = std::fs::read_to_string(&path)
            .expect("session reads")
            .lines()
            .next()
            .expect("header")
            .to_owned();
        let header: serde_json::Value = serde_json::from_str(&first_line).expect("parses");
        assert_eq!(header["startup_profile"], "full", "seed session is Full");
        full_id = header["session_id"].as_str().expect("id").to_owned();
    }
    // Resume it under --minimal: the effective profile folds back to the
    // header's Full and the process exits clean.
    let second = Command::new(binary())
        .args(["run", "--minimal", "--resume", &full_id, "--fixture"])
        .arg(&fixture)
        .arg("again")
        .current_dir(&dir)
        .env("HOME", &dir)
        .output()
        .expect("resume run spawns");
    assert!(
        second.status.success(),
        "resume under --minimal succeeds with zero errors: {:?}",
        String::from_utf8_lossy(&second.stderr),
    );
    drop(guard);
}

#[test]
fn test_run_classified_startup_failure_leaves_no_session_file() {
    // 205 review F3: the session identity resolves AFTER the assembly
    // validations — a classified startup failure ([memory] zero cadence)
    // must not leave a session file behind. The 205 reorder created the
    // session first, littering header-only JSONLs on every failed launch.
    let (dir, guard) = temp_root_with_config("[memory]\nextract_every_n_turns = 0\n");
    let fixture = write_fixture(&dir);
    let output = Command::new(binary())
        .args(["run", "--fixture"])
        .arg(&fixture)
        .arg("hello")
        .current_dir(&dir)
        .env("HOME", &dir)
        .output()
        .expect("run spawns");
    assert_eq!(
        output.status.code(),
        Some(2),
        "the classified startup exit: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    let sessions = dir.join(".shadow/sessions");
    assert!(
        !sessions.exists()
            || std::fs::read_dir(&sessions)
                .expect("sessions dir reads")
                .next()
                .is_none(),
        "no session file is written before the validations pass"
    );
    drop(guard);
}

/// The config sandbox both real-binary drivers share (the file's standard
/// isolation): a fresh temp dir becomes HOME / USERPROFILE (windows
/// resolves the global layer from USERPROFILE only, unix from HOME only)
/// and project trust is forced on, so an ambient strict-but-unset
/// credential on the host cannot kill the child at startup and masquerade
/// as an I/O panic (the 2026-09-28 review F-3 discipline — one helper,
/// not a copy per test). Every ambient `SHADOW_*` variable is swept first
/// and the deliberate trust pin re-set after it; the earlier
/// `SHADOW_CONFIG_DIR` entry was an inert variable no production code
/// reads and is retired (review 6f5c037 F-1).
fn sandboxed_rpc_command(label: &str) -> (AsyncCommand, TempGuard) {
    let sandbox = std::env::temp_dir().join(format!("shadow-rpc-{label}-{}", std::process::id()));
    std::fs::create_dir_all(&sandbox).expect("sandbox dir creates");
    let guard = TempGuard {
        path: sandbox.clone(),
    };
    let mut command = AsyncCommand::new(binary());
    strip_ambient_shadow_env(&mut command);
    command
        .arg("rpc")
        .env("SHADOW_TRUST_PROJECT", "1")
        .env("HOME", &sandbox)
        .env("USERPROFILE", &sandbox);
    (command, guard)
}

#[tokio::test]
async fn test_conformance_suite_drives_real_shadow_rpc() {
    // SD-2: the SAME fixture corpus drives the REAL `shadow rpc` binary.
    // Every case the frozen vocabulary applies to the rpc face that needs no
    // live provider runs serially over one session (the cases are stateful
    // — `cancel-accepted` feeds `pre-cancelled-run`), the notification case
    // proves ZERO response live, and the provider-dependent case is skipped
    // with the skip reported (never silent).
    // Config-isolated (the file's standard sandbox): a machine whose ambient
    // global config carries a strict-but-unset credential would otherwise
    // kill the child at startup and report as an I/O panic instead of a
    // clean suite run (2026-09-28 review F-3).
    let (mut conformance_cmd, _conformance_sandbox) = sandboxed_rpc_command("conformance");
    let mut child = conformance_cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("shadow rpc spawns");
    let mut stdin = child.stdin.take().expect("child stdin");
    let stdout = child.stdout.take().expect("child stdout");
    let mut reader = AsyncBufReader::new(stdout);
    let mut failures = Vec::new();
    let mut skipped = 0;
    for case in default_suite().cases() {
        // Both applicability axes: provider-dependent cases skip, and a
        // transport tag this driver cannot satisfy (any face other than the
        // `shadow rpc` binary itself) skips too — a future `transport: "ws"`
        // fixture must never be misjudged against the rpc face.
        let transport = case.transport.as_deref();
        if case.needs_provider || transport.is_some_and(|face| face != "rpc") {
            skipped += 1;
            continue;
        }
        stdin
            .write_all(format!("{}\n", case.request).as_bytes())
            .await
            .expect("writes request");
        stdin.flush().await.expect("flushes");
        match &case.expect {
            ExpectedOutcome::Silent => {
                // A bounded probe: no response line may arrive. A probe that
                // elapses reads as zero bytes — silence.
                let mut line = String::new();
                let probe =
                    tokio::time::timeout(Duration::from_millis(250), reader.read_line(&mut line))
                        .await;
                match probe {
                    // No line within the probe window: silence.
                    Err(_) => {}
                    // A closed stream is NOT silence — a server that died
                    // mid-suite must read as a failure here, not as a pass
                    // (2026-09-28 review F-3).
                    Ok(Ok(0)) => panic!("the rpc stream closed during the silence probe"),
                    Ok(Ok(n)) => {
                        assert!(n == 0, "a notification must get no response line: {line:?}");
                    }
                    Ok(Err(error)) => panic!("the silence probe failed: {error}"),
                }
            }
            outcome => {
                let mut line = String::new();
                let read =
                    tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
                        .await
                        .expect("a response arrives in time")
                        .expect("the rpc stream stays open");
                assert!(read > 0, "the rpc stream closed early");
                if let Err(detail) = evaluate_response(Some(line.trim()), outcome) {
                    failures.push(format!("{}: {detail}", case.name));
                }
            }
        }
    }
    drop(stdin);
    // Bounded like every other await in this driver: a child stuck in its
    // exit arm must fail the test with a timeout, not hang the slot after
    // every assertion already passed. The exit status itself stays ignored
    // (the suite already asserted on the wire).
    let _ = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("the rpc child exits in time");
    assert!(
        failures.is_empty(),
        "the real transport drifted from the frozen fixtures: {failures:?}"
    );
    assert!(
        skipped > 0,
        "the provider-dependent case's skip is reported, never silent"
    );
}

#[tokio::test]
async fn test_rpc_client_drives_real_shadow_rpc() {
    // SD-11: the official Rust client spawns the REAL `shadow rpc` binary
    // and drives a session — id-correlated requests and the pre-cancelled
    // run carrying the real-Event interrupt marker (SD-3 shape on the wire).
    // The same config sandbox as the suite driver above, via the shared
    // helper.
    let (mut command, _client_sandbox) = sandboxed_rpc_command("client");
    let mut client = RpcClient::spawn(&mut command).expect("shadow rpc spawns");
    let ping = tokio::time::timeout(
        Duration::from_secs(10),
        client.request("ping", serde_json::json!({})),
    )
    .await
    .expect("ping answers in time")
    .expect("ping answers");
    assert_eq!(ping["ok"], true);
    tokio::time::timeout(
        Duration::from_secs(10),
        client.request("agent.inject", serde_json::json!({ "message": "hi" })),
    )
    .await
    .expect("inject answers in time")
    .expect("injects");
    tokio::time::timeout(
        Duration::from_secs(10),
        client.request("agent.cancel", serde_json::json!({})),
    )
    .await
    .expect("cancel answers in time")
    .expect("cancels");
    let run = tokio::time::timeout(
        Duration::from_secs(10),
        client.request("agent.run", serde_json::json!({})),
    )
    .await
    .expect("run answers in time")
    .expect("run answers");
    assert_eq!(run["ok"], true, "a pre-cancelled run is ok:true: {run}");
    assert_eq!(
        run["events"][0]["kind"]["type"], "error",
        "the marker is a real Event: {run}"
    );
    assert_eq!(run["events"][0]["kind"]["kind"], "interrupted");
    tokio::time::timeout(
        Duration::from_secs(10),
        client.request("agent.reset", serde_json::json!({})),
    )
    .await
    .expect("reset answers in time")
    .expect("resets");
    tokio::time::timeout(Duration::from_secs(10), client.close())
        .await
        .expect("close finishes in time")
        .expect("closes cleanly");
}

// ---- Contract 193 cleanup: `shadow gc` + the startup auto-sweep ----

/// The stale-fixture ages, in seconds: the day math lives in plain integer
/// consts so the `Duration` constructors take named paths — the readable
/// form the units-choice lint asks for.
const SEED_STALE_SESSION_AGE_SECS: u64 = 40 * 24 * 60 * 60;
const SEED_STALE_BLOB_AGE_SECS: u64 = 48 * 60 * 60;

/// Seeds one stub session file aged past the 30-day retention window.
fn seed_stale_session(dir: &Path, name: &str) -> PathBuf {
    let sessions = dir.join(".shadow").join("sessions");
    std::fs::create_dir_all(&sessions).expect("sessions dir");
    let path = sessions.join(format!("{name}.jsonl"));
    std::fs::write(&path, "stub header\nstub event\n").expect("session stub");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("opens for times");
    file.set_times(std::fs::FileTimes::new().set_modified(
        std::time::SystemTime::now() - std::time::Duration::from_secs(SEED_STALE_SESSION_AGE_SECS),
    ))
    .expect("backdates the session");
    path
}

/// Seeds one pool blob aged past the 24-hour orphan grace window.
fn seed_pool_blob(dir: &Path, name: &str) -> PathBuf {
    let pool = dir.join(".shadow").join("file-history");
    std::fs::create_dir_all(&pool).expect("pool dir");
    let path = pool.join(name);
    std::fs::write(&path, vec![0u8; 4096]).expect("blob stub");
    let file = std::fs::File::open(&path).expect("opens the blob");
    file.set_times(std::fs::FileTimes::new().set_modified(
        std::time::SystemTime::now() - std::time::Duration::from_secs(SEED_STALE_BLOB_AGE_SECS),
    ))
    .expect("backdates the blob");
    path
}

#[test]
fn test_gc_command_reports_cleanup() {
    // Contract 193 cleanup: `shadow gc` deletes the expired session and
    // the orphaned blob and reports both counts with byte totals.
    let (dir, _guard) = temp_root();
    let session = seed_stale_session(&dir, "00000000-0000-7000-8000-000000000001");
    let blob = seed_pool_blob(&dir, &"a".repeat(64));
    let output = Command::new(binary())
        .arg("gc")
        .current_dir(&dir)
        .output()
        .expect("gc runs");
    assert!(output.status.success(), "gc exits 0");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("pruned 1 sessions") && stdout.contains("and 1 blobs"),
        "both counts ride the report: {stdout}"
    );
    assert!(!session.exists(), "the expired session is gone");
    assert!(!blob.exists(), "the orphan blob is gone");
}

#[test]
fn test_gc_dry_run_reports_without_deleting() {
    // Contract 193 cleanup: `--dry-run` reports the identical counts
    // while the disk stays byte-for-byte intact.
    let (dir, _guard) = temp_root();
    let session = seed_stale_session(&dir, "00000000-0000-7000-8000-000000000002");
    let blob = seed_pool_blob(&dir, &"b".repeat(64));
    let output = Command::new(binary())
        .args(["gc", "--dry-run"])
        .current_dir(&dir)
        .output()
        .expect("gc dry-run runs");
    assert!(output.status.success(), "gc exits 0");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("would prune 1 sessions") && stdout.contains("and 1 blobs"),
        "the same counts under the dry-run verb: {stdout}"
    );
    assert!(session.exists(), "dry run deletes nothing");
    assert!(blob.exists(), "dry run deletes nothing");
}

#[test]
fn test_gc_noop_when_nothing_to_clean() {
    // Contract 193 cleanup: a project without `.shadow` is a zero-count
    // success — never an error, and the sweep must not create the store.
    let (dir, _guard) = temp_root();
    let output = Command::new(binary())
        .arg("gc")
        .current_dir(&dir)
        .output()
        .expect("gc runs");
    assert!(output.status.success(), "gc exits 0 on an empty project");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("pruned 0 sessions") && stdout.contains("0 blobs"),
        "zero counts: {stdout}"
    );
    assert!(!dir.join(".shadow").exists(), "the sweep creates nothing");
}

#[test]
fn test_startup_sweep_wired_at_assembly() {
    // Contract 193 cleanup: the auto-sweep is wired at exactly the three
    // session-bearing assembly faces, and the rpc face — which persists no
    // session file — carries no sweep call.
    for (file, must_contain) in [
        ("run.rs", true),
        ("interactive.rs", true),
        ("serve.rs", true),
        ("rpc.rs", false),
    ] {
        let non_test = if file == "interactive.rs" {
            // The interactive face is a LAYER: scan the entry file AND every
            // submodule, so a moved sweep call stays in scope instead of the
            // guard passing on a shrunken haystack.
            let src_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
            let mut files = vec![src_root.join("interactive.rs")];
            let mut stack = vec![src_root.join("interactive")];
            let mut children = Vec::new();
            while let Some(dir) = stack.pop() {
                let Ok(entries) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in entries {
                    let path = entry.expect("dir entry reads").path();
                    if path.is_dir() {
                        stack.push(path);
                    } else if path.extension().is_some_and(|ext| ext == "rs") {
                        children.push(path);
                    }
                }
            }
            children.sort();
            files.extend(children);
            assert!(
                files.len() > 1,
                "the interactive layer is more than its entry file"
            );
            let mut text = String::new();
            for path in files {
                let source = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("{} readable: {e}", path.display()));
                text.push_str(source.split("#[cfg(test)]").next().unwrap_or(&source));
                text.push('\n');
            }
            text
        } else {
            let path = format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR"));
            let source =
                std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file} readable: {e}"));
            source
                .split("#[cfg(test)]")
                .next()
                .unwrap_or(&source)
                .to_owned()
        };
        assert_eq!(
            non_test.contains("startup_gc_sweep("),
            must_contain,
            "{file} startup-sweep wiring {must_contain}-shaped"
        );
    }
}

#[test]
fn test_mcp_add_env_missing_equals_warns() {
    // cli NEW-4 (2026-10-05 批3c修订): `--env KEY` (no `=`) is named on
    // stderr instead of being silently dropped; the well-formed entries
    // still land (the add itself may fail on the handshake — the warning
    // precedes it).
    let (dir, _guard) = temp_root();
    let output = std::process::Command::new(binary())
        .args([
            "mcp",
            "add",
            "envcheck",
            "--url",
            "http://127.0.0.1:1/mcp",
            "--env",
            "KEY",
            "--env",
            "K2=V2",
        ])
        .current_dir(&dir)
        .output()
        .expect("binary runs");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--env KEY") && stderr.contains("no `=`"),
        "the malformed entry is named: {stderr}"
    );
    assert!(
        !stderr.contains("K2"),
        "the well-formed entry is not flagged: {stderr}"
    );
}

#[test]
fn test_vault_cli_noninteractive_automation_roundtrip() {
    // The automation face (REQ-SHADOW-040-CLI): on a non-interactive stdin
    // the passphrase rides SHADOW_VAULT_PASSPHRASE and the `set` value rides
    // the piped line; a missing passphrase is a classified error, never a
    // raw ioctl failure. The value bytes never reach any output face.
    let (dir, _guard) = temp_root();
    let run = |args: &[&str], value: Option<&str>, pass: Option<&str>| {
        let mut cmd = Command::new(binary());
        cmd.args(args)
            .current_dir(&dir)
            .env_remove("SHADOW_VAULT_PASSPHRASE")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(pass) = pass {
            cmd.env("SHADOW_VAULT_PASSPHRASE", pass);
        }
        if let Some(value) = value {
            cmd.stdin(Stdio::piped());
            let mut child = cmd.spawn().expect("shadow vault spawns");
            child
                .stdin
                .take()
                .expect("stdin is piped")
                .write_all(value.as_bytes())
                .expect("writes the value line");
            child.wait_with_output().expect("waits for the child")
        } else {
            cmd.stdin(Stdio::null());
            cmd.output().expect("shadow vault runs")
        }
    };

    let out = run(
        &["vault", "set", "apikey"],
        Some("s3cret-value-42\n"),
        Some("pass-1"),
    );
    assert!(
        out.status.success(),
        "non-interactive set succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("s3cret-value-42"),
        "the value never echoes back: {stdout}"
    );

    let out = run(&["vault", "get", "apikey"], None, Some("pass-1"));
    assert!(
        out.status.success(),
        "non-interactive get succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("name: apikey"),
        "metadata names the entry: {stdout}"
    );
    assert!(
        stdout.contains("length: 15"),
        "metadata carries the length: {stdout}"
    );
    assert!(
        !stdout.contains("s3cret-value-42"),
        "the value never surfaces: {stdout}"
    );

    let out = run(&["vault", "get", "apikey"], None, None);
    assert!(!out.status.success(), "a missing passphrase fails the run");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("SHADOW_VAULT_PASSPHRASE"),
        "the classified error names the env channel: {stderr}"
    );
    assert!(
        !stderr.to_lowercase().contains("ioctl"),
        "the raw ioctl text never surfaces: {stderr}"
    );
}

#[test]
fn test_vault_cli_noninteractive_passwd_rotation() {
    // The rotation face in automation: the store's CURRENT passphrase
    // rides SHADOW_VAULT_PASSPHRASE while the NEW passphrase and its
    // confirmation answer from piped stdin lines — the env var alone can
    // never rotate (it would silently re-encrypt under the same
    // passphrase and report success).
    let (dir, _guard) = temp_root();
    let run = |args: &[&str], stdin_text: Option<&str>, pass: Option<&str>| {
        let mut cmd = Command::new(binary());
        cmd.args(args)
            .current_dir(&dir)
            .env_remove("SHADOW_VAULT_PASSPHRASE")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(pass) = pass {
            cmd.env("SHADOW_VAULT_PASSPHRASE", pass);
        }
        if let Some(text) = stdin_text {
            cmd.stdin(Stdio::piped());
            let mut child = cmd.spawn().expect("shadow vault spawns");
            child
                .stdin
                .take()
                .expect("stdin is piped")
                .write_all(text.as_bytes())
                .expect("writes the piped lines");
            child.wait_with_output().expect("waits for the child")
        } else {
            cmd.stdin(Stdio::null());
            cmd.output().expect("shadow vault runs")
        }
    };

    let out = run(
        &["vault", "set", "apikey"],
        Some("s3cret-value-42\n"),
        Some("pass-old"),
    );
    assert!(
        out.status.success(),
        "set succeeds: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = run(
        &["vault", "passwd"],
        Some("pass-new\npass-new\n"),
        Some("pass-old"),
    );
    assert!(
        out.status.success(),
        "non-interactive rotation succeeds with piped new passphrase: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = run(&["vault", "get", "apikey"], None, Some("pass-new"));
    assert!(
        out.status.success(),
        "the new passphrase unlocks after the rotation: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run(&["vault", "get", "apikey"], None, Some("pass-old"));
    assert!(
        !out.status.success(),
        "the old passphrase is dead after the rotation"
    );

    // A mismatched confirmation refuses without touching the store.
    let out = run(
        &["vault", "passwd"],
        Some("pass-x\npass-y\n"),
        Some("pass-new"),
    );
    assert!(!out.status.success(), "a mismatched confirmation refuses");
    let out = run(&["vault", "get", "apikey"], None, Some("pass-new"));
    assert!(
        out.status.success(),
        "the store survives the refused rotation: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// --- REQ-SHADOW-DEBUG: debug read faces ---

/// The rolled log files under the sandboxed project's debug root.
fn diag_log_text(dir: &Path) -> String {
    let logs = dir.join(".shadow").join("debug").join("logs");
    let mut text = String::new();
    if let Ok(entries) = std::fs::read_dir(&logs) {
        for entry in entries.flatten() {
            text.push_str(&std::fs::read_to_string(entry.path()).unwrap_or_default());
        }
    }
    text
}

#[test]
fn test_log_file_created_with_trace_level() {
    // `[debug] level = "trace"` raises the log face: a rolled file appears
    // under the PROJECT's `.shadow/debug/logs`. The fixture run drives a real
    // assembly, so the core/provider facades actually emit.
    let (dir, _guard) = temp_root_with_config("[debug]\nlevel = \"trace\"\n");
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow runs");
    assert!(output.status.success(), "run succeeds: {output:?}");
    let logs = dir.join(".shadow").join("debug").join("logs");
    let files: Vec<_> = std::fs::read_dir(&logs)
        .expect("logs dir exists")
        .flatten()
        .collect();
    assert!(!files.is_empty(), "a rolled log file exists");
    // stdout stays the JSON report only: the pointer line rides stderr.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("stdout is exactly the json report");
    assert_eq!(report["ok"], true);
}

#[test]
fn test_log_level_default_drops_debug_lines() {
    // The default level (`silent`) keeps the log face at `warn`: no
    // DEBUG/INFO line may land.
    let (dir, _guard) = temp_root();
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow runs");
    assert!(output.status.success(), "run succeeds: {output:?}");
    let text = diag_log_text(&dir);
    assert!(!text.contains(" DEBUG "), "no debug lines at warn: {text}");
    assert!(!text.contains(" INFO "), "no info lines at warn: {text}");
}

#[test]
fn test_stats_renders_summary() {
    let (dir, _guard) = temp_root();
    let metrics = dir.join(".shadow").join("debug").join("metrics");
    std::fs::create_dir_all(&metrics).expect("metrics dir");
    let header = serde_json::json!({
        "format": "shadow-metrics-log", "version": 1, "session_id": "s-1",
        "pid": 7, "started_at": "2026-10-21T00:00:00Z",
        "shadow_version": "0.1.0", "platform": "linux-x86_64"
    });
    let mut body = format!("{header}\n");
    for (second, rss, cpu) in [(0, 40, 2_000), (5, 44, 98_000), (10, 48, 3_000)] {
        body.push_str(
            &serde_json::json!({
                "ts": format!("2026-10-21T00:00:{second:02}Z"),
                "rss_bytes": rss * 1_048_576_u64, "vms_bytes": 0,
                "cpu_milli_pct": cpu, "threads": 9,
                "hot_threads": [{"name": "tokio-runtime-w", "cpu_milli_pct": cpu}]
            })
            .to_string(),
        );
        body.push('\n');
    }
    std::fs::write(metrics.join("s-1.jsonl"), body).expect("metrics file");
    let output = sandboxed_shadow(&dir, &["stats"])
        .output()
        .expect("stats runs");
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("3 samples"), "{stdout}");
    assert!(stdout.contains("max 48MiB"), "{stdout}");
    assert!(stdout.contains("max 98.0%"), "{stdout}");
    assert!(
        stdout.contains("tokio-runtime-w"),
        "hottest thread named: {stdout}"
    );
    // --session filters to the bound session; a foreign id yields nothing.
    let filtered = sandboxed_shadow(&dir, &["stats", "--session", "other"])
        .output()
        .expect("stats runs");
    assert!(!String::from_utf8_lossy(&filtered.stdout).contains("3 samples"));
}

#[test]
fn test_stats_reads_the_configured_debug_dir() {
    // The writer resolves `<project>/<debug.dir>`; the read faces must resolve
    // the SAME root. They used to join the process cwd with a hard-coded
    // `.shadow/debug`, so a configured `dir` (or a config discovered in a
    // parent directory) showed "no metrics yet" while the artifacts sat next
    // to the config.
    let (dir, _guard) = temp_root_with_config("[debug]\ndir = \"var/dbg\"\n");
    let metrics = dir.join("var").join("dbg").join("metrics");
    std::fs::create_dir_all(&metrics).expect("metrics dir");
    let header = serde_json::json!({
        "format": "shadow-metrics-log", "version": 1, "session_id": "s-1",
        "pid": 7, "started_at": "2026-10-21T00:00:00Z",
        "shadow_version": "0.1.0", "platform": "linux-x86_64"
    });
    let sample = serde_json::json!({
        "ts": "2026-10-21T00:00:05Z", "rss_bytes": 44 * 1_048_576_u64,
        "vms_bytes": 0, "cpu_milli_pct": 2_000, "threads": 9
    });
    std::fs::write(metrics.join("s-1.jsonl"), format!("{header}\n{sample}\n"))
        .expect("metrics file");
    let output = sandboxed_shadow(&dir, &["stats"])
        .output()
        .expect("stats runs");
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("var/dbg"),
        "the resolved root is the configured one: {stdout}"
    );
    assert!(
        stdout.contains("1 samples"),
        "the configured root's metrics are read: {stdout}"
    );
}

#[test]
fn test_stats_empty_state() {
    let (dir, _guard) = temp_root();
    let output = sandboxed_shadow(&dir, &["stats"])
        .output()
        .expect("stats runs");
    assert!(output.status.success(), "empty state exits 0: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("no metrics"),
        "readable empty state: {stdout}"
    );
}

#[test]
fn test_doctor_lists_incidents() {
    let (dir, _guard) = temp_root();
    let incidents = dir.join(".shadow").join("debug").join("incidents");
    std::fs::create_dir_all(incidents.join("20261021T010203-spin_suspected-42"))
        .expect("bundle dir");
    let output = sandboxed_shadow(&dir, &["doctor"])
        .output()
        .expect("doctor runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("incidents: 1"), "{stdout}");
    assert!(stdout.contains("spin_suspected"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn test_sigusr2_triggers_incident_unix() {
    // A live rpc process (idle on stdin) receives SIGUSR2 after its first
    // samples: a `manual` bundle must appear. The sample interval is pinned
    // low through config so the ring is populated within the test budget.
    let (dir, _guard) = temp_root_with_config("[debug]\nsample_interval_ms = 100\n");
    let mut child = sandboxed_shadow(&dir, &["rpc"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("rpc spawns");
    let incidents = dir.join(".shadow").join("debug").join("incidents");
    let manual_bundle = || {
        std::fs::read_dir(&incidents).ok().and_then(|entries| {
            entries
                .flatten()
                .find(|entry| entry.file_name().to_string_lossy().contains("-manual-"))
        })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut found = None;
    // Re-signal until the bundle lands: the handler installs during
    // assembly and the ring needs ≥1 sample, both after spawn returns.
    while std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let pid = i32::try_from(child.id()).expect("pid fits");
        // SAFETY: kill(2) on our own child's pid with a valid signal number.
        unsafe { libc::kill(pid, libc::SIGUSR2) };
        if let Some(entry) = manual_bundle() {
            found = Some(entry.path());
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let bundle = found.expect("a manual incident bundle appeared");
    assert!(bundle.join("meta.json").exists(), "meta present");
    assert!(bundle.join("samples.jsonl").exists(), "samples present");
}

/// Writes a project-lock entry for the CURRENT test process (a genuinely
/// live pid) under `dir`, so a spawned face must see a conflict.
fn seed_live_project_lock(dir: &Path) -> PathBuf {
    let lock_dir = dir.join(".shadow").join("project.lock");
    std::fs::create_dir_all(&lock_dir).expect("lock dir");
    let path = lock_dir.join("other-face.json");
    let entry = serde_json::json!({
        "pid": std::process::id(),
        "surface": "tui",
        "mode": "ask",
        "started_at": "2026-11-06T10:00:00+00:00",
        "cwd": dir.display().to_string(),
    });
    std::fs::write(&path, serde_json::to_string(&entry).expect("encode")).expect("seed lock");
    path
}

/// The live `.json` entries under the project lock (stale ones are removed
/// by the acquire sweep, so this counts real holders).
fn project_lock_entries(dir: &Path) -> Vec<PathBuf> {
    let lock_dir = dir.join(".shadow").join("project.lock");
    let Ok(entries) = std::fs::read_dir(&lock_dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .collect()
}

#[test]
fn test_run_reports_project_lock_conflict_and_releases_its_entry() {
    // REQ-SHADOW-052 on the headless face: a second writable process is
    // ANNOUNCED on stderr (stdout stays pure `--json`) and never refused, and
    // the process's own entry is gone once it exits — the Drop guard is what
    // makes the next process's view honest.
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".shadow")).expect("shadow dir");
    let seeded = seed_live_project_lock(&dir);
    let fixture = write_fixture(&dir);
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the conflict is advisory: {stderr}"
    );
    assert!(
        stderr.contains("another shadow process is active in this project"),
        "the conflict is announced on stderr: {stderr}"
    );
    assert!(
        stderr.contains("tui / ask"),
        "the notice names the other holder: {stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout is JSON");
    assert_eq!(report["ok"], true, "the turn still ran: {stdout}");
    assert!(
        !stdout.contains("shadow process"),
        "the notice never pollutes the protocol face: {stdout}"
    );
    let remaining = project_lock_entries(&dir);
    assert_eq!(
        remaining,
        vec![seeded],
        "only the seeded holder survives: the child released its own entry"
    );
}

#[test]
fn test_rpc_declares_itself_and_read_only_mode_does_not() {
    // REQ-SHADOW-052-ACQUIRE on both edges of the mode rule: `rpc` runs tools,
    // so it declares itself (a seeded live holder produces the stderr notice
    // with stdout still protocol-clean); `permissions.mode = never` cannot
    // modify the project and writes nothing at all.
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".shadow")).expect("shadow dir");
    let seeded = seed_live_project_lock(&dir);
    let mut child = sandboxed_shadow(&dir, &["rpc"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("shadow rpc spawns");
    {
        use std::io::Write as _;
        let mut stdin = child.stdin.take().expect("stdin");
        stdin
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n")
            .expect("writes ping");
    };
    let output = child.wait_with_output().expect("rpc exits on EOF");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stderr.contains("another shadow process is active in this project"),
        "rpc announces the conflict on stderr: {stderr}"
    );
    assert!(
        !stdout.contains("shadow process"),
        "rpc keeps stdout protocol-clean: {stdout}"
    );
    assert_eq!(
        project_lock_entries(&dir),
        vec![seeded.clone()],
        "rpc released its own entry"
    );

    // The read-only face: same project, `never` mode writes no lock.
    std::fs::remove_file(&seeded).expect("removes the seed");
    let (read_only, _read_only_guard) = temp_root_with_config("[permissions]\nmode = \"never\"\n");
    let fixture = write_fixture(&read_only);
    let output = sandboxed_shadow(&read_only, &["run", "hi", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert!(output.status.success(), "the read-only run still completes");
    assert!(
        project_lock_entries(&read_only).is_empty(),
        "never mode declares nothing"
    );
}
