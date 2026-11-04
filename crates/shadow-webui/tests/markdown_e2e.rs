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
        event_seq: Arc::new(AtomicU64::new(0)),
        driver: Arc::new(ServeRunner::new(Box::new(serve_harness))),
        events: tokio::sync::broadcast::channel(256).0,
        refresh: tokio::sync::broadcast::channel(16).0,
        current_submitter: Arc::new(AtomicU64::new(0)),
        next_connection: Arc::new(AtomicU64::new(0)),
        metrics: None,
        debug: None,
        sessions: Some(shadow_server::SessionFace {
            store,
            session: pointer,
        }),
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
    let url = format!("{}/?token=test-token", fixture.origin);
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
