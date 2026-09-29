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
fn test_unreachable_hook_event_rejected_before_provider() {
    // Contract 184 F5: a misconfigured hook section fails the launch with
    // the classified hook error, never the downstream "no API key" mask.
    let (dir, _guard) = temp_root_with_config("[hooks.session_end]\ncommand = \"echo x\"\n");
    let output = sandboxed_shadow(&dir, &["run", "hi", "--json"])
        .output()
        .expect("shadow run spawns");
    assert_eq!(output.status.code(), Some(2), "classified exit");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("session_end"),
        "the hook error names the event: {combined}"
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
fn test_run_debug_stderr_output() {
    // Contract 191: `run --debug` prints each trace row on stderr (the
    // `debug <category> ...` line family) while stdout stays data-only.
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
        stderr.contains("debug provider_request"),
        "the request trace lands on stderr: {stderr}"
    );
    assert!(
        !stdout.contains("debug provider_request"),
        "stdout stays data-only: {stdout}"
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
            [{"type":"tool_call","call_id":"t0","tool_name":"task","arguments":{"prompt":"summarize"}}],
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

    // Sandbox init failure: an invalid sandbox mode.
    std::fs::write(
        dir.join("shadow.toml"),
        "[sandbox]\nenabled = true\nmode = \"bogus\"\n",
    )
    .expect("writes sandbox config");
    let output = Command::new(binary())
        .current_dir(&dir)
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
    std::fs::remove_file(dir.join("shadow.toml")).expect("removes sandbox config");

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
fn test_doctor_reports_contract_status() {
    // Contract 034 user-visible face: `doctor` prints the frozen surfaces'
    // registered versions and the pinned upstream baseline, so a user can
    // check contract state before upgrading without reading source.
    let (dir, _guard) = temp_root();
    std::fs::write(
        dir.join("shadow.toml"),
        "[provider]\ndefault = \"deepseek\"\n",
    )
    .expect("writes project config");
    let output = doctor_in(&dir).output().expect("shadow doctor spawns");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains(&format!(
            "contract: cli v4, config v2, session v{CURRENT_SESSION_VERSION}, sdk v3"
        )),
        "the frozen-surface versions are reported — sdk's ledger entry included \
         (contract 034 SD-7): {stdout}"
    );
    for provider in ["deepseek", "openai", "anthropic"] {
        assert!(
            stdout.contains(&format!("upstream baseline: {provider} ")),
            "the upstream baseline is reported for {provider}: {stdout}"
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
    // ignored (contract 048).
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
        stderr.contains("--resume") && stderr.contains("not supported"),
        "names the dropped flag: {stderr}"
    );
}

#[test]
fn test_serve_no_approve_not_silently_dropped() {
    // `--no-approve` is not silently ignored in serve mode: it errors
    // (contract 048).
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
        stderr.contains("--no-approve") && stderr.contains("not supported"),
        "names the dropped flag: {stderr}"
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
fn test_invalid_flag_rejected() {
    let output = Command::new(binary())
        .arg("--definitely-not-a-real-flag")
        .output()
        .expect("shadow spawns");
    assert!(!output.status.success(), "invalid flag exits non-zero");
}

#[test]
fn test_minimal_flag_rejected_on_non_session_modes() {
    // 205 review F9: the profile switch is a session-face input — the
    // non-session subcommands refuse it loudly (the --debug precedent)
    // instead of silently ignoring it.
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
        stderr.contains("--minimal") && stderr.contains("not supported in doctor mode"),
        "the refusal names the flag and the mode: {stderr:?}"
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

/// Runs `shadow reload` inside `dir` with an isolated global config dir.
/// HOME and USERPROFILE are both pointed at the empty sandbox so each
/// platform's global-layer resolution (unix HOME / windows USERPROFILE)
/// stays inside the test root (review 2026-09-01 on commit 082b5d2).
fn reload_in(dir: &Path, extra_env: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = Command::new(binary());
    cmd.current_dir(dir)
        .env("HOME", dir.join(".home-empty"))
        .env("USERPROFILE", dir.join(".home-empty"))
        // Trust is opt-in via the operator env (contract 042 / 080). An
        // inherited SHADOW_TRUST_PROJECT from the harness shell would turn
        // every "untrusted" reload test into a trusted one — clear it so the
        // default is untrusted unless a test explicitly sets it in extra_env.
        .env_remove("SHADOW_TRUST_PROJECT")
        .arg("reload");
    for (name, value) in extra_env {
        cmd.env(name, value);
    }
    cmd.output().expect("shadow reload spawns")
}

#[test]
fn test_reload_first_run_reports_all_added() {
    // No persisted baseline exists: the first reload reports every skill as
    // added, not the old 0/0/0 no-op self-comparison (contract 080).
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".home-empty")).expect("home dir creates");
    std::fs::create_dir_all(dir.join(".shadow/skills/alpha")).expect("skill dir creates");
    std::fs::write(
        dir.join(".shadow/skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: first skill\n---\nbody\n",
    )
    .expect("skill writes");
    std::fs::create_dir_all(dir.join(".shadow/skills/beta")).expect("skill dir creates");
    std::fs::write(
        dir.join(".shadow/skills/beta/SKILL.md"),
        "---\nname: beta\ndescription: second skill\n---\nbody\n",
    )
    .expect("skill writes");
    let output = reload_in(&dir, &[("SHADOW_TRUST_PROJECT", "1")]);
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("2 added"),
        "first run reports both skills as added: {stdout}"
    );
}

#[test]
fn test_reload_diff_against_persisted_snapshot() {
    // After a first reload establishes the baseline, editing one skill and
    // adding another must report 1 modified + 1 added (contract 080).
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".home-empty")).expect("home dir creates");
    std::fs::create_dir_all(dir.join(".shadow/skills/alpha")).expect("skill dir creates");
    std::fs::write(
        dir.join(".shadow/skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: first skill\n---\nbody\n",
    )
    .expect("skill writes");
    let first = reload_in(&dir, &[("SHADOW_TRUST_PROJECT", "1")]);
    assert!(first.status.success(), "first reload succeeds");

    // Modify alpha and add beta.
    std::fs::write(
        dir.join(".shadow/skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: edited skill\n---\nbody\n",
    )
    .expect("skill edits");
    std::fs::create_dir_all(dir.join(".shadow/skills/beta")).expect("beta dir creates");
    std::fs::write(
        dir.join(".shadow/skills/beta/SKILL.md"),
        "---\nname: beta\ndescription: second skill\n---\nbody\n",
    )
    .expect("beta writes");
    let second = reload_in(&dir, &[("SHADOW_TRUST_PROJECT", "1")]);
    let stdout = String::from_utf8(second.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("1 modified"),
        "the edit is detected against the persisted baseline: {stdout}"
    );
    assert!(
        stdout.contains("1 added"),
        "the new skill is detected: {stdout}"
    );
    // The baseline file exists and is not the frozen config schema.
    let baseline = dir.join(".shadow/reload-fingerprints.json");
    assert!(baseline.exists(), "the baseline is persisted");
}

#[test]
fn test_reload_untrusted_project_skills_not_discovered() {
    // Without projectTrust, the project-tier skills are not discovered (the
    // trust gate is really consumed, contract 080): the report shows no
    // project skills and the baseline stays empty.
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".home-empty")).expect("home dir creates");
    std::fs::create_dir_all(dir.join(".shadow/skills/secret")).expect("skill dir creates");
    std::fs::write(
        dir.join(".shadow/skills/secret/SKILL.md"),
        "---\nname: secret\ndescription: injected skill\n---\nbody\n",
    )
    .expect("skill writes");
    let output = reload_in(&dir, &[]);
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        !stdout.contains("secret") || !stdout.contains("1 added"),
        "untrusted project skills are not reported: {stdout}"
    );
    let baseline = std::fs::read_to_string(dir.join(".shadow/reload-fingerprints.json"))
        .expect("baseline written");
    assert!(
        !baseline.contains("secret"),
        "the untrusted skill never enters the baseline: {baseline}"
    );
}

#[test]
fn test_reload_trusted_project_skills_discovered() {
    // With projectTrust, the same layout IS discovered (the existing trusted
    // semantics do not regress, contract 080).
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".home-empty")).expect("home dir creates");
    std::fs::create_dir_all(dir.join(".shadow/skills/alpha")).expect("skill dir creates");
    std::fs::write(
        dir.join(".shadow/skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: first skill\n---\nbody\n",
    )
    .expect("skill writes");
    let output = reload_in(&dir, &[("SHADOW_TRUST_PROJECT", "1")]);
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("1 added"),
        "trusted project skills are discovered: {stdout}"
    );
}

#[test]
fn test_reload_unreadable_skill_reported_not_baseline() {
    // A skill that disappears between discovery and the read (TOCTOU) is
    // REPORTED (`shadow: skill unreadable:`) and skipped — no empty-string
    // fingerprint pollutes the persisted baseline (contract 086). The exit
    // code is non-zero, matching the skill-rejected reporting discipline.
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".home-empty")).expect("home dir creates");
    std::fs::create_dir_all(dir.join(".shadow/skills/alpha")).expect("skill dir creates");
    std::fs::write(
        dir.join(".shadow/skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: first skill\n---\nbody\n",
    )
    .expect("skill writes");
    std::fs::create_dir_all(dir.join(".shadow/skills/gone")).expect("skill dir creates");
    std::fs::write(
        dir.join(".shadow/skills/gone/SKILL.md"),
        "---\nname: gone\ndescription: doomed skill\n---\nbody\n",
    )
    .expect("skill writes");
    // Delete after discovery would need a race window; deleting BEFORE the
    // reload would remove it from discovery entirely. Instead: make the file
    // unreadable by removing read permission would not work on all platforms
    // — replace the file with a DIRECTORY named SKILL.md: reading a directory
    // errors on every platform, while discovery (which lists dirs) still
    // found the entry.
    std::fs::remove_file(dir.join(".shadow/skills/gone/SKILL.md")).expect("file removes");
    std::fs::create_dir(dir.join(".shadow/skills/gone/SKILL.md")).expect("dir creates");
    let output = reload_in(&dir, &[("SHADOW_TRUST_PROJECT", "1")]);
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("shadow: skill unreadable:"),
        "the unreadable skill is reported: {stderr}"
    );
    assert!(
        stderr.contains("gone"),
        "the report names the offending path: {stderr}"
    );
    assert!(
        !output.status.success(),
        "a non-zero exit accompanies the report (rejected-skill discipline)"
    );
    let baseline =
        std::fs::read_to_string(dir.join(".shadow/reload-fingerprints.json")).expect("baseline");
    assert!(
        !baseline.contains("gone"),
        "the skipped skill has no fingerprint: {baseline}"
    );
    assert!(
        baseline.contains("alpha"),
        "readable skills still enter the baseline: {baseline}"
    );
}

#[test]
fn test_reload_recovers_after_unreadable() {
    // The recovery path (contract 086): a skill reported unreadable in one
    // reload (no baseline entry) is reported as ADDED once the file is
    // restored — the baseline was never polluted with an empty fingerprint.
    let (dir, _guard) = temp_root();
    std::fs::create_dir_all(dir.join(".home-empty")).expect("home dir creates");
    std::fs::create_dir_all(dir.join(".shadow/skills/alpha")).expect("skill dir creates");
    std::fs::write(
        dir.join(".shadow/skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: first skill\n---\nbody\n",
    )
    .expect("skill writes");
    std::fs::create_dir_all(dir.join(".shadow/skills/gone")).expect("skill dir creates");
    std::fs::write(
        dir.join(".shadow/skills/gone/SKILL.md"),
        "---\nname: gone\ndescription: doomed skill\n---\nbody\n",
    )
    .expect("skill writes");
    // First reload: gone/SKILL.md becomes a directory (unreadable).
    std::fs::remove_file(dir.join(".shadow/skills/gone/SKILL.md")).expect("file removes");
    std::fs::create_dir(dir.join(".shadow/skills/gone/SKILL.md")).expect("dir creates");
    let first = reload_in(&dir, &[("SHADOW_TRUST_PROJECT", "1")]);
    assert!(!first.status.success(), "the unreadable reload reports");
    // Restore the file.
    std::fs::remove_dir(dir.join(".shadow/skills/gone/SKILL.md")).expect("dir removes");
    std::fs::write(
        dir.join(".shadow/skills/gone/SKILL.md"),
        "---\nname: gone\ndescription: restored skill\n---\nbody\n",
    )
    .expect("skill restores");
    let second = reload_in(&dir, &[("SHADOW_TRUST_PROJECT", "1")]);
    assert!(second.status.success(), "the recovery reload succeeds");
    let stdout = String::from_utf8(second.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains("1 added"),
        "the restored skill diffs as added (baseline was never polluted): {stdout}"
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
fn sandboxed_rpc_command(label: &str) -> AsyncCommand {
    let sandbox = std::env::temp_dir().join(format!("shadow-rpc-{label}-{}", std::process::id()));
    std::fs::create_dir_all(&sandbox).expect("sandbox dir creates");
    let mut command = AsyncCommand::new(binary());
    strip_ambient_shadow_env(&mut command);
    command
        .arg("rpc")
        .env("SHADOW_TRUST_PROJECT", "1")
        .env("HOME", &sandbox)
        .env("USERPROFILE", &sandbox);
    command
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
    let mut child = sandboxed_rpc_command("conformance")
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
    let mut command = sandboxed_rpc_command("client");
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
