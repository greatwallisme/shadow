//! Contract 009 CLI mode verification tests.
//!
//! These spawn the real `shadow` binary and drive its three modes: one-shot
//! `run`, programmatic `rpc` and session `resume`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use shadow_protocol::{Event, EventKind};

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
fn test_cli_reports_exhaustion_as_failure() {
    // A fixture whose every turn requests a tool call exhausts the per-turn
    // iteration budget: the CLI must report `ok:false` and exit non-zero, not
    // a silent success (contract 044).
    let (dir, _guard) = temp_root();
    let turns: Vec<String> = (0..shadow_core::agent::MAX_TOOL_ITERATIONS)
        .map(|i| {
            format!(
                r#"[{{"type":"tool_call","call_id":"c{i}","tool_name":"read","arguments":{{"path":"missing.txt"}}}}]"#
            )
        })
        .collect();
    let fixture = dir.join("exhaust.json");
    std::fs::write(&fixture, format!("[{}]", turns.join(","))).expect("fixture writes");
    let output = Command::new(binary())
        .args(["run", "go", "--json", "--fixture"])
        .arg(&fixture)
        .output()
        .expect("shadow run spawns");
    assert!(!output.status.success(), "exhaustion exits non-zero");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let report: serde_json::Value = serde_json::from_str(stdout.trim()).expect("stdout is JSON");
    assert_eq!(report["ok"], false, "exhaustion reports failure: {report}");
    assert!(
        report["error"]
            .as_str()
            .is_some_and(|e| e.contains("tool-iteration") || e.contains("iteration")),
        "error names iteration exhaustion: {report}"
    );
}

/// A config-isolated doctor invocation: empty XDG_CONFIG_HOME so the real
/// global config cannot interfere, cwd set to `dir`.
fn doctor_in(dir: &Path) -> std::process::Command {
    let mut cmd = Command::new(binary());
    cmd.current_dir(dir)
        .arg("doctor")
        .env("XDG_CONFIG_HOME", dir.join(".xdg-empty"));
    std::fs::create_dir_all(dir.join(".xdg-empty")).expect("xdg dir creates");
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
fn test_doctor_detects_auth_file_credential() {
    // A credential supplied via an auth file is reported present (contract
    // 048). `auth_file` is a security key, so it must come from a trusted
    // layer — here the global config under the isolated XDG_CONFIG_HOME.
    let (dir, _guard) = temp_root();
    std::fs::write(dir.join("auth.toml"), "api_key = \"sk-file-test\"\n").expect("writes auth");
    let xdg = dir.join(".xdg-empty");
    std::fs::create_dir_all(xdg.join("shadow")).expect("xdg dir creates");
    std::fs::write(
        xdg.join("shadow/shadow.toml"),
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
    let output = doctor_in(&dir).output().expect("shadow doctor spawns");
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
    let session_id = store.create("deepseek-v4-flash").expect("session creates");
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
