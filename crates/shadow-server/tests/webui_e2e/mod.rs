//! Browser-side harness for the Web UI end-to-end tests.
//!
//! The repo forbids npm dependencies, so this drives a real Chromium through
//! the DevTools Protocol over a plain WebSocket — no playwright, no Node.
//!
//! This file is shared verbatim by two test layers (`#[path]`-included):
//!
//! - `crates/shadow-server/tests/webui_e2e.rs` — in-process axum router over
//!   the scripted provider (fast, runs on every commit);
//! - `crates/shadow-cli/tests/webui_smoke.rs` — the real `shadow serve`
//!   binary (covers the CLI assembly).
//!
//! Each consumer declares the module with a reason-carrying `dead_code`
//! allowance: the two layers exercise different subsets of this surface, so
//! neither one alone uses all of it.
//!
//! A missing browser is a **hard failure**, never a silent pass: the surface
//! this harness guards (a blank page, a console error, a layout collapse)
//! exists only in a browser, so "no browser here" would otherwise be
//! indistinguishable from "the page is fine".

use std::collections::VecDeque;
use std::io::{BufRead as _, BufReader};
#[cfg(unix)]
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use futures::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// Environment variable naming the browser binary. Defaults to `chromium`.
pub const BROWSER_ENV: &str = "SHADOW_WEBUI_BROWSER";

/// How long a fresh page gets to reach `document.readyState === "complete"`.
const NAVIGATE_TIMEOUT: Duration = Duration::from_secs(30);

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The browser binary this machine will use.
///
/// A missing browser is a **hard failure**, not a skip: the surface these
/// gates guard (a blank page, a console error, a layout collapse) exists only
/// in a browser, so silently passing would make "no browser here" look
/// identical to "the page is fine". CI images and dev machines carry
/// `chromium`; `SHADOW_WEBUI_BROWSER` points at a different binary.
///
/// # Errors
///
/// Returns the actionable message a caller turns into an assertion.
pub fn browser_binary() -> Result<PathBuf, String> {
    let candidate =
        std::env::var_os(BROWSER_ENV).map_or_else(|| PathBuf::from("chromium"), PathBuf::from);
    let ok = Command::new(&candidate)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if ok {
        Ok(candidate)
    } else {
        Err(format!(
            "no browser: install chromium or point {BROWSER_ENV} at one \
             (these gates cannot run without a real page)"
        ))
    }
}

/// A profile directory removed on drop, so a failing test leaks no temp dir.
struct ProfileDir(PathBuf);

/// How many times reclaiming a profile directory is retried, and the delay
/// between attempts.
///
/// Chromium's helper processes (the crashpad handler writes into `Default`)
/// outlive the browser by a few milliseconds, so an immediate `remove_dir_all`
/// fails with "Directory not empty" even after the browser was killed and
/// reaped: measured 2 of 5 launches left `Default` behind without a retry. The
/// delay is bounded so a wedged helper cannot hang a test binary, and the
/// budget (20 × 50 ms = 1 s) covers the observed lag by an order of magnitude.
const PROFILE_RECLAIM_ATTEMPTS: usize = 20;
const PROFILE_RECLAIM_DELAY: Duration = Duration::from_millis(50);

/// A profile directory older than this cannot belong to a live test run.
///
/// Every run creates its directory at launch, so age — not process id — is
/// the safe criterion: a run that is still working has a fresh directory.
const STALE_PROFILE_AGE: Duration = Duration::from_hours(1);

/// The prefix every profile directory this harness creates carries.
pub const PROFILE_PREFIX: &str = "shadow-webui-e2e-";

/// Reclaims profile directories under `root` whose age is at least `max_age`,
/// and returns how many were removed.
///
/// Two conditions, both load-bearing, and BOTH must gate every destructive
/// action: only this harness's prefix is touched (a `tmp` directory is shared
/// with everything else on the machine), and only directories older than
/// `max_age` are touched (a concurrently running test binary owns a fresh one).
/// Taking the age as a parameter is what lets a test witness the age gate
/// instead of trusting it.
///
/// The kill pairs with the removal for a reason that makes the age gate matter
/// MORE, not less: a stale directory's browser may still be running (that is
/// precisely why the removal fails), so killing by path is the other half of
/// the reclaim. Outside the gate that same call reaches a live test run's own
/// browser and SIGKILLs it mid-test — the directory is fresh, its owner is
/// alive, and nothing about naming the path authorizes the kill.
pub fn reclaim_profile_residue(root: &std::path::Path, max_age: Duration) -> usize {
    let mut removed = 0;
    let Ok(entries) = std::fs::read_dir(root) else {
        return removed;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !name.starts_with(PROFILE_PREFIX) {
            continue;
        }
        let Ok(modified) = entry.metadata().and_then(|meta| meta.modified()) else {
            continue;
        };
        if !modified.elapsed().is_ok_and(|age| age >= max_age) {
            // Fresh: a concurrently running test owns this profile, and its
            // browser is doing real work. Deleting OR killing would corrupt a
            // live run, so neither happens.
            continue;
        }
        // A directory whose browser outlived its run is not enough to fix by
        // deleting: the helpers keep writing into it, so the removal below
        // can fail and the orphan keeps burning CPU across runs. Killing the
        // processes that still name the directory is the other half. Inside
        // the gate, the owner is by definition gone.
        let _ = shadow_testkit::terminate_processes_naming(&entry.path());
        if std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Reclaims profile directories left behind by earlier runs.
///
/// The bounded retry below loses the race whenever a helper outlives the
/// window, and residue that is never revisited grows without bound: 13,528
/// directories (474 MB of a 2 GB `tmpfs`) had accumulated before this sweep
/// existed, which turns an unrelated test's `tmp` write into a failure. Run
/// once per test binary, because the directory listing is not cheap.
fn reclaim_stale_profiles() {
    static SWEEP: std::sync::Once = std::sync::Once::new();
    SWEEP.call_once(|| {
        reclaim_profile_residue(&std::env::temp_dir(), STALE_PROFILE_AGE);
    });
}

/// True when the directory no longer exists.
fn reclaim(path: &std::path::Path) -> bool {
    match std::fs::remove_dir_all(path) {
        Ok(()) => true,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

impl Drop for ProfileDir {
    fn drop(&mut self) {
        for attempt in 1..=PROFILE_RECLAIM_ATTEMPTS {
            if reclaim(&self.0) {
                return;
            }
            if attempt < PROFILE_RECLAIM_ATTEMPTS {
                std::thread::sleep(PROFILE_RECLAIM_DELAY);
            }
            // Out of attempts: `reclaim_stale_profiles` picks this up on a
            // later run instead of the directory leaking forever.
        }
    }
}

/// The last lines the browser itself printed, kept bounded.
type StderrTail = Arc<Mutex<VecDeque<String>>>;

/// How many lines of browser stderr a failure message carries.
const STDERR_TAIL_LINES: usize = 40;

/// Reads a browser's stderr into the shared tail for the life of the pipe.
///
/// The pipe must be drained continuously: a full pipe would block the browser
/// on its next write.
fn drain_stderr(pipe: std::process::ChildStderr) -> StderrTail {
    let tail = StderrTail::default();
    let sink = Arc::clone(&tail);
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            let Ok(line) = line else { break };
            let Ok(mut tail) = sink.lock() else { break };
            if tail.len() >= STDERR_TAIL_LINES {
                tail.pop_front();
            }
            tail.push_back(line);
        }
    });
    tail
}

fn stderr_tail_text(tail: &StderrTail) -> String {
    tail.lock().ok().map_or_else(
        || "unavailable".to_owned(),
        |lines| {
            if lines.is_empty() {
                "empty".to_owned()
            } else {
                lines.iter().cloned().collect::<Vec<_>>().join(" | ")
            }
        },
    )
}

fn child_state(child: &mut Child) -> String {
    match child.try_wait() {
        Ok(Some(status)) => format!("browser exited: {status}"),
        Ok(None) => "browser still running".to_owned(),
        Err(error) => format!("browser status unavailable: {error}"),
    }
}

/// Kills a browser and everything it forked, then reaps the direct child.
///
/// A direct-child kill is not enough: Chromium forks a zygote plus helper
/// processes, and those keep writing into the profile directory after their
/// parent is SIGKILLed (measured: 543 of 2,050 profiles survived a bounded
/// reclaim retry across 25 runs). Each browser therefore leads its own process
/// group and is killed through the single-source group kill.
fn terminate(child: &mut Child) {
    // The child was spawned with `process_group(0)`, so its pid IS its group
    // id and one call reaches the zygote and every helper it forked.
    shadow_protocol::process::kill_process_group_tree(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

/// A live headless browser with one attached page target.
///
/// Dropping it kills the browser and removes its profile directory, so a
/// failed assertion cannot leave a process or a temp dir behind.
pub struct Browser {
    child: Child,
    profile: ProfileDir,
    stderr_tail: StderrTail,
    ws: Ws,
    session_id: String,
    next_id: u64,
    errors: Vec<String>,
}

impl Drop for Browser {
    fn drop(&mut self) {
        terminate(&mut self.child);
    }
}

impl Browser {
    /// Launches a headless browser with one page attached and script enabled.
    ///
    /// # Errors
    ///
    /// Returns a human-readable reason when no browser exists, the process
    /// will not start, its DevTools endpoint never appears, or the initial
    /// target cannot attach.
    pub async fn launch() -> Result<Self, String> {
        reclaim_stale_profiles();
        let binary = browser_binary()?;
        let profile = ProfileDir(std::env::temp_dir().join(format!(
            "{PROFILE_PREFIX}{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        )));
        tokio::fs::create_dir_all(&profile.0)
            .await
            .map_err(|e| format!("create profile dir: {e}"))?;
        // The browser also names temp entries of its OWN choosing in `$TMPDIR`
        // (one `org.chromium.Chromium.*` singleton directory per launch,
        // holding a `SingletonSocket`). Those names are outside this repo's
        // `{family}-p{pid}-{seq}` convention, so a name-based sweep cannot tell
        // them apart from anything else sharing `tmp` — and the browser only
        // removes them on its own orderly exit, which a `SIGKILL`ed owner never
        // reaches. Measured 2026-11-13: 608 such directories accumulated in
        // `/tmp`, and a single e2e test added 28. Pointing the child's temp root
        // inside the profile directory puts them under the same guard that
        // already reclaims the profile.
        let tmp = profile.0.join("tmp");
        tokio::fs::create_dir_all(&tmp)
            .await
            .map_err(|e| format!("create profile tmp dir: {e}"))?;

        let mut command = Command::new(&binary);
        // Lead its own process group so `terminate` can reach the zygote and
        // helper processes a direct-child kill leaves behind.
        #[cfg(unix)]
        command.process_group(0);
        // The group kill only answers "how do I kill the tree"; it needs a
        // living process to run. When the test binary is SIGKILLed (OOM, a
        // harness timeout, SIGPIPE) `Drop` never runs and the whole tree
        // survives as PPID-1 orphans. The parent-death signal covers exactly
        // that case.
        shadow_testkit::die_with_parent(&mut command);
        // All three spellings, because the names differ per platform and an
        // unset one silently falls back to the shared root this exists to
        // avoid.
        command
            .env("TMPDIR", &tmp)
            .env("TMP", &tmp)
            .env("TEMP", &tmp);
        command
            .arg("--headless=new")
            .arg("--no-sandbox")
            .arg("--disable-gpu")
            .arg("--disable-dev-shm-usage")
            // Deterministic rasterization, measured not assumed. Without it, a
            // capture can land mid-repaint and differ from byte-identical
            // neighbours in a handful of ±1-channel antialiased pixels (the
            // search field's rounded left edge, the session row, the composer
            // card) — a difference that names no defect but turns the zero
            // tolerance gate red.
            .arg("--disable-partial-raster")
            // Port 0 asks the browser to choose one and publish it in
            // DevToolsActivePort — no fixed port, so parallel test processes
            // cannot collide.
            .arg("--remote-debugging-port=0")
            .arg("--remote-allow-origins=*")
            .arg(format!("--user-data-dir={}", profile.0.display()))
            .arg("about:blank")
            .stdout(Stdio::null())
            // The browser's own words are the only evidence a CDP connection
            // reset can be attributed with; /dev/null would leave "connection
            // reset by peer" naming no cause at all.
            .stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => return Err(format!("spawn browser: {error}")),
        };
        let stderr_tail = child
            .stderr
            .take()
            .map_or_else(StderrTail::default, drain_stderr);

        let started = async {
            let port = wait_for_devtools_port(&profile.0).await?;
            let ws_url = browser_ws_url(port).await?;
            let (ws, _) = tokio_tungstenite::connect_async(&ws_url)
                .await
                .map_err(|e| format!("connect CDP: {e}"))?;
            Ok::<_, String>(ws)
        }
        .await;
        let ws = match started {
            Ok(ws) => ws,
            Err(error) => {
                // A browser that never became usable must not outlive the
                // attempt: the old `?` left it running with nothing holding a
                // handle to it.
                let message = format!(
                    "{error} ({}; browser stderr: {})",
                    child_state(&mut child),
                    stderr_tail_text(&stderr_tail)
                );
                terminate(&mut child);
                return Err(message);
            }
        };

        let mut browser = Self {
            child,
            profile,
            stderr_tail,
            ws,
            session_id: String::new(),
            next_id: 0,
            errors: Vec::new(),
        };
        match browser.attach_target().await {
            Ok(()) => Ok(browser),
            Err(error) => Err(browser.diagnose(&error)),
        }
    }

    /// Completes a failure message with what the browser actually did.
    ///
    /// A bare CDP error hides whether the browser crashed, was killed, or is
    /// still alive but wedged; its exit status and last stderr lines say
    /// which.
    fn diagnose(&mut self, context: &str) -> String {
        format!(
            "{context} ({}; browser stderr: {})",
            child_state(&mut self.child),
            stderr_tail_text(&self.stderr_tail)
        )
    }

    /// The profile directory this browser writes into.
    ///
    /// Exposed so a test can assert the directory is reclaimed and that no
    /// process still names it — the residue leak this harness had grew to
    /// 13,528 directories (474 MB of a 2 GB `tmpfs`) before anything could
    /// observe it.
    #[must_use]
    pub fn profile_path(&self) -> &std::path::Path {
        &self.profile.0
    }

    /// The private temp root handed to the browser as its temp directory.
    ///
    /// The browser names its own singleton directory in here. Exposed so a
    /// witness can check the entries landed inside the profile rather than in
    /// the shared `tmp`, and that they vanish with the profile on release.
    #[must_use]
    pub fn profile_tmp_path(&self) -> std::path::PathBuf {
        self.profile.0.join("tmp")
    }

    async fn attach_target(&mut self) -> Result<(), String> {
        let created = self
            .call(None, "Target.createTarget", json!({ "url": "about:blank" }))
            .await?;
        let target_id = created["targetId"]
            .as_str()
            .ok_or("Target.createTarget returned no targetId")?
            .to_owned();
        let attached = self
            .call(
                None,
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await?;
        let session_id = attached["sessionId"]
            .as_str()
            .ok_or("Target.attachToTarget returned no sessionId")?
            .to_owned();
        self.session_id = session_id;
        // Page events (load, lifecycle) and Runtime console/exception events
        // must be enabled before navigation, or the earliest page errors are
        // lost.
        self.call_session("Page.enable", json!({})).await?;
        self.call_session("Runtime.enable", json!({})).await?;
        self.call_session("Log.enable", json!({})).await?;
        Ok(())
    }

    /// Navigates and waits for `load`.
    ///
    /// A WebSocket upgrade alone is not readiness — the page has to finish
    /// loading. (The reference project's postmortem 0003 is exactly this
    /// mistake: "HTTP 200 is not application readiness".)
    ///
    /// # Errors
    ///
    /// Returns the CDP error, or a timeout when the page never reaches
    /// `document.readyState === "complete"`.
    pub async fn navigate(&mut self, url: &str) -> Result<(), String> {
        self.call_session("Page.navigate", json!({ "url": url }))
            .await?;
        // `readyState` alone is not a navigation commit: the document we just
        // navigated AWAY from (the initial about:blank) is already
        // "complete", so polling only that reads the old page and every
        // assertion then measures a blank document.
        //
        // The check asks the page to state the fact itself
        // (`document.URL.indexOf(...) === 0 && readyState === 'complete'`)
        // rather than comparing two Strings over JSON: `wait_for` treats only
        // a real `true` as success, so a truthy string would never satisfy it.
        let landed = format!(
            "location.href.indexOf({}) === 0 && document.readyState === 'complete'",
            json!(url)
        );
        // On timeout, report what the page actually said — a bare "timed
        // out" hides whether navigation committed or the server died.
        match self.wait_for(&landed, NAVIGATE_TIMEOUT).await {
            Ok(()) => Ok(()),
            Err(timeout) => {
                let state = self
                    .evaluate("JSON.stringify({href: location.href, ready: document.readyState})")
                    .await
                    .unwrap_or(Value::Null);
                Err(format!("{timeout}; page state: {state}"))
            }
        }
    }

    /// Evaluates an expression and returns its JSON value.
    ///
    /// # Errors
    ///
    /// Returns the CDP error, or the page's own exception text when the
    /// expression threw — a thrown expression must never read as `null`.
    pub async fn evaluate(&mut self, expression: &str) -> Result<Value, String> {
        let result = self
            .call_session(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                }),
            )
            .await?;
        if let Some(details) = result.get("exceptionDetails") {
            let text = details
                .pointer("/exception/description")
                .and_then(Value::as_str)
                .or_else(|| details.get("text").and_then(Value::as_str))
                .unwrap_or("expression threw")
                .to_owned();
            return Err(format!("page exception: {text}"));
        }
        Ok(result
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    /// Polls `expression` until it evaluates to `true`.
    ///
    /// # Errors
    ///
    /// The timeout error names the expression, so a failed wait says what it
    /// was waiting for instead of only "timed out".
    pub async fn wait_for(&mut self, expression: &str, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        loop {
            if self.evaluate(expression).await? == Value::Bool(true) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(self.diagnose(&format!(
                    "wait_for timed out after {timeout:?}: {expression}"
                )));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Captures a PNG of the current viewport, frozen to a deterministic frame.
    ///
    /// Two things on a live page are outside any layout under test, and both
    /// were measured to move the capture between otherwise identical runs:
    ///
    /// * **the text caret** — `#message` carries `autofocus`, so the field has
    ///   focus and Chromium blinks its caret at ~530ms. The committed baseline
    ///   was captured in the *lit* phase, so every run that landed in the dark
    ///   phase differed by exactly the caret's 20 pixels (x=318, y=802..821).
    ///   That is the flake this gate used to report under load — the load
    ///   itself never mattered, only which phase the capture fell in.
    /// * **web fonts still arriving** — a capture taken before
    ///   `document.fonts.ready` can rasterize a fallback face.
    ///
    /// So: hide the caret, wait for the fonts, then let two frames pass so the
    /// whole page is painted before the shot. `caret-color` is the only
    /// property touched — it is not layout, and `#message:focus-visible` keeps
    /// its border, so the focus ring still reaches the baseline exactly as the
    /// shipped page draws it. Ten separate browser processes under load
    /// produced byte-identical captures after this.
    ///
    /// # Errors
    ///
    /// Returns the CDP error, or a decode error when the payload is not
    /// base64 (a protocol violation, never a normal path).
    pub async fn screenshot_png(&mut self) -> Result<Vec<u8>, String> {
        self.settle_for_capture().await?;
        let result = self
            .call_session(
                "Page.captureScreenshot",
                json!({ "format": "png", "captureBeyondViewport": false }),
            )
            .await?;
        let data = result
            .get("data")
            .and_then(Value::as_str)
            .ok_or("captureScreenshot returned no data")?;
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| format!("screenshot base64: {e}"))
    }

    /// Removes the two sources of capture-to-capture drift a live page has.
    ///
    /// Idempotent: the injected stylesheet is guarded by a marker id, so a
    /// test that snapshots several times does not stack stylesheets (and a
    /// growing `document.styleSheets` would itself be a state change).
    async fn settle_for_capture(&mut self) -> Result<(), String> {
        const FREEZE: &str = r"
            (function () {
              if (!document.getElementById('e2e-capture-freeze')) {
                var style = document.createElement('style');
                style.id = 'e2e-capture-freeze';
                // The caret is ink, not layout, and its blink phase is not a
                // property under test: hide it so a capture is a function of
                // the page alone.
                style.textContent =
                  'input, textarea, [contenteditable] { caret-color: transparent !important; }';
                document.head.appendChild(style);
              }
              return document.fonts.ready.then(function () {
                return new Promise(function (resolve) {
                  requestAnimationFrame(function () {
                    requestAnimationFrame(function () { resolve(true); });
                  });
                });
              });
            })()
        ";
        let settled = self.evaluate(FREEZE).await?;
        if settled != Value::Bool(true) {
            return Err(format!("the page never reached a settled frame: {settled}"));
        }
        Ok(())
    }

    /// Sets the viewport, so a test can assert narrow layouts.
    ///
    /// # Errors
    ///
    /// Returns the CDP error text.
    pub async fn set_viewport(&mut self, width: u32, height: u32) -> Result<(), String> {
        self.call_session(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": width,
                "height": height,
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
        )
        .await?;
        Ok(())
    }

    /// Console errors and uncaught exceptions seen so far.
    ///
    /// Every `call_session` drains the events it passes on the way to its
    /// answer, so navigation-time errors are already collected when a test
    /// asserts.
    pub fn console_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.errors)
    }

    // -- CDP plumbing -----------------------------------------------------

    async fn call_session(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let session = self.session_id.clone();
        self.call(Some(&session), method, params).await
    }

    /// One request/response round trip; drains events while waiting.
    async fn call(
        &mut self,
        session: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        let sent = self
            .ws
            .send(Message::Text(message.to_string().into()))
            .await;
        if let Err(error) = sent {
            return Err(self.diagnose(&format!("send {method}: {error}")));
        }

        let mut budget = 2000_u32;
        loop {
            if budget == 0 {
                return Err(self.diagnose(&format!("no reply to {method}")));
            }
            budget -= 1;
            let received = self.ws.next().await;
            let frame = match received {
                Some(Ok(frame)) => frame,
                Some(Err(error)) => {
                    return Err(self.diagnose(&format!("recv {method}: {error}")));
                }
                None => {
                    return Err(
                        self.diagnose(&format!("CDP socket closed while awaiting {method}"))
                    );
                }
            };
            let Message::Text(text) = frame else {
                continue;
            };
            let value: Value = match serde_json::from_str(&text) {
                Ok(value) => value,
                Err(_) => continue,
            };
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(error) = value.get("error") {
                    return Err(format!("{method} failed: {error}"));
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            self.record_event(&value);
        }
    }

    fn record_event(&mut self, value: &Value) {
        match value.get("method").and_then(Value::as_str) {
            Some("Runtime.exceptionThrown") => {
                let text = value
                    .pointer("/params/exceptionDetails/exception/description")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        value
                            .pointer("/params/exceptionDetails/text")
                            .and_then(Value::as_str)
                    })
                    .unwrap_or("uncaught exception")
                    .to_owned();
                self.errors.push(format!("exception: {text}"));
            }
            Some("Runtime.consoleAPICalled") => {
                if value.pointer("/params/type").and_then(Value::as_str) == Some("error") {
                    let text = value
                        .pointer("/params/args")
                        .and_then(Value::as_array)
                        .map(|args| {
                            args.iter()
                                .filter_map(|a| {
                                    a.get("value")
                                        .and_then(Value::as_str)
                                        .or_else(|| a.get("description").and_then(Value::as_str))
                                })
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    self.errors.push(format!("console.error: {text}"));
                }
            }
            // A failed subresource (the favicon 404 is the classic case)
            // surfaces here, not on the console.
            Some("Log.entryAdded")
                if value.pointer("/params/entry/level").and_then(Value::as_str)
                    == Some("error") =>
            {
                let text = value
                    .pointer("/params/entry/text")
                    .and_then(Value::as_str)
                    .unwrap_or("log error")
                    .to_owned();
                self.errors.push(format!("log: {text}"));
            }
            _ => {}
        }
    }
}

/// Pids whose command line still names `needle`.
///
/// Used to assert that releasing a browser left no process behind: the profile
/// path is unique per launch, so any survivor names exactly this run.
///
/// The `/proc` walk is the workspace single source (`shadow-testkit`); this
/// harness used to spell its own. Linux only; elsewhere the empty result
/// leaves the profile-directory assertion, which is stronger there (an open
/// handle blocks the deletion).
// The four test binaries that include this file exercise different subsets of
// the surface; the ones that assert on the process table use this, the others
// link it unused. Same reason-carrying allowance as the module declaration in
// each consumer.
#[allow(
    unused_imports,
    reason = "shared by four test binaries; only some assert on the process table"
)]
pub use shadow_testkit::processes_naming;

/// Waits for the browser's `DevToolsActivePort` file and returns the port.
async fn wait_for_devtools_port(profile: &std::path::Path) -> Result<u16, String> {
    let path = profile.join("DevToolsActivePort");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(text) = tokio::fs::read_to_string(&path).await
            && let Some(port) = text
                .lines()
                .next()
                .and_then(|l| l.trim().parse::<u16>().ok())
        {
            return Ok(port);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "browser never published DevToolsActivePort at {}",
                path.display()
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Reads the browser-level WebSocket URL from `/json/version`.
async fn browser_ws_url(port: u16) -> Result<String, String> {
    let body = reqwest::get(format!("http://127.0.0.1:{port}/json/version"))
        .await
        .map_err(|e| format!("GET /json/version: {e}"))?
        .text()
        .await
        .map_err(|e| format!("read /json/version: {e}"))?;
    let value: Value =
        serde_json::from_str(&body).map_err(|e| format!("parse /json/version: {e}"))?;
    value
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "no webSocketDebuggerUrl in /json/version".to_owned())
}
