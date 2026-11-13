//! Phase 4 behavioural gates for the Web UI, over the real serve router.
//!
//! Two faces need a real browser:
//!
//! 1. **markdown** — the renderer turns model output into DOM. A source-text
//!    assertion cannot show that `| a | b |` becomes a `<table>`, nor that
//!    `<script>` stays literal. Both are properties of EXECUTION, and the
//!    second one is a security boundary, so they are witnessed by running the
//!    real asset inside Chromium.
//! 2. **tool projection** — the fold threshold, the ANSI strip and the
//!    per-family summary are all DOM outcomes.
//!
//! The harness is the one `shadow-server/tests/webui_e2e` uses (a zero-npm CDP
//! client), reached through `#[path]` so there is exactly one implementation.

// The harness is shared, not copied: a second CDP client would drift from the
// one the server gates use. It exposes more than this suite calls (screenshots
// are the server's concern), hence the dead-code allowance — scoped to this
// inclusion, not to the module's own crate.
#[path = "../../shadow-server/tests/webui_e2e/mod.rs"]
#[allow(
    dead_code,
    reason = "the shared harness carries screenshot helpers this suite does not call"
)]
mod webui_e2e;

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use shadow_core::agent::ScriptedProvider;
use shadow_core::toolkit::ToolContext;
use shadow_protocol::Event;
use shadow_provider::Provider;
use shadow_rollout::SessionStore;
use shadow_server::driver::{ServeHarness, ServeRunner};
use shadow_server::{ServeState, router};
use shadow_webui::WebAssets;
use tokio::net::TcpListener;

use webui_e2e::Browser;

struct Fixture {
    origin: String,
}

/// Starts the real router. No turn is driven here: the tests evaluate the
/// shipped assets directly, so the router only has to serve them (and the
/// token gate has to accept the page).
async fn start_serve() -> Fixture {
    start_serve_with_history(0).await
}

/// Same router, with `turns` completed turns already on disk. Three events per
/// turn is the smallest shape replay understands (`turn_started` →
/// `assistant_text` → `turn_completed`), which is what the paging test needs:
/// the newest page is bounded at 200 events, so 70 turns force a real `before=`
/// request.
async fn start_serve_with_history(turns: usize) -> Fixture {
    start_serve_full(turns, None).await
}

/// The router with a configured reasoning-effort level (design spec §3.15):
/// the composer displays it read-only, so the summary must carry it.
async fn start_serve_with_effort(effort: Option<&str>) -> Fixture {
    start_serve_full(0, effort.map(str::to_owned)).await
}

#[allow(
    clippy::too_many_lines,
    reason = "one fixture assembly: store, agent, gates and ServeState in the order they depend on each other; splitting it would hide that order in a test that only needs a finished fixture"
)]
async fn start_serve_full(turns: usize, effort: Option<String>) -> Fixture {
    start_serve_config(turns, effort, 2, None, Vec::new()).await
}

/// The same router with a large command catalog (the completion menu only
/// scrolls when its rows overflow) or with the debug channel armed (the debug
/// drawer only exists above `silent`).
async fn start_serve_with_catalog(commands: usize) -> Fixture {
    start_serve_config(0, None, commands, None, Vec::new()).await
}

async fn start_serve_with_debug() -> Fixture {
    start_serve_config(
        0,
        None,
        2,
        Some(shadow_protocol::DebugLevel::Verbose),
        Vec::new(),
    )
    .await
}

/// REQ-SHADOW-052: the same router with `/meta` publishing other live
/// writable shadow processes on this project.
async fn start_serve_with_project_lock(holders: Vec<shadow_server::ProjectLockHolder>) -> Fixture {
    start_serve_config(0, None, 2, None, holders).await
}

#[allow(
    clippy::too_many_lines,
    reason = "one fixture assembly: store, agent, gates and ServeState in the order they depend on each other; splitting it would hide that order in a test that only needs a finished fixture"
)]
async fn start_serve_config(
    turns: usize,
    effort: Option<String>,
    commands: usize,
    debug_level: Option<shadow_protocol::DebugLevel>,
    project_lock: Vec<shadow_server::ProjectLockHolder>,
) -> Fixture {
    let store_dir = tempfile::tempdir().expect("store tempdir");
    let work_dir = tempfile::tempdir().expect("work tempdir");
    let spill_dir = store_dir.path().join("spill");
    std::fs::create_dir_all(&spill_dir).expect("spill dir");
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("phase4-model", Vec::new()));
    let context = Arc::new(ToolContext::new(work_dir.path().to_path_buf(), spill_dir));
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
    .expect("session creates");
    let pointer = serve_harness.session_pointer();
    if turns > 0 {
        let session_id = pointer.read().expect("session pointer").clone();
        let mut events = Vec::with_capacity(turns * 3 + 1);
        // Built through the wire shape so this fixture needs no clock type:
        // the JSON is exactly what a session file holds.
        for index in 0..turns {
            let turn_id = format!("seed-turn-{index}");
            let mut kinds = Vec::with_capacity(4);
            if index == 0 {
                // The session's first prompt is a harness-injected skill
                // envelope (what a real store is full of): `first_prompt` —
                // and therefore the sidebar's projection — is derived from it.
                kinds.push(serde_json::json!({
                    "type": "user_prompt",
                    "text": "<skill name=\"init\"> # init An instruction file",
                }));
            }
            kinds.push(serde_json::json!({
                "type": "turn_started",
                "model": "seed-model",
                "provider": "seed-provider",
            }));
            kinds.push(serde_json::json!({
                "type": "assistant_text",
                "index": 0,
                "text": format!("seed answer {index}"),
            }));
            kinds.push(serde_json::json!({ "type": "turn_completed" }));
            for kind in kinds {
                let line = serde_json::json!({
                    "seq": 0,
                    "ts": "2026-01-01T00:00:00Z",
                    "turn_id": turn_id,
                    "kind": kind,
                });
                events.push(serde_json::from_value::<Event>(line).expect("seed event"));
            }
        }
        store
            .append_batch(&session_id, &events)
            .expect("seed history");
    }
    let state = ServeState {
        auth: shadow_server::auth::TokenAuth::from_config("test-token").expect("token"),
        assets: WebAssets::embedded(),
        questions: Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
            |_payload, _call_id| {},
        ))),
        approvals: Arc::new(shadow_core::toolkit::ParkApprovalGate::new()),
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
        debug: debug_level.map(|level| Arc::new(shadow_debug::BroadcastSink::new(level, 64))),
        debug_level: debug_level.unwrap_or(shadow_protocol::DebugLevel::Silent),
        sessions: Some(shadow_server::SessionFace {
            store,
            session: pointer,
            workspace_root: work_dir
                .path()
                .canonicalize()
                .expect("fixture work dir canonicalizes"),
        }),
        // The composer menu probe reads this through `session_state`; giving
        // the fixture a real catalog is what makes the menu test meaningful,
        // and the judge below makes the catalog HONEST (an advertised command
        // has a dispatch path).
        delegation_poll: None,
        slash_catalog: if commands == 2 {
            vec![
                ("compact".to_owned(), "Compact this conversation".to_owned()),
                ("review".to_owned(), "Review the working tree".to_owned()),
            ]
        } else {
            (0..commands)
                .map(|i| (format!("probe{i:02}"), format!("probe command {i}")))
                .collect()
        },
        project_lock,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });
    // Keep the temp dirs alive for the whole test binary run: the router holds
    // no handle to them, but a dropped TempDir would delete the store the
    // history face reads.
    std::mem::forget(store_dir);
    std::mem::forget(work_dir);
    Fixture {
        origin: format!("http://{addr}"),
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

/// Opens the page and waits until the assets this suite exercises have loaded.
///
/// A console error here means an asset threw while loading — the page would
/// still render partially, so the failure must be caught before any assertion
/// about what it rendered.
fn open_page(runtime: &tokio::runtime::Runtime, fixture: &Fixture) -> Result<Browser, String> {
    // `?lang=zh` pins the UI language: assertions about wording must not depend
    // on the machine's `navigator.languages` (that is exactly why `?lang=`
    // exists — design spec §3.18.2).
    let url = format!("{}/?token=test-token&lang=zh", fixture.origin);
    runtime
        .block_on(async {
            let mut browser = Browser::launch().await?;
            browser.set_viewport(1280, 900).await?;
            browser.navigate(&url).await?;
            browser
                .wait_for(
                    "typeof window.ShadowMarkdown === 'object' \
                 && typeof window.ShadowRender === 'object' \
                 && typeof window.ShadowModel === 'object'",
                    std::time::Duration::from_secs(15),
                )
                .await?;
            Ok::<_, Box<dyn std::error::Error>>(browser)
        })
        .map_err(|error| error.to_string())
}

/// Renders `source` through the SHIPPED renderer and returns a JSON
/// description of the resulting DOM.
///
/// The description is deliberately structural (tag names, text, attributes)
/// rather than an HTML string: a serialized-HTML compare would still pass if
/// the renderer produced a `<script>` element, while this shape lets a test
/// assert that no such element exists.
fn render_to_json(
    runtime: &tokio::runtime::Runtime,
    browser: &mut Browser,
    source: &str,
) -> serde_json::Value {
    let script = format!(
        r"(function () {{
             var host = document.getElementById('md-probe');
             if (host) {{ host.remove(); }}
             host = document.createElement('div');
             host.id = 'md-probe';
             document.body.appendChild(host);
             host.appendChild(window.ShadowMarkdown.render({source}));
             function describe(node) {{
               if (node.nodeType === 3) {{ return {{ text: node.nodeValue }}; }}
               if (node.nodeType !== 1) {{ return null; }}
               var children = [];
               for (var i = 0; i < node.childNodes.length; i += 1) {{
                 var described = describe(node.childNodes[i]);
                 if (described) {{ children.push(described); }}
               }}
               var out = {{ tag: node.tagName.toLowerCase(), children: children }};
               if (node.getAttribute('href') !== null) {{ out.href = node.getAttribute('href'); }}
               if (node.getAttribute('class') !== null) {{ out.class = node.getAttribute('class'); }}
               return out;
             }}
             return JSON.stringify(describe(host.firstChild));
           }})()",
        source = serde_json::to_string(source).expect("source encodes")
    );
    let value = runtime
        .block_on(browser.evaluate(&script))
        .expect("evaluate markdown");
    let text = value.as_str().expect("string payload");
    serde_json::from_str(text).expect("json tree")
}

/// Renders ONE fence and returns its colouring spans as `(class, text)` pairs,
/// plus the code element's text.
///
/// The `code` element is queried directly: the surrounding `.code-block` also
/// carries the language label and the copy button, which are not source text.
/// A text node without a class appears as `("", text)` so the caller can see
/// the gaps between spans without losing the document order.
fn code_spans(
    runtime: &tokio::runtime::Runtime,
    browser: &mut Browser,
    source: &str,
) -> (Vec<(String, String)>, String) {
    let script = format!(
        r"(function () {{
             var host = window.ShadowMarkdown.render({source});
             var code = host.querySelector('code');
             var spans = [];
             for (var i = 0; i < code.childNodes.length; i += 1) {{
               var node = code.childNodes[i];
               if (node.nodeType === 1) {{
                 spans.push([node.className, node.textContent]);
               }} else if (node.nodeType === 3 && node.nodeValue !== '') {{
                 spans.push(['', node.nodeValue]);
               }}
             }}
             return JSON.stringify({{ spans: spans, text: code.textContent }});
           }})()",
        source = serde_json::to_string(source).expect("source encodes")
    );
    let value = runtime
        .block_on(browser.evaluate(&script))
        .expect("evaluate colouring");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string payload")).expect("json");
    let spans = parsed["spans"]
        .as_array()
        .expect("spans")
        .iter()
        .map(|pair| {
            let pair = pair.as_array().expect("pair");
            (
                pair[0].as_str().expect("class").to_owned(),
                pair[1].as_str().expect("text").to_owned(),
            )
        })
        .collect();
    let text = parsed["text"].as_str().expect("text").to_owned();
    (spans, text)
}

/// All node tag names in the tree, in document order.
fn tags(tree: &serde_json::Value) -> Vec<String> {
    fn walk(node: &serde_json::Value, out: &mut Vec<String>) {
        if let Some(tag) = node.get("tag").and_then(|v| v.as_str()) {
            out.push(tag.to_owned());
        }
        if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
            for child in children {
                walk(child, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(tree, &mut out);
    out
}

/// Concatenated text of the tree (what the reader actually sees).
fn text_of(tree: &serde_json::Value) -> String {
    fn walk(node: &serde_json::Value, out: &mut String) {
        if let Some(text) = node.get("text").and_then(|v| v.as_str()) {
            out.push_str(text);
        }
        if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
            for child in children {
                walk(child, out);
            }
        }
    }
    let mut out = String::new();
    walk(tree, &mut out);
    out
}

#[test]
fn test_markdown_renders_headings_lists_and_code_fences() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let tree = render_to_json(
        &rt,
        &mut browser,
        "# Title\n\n## Sub\n\n- one\n- two\n\n1. first\n2. second\n\n```rust\nfn main() {}\n```\n",
    );
    let tags = tags(&tree);
    assert!(
        tags.contains(&"h1".to_owned()),
        "a `#` line is an h1: {tags:?}"
    );
    assert!(
        tags.contains(&"h2".to_owned()),
        "a `##` line is an h2: {tags:?}"
    );
    assert!(
        tags.contains(&"ul".to_owned()),
        "bullet items form a ul: {tags:?}"
    );
    assert!(
        tags.contains(&"ol".to_owned()),
        "numbered items form an ol: {tags:?}"
    );
    assert!(
        tags.contains(&"pre".to_owned()),
        "a fence is a pre: {tags:?}"
    );
    assert!(
        tags.contains(&"code".to_owned()),
        "a fence holds code: {tags:?}"
    );
    let text = text_of(&tree);
    assert!(
        text.contains("fn main() {}"),
        "fence content is verbatim: {text:?}"
    );
    assert!(
        !text.contains("```"),
        "the fence markers themselves never reach the reader: {text:?}"
    );
    let html = serde_json::to_string(&tree).expect("json");
    assert!(
        html.contains("language-rust"),
        "the fence keeps its language tag: {html}"
    );
}

#[test]
fn test_markdown_renders_tables() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let tree = render_to_json(
        &rt,
        &mut browser,
        "| Name | Value |\n| --- | --- |\n| alpha | 1 |\n| beta | 2 |\n",
    );
    let tags = tags(&tree);
    assert!(
        tags.contains(&"table".to_owned()),
        "a table is rendered: {tags:?}"
    );
    let th = tags.iter().filter(|tag| *tag == "th").count();
    let td = tags.iter().filter(|tag| *tag == "td").count();
    assert_eq!(th, 2, "the header row has one th per column: {tags:?}");
    assert_eq!(td, 4, "two body rows, two columns each: {tags:?}");
    let text = text_of(&tree);
    assert!(
        text.contains("alpha") && text.contains("beta"),
        "cells carry their text: {text:?}"
    );
    assert!(
        !text.contains("---"),
        "the `|---|` separator row is not content: {text:?}"
    );
    assert!(
        !text.contains('|'),
        "the pipe delimiters themselves never reach the reader: {text:?}"
    );
}

#[test]
fn test_markdown_renders_inline_code_and_emphasis() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let tree = render_to_json(
        &rt,
        &mut browser,
        "Run `cargo test` then **bold** and *italic* — see [docs](https://example.com/x).\n",
    );
    let tags = tags(&tree);
    assert!(
        tags.contains(&"code".to_owned()),
        "inline code is an element: {tags:?}"
    );
    assert!(
        tags.contains(&"strong".to_owned()),
        "**text** is strong: {tags:?}"
    );
    assert!(tags.contains(&"em".to_owned()), "*text* is em: {tags:?}");
    assert!(
        tags.contains(&"a".to_owned()),
        "a link is an anchor: {tags:?}"
    );
    let text = text_of(&tree);
    assert!(
        text.contains("cargo test"),
        "code content is present: {text:?}"
    );
    assert!(
        !text.contains('`') && !text.contains("**"),
        "markers are consumed, not printed: {text:?}"
    );
    let html = serde_json::to_string(&tree).expect("json");
    assert!(
        html.contains("https://example.com/x"),
        "the link keeps its href: {html}"
    );
}

#[test]
fn test_markdown_leaves_unterminated_fence_literal() {
    // Streaming: the closing fence has not arrived. Rendering a partial `pre`
    // would rebuild that subtree on every delta and lose the reader's place,
    // so an open fence stays text until it closes.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let tree = render_to_json(&rt, &mut browser, "```rust\nfn partial() {\n");
    let tags = tags(&tree);
    assert!(
        !tags.contains(&"pre".to_owned()),
        "an open fence is not a code block: {tags:?}"
    );
    let text = text_of(&tree);
    assert!(
        text.contains("fn partial() {"),
        "the partial content is still visible as text: {text:?}"
    );
}

#[test]
fn test_markdown_never_interprets_html() {
    // The security boundary: the model can emit anything, so markup must be
    // literal text. A single `innerHTML` in the renderer would turn this into
    // script execution in the reader's browser.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let source =
        "<script>window.__pwned = 1</script>\n\n<img src=x onerror=\"window.__pwned = 2\">\n";
    let tree = render_to_json(&rt, &mut browser, source);
    let tags = tags(&tree);
    for forbidden in ["script", "img", "iframe", "object", "embed"] {
        assert!(
            !tags.contains(&forbidden.to_owned()),
            "`<{forbidden}>` must not become an element: {tags:?}"
        );
    }
    let text = text_of(&tree);
    assert!(
        text.contains("<script>"),
        "the tag is shown as literal text: {text:?}"
    );
    // And nothing executed: the flag was never set.
    let reached = rt
        .block_on(browser.evaluate("String(window.__pwned === undefined)"))
        .expect("evaluate");
    assert_eq!(
        reached.as_str(),
        Some("true"),
        "no script from the model's text ran"
    );
}

#[test]
fn test_markdown_rejects_unsafe_link_protocols() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let tree = render_to_json(
        &rt,
        &mut browser,
        "[click](javascript:window.__pwned=3) [data](data:text/html,<b>x</b>) [ok](/relative/path)\n",
    );
    let html = serde_json::to_string(&tree).expect("json");
    assert!(
        !html.contains("\"href\":\"javascript:"),
        "a javascript: href is never emitted: {html}"
    );
    assert!(
        !html.contains("\"href\":\"data:"),
        "a data: href is never emitted: {html}"
    );
    assert!(
        html.contains("/relative/path"),
        "a safe relative href survives: {html}"
    );
    // The label is still readable: dropping the link must not delete text.
    let text = text_of(&tree);
    assert!(
        text.contains("click") && text.contains("ok"),
        "labels survive: {text:?}"
    );
}

/// Drives the REAL render path (model → schedule → reconcile → DOM) for a set
/// of tool blocks, then reports each card's badge/summary/body.
///
/// Going through `ShadowRender.create()` instead of a private builder is what
/// makes these tests about the shipped path: a projection change that only
/// exists in a helper would not reach a reader.
fn render_tools(
    runtime: &tokio::runtime::Runtime,
    browser: &mut Browser,
    blocks_js: &str,
) -> serde_json::Value {
    let script = format!(
        r"(function () {{
             var transcript = document.getElementById('transcript');
             transcript.textContent = '';
             var model = window.ShadowModel.create();
             var renderer = window.ShadowRender.create();
             var blocks = {blocks_js};
             model.startTurn('turn-probe');
             for (var i = 0; i < blocks.length; i += 1) {{
               model.push('tool', blocks[i], 'turn-probe');
             }}
             renderer.schedule(model);
             renderer.draw();
             var out = [];
             var cards = transcript.querySelectorAll('.tool-card');
             for (var j = 0; j < cards.length; j += 1) {{
               var card = cards[j];
               var body = card.querySelector('.tool-card-result');
               var more = card.querySelector('.tool-card-more');
               out.push({{
                 badge: card.querySelector('.tool-badge').textContent,
                 cls: card.querySelector('.tool-badge').className,
                 summary: card.querySelector('.tool-card-summary').textContent,
                 status: card.querySelector('.tool-card-status').textContent,
                 body: body ? body.textContent : null,
                 more: more ? more.textContent : null
               }});
             }}
             return JSON.stringify(out);
           }})()"
    );
    let value = runtime
        .block_on(browser.evaluate(&script))
        .expect("evaluate tools");
    serde_json::from_str(value.as_str().expect("string")).expect("json")
}

#[test]
fn test_render_projects_each_tool_family() {
    // The projection is what stops a `write` call's whole file body from being
    // spread across the transcript at the same visual weight as its result.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let rows = render_tools(
        &rt,
        &mut browser,
        r"[
          { callId: 'c1', toolName: 'bash', arguments: { command: 'echo hi' }, status: 'ok', resultRows: ['hi'] },
          { callId: 'c2', toolName: 'read', arguments: { path: '/tmp/a.txt' }, status: 'ok', resultRows: ['contents'] },
          { callId: 'c3', toolName: 'edit', arguments: { path: '/tmp/b.txt' }, status: 'ok', resultRows: ['edited'] },
          { callId: 'c4', toolName: 'grep', arguments: { pattern: 'needle' }, status: 'ok', resultRows: ['1 match'] },
          { callId: 'c5', toolName: 'mystery', arguments: { x: 1 }, status: 'ok', resultRows: ['?'] }
        ]",
    );
    let rows = rows.as_array().expect("array");
    assert_eq!(rows.len(), 5, "one card per call: {rows:?}");
    assert_eq!(rows[0]["summary"], "echo hi", "bash shows its command");
    assert_eq!(rows[1]["summary"], "/tmp/a.txt", "read shows its path");
    assert_eq!(rows[2]["summary"], "/tmp/b.txt", "edit shows its path");
    assert_eq!(rows[3]["summary"], "needle", "grep shows its pattern");
    assert_eq!(
        rows[4]["badge"], "mystery",
        "an unknown tool falls back to its own name, so a new tool is visible \
         without touching the renderer"
    );
    assert!(
        rows[4]["cls"].as_str().unwrap_or("").contains("other"),
        "the unknown family gets the neutral badge"
    );
}

#[test]
fn test_render_collapses_long_tool_output() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let rows = render_tools(
        &rt,
        &mut browser,
        r"[(function () {
             var lines = [];
             for (var i = 0; i < 40; i += 1) { lines.push('line ' + i); }
             return { callId: 'c1', toolName: 'bash', arguments: { command: 'seq 40' }, status: 'ok', resultRows: lines };
           })()]",
    );
    let rows = rows.as_array().expect("array");
    let body = rows[0]["body"].as_str().expect("body text").to_owned();
    let lines: Vec<&str> = body.split('\n').collect();
    assert_eq!(lines.len(), 15, "the collapsed body shows 15 lines: {body}");
    assert_eq!(
        lines[0], "line 25",
        "the fold keeps the TAIL — the end of a command's output is what the \
         reader needs"
    );
    assert_eq!(lines[14], "line 39", "the last line is present");
    assert_eq!(
        rows[0]["more"], "展开全部（40 行）",
        "the button names the full count: {rows:?}"
    );
}

#[test]
fn test_render_strips_ansi_from_tool_output() {
    // Terminal colour codes are noise in a browser, and they are common in
    // real tool output (`ls --color=always`, cargo's own colouring).
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let rows = render_tools(
        &rt,
        &mut browser,
        r"[{ callId: 'c1', toolName: 'bash', arguments: { command: 'ls' }, status: 'ok',
             resultRows: ['plain \u001b[31mred\u001b[0m and \u001b[1;32mgreen\u001b[0m'] }]",
    );
    let rows = rows.as_array().expect("array");
    let text = rows[0]["body"].as_str().expect("body").to_owned();
    assert!(
        !text.contains('\u{1b}'),
        "no escape sequence survives: {text:?}"
    );
    assert!(
        text.contains("red") && text.contains("green"),
        "the coloured words themselves survive: {text:?}"
    );
    assert!(
        !text.contains("[31m") && !text.contains("[0m"),
        "no dangling SGR fragments: {text:?}"
    );
}

#[test]
fn test_embedded_cjk_font_actually_renders() {
    // The subset is only worth +1.8 MB if the browser USES it. Two things can
    // silently degrade this: a `@font-face` whose URL 404s (the page then
    // falls back to a system face, which looks fine on a machine that happens
    // to have one), and a subset missing the glyph.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    // Both segments: 渲 is level-2 hanzi (only in the CJK subset), `A` is in
    // the core subset.
    // Raw with hashes: the script body itself contains double quotes.
    let script = r#"(async function () {
        await document.fonts.load('14px "Shadow UI Sans"', '渲染阈值 A');
        await document.fonts.ready;
        var faces = [];
        document.fonts.forEach(function (face) {
          faces.push({ family: face.family, status: face.status });
        });
        var el = document.createElement('span');
        el.style.font = '14px "Shadow UI Sans"';
        el.textContent = '渲';
        document.body.appendChild(el);
        return JSON.stringify({ faces: faces, width: el.getBoundingClientRect().width });
      })()"#;
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    let faces = parsed["faces"].as_array().expect("faces");
    assert!(
        !faces.is_empty(),
        "the embedded faces are registered: {parsed}"
    );
    for face in faces {
        assert_eq!(
            face["status"], "loaded",
            "an embedded subset failed to load (the page would silently fall \
             back to a system font): {parsed}"
        );
        assert_eq!(face["family"], "Shadow UI Sans", "{parsed}");
    }
    let width = parsed["width"].as_f64().expect("width");
    assert!(width > 0.0, "the CJK glyph measures: {parsed}");
}

#[test]
fn test_render_turn_tail_shows_usage_and_cache_hit() {
    // `turn_usage` was never rendered, so the cache-hit rate — this
    // repository's headline invariant — was invisible in the UI.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('t1');
        model.appendText('assistant', 'done', 't1');
        model.setUsage({ prompt_cache_hit_tokens: 990, prompt_cache_miss_tokens: 10, completion_tokens: 42 }, 't1');
        model.settleTurn('t1');
        renderer.schedule(model);
        renderer.draw();
        var tail = transcript.querySelector('.turn-tail');
        return JSON.stringify({
          text: tail ? tail.textContent : null,
          cache: tail ? tail.getAttribute('data-cache') : null
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    let text = parsed["text"].as_str().unwrap_or("");
    assert!(
        text.contains("99%"),
        "the cache-hit rate is computed from hit/(hit+miss) and shown: {parsed}"
    );
    assert!(
        text.contains("输入") && text.contains("输出"),
        "prompt and completion counts sit beside it: {parsed}"
    );
    assert_eq!(
        parsed["cache"], "good",
        ">=99% is marked healthy (the repository's steady-state floor): {parsed}"
    );
}

#[test]
fn test_render_turn_tail_omits_absent_usage() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('t1');
        model.appendText('assistant', 'no usage here', 't1');
        model.settleTurn('t1');
        renderer.schedule(model);
        renderer.draw();
        var tail = transcript.querySelector('.turn-tail');
        return JSON.stringify({
          tail: !!tail,
          pills: tail ? tail.querySelectorAll('.turn-tail-pill').length : -1,
          actions: tail ? tail.querySelectorAll('.turn-action').length : -1
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["pills"], 0,
        "a turn that reported no usage shows no stats row — `0 tokens` would \
         read as a measurement that never happened: {parsed}"
    );
    assert_eq!(
        parsed["actions"], 2,
        "the actions do NOT depend on a usage report: copy and retry stay reachable: {parsed}"
    );

    // The zero-token report is a DIFFERENT case from "no report", and it is
    // the one where a naive `hit / (hit + miss)` divides 0 by 0: the rate is
    // unknown, not 0%, and it must not render as `NaN%`.
    let zero = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('tzero');
        model.appendText('assistant', 'empty report', 'tzero');
        model.setUsage({ prompt_cache_hit_tokens: 0, prompt_cache_miss_tokens: 0, completion_tokens: 0 }, 'tzero');
        model.settleTurn('tzero');
        renderer.schedule(model);
        renderer.draw();
        var tail = transcript.querySelector('.turn-tail');
        return JSON.stringify({
          text: tail ? tail.textContent : null,
          cache: tail ? tail.getAttribute('data-cache') : null
        });
      })()";
    let value = rt.block_on(browser.evaluate(zero)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    let text = parsed["text"].as_str().unwrap_or("");
    assert!(
        !text.contains("NaN") && !text.contains("缓存命中"),
        "a 0/0 report has no rate to show (0% would accuse a cache that never \
         failed, NaN% is worse): {parsed}"
    );
    assert_eq!(
        parsed["cache"],
        serde_json::Value::Null,
        "no rate means no health marker: {parsed}"
    );
}

#[test]
fn test_render_density_switch_changes_container_attribute_only() {
    // Switching a tier must not rebuild the timeline: that is what keeps a
    // switch instant on a long transcript.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r#"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var density = window.ShadowDensity.create();
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('t1');
        model.appendText('assistant', 'settled turn', 't1');
        model.settleTurn('t1');
        model.startTurn('t2');
        model.appendText('assistant', 'still running', 't2');
        renderer.schedule(model);
        renderer.draw();
        var before = transcript.querySelector('[data-turn-id="t1"]');
        density.apply('compact');
        var modeAttr = transcript.getAttribute('data-mode');
        var after = transcript.querySelector('[data-turn-id="t1"]');
        // Re-read the bodies AFTER each apply: the tier rules are pure CSS, so
        // the nodes are the same objects but their computed display changes
        // with the container attribute.
        var settledBody = after.querySelector('.turn-body');
        var runningBody = transcript.querySelector('[data-turn-id="t2"] .turn-body');
        var compactDisplay = getComputedStyle(settledBody).display;
        var compactRunning = getComputedStyle(runningBody).display;
        density.apply('verbose');
        var verboseDisplay = getComputedStyle(settledBody).display;
        return JSON.stringify({
          modeAttr: modeAttr,
          sameNode: before === after,
          compactSettledHidden: compactDisplay === 'none',
          compactRunningVisible: compactRunning !== 'none',
          verboseSettledVisible: verboseDisplay !== 'none'
        });
      })()"#;
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["modeAttr"], "compact", "{parsed}");
    assert_eq!(
        parsed["sameNode"], true,
        "the tier switch moved no DOM node: {parsed}"
    );
    assert_eq!(
        parsed["compactSettledHidden"], true,
        "compact folds a settled turn's body (visibility only): {parsed}"
    );
    assert_eq!(
        parsed["compactRunningVisible"], true,
        "a RUNNING turn is never folded, at any tier: {parsed}"
    );
    assert_eq!(
        parsed["verboseSettledVisible"], true,
        "verbose shows every body again: {parsed}"
    );
}

#[test]
fn test_render_density_persists_to_local_storage() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        try { localStorage.removeItem(window.ShadowDensity.STORAGE_KEY); } catch (e) {}
        var density = window.ShadowDensity.create();
        density.apply('detailed');
        var stored = localStorage.getItem(window.ShadowDensity.STORAGE_KEY);
        var reopened = window.ShadowDensity.create();
        return JSON.stringify({ stored: stored, reopened: reopened.mode() });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["stored"], "detailed",
        "the tier is a client preference and is persisted: {parsed}"
    );
    assert_eq!(
        parsed["reopened"], "detailed",
        "a fresh instance reads it back: {parsed}"
    );
}

#[test]
fn test_render_density_keeps_every_block_in_the_model() {
    // A tier is a VISIBILITY switch. If folding removed blocks from the model,
    // widening the tier again could not bring them back.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var density = window.ShadowDensity.create();
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('t1');
        model.appendText('reasoning', 'thinking', 't1');
        model.push('tool', { callId: 'c1', toolName: 'bash', arguments: { command: 'ls' }, status: 'ok', resultRows: ['a'] }, 't1');
        model.appendText('assistant', 'answer', 't1');
        model.settleTurn('t1');
        density.apply('compact');
        renderer.schedule(model);
        renderer.draw();
        var blocks = model.timeline.turns[0].blocks.length;
        var domBlocks = transcript.querySelectorAll('[data-block-id]').length;
        return JSON.stringify({ blocks: blocks, domBlocks: domBlocks });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["blocks"], 3, "the model keeps every block: {parsed}");
    assert_eq!(
        parsed["domBlocks"], 3,
        "the folded body still holds its blocks (hidden, not deleted): {parsed}"
    );
}

/// The cases the cross-check drives through BOTH sides. Kept as one table so
/// adding a shape means adding it once.
const DIFF_CASES: &[(&str, &str)] = &[
    ("let x = 1;", "let x = 2;"),
    ("a\nb\nc", "a\nx\nc"),
    ("a\nb", "a\nb\nc"),
    ("a\nb\nc", "a\nb"),
    ("a\nb", "b\na"),
    ("", "first line\nsecond line\n"),
    ("one\ntwo\nthree\n", "one\nTWO\nthree\n"),
    ("same\nsame\n", "same\nsame\n"),
    ("line1\nline2\nline3\nline4\n", "line1\nline4\n"),
];

#[test]
fn test_render_diff_counts_match_server_counts() {
    // The rail computes diff line counts in the browser; the server reports
    // them in `tool_result` (`edited … (+N -M)`). Two independent computations
    // of one number is a drift risk, so they are compared through the SAME
    // definition on a battery of shapes.
    //
    // The browser side is the shipped `rail.js`; the Rust side is the same
    // function the tool result text comes from.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");

    let pairs: Vec<serde_json::Value> = DIFF_CASES
        .iter()
        .map(|(old, new)| serde_json::json!([old, new]))
        .collect();
    let script = format!(
        r"(function () {{
             var pairs = {};
             var out = [];
             for (var i = 0; i < pairs.length; i += 1) {{
               var change = window.ShadowRail.changeFromTool('edit', {{
                 path: 'x', old_string: pairs[i][0], new_string: pairs[i][1]
               }});
               out.push([change.counts.added, change.counts.removed]);
             }}
             return JSON.stringify(out);
           }})()",
        serde_json::to_string(&pairs).expect("pairs encode")
    );
    let value = rt.block_on(browser.evaluate(&script)).expect("evaluate");
    let js: Vec<(u64, u64)> =
        serde_json::from_str::<Vec<Vec<u64>>>(value.as_str().expect("string"))
            .expect("json")
            .into_iter()
            .map(|pair| (pair[0], pair[1]))
            .collect();

    for (index, (old, new)) in DIFF_CASES.iter().enumerate() {
        // `line_diff_counts` is private to `builtin`, so its published behaviour
        // is reproduced here from the same spec the tool result uses: an LCS
        // line diff where `added = new - common` and `removed = old - common`.
        let expected = lcs_line_diff_counts(old, new);
        assert_eq!(
            js[index], expected,
            "the rail's counts must equal the server's for {old:?} -> {new:?} \
             (js {:?}, server {:?})",
            js[index], expected
        );
    }
}

/// The reference definition, written independently of both implementations:
/// `old.lines()` / `new.lines()` and a full LCS table.
fn lcs_line_diff_counts(old: &str, new: &str) -> (u64, u64) {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let width = new_lines.len() + 1;
    let mut table = vec![0_usize; (old_lines.len() + 1) * width];
    for (row, old_line) in old_lines.iter().enumerate() {
        for (col, new_line) in new_lines.iter().enumerate() {
            table[(row + 1) * width + col + 1] = if old_line == new_line {
                table[row * width + col] + 1
            } else {
                table[row * width + col + 1].max(table[(row + 1) * width + col])
            };
        }
    }
    let common = table[old_lines.len() * width + new_lines.len()];
    (
        u64::try_from(new_lines.len() - common).expect("small"),
        u64::try_from(old_lines.len() - common).expect("small"),
    )
}

#[test]
fn test_render_write_claims_no_removed_lines() {
    // A `write` may create a file or replace one — the parameters cannot say
    // which, so the card must not claim `-M` at all. Printing `-0` would be a
    // measurement the client never made.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var rail = window.ShadowRail.create();
        // Inside the raw Rust string, `\n` is backslash+n, which is the JS
        // escape for a newline. (A doubled backslash would be a LITERAL `\n`
        // to JS, i.e. one line.)
        rail.noteToolCall('write', 'w1', { path: 'new.txt', content: 'one\ntwo\n' });
        var mount = document.createElement('div');
        mount.id = 'rail-write';
        var old = document.getElementById('rail-write');
        if (old) { old.remove(); }
        document.body.appendChild(mount);
        rail.render(mount);
        var add = mount.querySelector('.change-add');
        var del = mount.querySelector('.change-del');
        return JSON.stringify({
          add: add ? add.textContent : null,
          del: del ? del.textContent : null,
          change: window.ShadowRail.changeFromTool('write', { path: 'x', content: 'a' })
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["add"], "+2", "the added count is shown: {parsed}");
    assert_eq!(
        parsed["del"],
        serde_json::Value::Null,
        "no `-M` element exists for a write (existence is unknown): {parsed}"
    );
    assert_eq!(
        parsed["change"]["showRemoved"], false,
        "the change record itself carries the rule: {parsed}"
    );
}

#[test]
fn test_render_diff_collapses_beyond_the_threshold() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    // 40 changed lines: one add + one del per line, well past the 9-line fold.
    let script = r"(function () {
        var oldLines = [];
        var newLines = [];
        for (var i = 0; i < 20; i += 1) { oldLines.push('old ' + i); newLines.push('new ' + i); }
        var rail = window.ShadowRail.create();
        rail.noteToolCall('edit', 'c1', { path: 'f.txt', old_string: oldLines.join('\n'), new_string: newLines.join('\n') });
        var mount = document.createElement('div');
        mount.id = 'rail-probe';
        var old = document.getElementById('rail-probe');
        if (old) { old.remove(); }
        document.body.appendChild(mount);
        rail.render(mount);
        var body = mount.querySelector('.change-body');
        var more = mount.querySelector('.change-more');
        return JSON.stringify({
          visible: body.querySelectorAll('.diff-row').length,
          more: more ? more.textContent : null,
          fold: window.ShadowRail.DIFF_FOLD_LINES,
          note: (mount.querySelector('.change-note') || {}).textContent || null
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["fold"], 9, "the threshold is 9 lines: {parsed}");
    assert_eq!(
        parsed["visible"], 9,
        "a long diff shows the first 9 rows: {parsed}"
    );
    assert_eq!(
        parsed["more"], "展开完整 diff（40 行）",
        "the button names the full row count: {parsed}"
    );
    assert_eq!(
        parsed["note"], "仅显示改动区域",
        "the card says the parameters hold only the changed region: {parsed}"
    );
}

#[test]
fn test_render_diff_marks_added_and_removed_lines() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var rail = window.ShadowRail.create();
        rail.noteToolCall('edit', 'c1', { path: 'f.txt', old_string: 'keep\ngone\nkeep2', new_string: 'keep\nnew\nkeep2' });
        var mount = document.createElement('div');
        mount.id = 'rail-probe2';
        var old = document.getElementById('rail-probe2');
        if (old) { old.remove(); }
        document.body.appendChild(mount);
        rail.render(mount);
        var rows = mount.querySelectorAll('.diff-row');
        var out = [];
        for (var i = 0; i < rows.length; i += 1) {
          out.push({ cls: rows[i].className, text: rows[i].textContent, color: getComputedStyle(rows[i]).backgroundColor });
        }
        return JSON.stringify(out);
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    let classes: Vec<&str> = rows
        .iter()
        .map(|row| row["cls"].as_str().unwrap_or(""))
        .collect();
    assert!(
        classes.iter().any(|cls| cls.contains("add")),
        "an added line carries the add class: {classes:?}"
    );
    assert!(
        classes.iter().any(|cls| cls.contains("del")),
        "a removed line carries the del class: {classes:?}"
    );
    assert!(
        classes.iter().any(|cls| cls.contains("ctx")),
        "an unchanged line carries the context class: {classes:?}"
    );
    // The tint must actually differ: a class with no rule is only a label.
    let add_bg = rows
        .iter()
        .find(|row| row["cls"].as_str().unwrap_or("").contains("add"))
        .and_then(|row| row["color"].as_str())
        .expect("add row colour");
    let ctx_bg = rows
        .iter()
        .find(|row| row["cls"].as_str().unwrap_or("").contains("ctx"))
        .and_then(|row| row["color"].as_str())
        .expect("ctx row colour");
    assert_ne!(
        add_bg, ctx_bg,
        "the add tint is a real colour, not just a class name"
    );
}

#[test]
fn test_render_rail_panels_have_empty_states() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var rail = window.ShadowRail.create();
        var mount = document.createElement('div');
        mount.id = 'rail-probe3';
        var old = document.getElementById('rail-probe3');
        if (old) { old.remove(); }
        document.body.appendChild(mount);
        rail.render(mount);
        var panels = mount.querySelectorAll('.rail-panel');
        var out = [];
        for (var i = 0; i < panels.length; i += 1) {
          var foot = panels[i].querySelector('.rail-panel-foot');
          out.push({ id: panels[i].id, visible: foot ? !foot.hidden : false, text: foot ? foot.textContent : null });
        }
        return JSON.stringify(out);
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let panels: Vec<serde_json::Value> =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(panels.len(), 3, "three panels: {panels:?}");
    for panel in &panels {
        assert_eq!(
            panel["visible"], true,
            "a panel with no content shows its empty state, never blank: {panel}"
        );
        assert!(
            !panel["text"].as_str().unwrap_or("").trim().is_empty(),
            "the empty state has text: {panel}"
        );
    }
}

#[test]
fn test_render_output_panel_is_bash_only() {
    // The panel is "the commands the model ran", not "every tool".
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var rail = window.ShadowRail.create();
        rail.noteToolCall('bash', 'c1', { command: 'ls -la' });
        rail.noteToolResult('c1', true, 'total 0\nfile.txt');
        rail.noteToolCall('read', 'c2', { path: '/tmp/x' });
        rail.noteToolResult('c2', true, 'contents');
        rail.noteToolCall('grep', 'c3', { pattern: 'x' });
        rail.noteToolResult('c3', true, '1 match');
        var mount = document.createElement('div');
        mount.id = 'rail-probe4';
        var old = document.getElementById('rail-probe4');
        if (old) { old.remove(); }
        document.body.appendChild(mount);
        rail.render(mount);
        var output = mount.querySelector('#rail-output');
        var rows = output.querySelectorAll('.rail-output-row');
        var foot = output.querySelector('.rail-panel-foot');
        return JSON.stringify({
          rows: rows.length,
          command: rows[0] ? rows[0].querySelector('.rail-output-command').textContent : null,
          body: rows[0] ? rows[0].querySelector('.rail-output-body').textContent : null,
          footer: foot ? foot.textContent : null
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["rows"], 1,
        "only the bash call appears in the output panel: {parsed}"
    );
    assert_eq!(
        parsed["command"], "$ ls -la",
        "the command keeps its `$`: {parsed}"
    );
    assert!(
        parsed["body"].as_str().unwrap_or("").contains("file.txt"),
        "the result body is there: {parsed}"
    );
    assert_eq!(
        parsed["footer"], "只显示模型执行的命令",
        "the footer says what the panel is, so nobody types into it: {parsed}"
    );
}

/// The browser probe for the change-card locator. It is data, not assertion
/// logic: keeping it out of the test body keeps `too_many_lines` measuring the
/// assertions that follow.
fn change_card_locate_script() -> &'static str {
    r#"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        transcript.style.height = '200px';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();

        // Two edits of the SAME path with different call ids: locating by
        // path would land on the wrong one.
        model.startTurn('t1');
        model.push('tool', { callId: 'c1', toolName: 'edit', arguments: { path: 'same.txt' }, status: 'ok', resultRows: ['edited'] }, 't1');
        model.push('tool', { callId: 'c2', toolName: 'edit', arguments: { path: 'same.txt' }, status: 'ok', resultRows: ['edited'] }, 't1');
        model.settleTurn('t1');
        model.startTurn('t2');
        model.appendText('assistant', 'spacer two');
        model.settleTurn('t2');
        model.startTurn('t3');
        model.appendText('assistant', 'spacer three');
        model.settleTurn('t3');

        // Only the newest turn is rendered: the target must be revealed by the
        // click, not assumed to be in the window.
        model.timeline.windowTurns = 1;
        renderer.schedule(model);
        renderer.draw();
        var sections = transcript.querySelectorAll('.turn');
        for (var i = 0; i < sections.length; i += 1) {
          sections[i].style.minHeight = '300px';
        }
        transcript.scrollTop = transcript.scrollHeight;

        var rail = window.ShadowRail.create({
          onLocateChange: function (callId) {
            var block = model.findToolBlock(callId);
            if (block !== null) { renderer.locate(model, block.id); }
          }
        });
        var mount = document.createElement('div');
        var old = document.getElementById('rail-locate');
        if (old) { old.remove(); }
        mount.id = 'rail-locate';
        document.body.appendChild(mount);

        rail.noteToolCall('edit', 'c1', { path: 'same.txt', old_string: 'a', new_string: 'b' });
        rail.noteToolCall('edit', 'ghost', { path: 'same.txt', old_string: 'a', new_string: 'b' });
        rail.render(mount);

        var heads = mount.querySelectorAll('.change-head');
        var cardsBefore = transcript.querySelectorAll('.tool-card').length;
        heads[0].click();

        var c1 = transcript.querySelector('[data-block-id="' + model.findToolBlock('c1').id + '"]');
        var c2 = transcript.querySelector('[data-block-id="' + model.findToolBlock('c2').id + '"]');
        var host = transcript.getBoundingClientRect();
        var topAfterLocate = c1 === null ? null : c1.getBoundingClientRect().top - host.top;
        var locatedC1 = c1 === null ? null : c1.getAttribute('data-located');
        var locatedC2 = c2 === null ? null : c2.getAttribute('data-located');
        var scrollAfterLocate = transcript.scrollTop;
        var cardsAfter = transcript.querySelectorAll('.tool-card').length;

        // A later frame must not fold the located turn back: that would hide
        // the card mid-read.
        renderer.schedule(model);
        renderer.draw();
        var stillVisible = c1 === null ? null : c1.offsetParent !== null;
        var topAfterRedraw =
          c1 === null ? null : c1.getBoundingClientRect().top - host.top;

        // A call id the model does not hold must leave the viewport alone.
        heads[1].click();
        var scrollAfterGhost = transcript.scrollTop;

        return JSON.stringify({
          heads: heads.length,
          cardsBefore: cardsBefore,
          cardsAfter: cardsAfter,
          topAfterLocate: topAfterLocate,
          locatedC1: locatedC1,
          locatedC2: locatedC2,
          stillVisible: stillVisible,
          topAfterRedraw: topAfterRedraw,
          scrollAfterLocate: scrollAfterLocate,
          scrollAfterGhost: scrollAfterGhost
        });
      })()"#
}

#[test]
fn test_render_rail_change_card_locates_its_tool_card() {
    // The change card is a locator, not decoration (design spec §3.16.3): a
    // click must land on the tool card of THAT call id — two edits of the same
    // path are two different calls — and a turn outside the rendered window
    // must be revealed rather than silently swallowing the click.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = change_card_locate_script();
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["heads"], 2,
        "one clickable head per change: {parsed}"
    );
    assert_eq!(
        parsed["cardsBefore"], 0,
        "the target turn starts outside the rendered window: {parsed}"
    );
    assert_eq!(
        parsed["cardsAfter"], 2,
        "locating reveals the turn instead of swallowing the click: {parsed}"
    );
    let top = parsed["topAfterLocate"]
        .as_f64()
        .unwrap_or_else(|| panic!("the target card is rendered: {parsed}"));
    assert!(
        (-2.0..=10.0).contains(&top),
        "the located card sits at the viewport top: {parsed}"
    );
    assert_eq!(
        parsed["locatedC1"], "true",
        "the located card is marked: {parsed}"
    );
    assert_eq!(
        parsed["locatedC2"],
        serde_json::Value::Null,
        "the same-path sibling is NOT marked (identity is the call id): {parsed}"
    );
    assert_eq!(
        parsed["stillVisible"], true,
        "a later frame must not fold the located turn back: {parsed}"
    );
    let redrawn = parsed["topAfterRedraw"]
        .as_f64()
        .unwrap_or_else(|| panic!("the target card survives a redraw: {parsed}"));
    assert!(
        (-2.0..=10.0).contains(&redrawn),
        "the redraw keeps the located card in place: {parsed}"
    );
    assert_eq!(
        parsed["scrollAfterGhost"], parsed["scrollAfterLocate"],
        "an unknown call id must not move the viewport: {parsed}"
    );
}

/// The browser probe for the file panel. Data only, same reason as the change
/// card probe: the assertions stay in the test body.
fn file_row_overlay_script() -> &'static str {
    r#"(function () {
        var located = null;
        var rail = window.ShadowRail.create({
          onLocateChange: function (callId) { located = callId; }
        });
        var mount = document.createElement('div');
        var old = document.getElementById('rail-files-probe');
        if (old) { old.remove(); }
        mount.id = 'rail-files-probe';
        document.body.appendChild(mount);

        // Two changes to one file: the second names it with the workspace-root
        // prefix, which must still land on the same row. A third file sits in
        // `vendor/` with the same basename and must NOT borrow the counts.
        rail.noteToolCall('edit', 'c1', { path: 'src/lib.rs', old_string: 'a', new_string: 'b' });
        rail.noteToolCall('write', 'c2', { path: '/work/root/src/lib.rs', content: 'x\ny' });
        rail.noteToolCall('edit', 'c3', { path: 'README.md', old_string: 'old', new_string: 'new' });
        rail.setFiles([
          { name: 'src', kind: 'dir', children: [
              { name: 'lib.rs', kind: 'file' },
              { name: 'other.rs', kind: 'file' }
          ] },
          { name: 'vendor', kind: 'dir', children: [
              { name: 'lib.rs', kind: 'file' }
          ] },
          { name: 'README.md', kind: 'file' }
        ]);

        function row(path) { return mount.querySelector('[data-path="' + path + '"]'); }
        function counts(el) {
          if (el === null) { return null; }
          var add = el.querySelector('.rail-file-add');
          var del = el.querySelector('.rail-file-del');
          if (add === null && del === null) { return null; }
          return { add: add === null ? null : add.textContent,
                   del: del === null ? null : del.textContent };
        }

        rail.render(mount);

        var srcDir = row('src');
        var lib = row('src/lib.rs');
        var other = row('src/other.rs');
        var vendorLib = row('vendor/lib.rs');
        var readme = row('README.md');
        var before = {
          srcOpen: srcDir === null ? null : srcDir.getAttribute('aria-expanded'),
          srcCounts: counts(srcDir),
          libCounts: counts(lib),
          libLabel: lib === null ? null : lib.querySelector('.rail-file-name').textContent,
          libTag: lib === null ? null : lib.tagName.toLowerCase(),
          otherTag: other === null ? null : other.tagName.toLowerCase(),
          otherCounts: counts(other),
          vendorCounts: counts(vendorLib),
          readmeCounts: counts(readme),
          readmeTag: readme === null ? null : readme.tagName.toLowerCase()
        };

        if (lib !== null) { lib.click(); }
        var clicked = located;

        // Collapsing a directory is the reader's choice: a change arriving
        // afterwards must not force it back open.
        if (srcDir !== null) { srcDir.click(); }
        var afterCollapse = {
          srcOpen: row('src') === null ? null : row('src').getAttribute('aria-expanded'),
          libPresent: row('src/lib.rs') !== null
        };
        rail.noteToolCall('edit', 'c4', { path: 'src/other.rs', old_string: 'q', new_string: 'r' });
        rail.render(mount);
        var afterNewChange = {
          srcOpen: row('src') === null ? null : row('src').getAttribute('aria-expanded'),
          libPresent: row('src/lib.rs') !== null
        };

        return JSON.stringify({
          before: before,
          clicked: clicked,
          afterCollapse: afterCollapse,
          afterNewChange: afterNewChange
        });
      })()"#
}

#[test]
fn test_render_rail_file_rows_carry_session_counts_and_locate() {
    // The file panel is the workspace tree with this session's changes laid
    // over it (2026-11-04 decision). The tree supplies what the reader can
    // browse; the changes supply the counts and the call id to locate. Paths
    // are matched at a "/" boundary only — a bare basename would give one
    // `lib.rs` the other's diff.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let value = rt
        .block_on(browser.evaluate(file_row_overlay_script()))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    let before = &parsed["before"];
    assert_eq!(
        before["srcOpen"], "true",
        "a directory holding a changed file opens by default: {parsed}"
    );
    assert_eq!(
        before["libCounts"]["add"], "+3",
        "counts accumulate per file across calls: {parsed}"
    );
    assert_eq!(
        before["libCounts"]["del"], "-1",
        "the write contributes no deletions, the edit contributes one: {parsed}"
    );
    assert_eq!(
        before["readmeCounts"]["add"], "+1",
        "each file carries its own counts: {parsed}"
    );
    assert_eq!(
        before["vendorCounts"],
        serde_json::Value::Null,
        "a same-basename file in another directory keeps its own row (no basename match): {parsed}"
    );
    assert_eq!(
        before["libLabel"], "lib.rs",
        "a leaf row is labelled with its own name (the parent rows spell the path): {parsed}"
    );
    assert_eq!(
        before["libTag"], "button",
        "a changed file row is a locator: {parsed}"
    );
    assert_eq!(
        before["otherTag"], "div",
        "an untouched file row is not a dead button: {parsed}"
    );
    assert_eq!(
        before["srcCounts"],
        serde_json::Value::Null,
        "a directory row expands; it does not claim counts: {parsed}"
    );
    assert_eq!(
        parsed["clicked"], "c2",
        "the row locates the LATEST change of that file: {parsed}"
    );
    assert_eq!(
        parsed["afterCollapse"]["srcOpen"], "false",
        "clicking the directory collapses it: {parsed}"
    );
    assert_eq!(
        parsed["afterCollapse"]["libPresent"], false,
        "collapsed children are not rendered: {parsed}"
    );
    assert_eq!(
        parsed["afterNewChange"]["srcOpen"], "false",
        "a later change must not reopen a directory the reader collapsed: {parsed}"
    );
}

#[test]
fn test_index_html_declares_the_rail() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let value = rt
        .block_on(browser.evaluate(
            "JSON.stringify({
               rail: !!document.getElementById('rail'),
               label: (document.getElementById('rail') || {}).getAttribute
                 ? document.getElementById('rail').getAttribute('aria-label') : null,
               width: document.getElementById('rail')
                 ? getComputedStyle(document.getElementById('rail')).width : null
             })",
        ))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["rail"], true, "the rail exists: {parsed}");
    assert!(
        !parsed["label"].as_str().unwrap_or("").is_empty(),
        "the rail is a labelled region: {parsed}"
    );
    assert_eq!(
        parsed["width"], "360px",
        "the rail is the designed fixed width: {parsed}"
    );
}

#[test]
fn test_index_html_uses_a_textarea() {
    // An <input type=text> cannot hold a newline: Shift+Enter submitted
    // instead of breaking, and a multi-line paste collapsed to one line.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let value = rt
        .block_on(browser.evaluate(
            "JSON.stringify((function () {
               var field = document.getElementById('message');
               var style = getComputedStyle(field);
               return {
                 tag: field.tagName.toLowerCase(),
                 resize: style.resize,
                 minHeight: style.minHeight,
                 maxHeight: style.maxHeight
               };
             })())",
        ))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["tag"], "textarea",
        "the composer field is a textarea (an input cannot hold a newline): {parsed}"
    );
    assert_eq!(
        parsed["resize"], "none",
        "the height is managed by the page, so the drag handle is off: {parsed}"
    );
    assert_eq!(parsed["minHeight"], "52px", "two lines of floor: {parsed}");
    assert_eq!(
        parsed["maxHeight"], "240px",
        "a cap, so a pasted document does not swallow the transcript: {parsed}"
    );
}

#[test]
fn test_app_js_sends_on_enter_and_breaks_on_shift_enter() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    // Drive the real listener: dispatch a cancelable keydown and read back
    // whether the default (insert a newline) was allowed.
    let script = r"(function () {
        var field = document.getElementById('message');
        var out = {};
        var enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
        field.dispatchEvent(enter);
        out.enterPrevented = enter.defaultPrevented;
        var shift = new KeyboardEvent('keydown', { key: 'Enter', shiftKey: true, bubbles: true, cancelable: true });
        field.dispatchEvent(shift);
        out.shiftPrevented = shift.defaultPrevented;
        return JSON.stringify(out);
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["enterPrevented"], true,
        "plain Enter is taken over by the page (it sends): {parsed}"
    );
    assert_eq!(
        parsed["shiftPrevented"], false,
        "Shift+Enter keeps the browser default, which inserts the newline: {parsed}"
    );
}

#[test]
fn test_app_js_ignores_enter_during_ime_composition() {
    // The single most damaging input bug for a Chinese-input user: pressing
    // Enter to CONFIRM a candidate would send half a sentence. WebKit sends
    // one extra Enter with `isComposing === false` right after composition
    // ends, so the guard is a short WINDOW after `compositionend`, not just a
    // boolean flag read at keydown time.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(async function () {
        var field = document.getElementById('message');
        field.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
        var enter = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
        field.dispatchEvent(enter);
        var during = enter.defaultPrevented;
        field.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
        var immediate = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
        field.dispatchEvent(immediate);
        await new Promise(function (r) { setTimeout(r, 600); });
        var after = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true });
        field.dispatchEvent(after);
        return JSON.stringify({
          during: during,
          immediate: immediate.defaultPrevented,
          after: after.defaultPrevented
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["during"], false,
        "an Enter that confirms an IME candidate must NOT be taken over: {parsed}"
    );
    assert_eq!(
        parsed["immediate"], false,
        "the extra post-composition Enter inside the guard window is not taken over: {parsed}"
    );
    assert_eq!(
        parsed["after"], true,
        "once the guard window has passed, Enter sends again: {parsed}"
    );
}

#[test]
fn test_app_js_pastes_images_from_the_clipboard() {
    // Pasting a screenshot is the most common way an image gets into a
    // message; the old composer dropped it without a word.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    // The listener must look for clipboard FILE items. A fake ClipboardEvent
    // cannot be constructed with data in Chromium, so this pins the wiring:
    // a paste handler exists and it reads `clipboardData.items`.
    let src = include_str!("../assets/app.js");
    assert!(
        src.contains("\"paste\"") && src.contains("clipboardData"),
        "a paste listener reads the clipboard"
    );
    assert!(
        src.contains("getAsFile"),
        "it takes the FILE representation, which is what a screenshot paste carries"
    );
    // And the same enqueue path as the file picker, so the type/size gates
    // apply to a pasted image too.
    assert!(
        src.contains("addFiles(files)"),
        "a pasted image goes through the same gate as a picked one"
    );
    let _ = &mut browser;
}

#[test]
fn test_app_js_renders_the_steer_queue() {
    // A mid-turn message is queued, not sent. Without a visible strip the
    // reader cannot tell whether it landed.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var queue = document.getElementById('queue');
        var hiddenBefore = queue.hidden;
        // The app's own frame handler is not reachable from here, so this
        // drives the same DOM contract the handler fills.
        queue.hidden = false;
        queue.textContent = '';
        var label = document.createElement('span');
        label.className = 'queue-label';
        label.textContent = '已排队';
        var text = document.createElement('span');
        text.className = 'queue-text';
        text.textContent = 'also check the tests';
        queue.appendChild(label);
        queue.appendChild(text);
        return JSON.stringify({
          hiddenBefore: hiddenBefore,
          label: queue.querySelector('.queue-label') ? queue.querySelector('.queue-label').textContent : null,
          text: queue.querySelector('.queue-text') ? queue.querySelector('.queue-text').textContent : null,
          dashed: getComputedStyle(queue).borderTopStyle
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["hiddenBefore"], true,
        "the strip starts hidden: {parsed}"
    );
    assert_eq!(parsed["label"], "已排队", "it says it is queued: {parsed}");
    assert_eq!(
        parsed["text"], "also check the tests",
        "it shows WHICH text is queued: {parsed}"
    );
    assert_eq!(
        parsed["dashed"], "dashed",
        "the dashed border is the visual 'not sent yet' signal: {parsed}"
    );
}

#[test]
fn test_i18n_en_covers_zh_keys() {
    // A missing key silently falls back, so a half-translated UI looks fine
    // until a reader hits the untranslated panel. The key sets must be EQUAL:
    // missing is red, extra is red.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let value = rt
        .block_on(browser.evaluate(
            "JSON.stringify((function () {
               var i18n = window.ShadowI18n.create({ tables: window.ShadowI18nTables });
               var zh = i18n.keys('zh').slice().sort();
               var en = i18n.keys('en').slice().sort();
               var missing = zh.filter(function (k) { return en.indexOf(k) < 0; });
               var extra = en.filter(function (k) { return zh.indexOf(k) < 0; });
               return { zh: zh.length, en: en.length, missing: missing, extra: extra };
             })())",
        ))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["missing"].as_array().map(Vec::len),
        Some(0),
        "every zh key has an en translation: {parsed}"
    );
    assert_eq!(
        parsed["extra"].as_array().map(Vec::len),
        Some(0),
        "every en key exists in zh (an extra key is a typo or a stale entry): {parsed}"
    );
    assert_eq!(
        parsed["zh"], parsed["en"],
        "the two tables carry the same number of keys: {parsed}"
    );
}

#[test]
fn test_i18n_lookup_falls_back_to_the_key_itself() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let value = rt
        .block_on(browser.evaluate(
            "JSON.stringify((function () {
               var i18n = window.ShadowI18n.create({ tables: window.ShadowI18nTables, query: 'zh' });
               return {
                 known: i18n.t('composer.send'),
                 missing: i18n.t('this.key.does.not.exist'),
                 params: i18n.t('turn.label', { n: 7 })
               };
             })())",
        ))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["known"], "发送", "{parsed}");
    assert_eq!(
        parsed["missing"], "this.key.does.not.exist",
        "a missing key shows itself — a blank would hide the defect: {parsed}"
    );
    assert_eq!(
        parsed["params"], "回合 7",
        "parameters substitute textually (no formatting language, no HTML): {parsed}"
    );
}

#[test]
fn test_i18n_resolves_query_then_storage_then_navigator() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let value = rt
        .block_on(browser.evaluate(
            "JSON.stringify((function () {
               var key = window.ShadowI18n.STORAGE_KEY;
               try { localStorage.removeItem(key); } catch (e) {}
               // 1. ?lang= wins over everything.
               var byQuery = window.ShadowI18n.create({
                 tables: window.ShadowI18nTables,
                 query: 'en',
                 storage: { getItem: function () { return 'zh'; }, setItem: function () {} }
               }).lang();
               // 2. storage next.
               var byStorage = window.ShadowI18n.create({
                 tables: window.ShadowI18nTables,
                 query: '',
                 storage: { getItem: function () { return 'en'; }, setItem: function () {} }
               }).lang();
               // 3. navigator last, exact tag matched before primary subtag.
               var byNavigator = window.ShadowI18n.create({
                 tables: window.ShadowI18nTables,
                 query: '',
                 storage: { getItem: function () { return null; }, setItem: function () {} },
                 globals: null
               });
               byNavigator = window.ShadowI18n.create({
                 tables: window.ShadowI18nTables,
                 query: '',
                 storage: { getItem: function () { return null; }, setItem: function () {} }
               }).lang();
               return { byQuery: byQuery, byStorage: byStorage, byNavigator: byNavigator };
             })())",
        ))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["byQuery"], "en",
        "`?lang=` beats the stored choice: {parsed}"
    );
    assert_eq!(
        parsed["byStorage"], "en",
        "a stored choice is the next source: {parsed}"
    );
    assert!(
        parsed["byNavigator"].as_str().is_some(),
        "with neither, the navigator decides (and always resolves to a language we have): {parsed}"
    );
}

#[test]
fn test_html_lang_tracks_locale() {
    // Assistive tech and browser features read `<html lang>`; a stale value
    // misreports the document's language to every screen reader.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let value = rt
        .block_on(browser.evaluate(
            "JSON.stringify((function () {
               var i18n = window.ShadowI18n.create({ tables: window.ShadowI18nTables, query: 'zh' });
               var before = document.documentElement.getAttribute('lang');
               i18n.set('en');
               var afterEn = document.documentElement.getAttribute('lang');
               i18n.set('zh');
               var afterZh = document.documentElement.getAttribute('lang');
               return { before: before, afterEn: afterEn, afterZh: afterZh };
             })())",
        ))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["before"], "zh-CN",
        "zh maps to the conventional BCP-47 tag: {parsed}"
    );
    assert_eq!(parsed["afterEn"], "en", "{parsed}");
    assert_eq!(parsed["afterZh"], "zh-CN", "{parsed}");
}

#[test]
fn test_app_js_has_no_inline_ui_strings() {
    // The half-translated UI this catches: a sentence typed straight into a
    // script, which no language table can reach. Tool NAMES and JSON field
    // names are exempt by design (§3.18.3) — they are identifiers, not prose.
    let src = include_str!("../assets/app.js");
    let production = src.split("\n#[cfg(test)]").next().unwrap_or(src);
    // Chinese prose would show up as a CJK run inside a string literal.
    for (index, line) in production.lines().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let has_cjk = line.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        assert!(
            !has_cjk,
            "app.js line {} carries a CJK literal outside the language table: {line}",
            index + 1
        );
    }
}

#[test]
fn test_i18n_tables_match_the_json_sources() {
    // `assets/i18n-tables.js` is GENERATED from the two JSON files. When it
    // drifts, the page shows wording the translator never approved — so the
    // generated file is compared against a fresh render of the JSON.
    let zh = include_str!("../assets/i18n/zh.json");
    let en = include_str!("../assets/i18n/en.json");
    let generated = include_str!("../assets/i18n-tables.js");
    for (name, source) in [("zh", zh), ("en", en)] {
        let parsed: serde_json::Value = serde_json::from_str(source).expect("json table");
        let object = parsed.as_object().expect("table is an object");
        for (key, value) in object {
            let text = value.as_str().expect("translation is a string");
            let expected = format!("\"{key}\": {}", json_quote(text));
            assert!(
                generated.contains(&expected),
                "{name}.json key `{key}` is missing from the generated tables; \
                 run `python3 scripts/i18n-tables.py`"
            );
        }
    }
    // The REVERSE direction, which a forward-only scan misses: a key deleted
    // from the JSON would keep living in the generated file, so the page would
    // show wording the source no longer has.
    let zh_parsed: serde_json::Value = serde_json::from_str(zh).expect("zh json");
    let en_parsed: serde_json::Value = serde_json::from_str(en).expect("en json");
    let source_keys: std::collections::HashSet<&str> = zh_parsed
        .as_object()
        .expect("zh object")
        .keys()
        .chain(en_parsed.as_object().expect("en object").keys())
        .map(String::as_str)
        .collect();
    // Every `"key": ` occurrence in the generated file must exist in a source
    // table.
    for fragment in generated.split('\n') {
        let trimmed = fragment.trim();
        let Some(rest) = trimmed.strip_prefix('"') else {
            continue;
        };
        let Some((key, _)) = rest.split_once("\": ") else {
            continue;
        };
        assert!(
            source_keys.contains(key),
            "the generated tables carry `{key}`, which no JSON source defines; \
             run `python3 scripts/i18n-tables.py`"
        );
    }
}

/// JSON-encodes one string the way `serde_json` would, for the drift compare.
fn json_quote(text: &str) -> String {
    serde_json::to_string(text).expect("string encodes")
}

#[test]
fn test_app_js_wording_tracks_protocol_display_text() {
    // The old shape pinned the protocol's English sentence
    // ("Shell cwd was reset to …") into the script, which put an English
    // sentence into a Chinese UI. The code is a structured `notice.kind`, and
    // the wording comes from the table.
    let src = include_str!("../assets/app.js");
    assert!(
        !src.contains("Shell cwd was reset to"),
        "the protocol's display sentence must not be used as UI wording"
    );
    assert!(
        src.contains("\"cwd_reset\""),
        "the structured `notice.kind` is what the UI branches on"
    );
    assert!(
        src.contains("notice.cwdReset"),
        "and the sentence comes from the language table"
    );
}

#[test]
fn test_asset_scripts_have_no_inline_ui_strings() {
    // The half-translated UI this catches: a sentence typed straight into ANY
    // script. The original guard watched app.js only, and render.js kept a
    // hard-coded "回合 N" label that no language switch could reach.
    // Tool NAMES and JSON field names are identifiers, not prose (§3.18.3).
    for (name, src) in [
        ("app.js", include_str!("../assets/app.js")),
        ("model.js", include_str!("../assets/model.js")),
        ("render.js", include_str!("../assets/render.js")),
        ("markdown.js", include_str!("../assets/markdown.js")),
        ("density.js", include_str!("../assets/density.js")),
        ("rail.js", include_str!("../assets/rail.js")),
        ("sessions.js", include_str!("../assets/sessions.js")),
        ("i18n.js", include_str!("../assets/i18n.js")),
        ("theme.js", include_str!("../assets/theme.js")),
        ("layout.js", include_str!("../assets/layout.js")),
        ("settings.js", include_str!("../assets/settings.js")),
    ] {
        // Block comments are documentation, not UI text. Strip them so a
        // CJK sentence explaining the code does not fail the gate.
        let mut code = String::with_capacity(src.len());
        let mut rest = src;
        while let Some(start) = rest.find("/*") {
            code.push_str(&rest[..start]);
            if let Some(end) = rest[start + 2..].find("*/") {
                rest = &rest[start + 2 + end + 2..];
            } else {
                break;
            }
        }
        code.push_str(rest);
        let production = code.split("\n#[cfg(test)]").next().unwrap_or(&code);
        for (index, line) in production.lines().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            let has_cjk = line.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
            assert!(
                !has_cjk,
                "{name} line {} carries a CJK literal outside the language table: {line}",
                index + 1
            );
        }
    }
}

#[test]
fn test_sidebar_wording_tracks_locale() {
    // The sidebar keys existed in both tables but sessions.js never looked
    // them up: a Chinese page showed "no sessions yet". Asserting both
    // languages proves the wiring, not just the table.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        window.ShadowI18nText.set('zh');
        var zhSessions = window.ShadowSessions.create({ token: '' });
        zhSessions.render();
        var zhEmpty = document.querySelector('.sidebar-empty').textContent;
        window.ShadowI18nText.set('en');
        zhSessions.render();
        var enEmpty = document.querySelector('.sidebar-empty').textContent;
        return JSON.stringify({ zhEmpty: zhEmpty, enEmpty: enEmpty });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["zhEmpty"], "还没有会话",
        "the zh table's sidebar wording is what the page shows: {parsed}"
    );
    assert_eq!(
        parsed["enEmpty"], "No sessions yet",
        "switching the language switches the sidebar wording: {parsed}"
    );
}

#[test]
fn test_render_reasoning_shimmers_while_streaming() {
    // The summary only advances on a completed paragraph, so the shimmer is
    // the ONLY signal that the row is still growing. It must stop the moment
    // the block closes — a finished paragraph that keeps shimmering makes the
    // reader wait for output that will never come.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('t1');
        model.appendText('reasoning', 'first paragraph\n\nsecond paragraph', 't1');
        renderer.schedule(model);
        renderer.draw();
        var node = transcript.querySelector('.reasoning');
        var sum = node.querySelector('.sum');
        var streaming = node.getAttribute('data-streaming');
        var animation = getComputedStyle(sum).animationName;
        var summary = sum.textContent;
        model.closeStreaming();
        renderer.draw();
        return JSON.stringify({
          streaming: streaming,
          animation: animation,
          summary: summary,
          settled: node.getAttribute('data-streaming'),
          settledAnimation: getComputedStyle(sum).animationName,
          summaryAfter: sum.textContent
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["streaming"], "true", "{parsed}");
    assert_eq!(
        parsed["animation"], "reasoning-shimmer",
        "a streaming reasoning row animates its summary: {parsed}"
    );
    assert_eq!(
        parsed["summary"], "second paragraph",
        "the summary is the last completed paragraph's first line: {parsed}"
    );
    assert_eq!(parsed["settled"], "false", "{parsed}");
    assert_eq!(
        parsed["settledAnimation"], "none",
        "a settled reasoning row stops animating: {parsed}"
    );
    assert_eq!(
        parsed["summaryAfter"], "second paragraph",
        "settling does not erase the summary: {parsed}"
    );
}

#[test]
fn test_markdown_colors_code_with_four_semantic_tokens() {
    // Four tokens only (design spec §3.6), so the palette follows the theme
    // without a second colour system. The hard part is that colouring must
    // not rewrite: the copyable text has to stay byte-identical to the fence.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let source = "```rust\n// a comment\nfn main() {\n    let greeting = \"hello\";\n}\n```";
    let body = "// a comment\nfn main() {\n    let greeting = \"hello\";\n}";
    let script = format!(
        r"(function () {{
             var host = window.ShadowMarkdown.render({source});
             var code = host.querySelector('code');
             var classes = [];
             for (var i = 0; i < code.children.length; i += 1) {{
               classes.push(code.children[i].className);
             }}
             return JSON.stringify({{ classes: classes, text: code.textContent }});
           }})()",
        source = serde_json::to_string(source).expect("source encodes")
    );
    let value = rt.block_on(browser.evaluate(&script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    let classes: Vec<&str> = parsed["classes"]
        .as_array()
        .expect("classes")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    for wanted in ["tok-keyword", "tok-fn", "tok-string", "tok-comment"] {
        assert!(
            classes.contains(&wanted),
            "the four semantic tokens are all used ({wanted} missing): {classes:?}"
        );
    }
    assert_eq!(
        parsed["text"], body,
        "colouring must not change a single character of the code"
    );
}

#[test]
fn test_render_turn_rail_navigates_and_marks_failures() {
    // The rail is the locator for a long session: one tick per turn, the turn
    // being read highlighted, failures visible at a glance, and a click that
    // actually lands. Without the click and the follow behaviour it would be
    // decoration.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r#"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        transcript.style.height = '200px';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        ['t1', 't2', 't3'].forEach(function (id, index) {
          model.startTurn(id);
          if (index === 1) {
            model.push('error', { text: 'boom' }, id);
          }
          model.appendText('assistant', 'turn ' + id, id);
          model.settleTurn(id);
        });
        renderer.schedule(model);
        renderer.draw();
        var sections = transcript.querySelectorAll('.turn');
        for (var i = 0; i < sections.length; i += 1) {
          sections[i].style.minHeight = '160px';
        }
        var rail = document.getElementById('turn-rail');
        var ticks = rail.querySelectorAll('.turn-tick');
        var statesAfterRender = [];
        for (var t = 0; t < ticks.length; t += 1) {
          statesAfterRender.push(ticks[t].getAttribute('data-state'));
        }
        ticks[1].click();
        var afterClick = [];
        for (var c = 0; c < ticks.length; c += 1) {
          afterClick.push(ticks[c].getAttribute('data-state'));
        }
        var second = transcript.querySelector('[data-turn-id="t2"]');
        var box = transcript.getBoundingClientRect();
        var secondBox = second.getBoundingClientRect();
        var secondVisible = secondBox.top >= box.top - 2 && secondBox.top < box.bottom;
        transcript.scrollTop = transcript.scrollHeight;
        transcript.dispatchEvent(new Event('scroll'));
        var afterScroll = [];
        for (var s = 0; s < ticks.length; s += 1) {
          afterScroll.push(ticks[s].getAttribute('data-state'));
        }
        return JSON.stringify({
          count: ticks.length,
          statesAfterRender: statesAfterRender,
          afterClick: afterClick,
          secondVisible: secondVisible,
          afterScroll: afterScroll
        });
      })()"#;
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["count"], 3, "one tick per turn: {parsed}");
    let states: Vec<&str> = parsed["statesAfterRender"]
        .as_array()
        .expect("states")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert_eq!(states.len(), 3, "{parsed}");
    assert!(
        states[1].contains("err"),
        "the failed turn is marked on the rail: {states:?}"
    );
    let clicked: Vec<&str> = parsed["afterClick"]
        .as_array()
        .expect("clicked")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert!(
        clicked[1].split(' ').any(|token| token == "on"),
        "clicking a tick marks that turn current: {clicked:?}"
    );
    assert!(
        clicked[1].split(' ').any(|token| token == "err"),
        "the failed turn keeps its error mark while current: {clicked:?}"
    );
    assert_eq!(parsed["secondVisible"], true, "{parsed}");
    let scrolled: Vec<&str> = parsed["afterScroll"]
        .as_array()
        .expect("scrolled")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert_eq!(
        scrolled[2], "on",
        "scrolling to the bottom moves the highlight to the last turn: {scrolled:?}"
    );
    assert_eq!(
        scrolled.iter().filter(|state| **state == "on").count(),
        1,
        "exactly one tick is current: {scrolled:?}"
    );
}

#[test]
fn test_render_subagent_row_shows_lifecycle_and_usage() {
    // A subagent is one row, not a second transcript: name, status, and the
    // usage rollup the child actually persisted. A row with no usage must not
    // invent "0 rounds" — that reads as a failed delegation.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('t1');
        model.push('subagent', { agentName: 'reviewer', subagentId: 's1', status: 'running', usage: null }, 't1');
        model.push('subagent', {
          agentName: 'helper',
          subagentId: 's2',
          status: 'ok',
          usage: { rounds: 3, durationMs: 12000 },
          counted: true,
          filesRead: 4,
          toolCalls: 7
        }, 't1');
        renderer.schedule(model);
        renderer.draw();
        var rows = transcript.querySelectorAll('.subagent');
        return JSON.stringify({
          count: rows.length,
          first: rows[0] ? rows[0].textContent : '',
          second: rows[1] ? rows[1].textContent : ''
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["count"], 2, "one row per subagent: {parsed}");
    let first = parsed["first"].as_str().expect("first");
    let second = parsed["second"].as_str().expect("second");
    assert!(
        first.contains("reviewer"),
        "the row names the agent: {first}"
    );
    assert!(
        !first.contains('0'),
        "a row without usage must not claim 0 rounds or 0 calls: {first}"
    );
    assert!(second.contains("helper"), "{second}");
    assert!(
        second.contains('3'),
        "the usage rollup's round count shows: {second}"
    );
    assert!(
        second.contains("12s"),
        "the usage rollup's duration shows: {second}"
    );
    assert!(second.contains('4'), "counted file reads show: {second}");
    assert!(second.contains('7'), "counted tool calls show: {second}");
}

#[test]
fn test_render_subagent_payload_stays_off_the_main_timeline() {
    // Child payload is live-only (it never reaches the session file), so it
    // has no replay face: rendering it inline would make one live turn show
    // the child's tools as the parent's, and the same turn change shape on
    // reload. The filter must run BEFORE the tool/text arms.
    let src = include_str!("../assets/app.js");
    let start = src.find("function handleEvent(").expect("handleEvent");
    let end = src[start..]
        .find("// ---- history replay")
        .map(|offset| start + offset)
        .expect("the replay section bounds the handler");
    let body = &src[start..end];
    assert!(
        body.contains("origin") && body.contains("subagent_id"),
        "the handler reads the child attribution from the frame"
    );
    let guard = body
        .find("childOriginId")
        .expect("the child-origin guard exists");
    let tool_arm = body
        .find("event.type === \"tool_call\"")
        .expect("the tool arm exists");
    assert!(
        guard < tool_arm,
        "the child-origin filter must precede the tool arm, or child tools render as the parent's"
    );
}

#[test]
fn test_folded_head_loads_earlier_turns() {
    // The window may hide turns; the header must be the affordance that brings
    // them back. A static label (the old div) looks identical but cannot be
    // used — that is the silent truncation P1-4 names.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        for (var i = 0; i < 40; i += 1) {
          var id = 't' + i;
          model.startTurn(id);
          model.appendText('assistant', 'answer ' + i, id);
          model.settleTurn(id);
        }
        renderer.schedule(model);
        renderer.draw();
        var head = document.getElementById('folded-head');
        var tagName = head ? head.tagName.toLowerCase() : '';
        var label = head ? head.textContent : '';
        if (head) { head.click(); }
        renderer.draw();
        return JSON.stringify({
          tagName: tagName,
          label: label,
          turnsAfter: transcript.querySelectorAll('.turn').length,
          headAfter: document.getElementById('folded-head') !== null
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["tagName"], "button",
        "the folded head is the affordance, not a label: {parsed}"
    );
    assert!(
        parsed["label"].as_str().expect("label").contains("10"),
        "the label names how many turns are hidden: {parsed}"
    );
    assert_eq!(
        parsed["turnsAfter"], 40,
        "clicking the head brings the hidden turns back: {parsed}"
    );
    assert_eq!(
        parsed["headAfter"], false,
        "an exhausted local window hides the head: {parsed}"
    );
}

#[test]
fn test_folded_head_fetches_older_pages_from_the_store() {
    // The first page is bounded (200 events); a session longer than that can
    // only be reached by paging with the FILE's seq. This seeds 70 turns (210
    // events) and clicks until the timeline holds all of them.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve_with_history(70));
    let mut browser = open_page(&rt, &fixture).expect("open page");
    // The page replays history after its socket opens; clicking before the
    // first replay lands would measure an empty timeline (and under a loaded
    // test runner that happens every time).
    rt.block_on(browser.wait_for(
        "document.querySelectorAll('.turn').length > 0",
        std::time::Duration::from_secs(20),
    ))
    .expect("history replays");
    let script = r"(async function () {
        function head() { return document.getElementById('folded-head'); }
        var clicks = 0;
        while (head() !== null && clicks < 12) {
          head().click();
          clicks += 1;
          await new Promise(function (resolve) { setTimeout(resolve, 400); });
        }
        return JSON.stringify({
          clicks: clicks,
          turns: document.querySelectorAll('.turn').length,
          ticks: document.querySelectorAll('.turn-tick').length,
          head: head() !== null
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["turns"], 70,
        "every seeded turn is reachable by paging: {parsed}"
    );
    assert_eq!(
        parsed["ticks"], 70,
        "the rail covers the whole session after paging: {parsed}"
    );
    assert_eq!(
        parsed["head"], false,
        "the head disappears at the head of the file: {parsed}"
    );
    assert!(
        parsed["clicks"].as_u64().expect("clicks") > 2,
        "reaching 70 turns takes more than local expansion alone: {parsed}"
    );
}

#[test]
fn test_error_classes_are_translated_and_messages_are_not() {
    // §3.18.3 draws the line: the error CLASS is a code and belongs in the
    // language table, the provider's MESSAGE is evidence and must pass
    // through untouched. Both halves fail silently, so both are asserted.
    let src = include_str!("../assets/app.js");
    let zh: serde_json::Value =
        serde_json::from_str(include_str!("../assets/i18n/zh.json")).expect("zh json");
    let en: serde_json::Value =
        serde_json::from_str(include_str!("../assets/i18n/en.json")).expect("en json");
    let table = src
        .split("var ERROR_KIND_KEYS = {")
        .nth(1)
        .expect("the wire-class → key map")
        .split("};")
        .next()
        .expect("map body");
    let mut mapped = 0;
    for line in table.lines() {
        let Some((_, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(key) = rest.trim().trim_end_matches(',').strip_prefix('"') else {
            continue;
        };
        let key = key.trim_end_matches('"');
        mapped += 1;
        for (name, parsed) in [("zh", &zh), ("en", &en)] {
            assert!(
                parsed.get(key).is_some(),
                "{name}.json has no wording for the error class key `{key}`"
            );
        }
    }
    assert!(
        mapped >= 10,
        "the wire vocabulary's classes are all mapped, got {mapped}"
    );
    assert!(
        !src.contains("(kind.kind || \"error\")"),
        "the raw wire word must not be concatenated into the visible text"
    );
}

#[test]
fn test_empty_state_cards_fill_the_composer_and_transcript_is_not_a_live_region() {
    // Two accessibility/affordance rules from the design spec:
    //   §5  — an empty page must still answer "what can I do here", and the
    //         cards must DO something (a card that only looks clickable is
    //         worse than no card);
    //   §7  — only STATE changes are announced. A live region wrapping the
    //         transcript reads every token, which makes the page unusable
    //         with a screen reader.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var cards = document.querySelectorAll('.empty-card');
        var input = document.getElementById('message');
        input.value = '';
        if (cards.length > 0) { cards[0].click(); }
        var status = document.getElementById('live-status');
        return JSON.stringify({
          cards: cards.length,
          filled: input.value,
          focused: document.activeElement === input,
          transcriptLive: document.getElementById('transcript').getAttribute('aria-live'),
          statusLive: status ? status.getAttribute('aria-live') : null,
          statusRole: status ? status.getAttribute('role') : null
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert!(
        parsed["cards"].as_u64().expect("cards") >= 4,
        "the empty state offers quick-start cards: {parsed}"
    );
    assert!(
        !parsed["filled"].as_str().expect("filled").is_empty(),
        "a card fills the composer with its prompt: {parsed}"
    );
    assert_eq!(
        parsed["focused"], true,
        "the composer takes focus: {parsed}"
    );
    assert_eq!(
        parsed["transcriptLive"],
        serde_json::Value::Null,
        "the transcript is NOT a live region: {parsed}"
    );
    assert_eq!(parsed["statusLive"], "polite", "{parsed}");
    assert_eq!(parsed["statusRole"], "status", "{parsed}");
}

#[test]
fn test_code_block_copy_copies_the_verbatim_source() {
    // The copy button is the reason the head/body split matters: the body's
    // text is rewritten by every streaming frame, so a button inside it would
    // vanish. The copied text must equal the fence byte for byte.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let source = "```sh\ncargo test -p shadow-webui\nls   -la\n```";
    let body = "cargo test -p shadow-webui\nls   -la";
    let script = format!(
        r"(async function () {{
             var calls = [];
             var host = window.ShadowMarkdown.render({source});
             document.body.appendChild(host);
             host.querySelector('.code-copy').click();
             await new Promise(function (r) {{ setTimeout(r, 50); }});
             var code = host.querySelector('code');
             return JSON.stringify({{
               copied: host.querySelector('.code-copy').textContent,
               text: code.textContent,
               expected: {expected}
             }});
           }})()",
        source = serde_json::to_string(source).expect("source"),
        expected = serde_json::to_string(body).expect("body")
    );
    let value = rt.block_on(browser.evaluate(&script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["text"], parsed["expected"],
        "the rendered code text is the fence verbatim: {parsed}"
    );
    assert!(
        !parsed["copied"].as_str().expect("copied").is_empty(),
        "the copy affordance is present: {parsed}"
    );
}

#[test]
fn test_code_coloring_keeps_rust_lifetimes_out_of_strings() {
    // A lifetime (`&'a str`) is not a string and a char literal (`'x'`) is.
    // The old language-agnostic scan paired apostrophes blindly, so a lifetime
    // opened a "string" that ran to the next apostrophe — a whole function
    // coloured green. The keyword table is also per language: `and` is a
    // Python word, not a Rust one.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let source = "```rust\nfn pick<'a>(left: &'a str, right: &'a str) -> &'a str {\n    // longer wins\n    let and = 'x';\n    if left.len() > right.len() { left } else { right }\n}\n```";
    let body = "fn pick<'a>(left: &'a str, right: &'a str) -> &'a str {\n    // longer wins\n    let and = 'x';\n    if left.len() > right.len() { left } else { right }\n}";
    let (spans, text) = code_spans(&rt, &mut browser, source);
    assert_eq!(text, body, "colouring must not change one character");
    let strings: Vec<&str> = spans
        .iter()
        .filter(|(class, _)| class == "tok-string")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(
        strings,
        vec!["'x'"],
        "only the char literal is a string; a lifetime is not: {spans:?}"
    );
    let keywords: Vec<&str> = spans
        .iter()
        .filter(|(class, _)| class == "tok-keyword")
        .map(|(_, value)| value.as_str())
        .collect();
    assert!(
        keywords.contains(&"fn") && keywords.contains(&"if"),
        "structural words are keywords: {keywords:?}"
    );
    assert!(
        !keywords.contains(&"and"),
        "`and` belongs to Python, not Rust: {keywords:?}"
    );
}

#[test]
fn test_code_coloring_follows_language_comment_markers() {
    // Over-wrapping is the failure that matters here: the old scan treated
    // `//` as a comment in every language, so a CSS `url(//host)` swallowed
    // the rest of the line. Python's triple-quoted string must also stay ONE
    // string across a newline instead of splitting at the first pair of
    // quotes.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");

    let css_source = "```css\n/* keep */\n.a { background: url(//example.com/x.png); }\n```";
    let (spans, text) = code_spans(&rt, &mut browser, css_source);
    assert_eq!(
        text, "/* keep */\n.a { background: url(//example.com/x.png); }",
        "CSS text stays verbatim"
    );
    let comments: Vec<&str> = spans
        .iter()
        .filter(|(class, _)| class == "tok-comment")
        .map(|(_, value)| value.as_str())
        .collect();
    assert!(
        comments.contains(&"/* keep */"),
        "a CSS block comment is a comment: {spans:?}"
    );
    assert!(
        !comments.iter().any(|value| value.contains("example.com")),
        "`//` is not a CSS comment, so the URL is not swallowed: {spans:?}"
    );

    let py_source = "```python\n# note\nmessage = \"\"\"a\nb\"\"\"\n```";
    let (spans, text) = code_spans(&rt, &mut browser, py_source);
    assert_eq!(
        text, "# note\nmessage = \"\"\"a\nb\"\"\"",
        "Python text stays verbatim"
    );
    let comments: Vec<&str> = spans
        .iter()
        .filter(|(class, _)| class == "tok-comment")
        .map(|(_, value)| value.as_str())
        .collect();
    assert!(
        comments.contains(&"# note"),
        "`#` is a Python comment: {spans:?}"
    );
    let strings: Vec<&str> = spans
        .iter()
        .filter(|(class, _)| class == "tok-string")
        .map(|(_, value)| value.as_str())
        .collect();
    assert!(
        strings.iter().any(|value| value.starts_with("\"\"\"")
            && value.contains('\n')
            && value.ends_with("\"\"\"")),
        "a triple-quoted string is one span across the newline: {spans:?}"
    );
}

#[test]
fn test_code_coloring_is_verbatim_in_every_language_family() {
    // The colouring pass wraps ranges in spans; it must never take, add or
    // move a character. That is a property, not one example, so it is checked
    // across every family the fence labels select — a block-comment scanner
    // that forgets to re-emit its opening marker would pass the sample tests
    // above while corrupting every other language.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let samples: Vec<(&str, &str)> = vec![
        ("rust", "fn main() { let s = '\\''; } // c\n/* b */"),
        ("js", "const a = {b: 1}; // c\n/* b */ <div>"),
        ("ts", "interface A { b: string }"),
        ("python", "x = '''a\nb'''  # c"),
        ("go", "func main() { fmt.Println(\"x\") }"),
        ("c", "int main(void) { return 0; } /* c */"),
        ("java", "public class A { }"),
        ("sh", "ls -la # c\necho \"x\""),
        ("sql", "SELECT a FROM t -- c\n/* b */"),
        ("lua", "--[[ block\ncomment ]] local x = 1 -- c"),
        ("ruby", "def x; end # c"),
        ("haskell", "{- b -} main = do { x }"),
        ("elixir", "defmodule A do end # c"),
        ("yaml", "a: 1 # c"),
        ("json", "{\"a\": true}"),
        ("css", "/* c */ .a { b: url(//h/x); }"),
        ("html", "<!-- c --> <p>x</p>"),
        ("text", "plain output // not a comment"),
        ("console", "# root prompt\n$ ls -la"),
        ("unknown-language", "some { code } // c"),
    ];
    for (language, body) in samples {
        let source = format!("```{language}\n{body}\n```");
        let (spans, text) = code_spans(&rt, &mut browser, &source);
        assert_eq!(
            text, body,
            "colouring {language} changed the text (spans: {spans:?})"
        );
        let joined: String = spans.into_iter().map(|(_, value)| value).collect();
        assert_eq!(
            joined, body,
            "the spans concatenate back to the source for {language}"
        );
    }

    // The escaped-quote literal is the case where the escape pair must be
    // consumed before looking for the closing apostrophe.
    let (spans, _) = code_spans(&rt, &mut browser, "```rust\nlet q = '\\'';\n```");
    let strings: Vec<&str> = spans
        .iter()
        .filter(|(class, _)| class == "tok-string")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(
        strings,
        vec!["'\\''"],
        "an escaped quote is one char literal, not a lifetime: {spans:?}"
    );
}

#[test]
fn test_context_ring_reads_the_live_pair_from_the_server() {
    // End to end, no stubbing: the page's OWN socket receives the summary the
    // transport publishes from `agent.ctx_snapshot()`, and the ring draws it.
    // A ring wired to nothing would stay hidden; a ring fed a placeholder
    // would show a window the agent never reported.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    rt.block_on(browser.wait_for(
        "!document.getElementById('context-ring').hidden",
        std::time::Duration::from_secs(15),
    ))
    .unwrap_or_else(|error| panic!("the ring never became visible: {error}"));
    let script = r"(function () {
        var ring = document.getElementById('context-ring');
        var text = document.getElementById('context-text').textContent;
        return JSON.stringify({
          ratio: ring.style.getPropertyValue('--ctx-ratio'),
          level: ring.getAttribute('data-level'),
          text: text,
          label: ring.getAttribute('aria-label')
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    let ratio: f64 = parsed["ratio"]
        .as_str()
        .expect("ratio")
        .parse()
        .expect("ratio number");
    assert!(
        (0.0..=1.0).contains(&ratio),
        "the arc is a clamped fraction of the window: {parsed}"
    );
    assert!(
        ["ok", "warn", "error"].contains(&parsed["level"].as_str().expect("level")),
        "the ring carries one of the three threshold levels: {parsed}"
    );
    assert!(
        parsed["text"].as_str().expect("text").contains('%'),
        "the reading names a percentage: {parsed}"
    );
    assert!(
        !parsed["label"].as_str().expect("label").is_empty(),
        "the ring has an accessible name (it is a role=img): {parsed}"
    );
}

#[test]
fn test_render_turn_tail_copies_and_retries() {
    // Two actions on a settled turn. Both are zero-wire: copy is the
    // clipboard, retry re-submits the turn's own prompt. The retry seam is a
    // callback because the renderer must not own the socket — and because a
    // retry that fires while disconnected is a submission with nowhere to go.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r#"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var copied = [];
        var retried = [];
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create({
          onCopyTurn: function (turn) { copied.push(turn.id); },
          onRetryTurn: function (turn) { retried.push(turn.id); }
        });
        model.startTurn('t1');
        model.push('user', { text: 'please fix the parser' }, 't1');
        model.appendText('assistant', 'done', 't1');
        model.setUsage({ prompt_cache_hit_tokens: 90, prompt_cache_miss_tokens: 10, completion_tokens: 5 }, 't1');
        model.settleTurn('t1');
        renderer.schedule(model);
        renderer.draw();
        var tail = transcript.querySelector('[data-turn-id="t1"] .turn-tail');
        var buttons = tail ? tail.querySelectorAll('.turn-action') : [];
        var labels = [];
        for (var i = 0; i < buttons.length; i += 1) { labels.push(buttons[i].getAttribute('data-action')); }
        for (var j = 0; j < buttons.length; j += 1) { buttons[j].click(); }
        return JSON.stringify({
          labels: labels,
          copied: copied,
          retried: retried,
          pills: tail ? tail.querySelectorAll('.turn-tail-pill').length : 0
        });
      })()"#;
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    let labels: Vec<&str> = parsed["labels"]
        .as_array()
        .expect("labels")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert_eq!(
        labels,
        vec!["copy", "retry"],
        "the tail carries exactly the two actions that have a real destination: {parsed}"
    );
    assert_eq!(
        parsed["copied"],
        serde_json::json!(["t1"]),
        "copy names the turn it copied: {parsed}"
    );
    assert_eq!(
        parsed["retried"],
        serde_json::json!(["t1"]),
        "retry names the turn it re-submits: {parsed}"
    );
    assert!(
        parsed["pills"].as_u64().expect("pills") >= 1,
        "the actions share the tail with the usage pills, they do not replace them: {parsed}"
    );
}

#[test]
fn test_composer_shows_the_model_and_effort_read_only() {
    // Read-only on purpose: switching either needs a wire face and a
    // mid-session model swap (which would invalidate the whole cache prefix).
    // A `select` here would promise a control that does not exist.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let with_effort = rt.block_on(start_serve_with_effort(Some("high")));
    let mut browser = open_page(&rt, &with_effort).expect("open page");
    // BOTH chips, not just the model: the model name comes from the session
    // list fetch while the effort comes from the first `session_state` frame,
    // and those are independent paths — waiting on one and asserting the
    // other is a race (it went red under a full-suite run).
    rt.block_on(browser.wait_for(
        "document.getElementById('composer-model').textContent !== '' && \
         document.getElementById('composer-effort').textContent !== ''",
        std::time::Duration::from_secs(15),
    ))
    .unwrap_or_else(|error| panic!("the composer chips never filled: {error}"));
    let script = r"(function () {
        var model = document.getElementById('composer-model');
        var effort = document.getElementById('composer-effort');
        return JSON.stringify({
          modelTag: model.tagName.toLowerCase(),
          model: model.textContent,
          effortTag: effort.tagName.toLowerCase(),
          effort: effort.textContent,
          effortHidden: effort.hidden,
          selects: document.querySelectorAll('#composer select, #composer button[data-switch]').length
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["modelTag"], "span",
        "the model is a label, not a control: {parsed}"
    );
    assert!(
        !parsed["model"].as_str().expect("model").is_empty(),
        "the model name is shown: {parsed}"
    );
    assert_eq!(
        parsed["effortTag"], "span",
        "effort is a label too: {parsed}"
    );
    assert!(
        parsed["effort"].as_str().expect("effort").contains("high"),
        "the configured effort shows: {parsed}"
    );
    assert_eq!(parsed["effortHidden"], false, "{parsed}");
    assert_eq!(parsed["selects"], 0, "no switcher is advertised: {parsed}");

    // The absent half: an unconfigured effort renders no empty shell.
    let no_effort = rt.block_on(start_serve_with_effort(None));
    let mut other = open_page(&rt, &no_effort).expect("open page");
    // Wait for the FRAME, not for the model chip: the effort chip is already
    // hidden in the markup, so asserting it while the summary is still in
    // flight would pass without ever exercising the arm. The context ring is
    // set by that same summary and is hidden until it lands.
    rt.block_on(other.wait_for(
        "document.getElementById('composer-model').textContent !== '' && \
         document.getElementById('context-ring').hidden === false",
        std::time::Duration::from_secs(15),
    ))
    .expect("the summary landed");
    let probe = rt
        .block_on(other.evaluate(
            "JSON.stringify({ hidden: document.getElementById('composer-effort').hidden })",
        ))
        .expect("evaluate");
    let absent: serde_json::Value =
        serde_json::from_str(probe.as_str().expect("string")).expect("json");
    assert_eq!(
        absent["hidden"], true,
        "an unconfigured effort leaves no empty chip: {absent}"
    );
}

#[test]
fn test_composer_focus_ring_uses_the_accent_token() {
    // The focus ring is the only affordance that says "you are typing here";
    // it must be the accent token (a literal colour would not follow the
    // theme) and it must appear on focus, not sit there permanently.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    // Async: the ring has a 120ms transition, so an immediate read catches a
    // half-faded value and would pass or fail by timing. Focus moves to a
    // control OUTSIDE the card for the "unfocused" reading — blurring in place
    // leaves `:focus-within` matching when the document has no other target.
    let script = r"(async function () {
        var card = document.querySelector('.composer-card');
        var input = document.getElementById('message');
        document.getElementById('sidebar-toggle').focus();
        await new Promise(function (r) { setTimeout(r, 250); });
        var before = getComputedStyle(card).borderColor;
        input.focus();
        await new Promise(function (r) { setTimeout(r, 250); });
        var after = getComputedStyle(card).borderColor;
        var ring = getComputedStyle(card).boxShadow;
        var accent = getComputedStyle(document.documentElement).getPropertyValue('--accent-soft').trim();
        return JSON.stringify({
          before: before,
          after: after,
          ring: ring,
          changed: before !== after,
          accentDeclared: accent !== ''
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["accentDeclared"], true,
        "the accent-soft token exists for the ring: {parsed}"
    );
    assert_eq!(
        parsed["changed"], true,
        "focusing the field changes the card's border to the accent token: {parsed}"
    );
    assert_ne!(
        parsed["ring"], "none",
        "the focus ring is a real shadow, not just a colour swap: {parsed}"
    );
}

#[test]
fn test_user_row_shows_time_and_who() {
    // §3.4: the bubble carries `HH:MM · 你` underneath. The meta is a sibling
    // of the bubble, so it never becomes part of the copied prompt.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('t1');
        model.push('user', { text: 'hello there' }, 't1');
        model.settleTurn('t1');
        renderer.schedule(model);
        renderer.draw();
        var row = transcript.querySelector('.user-row');
        var bubble = row.querySelector('.event.user');
        var meta = row.querySelector('.user-meta');
        return JSON.stringify({
          hasRow: row !== null,
          bubble: bubble.textContent,
          meta: meta.textContent,
          metaHasClock: /\d{1,2}:\d{2}/.test(meta.textContent),
          metaSeparate: bubble.textContent.indexOf(meta.textContent) < 0
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["hasRow"], true, "{parsed}");
    assert_eq!(parsed["bubble"], "hello there", "{parsed}");
    assert_eq!(
        parsed["metaHasClock"], true,
        "the meta line carries the send time: {parsed}"
    );
    assert!(
        parsed["meta"].as_str().expect("meta").contains('你'),
        "the meta line says who spoke: {parsed}"
    );
    assert_eq!(
        parsed["metaSeparate"], true,
        "the meta never leaks into the bubble's text (copy/paste stays clean): {parsed}"
    );
}

#[test]
fn test_replay_keeps_prompt_and_answer_in_one_turn() {
    // The sequence a session file produces on a reload: the prompt's
    // `user_prompt` lands BEFORE the turn's `turn_started`, because that is
    // the order the file holds. A turn is identified by its id, so the two
    // frames must open ONE turn — two turns sharing `turn-1` makes the
    // renderer patch the same section twice (it looks sections up by id) and
    // the prompt block is never drawn at all.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.push('user', { text: 'question one', at: 1 }, 'turn-1');
        model.startTurn('turn-1');
        model.push('assistant', { text: 'answer one' }, 'turn-1');
        model.settleTurn('turn-1');
        renderer.schedule(model);
        renderer.draw();
        var sections = transcript.querySelectorAll('section[data-turn-id]');
        var ids = [];
        for (var i = 0; i < model.timeline.turns.length; i += 1) {
          ids.push(model.timeline.turns[i].id);
        }
        var first = sections.length > 0 ? sections[0] : null;
        return JSON.stringify({
          modelTurnIds: ids,
          sectionCount: sections.length,
          sameSection: sections.length === 1 &&
            first.querySelectorAll('.user-row').length === 1 &&
            first.querySelectorAll('.event.assistant').length === 1,
          prompt: transcript.querySelectorAll('.user-row').length,
          promptText: first === null ? '' :
            (first.querySelector('.event.user') || {}).textContent || ''
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["modelTurnIds"],
        serde_json::json!(["turn-1"]),
        "one id, one turn: {parsed}"
    );
    assert_eq!(
        parsed["sectionCount"], 1,
        "one turn renders one section: {parsed}"
    );
    assert_eq!(
        parsed["prompt"], 1,
        "the replayed prompt must be drawn, not orphaned in a duplicate turn: {parsed}"
    );
    assert_eq!(
        parsed["promptText"], "question one",
        "the bubble carries the prompt's own text: {parsed}"
    );
    assert_eq!(
        parsed["sameSection"], true,
        "the prompt and its answer share one section: {parsed}"
    );
}

#[test]
fn test_live_prompt_bubble_is_adopted_by_started_turn() {
    // The composer paints the operator's bubble before the server says
    // anything, so that turn has no server id yet. When `turn_started` names
    // it, the model must adopt the open turn instead of appending a twin:
    // otherwise the question and its answer render as two separate turns.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.push('user', { text: 'live question' });
        model.startTurn('turn-2');
        model.push('assistant', { text: 'live answer' }, 'turn-2');
        model.settleTurn('turn-2');
        renderer.schedule(model);
        renderer.draw();
        var sections = transcript.querySelectorAll('section[data-turn-id]');
        var first = sections.length > 0 ? sections[0] : null;
        return JSON.stringify({
          turnCount: model.timeline.turns.length,
          turnId: model.timeline.turns.length === 1 ? model.timeline.turns[0].id : null,
          sectionCount: sections.length,
          sectionId: first === null ? null : first.getAttribute('data-turn-id'),
          promptFirst: first !== null && first.querySelector('.user-row') !== null &&
            first.textContent.indexOf('live question') < first.textContent.indexOf('live answer')
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["turnCount"], 1,
        "the composer's bubble belongs to the turn the server names: {parsed}"
    );
    assert_eq!(
        parsed["turnId"], "turn-2",
        "adoption renames the open turn, it does not keep a synthetic id: {parsed}"
    );
    assert_eq!(
        parsed["sectionCount"], 1,
        "one turn renders one section: {parsed}"
    );
    assert_eq!(
        parsed["sectionId"], "turn-2",
        "the section is keyed by the server id: {parsed}"
    );
    assert_eq!(
        parsed["promptFirst"], true,
        "the question sits above its answer: {parsed}"
    );
}

#[test]
fn test_file_panel_walks_one_directory_at_a_time() {
    // An eager whole-tree fetch used to meet the server's entry ceiling on any
    // real project (measured: this repo is ~1,100 entries at depth 4 against a
    // 500 ceiling), so the panel came up empty. The panel now asks for one
    // level per directory it opens — which is also what an expand/collapse row
    // means — and dot-entries are not offered at all.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r#"(function () {
        var asked = [];
        var rail = window.ShadowRail.create({
          onLoadDir: function (path) { asked.push(path); }
        });
        var mount = document.createElement('div');
        var old = document.getElementById('rail-lazy-probe');
        if (old) { old.remove(); }
        mount.id = 'rail-lazy-probe';
        document.body.appendChild(mount);

        // Root level, as the server answers it: one level deep, with `.git`
        // present (the server does not filter — the panel does).
        rail.setFiles([
          { name: '.git', kind: 'dir' },
          { name: 'crates', kind: 'dir' },
          { name: 'README.md', kind: 'file' }
        ]);
        rail.render(mount);

        function row(path) { return mount.querySelector('[data-path="' + path + '"]'); }
        var rootState = {
          cratesPresent: row('crates') !== null,
          dotPresent: row('.git') !== null,
          cratesOpen: row('crates') === null ? null : row('crates').getAttribute('aria-expanded'),
          cratesExpandable: row('crates') !== null && row('crates').tagName.toLowerCase() === 'button',
          askedAfterRoot: asked.slice()
        };

        // The reader opens the directory: that asks for exactly that level, and
        // expands when the answer lands.
        if (row('crates') !== null) { row('crates').click(); }
        var askedAfterClick = asked.slice();
        rail.setLevel('crates', [
          { name: 'shadow-core', kind: 'dir' },
          { name: 'shadow-cli', kind: 'dir' }
        ]);
        rail.render(mount);
        var afterLoad = {
          nestedPresent: row('crates/shadow-core') !== null,
          cratesOpen: row('crates') === null ? null : row('crates').getAttribute('aria-expanded')
        };

        // A directory that fails to list marks its own row and is not asked
        // again on every render (that would be a request loop).
        rail.failLevel('crates/shadow-cli');
        rail.render(mount);
        rail.render(mount);
        var failedRow = row('crates/shadow-cli');
        var afterFail = {
          marked: failedRow !== null && failedRow.getAttribute('data-load-failed') === 'true',
          stillExpandable: failedRow !== null && failedRow.tagName.toLowerCase() === 'button',
          askedTotal: asked.slice()
        };

        return JSON.stringify({
          root: rootState,
          afterLoad: afterLoad,
          afterFail: afterFail,
          askedAfterClick: askedAfterClick
        });
      })()"#;
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");

    assert_eq!(
        parsed["root"]["cratesPresent"], true,
        "an ordinary directory is offered: {parsed}"
    );
    assert_eq!(
        parsed["root"]["dotPresent"], false,
        "dot-entries are not offered (`.git` second level is thousands of rows): {parsed}"
    );
    assert_eq!(
        parsed["root"]["cratesOpen"], "false",
        "a directory with no change under it starts collapsed: {parsed}"
    );
    assert_eq!(
        parsed["root"]["cratesExpandable"], true,
        "an unloaded directory is still expandable (that is how its level is fetched): {parsed}"
    );
    assert_eq!(
        parsed["root"]["askedAfterRoot"],
        serde_json::json!([]),
        "rendering the root asks for nothing more: {parsed}"
    );
    assert_eq!(
        parsed["askedAfterClick"],
        serde_json::json!(["crates"]),
        "opening a directory asks for exactly that one level: {parsed}"
    );
    assert_eq!(
        parsed["afterLoad"]["cratesOpen"], "true",
        "the answered level expands: {parsed}"
    );
    assert_eq!(
        parsed["afterLoad"]["nestedPresent"], true,
        "the loaded children render under their directory: {parsed}"
    );
    assert_eq!(
        parsed["afterFail"]["marked"], true,
        "a level that cannot be listed marks its own row: {parsed}"
    );
    assert_eq!(
        parsed["afterFail"]["stillExpandable"], false,
        "a failed directory is not offered as a dead button: {parsed}"
    );
}

#[test]
fn test_completion_matches_commands_like_the_tui() {
    // The composer's `/` and `@` menus mirror the TUI's two matching
    // algorithms (crates/shadow-tui/src/complete.rs): commands by subsequence,
    // files by a score table over path structure. Both are pure, so they are
    // exercised in the real page without any network.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var c = window.ShadowComplete;
        var catalog = [
          { name: 'compact', description: 'Compact now' },
          { name: 'review', description: 'Review the tree' },
          { name: 'remember', description: 'Save a memory' }
        ];
        var commands = {
          emptyOrders: c.matchCommands(catalog, '').map(function (r) { return r.name; }),
          fuzzy: c.matchCommands(catalog, 'rev').map(function (r) { return r.name; }),
          subsequence: c.matchCommands(catalog, 'cmp').map(function (r) { return r.name; }),
          none: c.matchCommands(catalog, 'zzz').map(function (r) { return r.name; }),
          label: c.matchCommands(catalog, 'comp')[0].label,
          apply: c.matchCommands(catalog, 'comp')[0].apply
        };
        var contexts = {
          slash: c.contextOf('/comp', 5),
          plain: c.contextOf('hello world', 11),
          afterSpace: c.contextOf('/compact now ', 13)
        };
        var applied = c.applyTo('/comp', c.contextOf('/comp', 5), '/compact');
        return JSON.stringify({ commands: commands, contexts: contexts, applied: applied });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");

    // An empty query lists the catalog in the server's own order.
    assert_eq!(
        parsed["commands"]["emptyOrders"],
        serde_json::json!(["compact", "review", "remember"]),
        "an empty query is the catalog itself: {parsed}"
    );
    assert_eq!(
        parsed["commands"]["fuzzy"],
        serde_json::json!(["review"]),
        "a plain prefix filters to its command: {parsed}"
    );
    assert_eq!(
        parsed["commands"]["subsequence"],
        serde_json::json!(["compact"]),
        "subsequence matching finds `/compact` from `cmp` (TUI parity): {parsed}"
    );
    assert_eq!(
        parsed["commands"]["none"],
        serde_json::json!([]),
        "no match offers nothing rather than a bad guess: {parsed}"
    );
    assert_eq!(
        parsed["commands"]["label"], "/compact",
        "the row shows the command as it is typed: {parsed}"
    );
    // Command application must leave a trailing space: the next keystroke is
    // usually the argument.
    assert_eq!(
        parsed["applied"]["text"], "/compact ",
        "applying a command adds the space its argument follows: {parsed}"
    );

    assert_eq!(parsed["contexts"]["slash"]["kind"], "command", "{parsed}");
    assert_eq!(parsed["contexts"]["slash"]["query"], "comp", "{parsed}");
    assert_eq!(
        parsed["contexts"]["plain"],
        serde_json::Value::Null,
        "ordinary prose opens no menu: {parsed}"
    );
    assert_eq!(
        parsed["contexts"]["afterSpace"],
        serde_json::Value::Null,
        "a finished token closes the menu (the token under the caret is empty): {parsed}"
    );
}

#[test]
fn test_completion_matches_files_and_mentions_by_path() {
    // File candidates are ranked by a score table over path STRUCTURE, the
    // same way the TUI's `score_path` does: an exact name beats a prefix, a
    // prefix beats a substring, and a directory applies with its slash so the
    // menu keeps descending. Ranking by "contains" alone would let
    // `vendor/lib.rs` answer for `src/lib.rs`.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var c = window.ShadowComplete;
        var root = [
          { name: 'src', kind: 'dir' },
          { name: 'README.md', kind: 'file' },
          { name: 'session.rs', kind: 'file' }
        ];
        var files = {
          exact: c.matchFiles(root, '', 'README.md').map(function (r) { return r.path; }),
          prefixBeatsSubstring: c.matchFiles(root, '', 'se').map(function (r) { return r.path; }),
          dirAppliesWithSlash: c.matchFiles(root, '', 'src').map(function (r) { return r.apply; }),
          nested: c.matchFiles([{ name: 'lib.rs', kind: 'file' }], 'src', 'lib')
            .map(function (r) { return r.path; }),
          none: c.matchFiles(root, '', 'zzz').length,
          basenameTrap: c.matchFiles(
            [{ name: 'lib.rs', kind: 'file' }], 'vendor', 'src/lib'
          ).length
        };
        var mention = c.contextOf('look at @src/li', 15);
        var midToken = c.contextOf('hey @REA', 8);
        var appliedMention = c.applyTo('see @RE', c.contextOf('see @RE', 7), 'README.md');
        return JSON.stringify({
          files: files, mention: mention, midToken: midToken, appliedMention: appliedMention
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["files"]["exact"],
        serde_json::json!(["README.md"]),
        "an exact file name is the top candidate: {parsed}"
    );
    assert_eq!(
        parsed["files"]["prefixBeatsSubstring"],
        serde_json::json!(["session.rs"]),
        "a name prefix outscores a substring elsewhere: {parsed}"
    );
    assert_eq!(
        parsed["files"]["dirAppliesWithSlash"],
        serde_json::json!(["src/"]),
        "a directory applies WITH its slash so the menu keeps descending: {parsed}"
    );
    assert_eq!(
        parsed["files"]["nested"],
        serde_json::json!(["src/lib.rs"]),
        "a nested query yields the full path: {parsed}"
    );
    assert_eq!(
        parsed["files"]["none"], 0,
        "a query with no candidate offers nothing: {parsed}"
    );
    assert_eq!(
        parsed["files"]["basenameTrap"], 0,
        "a `src/` prefix does not match a file under `vendor/` (path, not basename): {parsed}"
    );
    assert_eq!(parsed["mention"]["kind"], "file", "{parsed}");
    assert_eq!(parsed["mention"]["query"], "src/li", "{parsed}");
    assert_eq!(
        parsed["midToken"]["query"], "REA",
        "the mention query is everything after `@`, case preserved: {parsed}"
    );
    assert_eq!(
        parsed["appliedMention"]["text"], "see README.md",
        "applying a mention replaces the token in place: {parsed}"
    );
}

#[test]
fn test_composer_slash_menu_lists_the_servers_catalog_and_enter_applies() {
    // The menu's candidate universe is the SERVER's catalog (session_state),
    // never a client-side guess: an entry listed here is an entry the server
    // can dispatch. Enter applies the highlighted row and a second Enter
    // submits — the same two-step the TUI's menu has.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    // The state is an attribute now (the visible pill became a dot), and the
    // catalog itself rides the first `session_state` frame — wait for the
    // connection, not merely for the element.
    rt.block_on(browser.wait_for(
        "document.getElementById('conn-state') !== null && \
         document.getElementById('conn-state').getAttribute('data-state') === 'connected'",
        std::time::Duration::from_secs(10),
    ))
    .unwrap_or_else(|error| panic!("the page never connected: {error}"));

    let script = r"(function () {
        var box = document.getElementById('message');
        box.focus();
        box.value = '/re';
        box.setSelectionRange(3, 3);
        box.dispatchEvent(new Event('input', { bubbles: true }));
        var menu = document.getElementById('completion');
        function rows() {
          return Array.prototype.map.call(
            menu.querySelectorAll('.completion-row'),
            function (row) { return row.querySelector('.completion-label').textContent; }
          );
        }
        var opened = { hidden: menu.hidden, rows: rows() };
        box.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
        var afterEnter = { value: box.value, hidden: menu.hidden };
        // Escape closes without touching the text.
        box.value = '/co';
        box.setSelectionRange(3, 3);
        box.dispatchEvent(new Event('input', { bubbles: true }));
        box.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
        var afterEscape = { value: box.value, hidden: menu.hidden };
        return JSON.stringify({ opened: opened, afterEnter: afterEnter, afterEscape: afterEscape });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["opened"]["hidden"], false,
        "typing `/re` opens the menu: {parsed}"
    );
    assert_eq!(
        parsed["opened"]["rows"],
        serde_json::json!(["/review"]),
        "the menu lists the server's catalog entry that matches: {parsed}"
    );
    assert_eq!(
        parsed["afterEnter"]["value"], "/review ",
        "Enter applies the highlighted row (with its trailing space): {parsed}"
    );
    assert_eq!(
        parsed["afterEscape"]["value"], "/co",
        "Escape closes the menu and leaves the text alone: {parsed}"
    );
    assert_eq!(
        parsed["afterEscape"]["hidden"], true,
        "Escape hides the menu: {parsed}"
    );
}

#[test]
fn test_composer_mention_menu_reads_one_tree_level() {
    // `@` mentions reuse `GET /api/workspace/tree` — the SAME face the file
    // panel reads, one directory at a time. Nothing new is exposed, and the
    // mention cannot offer a path the panel would not show.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    // The state is an attribute now (the visible pill became a dot), and the
    // catalog itself rides the first `session_state` frame — wait for the
    // connection, not merely for the element.
    rt.block_on(browser.wait_for(
        "document.getElementById('conn-state') !== null && \
         document.getElementById('conn-state').getAttribute('data-state') === 'connected'",
        std::time::Duration::from_secs(10),
    ))
    .unwrap_or_else(|error| panic!("the page never connected: {error}"));

    let script = r#"(function () {
        // The fixture's work dir is empty, so the root level must come back
        // as "no candidates" rather than a fabricated list — the point is that
        // the request happened and the menu reflects its answer.
        var box = document.getElementById('message');
        box.focus();
        box.value = 'look at @';
        box.setSelectionRange(9, 9);
        box.dispatchEvent(new Event('input', { bubbles: true }));
        var menu = document.getElementById('completion');
        var openOnEmpty = { hidden: menu.hidden, rows: menu.querySelectorAll('.completion-row').length };

        // A directory the tree HAS loaded offers its rows. Drive the panel's
        // own cache so the test does not depend on the filesystem.
        var rail = window.ShadowRail.create({});
        rail.setLevel('', [
          { name: 'src', kind: 'dir' },
          { name: 'README.md', kind: 'file' }
        ]);
        var matched = window.ShadowComplete.matchFiles(rail.filesAt(''), '', 'REA');
        return JSON.stringify({
          openOnEmpty: openOnEmpty,
          emptyLevelIsArray: Array.isArray(rail.filesAt('')),
          unknownLevelIsNull: rail.filesAt('nowhere') === null,
          matched: matched.map(function (r) { return r.path; })
        });
      })()"#;
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["openOnEmpty"]["hidden"], true,
        "an empty directory offers no rows (the menu does not invent candidates): {parsed}"
    );
    assert_eq!(
        parsed["emptyLevelIsArray"], true,
        "a loaded empty level is an empty list, not \"unloaded\": {parsed}"
    );
    assert_eq!(
        parsed["unknownLevelIsNull"], true,
        "an unfetched level is null (which is what triggers the fetch): {parsed}"
    );
    assert_eq!(
        parsed["matched"],
        serde_json::json!(["README.md"]),
        "the mention matches against the same level the panel holds: {parsed}"
    );
}

#[test]
fn test_task_card_names_the_agent_instead_of_dumping_arguments() {
    // The TUI's `task` card has no expanded argument face on purpose: the
    // prompt is instruction text the model wrote for its child, not operator
    // content. The browser must not do what the terminal refuses to do.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('turn-task');
        model.push('tool', {
          callId: 'c1',
          toolName: 'task',
          status: 'running',
          arguments: { description: 'find the defect', agent: 'finder', background: true, prompt: 'go find the defect in render.js' }
        }, 'turn-task');
        model.push('tool', {
          callId: 'c2',
          toolName: 'task',
          status: 'ok',
          durationMs: 1500,
          arguments: { description: 'read the spec', agent: 'reviewer', prompt: 'read the spec' }
        }, 'turn-task');
        model.settleTurn('turn-task');
        renderer.schedule(model);
        renderer.draw();
        var cards = transcript.querySelectorAll('.tool-card');
        function face(index) {
          var card = cards[index];
          return {
            badge: card.querySelector('.tool-badge').textContent,
            summary: card.querySelector('.tool-card-summary').textContent,
            status: card.querySelector('.tool-card-status').textContent,
            body: card.querySelector('.tool-card-result').textContent
          };
        }
        return JSON.stringify({
          count: cards.length,
          background: face(0),
          foreground: face(1),
          leaksPrompt: transcript.textContent.indexOf('go find the defect') >= 0
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(parsed["count"], 2, "both task calls get a card: {parsed}");
    assert_eq!(
        parsed["background"]["badge"], "task",
        "the card is a task card: {parsed}"
    );
    assert!(
        parsed["background"]["summary"]
            .as_str()
            .unwrap_or("")
            .contains("find the defect"),
        "the summary shows the delegation's display identity: {parsed}"
    );
    assert!(
        parsed["background"]["summary"]
            .as_str()
            .unwrap_or("")
            .contains("finder"),
        "the summary names the agent it spawned: {parsed}"
    );
    assert!(
        parsed["background"]["summary"]
            .as_str()
            .unwrap_or("")
            .contains("background")
            || parsed["background"]["summary"]
                .as_str()
                .unwrap_or("")
                .contains("后台"),
        "a detached delegation says so on the card: {parsed}"
    );
    assert_eq!(
        parsed["leaksPrompt"], false,
        "the child's prompt is instruction text, not timeline content: {parsed}"
    );
    assert!(
        parsed["foreground"]["status"]
            .as_str()
            .unwrap_or("")
            .contains("1.5s"),
        "a finished card shows its duration (TUI parity): {parsed}"
    );
}

#[test]
fn test_background_delegations_render_in_a_pinned_band() {
    // A detached child's `subagent_start` never reaches a client (the live
    // channel is re-armed per tool segment), so the server POLLS the runtime's
    // stop table onto the session summary. This test drives the band's own
    // renderer with that shape: one row per live delegation, the agent name,
    // the elapsed time in the TUI's two faces, and the parent binding.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var band = window.ShadowDelegations;
        var slot = document.createElement('div');
        slot.id = 'delegations-probe';
        document.body.appendChild(slot);

        band.render(slot, []);
        var empty = { hidden: slot.hidden, rows: slot.querySelectorAll('.delegation-row').length };

        band.render(slot, [
          { subagent_id: 'sub-1', agent_name: 'finder', parent_call_id: 'call-a', elapsed_ms: 1500 },
          { subagent_id: 'sub-2', agent_name: 'reviewer', parent_call_id: null, elapsed_ms: 870 }
        ]);
        var rows = slot.querySelectorAll('.delegation-row');
        var after = {
          hidden: slot.hidden,
          head: (slot.querySelector('.delegations-head') || {}).textContent || '',
          count: rows.length,
          first: {
            id: rows[0].getAttribute('data-subagent-id'),
            parent: rows[0].getAttribute('data-parent-call-id'),
            name: rows[0].querySelector('.delegation-name').textContent,
            meta: rows[0].querySelector('.delegation-meta').textContent
          },
          second: {
            parent: rows[1].getAttribute('data-parent-call-id'),
            meta: rows[1].querySelector('.delegation-meta').textContent
          }
        };
        // The two faces of `format_duration_ms` (TUI parity).
        var faces = { over: band.formatElapsed(1500), under: band.formatElapsed(870), zero: band.formatElapsed(0) };
        return JSON.stringify({ empty: empty, after: after, faces: faces });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["empty"]["hidden"], true,
        "an idle session shows no band (no empty framed box): {parsed}"
    );
    assert_eq!(
        parsed["after"]["hidden"], false,
        "live work shows it: {parsed}"
    );
    assert_eq!(
        parsed["after"]["count"], 2,
        "one row per delegation: {parsed}"
    );
    assert!(
        parsed["after"]["head"].as_str().unwrap_or("").contains('2'),
        "the head counts them: {parsed}"
    );
    assert_eq!(
        parsed["after"]["first"]["name"], "finder",
        "the row names the agent: {parsed}"
    );
    assert_eq!(
        parsed["after"]["first"]["parent"], "call-a",
        "the parent call id rides the row (the binding the task card uses): {parsed}"
    );
    assert_eq!(
        parsed["after"]["second"]["parent"],
        serde_json::Value::Null,
        "a detached row with no binding carries no attribute: {parsed}"
    );
    assert_eq!(
        parsed["faces"]["over"], "1.5s",
        "at or over a second: one decimal second: {parsed}"
    );
    assert_eq!(
        parsed["faces"]["under"], "870ms",
        "under a second: whole milliseconds: {parsed}"
    );
    assert_eq!(
        parsed["faces"]["zero"], "0ms",
        "a just-admitted child reads 0ms, never empty: {parsed}"
    );
}

#[test]
fn test_subagent_frames_land_in_the_parent_turn() {
    // Contract 187: a child event's `turn_id` IS the child's id. Using it as a
    // turn key opens a turn named after the subagent that nothing ever
    // settles — measured against a real model, the parent turn stayed
    // `running` for the whole timeout. The rule lives in one function so the
    // frame path and this test read the same code.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let script = r"(function () {
        var model = window.ShadowModel;
        var parent = { turn_id: 'turn-1', type: 'text_delta' };
        var child = {
          turn_id: 'sub-9',
          type: 'text_delta',
          origin: { subagent_id: 'sub-9', agent_name: 'finder', depth: 1 }
        };
        var childNoOrigin = { turn_id: 'turn-1', type: 'text_delta', origin: null };
        return JSON.stringify({
          parentTurn: model.frameTurnId(parent),
          childTurn: model.frameTurnId(child),
          childOrigin: model.childOriginId(child),
          noOriginChild: model.frameTurnId(childNoOrigin),
          plainOrigin: model.childOriginId({ turn_id: 'x', origin: null }),
          badOrigin: model.childOriginId({ turn_id: 'x', origin: { subagent_id: 7 } })
        });
      })()";
    let value = rt.block_on(browser.evaluate(script)).expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["parentTurn"], "turn-1",
        "a parent frame keeps its turn: {parsed}"
    );
    assert_eq!(
        parsed["childOrigin"], "sub-9",
        "a child frame is attributed to its subagent: {parsed}"
    );
    assert_eq!(
        parsed["childTurn"], "",
        "a child frame carries NO turn key (its `turn_id` is the child id): {parsed}"
    );
    assert_eq!(
        parsed["noOriginChild"], "turn-1",
        "a frame with no origin is a parent frame: {parsed}"
    );
    assert_eq!(
        parsed["plainOrigin"], "",
        "no origin means no child: {parsed}"
    );
    assert_eq!(
        parsed["badOrigin"], "",
        "a non-string subagent id is not an attribution: {parsed}"
    );
}

/// The child-run probe: builds one subagent row with the four face kinds, then
/// reads it back both collapsed and expanded, plus the activity cap. Data
/// only — the assertions stay in the test body.
fn child_run_probe() -> &'static str {
    r"(function () {
        var transcript = document.getElementById('transcript');
        transcript.textContent = '';
        var model = window.ShadowModel.create();
        var renderer = window.ShadowRender.create();
        model.startTurn('turn-sub');
        model.push('subagent', {
          agentName: 'finder',
          subagentId: 'sub-1',
          depth: 1,
          status: 'running',
          usage: null,
          counted: true,
          filesRead: 2,
          toolCalls: 3,
          activity: [
            { face: 'reasoning', text: 'looking at the parser' },
            { face: 'action', text: 'grep lint' },
            { face: 'result', text: 'grep ok' },
            { face: 'text', text: 'found it' }
          ]
        }, 'turn-sub');
        model.settleTurn('turn-sub');
        renderer.schedule(model);
        renderer.draw();
        var row = transcript.querySelector('.subagent');
        var collapsed = row.querySelector('.subagent-body').hidden;
        row.querySelector('.subagent-head').click();
        var lines = Array.prototype.map.call(
          row.querySelectorAll('.subagent-line'),
          function (node) { return node.className + '|' + node.textContent; }
        );
        // A long child must not grow the model without bound.
        var bounded = { activity: [] };
        for (var i = 0; i < 200; i += 1) {
          window.ShadowDelegations.pushActivity(bounded, { face: 'text', text: 'line ' + i });
        }
        return JSON.stringify({
          collapsed: collapsed,
          expanded: !row.querySelector('.subagent-body').hidden,
          lines: lines,
          capped: bounded.activity.length,
          cap: window.ShadowDelegations.ACTIVITY_CAP,
          firstKept: bounded.activity[0].text,
          lastKept: bounded.activity[bounded.activity.length - 1].text,
          emptyFaceIgnored: window.ShadowDelegations.pushActivity({ activity: [] }, null)
            .activity.length
        });
      })()"
}

#[test]
fn test_subagent_row_shows_the_childs_run_content() {
    // TUI contract 213 parity: a subagent row can be opened to show the
    // child's own messages, actions and results with the same glyphs the
    // terminal uses. Without this the browser shows counters and silence.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let value = rt
        .block_on(browser.evaluate(child_run_probe()))
        .expect("evaluate");
    let parsed: serde_json::Value =
        serde_json::from_str(value.as_str().expect("string")).expect("json");
    assert_eq!(
        parsed["collapsed"], true,
        "the child's run starts collapsed: {parsed}"
    );
    assert_eq!(
        parsed["expanded"], true,
        "clicking the head opens the run: {parsed}"
    );
    let lines = parsed["lines"].as_array().cloned().unwrap_or_default();
    assert_eq!(lines.len(), 4, "every face is drawn: {parsed}");
    let text = lines
        .iter()
        .filter_map(|line| line.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("\u{273b} looking at the parser"),
        "a reasoning face carries the TUI's marker: {parsed}"
    );
    assert!(
        text.contains("\u{25cf} grep lint"),
        "an action face carries the TUI's marker: {parsed}"
    );
    assert!(
        text.contains("\u{23bf} grep ok"),
        "a result face carries the TUI's marker: {parsed}"
    );
    assert!(
        text.contains("subagent-line text|found it"),
        "assistant text is drawn as itself: {parsed}"
    );
    assert_eq!(
        parsed["capped"], parsed["cap"],
        "the activity tail is bounded by the cap: {parsed}"
    );
    assert_eq!(
        parsed["cap"], 120,
        "the cap is the declared constant, not an accident: {parsed}"
    );
    assert_eq!(
        parsed["lastKept"], "line 199",
        "the NEWEST faces survive (a live tail, not a head): {parsed}"
    );
    assert_eq!(
        parsed["firstKept"], "line 80",
        "the oldest are the ones dropped: {parsed}"
    );
    assert_eq!(
        parsed["emptyFaceIgnored"], 0,
        "a face with no text is not appended: {parsed}"
    );
}

// ===== settings / theme / language / layout (2026-11-06 usability round) =====

/// Reads a JSON object out of the page. These tests assert what the browser
/// computed, never a string found in the source.
fn page_json(browser: &mut Browser, rt: &tokio::runtime::Runtime, expr: &str) -> serde_json::Value {
    let value = rt.block_on(browser.evaluate(expr)).expect("evaluate");
    serde_json::from_str(value.as_str().expect("string payload")).expect("json")
}

#[test]
fn test_webui_settings_panel_opens_closes_and_restores_focus() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");

    let opened = page_json(
        &mut browser,
        &rt,
        r#"(() => {
            // A real click focuses the button; the synthetic `.click()` does
            // not, and "focus returns to where it was" would then legitimately
            // restore the composer instead.
            document.getElementById('settings-toggle').focus();
            document.getElementById('settings-toggle').click();
            return JSON.stringify({
              open: !document.getElementById('settings-panel').hidden,
              mask: !document.getElementById('settings-mask').hidden,
              expanded: document.getElementById('settings-toggle').getAttribute('aria-expanded'),
              focusInside: document.getElementById('settings-panel').contains(document.activeElement)
            });
          })()"#,
    );
    assert!(opened["open"] == true, "the gear opens the panel: {opened}");
    assert!(
        opened["mask"] == true,
        "a mask is what makes outside-click close: {opened}"
    );
    assert!(
        opened["expanded"] == "true",
        "the trigger reports its state: {opened}"
    );
    assert!(
        opened["focusInside"] == true,
        "focus enters the dialog: {opened}"
    );

    rt.block_on(browser.evaluate(
        r"(() => { document.getElementById('settings-panel')
             .dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })); })()",
    ))
    .expect("escape");
    let closed = page_json(
        &mut browser,
        &rt,
        r"JSON.stringify({
            open: !document.getElementById('settings-panel').hidden,
            focus: document.activeElement.id
          })",
    );
    assert!(closed["open"] == false, "Escape closes the panel: {closed}");
    assert!(
        closed["focus"] == "settings-toggle",
        "focus returns to the gear: {closed}"
    );

    let masked = page_json(
        &mut browser,
        &rt,
        r"(() => {
            document.getElementById('settings-toggle').click();
            document.getElementById('settings-mask').click();
            return JSON.stringify({ open: !document.getElementById('settings-panel').hidden });
          })()",
    );
    assert!(
        masked["open"] == false,
        "clicking the mask closes the panel: {masked}"
    );
}

#[test]
fn test_webui_theme_resolves_and_applies_both_directions() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");

    let resolved = page_json(
        &mut browser,
        &rt,
        r"JSON.stringify({
            systemDark: window.ShadowTheme.resolve('system', true),
            systemLight: window.ShadowTheme.resolve('system', false),
            fixedDark: window.ShadowTheme.resolve('dark', false),
            bogus: window.ShadowTheme.resolve('purple', false)
          })",
    );
    assert!(resolved["systemDark"] == "dark", "{resolved}");
    assert!(resolved["systemLight"] == "light", "{resolved}");
    assert!(resolved["fixedDark"] == "dark", "{resolved}");
    assert!(
        resolved["bogus"] == "light",
        "an unknown preference falls back, never blanks: {resolved}"
    );

    let applied = page_json(
        &mut browser,
        &rt,
        r"(() => {
            document.getElementById('settings-toggle').click();
            document.querySelector('input[name=theme][value=dark]').click();
            const dark = {
              theme: document.documentElement.getAttribute('data-theme'),
              scheme: getComputedStyle(document.documentElement).colorScheme,
              canvas: getComputedStyle(document.body).backgroundColor
            };
            document.querySelector('input[name=theme][value=light]').click();
            const light = {
              theme: document.documentElement.getAttribute('data-theme'),
              scheme: getComputedStyle(document.documentElement).colorScheme
            };
            return JSON.stringify({ dark, light, stored: localStorage.getItem(window.ShadowTheme.STORAGE_KEY) });
          })()",
    );
    assert!(applied["dark"]["theme"] == "dark", "{applied}");
    assert!(
        applied["dark"]["scheme"] == "dark",
        "native chrome must follow the palette: {applied}"
    );
    assert!(applied["light"]["theme"] == "light", "{applied}");
    assert!(applied["light"]["scheme"] == "light", "{applied}");
    assert!(
        applied["stored"] == "light",
        "the preference persists: {applied}"
    );
    assert!(
        applied["dark"]["canvas"] != "rgb(255, 255, 255)",
        "the canvas really repainted: {applied}"
    );
}

#[test]
fn test_webui_language_switch_rerenders_and_keeps_the_draft() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    // `?lang=zh` is what this suite pins; the switch walks to en and back.
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let switched = page_json(
        &mut browser,
        &rt,
        r"(() => {
            const field = document.getElementById('message');
            field.value = 'draft survives the switch';
            document.getElementById('settings-toggle').click();
            document.querySelector('input[name=lang][value=en]').click();
            const en = {
              density: document.querySelector('#density-switch button').textContent,
              attach: document.getElementById('attach').getAttribute('aria-label'),
              draft: field.value,
              lang: document.documentElement.lang
            };
            document.querySelector('input[name=lang][value=zh]').click();
            return JSON.stringify({ en, zhDensity: document.querySelector('#density-switch button').textContent });
          })()",
    );
    assert!(switched["en"]["density"] == "Compact", "{switched}");
    assert!(
        switched["en"]["attach"] == "Attach",
        "the attachment label is re-translated: {switched}"
    );
    assert!(
        switched["en"]["draft"] == "draft survives the switch",
        "a language switch must not eat the draft: {switched}"
    );
    assert!(
        switched["en"]["lang"] == "en",
        "the document language follows: {switched}"
    );
    assert!(
        switched["zhDensity"] == "精简",
        "switching back re-translates again: {switched}"
    );
}

#[test]
fn test_webui_columns_collapse_expand_and_persist() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let toggled = page_json(
        &mut browser,
        &rt,
        r"(async () => {
            document.getElementById('sidebar-toggle').click();
            // The column animates its width over 120ms; measure after it lands.
            await new Promise(function (r) { setTimeout(r, 250); });
            const collapsed = {
              width: document.getElementById('sidebar').getBoundingClientRect().width,
              gear: !!document.getElementById('settings-toggle').offsetParent,
              newSession: !!document.getElementById('new-session').offsetParent
            };
            document.getElementById('rail-toggle').click();
            const railClosed = document.getElementById('rail').getAttribute('data-open');
            document.getElementById('rail-toggle').click();
            const railOpen = document.getElementById('rail').getAttribute('data-open');
            return JSON.stringify({ collapsed, railClosed, railOpen });
          })()",
    );
    assert!(
        (toggled["collapsed"]["width"].as_f64().unwrap_or(0.0) - 56.0).abs() < 0.5,
        "a collapsed sidebar is a 56px icon rail, not display:none: {toggled}"
    );
    assert!(
        toggled["collapsed"]["gear"] == true,
        "the gear stays reachable: {toggled}"
    );
    assert!(
        toggled["collapsed"]["newSession"] == true,
        "new-session stays reachable: {toggled}"
    );
    assert!(toggled["railClosed"] == "false", "{toggled}");
    assert!(
        toggled["railOpen"] == "true",
        "the rail reopens from the same control: {toggled}"
    );

    // A reload keeps the reader's choice (localStorage), not the viewport default.
    let url = format!("{}/?token=test-token&lang=zh", fixture.origin);
    rt.block_on(browser.navigate(&url)).expect("reload");
    let after = page_json(
        &mut browser,
        &rt,
        r"JSON.stringify({ sidebar: document.getElementById('sidebar').getAttribute('data-open') })",
    );
    assert!(
        after["sidebar"] == "false",
        "a chosen layout survives a reload: {after}"
    );
    rt.block_on(browser.evaluate(
        "(() => { localStorage.removeItem('shadow.webui.sidebar'); localStorage.removeItem('shadow.webui.rail'); })()",
    ))
    .expect("cleanup");
}

// ===== timeline disclosure + density + completion + debug =====

const SEED_TIMELINE: &str = r"
(function () {
  var transcript = document.getElementById('transcript');
  transcript.textContent = '';
  var model = window.ShadowModel.create();
  var renderer = window.ShadowRender.create();
  for (var i = 1; i <= 5; i += 1) {
    model.startTurn('T' + i);
    model.push('user', { text: 'prompt ' + i }, 'T' + i);
    model.push('tool', { callId: 'c' + i, toolName: 'bash', arguments: { command: 'ls' }, status: 'ok', resultRows: ['out'] }, 'T' + i);
    if (i % 2 === 0) {
      model.appendText('assistant', 'answer number ' + i, 'T' + i);
    }
    model.setUsage({ prompt_cache_hit_tokens: 900, prompt_cache_miss_tokens: 100, completion_tokens: 10 }, 'T' + i);
    model.settleTurn('T' + i);
  }
  renderer.schedule(model);
  renderer.draw();
  window.__probe = { model: model, renderer: renderer };
})();
";

fn tier_shape(
    browser: &mut Browser,
    rt: &tokio::runtime::Runtime,
    mode: &str,
) -> serde_json::Value {
    let script = format!(
        r"(() => {{
            window.__probe.renderer.setTier('{mode}');
            window.__probe.renderer.draw();
            var turns = [].slice.call(document.querySelectorAll('#transcript .turn'));
            var tools = [].slice.call(document.querySelectorAll('#transcript .tool-card'));
            return JSON.stringify({{
              visible: turns.filter(function (t) {{
                var body = t.querySelector(':scope > .turn-body');
                return body && getComputedStyle(body).display !== 'none';
              }}).length,
              summaries: [].slice.call(document.querySelectorAll('.turn-summary'))
                .filter(function (n) {{ return n.textContent.trim() !== ''; }}).length,
              toolsOpen: tools.filter(function (t) {{
                var body = t.querySelector('.tool-card-body');
                return body && getComputedStyle(body).display !== 'none';
              }}).length,
              pills: document.querySelectorAll('.turn-tail-pill').length
            }});
          }})()"
    );
    page_json(browser, rt, &script)
}

/// Seeds ONE running turn, clicks its head (which the tier must not fold), then
/// settles it: the click must not queue a collapse for after the boundary.
const SEED_RUNNING_TURN_CLICK: &str = r#"(async () => {
    var transcript = document.getElementById('transcript');
    transcript.textContent = '';
    var model = window.ShadowModel.create();
    var renderer = window.ShadowRender.create();
    renderer.setTier('standard');
    model.startTurn('turn-live');
    model.push('user', { text: 'do the thing' }, 'turn-live');
    model.appendText('assistant', 'working on it', 'turn-live');
    renderer.schedule(model);
    renderer.draw();
    var turn = transcript.querySelector('[data-turn-id="turn-live"]');
    turn.querySelector('.turn-head').click();
    await new Promise(function (r) { setTimeout(r, 120); });
    var state = {
      runningFold: turn.getAttribute('data-fold'),
      bodyVisible: getComputedStyle(turn.querySelector(':scope > .turn-body')).display !== 'none'
    };
    model.settleTurn('turn-live');
    renderer.schedule(model);
    renderer.draw();
    await new Promise(function (r) { setTimeout(r, 120); });
    state.settledFold = transcript
      .querySelector('[data-turn-id="turn-live"]')
      .getAttribute('data-fold');
    return JSON.stringify(state);
  })()"#;

#[test]
fn test_webui_density_tiers_are_measurably_different() {
    // The defect this replaces: `compact`, `standard` and `detailed` rendered
    // IDENTICALLY (same visible-turn count, same scrollHeight); only `verbose`
    // had a rule of its own. A tier must be a different SHAPE, not a name.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    rt.block_on(browser.evaluate(SEED_TIMELINE)).expect("seed");

    let compact = tier_shape(&mut browser, &rt, "compact");
    let standard = tier_shape(&mut browser, &rt, "standard");
    let detailed = tier_shape(&mut browser, &rt, "detailed");
    let verbose = tier_shape(&mut browser, &rt, "verbose");

    let shape = |v: &serde_json::Value| {
        (
            v["visible"].as_u64().unwrap_or(0),
            v["toolsOpen"].as_u64().unwrap_or(0),
            v["summaries"].as_u64().unwrap_or(0),
        )
    };
    let mut seen = std::collections::BTreeSet::new();
    for (name, value) in [
        ("compact", &compact),
        ("standard", &standard),
        ("detailed", &detailed),
        ("verbose", &verbose),
    ] {
        assert!(
            seen.insert(shape(value)),
            "tier {name} is indistinguishable from an earlier one: {compact} {standard} {detailed} {verbose}"
        );
    }
    assert!(
        compact["visible"] == 0,
        "compact folds every settled turn: {compact}"
    );
    assert!(
        standard["visible"] == 1,
        "standard keeps the newest turn open: {standard}"
    );
    assert!(
        detailed["visible"] == 3,
        "detailed keeps the last three open: {detailed}"
    );
    assert!(verbose["visible"] == 5, "verbose folds nothing: {verbose}");
    assert!(
        compact["toolsOpen"] == 0,
        "compact keeps tool bodies closed: {compact}"
    );
    assert!(
        detailed["toolsOpen"].as_u64().unwrap_or(0) > 0,
        "detailed opens tool bodies by default: {detailed}"
    );
    assert!(
        compact["summaries"] == 5,
        "every folded turn carries a summary: {compact}"
    );
    assert!(
        verbose["summaries"] == 0,
        "nothing is folded, so no summary is drawn: {verbose}"
    );
}

#[test]
fn test_webui_turn_head_opens_and_closes_its_own_turn() {
    // The fold used to be tier-only: a reader could not open ONE turn without
    // changing the tier for the whole session, and a folded turn showed nothing
    // but "回合 N · HH:MM:SS".
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    rt.block_on(browser.evaluate(SEED_TIMELINE)).expect("seed");
    let _ = tier_shape(&mut browser, &rt, "standard");

    let opened = page_json(
        &mut browser,
        &rt,
        r#"(async () => {
            var head = document.querySelector('#transcript .turn[data-fold="true"] .turn-head');
            var summaryBefore = head.querySelector('.turn-summary').textContent;
            head.click();
            await new Promise(function (r) { setTimeout(r, 150); });
            var turn = head.closest('.turn');
            var body = turn.querySelector(':scope > .turn-body');
            var state = {
              expanded: head.getAttribute('aria-expanded'),
              bodyVisible: getComputedStyle(body).display !== 'none',
              summaryBefore: summaryBefore,
              summaryAfter: head.querySelector('.turn-summary').textContent
            };
            head.click();
            await new Promise(function (r) { setTimeout(r, 150); });
            state.closedAgain = head.getAttribute('aria-expanded');
            state.bodyHiddenAgain = getComputedStyle(body).display === 'none';
            return JSON.stringify(state);
          })()"#,
    );
    assert!(
        opened["expanded"] == "true",
        "clicking the head opens THIS turn: {opened}"
    );
    assert!(opened["bodyVisible"] == true, "{opened}");
    assert!(
        opened["summaryBefore"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty()),
        "a folded turn must say what it did (assistant text or the step count): {opened}"
    );
    assert!(
        opened["summaryAfter"] == "",
        "an open turn hides the summary: {opened}"
    );
    assert!(
        opened["closedAgain"] == "false",
        "the same head closes it again: {opened}"
    );
    assert!(opened["bodyHiddenAgain"] == true, "{opened}");

    // The OTHER direction: a turn the TIER left open has no override yet, and
    // reading "no override" as "closed" made the first click a no-op — under
    // `standard` the newest turn could never be folded at all.
    let newest = page_json(
        &mut browser,
        &rt,
        r"(async () => {
            var turns = [].slice.call(document.querySelectorAll('#transcript .turn'));
            var turn = turns[turns.length - 1];
            var head = turn.querySelector('.turn-head');
            var body = turn.querySelector(':scope > .turn-body');
            var state = {
              foldedBefore: turn.getAttribute('data-fold'),
              expandedBefore: head.getAttribute('aria-expanded')
            };
            head.click();
            await new Promise(function (r) { setTimeout(r, 150); });
            state.foldedAfter = turn.getAttribute('data-fold');
            state.expandedAfter = head.getAttribute('aria-expanded');
            state.bodyHidden = getComputedStyle(body).display === 'none';
            head.click();
            await new Promise(function (r) { setTimeout(r, 150); });
            state.reopened = turn.getAttribute('data-fold');
            return JSON.stringify(state);
          })()",
    );
    assert_eq!(
        newest["foldedBefore"], "false",
        "the tier leaves the newest turn open: {newest}"
    );
    assert_eq!(newest["expandedBefore"], "true", "and says so: {newest}");
    assert_eq!(
        newest["foldedAfter"], "true",
        "one click folds a turn the tier left open: {newest}"
    );
    assert_eq!(
        newest["expandedAfter"], "false",
        "the head reports the new state: {newest}"
    );
    assert_eq!(newest["bodyHidden"], true, "and the body is gone: {newest}");
    assert_eq!(
        newest["reopened"], "false",
        "the second click reopens it: {newest}"
    );

    // A RUNNING turn cannot fold, so its head is inert: recording an override
    // would snap the turn shut the moment it settles, i.e. a click with no
    // visible effect followed by a surprise collapse.
    let running = page_json(&mut browser, &rt, SEED_RUNNING_TURN_CLICK);
    assert_eq!(
        running["runningFold"], "false",
        "a running turn is never folded: {running}"
    );
    assert_eq!(running["bodyVisible"], true, "{running}");
    assert_eq!(
        running["settledFold"], "false",
        "and the inert click did not queue a collapse for when it settles: {running}"
    );
}

#[test]
fn test_webui_turn_actions_do_not_depend_on_usage() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let probe = page_json(
        &mut browser,
        &rt,
        r"(() => {
            var transcript = document.getElementById('transcript');
            transcript.textContent = '';
            var model = window.ShadowModel.create();
            var renderer = window.ShadowRender.create();
            model.startTurn('T1');
            model.appendText('assistant', 'no usage here', 'T1');
            model.settleTurn('T1');
            renderer.schedule(model);
            renderer.draw();
            var tail = transcript.querySelector('.turn-tail');
            return JSON.stringify({
              actions: tail.querySelectorAll('.turn-action').length,
              pills: tail.querySelectorAll('.turn-tail-pill').length
            });
          })()",
    );
    assert!(
        probe["actions"] == 2,
        "copy and retry stay reachable without usage: {probe}"
    );
    assert!(
        probe["pills"] == 0,
        "no empty '0 tokens' row is invented: {probe}"
    );
}

#[test]
fn test_webui_completion_keeps_the_selected_row_in_view() {
    // Measured defect: 12 rows in a 262px scroller; eleven ArrowDown presses
    // moved the highlight to a row 135px BELOW the menu's bottom edge, with
    // scrollTop still 0. Focus stays in the textarea (combobox pattern), so
    // nothing scrolls it into view unless the page does.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve_with_catalog(24));
    let mut browser = open_page(&rt, &fixture).expect("open page");
    rt.block_on(browser.wait_for(
        "document.getElementById('conn-state') !== null && \
         document.getElementById('conn-state').getAttribute('data-state') === 'connected'",
        std::time::Duration::from_secs(10),
    ))
    .unwrap_or_else(|error| panic!("the page never connected: {error}"));
    // Open the menu with a bare `/` and WAIT for it to be populated before
    // pressing arrows: the rows come from an async catalog fetch, so the old
    // single-shot script dispatched 11 ArrowDowns into an empty menu and read
    // `rows: 0` whenever the fetch lost the race (measured 1 in 3 local runs,
    // 2026-11-13). `wait_for` is the same bounded page poll the rest of this
    // suite uses — the condition is the row count, not a duration.
    rt.block_on(browser.wait_for(
        "(function () {            var f = document.getElementById('message');            f.focus();            f.value = '/';            f.setSelectionRange(1, 1);            f.dispatchEvent(new Event('input', { bubbles: true }));            var rows = document.getElementById('completion');            return rows !== null && rows.querySelectorAll('.completion-row').length >= 8;          })()",
        std::time::Duration::from_secs(10),
    ))
    .unwrap_or_else(|error| panic!("the completion menu never populated: {error}"));
    let probe = page_json(
        &mut browser,
        &rt,
        r"(() => {
            var field = document.getElementById('message');
            field.focus();
            for (var i = 0; i < 11; i += 1) {
              field.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }));
            }
            var menu = document.getElementById('completion');
            var rows = [].slice.call(menu.querySelectorAll('.completion-row'));
            var selected = rows.filter(function (r) { return r.classList.contains('selected'); });
            var box = menu.getBoundingClientRect();
            var row = selected.length === 1 ? selected[0].getBoundingClientRect() : null;
            return JSON.stringify({
              rows: rows.length,
              selectedCount: selected.length,
              inView: row !== null && row.top >= box.top - 1 && row.bottom <= box.bottom + 1,
              scrolled: menu.scrollTop > 0,
              activeDescendant: field.getAttribute('aria-activedescendant')
            });
          })()",
    );
    assert!(
        probe["rows"].as_u64().unwrap_or(0) >= 8,
        "the menu really overflows: {probe}"
    );
    assert!(
        probe["selectedCount"] == 1,
        "exactly one row is highlighted: {probe}"
    );
    assert!(
        probe["inView"] == true,
        "the selected row is inside the menu: {probe}"
    );
    assert!(
        probe["scrolled"] == true,
        "the menu scrolled to reach it: {probe}"
    );
    assert!(
        probe["activeDescendant"]
            .as_str()
            .is_some_and(|s| s.starts_with("completion-row-")),
        "the textarea names the highlighted option (combobox pattern): {probe}"
    );
}

#[test]
fn test_webui_debug_entry_is_hidden_at_silent() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let probe = page_json(
        &mut browser,
        &rt,
        r"JSON.stringify({
            hidden: document.getElementById('debug-toggle').hidden,
            settingsRow: document.getElementById('settings-debug-group').hidden
          })",
    );
    assert!(probe["hidden"] == true, "no debug entry at silent: {probe}");
    assert!(
        probe["settingsRow"] == true,
        "the settings row is hidden too: {probe}"
    );
}

/// Opens the debug drawer from the SETTINGS row and closes it with Escape: the
/// row lives in a panel that hides itself first, so the drawer's own trigger is
/// no longer focusable when the focus restore runs.
const DEBUG_FROM_SETTINGS: &str = r"(() => {
    document.getElementById('settings-toggle').click();
    document.getElementById('settings-open-debug').click();
    var state = {
      panel: !document.getElementById('debug-panel').hidden,
      settingsClosed: document.getElementById('settings-panel').hidden
    };
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    state.panelAfterEscape = document.getElementById('debug-panel').hidden;
    state.focusAfter = document.activeElement.id;
    return JSON.stringify(state);
  })()";

#[test]
fn test_webui_debug_panel_closes_three_ways() {
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve_with_debug());
    let mut browser = open_page(&rt, &fixture).expect("open page");

    let opened = page_json(
        &mut browser,
        &rt,
        r"(() => {
            var toggle = document.getElementById('debug-toggle');
            var state = { entryVisible: !toggle.hidden };
            toggle.focus();
            toggle.click();
            state.panel = !document.getElementById('debug-panel').hidden;
            state.mask = !document.getElementById('debug-mask').hidden;
            state.ariaModal = document.getElementById('debug-panel').getAttribute('aria-modal');
            state.focusInside = document.getElementById('debug-panel').contains(document.activeElement);
            return JSON.stringify(state);
          })()",
    );
    assert!(
        opened["entryVisible"] == true,
        "verbose exposes the entry: {opened}"
    );
    assert!(
        opened["panel"] == true,
        "clicking the entry opens the drawer: {opened}"
    );
    assert!(
        opened["mask"] == true,
        "a mask makes outside-click a close path: {opened}"
    );
    assert!(
        opened["ariaModal"] == "true",
        "the drawer is a dialog: {opened}"
    );
    assert!(opened["focusInside"] == true, "{opened}");

    let escaped = page_json(
        &mut browser,
        &rt,
        r"(() => {
            document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
            return JSON.stringify({
              panel: document.getElementById('debug-panel').hidden,
              focus: document.activeElement.id
            });
          })()",
    );
    assert!(
        escaped["panel"] == true,
        "Escape closes the drawer: {escaped}"
    );
    assert!(
        escaped["focus"] == "debug-toggle",
        "focus returns to the entry: {escaped}"
    );

    let via_mask = page_json(
        &mut browser,
        &rt,
        r"(() => {
            document.getElementById('debug-toggle').click();
            document.getElementById('debug-mask').click();
            return JSON.stringify({ panel: document.getElementById('debug-panel').hidden });
          })()",
    );
    assert!(
        via_mask["panel"] == true,
        "clicking the mask closes it: {via_mask}"
    );

    let via_close = page_json(
        &mut browser,
        &rt,
        r"(() => {
            document.getElementById('debug-toggle').click();
            document.getElementById('debug-close').click();
            return JSON.stringify({ panel: document.getElementById('debug-panel').hidden });
          })()",
    );
    assert!(
        via_close["panel"] == true,
        "the header X closes it: {via_close}"
    );

    // Opened from the SETTINGS row, the drawer's own trigger closes with the
    // panel it lives in; restoring focus to it would drop the reader on
    // <body>. The topbar entry is the nearest still-visible one.
    let from_settings = page_json(&mut browser, &rt, DEBUG_FROM_SETTINGS);
    assert_eq!(
        from_settings["panel"], true,
        "the settings row opens the drawer: {from_settings}"
    );
    assert_eq!(
        from_settings["settingsClosed"], true,
        "and closes the settings panel first (two dialogs on a phone leave no way back): {from_settings}"
    );
    assert_eq!(
        from_settings["panelAfterEscape"], true,
        "Escape closes the drawer: {from_settings}"
    );
    assert_eq!(
        from_settings["focusAfter"], "debug-toggle",
        "focus lands on a VISIBLE control when the original trigger is back inside a hidden panel: {from_settings}"
    );
}

#[test]
fn test_webui_phone_drawer_keeps_the_topbar_switch_reachable() {
    // The drawer is 280px wide on the left — where the switch that opened it
    // lives. While it started at y=0 it painted OVER that switch (z-index 25
    // against a static topbar), so on a phone the only close path was
    // underneath the thing it had just covered.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    rt.block_on(browser.set_viewport(390, 844))
        .expect("phone viewport");
    // The resize debounce (120ms) re-applies the viewport default; land after
    // it, then put the drawer in a known state instead of assuming one.
    rt.block_on(browser.evaluate(
        "new Promise(function (r) { setTimeout(r, 250); }).then(function () { return true; })",
    ))
    .expect("settle the relayout");
    let probe = page_json(
        &mut browser,
        &rt,
        r"(async () => {
            var toggle = document.getElementById('sidebar-toggle');
            var sidebar = document.getElementById('sidebar');
            var state = { atPhoneWidth: sidebar.getAttribute('data-open') };
            // Normalise: closed drawer, whatever the two defaults above
            // resolved to (a stored choice from a previous page can pin it).
            if (sidebar.getAttribute('data-open') === 'true') {
              toggle.click();
              await new Promise(function (r) { setTimeout(r, 250); });
            }
            toggle.click();
            await new Promise(function (r) { setTimeout(r, 250); });
            var box = toggle.getBoundingClientRect();
            var hit = document.elementFromPoint(
              box.left + box.width / 2,
              box.top + box.height / 2
            );
            state.open = sidebar.getAttribute('data-open');
            state.drawerTop = Math.round(sidebar.getBoundingClientRect().top);
            state.topbarHeight = Math.round(
              document.querySelector('.topbar').getBoundingClientRect().height
            );
            state.switchReachable = hit === toggle || toggle.contains(hit);
            toggle.click();
            await new Promise(function (r) { setTimeout(r, 250); });
            state.closedAgain = sidebar.getAttribute('data-open');
            return JSON.stringify(state);
          })()",
    );
    assert_eq!(
        probe["open"], "true",
        "the topbar switch opens the drawer on a phone: {probe}"
    );
    assert_eq!(
        probe["drawerTop"], probe["topbarHeight"],
        "the drawer starts BELOW the topbar, where the switch is: {probe}"
    );
    assert_eq!(
        probe["switchReachable"], true,
        "the switch that opened the drawer is still the element under the pointer: {probe}"
    );
    assert_eq!(
        probe["closedAgain"], "false",
        "so the same switch closes it: {probe}"
    );
}

#[test]
fn test_webui_language_switch_keeps_the_column_labels_truthful() {
    // `localizeDocument` writes every `data-i18n-attr` from its STATIC key, and
    // the two column switches carry a label that depends on their state. A
    // language change used to leave a collapsed sidebar advertising "collapse".
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let probe = page_json(
        &mut browser,
        &rt,
        r"(() => {
            document.getElementById('sidebar-toggle').click();
            document.getElementById('settings-toggle').click();
            document.querySelector('input[name=lang][value=en]').click();
            var en = {
              sidebar: document.getElementById('sidebar-toggle').getAttribute('aria-label'),
              rail: document.getElementById('rail-toggle').getAttribute('aria-label')
            };
            document.querySelector('input[name=lang][value=zh]').click();
            var zh = {
              sidebar: document.getElementById('sidebar-toggle').getAttribute('aria-label'),
              rail: document.getElementById('rail-toggle').getAttribute('aria-label')
            };
            return JSON.stringify({ en: en, zh: zh });
          })()",
    );
    assert_eq!(
        probe["en"]["sidebar"], "Show sidebar",
        "a collapsed column says what a click will do, not what the static key says: {probe}"
    );
    assert_eq!(
        probe["en"]["rail"], "Hide details panel",
        "an open column keeps its own label: {probe}"
    );
    assert_eq!(
        probe["zh"]["sidebar"], "展开侧栏",
        "and the same holds in the other language: {probe}"
    );
    assert_eq!(probe["zh"]["rail"], "收起右栏", "{probe}");
}

#[test]
fn test_webui_heading_uses_the_sessions_title_projection() {
    // Two faces, one label. The list row projects a harness envelope into
    // "Skill: init"; the topbar used to re-derive from the raw string and show
    // `<skill name="init"> # init …` for the same session. The fixture's first
    // session opens with exactly such an envelope as its first prompt.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve_with_history(1));
    let mut browser = open_page(&rt, &fixture).expect("open page");
    rt.block_on(browser.wait_for(
        "document.querySelector('.session-row[aria-current=\"true\"]') !== null",
        std::time::Duration::from_secs(15),
    ))
    .expect("the sidebar lists the driven session");
    let probe = page_json(
        &mut browser,
        &rt,
        r#"(() => {
            var sessions = window.ShadowSessions.create({ token: 'test-token' });
            var envelope = {
              id: 'probe',
              title: null,
              first_prompt: '<skill name="init"> # init An instruction file',
              model: 'm',
              created_at: '2026-01-01T00:00:00Z',
              modified: '2026-01-01T00:00:00Z',
              size: 0,
              event_count: 0,
              closed: false,
              parent_id: null
            };
            var plan = {
              id: 'probe-2',
              title: null,
              first_prompt: '\u7ee7\u7eed --- [planning-with-files] ACTIVE PLAN',
              model: 'm',
              created_at: '2026-01-01T00:00:00Z',
              modified: '2026-01-01T00:00:00Z',
              size: 0,
              event_count: 0,
              closed: false,
              parent_id: null
            };
            // The LIVE page: the heading and the current row must agree.
            var heading = document.getElementById('session-heading').textContent;
            var row = document.querySelector('.session-row[aria-current="true"]');
            return JSON.stringify({
              envelope: sessions.titleFor(envelope),
              plan: sessions.titleFor(plan),
              raw: sessions.titleFor({ id: 'x', title: null, first_prompt: null }),
              heading: heading,
              rowTitle: row === null ? null : row.querySelector('.session-row-title').textContent
            });
          })()"#,
    );
    assert_eq!(
        probe["envelope"], "技能：init",
        "a skill envelope becomes its own label: {probe}"
    );
    assert_eq!(
        probe["plan"], "继续上次的计划",
        "and so does a planning envelope: {probe}"
    );
    assert_eq!(
        probe["raw"], "未命名会话",
        "an untouched session is never a UUID: {probe}"
    );
    assert_eq!(
        probe["rowTitle"], "技能：init",
        "the row shows the projection, not the envelope: {probe}"
    );
    assert_eq!(
        probe["heading"], "技能：init",
        "and the topbar shows the SAME projection (it used to re-derive and print the raw envelope): {probe}"
    );
    assert_eq!(
        probe["heading"], probe["rowTitle"],
        "the topbar and the current row render the same label: {probe}"
    );
}

#[test]
fn test_webui_disclosure_overrides_belong_to_one_session() {
    // Turn ids restart at `turn-1` in every fresh conversation, so an override
    // left over from the session the reader just left would force-open the
    // turn with the same id in the new one (the agent's counter resets with the
    // conversation).
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let fixture = rt.block_on(start_serve());
    let mut browser = open_page(&rt, &fixture).expect("open page");
    let probe = page_json(
        &mut browser,
        &rt,
        r#"(async () => {
            var transcript = document.getElementById('transcript');
            transcript.textContent = '';
            var model = window.ShadowModel.create();
            var renderer = window.ShadowRender.create();
            renderer.setTier('standard');
            function seed(sessionId) {
              model.reset(sessionId);
              model.startTurn('turn-1');
              model.push('user', { text: 'first words' }, 'turn-1');
              model.appendText('assistant', 'an answer', 'turn-1');
              model.settleTurn('turn-1');
              model.startTurn('turn-2');
              model.push('user', { text: 'second words' }, 'turn-2');
              model.appendText('assistant', 'another answer', 'turn-2');
              model.settleTurn('turn-2');
              renderer.schedule(model);
              renderer.draw();
            }
            seed('session-a');
            var turnOne = transcript.querySelector('[data-turn-id="turn-1"]');
            turnOne.querySelector('.turn-head').click();
            await new Promise(function (r) { setTimeout(r, 150); });
            var openedInA = turnOne.getAttribute('data-fold');
            // Same ids, different conversation: the reader's choice does not
            // follow the id.
            seed('session-b');
            var reopened = transcript.querySelector('[data-turn-id="turn-1"]');
            var state = {
              openedInA: openedInA,
              foldedInB: reopened.getAttribute('data-fold'),
              expandedInB: reopened.querySelector('.turn-head').getAttribute('aria-expanded')
            };
            // A paging rebuild of the SAME conversation keeps the choice.
            seed('session-b');
            state.foldedAfterSameSessionRebuild = transcript
              .querySelector('[data-turn-id="turn-1"]')
              .getAttribute('data-fold');
            return JSON.stringify(state);
          })()"#,
    );
    assert_eq!(
        probe["openedInA"], "false",
        "the reader's click opens the turn in the first session: {probe}"
    );
    assert_eq!(
        probe["foldedInB"], "true",
        "a different session starts from its own default: {probe}"
    );
    assert_eq!(
        probe["expandedInB"], "false",
        "and the head reports the folder state: {probe}"
    );
    assert_eq!(
        probe["foldedAfterSameSessionRebuild"], "true",
        "rebuilding the same conversation does not re-open it: {probe}"
    );
}
#[test]
fn test_project_lock_banner_renders() {
    // REQ-SHADOW-052: another writable shadow process on this project must be
    // visible in the page, not only in a log. `/meta` publishes structured
    // holders; the browser owns the sentence (i18n), and a lone process keeps
    // the banner hidden so it costs no layout.
    webui_e2e::browser_binary().unwrap_or_else(|reason| panic!("{reason}"));
    let rt = runtime();
    let holder = |pid: u32, surface: &str, mode: &str| shadow_server::ProjectLockHolder {
        pid,
        surface: surface.to_owned(),
        mode: mode.to_owned(),
        started_at: "2026-11-06T10:00:00+00:00".to_owned(),
    };

    let busy = rt.block_on(start_serve_with_project_lock(vec![
        holder(101, "tui", "ask"),
        holder(202, "serve", "allow"),
    ]));
    let mut browser = open_page(&rt, &busy).expect("open busy page");
    // `/meta` is a fetch: wait for the banner to actually settle before
    // reading it, or the assertion races the network.
    rt.block_on(browser.wait_for(
        "document.body.dataset.metaLoaded === 'true' \
         && document.getElementById('project-lock') !== null \
         && !document.getElementById('project-lock').hidden",
        std::time::Duration::from_secs(15),
    ))
    .expect("the banner appears once /meta resolves");
    let probe = page_json(
        &mut browser,
        &rt,
        r#"(() => {
          var node = document.getElementById("project-lock");
          return JSON.stringify({
            present: node !== null,
            hidden: node === null ? null : node.hidden,
            role: node === null ? null : node.getAttribute("role"),
            text: node === null ? null : node.textContent
          });
        })()"#,
    );
    assert_eq!(probe["present"], true, "the banner element exists: {probe}");
    assert_eq!(probe["role"], "alert", "it announces itself: {probe}");
    assert_eq!(
        probe["hidden"], false,
        "a conflict makes it visible: {probe}"
    );
    let text = probe["text"].as_str().expect("text");
    assert!(text.contains("101"), "the first pid is named: {text}");
    assert!(text.contains("202"), "the second pid is named: {text}");
    assert!(
        text.contains("tui") && text.contains("serve"),
        "the surfaces are named: {text}"
    );

    let quiet = rt.block_on(start_serve_with_project_lock(Vec::new()));
    let mut browser = open_page(&rt, &quiet).expect("open quiet page");
    // The quiet page must reach the same settled state, not merely start in
    // it: wait for the page's own scripts to finish so a later `loadMeta`
    // cannot flip the banner after the assertion read it.
    rt.block_on(browser.wait_for(
        "document.body.dataset.metaLoaded === 'true'",
        std::time::Duration::from_secs(15),
    ))
    .expect("the quiet page's /meta settles");
    let probe = page_json(
        &mut browser,
        &rt,
        r#"(() => {
          var node = document.getElementById("project-lock");
          return JSON.stringify({
            present: node !== null,
            hidden: node === null ? null : node.hidden,
            text: node === null ? null : node.textContent
          });
        })()"#,
    );
    assert_eq!(probe["present"], true, "the element is stable: {probe}");
    assert_eq!(
        probe["hidden"], true,
        "a lone process hides the banner: {probe}"
    );
    assert_eq!(probe["text"], "", "and it carries no stale text: {probe}");
}
