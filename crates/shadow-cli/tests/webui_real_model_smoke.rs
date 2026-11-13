//! Real-model smoke: one conversation through the real `shadow serve` binary
//! and a real browser, with the REAL configured provider.
//!
//! Not a default gate — it spends provider tokens and needs `.shadow.local/`
//! credentials, so it only runs when `SHADOW_REAL_MODEL_SMOKE=1` is set. The
//! scripted layers (`webui_e2e`, `markdown_e2e`) cover the same surfaces on
//! every commit; this one answers the different question: does the ASSEMBLY
//! still produce a page a browser can use against a real model, and do the
//! interaction faces (tool duration, task card, foreground and background
//! subagents, subagent run content) actually appear on live traffic?
//!
//! ```text
//! SHADOW_REAL_MODEL_SMOKE=1 cargo test -p shadow-cli --test webui_real_model_smoke -- --nocapture
//! ```

#[path = "../../shadow-server/tests/webui_e2e/mod.rs"]
#[allow(
    dead_code,
    reason = "the shared harness covers both layers; this one exercises only launch/navigate/evaluate"
)]
mod webui_e2e;

use std::io::{BufRead as _, BufReader};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use webui_e2e::Browser;

/// A serve child process killed on drop, so a failed assertion leaks nothing.
struct ServeChild(Option<Child>);

impl Drop for ServeChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

/// A free port, taken by binding and immediately released.
fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("free port")
        .port()
}

/// The page probe: every surface this smoke exists for, as one JSON value.
const PROBE: &str = "JSON.stringify({\
   turns: Array.from(document.querySelectorAll('#transcript > section')).map(function (s) {\
     return {\
       id: s.getAttribute('data-turn-id'),\
       state: s.getAttribute('data-state'),\
       text: s.textContent.slice(0, 200)\
     };\
   }),\
   userRows: Array.from(document.querySelectorAll('.user-row')).map(function (n) { return n.textContent; }),\
   toolCards: Array.from(document.querySelectorAll('.tool-card')).map(function (c) {\
     var status = c.querySelector('.tool-card-status');\
     return {\
       badge: (c.querySelector('.tool-badge') || {}).textContent || '',\
       summary: (c.querySelector('.tool-card-summary') || {}).textContent || '',\
       status: status === null ? '' : status.textContent,\
       statusClass: status === null ? '' : status.className,\
       body: (c.querySelector('.tool-card-result') || {}).textContent || ''\
     };\
   }),\
   subagents: Array.from(document.querySelectorAll('.subagent')).map(function (n) {\
     return {\
       name: (n.querySelector('.subagent-name') || {}).textContent || '',\
       meta: (n.querySelector('.subagent-meta') || {}).textContent || '',\
       status: (n.querySelector('.subagent-status') || {}).textContent || '',\
       lines: Array.from(n.querySelectorAll('.subagent-line')).map(function (l) { return l.textContent; }),\
       hidden: (n.querySelector('.subagent-body') || { hidden: true }).hidden\
     };\
   }),\
   delegations: Array.from(document.querySelectorAll('#delegations .delegation-row')).map(function (n) {\
     return {\
       name: (n.querySelector('.delegation-name') || {}).textContent || '',\
       meta: (n.querySelector('.delegation-meta') || {}).textContent || ''\
     };\
   }),\
   delegationsHidden: (document.getElementById('delegations') || { hidden: true }).hidden,\
   context: (document.getElementById('context-text') || {}).textContent || '',\
   cachePills: Array.from(document.querySelectorAll('.turn-tail-pill')).map(function (p) { return p.textContent; }),\
   conn: (document.getElementById('conn-state') || {}).textContent || ''\
 })";

fn probe(browser: &mut Browser, rt: &tokio::runtime::Runtime) -> serde_json::Value {
    let value = rt.block_on(browser.evaluate(PROBE)).expect("page probe");
    serde_json::from_str(value.as_str().unwrap_or("{}")).expect("probe json")
}

/// Waits until the newest turn is settled and the page has stopped changing.
fn wait_settled(browser: &mut Browser, rt: &tokio::runtime::Runtime, timeout: Duration) {
    rt.block_on(async {
        let deadline = Instant::now() + timeout;
        let mut last = String::new();
        let mut stable = Instant::now();
        while Instant::now() < deadline {
            let value = browser.evaluate(PROBE).await.unwrap_or_default();
            let now = value.as_str().unwrap_or("").to_owned();
            let settled = now.matches("\"state\":\"settled\"").count();
            let running = now.matches("\"state\":\"running\"").count();
            if settled > 0 && running == 0 && now == last {
                if stable.elapsed() >= Duration::from_secs(3) {
                    return;
                }
            } else {
                stable = Instant::now();
            }
            last = now;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
}

fn submit(browser: &mut Browser, rt: &tokio::runtime::Runtime, prompt: &str) {
    let js = format!(
        "(() => {{ const box = document.querySelector('#message'); box.focus(); \
         box.value = {prompt:?}; box.dispatchEvent(new Event('input', {{ bubbles: true }})); \
         document.querySelector('#composer').requestSubmit(); return 'submitted'; }})()"
    );
    rt.block_on(browser.evaluate(&js)).expect("submit");
}

fn enabled() -> bool {
    std::env::var("SHADOW_REAL_MODEL_SMOKE").is_ok_and(|value| value == "1")
}

#[test]
fn test_real_model_smoke_covers_the_interaction_faces() {
    if !enabled() {
        // Not a skip that pretends to pass: the surface simply is not under
        // test without credentials, and the printed reason says exactly why.
        eprintln!(
            "real-model smoke disabled: set SHADOW_REAL_MODEL_SMOKE=1 to run it \
             (needs .shadow.local/ credentials and spends provider tokens)"
        );
        return;
    }
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));

    // The REPO ROOT, not a temp dir: this is where the real provider config
    // lives (`.shadow.local/shadow.toml`). A temp dir would fall back to "no
    // API key" and prove nothing.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .expect("repo root")
        .to_path_buf();

    let port = free_port();
    let addr = format!("127.0.0.1:{port}");
    let mut command = Command::new(env!("CARGO_BIN_EXE_shadow"));
    // Same parent-death discipline: a SIGKILLed test binary runs no `Drop`.
    shadow_testkit::die_with_parent(&mut command);
    let mut child = command
        .arg("serve")
        .arg("--addr")
        .arg(&addr)
        .current_dir(&root)
        .env("SHADOW_SERVE_TOKEN", "real-model-token")
        .env_remove("SHADOW_SESSION_ID")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("shadow serve spawns");

    let stdout = child.stdout.take().expect("stdout");
    let mut lines = BufReader::new(stdout).lines();
    let deadline = Instant::now() + Duration::from_mins(1);
    let mut ready = false;
    while Instant::now() < deadline {
        let Some(Ok(line)) = lines.next() else { break };
        eprintln!("serve: {line}");
        if line.contains("shadow: serving on") {
            ready = true;
            break;
        }
    }
    let serve = ServeChild(Some(child));
    assert!(ready, "serve never announced its listening address");

    let rt = runtime();
    let origin = format!("http://{addr}");
    let mut browser = rt
        .block_on(async {
            let mut browser = Browser::launch().await?;
            browser.set_viewport(1440, 1000).await?;
            browser
                .navigate(&format!("{origin}/?token=real-model-token"))
                .await?;
            browser
                .wait_for(
                    "!!document.querySelector('#message')",
                    Duration::from_secs(30),
                )
                .await?;
            browser
                .wait_for(
                    "!document.querySelector('#conn-state').classList.contains('disconnected')",
                    Duration::from_secs(30),
                )
                .await?;
            Ok::<_, String>(browser)
        })
        .expect("open the real binary's page");

    // Let the startup replay settle before submitting: a submit racing the
    // replay would exercise the adoption path instead of the steady state.
    rt.block_on(async { tokio::time::sleep(Duration::from_millis(2500)).await });

    // ONE prompt that forces the four surfaces in one turn: a shell command
    // (duration display), a foreground delegation (task card + subagent row
    // + run content), and a background delegation.
    submit(
        &mut browser,
        &rt,
        "Do exactly these three things, in order, with no extra work: \
         (1) run the shell command `sleep 0.3` via bash; \
         (2) call the task tool once with agent omitted (default agent) and prompt \
         'Answer with the single word PONG and nothing else' — wait for its result; \
         (3) call the task tool once more with background set to true and prompt \
         'Run the bash command sleep 10, then answer OK'. \
         Then reply with one short line saying which of the three you did.",
    );
    // The background band is fed by the server's poll, not by a frame of the
    // child's own (a detached child's start record never reaches a client), so
    // it is asserted WHILE the child is alive: the prompt above makes that
    // window ten seconds long on purpose. Polling for it is the only honest
    // way to test a surface whose whole point is "shows up while running".
    let band = wait_for_live_band(&mut browser, &rt);
    wait_settled(&mut browser, &rt, Duration::from_mins(5));

    let page = probe(&mut browser, &rt);
    eprintln!(
        "SMOKE PAGE: {}",
        serde_json::to_string_pretty(&page).unwrap_or_default()
    );
    assert_interaction_faces(&page);

    assert_live_band(&band);
    let errors = browser.console_errors();
    assert!(
        errors.is_empty(),
        "the real page logged errors: {errors:#?}"
    );

    let png = rt.block_on(browser.screenshot_png()).expect("screenshot");
    let out = std::env::temp_dir().join("shadow-real-model-smoke.png");
    std::fs::write(&out, &png).expect("write screenshot");
    eprintln!("screenshot: {} ({} bytes)", out.display(), png.len());

    drop(serve);
}

/// The five interaction surfaces this smoke exists for, asserted against one
/// page probe. Split out so the setup (process, browser, turn) and the
/// judgements stay readable — the two have nothing to share.
fn assert_interaction_faces(page: &serde_json::Value) {
    assert!(
        !page["conn"].as_str().unwrap_or("").is_empty(),
        "the page stays connected: {page}"
    );
    let user_rows = page["userRows"].as_array().cloned().unwrap_or_default();
    assert!(
        user_rows
            .iter()
            .filter_map(|row| row.as_str())
            .any(|text| text.contains("Do exactly these three things")),
        "the operator's prompt is on the timeline (and survives the turn): {page}"
    );

    let cards = page["toolCards"].as_array().cloned().unwrap_or_default();
    assert!(!cards.is_empty(), "the turn produced tool cards: {page}");

    // (a) TOOL DURATION: a finished card shows its measured time, not just ok.
    let with_duration = cards.iter().any(|card| {
        card["status"].as_str().unwrap_or("").contains("·")
            && card["status"].as_str().unwrap_or("").contains("ms")
            || card["status"].as_str().unwrap_or("").contains('s')
    });
    assert!(
        with_duration,
        "a finished tool card shows its duration (the TUI's head-row tail): {page}"
    );

    // (b) TASK CARD: a `task` badge exists and its summary is a display
    // identity, never the raw argument JSON.
    let task_cards: Vec<&serde_json::Value> = cards
        .iter()
        .filter(|card| card["badge"].as_str() == Some("task"))
        .collect();
    assert!(
        !task_cards.is_empty(),
        "the foreground delegation produced a task card: {page}"
    );
    for card in &task_cards {
        let summary = card["summary"].as_str().unwrap_or("");
        assert!(
            !summary.contains("{\"") && !summary.contains("\"prompt\""),
            "the task card shows a display identity, not the argument JSON: {page}"
        );
    }
    assert!(
        task_cards.iter().any(
            |card| card["summary"].as_str().unwrap_or("").contains("后台")
                || card["summary"]
                    .as_str()
                    .unwrap_or("")
                    .contains("background")
        ),
        "the detached delegation is marked as running in the background: {page}"
    );

    // (c) SUBAGENT ROW + (d) ITS RUN CONTENT.
    let subagents = page["subagents"].as_array().cloned().unwrap_or_default();
    assert!(
        !subagents.is_empty(),
        "a delegation is a subagent row (TUI §3.11): {page}"
    );
    let with_content = subagents.iter().any(|row| {
        row["lines"]
            .as_array()
            .is_some_and(|lines| !lines.is_empty())
    });
    assert!(
        with_content,
        "the subagent row carries the child's own run content (TUI contract 213): {page}"
    );

    // (f) TURN TAIL: the cache-hit metric (the repo's core invariant) is on
    // screen.
    let pills = page["cachePills"].as_array().cloned().unwrap_or_default();
    assert!(
        pills
            .iter()
            .any(|pill| pill.as_str().unwrap_or("").contains('%')),
        "the turn tail shows the cache-hit rate: {page}"
    );
}

/// Polls the page until the background band shows a live delegation, then
/// returns those rows (empty after the timeout, which the caller asserts on).
///
/// A detached child's start record never reaches a client — the live channel
/// is re-armed per tool segment — so this can ONLY come from the server's
/// poll. Asserting it while the child runs is the point: a band that appears
/// only after everything finished would be indistinguishable from a log.
fn wait_for_live_band(browser: &mut Browser, rt: &tokio::runtime::Runtime) -> serde_json::Value {
    rt.block_on(async {
        let deadline = Instant::now() + Duration::from_mins(2);
        while Instant::now() < deadline {
            let probe = browser
                .evaluate(
                    "JSON.stringify(Array.from(document.querySelectorAll('#delegations .delegation-row'))\
                       .map(function (n) { return {\
                         name: (n.querySelector('.delegation-name') || {}).textContent || '',\
                         meta: (n.querySelector('.delegation-meta') || {}).textContent || ''\
                       }; }))",
                )
                .await
                .expect("band probe");
            let rows: serde_json::Value =
                serde_json::from_str(probe.as_str().unwrap_or("[]")).unwrap_or_default();
            if rows.as_array().is_some_and(|list| !list.is_empty()) {
                return rows;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        serde_json::Value::Array(Vec::new())
    })
}

/// What a live band row must carry: the agent's name and how long it has run.
fn assert_live_band(band: &serde_json::Value) {
    eprintln!("BACKGROUND BAND (live): {band}");
    let rows = band.as_array().cloned().unwrap_or_default();
    assert!(
        !rows.is_empty(),
        "a detached delegation shows on the background band while it runs \
         (its own start frame never reaches a client, so this can only come \
         from the server's poll): {band}"
    );
    assert!(
        !rows[0]["name"].as_str().unwrap_or("").is_empty(),
        "the band row names the agent: {band}"
    );
    assert!(
        rows[0]["meta"]
            .as_str()
            .unwrap_or("")
            .chars()
            .any(|ch| ch.is_ascii_digit()),
        "the band row shows how long it has been running: {band}"
    );
}
