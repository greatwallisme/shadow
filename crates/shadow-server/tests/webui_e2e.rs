//! Phase 0 quality gates for the Web UI, over an in-process serve router.
//!
//! Three gates, each of which must be able to fail (a gate that cannot go red
//! is not a gate):
//!
//! 1. **not blank** — an empty transcript must carry the empty state, so a
//!    first-time visitor never sees a bare page;
//! 2. **no console errors** — a page that throws or fails a subresource is
//!    not "working";
//! 3. **screenshot baseline** — the rendered page must match the committed
//!    PNG, which is how a layout collapse is caught.
//!
//! The router here is the real `shadow_server::router` over a scripted
//! provider, so the assets, the token gate and the WS face are the production
//! ones. The `shadow-cli` smoke test covers the CLI assembly on top.

#[path = "webui_e2e/mod.rs"]
mod webui_e2e;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use shadow_core::agent::ScriptedProvider;
use shadow_core::toolkit::{QuestionGate as _, ToolContext};
use shadow_protocol::question::{
    OPTIONS_MAX, QUESTIONS_MAX, QuestionOption, QuestionPayload, QuestionSpec,
};
use shadow_provider::Provider;
use shadow_rollout::SessionStore;
use shadow_server::driver::{ServeHarness, ServeRunner};
use shadow_server::{ServeState, router};
use shadow_webui::{IMMUTABLE_CACHE_CONTROL, WebAssets};
use tempfile::TempDir;
use tokio::net::TcpListener;

use webui_e2e::Browser;

/// Committed screenshot baselines. They live beside the other test fixtures
/// (`tests/fixtures/`) rather than in an out-of-tree scratch dir: the gate is
/// worthless if a fresh clone has no baseline to compare against.
fn baseline_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("webui-baseline")
}

/// One serve fixture: the router's origin plus the temp dirs that keep the
/// session store and the tool sandbox alive for the test.
struct ServeFixture {
    origin: String,
    /// The store the router serves, so a test can seed a session the history
    /// face then has to read back.
    store: Arc<SessionStore>,
    /// The session this process drives (the one `current_session_id` names).
    session_id: String,
    _store_dir: TempDir,
    _work_dir: TempDir,
}

/// Starts the real serve router on an ephemeral port.
///
/// The assembly mirrors the production shape for the faces this test guards:
/// a real `AgentHarness`, the builtin registry, a permission gate on the tool
/// context, and the same `ServeState` fields the CLI fills. Phase 0 never
/// drives a turn — the scripted provider is empty on purpose, so a turn would
/// fail loudly rather than silently stream nothing.
async fn start_serve() -> ServeFixture {
    start_serve_inner(None, None).await
}

/// The same router with a configured reasoning-effort level: the summary
/// carries it so the composer can display it read-only.
async fn start_serve_with_effort(effort: Option<String>) -> ServeFixture {
    start_serve_inner(effort, None).await
}

/// The same router with a question LIVE on the gate for the whole test.
///
/// The browser face only shows the dialog when `session_state` carries
/// `pending_question`, and that summary reads the gate's front ask — so a
/// geometry test needs a real park, not a frame injected into the page. The
/// ask task is kept on the runtime, because dropping its receiver prunes the
/// entry and the dialog would disappear before it renders.
async fn start_serve_with_parked_question(payload: QuestionPayload) -> ServeFixture {
    start_serve_inner(None, Some(payload)).await
}

async fn start_serve_inner(
    effort: Option<String>,
    parked_question: Option<QuestionPayload>,
) -> ServeFixture {
    let store_dir = TempDir::new().expect("store tempdir");
    let work_dir = TempDir::new().expect("work tempdir");
    let spill_dir = store_dir.path().join("spill");
    std::fs::create_dir_all(&spill_dir).expect("spill dir");

    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("phase0-model", Vec::new()));
    let mut context = ToolContext::new(work_dir.path().to_path_buf(), spill_dir);
    context.set_permission(Some(Arc::new(shadow_core::PolicyGate::new(
        shadow_execpolicy::PermissionModel::default(),
    ))));
    let context = Arc::new(context);
    let harness = shadow_sdk::AgentHarness::new(
        provider,
        Arc::new(shadow_core::builtin::builtin_registry()),
        &context,
    );

    let store = Arc::new(SessionStore::new(store_dir.path().to_path_buf()));
    let project_root = store_dir.path().join("proj");
    let serve_harness = ServeHarness::new(
        harness,
        Arc::clone(&store),
        None,
        false,
        &project_root,
        shadow_protocol::StartupProfile::Full,
    )
    .expect("rollout session creates");

    let questions = Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
        |_payload, _call_id| {},
    )));
    let approvals = Arc::new(shadow_core::toolkit::ParkApprovalGate::new());
    let session_pointer = serve_harness.session_pointer();
    let session_id = serve_harness.session_id();

    // A parked ask must stay LIVE: a gate entry whose receiver is dropped is
    // pruned, so the spawn is what keeps `pending_question` in the summary.
    let _parked = parked_question.map(|payload| {
        let gate = Arc::clone(&questions);
        tokio::spawn(async move {
            let _ = gate.ask("call-parked-question", &payload).await;
        })
    });

    let state = ServeState {
        auth: shadow_server::auth::TokenAuth::from_config("test-token").expect("token"),
        assets: WebAssets::embedded(),
        questions,
        approvals,
        steer: shadow_core::toolkit::QueuedPrompts::default(),
        connections: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        startup_profile: shadow_protocol::StartupProfile::Full,
        effort,
        event_seq: Arc::new(AtomicU64::new(0)),
        driver: Arc::new(ServeRunner::new(Box::new(serve_harness))),
        events: tokio::sync::broadcast::channel(256).0,
        refresh: tokio::sync::broadcast::channel(16).0,
        current_submitter: Arc::new(AtomicU64::new(0)),
        next_connection: Arc::new(AtomicU64::new(0)),
        metrics: None,
        debug: None,
        debug_level: shadow_protocol::DebugLevel::Silent,
        sessions: Some(shadow_server::SessionFace {
            store: Arc::clone(&store),
            session: session_pointer,
            workspace_root: work_dir
                .path()
                .canonicalize()
                .expect("fixture work dir canonicalizes"),
        }),
        delegation_poll: None,
        slash_catalog: Vec::new(),
        project_lock: Vec::new(),
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });
    ServeFixture {
        origin: format!("http://{addr}"),
        store,
        session_id,
        _store_dir: store_dir,
        _work_dir: work_dir,
    }
}

/// A tokio runtime for the `#[test]` bodies that must drive the browser and
/// the router without the `#[tokio::test]` macro (the browser lifetime is
/// thread-scoped, and a multi-thread runtime keeps the router serving while
/// the test thread blocks on CDP calls).
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

/// Opens the served page in a fresh browser, on the caller's runtime.
///
/// The runtime and the [`ServeFixture`] must outlive the browser: the router
/// is a spawned task on that runtime, so building a second runtime per helper
/// call would drop the server the moment the helper returned (the page then
/// lands on `chrome-error://chromewebdata/`).
fn open_page(runtime: &tokio::runtime::Runtime, fixture: &ServeFixture) -> Result<Browser, String> {
    // `?lang=en` pins the UI language so the screenshot baseline is a function
    // of the layout, not of the machine's `navigator.languages` (design spec
    // §3.18.2 — `?lang=` exists exactly for this).
    let url = format!("{}/?token=test-token&lang=en", fixture.origin);
    runtime.block_on(async {
        let mut browser = Browser::launch().await?;
        browser.set_viewport(1280, 900).await?;
        browser.navigate(&url).await?;
        Ok::<_, String>(browser)
    })
}

#[test]
fn test_webui_phase0_page_is_not_blank() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");

    let probe = rt
        .block_on(browser.evaluate(
            "JSON.stringify({\
               emptyState: !!document.querySelector('#empty-state'),\
               emptyText: (document.querySelector('#empty-state') || {}).textContent || ''\
             })",
        ))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(probe.as_str().expect("string payload")).expect("json");
    assert_eq!(
        parsed["emptyState"], true,
        "an empty transcript must carry the empty state, not a bare page: {parsed}"
    );
    assert!(
        !parsed["emptyText"].as_str().unwrap_or("").trim().is_empty(),
        "the empty state must have visible text: {parsed}"
    );
}

#[test]
fn test_webui_phase0_no_console_errors() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    // Give late-arriving resource errors (favicon, fonts) a moment to land.
    rt.block_on(async {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    });
    let errors = browser.console_errors();
    assert!(
        errors.is_empty(),
        "a console error means the page is not working: {errors:#?}"
    );
}

#[test]
fn test_webui_phase0_screenshot_matches_baseline() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    // A live serve ALWAYS has a current session, so the sidebar carries one
    // row — and without a title that row falls back to the session id, which
    // is freshly generated on every run. A baseline containing a random
    // string is not a baseline: give the row a fixed title so the comparison
    // measures layout, not entropy.
    fixture
        .store
        .append(
            &fixture.session_id,
            &shadow_protocol::Event {
                seq: 0,
                ts: chrono::Utc::now(),
                turn_id: "turn-title".to_owned(),
                kind: shadow_protocol::EventKind::SessionTitleSet {
                    title: "Phase 3 session".to_owned(),
                    source: shadow_protocol::TITLE_SOURCE_USER.to_owned(),
                },
                origin: None,
            },
        )
        .expect("title appends");
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let png = rt.block_on(browser.screenshot_png()).expect("screenshot");

    let dir = baseline_dir();
    let path = dir.join("phase0-empty-1280x900.png");
    if std::env::var_os("SHADOW_WEBUI_UPDATE_BASELINE").is_some() {
        std::fs::create_dir_all(&dir).expect("baseline dir");
        std::fs::write(&path, &png).expect("write baseline");
        return;
    }
    let expected = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "missing baseline {} ({e}); run with SHADOW_WEBUI_UPDATE_BASELINE=1 to create it",
            path.display()
        )
    });
    let (actual_img, expected_img) = (
        image::load_from_memory(&png).expect("decode actual"),
        image::load_from_memory(&expected).expect("decode baseline"),
    );
    let (actual, expected) = (actual_img.to_rgb8(), expected_img.to_rgb8());
    assert_eq!(
        (actual.width(), actual.height()),
        (expected.width(), expected.height()),
        "viewport size drifted from the baseline"
    );
    // Zero tolerance, on purpose. A percentage threshold was measured to be
    // useless here: scaling the empty-state title to 2.5× touched only 0.39%
    // of the 1.15M pixels, so a 0.5% budget would have passed a visibly
    // different page. Antialiasing is deterministic for the same font stack
    // and viewport, which is what makes an exact comparison safe.
    let mut diff = 0_usize;
    let mut first: Option<(u32, u32)> = None;
    for (index, (a, b)) in actual.pixels().zip(expected.pixels()).enumerate() {
        if a != b {
            diff += 1;
            if first.is_none() {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "canvas width is far below u32::MAX"
                )]
                let (x, y) = (
                    (index % usize::try_from(actual.width()).unwrap_or(1)) as u32,
                    (index / usize::try_from(actual.width()).unwrap_or(1)) as u32,
                );
                first = Some((x, y));
            }
        }
    }
    assert_eq!(
        diff, 0,
        "{diff} pixels differ from the baseline (first at {first:?}); \
         if this is intentional, rerun with SHADOW_WEBUI_UPDATE_BASELINE=1"
    );
}

#[test]
fn test_webui_screenshot_ignores_the_blinking_caret() {
    // The caret is the trap this gate fell into: `#message` carries
    // `autofocus`, and Chromium blinks its caret in the page's own text
    // colour, so a capture taken at a different blink phase differs by exactly
    // the caret's pixels. That failure names no defect — the page is identical
    // — yet it made the baseline red under load for a whole phase.
    //
    // The baseline test above cannot prove this on its own: it compares one
    // capture to one committed image, so a mutation that re-enables the caret
    // only goes red when the phase happens to disagree. Six captures spanning
    // several blink periods turn that into a deterministic property: they must
    // all be the same bytes.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");

    // Without a focused field there is no caret, and this test would then pass
    // while measuring nothing.
    //
    // `autofocus` is applied after parse, and a browser tab that is not the
    // active one on a loaded machine can settle it a few frames later — so
    // WAIT for the signal this assertion is about instead of sampling it once.
    // The assertion is unchanged: a page that never focuses the composer still
    // fails, now with the timeout named.
    rt.block_on(browser.wait_for(
        "(document.activeElement || {}).id === 'message'",
        std::time::Duration::from_secs(5),
    ))
    .unwrap_or_else(|error| panic!("the composer never took focus: {error}"));
    let focused = rt
        .block_on(browser.evaluate(
            "JSON.stringify({id: (document.activeElement || {}).id || '', \
               rows: document.querySelectorAll('#session-list .session-row').length})",
        ))
        .expect("evaluate");
    let focused: serde_json::Value =
        serde_json::from_str(focused.as_str().expect("string payload")).expect("json");
    assert_eq!(
        focused["id"], "message",
        "the composer must hold focus for the caret to exist at all: {focused}"
    );

    let mut frames: Vec<Vec<u8>> = Vec::new();
    for _ in 0..6 {
        frames.push(rt.block_on(browser.screenshot_png()).expect("screenshot"));
        rt.block_on(async {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        });
    }
    let first = frames.first().expect("six frames").clone();
    for (index, frame) in frames.iter().enumerate() {
        assert!(
            frame == &first,
            "capture {index} differs from capture 0: the shot still depends on \
             when it was taken (a blinking caret or an unsettled frame). \
             {} vs {} bytes",
            frame.len(),
            first.len()
        );
    }
}

#[test]
fn test_webui_phase0_assets_keep_their_cache_posture() {
    // A phase-0 gate that needs no browser: adding the empty state must not
    // disturb the asset table or the caching posture the Web UI depends on.
    let assets = WebAssets::embedded();
    assert_eq!(
        assets.get("/").expect("index").cache_control,
        "no-cache",
        "the index must revalidate so every load carries current ?v= URLs"
    );
    assert_eq!(
        assets.get("/app.js").expect("app.js").cache_control,
        IMMUTABLE_CACHE_CONTROL
    );
    assert!(
        assets
            .get("/")
            .expect("index")
            .text()
            .expect("index is text")
            .contains("id=\"empty-state\""),
        "the empty state must ship inside the embedded index"
    );
}

/// Appends one prompt and one assistant text to the fixture's session, so the
/// history face has something to read back. Returns the marker the assistant
/// text carries (the string the transcript must show after a replay).
fn seed_turn(fixture: &ServeFixture, marker: &str) -> String {
    // The marker rides the ASSISTANT text only. A session file holds whole
    // `assistant_text` blocks (contract 155 merges delta runs at the write
    // boundary), so this is the shape a replay must render — and putting the
    // marker only here stops the assertion from being satisfied by the
    // replayed user prompt instead.
    let prompt = shadow_protocol::Event {
        seq: 0,
        ts: chrono::Utc::now(),
        turn_id: "turn-seed".to_owned(),
        kind: shadow_protocol::EventKind::UserPrompt {
            text: "please answer".to_owned(),
            display_text: String::new(),
            ide_summary: String::new(),
            images: Vec::new(),
        },
        origin: None,
    };
    fixture
        .store
        .append(&fixture.session_id, &prompt)
        .expect("prompt appends");
    let started = shadow_protocol::Event {
        seq: 0,
        ts: chrono::Utc::now(),
        turn_id: "turn-seed".to_owned(),
        kind: shadow_protocol::EventKind::TurnStarted {
            model: "phase3-model".to_owned(),
            provider: "scripted".to_owned(),
        },
        origin: None,
    };
    fixture
        .store
        .append(&fixture.session_id, &started)
        .expect("turn_started appends");
    let text = shadow_protocol::Event {
        seq: 0,
        ts: chrono::Utc::now(),
        turn_id: "turn-seed".to_owned(),
        kind: shadow_protocol::EventKind::AssistantText {
            index: 0,
            text: format!("the answer is {marker}"),
        },
        origin: None,
    };
    fixture
        .store
        .append(&fixture.session_id, &text)
        .expect("assistant text appends");
    let completed = shadow_protocol::Event {
        seq: 0,
        ts: chrono::Utc::now(),
        turn_id: "turn-seed".to_owned(),
        kind: shadow_protocol::EventKind::TurnCompleted {
            usage: None,
            failure: None,
        },
        origin: None,
    };
    fixture
        .store
        .append(&fixture.session_id, &completed)
        .expect("turn_completed appends");
    marker.to_owned()
}

#[test]
fn test_webui_session_sidebar_lists_rows_from_the_store() {
    // The sidebar is the only way to learn which sessions exist; it must be
    // reading the store, and it must be able to mark the session this process
    // is DRIVING (without that, clicking a row cannot decide whether to adopt
    // it).
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    seed_turn(&fixture, "sidebar-marker");
    let selector = format!(
        "#session-list .session-row[data-session-id=\"{}\"]",
        fixture.session_id
    );
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let expression = format!("!!document.querySelector('{selector}')");
    rt.block_on(browser.wait_for(&expression, std::time::Duration::from_secs(10)))
        .unwrap_or_else(|error| panic!("the row never appeared: {error}"));
    // Every assertion below is about a DIFFERENT property, and each was checked
    // to go red under its own mutation: presence (the store was read), the
    // driven marker (aria-current on that row), and the title fallback.
    let probe = rt
        .block_on(browser.evaluate(&format!(
            "JSON.stringify({{\
               present: !!document.querySelector('{selector}'),\
               marked: (document.querySelector('{selector}') || {{}}).getAttribute('aria-current') === 'true',\
               currentClass: (document.querySelector('{selector}') || {{}}).classList.contains('current'),\
               rows: document.querySelectorAll('#session-list .session-row').length,\
               text: (document.querySelector('{selector}') || {{}}).textContent || ''\
             }})"
        )))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(probe.as_str().expect("string payload")).expect("json");
    assert_eq!(parsed["present"], true, "the row exists: {parsed}");
    assert_eq!(
        parsed["marked"], true,
        "the driven row carries aria-current (without it a screen reader cannot          tell the session you are in from one you are merely looking at): {parsed}"
    );
    assert_eq!(
        parsed["currentClass"], true,
        "the driven row carries the `current` class the stylesheet targets: {parsed}"
    );
    assert!(
        parsed["rows"].as_u64().unwrap_or(0) >= 1,
        "the store's session lists: {parsed}"
    );
    assert!(
        parsed["text"]
            .as_str()
            .unwrap_or("")
            .contains("please answer"),
        "the row shows the session's own first prompt as its title: {parsed}"
    );
}

#[test]
fn test_webui_reload_replays_the_session_history() {
    // The P0-1 defect: the transcript only ever held what the live stream
    // painted, so a reload showed a blank page. The file is the record; a page
    // load must rebuild from it.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let marker = seed_turn(&fixture, "replay-marker");
    let mut browser = open_page(&rt, &fixture).expect("open page");

    let probe = format!("document.body.textContent.indexOf('{marker}') >= 0");
    rt.block_on(browser.wait_for(&probe, std::time::Duration::from_secs(10)))
        .unwrap_or_else(|error| panic!("history never replayed on first paint: {error}"));

    // And again after a reload: this is the exact behaviour that was missing.
    let url = format!("{}/?token=test-token", fixture.origin);
    rt.block_on(browser.navigate(&url))
        .expect("the page reloads");
    rt.block_on(browser.wait_for(&probe, std::time::Duration::from_secs(10)))
        .unwrap_or_else(|error| panic!("history never replayed after a reload: {error}"));

    // A reload must not report errors either — a failed history fetch would
    // leave the page looking replayed-but-empty.
    rt.block_on(async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });
    let errors = browser.console_errors();
    assert!(errors.is_empty(), "reload is not error-free: {errors:#?}");
}

#[test]
fn test_webui_question_dialog_scrolls_within_viewport() {
    // Measured defect: `.qdialog` was a bottom-anchored `position: fixed` box
    // with no height cap and no scroll parent. A maximum payload grew it to
    // 1135px inside an 800px viewport, so its top edge landed at -383px. The
    // first question was not hard to read — it was unreachable, and there was
    // no scroller to reach it with (`scrollHeight == clientHeight`,
    // `overflow-y: visible`).
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve_with_parked_question(max_question_payload()));
    let mut browser = open_page(&rt, &fixture).expect("open page");
    rt.block_on(browser.wait_for(
        "!!document.querySelector('.qdialog')",
        std::time::Duration::from_secs(10),
    ))
    .unwrap_or_else(|error| panic!("the parked question never opened the dialog: {error}"));

    let geometry = dialog_geometry(&rt, &mut browser);
    let viewport = geometry["viewport"].as_f64().unwrap_or(0.0);
    let top = geometry["top"].as_f64().unwrap_or(f64::MIN);
    let bottom = geometry["bottom"].as_f64().unwrap_or(f64::MAX);
    assert!(
        top >= 0.0 && bottom <= viewport,
        "the dialog must fit inside the viewport (top {top}, bottom {bottom}, viewport {viewport}): {geometry}"
    );
    assert_eq!(
        geometry["scrollTop"], 0,
        "the dialog opens at its top, so reading starts at the first question: {geometry}"
    );
    assert_eq!(
        geometry["firstVisible"], true,
        "the first question is visible without scrolling: {geometry}"
    );
    assert_eq!(
        geometry["bodyScrolls"], true,
        "a maximum payload must produce a scroll container, not a box that \
         simply grows past the viewport: {geometry}"
    );
    assert_eq!(
        geometry["actionsVisible"], true,
        "the submit/decline row is visible without scrolling — it was the only \
         reachable part before the fix, and must not regress: {geometry}"
    );

    let scrolled = rt
        .block_on(browser.evaluate(
            "(function () {\
               var d = document.querySelector('.qdialog');\
               var body = d.querySelector('.qbody') || d;\
               body.scrollTop = body.scrollHeight;\
               var titles = d.querySelectorAll('.qtitle');\
               var last = titles[titles.length - 1].getBoundingClientRect();\
               var box = d.getBoundingClientRect();\
               return JSON.stringify({\
                 scrollTop: Math.round(body.scrollTop),\
                 lastTop: Math.round(last.top),\
                 lastBottom: Math.round(last.bottom),\
                 dialogBottom: Math.round(box.bottom),\
                 lastInDialog: last.top >= box.top && last.bottom <= box.bottom\
               });\
             })()",
        ))
        .expect("evaluate");
    let scrolled: serde_json::Value =
        serde_json::from_str(scrolled.as_str().expect("string payload")).expect("json");
    assert_eq!(
        scrolled["lastInDialog"], true,
        "the remaining questions are reachable by scrolling inside the dialog: {scrolled}"
    );

    let errors = browser.console_errors();
    assert!(
        errors.is_empty(),
        "the dialog renders without errors: {errors:#?}"
    );
}

/// The schema's maximum question payload: every question the tool accepts,
/// with every option it accepts, each carrying a description. Not an
/// artificial stress case — `QUESTIONS_MAX` × `OPTIONS_MAX` plus descriptions
/// is exactly what the tool accepts, and a real ask of that size overflows one
/// screen. Reading the bounds from the protocol keeps the fixture honest if
/// they ever change.
fn max_question_payload() -> QuestionPayload {
    QuestionPayload {
        questions: (0..QUESTIONS_MAX)
            .map(|q| QuestionSpec {
                question: format!(
                    "第 {} 个问题：这条问题本身就足够长，用来让一个真实载荷把对话框撑过一屏。",
                    q + 1
                ),
                header: format!("Q{}", q + 1),
                options: (0..OPTIONS_MAX)
                    .map(|o| QuestionOption {
                        label: format!("option-{q}-{o}"),
                        description: "选项说明写清代价与取舍，真实载荷里它通常有两三行。".repeat(3),
                        preview: None,
                    })
                    .collect(),
                multi_select: false,
            })
            .collect(),
    }
}

/// Reads the dialog's measured geometry (viewport, box, scroller, first
/// question, action row) out of the live page.
fn dialog_geometry(
    rt: &tokio::runtime::Runtime,
    browser: &mut webui_e2e::Browser,
) -> serde_json::Value {
    let probe = rt
        .block_on(browser.evaluate(
            "(function () {\
               var d = document.querySelector('.qdialog');\
               if (!d) { return JSON.stringify({ open: false }); }\
               var box = d.getBoundingClientRect();\
               var scroller = d.querySelector('.qbody') || d;\
               var titles = d.querySelectorAll('.qtitle');\
               var first = titles.length ? titles[0].getBoundingClientRect() : null;\
               var actions = d.querySelector('.qactions');\
               var act = actions ? actions.getBoundingClientRect() : null;\
               var vh = window.innerHeight;\
               return JSON.stringify({\
                 open: true,\
                 viewport: vh,\
                 top: Math.round(box.top),\
                 bottom: Math.round(box.bottom),\
                 bodyScrolls: scroller.scrollHeight > scroller.clientHeight,\
                 scrollTop: Math.round(scroller.scrollTop),\
                 firstVisible: !!first && first.top >= 0 && first.bottom <= vh,\
                 actionsVisible: !!act && act.top >= 0 && act.bottom <= vh\
               });\
             })()",
        ))
        .expect("evaluate");
    serde_json::from_str(probe.as_str().expect("string payload")).expect("json")
}

#[tokio::test]
async fn test_session_state_carries_the_live_context_pair() {
    // The composer's context ring (design spec §3.15) needs the SAME live pair
    // the TUI footer reads (`agent.ctx_snapshot()`). The event vocabulary has
    // no such number, and deriving one from `turn_usage` would be a guess — so
    // the transport publishes it on the control frame.
    use futures::StreamExt as _;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
    let fixture = Arc::new(start_serve().await);
    let url = format!(
        "ws://{}/ws?token=test-token",
        fixture.origin.replace("http://", "")
    );
    let (mut socket, _response) = tokio_tungstenite::connect_async(
        url.clone()
            .into_client_request()
            .expect("handshake request builds"),
    )
    .await
    .expect("ws connect");
    // The summary is the FIRST frame on every connection (it restores the
    // button state and the pending ask), so one read is enough.
    let summary = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
        .await
        .expect("the summary arrives")
        .expect("a frame")
        .expect("a text frame");
    let text = summary.into_text().expect("text");
    let parsed: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert_eq!(parsed["type"], "session_state", "first frame: {parsed}");
    let context = parsed.get("context").expect("the summary carries context");
    assert!(
        context["used"].as_u64().is_some(),
        "`used` is a JSON number (a client formats it directly): {parsed}"
    );
    // A live session reports its effective window, so 0 is never a legitimate
    // answer on a connected socket — the client reads 0 as "not published".
    assert!(
        context["window"].as_u64().expect("window number") > 0,
        "a live session reports its effective window: {parsed}"
    );
}

#[tokio::test]
async fn test_session_state_carries_the_configured_effort() {
    // The composer displays the reasoning-effort level read-only (design spec
    // §3.15). It must come from the assembly's resolved `[effort] default` —
    // the same value the session-end hook receives — not from a second lookup
    // that could disagree, and `null` when unconfigured so the client can hide
    // the chip instead of drawing an empty one.
    use futures::StreamExt as _;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;

    async fn summary_with(effort: Option<String>) -> serde_json::Value {
        let fixture = Arc::new(start_serve_with_effort(effort).await);
        let url = format!(
            "ws://{}/ws?token=test-token",
            fixture.origin.replace("http://", "")
        );
        let (mut socket, _response) = tokio_tungstenite::connect_async(
            url.into_client_request().expect("handshake request builds"),
        )
        .await
        .expect("ws connect");
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
            .await
            .expect("the summary arrives")
            .expect("a frame")
            .expect("a text frame");
        serde_json::from_str(&frame.into_text().expect("text")).expect("json")
    }

    let configured = summary_with(Some("high".to_owned())).await;
    assert_eq!(
        configured["effort"], "high",
        "the configured level rides the summary: {configured}"
    );
    let absent = summary_with(None).await;
    assert_eq!(
        absent["effort"],
        serde_json::Value::Null,
        "an unconfigured effort is JSON null (not an empty string, which would \
         render as an empty chip): {absent}"
    );
}

#[test]
fn test_webui_harness_launches_with_deterministic_painting() {
    // The zero-tolerance baseline gate is only meaningful if the browser paints
    // the same page the same way twice. Measured, not assumed: without
    // `--disable-partial-raster`, roughly one run in three under load differs
    // from its own neighbours by a handful of ±1-channel pixels on antialiased
    // edges, which turns the baseline red while the layout is untouched.
    //
    // The invariance cannot be witnessed by comparing captures inside one page
    // (six captures from one instance always match — measured), so the launch
    // flags are held here instead: removing the flag makes this red
    // deterministically, while the flake it prevents was a coin toss.
    let harness = include_str!("webui_e2e/mod.rs");
    assert!(
        harness.contains(r#".arg("--disable-partial-raster")"#),
        "the browser must disable partial raster, or a capture can land \
         mid-repaint and differ from an identical page"
    );
    assert!(
        harness.contains("caret-color: transparent"),
        "the harness must freeze the caret before capturing: the composer \
         autofocuses and a caret's blink phase is not a property under test"
    );
    assert!(
        harness.contains("document.fonts.ready"),
        "a capture must wait for the webfonts: a fallback face rasterizes \
         different glyph shapes into the same box"
    );
}

/// How many browsers the release test launches at once.
///
/// The leak this guards is a race, not a steady state: one browser killed on
/// its own dies fast enough that a bounded reclaim retry still wins (measured:
/// six consecutive single-browser runs green even with the group kill
/// removed). Concurrency is what makes Chromium's helper processes outlive the
/// window — 16 at once is what a test binary does on a 16-core machine, and it
/// is where 543 of 2,050 launches left their profile behind before the release
/// became group-scoped.
const CONCURRENT_BROWSERS: usize = 16;

#[test]
fn test_webui_browser_release_leaves_no_process_or_profile() {
    // The harness launches one browser per test, so anything it fails to
    // release accumulates across runs. Measured on this machine before the
    // release was group-scoped: 13,528 profile directories (474 MB of a 2 GB
    // `tmpfs`) and, once the `tmpfs` filled, unrelated tests began failing.
    //
    // Both facts are asserted for EVERY browser: the directory is gone, and no
    // process still names its unique path. A source-shape check for
    // `process_group(0)` would instead pass while a helper process kept
    // writing into the directory.
    let rt = runtime();
    let browsers: Vec<_> = rt.block_on(futures::future::join_all(
        (0..CONCURRENT_BROWSERS).map(|_| Browser::launch()),
    ));
    let mut browsers: Vec<_> = browsers
        .into_iter()
        .map(|browser| browser.expect("launch browser"))
        .collect();
    let profiles: Vec<PathBuf> = browsers
        .iter()
        .map(|browser| browser.profile_path().to_owned())
        .collect();
    for profile in &profiles {
        assert!(
            profile.is_dir(),
            "a launched browser must have created its profile directory at {}",
            profile.display()
        );
    }

    browsers.clear();

    let mut reclaimed_failures = Vec::new();
    #[cfg(target_os = "linux")]
    let mut survivors = Vec::new();
    for profile in &profiles {
        if profile.exists() {
            reclaimed_failures.push(profile.display().to_string());
        }
        #[cfg(target_os = "linux")]
        match webui_e2e::processes_naming(profile) {
            Ok(pids) if pids.is_empty() => {}
            Ok(pids) => survivors.push(format!("{} by {pids:?}", profile.display())),
            Err(error) => panic!("read the process table: {error}"),
        }
    }
    assert!(
        reclaimed_failures.is_empty(),
        "releasing a browser must reclaim its profile directory; {} of {} survived: {:?}",
        reclaimed_failures.len(),
        profiles.len(),
        reclaimed_failures
    );
    #[cfg(target_os = "linux")]
    assert!(
        survivors.is_empty(),
        "no process may outlive a released browser, but {} still name a \
         profile directory: {:?}",
        survivors.len(),
        survivors
    );
}

#[test]
fn test_webui_stale_profile_residue_is_reclaimed_within_bounds() {
    // Residue that is never revisited grows without bound (13,528 directories,
    // 474 MB of a 2 GB `tmpfs`, before the sweep existed), so the sweep has to
    // do two things right and each is asserted separately:
    //
    // * it must reclaim this harness's own leftovers, and
    // * it must leave everything else alone — `tmp` is shared, and a
    //   concurrently running test owns a directory that is not stale.
    //
    // The age bound is passed in rather than baked in: a zero bound proves the
    // removal path works, a huge bound proves the age gate is a real gate
    // instead of "delete everything with the prefix".
    let root = tempfile::tempdir().expect("temp root");
    let harness_dir = root
        .path()
        .join(format!("{}keep-me-not", webui_e2e::PROFILE_PREFIX));
    let unrelated_dir = root.path().join("someone-elses-tmp-dir");
    for dir in [&harness_dir, &unrelated_dir] {
        std::fs::create_dir_all(dir).expect("create fixture dir");
        std::fs::write(dir.join("payload"), b"x").expect("write payload");
    }

    let removed = webui_e2e::reclaim_profile_residue(root.path(), std::time::Duration::MAX);
    assert_eq!(removed, 0, "no directory is older than `Duration::MAX`");
    assert!(
        harness_dir.is_dir(),
        "a directory inside the age bound must survive: a concurrently running \
         test binary owns a fresh profile"
    );

    let removed = webui_e2e::reclaim_profile_residue(root.path(), std::time::Duration::ZERO);
    assert_eq!(
        removed, 1,
        "exactly the harness's own leftover is reclaimed"
    );
    assert!(
        !harness_dir.exists(),
        "stale residue with this harness's prefix must be reclaimed"
    );
    assert!(
        unrelated_dir.is_dir(),
        "the sweep must not touch a directory outside its own prefix: tmp is shared"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn test_webui_stale_reclaim_terminates_processes_naming_the_profile() {
    // Deleting the directory is only half the reclaim: a Chromium helper that
    // outlived its run keeps writing into it (so the removal can fail) and
    // keeps burning CPU forever, because nothing in the harness ever kills a
    // process there. This pins the other half.
    let root = tempfile::tempdir().expect("temp root");
    let profile = root.path().join(format!(
        "{}stale-with-live-helper",
        webui_e2e::PROFILE_PREFIX
    ));
    std::fs::create_dir_all(&profile).expect("create profile");
    let needle = profile.display().to_string();
    // The needle has to be on the COMMAND LINE (`/proc/<pid>/cmdline`), which
    // is what `processes_naming` reads.
    let mut victim = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("sleep 300 # {needle}"))
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("helper spawns");
    let victim_pid = victim.id();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline
        && !webui_e2e::processes_naming(&profile)
            .expect("process table readable")
            .contains(&victim_pid)
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        webui_e2e::processes_naming(&profile)
            .expect("process table readable")
            .contains(&victim_pid),
        "fixture premise: the helper's command line names the profile"
    );

    let _removed = webui_e2e::reclaim_profile_residue(root.path(), std::time::Duration::ZERO);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline
        && webui_e2e::processes_naming(&profile)
            .expect("process table readable")
            .contains(&victim_pid)
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        !webui_e2e::processes_naming(&profile)
            .expect("process table readable")
            .contains(&victim_pid),
        "the sweep must kill a process that still names the stale profile, or          the orphan outlives every later run"
    );
    let _ = victim.wait();
}

#[test]
#[cfg(target_os = "linux")]
fn test_webui_reclaim_age_gate_protects_a_live_runs_process() {
    // The kill pairs with the removal, so it inherits the removal's age gate —
    // and the gate protects something more valuable here than a directory. A
    // FRESH profile belongs to a test binary that is still running; its browser
    // is doing real work and its directory merely happens to carry the prefix.
    // A sweep that kills by path outside the gate SIGKILLs that live browser
    // mid-test, so the concurrent run dies for no reason of its own.
    let root = tempfile::tempdir().expect("temp root");
    let profile = root
        .path()
        .join(format!("{}fresh-concurrent-run", webui_e2e::PROFILE_PREFIX));
    std::fs::create_dir_all(&profile).expect("create profile");
    let needle = profile.display().to_string();
    let mut victim = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("sleep 300 # {needle}"))
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("helper spawns");
    let victim_pid = victim.id();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline
        && !webui_e2e::processes_naming(&profile)
            .expect("process table readable")
            .contains(&victim_pid)
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        webui_e2e::processes_naming(&profile)
            .expect("process table readable")
            .contains(&victim_pid),
        "fixture premise: the helper's command line names the profile"
    );

    // An hour-long gate: the directory is seconds old, so it is inside the
    // bound. The sweep must neither remove it nor kill its owner.
    let _removed =
        webui_e2e::reclaim_profile_residue(root.path(), std::time::Duration::from_hours(1));
    assert!(
        profile.is_dir(),
        "a fresh profile inside the age bound must survive the sweep"
    );
    assert!(
        webui_e2e::processes_naming(&profile)
            .expect("process table readable")
            .contains(&victim_pid),
        "the age gate must protect the live run's process too: killing it \
         SIGKILLs a concurrent test's browser mid-run"
    );
    let _ = victim.kill();
    let _ = victim.wait();
}

#[test]
fn test_webui_browser_tmp_entries_stay_inside_the_profile() {
    // The singleton directory the browser creates is named by the browser, so
    // a name-based sweep cannot claim it without also claiming everything else
    // sharing `tmp`. Moving the child's temp root is the only covering remedy;
    // this pins the effect, not the flag: asserting that the harness SET the
    // variable would stay green even if the browser never honoured it, and
    // reading the value back from `/proc/<pid>/environ` does not work either —
    // Chromium overwrites that initial-environment region, so the read returns
    // argv fragments.
    let rt = runtime();
    let shared_before = shared_browser_temp_dirs();
    let browser = rt.block_on(Browser::launch()).expect("launch browser");
    let tmp = browser.profile_tmp_path();
    // Same async-write race as the sibling below: wait for the first entry
    // instead of reading once right after launch.
    assert!(
        eventually(std::time::Duration::from_secs(10), || {
            std::fs::read_dir(&tmp).is_ok_and(|mut entries| entries.next().is_some())
        }),
        "the browser must create its temp entries inside its private root {}",
        tmp.display()
    );
    let entries: Vec<String> = std::fs::read_dir(&tmp)
        .expect("read the profile's temp root")
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !entries.is_empty(),
        "the browser must create its temp entries inside its private root {} \
         (an empty root would pass this test while the entries leak into the \
         shared one); got {entries:?}",
        tmp.display()
    );
    let shared_after = shared_browser_temp_dirs();
    assert_eq!(
        shared_after, shared_before,
        "the shared temp root must gain no browser singleton directory while \
         the child's root is private: those names are outside this repo's \
         `{{family}}-p{{pid}}-{{seq}}` convention, so nothing can sweep them \
         after a SIGKILLed owner fails to"
    );
}

#[test]
fn test_webui_browser_tmp_entries_are_reclaimed_with_the_profile() {
    // The entries live under the profile, so the guard that already reclaims
    // the profile reclaims them too — no second mechanism, and nothing to name.
    let rt = runtime();
    let browser = rt.block_on(Browser::launch()).expect("launch browser");
    let profile = browser.profile_path().to_path_buf();
    let tmp = browser.profile_tmp_path();
    assert!(
        eventually(std::time::Duration::from_secs(10), || {
            std::fs::read_dir(&tmp).is_ok_and(|mut entries| entries.next().is_some())
        }),
        "fixture premise: the browser created something in {}",
        tmp.display()
    );
    drop(browser);
    assert!(
        !profile.exists(),
        "releasing the browser must reclaim the private temp root with the \
         profile: {} still exists",
        profile.display()
    );
}

/// Polls `check` until it is true or `limit` passes.
///
/// The browser writes its profile temp entries asynchronously after the
/// process is spawned, so reading the directory the instant `launch()` returns
/// is a race: on a fast dev box the write has usually landed, inside a
/// container it has not. The deadline is what bounds the wait; the poll period
/// only sets how often the condition is re-tested.
fn eventually(limit: std::time::Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + limit;
    loop {
        if check() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Browser singleton directories currently sitting in the shared temp root.
///
/// Counted before and after a launch to prove the private temp root actually
/// diverts them; an empty comparison would pass vacuously.
fn shared_browser_temp_dirs() -> usize {
    std::fs::read_dir(std::env::temp_dir())
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("org.chromium.Chromium.")
                })
                .count()
        })
        .expect("read the shared temp root")
}
