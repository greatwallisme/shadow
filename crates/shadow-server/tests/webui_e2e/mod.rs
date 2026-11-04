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

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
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

impl Drop for ProfileDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A live headless browser with one attached page target.
///
/// Dropping it kills the browser and removes its profile directory, so a
/// failed assertion cannot leave a process or a temp dir behind.
pub struct Browser {
    child: Child,
    _profile: ProfileDir,
    ws: Ws,
    session_id: String,
    next_id: u64,
    errors: Vec<String>,
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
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
        let binary = browser_binary()?;
        let profile = ProfileDir(std::env::temp_dir().join(format!(
            "shadow-webui-e2e-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        )));
        tokio::fs::create_dir_all(&profile.0)
            .await
            .map_err(|e| format!("create profile dir: {e}"))?;

        let child = Command::new(&binary)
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
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn browser: {e}"))?;

        let port = wait_for_devtools_port(&profile.0).await?;
        let ws_url = browser_ws_url(port).await?;
        let (ws, _) = tokio_tungstenite::connect_async(&ws_url)
            .await
            .map_err(|e| format!("connect CDP: {e}"))?;

        let mut browser = Self {
            child,
            _profile: profile,
            ws,
            session_id: String::new(),
            next_id: 0,
            errors: Vec::new(),
        };
        browser.attach_target().await?;
        Ok(browser)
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
                return Err(format!(
                    "wait_for timed out after {timeout:?}: {expression}"
                ));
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
        self.ws
            .send(Message::Text(message.to_string().into()))
            .await
            .map_err(|e| format!("send {method}: {e}"))?;

        let mut budget = 2000_u32;
        loop {
            if budget == 0 {
                return Err(format!("no reply to {method}"));
            }
            budget -= 1;
            let Some(frame) = self.ws.next().await else {
                return Err(format!("CDP socket closed while awaiting {method}"));
            };
            let Message::Text(text) = frame.map_err(|e| format!("recv {method}: {e}"))? else {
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
