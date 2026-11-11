//! The two soak driver faces (contract 233): the in-process face folds
//! synthetic protocol events through the public shadow-tui `Model` and
//! renders every turn (the TUI-side retention surface), while the child
//! face drives the real binary in rpc mode over stdio with a concurrent
//! `/proc` sampler tagging each sample with the turn phase.

use std::io::{Read as _, Write as _};
use std::process::Stdio;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use shadow_protocol::{Event, EventKind, EventOrigin, ToolResultRef};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

use crate::mock::{MockGateway, SOAK_AGENT_NAME};
use crate::sampler::{Phase, Sample, read_proc_sample};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use shadow_tui::env::ColorMode;
use shadow_tui::render::{Model, Palette, Renderer};

/// Arms the kernel's parent-death signal on a spawn so the child dies when
/// THIS process dies — including a `SIGKILL`, which no `Drop` guard or
/// `kill_on_drop` flag can observe. Same discipline (and the same
/// fork→prctl race check) as the pty harness: this file drives the real
/// binary in TWO modes, and both outlive the test binary if left unarmed.
trait DieWithParent {
    /// Arms `PR_SET_PDEATHSIG(SIGKILL)` for the next spawn of this command.
    fn die_with_parent(&mut self) -> &mut Self;
}

#[cfg(not(unix))]
impl DieWithParent for std::process::Command {
    fn die_with_parent(&mut self) -> &mut Self {
        self
    }
}

#[cfg(unix)]
impl DieWithParent for std::process::Command {
    fn die_with_parent(&mut self) -> &mut Self {
        use std::os::unix::process::CommandExt as _;
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: `pre_exec` runs in the forked child between fork and exec;
        // `prctl`, `getppid` and `_exit` are async-signal-safe and the closure
        // touches no shared state.
        unsafe {
            self.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    libc::_exit(1);
                }
                Ok(())
            })
        };
        self
    }
}

// ---- in-process face ----

/// Knobs of one in-process run.
#[derive(Debug, Clone)]
pub struct InProcessConfig {
    pub turns: u32,
    pub sample_every: Duration,
    pub inter_turn_idle: Duration,
    pub tail_idle: Duration,
    pub width: u16,
    pub height: u16,
}

/// One in-process run: turns driven, events folded, samples collected.
#[derive(Debug)]
pub struct InProcessRun {
    pub turns: u32,
    pub events_applied: u64,
    pub samples: Vec<Sample>,
}

/// Drives scripted turns through the public `Model` fold, rendering on the
/// sample cadence (the real TUI redraws continuously — a per-frame retention
/// leak only shows under a sustained draw loop, never under one draw per
/// turn) and sampling the process throughout. Phase is `turn` while a turn's
/// events apply, `idle` inside the quiet windows.
#[must_use]
pub fn drive_inprocess(config: &InProcessConfig) -> InProcessRun {
    let mut model = Model::new();
    let renderer = Renderer::new(Palette::default(), ColorMode::TrueColor);
    let mut terminal =
        Terminal::new(TestBackend::new(config.width, config.height)).expect("test terminal");

    let mut samples = Vec::new();
    let started = Instant::now();
    let mut next_sample = started;
    let mut seq: u64 = 0;
    for turn in 0..config.turns {
        let events = scripted_events(seq, turn);
        seq += u64::try_from(events.len()).unwrap_or(u64::MAX);
        for event in events {
            model.apply(event);
            if sample_due(&mut next_sample, config.sample_every) {
                samples.push(take_sample(started, Phase::Turn));
                terminal
                    .draw(|frame| renderer.draw(frame, &mut model))
                    .expect("in-process draw");
            }
        }
        samples.push(take_sample(started, Phase::Turn));
        terminal
            .draw(|frame| renderer.draw(frame, &mut model))
            .expect("in-process draw");
        idle_window(
            &mut samples,
            started,
            &mut next_sample,
            config.sample_every,
            config.inter_turn_idle,
            &renderer,
            &mut terminal,
            &mut model,
        );
    }
    idle_window(
        &mut samples,
        started,
        &mut next_sample,
        config.sample_every,
        config.tail_idle,
        &renderer,
        &mut terminal,
        &mut model,
    );
    InProcessRun {
        turns: config.turns,
        events_applied: seq,
        samples,
    }
}

/// Whether the sample cadence elapsed (and rolls the next deadline).
fn sample_due(next: &mut Instant, every: Duration) -> bool {
    let now = Instant::now();
    if now >= *next {
        *next = now + every;
        true
    } else {
        false
    }
}

fn take_sample(started: Instant, phase: Phase) -> Sample {
    Sample {
        ts_ms: elapsed_ms(started),
        phase,
        fields: read_proc_sample(std::process::id()).unwrap_or_default(),
    }
}

/// The per-turn event script, shaped after the real heavy session: user
/// prompt, two full subagent lifecycles (start, streamed child deltas, stop,
/// usage), a 64KB bash tool result, assistant prose, completion — exactly
/// one `turn_completed` per turn.
#[expect(
    clippy::too_many_lines,
    reason = "the heavy-session shape reads as one linear script; splitting it would scatter the workload contract"
)]
fn scripted_events(seq: u64, turn: u32) -> Vec<Event> {
    let event = |offset: u64, kind: EventKind| Event {
        seq: seq + offset,
        ts: chrono::Utc::now(),
        turn_id: format!("turn-{turn}"),
        kind,
        origin: None,
    };
    let child_event = |offset: u64, subagent_id: &str, kind: EventKind| Event {
        seq: seq + offset,
        ts: chrono::Utc::now(),
        turn_id: subagent_id.to_owned(),
        kind,
        origin: Some(EventOrigin {
            subagent_id: subagent_id.to_owned(),
            agent_name: SOAK_AGENT_NAME.to_owned(),
            depth: 1,
            parent_call_id: Some(format!("call-{turn}")),
        }),
    };
    let child_a = format!("sub-{turn}-a");
    let child_b = format!("sub-{turn}-b");
    let spawn = |offset: u64, subagent_id: &str| {
        event(
            offset,
            EventKind::SubagentStart {
                agent_name: SOAK_AGENT_NAME.to_owned(),
                subagent_id: subagent_id.to_owned(),
                depth: 1,
                // Non-zero: a real runtime never hashes non-empty prefix
                // material to 0 (the "unknown" marker).
                fingerprint: 0x0bad_f00d,
            },
        )
    };
    let stop = |offset: u64, subagent_id: &str| {
        event(
            offset,
            EventKind::SubagentStop {
                subagent_id: subagent_id.to_owned(),
                ok: true,
            },
        )
    };
    let usage = |offset: u64| {
        event(
            offset,
            EventKind::SubagentUsage {
                prompt_cache_hit_tokens: 900,
                prompt_cache_miss_tokens: 100,
                completion_tokens: 250,
                rounds: 2,
                duration_ms: 1_400,
            },
        )
    };
    vec![
        event(
            1,
            EventKind::UserPrompt {
                text: format!(
                    "profile soak turn {turn}: review the module layout and summarize findings"
                ),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
        ),
        spawn(2, &child_a),
        child_event(
            3,
            &child_a,
            EventKind::TextDelta {
                index: 0,
                text: subagent_report(turn),
            },
        ),
        stop(4, &child_a),
        usage(5),
        spawn(6, &child_b),
        child_event(
            7,
            &child_b,
            EventKind::TextDelta {
                index: 0,
                text: subagent_report(turn),
            },
        ),
        stop(8, &child_b),
        usage(9),
        event(
            10,
            EventKind::ToolCall {
                call_id: format!("call-{turn}"),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({ "command": format!("echo soak-{turn}") }),
            },
        ),
        event(
            11,
            EventKind::ToolResult {
                notice: None,
                call_id: format!("call-{turn}"),
                ok: true,
                tool_name: Some("bash".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: ToolResultRef::Inline(big_tool_output(turn)),
                duration_ms: Some(120),
            },
        ),
        event(
            12,
            EventKind::AssistantText {
                index: 0,
                text: assistant_body(turn),
            },
        ),
        event(
            13,
            EventKind::TurnCompleted {
                usage: None,
                failure: None,
            },
        ),
    ]
}

/// One child report chunk (the parent-visible subagent output).
fn subagent_report(turn: u32) -> String {
    format!(
        "child report {turn}: inspected the module layout, found the entry points consistent, no anomalies to report in this delegation window."
    )
}

/// The ~64KB tool result the real session's bash rounds produced.
fn big_tool_output(turn: u32) -> String {
    format!("soak tool output {turn}\n{}", "x".repeat(65_000))
}

/// The scripted assistant prose: markdown with structure so every render
/// walks the real block pipeline.
fn assistant_body(turn: u32) -> String {
    format!(
        "## Turn {turn} analysis\n\nThe module layout holds.\n\n- item one for turn {turn}\n- item two with `inline code`\n\n```text\nlet sample = turn * 2;\n```\n\nClosing prose paragraph for turn {turn}."
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the idle window needs the sample bookkeeping and the draw face together; a struct would hide that both arrive per call site"
)]
fn idle_window(
    samples: &mut Vec<Sample>,
    started: Instant,
    next: &mut Instant,
    every: Duration,
    span: Duration,
    renderer: &Renderer,
    terminal: &mut Terminal<TestBackend>,
    model: &mut Model,
) {
    if span.is_zero() {
        return;
    }
    let deadline = Instant::now() + span;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        std::thread::sleep(every.min(remaining));
        if sample_due(next, every) {
            samples.push(take_sample(started, Phase::Idle));
            terminal
                .draw(|frame| renderer.draw(frame, model))
                .expect("in-process draw");
        }
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "elapsed milliseconds fit u64 for any real run"
    )]
    let ms = started.elapsed().as_millis() as u64;
    ms
}

/// Writes one pty input line (raw mode: `\r` is the Enter key) followed by
/// a second bare Enter: if the first landed, the empty submission is a
/// harmless no-op; if it was swallowed by the boot window, this one
/// submits — a lost prompt voids the whole workload otherwise.
fn write_line(stdin: &mut std::process::ChildStdin, line: &str) -> Result<(), String> {
    stdin
        .write_all(format!("{line}\r").as_bytes())
        .and_then(|()| stdin.flush())
        .map_err(|error| format!("pty write: {error}"))?;
    std::thread::sleep(Duration::from_millis(250));
    stdin
        .write_all(b"\r")
        .and_then(|()| stdin.flush())
        .map_err(|error| format!("pty write: {error}"))
}

// ---- child face ----

/// The fixture agent definition the child face installs: `task` calls name
/// `soak-worker`, and a missing definition would error every spawn and void
/// the heavy workload.
const AGENT_DEFINITION: &str = "---\nname: soak-worker\ndescription: The profile soak worker agent.\n---\n\nComplete the inspection task and report one short paragraph.\n";

fn write_agent_fixture(project: &std::path::Path) -> Result<(), String> {
    let agents_dir = project.join(".shadow").join("agents");
    std::fs::create_dir_all(&agents_dir).map_err(|error| format!("create agents dir: {error}"))?;
    std::fs::write(
        agents_dir.join(format!("{SOAK_AGENT_NAME}.md")),
        AGENT_DEFINITION,
    )
    .map_err(|error| format!("write agent definition: {error}"))
}

/// The rpc-mode argv the child face spawns. Exposed so the structural test
/// pins the `--no-approve` trust override without spawning a process.
#[must_use]
pub fn rpc_command_args() -> &'static [&'static str] {
    &["rpc", "--no-approve"]
}

/// A live rpc-mode child plus its concurrent `/proc` sampler.
#[derive(Debug)]
pub struct ChildFace {
    child: tokio::process::Child,
    stdin: Option<tokio::process::ChildStdin>,
    reader: tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    pid: u32,
    samples: Arc<Mutex<Vec<Sample>>>,
    phase: Arc<AtomicU8>,
    stop_tx: tokio::sync::watch::Sender<bool>,
    sampler: Option<tokio::task::JoinHandle<()>>,
}

/// Spawns the real binary in rpc mode against the mock gateway — the same
/// hermetic HOME/env wiring the pty e2e suite uses — and starts the sampler.
pub fn spawn_child_face(
    gateway: &MockGateway,
    home: &std::path::Path,
    project: &std::path::Path,
    sample_every: Duration,
) -> Result<ChildFace, String> {
    write_agent_fixture(project)?;
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_shadow"));
    command
        .args(rpc_command_args())
        .current_dir(project)
        .env("HOME", home)
        .env("DEEPSEEK_API_KEY", "test-key")
        .env(
            "SHADOW_PROVIDER__DEEPSEEK__BASE_URL",
            gateway.base_url.clone(),
        )
        .env("SHADOW_TRUST_PROJECT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // A panicking test must never orphan the child (resource hygiene);
        // `kill_on_drop` still needs a living process to run, so the kernel
        // side is armed too.
        .kill_on_drop(true);
    command.as_std_mut().die_with_parent();
    let mut child = command
        .spawn()
        .map_err(|error| format!("spawn shadow rpc: {error}"))?;
    let Some(pid) = child.id() else {
        return Err("spawned child has no pid".to_owned());
    };
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "child stdin pipe missing".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "child stdout pipe missing".to_owned())?;

    let samples = Arc::new(Mutex::new(Vec::new()));
    let phase = Arc::new(AtomicU8::new(Phase::Idle.to_u8()));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let sampler_task = start_sampler(
        pid,
        sample_every,
        Arc::clone(&samples),
        Arc::clone(&phase),
        stop_rx,
    );
    Ok(ChildFace {
        child,
        stdin: Some(stdin),
        reader: tokio::io::BufReader::new(stdout).lines(),
        pid,
        samples,
        phase,
        stop_tx,
        sampler: Some(sampler_task),
    })
}

fn start_sampler(
    pid: u32,
    sample_every: Duration,
    samples: Arc<Mutex<Vec<Sample>>>,
    phase: Arc<AtomicU8>,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let started = Instant::now();
        let mut tick = tokio::time::interval(sample_every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let fields = read_proc_sample(pid).unwrap_or_default();
                    let sample = Sample {
                        ts_ms: elapsed_ms(started),
                        phase: Phase::from_u8(phase.load(Ordering::SeqCst)),
                        fields,
                    };
                    samples.lock().expect("sample lock poisoned").push(sample);
                }
                // The sender dropped (shutdown) also lands here: the arm
                // fires on ANY change or close, so the task always exits.
                _ = stop_rx.changed() => break,
            }
        }
    })
}

impl ChildFace {
    /// The child's OS pid (the reap check reads it).
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// A snapshot of the samples collected so far.
    #[must_use]
    pub fn take_samples(&self) -> Vec<Sample> {
        self.samples.lock().expect("sample lock poisoned").clone()
    }

    fn set_phase(&self, phase: Phase) {
        self.phase.store(phase.to_u8(), Ordering::SeqCst);
    }

    /// Drives one scripted turn: `agent.inject` then `agent.run`, sampled
    /// under the turn phase. The idle phase resumes when this returns.
    pub async fn drive_turn(&mut self, prompt: &str, request_id: u64) -> Result<(), String> {
        self.set_phase(Phase::Turn);
        let outcome = async {
            self.request(
                request_id,
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": request_id,
                    "method": "agent.inject",
                    "params": { "message": prompt },
                }),
            )
            .await?;
            self.request(
                request_id + 1_000_000,
                serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": request_id + 1_000_000,
                    "method": "agent.run",
                    "params": {},
                }),
            )
            .await?;
            Ok(())
        }
        .await;
        self.set_phase(Phase::Idle);
        outcome
    }

    async fn request(&mut self, id: u64, body: serde_json::Value) -> Result<(), String> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "child stdin already closed".to_owned())?;
        stdin
            .write_all(body.to_string().as_bytes())
            .await
            .map_err(|error| format!("rpc write: {error}"))?;
        stdin
            .write_all(b"\n")
            .await
            .map_err(|error| format!("rpc write: {error}"))?;
        stdin
            .flush()
            .await
            .map_err(|error| format!("rpc flush: {error}"))?;
        loop {
            let line = self
                .reader
                .next_line()
                .await
                .map_err(|error| format!("rpc read: {error}"))?
                .ok_or_else(|| "rpc stdout closed before the response".to_owned())?;
            let value: serde_json::Value = serde_json::from_str(&line)
                .map_err(|error| format!("rpc line parse: {error}: {line}"))?;
            // Notifications (no matching id) ride past; the response to
            // THIS request is the first line carrying its id.
            if value.get("id").and_then(serde_json::Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(format!("rpc error response: {error}"));
            }
            return Ok(());
        }
    }

    /// Stops the sampler, closes stdin (the rpc EOF close-arm), waits a
    /// bounded grace, then force-kills. Returns when the child is reaped.
    pub async fn shutdown(mut self) -> Result<(), String> {
        let _ = self.stop_tx.send(true);
        if let Some(handle) = self.sampler.take() {
            let _ = handle.await;
        }
        self.stdin = None;
        let waited = tokio::time::timeout(Duration::from_secs(10), self.child.wait()).await;
        match waited {
            Ok(Ok(_status)) => Ok(()),
            Ok(Err(error)) => Err(format!("child wait: {error}")),
            Err(_elapsed) => {
                let _ = self.child.kill().await;
                Err("child missed the 10s exit grace; killed".to_owned())
            }
        }
    }
}

impl Drop for ChildFace {
    fn drop(&mut self) {
        // The sampler must never outlive the face, even on a panicking test.
        let _ = self.stop_tx.send(true);
    }
}

// ---- interactive face (full stack) ----

/// A live interactive-TUI child (`script` pty) plus its sampler. The phase
/// comes from OUTPUT byte silence — "the task is running" is exactly what
/// the operator watches, and a truly idle TUI writes nothing.
#[derive(Debug)]
pub struct InteractiveFace {
    child: Option<std::process::Child>,
    stdin: Option<std::process::ChildStdin>,
    shadow_pid: u32,
    started: Instant,
    last_byte_ms: Arc<AtomicU64>,
    output_tail: Arc<Mutex<Vec<u8>>>,
    samples: Arc<Mutex<Vec<Sample>>>,
    stop_tx: tokio::sync::watch::Sender<bool>,
    sampler: Option<tokio::task::JoinHandle<()>>,
}

/// Spawns the real binary in interactive TUI mode under a `script` pty with
/// the same hermetic env wiring, and starts the output drain + the sampler.
/// The session writes its own transcripts into the watched cwd — the
/// self-write feedback chain is part of this face's workload.
pub fn spawn_interactive_face(
    gateway: &MockGateway,
    home: &std::path::Path,
    project: &std::path::Path,
    sample_every: Duration,
    silence: Duration,
) -> Result<InteractiveFace, String> {
    write_agent_fixture(project)?;
    let mut command = std::process::Command::new("script");
    command
        .arg("-qec")
        .arg(format!(
            "stty rows 50 cols 120; {} --no-approve",
            env!("CARGO_BIN_EXE_shadow")
        ))
        .arg("/dev/null")
        .current_dir(project)
        .env("HOME", home)
        .env("TERM", "xterm-256color")
        .env("DEEPSEEK_API_KEY", "test-key")
        .env(
            "SHADOW_PROVIDER__DEEPSEEK__BASE_URL",
            gateway.base_url.clone(),
        )
        .env("SHADOW_TRUST_PROJECT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command.die_with_parent();
    let mut child = command
        .spawn()
        .map_err(|error| format!("spawn script pty: {error}"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "pty stdin pipe missing".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "pty stdout pipe missing".to_owned())?;
    let shadow_pid = wait_for_shadow_pid(project, Duration::from_secs(15))?;

    let started = Instant::now();
    let last_byte_ms = Arc::new(AtomicU64::new(0));
    let output_tail = Arc::new(Mutex::new(Vec::<u8>::new()));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);

    // Drain thread: the pty output MUST be drained continuously or the pipe
    // fills and the TUI blocks. It also timestamps progress for the phase
    // and keeps a bounded tail for autopsy.
    let drain_last = Arc::clone(&last_byte_ms);
    let drain_tail = Arc::clone(&output_tail);
    let drain_started = started;
    std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(stdout);
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Ok(mut tail) = drain_tail.lock() {
                        tail.extend_from_slice(&chunk[..n]);
                        let len = tail.len();
                        if len > 262_144 {
                            let start = len - 262_144;
                            tail.drain(..start);
                        }
                    }
                    drain_last.store(elapsed_ms(drain_started), Ordering::SeqCst);
                }
            }
        }
    });

    let samples = Arc::new(Mutex::new(Vec::new()));
    let sampler_task = start_interactive_sampler(
        shadow_pid,
        sample_every,
        silence,
        started,
        Arc::clone(&last_byte_ms),
        Arc::clone(&samples),
        stop_rx.clone(),
    );
    Ok(InteractiveFace {
        child: Some(child),
        stdin: Some(stdin),
        shadow_pid,
        started,
        last_byte_ms,
        output_tail,
        samples,
        stop_tx,
        sampler: Some(sampler_task),
    })
}

/// The shadow process under the pty: matched by cwd AND by argv[0] — the
/// `sh -c "stty…; <bin>"` wrapper's cmdline also CONTAINS the binary path,
/// so only a first-argument match separates shadow from its wrapper.
fn find_shadow_pid(project: &std::path::Path) -> Option<u32> {
    let needle = env!("CARGO_BIN_EXE_shadow");
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        let Ok(cwd) = std::fs::read_link(format!("/proc/{pid}/cwd")) else {
            continue;
        };
        if cwd != project {
            continue;
        }
        if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline"))
            && cmdline.starts_with(needle.as_bytes())
        {
            return Some(pid);
        }
    }
    None
}

fn wait_for_shadow_pid(project: &std::path::Path, deadline: Duration) -> Result<u32, String> {
    let end = Instant::now() + deadline;
    loop {
        if let Some(pid) = find_shadow_pid(project) {
            return Ok(pid);
        }
        if Instant::now() >= end {
            return Err("shadow pid not found under the pty".to_owned());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn start_interactive_sampler(
    pid: u32,
    sample_every: Duration,
    silence: Duration,
    started: Instant,
    last_byte_ms: Arc<AtomicU64>,
    samples: Arc<Mutex<Vec<Sample>>>,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(sample_every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tick.tick() => {
                    let now_ms = elapsed_ms(started);
                    let phase = if Duration::from_millis(now_ms.saturating_sub(
                        last_byte_ms.load(Ordering::SeqCst),
                    )) > silence {
                        Phase::Idle
                    } else {
                        Phase::Turn
                    };
                    samples
                        .lock()
                        .expect("sample lock poisoned")
                        .push(Sample { ts_ms: now_ms, phase, fields: read_proc_sample(pid).unwrap_or_default() });
                }
                _ = stop_rx.changed() => break,
            }
        }
    })
}

impl InteractiveFace {
    /// The shadow process pid under the pty (the reap check reads it).
    #[must_use]
    pub fn shadow_pid(&self) -> u32 {
        self.shadow_pid
    }

    /// A snapshot of the samples collected so far.
    #[must_use]
    pub fn take_samples(&self) -> Vec<Sample> {
        self.samples.lock().expect("sample lock poisoned").clone()
    }

    #[must_use]
    pub fn idle_for(&self) -> Duration {
        Duration::from_millis(
            elapsed_ms(self.started).saturating_sub(self.last_byte_ms.load(Ordering::SeqCst)),
        )
    }

    /// The last 64KB of pty output, control sequences stripped — the autopsy
    /// face for "did the prompts land / did the turns run".
    #[must_use]
    pub fn output_text(&self) -> String {
        let tail = self.output_tail.lock().expect("output lock poisoned");
        String::from_utf8_lossy(&tail)
            .chars()
            .filter(|ch| !ch.is_control() || *ch == '\n')
            .collect()
    }

    /// Feeds the prompts ONE AT A TIME at operator pacing: each prompt's
    /// turn must go output-quiet for `quiet` before the next line lands
    /// (rapid-fire lines are not reliably queued). A boot grace precedes the
    /// first line — the TUI swallows pre-frame input.
    pub fn feed_turns(
        &mut self,
        prompts: &[String],
        quiet: Duration,
        per_turn: Duration,
    ) -> Result<(), String> {
        std::thread::sleep(Duration::from_secs(3));
        for prompt in prompts {
            write_line(
                self.stdin
                    .as_mut()
                    .ok_or_else(|| "pty stdin closed".to_owned())?,
                prompt,
            )?;
            let deadline = Instant::now() + per_turn;
            while self.idle_for() < quiet && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(())
    }

    /// Quits via the slash command (a single C-c never exits the TUI), then
    /// tears the pty down deterministically: after a short grace the
    /// `script` master is killed, the slave reads EIO and shadow's torn-tty
    /// watchdog exits — the wait can never hang.
    pub async fn shutdown(mut self) -> Result<(), String> {
        let _ = self.stop_tx.send(true);
        if let Some(handle) = self.sampler.take() {
            let _ = handle.await;
        }
        if let Some(stdin) = self.stdin.as_mut() {
            let _ = stdin.write_all(b"/quit\r");
            let _ = stdin.flush();
        }
        self.stdin = None;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let Some(mut child) = self.child.take() else {
            return Err("pty child already taken".to_owned());
        };
        let _ = child.kill();
        let wait = tokio::task::spawn_blocking(move || child.wait());
        match tokio::time::timeout(Duration::from_secs(5), wait).await {
            Ok(Ok(Ok(_status))) => Ok(()),
            Ok(Ok(Err(error))) => Err(format!("pty child wait: {error}")),
            _ => Err("pty child missed the 5s reap grace".to_owned()),
        }
    }
}

impl Drop for InteractiveFace {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
        if let Some(handle) = self.sampler.take() {
            handle.abort();
        }
        // Killing `script` closes the pty: shadow's torn-tty watchdog then
        // exits on its own — a panicking test must not leave a TUI behind.
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn smoke_config() -> InProcessConfig {
        InProcessConfig {
            turns: 3,
            sample_every: Duration::from_millis(20),
            inter_turn_idle: Duration::from_millis(60),
            tail_idle: Duration::from_millis(60),
            width: 80,
            height: 24,
        }
    }

    #[test]
    fn test_inprocess_face_smoke_drives_turns() {
        let run = drive_inprocess(&smoke_config());
        assert_eq!(run.turns, 3);
        assert_eq!(run.events_applied, 39, "thirteen scripted events per turn");
        assert!(!run.samples.is_empty(), "samples collected");
    }

    #[test]
    fn test_phase_tags_follow_turn_boundaries() {
        let run = drive_inprocess(&smoke_config());
        let mut groups: Vec<Phase> = Vec::new();
        for sample in &run.samples {
            if groups.last() != Some(&sample.phase) {
                groups.push(sample.phase);
            }
        }
        assert_eq!(
            groups,
            vec![
                Phase::Turn,
                Phase::Idle,
                Phase::Turn,
                Phase::Idle,
                Phase::Turn,
                Phase::Idle
            ],
            "each turn samples under the turn phase, each quiet window under idle"
        );
    }

    #[tokio::test]
    async fn test_child_face_smoke_spawns_and_samples() {
        if !cfg!(target_os = "linux") {
            return; // the measurement face is linux-only (contract 233)
        }
        let gateway = crate::mock::start().await.expect("mock gateway");
        let home = tempfile::tempdir().expect("temp home");
        let project = home.path().join("proj");
        std::fs::create_dir_all(&project).expect("project dir");
        let mut face = spawn_child_face(&gateway, home.path(), &project, Duration::from_millis(40))
            .expect("child face spawns");
        assert_eq!(rpc_command_args(), ["rpc", "--no-approve"]);
        for turn in 0..3u64 {
            face.drive_turn(&format!("smoke turn {turn}"), turn + 1)
                .await
                .expect("rpc turn completes");
        }
        // A real quiet window: the sampler only sees the idle phase while
        // time actually passes under it.
        tokio::time::sleep(Duration::from_millis(150)).await;
        let samples = face.take_samples();
        let pid = face.pid();
        face.shutdown().await.expect("shutdown");
        assert!(!crate::sampler::proc_exists(pid), "the child was reaped");
        assert!(!samples.is_empty(), "samples collected");
        assert!(
            samples.iter().any(|sample| sample.phase == Phase::Turn),
            "turn-phase samples exist"
        );
        assert!(
            samples.iter().any(|sample| sample.phase == Phase::Idle),
            "idle-phase samples exist"
        );
    }

    #[tokio::test]
    async fn test_child_face_reaps_process_on_exit() {
        if !cfg!(target_os = "linux") {
            return; // the measurement face is linux-only (contract 233)
        }
        let gateway = crate::mock::start().await.expect("mock gateway");
        let home = tempfile::tempdir().expect("temp home");
        let project = home.path().join("proj");
        std::fs::create_dir_all(&project).expect("project dir");
        let face = spawn_child_face(&gateway, home.path(), &project, Duration::from_millis(40))
            .expect("child face spawns");
        let pid = face.pid();
        face.shutdown().await.expect("shutdown");
        assert!(
            !crate::sampler::proc_exists(pid),
            "no shadow process survives the shutdown arm"
        );
    }

    #[tokio::test]
    async fn test_interactive_face_smoke_spawns_and_samples() {
        if !cfg!(target_os = "linux") {
            return; // the measurement face is linux-only (contract 233)
        }
        let gateway = crate::mock::start().await.expect("mock gateway");
        let home = tempfile::tempdir().expect("temp home");
        let project = home.path().join("proj");
        std::fs::create_dir_all(&project).expect("project dir");
        let mut face = spawn_interactive_face(
            &gateway,
            home.path(),
            &project,
            Duration::from_millis(50),
            Duration::from_secs(8),
        )
        .expect("interactive face spawns");
        face.feed_turns(
            &[
                "smoke turn one: inspect the workspace".to_owned(),
                "smoke turn two: summarize findings".to_owned(),
            ],
            Duration::from_secs(2),
            Duration::from_secs(50),
        )
        .expect("prompts queued");
        let deadline = std::time::Instant::now() + Duration::from_secs(150);
        while face.idle_for() < Duration::from_secs(8) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let samples = face.take_samples();
        let output_text = face.output_text();
        let pid = face.shadow_pid();
        let hits = gateway.hits.load(std::sync::atomic::Ordering::SeqCst);
        let task_serves = gateway
            .task_serves
            .load(std::sync::atomic::Ordering::SeqCst);
        let last_body = gateway.last_body.lock().expect("body lock").clone();
        face.shutdown().await.expect("shutdown");
        // Autopsy artifact: the pty text plus the phase summary land whether
        // the assertions below pass or not.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/profile");
        std::fs::create_dir_all(&dir).expect("profile dir");
        std::fs::write(
            dir.join("interactive-smoke-debug.txt"),
            format!(
                "--- pty output tail ---\n{output_text}\n--- samples: {} hits: {hits} task_serves: {task_serves} ---\n--- last body (first 2000) ---\n{}",
                samples.len(),
                last_body.get(..2000).unwrap_or(&last_body)
            ),
        )
        .expect("debug dump");
        assert!(
            !crate::sampler::proc_exists(pid),
            "the TUI process was reaped"
        );
        assert!(!samples.is_empty(), "samples collected");
        assert!(
            samples.iter().any(|sample| sample.phase == Phase::Turn),
            "task-active samples exist"
        );
        assert!(
            samples.iter().any(|sample| sample.phase == Phase::Idle),
            "idle samples exist"
        );
    }
}
