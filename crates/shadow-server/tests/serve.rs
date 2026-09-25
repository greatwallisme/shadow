//! Contract 029 + 031 + 162 integration scenarios over a real serve
//! listener: WS streaming, Web UI hosting, token authentication, and the
//! REAL execution driver (scripted provider turns, ask denial, rollout
//! persistence, busy serialization).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use axum::http::StatusCode;
use futures::{SinkExt, StreamExt};
use shadow_core::agent::ScriptedProvider;
use shadow_core::tools::ToolContext;
use shadow_provider::{Provider, ProviderChunk};
use shadow_rollout::SessionStore;
use shadow_server::auth::{AuthError, HandshakeToken, TokenAuth, TokenSource, token_from_query};
use shadow_server::driver::{ServeHarness, ServeRunner};
use shadow_server::{ServeState, router};
use shadow_webui::WebAssets;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

fn configured(token: &str) -> TokenAuth {
    TokenAuth::from_config(token).expect("valid configured token")
}

/// A serve state over a real scripted driver (contract 162): transport
/// scenarios run against the genuine driver face — there is no stand-in
/// driver type anywhere in this crate.
fn state_with(auth: TokenAuth, driver: Arc<ServeRunner>) -> ServeState {
    ServeState {
        auth,
        assets: WebAssets::embedded(),
        questions: Arc::new(shadow_core::tools::ParkQuestionGate::new(Box::new(
            |_payload, _call_id| {},
        ))),
        startup_profile: shadow_protocol::StartupProfile::Full,
        event_seq: Arc::new(AtomicU64::new(0)),
        driver,
    }
}

/// A serve state over a real scripted driver AND its question gate
/// (contract 189): the gate is the same one the session's ToolContext
/// carries, so the question scenarios resolve the real park.
fn state_with_questions(
    auth: TokenAuth,
    driver: Arc<ServeRunner>,
    questions: Arc<shadow_core::tools::ParkQuestionGate>,
) -> ServeState {
    ServeState {
        auth,
        assets: WebAssets::embedded(),
        questions,
        startup_profile: shadow_protocol::StartupProfile::Full,
        event_seq: Arc::new(AtomicU64::new(0)),
        driver,
    }
}

/// The scripted fixture (contract 162 test assembly): a real
/// [`AgentHarness`] over [`ScriptedProvider`] with the given turns,
/// persisted to a temporary rollout store. Dropping the fixture removes
/// the store directory. `audit` carries the dedicated audit base when the
/// contract 165 scenarios need one — one assembly, parameterized (review
/// fix: no second fixture type to keep in lockstep).
struct Fixture {
    runner: Arc<ServeRunner>,
    /// The question gate this fixture's ToolContext carries (contract 189);
    /// `None` for fixtures built without one (the legacy constructors).
    questions: Option<Arc<shadow_core::tools::ParkQuestionGate>>,
    store: Arc<SessionStore>,
    session_id: String,
    /// The project root the audit path resolved against (exposed so the
    /// audit scenarios compute the exact file the driver writes).
    project_root: std::path::PathBuf,
    _dir: TempDir,
    _spill: TempDir,
}

impl Fixture {
    /// Builds the fixture with the given provider turns; `audit_enabled`
    /// arms the serve audit face. `accepts_images` flips the session's
    /// image-acceptance bit (contract 181) — the serve assembly reads the
    /// provider capability at startup, which the fixture mirrors here.
    fn with_turns_and_audit_accepting(
        turns: Vec<Vec<ProviderChunk>>,
        audit_enabled: bool,
        accepts_images: bool,
    ) -> Self {
        Self::with_turns_gate(turns, audit_enabled, accepts_images, None)
    }

    /// The full constructor (contract 189): an optional question gate wired
    /// into the session's ToolContext.
    fn with_turns_gate(
        turns: Vec<Vec<ProviderChunk>>,
        audit_enabled: bool,
        accepts_images: bool,
        questions: Option<Arc<shadow_core::tools::ParkQuestionGate>>,
    ) -> Self {
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("serve-fixture", turns));
        let dir = TempDir::new().expect("temp store dir");
        let spill = TempDir::new().expect("temp spill dir");
        // The serve assembly shape under test (contract 162): the shared
        // permission gate attached, NO approval gate — ask verdicts deny at
        // once through the headless arm (contract 153).
        let mut context = ToolContext::new(PathBuf::from("."), spill.path().to_path_buf());
        context.permission = Some(Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        )));
        context = context.with_accepts_images(accepts_images);
        // Contract 189: fixtures may carry the question gate (the ask
        // scenarios); every other fixture keeps the headless default.
        if let Some(gate) = &questions {
            context = context
                .with_question(Arc::clone(gate) as Arc<dyn shadow_core::tools::QuestionGate>);
        }
        let context = Arc::new(context);
        let harness = shadow_sdk::AgentHarness::new(
            provider,
            Arc::new(shadow_core::tooling::builtin_registry()),
            &context,
        );
        let store = Arc::new(SessionStore::new(dir.path().to_path_buf()));
        // The audit project root is a dedicated subdir of the store temp
        // dir (NOT the process cwd): each fixture's audit file lands inside
        // its own sandbox, no test writes outside its temp root.
        let project_root = dir.path().join("proj");
        let serve_harness = ServeHarness::new(
            harness,
            Arc::clone(&store),
            None,
            audit_enabled,
            &project_root,
            shadow_protocol::StartupProfile::Full,
        )
        .expect("rollout session creates");
        let session_id = serve_harness.session_id().to_owned();
        Self {
            runner: Arc::new(ServeRunner::new(Box::new(serve_harness))),
            questions,
            store,
            session_id,
            project_root,
            _dir: dir,
            _spill: spill,
        }
    }

    /// An asking fixture (contract 189): turn 1 parks on AskUserQuestion,
    /// turn 2 answers with final text; the returned gate is the session's.
    fn asking() -> (Arc<Self>, Arc<shadow_core::tools::ParkQuestionGate>) {
        let gate = Arc::new(shadow_core::tools::ParkQuestionGate::new(Box::new(
            |_payload, _call_id| {},
        )));
        let turns = vec![
            vec![ProviderChunk::ToolCall {
                call_id: "call-q".to_owned(),
                tool_name: "AskUserQuestion".to_owned(),
                arguments: serde_json::json!({
                    "questions": [{
                        "question": "Which layout?",
                        "header": "layout",
                        "options": [
                            { "label": "sidebar", "description": "left list",
                              "preview": "+side preview" },
                            { "label": "tabs", "description": "top tabs" }
                        ]
                    }]
                }),
            }],
            vec![ProviderChunk::Text {
                text: "done".to_owned(),
            }],
        ];
        (
            Arc::new(Self::with_turns_gate(
                turns,
                false,
                false,
                Some(Arc::clone(&gate)),
            )),
            gate,
        )
    }

    /// The ask fixture over a vision session (contract 181 x 189): an
    /// image submission runs the asking turn, so the image path's forward
    /// loop must deliver the answer frame like the text path.
    fn asking_vision() -> (Arc<Self>, Arc<shadow_core::tools::ParkQuestionGate>) {
        let gate = Arc::new(shadow_core::tools::ParkQuestionGate::new(Box::new(
            |_payload, _call_id| {},
        )));
        let turns = vec![
            vec![ProviderChunk::ToolCall {
                call_id: "call-q".to_owned(),
                tool_name: "AskUserQuestion".to_owned(),
                arguments: serde_json::json!({
                    "questions": [{
                        "question": "Which layout?",
                        "header": "layout",
                        "options": [
                            { "label": "sidebar", "description": "left list" },
                            { "label": "tabs", "description": "top tabs" }
                        ]
                    }]
                }),
            }],
            vec![ProviderChunk::Text {
                text: "done".to_owned(),
            }],
        ];
        (
            Arc::new(Self::with_turns_gate(
                turns,
                false,
                true,
                Some(Arc::clone(&gate)),
            )),
            gate,
        )
    }

    /// Builds the fixture with the given provider turns.
    fn with_turns(turns: Vec<Vec<ProviderChunk>>) -> Self {
        Self::with_turns_and_audit(turns, false)
    }

    /// Builds the fixture with the given provider turns, audit off.
    fn with_turns_and_audit(turns: Vec<Vec<ProviderChunk>>, audit_enabled: bool) -> Self {
        Self::with_turns_and_audit_accepting(turns, audit_enabled, false)
    }

    /// A vision-session fixture (contract 181): the tool context accepts
    /// images, so an upload runs a real turn.
    fn vision_single_reply() -> Self {
        Self::with_turns_and_audit_accepting(
            vec![vec![ProviderChunk::Text {
                text: "hi from model".to_owned(),
            }]],
            false,
            true,
        )
    }

    /// The default scripted fixture: one turn replying "hi from model".
    fn single_reply() -> Self {
        Self::with_turns(vec![vec![ProviderChunk::Text {
            text: "hi from model".to_owned(),
        }]])
    }

    /// Binds an ephemeral port and serves the router with this fixture's
    /// runner (the fixture must outlive the returned server task; keep it
    /// in a binding for the test's duration).
    async fn spawn(self: &Arc<Self>, token: &str) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral");
        let addr = listener.local_addr().expect("local addr");
        let state = match &self.questions {
            Some(gate) => state_with_questions(
                configured(token),
                Arc::clone(&self.runner),
                Arc::clone(gate),
            ),
            None => state_with(configured(token), Arc::clone(&self.runner)),
        };
        tokio::spawn(async move {
            let _ = axum::serve(listener, router(state)).await;
        });
        addr
    }
}

/// Connects an authenticated WS client.
async fn connect(
    addr: SocketAddr,
    token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://{addr}/ws?token={token}");
    let (ws, _resp) = connect_async(url.into_client_request().expect("request builds"))
        .await
        .expect("ws connect");
    ws
}

/// Reads the next text frame as JSON. `Err(())` marks the stream's end —
/// callers assert on the frames they require.
async fn next_json(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<serde_json::Value, ()> {
    while let Some(Ok(frame)) = ws.next().await {
        if let Message::Text(text) = frame {
            return serde_json::from_str(&text).ok().ok_or(());
        }
    }
    Err(())
}

/// Sends a user input frame.
async fn send_input(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    text: &str,
) {
    ws.send(Message::text(
        serde_json::json!({ "type": "user_input", "text": text }).to_string(),
    ))
    .await
    .expect("send");
}

/// Drives one turn to its terminal frame and returns every frame seen.
/// The terminal judgement is the `turn_completed` boundary event (protocol
/// single source, shadow-162 review fix): a narrating turn emits text before
/// tool phases, so frame-shape guessing (`text_delta` is terminal) under-reads
/// multi-phase streams — the boundary event closes every turn, success or
/// failure alike.
async fn drive_turn(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    text: &str,
) -> Vec<serde_json::Value> {
    send_input(ws, text).await;
    read_to_turn_completed(ws).await
}

/// Reads an already-started turn to its terminal frame (the read side of
/// [`drive_turn`], for turns whose input another test flow submitted).
async fn drive_turn_streamed(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Vec<serde_json::Value> {
    read_to_turn_completed(ws).await
}

/// Reads frames until the turn's `turn_completed` boundary arrives.
async fn read_to_turn_completed(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Vec<serde_json::Value> {
    let mut frames = Vec::new();
    loop {
        let value = next_json(ws)
            .await
            .expect("turn produces its frames before the stream ends");
        let is_terminal = value["type"].as_str() == Some("turn_completed");
        frames.push(value);
        if is_terminal {
            return frames;
        }
        // Safety bound: a real turn produces bounded frames; a stuck loop
        // means the wiring regressed, so fail loudly instead of hanging.
        assert!(frames.len() < 64, "turn frame bound exceeded (hang guard)");
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::new()
}

// --- Contract 029: transport basics ---

#[tokio::test]
async fn test_serve_listens_on_addr() {
    // `shadow serve --addr 127.0.0.1:<ephemeral>` equivalent: the port is
    // in listening state (TCP connect + HTTP health check succeed).
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let stream = tokio::net::TcpStream::connect(addr).await;
    assert!(stream.is_ok(), "port must accept connections");
    let health = http()
        .get(format!("http://{addr}/healthz"))
        .send()
        .await
        .expect("health check");
    assert_eq!(health.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_webui_asset_load_failure() {
    // A missing asset path answers 404; the server keeps serving.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let missing = http()
        .get(format!("http://{addr}/nope.js"))
        .send()
        .await
        .expect("missing asset answered");
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    // Server still alive.
    let alive = http()
        .get(format!("http://{addr}/"))
        .send()
        .await
        .expect("index still served");
    assert_eq!(alive.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_webui_remote_drive() {
    // Contract 029 Rule: webui — the browser face and the drive face over
    // one origin. There is no headless browser in v1, so the browser face
    // is pinned by the asset contract (the shell references its script;
    // the script speaks the same wire the server accepts) and the drive
    // face by the real turn that wire produces.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("drive").await;
    let page = http()
        .get(format!("http://{addr}/"))
        .send()
        .await
        .expect("index answered");
    assert_eq!(page.status(), StatusCode::OK);
    let html = page.text().await.expect("index body");
    assert!(html.contains("app.js"), "the shell references its script");
    let script = http()
        .get(format!("http://{addr}/app.js"))
        .send()
        .await
        .expect("app.js answered");
    assert_eq!(script.status(), StatusCode::OK);
    let app = script.text().await.expect("app.js body");
    assert!(app.contains("/ws"), "the UI connects the event stream");
    assert!(
        app.contains("user_input"),
        "the UI submits user messages on the wire"
    );
    let mut ws = connect(addr, "drive").await;
    let frames = drive_turn(&mut ws, "hello from the web ui").await;
    assert!(
        frames.iter().any(|f| f["type"] == "text_delta"),
        "the session streams text back: {frames:?}"
    );
    assert_eq!(
        frames.last().and_then(|f| f["type"].as_str()),
        Some("turn_completed"),
        "the turn closes at its boundary event"
    );
}

// --- Contract 162 Rule: real-driver ---

#[tokio::test]
async fn test_serve_ws_message_drives_real_turn() {
    // A WS user message drives a REAL scripted turn: the frames are the
    // genuine event stream (user_prompt, turn_started, text_delta with the
    // scripted body, turn_usage) — not an echo of the input.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("real").await;
    let mut ws = connect(addr, "real").await;
    send_input(&mut ws, "hello stream").await;

    // The scripted provider emits no Usage chunk, so this fixture's real
    // stream is exactly: user_prompt, turn_started, text_delta,
    // turn_completed (the usage numbers ride the boundary event's `usage`
    // payload only when the provider reported them — contract 150).
    let mut saw_user_prompt = false;
    let mut saw_turn_started = false;
    let mut saw_text_delta = false;
    let mut saw_completed = false;
    let mut last_seq = 0_u64;
    for _ in 0..4 {
        let value = next_json(&mut ws).await.expect("frame arrives");
        // Browser contract (029): the discriminator lives at the frame top
        // level AND the payload nests under `kind`.
        let top = value["type"].as_str().expect("top-level type");
        let nested = value["kind"]["type"].as_str().expect("nested kind type");
        assert_eq!(top, nested, "mirrored discriminator");
        let seq = value["seq"].as_u64().expect("seq");
        assert!(seq > last_seq, "session seq strictly increases");
        last_seq = seq;
        let known = match top {
            "user_prompt" => {
                assert_eq!(value["kind"]["text"], "hello stream");
                saw_user_prompt = true;
                true
            }
            "turn_started" => {
                // The provider truth: the scripted fixture's identity, not
                // a literal stand-in label.
                assert_eq!(value["kind"]["provider"], "fixture");
                assert_eq!(value["kind"]["model"], "serve-fixture");
                saw_turn_started = true;
                true
            }
            "text_delta" => {
                assert_eq!(value["kind"]["text"], "hi from model");
                saw_text_delta = true;
                true
            }
            "turn_completed" => {
                // A successful plain turn: no failure class, no usage (the
                // scripted provider never reported one).
                assert_eq!(
                    value["kind"]["failure"].as_str(),
                    None,
                    "a successful turn carries no failure class"
                );
                saw_completed = true;
                true
            }
            _ => false,
        };
        assert!(known, "unexpected frame {top} in the scripted stream");
    }
    assert!(saw_user_prompt, "prompt event reaches the client");
    assert!(saw_turn_started, "real turn lifecycle reaches the client");
    assert!(saw_text_delta, "scripted text reaches the client");
    assert!(
        saw_completed,
        "every turn closes with the turn_completed boundary"
    );
    let _ = ws.close(None).await;
}

#[tokio::test]
async fn test_serve_tool_call_executes_and_streams_result() {
    // The scripted model calls `read` on a file that exists in the cwd
    // (this crate's own manifest); the server EXECUTES it through the real
    // orchestrator — the ToolResult event carries the file's content — and
    // the follow-up reply is the scripted second turn.
    let manifest = std::fs::read_to_string("Cargo.toml").expect("manifest readable");
    assert!(
        manifest.contains("shadow-server"),
        "fixture file content sanity"
    );
    let fixture = Arc::new(Fixture::with_turns(vec![
        vec![
            ProviderChunk::Text {
                text: "reading the manifest".to_owned(),
            },
            ProviderChunk::ToolCall {
                call_id: "call-1".to_owned(),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({ "path": "Cargo.toml" }),
            },
        ],
        vec![ProviderChunk::Text {
            text: "manifest read done".to_owned(),
        }],
    ]));
    let addr = fixture.spawn("tools").await;
    let mut ws = connect(addr, "tools").await;
    send_input(&mut ws, "read the manifest").await;

    let mut saw_tool_call = false;
    let mut saw_tool_result = false;
    for _ in 0..10 {
        let value = next_json(&mut ws).await.expect("frame arrives");
        match value["type"].as_str().expect("type") {
            "tool_call" => {
                assert_eq!(value["kind"]["tool_name"], "read");
                saw_tool_call = true;
            }
            "tool_result" => {
                let ok = value["kind"]["ok"].as_bool().expect("ok flag");
                assert!(ok, "read executes: {}", value["kind"]);
                // ToolResultRef is an untagged enum: inline text is a bare
                // JSON string in the frame.
                let content = value["kind"]["reference"].as_str().unwrap_or("");
                assert!(
                    content.contains("shadow-server"),
                    "tool result carries the REAL file content, got: {content}"
                );
                saw_tool_result = true;
            }
            "turn_completed" => {
                // The turn closed with its boundary event (the same
                // judgement every driver scenario uses).
                break;
            }
            _ => {}
        }
    }
    assert!(saw_tool_call, "tool call frame streamed");
    assert!(saw_tool_result, "real tool result streamed");
    let _ = ws.close(None).await;
}

#[tokio::test]
async fn test_serve_ask_tool_denied_with_reason_frame() {
    // Serve assembles with NO approval gate (headless, contract 153): a
    // bash call classified ask (dangerous rm) denies at once — the
    // PermissionDenied frame names the reason, the turn completes, and
    // nothing hangs waiting for an operator.
    let fixture = Arc::new(Fixture::with_turns(vec![
        vec![ProviderChunk::ToolCall {
            call_id: "call-ask".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: serde_json::json!({ "command": "rm -rf /tmp/serve-probe" }),
        }],
        vec![ProviderChunk::Text {
            text: "after denial".to_owned(),
        }],
    ]));
    let addr = fixture.spawn("ask").await;
    let mut ws = connect(addr, "ask").await;
    send_input(&mut ws, "remove the probe").await;

    let mut saw_denied = false;
    for _ in 0..12 {
        let value = next_json(&mut ws).await.expect("frame arrives");
        match value["type"].as_str().expect("type") {
            "permission_denied" => {
                saw_denied = true;
                assert_eq!(value["kind"]["tool"], "bash");
                assert!(
                    value["kind"]["reason"]
                        .as_str()
                        .is_some_and(|r| !r.is_empty()),
                    "denial carries a reason: {}",
                    value["kind"]
                );
            }
            "turn_completed" => {
                // The turn closed with its boundary event after the denial.
                break;
            }
            _ => {}
        }
    }
    assert!(
        saw_denied,
        "ask-gated call must surface a permission_denied frame"
    );
    let _ = ws.close(None).await;
}

#[tokio::test]
async fn test_serve_session_persisted_across_reconnect() {
    // The rollout session survives across connections: turn 1 runs on
    // connection 1, the socket drops, connection 2 continues the SAME
    // conversation — the harness is one driver owned by the server state,
    // and its session file keeps every persisted event.
    let fixture = Arc::new(Fixture::with_turns(vec![
        vec![ProviderChunk::Text {
            text: "first answer".to_owned(),
        }],
        vec![ProviderChunk::Text {
            text: "second answer".to_owned(),
        }],
    ]));
    let session_id = fixture.session_id.clone();
    let addr = fixture.spawn("resume").await;

    let mut ws1 = connect(addr, "resume").await;
    drive_turn(&mut ws1, "first question").await;
    let _ = ws1.close(None).await;

    // Reconnect (new WS session, same server process, same driver).
    let mut ws2 = connect(addr, "resume").await;
    drive_turn(&mut ws2, "what did I just ask?").await;
    let _ = ws2.close(None).await;

    // The persisted session holds both turns: load it and confirm the
    // continuation context contains the pre-drop history.
    let loaded = fixture.store.load(&session_id).expect("session loads");
    let prompts: Vec<&str> = loaded
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            shadow_protocol::EventKind::UserPrompt { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        prompts,
        vec!["first question", "what did I just ask?"],
        "both turns persisted to the same rollout session"
    );
    let answers: Vec<String> = loaded
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            // Dual-form (contract 155): the store persists whole-block
            // lines; older sessions may still carry delta lines.
            shadow_protocol::EventKind::TextDelta { text, .. }
            | shadow_protocol::EventKind::AssistantText { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    let joined = answers.join("");
    assert!(
        joined.contains("first answer") && joined.contains("second answer"),
        "both scripted turns persisted: {joined}"
    );
}

#[tokio::test]
async fn test_serve_session_events_persisted_to_rollout() {
    // After one turn, the session JSONL holds the prompt event AND the turn
    // event batch, and the frame count the client received matches the
    // persisted count (the driver persists exactly what it streams).
    let fixture = Arc::new(Fixture::single_reply());
    let session_id = fixture.session_id.clone();
    let addr = fixture.spawn("persist").await;
    let mut ws = connect(addr, "persist").await;
    let frames = drive_turn(&mut ws, "persist me").await;
    let _ = ws.close(None).await;

    let loaded = fixture.store.load(&session_id).expect("session loads");
    assert_eq!(
        loaded.events.len(),
        frames.len(),
        "persisted event count == streamed frame count ({} vs {})",
        loaded.events.len(),
        frames.len()
    );
    assert!(
        loaded
            .events
            .iter()
            .any(|e| matches!(e.kind, shadow_protocol::EventKind::UserPrompt { .. })),
        "prompt event persisted"
    );
    // Dual-form (contract 155): the store persists the projected
    // whole-block line, so the persisted count equals the projected frame
    // count (frames stay delta-shaped on the wire) and the reply rides
    // either form. The wire frames are JSON values; parse them through the
    // typed Event to run the same projection the store ran.
    let typed_frames: Vec<shadow_protocol::Event> = frames
        .iter()
        .filter_map(|frame| serde_json::from_value(frame.clone()).ok())
        .collect();
    assert_eq!(
        loaded.events.len(),
        shadow_protocol::consolidate_deltas(&typed_frames).len(),
        "persisted event count == projected frame count ({} frames)",
        frames.len()
    );
    assert!(
        loaded.events.iter().any(|e| matches!(
            e.kind,
            shadow_protocol::EventKind::TextDelta { .. }
                | shadow_protocol::EventKind::AssistantText { .. }
        )),
        "reply event persisted"
    );
}

#[tokio::test]
async fn test_serve_question_answer_roundtrip() {
    // Contract 189: the streamed ToolCall frame presents the question (zero
    // new downstream frames), the client answers with a question_answer
    // frame MID-TURN, and the turn continues with the answered ToolResult —
    // the concurrent forward loop is what lets the answer reach the park.
    let (fixture, _gate) = Fixture::asking();
    let addr = fixture.spawn("ask").await;
    let mut ws = connect(addr, "ask").await;
    send_input(&mut ws, "pick a layout").await;
    // Read until the tool_call frame (the question presentation).
    let mut call_id = String::new();
    let mut saw_tool_call = false;
    let deadline = std::time::Duration::from_secs(5);
    let started = std::time::Instant::now();
    while started.elapsed() < deadline {
        let frame = next_json(&mut ws).await.expect("frame");
        if frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion" {
            call_id = frame["kind"]["call_id"]
                .as_str()
                .expect("call id")
                .to_owned();
            saw_tool_call = true;
            break;
        }
    }
    assert!(saw_tool_call, "the ToolCall frame presents the question");
    assert_eq!(call_id, "call-q");
    // Answer mid-turn with the real call_id.
    ws.send(Message::text(
        serde_json::json!({
            "type": "question_answer",
            "call_id": call_id,
            "answers": [
                { "question": "Which layout?", "selected": ["sidebar"] }
            ]
        })
        .to_string(),
    ))
    .await
    .expect("answer frame sends");
    // The turn completes with the answered result.
    let frames = read_to_turn_completed(&mut ws).await;
    let answered = frames.iter().any(|frame| {
        frame["type"] == "tool_result"
            && frame["kind"]["reference"]
                .to_string()
                .contains("User has answered your questions:")
    });
    assert!(
        answered,
        "the answered ToolResult rides the stream: {frames:?}"
    );
}

#[tokio::test]
async fn test_serve_question_answer_unknown_callid() {
    // Contract 189: an answer frame with an unknown call_id is an error
    // frame and the connection (and any live park) is undisturbed.
    let (fixture, _gate) = Fixture::asking();
    let addr = fixture.spawn("ask").await;
    let mut ws = connect(addr, "ask").await;
    send_input(&mut ws, "pick a layout").await;
    // Wait for the question to present, then answer with a bogus id.
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(5) {
        let frame = next_json(&mut ws).await.expect("frame");
        if frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion" {
            break;
        }
    }
    ws.send(Message::text(
        serde_json::json!({
            "type": "question_answer",
            "call_id": "bogus-call",
            "decline": true
        })
        .to_string(),
    ))
    .await
    .expect("bogus answer sends");
    // The bogus answer yields an error frame; the park survives and the
    // real id still completes the turn.
    let mut saw_question_error = false;
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(5) {
        let frame = next_json(&mut ws).await.expect("frame");
        if frame["type"] == "error" && frame["kind"]["kind"] == "question" {
            saw_question_error = true;
            break;
        }
    }
    assert!(saw_question_error, "the unknown call_id errors: ");
    ws.send(Message::text(
        serde_json::json!({
            "type": "question_answer",
            "call_id": "call-q",
            "answers": [
                { "question": "Which layout?", "selected": ["tabs"] }
            ]
        })
        .to_string(),
    ))
    .await
    .expect("real answer sends");
    let frames = read_to_turn_completed(&mut ws).await;
    assert!(
        frames.iter().any(|frame| frame["type"] == "tool_result"
            && frame["kind"]["reference"]
                .to_string()
                .contains("User has answered")),
        "the real park was untouched by the bogus answer: {frames:?}"
    );
}

#[tokio::test]
async fn test_serve_raw_answer_assembled_with_annotations() {
    // Contract 189 revision: the WebUI uplink is RAW per-question input —
    // the outcome is assembled server-side through the core single-source
    // builder, so a checked preview option plus leftover Other text
    // backfills the SAME text the TUI face produces (preview + notes
    // annotation segments).
    let (fixture, _gate) = Fixture::asking();
    let addr = fixture.spawn("ask").await;
    let mut ws = connect(addr, "ask").await;
    send_input(&mut ws, "pick a layout").await;
    let mut call_id = String::new();
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(5) {
        let frame = next_json(&mut ws).await.expect("frame");
        if frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion" {
            call_id = frame["kind"]["call_id"].as_str().expect("id").to_owned();
            break;
        }
    }
    assert!(!call_id.is_empty(), "the question presented");
    ws.send(Message::text(
        serde_json::json!({
            "type": "question_answer",
            "call_id": call_id,
            "answers": [
                {
                    "question": "Which layout?",
                    "selected": ["sidebar"],
                    "other_text": "keep it compact"
                }
            ]
        })
        .to_string(),
    ))
    .await
    .expect("raw answer sends");
    let frames = read_to_turn_completed(&mut ws).await;
    let result = frames
        .iter()
        .find(|frame| frame["type"] == "tool_result")
        .expect("answered tool_result rides the stream");
    let text = result["kind"]["reference"].to_string();
    assert!(
        text.contains("selected preview:\\n+side preview"),
        "the preview annotation assembled server-side: {text}"
    );
    assert!(
        text.contains("user notes: keep it compact"),
        "the residual Other text rides as notes: {text}"
    );
}

#[tokio::test]
async fn test_serve_image_turn_question_answer() {
    // Contract 189 revision: the image submission path shares the
    // concurrent forward loop — a question parking inside an image turn
    // receives its answer frame (the same-deadlock fix as the text path,
    // 2026-09-11 review finding C6).
    let (fixture, _gate) = Fixture::asking_vision();
    let addr = fixture.spawn("ask").await;
    let mut ws = connect(addr, "ask").await;
    send_input_image(
        &mut ws,
        "pick a layout with this screenshot",
        &[serde_json::json!({
            "media_type": "image/png",
            "data_base64": "aW1hZ2UtaTE="
        })],
    )
    .await;
    let mut call_id = String::new();
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(5) {
        let frame = next_json(&mut ws).await.expect("frame");
        if frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion" {
            call_id = frame["kind"]["call_id"].as_str().expect("id").to_owned();
            break;
        }
    }
    assert!(!call_id.is_empty(), "the image turn presented the question");
    ws.send(Message::text(
        serde_json::json!({
            "type": "question_answer",
            "call_id": call_id,
            "answers": [
                { "question": "Which layout?", "selected": ["tabs"] }
            ]
        })
        .to_string(),
    ))
    .await
    .expect("answer frame sends");
    let frames = read_to_turn_completed(&mut ws).await;
    assert!(
        frames.iter().any(|frame| frame["type"] == "tool_result"
            && frame["kind"]["reference"]
                .to_string()
                .contains("User has answered")),
        "the image turn's park resolved mid-flight: {frames:?}"
    );
}

#[tokio::test]
async fn test_serve_inturn_input_queued_after_turn() {
    // Contract 189 revision: an input arriving mid-turn (during a question
    // park) rides the session queue and is submitted after the turn, in
    // arrival order — the serial-era semantics restored; no busy frame, no
    // silent drop (2026-09-11 review finding C5).
    let (fixture, _gate) = Fixture::asking();
    let addr = fixture.spawn("ask").await;
    let mut ws = connect(addr, "ask").await;
    send_input(&mut ws, "pick a layout").await;
    let mut call_id = String::new();
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(5) {
        let frame = next_json(&mut ws).await.expect("frame");
        if frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion" {
            call_id = frame["kind"]["call_id"].as_str().expect("id").to_owned();
            break;
        }
    }
    assert!(!call_id.is_empty(), "the question presented");
    // The follow-up arrives WHILE the turn is parked on the question.
    send_input(&mut ws, "and then summarize").await;
    ws.send(Message::text(
        serde_json::json!({
            "type": "question_answer",
            "call_id": call_id,
            "answers": [
                { "question": "Which layout?", "selected": ["sidebar"] }
            ]
        })
        .to_string(),
    ))
    .await
    .expect("answer sends");
    // TWO turn_completed frames follow: the asking turn, then the queued
    // follow-up — and no busy error frame ever appears.
    let mut completions = 0usize;
    let mut saw_busy = false;
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(10) && completions < 2 {
        let frame = next_json(&mut ws).await.expect("frame");
        if frame["type"] == "turn_completed" {
            completions += 1;
        }
        if frame["type"] == "error" && frame["kind"]["kind"] == "busy" {
            saw_busy = true;
        }
    }
    assert!(!saw_busy, "the in-turn follow-up was never refused");
    assert_eq!(
        completions, 2,
        "the queued follow-up ran as its own turn after the asking turn"
    );
}

#[tokio::test]
async fn test_serve_disconnect_resolves_parked_question() {
    // Contract 189 revision: every disconnect path declines an in-flight
    // question park — the turn converges (refused tool_result persists)
    // and the single-flight lease releases, so a fresh connection can
    // submit (2026-09-11 review finding C7: no Busy-wedge until restart).
    let (fixture, _gate) = Fixture::asking();
    let addr = fixture.spawn("ask").await;
    let mut ws = connect(addr, "ask").await;
    send_input(&mut ws, "pick a layout").await;
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(5) {
        let frame = next_json(&mut ws).await.expect("frame");
        if frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion" {
            break;
        }
    }
    // Disconnect while parked.
    let _ = ws.send(Message::Close(None)).await;
    let _ = ws.close(None).await;
    drop(ws);
    // The turn converges and the lease releases: a NEW connection can
    // submit within a bounded wait (retry absorbs the disconnect-to-cleanup
    // propagation window).
    let mut submitted = false;
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(10) && !submitted {
        let mut retry = connect(addr, "ask").await;
        send_input(&mut retry, "next question please").await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let frame = match tokio::time::timeout(
                std::time::Duration::from_secs(2),
                next_json(&mut retry),
            )
            .await
            {
                Ok(frame) => frame.expect("frame"),
                Err(_) => break,
            };
            if frame["type"] == "turn_completed" {
                submitted = true;
                break;
            }
            if frame["type"] == "error" && frame["kind"]["kind"] == "busy" {
                break;
            }
            if std::time::Instant::now() > deadline {
                break;
            }
        }
        if !submitted {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    assert!(
        submitted,
        "the disconnect released the single-flight lease; a new connection submits"
    );
}

#[test]
fn test_webui_question_dialog_assets() {
    // Contract 189: the WebUI knows the question dialog — the tool-name
    // recognition, the option rendering and the question_answer frame
    // assembly all live in the embedded assets.
    let assets = shadow_webui::WebAssets::embedded();
    let app = assets
        .get("/app.js")
        .expect("app.js embedded")
        .body
        .to_owned();
    assert!(
        app.contains("AskUserQuestion"),
        "the tool name is recognized: {app}"
    );
    assert!(
        app.contains("question_answer"),
        "the answer frame is assembled: {app}"
    );
    assert!(
        app.contains("openQuestionDialog"),
        "the dialog rendering exists: {app}"
    );
}

#[tokio::test]
async fn test_serve_concurrent_request_busy_frame() {
    // While a turn is in flight (the scripted provider parks on a notify
    // until released), a second connection's submission gets the busy
    // error frame; the first turn completes undisturbed.
    let hold = Arc::new(tokio::sync::Notify::new());
    let parked = ScriptedProvider::new(
        "serve-fixture",
        vec![vec![ProviderChunk::Text {
            text: "slow answer".to_owned(),
        }]],
    )
    .with_hold_after_first(Arc::clone(&hold));
    let provider: Arc<dyn Provider> = Arc::new(parked);
    let dir = TempDir::new().expect("temp store dir");
    let spill = TempDir::new().expect("temp spill dir");
    let context = Arc::new(ToolContext::new(
        PathBuf::from("."),
        spill.path().to_path_buf(),
    ));
    let harness = shadow_sdk::AgentHarness::new(
        provider,
        Arc::new(shadow_core::tooling::builtin_registry()),
        &context,
    );
    let store = Arc::new(SessionStore::new(dir.path().to_path_buf()));
    let serve_harness = ServeHarness::new(
        harness,
        Arc::clone(&store),
        None,
        false,
        &dir.path().join("proj"),
        shadow_protocol::StartupProfile::Full,
    )
    .expect("session creates");
    let runner = Arc::new(ServeRunner::new(Box::new(serve_harness)));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let state = state_with(configured("busy"), runner);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });

    let mut ws1 = connect(addr, "busy").await;
    send_input(&mut ws1, "slow question").await;
    // The first turn is now parked mid-stream. The second connection must
    // get the busy frame, not a queued turn.
    let mut ws2 = connect(addr, "busy").await;
    send_input(&mut ws2, "me too").await;
    let busy = next_json(&mut ws2).await.expect("busy frame arrives");
    assert_eq!(
        busy["type"], "error",
        "the concurrent request gets an error frame: {busy}"
    );
    assert_eq!(busy["kind"]["kind"], "busy", "busy class: {busy}");
    assert!(
        busy["kind"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("in flight")),
        "busy frame names the condition: {busy}"
    );
    let _ = ws2.close(None).await;

    // Release the hold: the first turn completes with its full stream.
    hold.notify_one();
    let first_frames = drive_turn_streamed(&mut ws1).await;
    assert!(
        first_frames
            .iter()
            .any(|f| f["kind"]["text"] == "slow answer"),
        "first turn undisturbed by the busy rejection: {first_frames:?}"
    );
    let _ = ws1.close(None).await;
}

#[tokio::test]
async fn test_serve_try_submit_serializes() {
    // Driver-level serialization: exactly one submit wins while a turn is
    // in flight; the rest get Busy; after completion the slot reopens and
    // a fresh submit drives again.
    let hold = Arc::new(tokio::sync::Notify::new());
    let dir = TempDir::new().expect("temp store dir");
    let spill = TempDir::new().expect("temp spill dir");
    let context = Arc::new(ToolContext::new(
        PathBuf::from("."),
        spill.path().to_path_buf(),
    ));
    let provider: Arc<dyn Provider> = Arc::new(
        ScriptedProvider::new(
            "serve-fixture",
            vec![
                vec![ProviderChunk::Text {
                    text: "one".to_owned(),
                }],
                vec![ProviderChunk::Text {
                    text: "two".to_owned(),
                }],
            ],
        )
        .with_hold_after_first(Arc::clone(&hold)),
    );
    let harness = shadow_sdk::AgentHarness::new(
        provider,
        Arc::new(shadow_core::tooling::builtin_registry()),
        &context,
    );
    let store = Arc::new(SessionStore::new(dir.path().to_path_buf()));
    let serve_harness = ServeHarness::new(
        harness,
        store,
        None,
        false,
        &dir.path().join("proj"),
        shadow_protocol::StartupProfile::Full,
    )
    .expect("session creates");
    let runner = Arc::new(ServeRunner::new(Box::new(serve_harness)));

    let r1 = Arc::clone(&runner);
    let first = tokio::spawn(async move { r1.try_submit("first", Vec::new()).await });
    // Let the first submit claim the slot and reach the parked stream:
    // poll the guard's flag instead of a fixed sleep, so the ordering is
    // deterministic under any scheduler.
    let mut claimed = false;
    for _ in 0..200 {
        if runner.is_in_flight() {
            claimed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(claimed, "the first submit must claim the slot (hang guard)");

    let r2 = Arc::clone(&runner);
    let second = tokio::spawn(async move { r2.try_submit("second", Vec::new()).await });
    let second_outcome = tokio::time::timeout(std::time::Duration::from_secs(10), second)
        .await
        .expect("the busy submit answers at once (hang guard)")
        .expect("task joins");
    assert!(
        matches!(
            second_outcome,
            Err(shadow_server::driver::SubmitError::Busy(_))
        ),
        "in-flight turn makes the concurrent submit Busy: {second_outcome:?}"
    );

    hold.notify_one();
    let first_outcome = first.await.expect("task joins");
    assert!(
        first_outcome.is_ok(),
        "the winner drives to completion: {first_outcome:?}"
    );

    // Slot reopened: a fresh submit drives the next scripted turn. The
    // scripted provider parks after EVERY first chunk, so release the
    // second hold once the third submit reaches its stream. The lease
    // frees when the winner's task ends — a window that includes the
    // turn-tail persistence (and, with contract 174 identity wired, the
    // boundary read + turn-end sweep hops) — so the retry polls until the
    // slot reclaims instead of racing a single shot.
    let r3 = Arc::clone(&runner);
    let third = tokio::spawn(async move {
        for _ in 0..400 {
            match r3.try_submit("third", Vec::new()).await {
                Ok(stream) => return Ok(stream),
                Err(shadow_server::driver::SubmitError::Busy(_)) => {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                Err(other) => return Err(other),
            }
        }
        Err(shadow_server::driver::SubmitError::Busy(
            "the slot never reclaimed".to_owned(),
        ))
    });
    let mut reclaimed = false;
    for _ in 0..200 {
        if runner.is_in_flight() {
            reclaimed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(reclaimed, "the third submit must claim the slot");
    hold.notify_one();
    let third_outcome = tokio::time::timeout(std::time::Duration::from_secs(10), third)
        .await
        .expect("the reopened submit completes (hang guard)")
        .expect("task joins");
    assert!(
        third_outcome.is_ok(),
        "slot reopens after completion: {third_outcome:?}"
    );
}

// --- Contract 162 review fixes: streaming + boundary + classified failures ---

#[tokio::test]
async fn test_serve_frames_stream_during_turn() {
    // Streaming (F5): the client receives frames WHILE the turn is still
    // running — a provider parked after its first chunk must not delay the
    // already-produced prompt frame past the park.
    let hold = Arc::new(tokio::sync::Notify::new());
    let dir = TempDir::new().expect("temp store dir");
    let spill = TempDir::new().expect("temp spill dir");
    let context = Arc::new(ToolContext::new(
        PathBuf::from("."),
        spill.path().to_path_buf(),
    ));
    let provider: Arc<dyn Provider> = Arc::new(
        ScriptedProvider::new(
            "serve-fixture",
            vec![vec![ProviderChunk::Text {
                text: "slow answer".to_owned(),
            }]],
        )
        .with_hold_after_first(Arc::clone(&hold)),
    );
    let harness = shadow_sdk::AgentHarness::new(
        provider,
        Arc::new(shadow_core::tooling::builtin_registry()),
        &context,
    );
    let store = Arc::new(SessionStore::new(dir.path().to_path_buf()));
    let serve_harness = ServeHarness::new(
        harness,
        Arc::clone(&store),
        None,
        false,
        &dir.path().join("proj"),
        shadow_protocol::StartupProfile::Full,
    )
    .expect("creates");
    let runner = Arc::new(ServeRunner::new(Box::new(serve_harness)));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let state = state_with(configured("stream"), runner);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });

    let mut ws = connect(addr, "stream").await;
    send_input(&mut ws, "stream me").await;
    // The prompt frame must arrive while the provider is parked (the turn
    // cannot finish before the hold releases — anything after this read is
    // proof of mid-turn delivery).
    let first = next_json(&mut ws)
        .await
        .expect("the first frame arrives during the park window");
    assert_eq!(
        first["type"], "user_prompt",
        "the prompt frame streams before the turn ends: {first}"
    );
    // Release the hold and drain the rest to keep the connection tidy.
    hold.notify_one();
    drive_turn_streamed(&mut ws).await;
    let _ = ws.close(None).await;
}

#[tokio::test]
async fn test_serve_turn_completed_terminal_frame() {
    // Boundary (M4): a narrating turn (text BEFORE the tool call, the shape
    // that used to under-read as terminal on its first text_delta) closes
    // with exactly one turn_completed frame carrying no failure class.
    let fixture = Arc::new(Fixture::with_turns(vec![
        vec![
            ProviderChunk::Text {
                text: "checking the manifest".to_owned(),
            },
            ProviderChunk::ToolCall {
                call_id: "call-m4".to_owned(),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({ "path": "Cargo.toml" }),
            },
        ],
        vec![ProviderChunk::Text {
            text: "manifest summary".to_owned(),
        }],
    ]));
    let addr = fixture.spawn("m4").await;
    let mut ws = connect(addr, "m4").await;
    let frames = drive_turn(&mut ws, "read and summarize").await;
    let _ = ws.close(None).await;

    let completions: Vec<&serde_json::Value> = frames
        .iter()
        .filter(|f| f["type"].as_str() == Some("turn_completed"))
        .collect();
    assert_eq!(
        completions.len(),
        1,
        "exactly one boundary frame closes the turn: {}",
        frames.len()
    );
    assert!(
        completions[0]["kind"]["failure"].as_str().is_none(),
        "a successful turn carries no failure class: {}",
        completions[0]
    );
    // The narration delta that used to terminate the helper early arrived
    // well before the boundary, and the tool frames were not skipped.
    let narration_at = frames
        .iter()
        .position(|f| f["type"].as_str() == Some("text_delta"))
        .expect("narration delta streamed");
    let completed_at = frames
        .iter()
        .position(|f| f["type"].as_str() == Some("turn_completed"))
        .expect("boundary streamed");
    assert!(
        narration_at < completed_at,
        "the narration delta is not the terminal judgement"
    );
    assert!(
        frames
            .iter()
            .any(|f| f["type"].as_str() == Some("tool_result")),
        "the mid-turn tool frames were read, not skipped"
    );
}

#[tokio::test]
async fn test_serve_failed_turn_classified_error_stream() {
    // Classified failure (M1): a failed turn streams its classified `error`
    // event and the `turn_completed{failure}` boundary — no collapsed
    // `turn_failed` submission frame — and the store records the SAME batch
    // the wire carried.
    let dir = TempDir::new().expect("temp store dir");
    let spill = TempDir::new().expect("temp spill dir");
    let context = Arc::new(ToolContext::new(
        PathBuf::from("."),
        spill.path().to_path_buf(),
    ));
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::failing(
        "serve-fixture",
        "upstream exploded",
    ));
    let harness = shadow_sdk::AgentHarness::new(
        provider,
        Arc::new(shadow_core::tooling::builtin_registry()),
        &context,
    );
    let store = Arc::new(SessionStore::new(dir.path().to_path_buf()));
    let serve_harness = ServeHarness::new(
        harness,
        Arc::clone(&store),
        None,
        false,
        &dir.path().join("proj"),
        shadow_protocol::StartupProfile::Full,
    )
    .expect("creates");
    let session_id = serve_harness.session_id().to_owned();
    let runner = Arc::new(ServeRunner::new(Box::new(serve_harness)));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let state = state_with(configured("failcls"), runner);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });

    let mut ws = connect(addr, "failcls").await;
    let frames = drive_turn(&mut ws, "explode please").await;
    let _ = ws.close(None).await;

    let error_frame = frames
        .iter()
        .find(|f| f["type"].as_str() == Some("error"))
        .expect("the classified error event reaches the client");
    assert_eq!(
        error_frame["kind"]["kind"], "provider",
        "the classification comes from the core single source: {error_frame}"
    );
    let completed = frames
        .iter()
        .find(|f| f["type"].as_str() == Some("turn_completed"))
        .expect("the failed turn still closes with its boundary");
    assert_eq!(
        completed["kind"]["failure"].as_str(),
        Some("provider"),
        "the boundary names the same class the error event carried: {completed}"
    );
    assert!(
        !frames
            .iter()
            .any(|f| f["kind"]["kind"].as_str() == Some("turn_failed")),
        "no collapsed turn_failed submission frame exists: {frames:?}"
    );
    // The wire and the file share one vocabulary: the store's batch matches
    // the delivered frames (prompt + error + boundary at minimum).
    let loaded = store.load(&session_id).expect("session loads");
    let wire_kinds: Vec<&str> = frames.iter().filter_map(|f| f["type"].as_str()).collect();
    let disk_kinds: Vec<&str> = loaded
        .events
        .iter()
        .map(|e| match &e.kind {
            shadow_protocol::EventKind::UserPrompt { .. } => "user_prompt",
            shadow_protocol::EventKind::TurnStarted { .. } => "turn_started",
            shadow_protocol::EventKind::TextDelta { .. } => "text_delta",
            shadow_protocol::EventKind::TurnUsage { .. } => "turn_usage",
            shadow_protocol::EventKind::Error { .. } => "error",
            shadow_protocol::EventKind::TurnCompleted { .. } => "turn_completed",
            _ => "other",
        })
        .collect();
    assert_eq!(
        wire_kinds, disk_kinds,
        "the persisted batch is exactly what the client received"
    );
}

#[tokio::test]
async fn test_serve_empty_prompt_invalid_frame() {
    // Protocol-class rejection (M5): an empty prompt is rejected before any
    // turn runs — the frame names `invalid_prompt`, no `turn_failed` class
    // exists, and the slot reopens at once (a following turn drives).
    let fixture = Arc::new(Fixture::with_turns(vec![vec![ProviderChunk::Text {
        text: "first real answer".to_owned(),
    }]]));
    let session_id = fixture.session_id.clone();
    let addr = fixture.spawn("empty").await;
    let mut ws = connect(addr, "empty").await;

    send_input(&mut ws, "").await;
    let rejected = next_json(&mut ws).await.expect("rejection frame arrives");
    assert_eq!(
        rejected["type"], "error",
        "an error frame answers: {rejected}"
    );
    assert_eq!(
        rejected["kind"]["kind"], "invalid_prompt",
        "the class names the protocol rejection: {rejected}"
    );
    assert!(
        !rejected["kind"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("turn"),
        "no phantom failed-turn wording: {rejected}"
    );

    // The slot reopened: the next real submission drives.
    let frames = drive_turn(&mut ws, "real question").await;
    let _ = ws.close(None).await;
    assert!(
        frames
            .iter()
            .any(|f| f["kind"]["text"].as_str() == Some("first real answer")),
        "the submission after the rejection drives normally"
    );
    // Nothing was persisted for the empty submission (no phantom turn).
    let loaded = fixture.store.load(&session_id).expect("session loads");
    let prompts: Vec<&str> = loaded
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            shadow_protocol::EventKind::UserPrompt { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        prompts,
        vec!["real question"],
        "only the real submission reached the session file: {prompts:?}"
    );
}

// --- Contract 162 Rule: closure-guards ---

#[test]
fn test_transport_echo_removed_structural() {
    // Structural guard (contract 162): the fake-driver shapes are banned
    // from the production source — the echo label pair and the turn_events
    // function must never come back.
    let source = std::fs::read_to_string("src/lib.rs").expect("server source readable");
    let driver_source = std::fs::read_to_string("src/driver.rs").expect("driver source readable");
    for banned in ["transport-echo", "\"builtin\"", "fn turn_events"] {
        assert!(
            !source.contains(banned),
            "banned echo shape {banned} must not re-enter src/lib.rs"
        );
        assert!(
            !driver_source.contains(banned),
            "banned echo shape {banned} must not re-enter src/driver.rs"
        );
    }
}

#[test]
fn test_harness_has_server_consumer_structural() {
    // P-02 exclusion criterion mechanized (contract 162): the SDK harness
    // has a REAL production consumer in shadow-server — the driver wraps
    // it, the runner drives it. Scanning this crate's production sources
    // proves the wiring exists (an orphaned SDK surface would regress to
    // the empty-shell shape).
    let driver_source = std::fs::read_to_string("src/driver.rs").expect("driver source readable");
    assert!(
        driver_source.contains("shadow_sdk::AgentHarness"),
        "the driver must wrap the SDK harness (P-02 consumer)"
    );
    let manifest = std::fs::read_to_string("Cargo.toml").expect("manifest readable");
    assert!(
        manifest.contains("shadow-sdk"),
        "shadow-server declares the sdk dependency"
    );
}

#[test]
fn test_serve_assembly_applies_prompt_layers_structural() {
    // F1 layer-gap exclusion mechanized (contract 162 review fix): the CLI
    // serve assembly MUST run the same memory-aware prompt assembly the
    // other entries run, and MUST build the turn-end recaller, BEFORE the
    // ServeHarness adopts the loop — an empty-layer baseline for serve is
    // the same wiring-fragmentation shape P-01/P-02 took.
    let serve_source = std::fs::read_to_string("../../crates/shadow-cli/src/serve.rs")
        .expect("cli serve assembly readable");
    let layers_at = serve_source
        .find("apply_memory_instructions_for_profile(")
        .expect("the memory-aware assembly runs on the loop");
    let recaller_at = serve_source
        .find("MemoryRecaller::new(")
        .expect("the recaller is built from the same resolution");
    let harness_at = serve_source
        .find("ServeHarness::new(")
        .expect("the harness adoption is the assembly tail");
    assert!(
        layers_at < harness_at && recaller_at < harness_at,
        "prompt layers and the recaller precede the harness adoption"
    );
    assert!(
        serve_source.contains("from_assembled("),
        "the loop is adopted whole (no second empty-layer compose)"
    );
    // The collapsed submission class stays banned from the assembly side.
    assert!(
        !serve_source.contains("turn_failed"),
        "the collapsed turn_failed class is gone (M1)"
    );
}

// --- Contract 029/031: auth + protocol behavior ---

#[tokio::test]
async fn test_unauthenticated_handshake_rejected() {
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("right").await;

    // Wrong token: the WS upgrade is refused (401 before upgrade).
    let wrong = format!("ws://{addr}/ws?token=wrong");
    let req = wrong.into_client_request().expect("request builds");
    let refused = connect_async(req).await;
    assert!(refused.is_err(), "wrong-token handshake must be refused");

    // And plain HTTP sees the 401.
    let status = http()
        .get(format!("http://{addr}/ws?token=wrong"))
        .send()
        .await
        .expect("answered");
    assert_eq!(status.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_invalid_ws_frame() {
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let mut ws = connect(addr, "t").await;

    // Malformed JSON frame: server emits an error event then closes.
    ws.send(Message::text("not-json")).await.expect("send");
    let mut got_error_event = false;
    let mut closed = false;
    for _ in 0..3 {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => {
                if text.contains("\"error\"") && text.contains("ws_protocol") {
                    got_error_event = true;
                }
            }
            Some(Ok(Message::Close(_))) | None => {
                closed = true;
                break;
            }
            _ => {}
        }
    }
    assert!(got_error_event, "error event must enter the stream");
    assert!(closed, "connection must close after an invalid frame");
}

// --- Contract 123: session-level WS seq ---

/// Reads the next text frame's `seq` (skips non-text frames).
async fn next_seq(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Option<u64> {
    while let Some(Ok(frame)) = ws.next().await {
        if let Message::Text(text) = frame {
            let value: serde_json::Value = serde_json::from_str(&text).expect("frame is json");
            return value["seq"].as_u64();
        }
    }
    None
}

#[tokio::test]
async fn test_ws_reconnect_seq_continues() {
    // The reconnect shape: connection 1 consumes its turn's frames, then
    // the socket drops and the client reconnects — connection 2 continues
    // the session order, never restarting at zero.
    let fixture = Arc::new(Fixture::with_turns(vec![
        vec![ProviderChunk::Text {
            text: "first".to_owned(),
        }],
        vec![ProviderChunk::Text {
            text: "second".to_owned(),
        }],
    ]));
    let addr = fixture.spawn("recon").await;

    let mut ws1 = connect(addr, "recon").await;
    send_input(&mut ws1, "one").await;
    // The scripted turn emits exactly four frames (prompt / started /
    // delta / turn_completed); consume them all.
    let mut conn1_seqs = Vec::new();
    for _ in 0..4 {
        let seq = next_seq(&mut ws1).await.expect("frame on connection 1");
        conn1_seqs.push(seq);
    }
    let _ = ws1.close(None).await;

    let mut ws2 = connect(addr, "recon").await;
    send_input(&mut ws2, "two").await;
    let first_on_reconnect = next_seq(&mut ws2).await.expect("frame on connection 2");
    let mut all_seqs = conn1_seqs.clone();
    all_seqs.push(first_on_reconnect);

    assert!(
        first_on_reconnect > *conn1_seqs.last().expect("connection 1 got frames"),
        "reconnect must not restart seq: connection 1 saw {conn1_seqs:?}, reconnect started at {first_on_reconnect}"
    );
    let mut deduped = all_seqs.clone();
    deduped.sort_unstable();
    deduped.dedup();
    assert_eq!(
        deduped.len(),
        all_seqs.len(),
        "duplicate seq across connections: {all_seqs:?}"
    );
    let _ = ws2.close(None).await;
}

#[tokio::test]
async fn test_ws_error_frame_session_seq() {
    // Error frames draw from the same session counter as normal frames.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("errseq").await;
    let mut ws = connect(addr, "errseq").await;
    send_input(&mut ws, "before error").await;
    // The scripted turn emits exactly four frames (prompt / started /
    // delta / turn_completed); consume them before the error path.
    let mut last_normal = 0;
    for _ in 0..4 {
        let seq = next_seq(&mut ws).await.expect("normal frame");
        assert!(seq > last_normal, "frames arrive in session order");
        last_normal = seq;
    }
    // Trigger the error path: a malformed frame makes the server emit an
    // error event (from the same session counter) then close.
    ws.send(Message::text("not-json")).await.expect("send bad");
    let mut error_seq = None;
    while let Some(Ok(frame)) = ws.next().await {
        if let Message::Text(text) = frame {
            let value: serde_json::Value = serde_json::from_str(&text).expect("frame is json");
            if value["type"].as_str() == Some("error") {
                error_seq = Some(value["seq"].as_u64().expect("error frame seq"));
                break;
            }
        }
    }
    let error_seq = error_seq.expect("error frame must arrive before close");
    assert!(
        error_seq > last_normal,
        "error frame seq {error_seq} must continue session order after normal seq {last_normal}"
    );
    let _ = ws.close(None).await;
}

#[test]
fn test_ws_seq_session_level_guard() {
    // Structural guard: `ws_session` must not own a local seq counter —
    // seq comes from the shared ServeState. A `let mut seq` (or any seq
    // binding) inside the function body is the per-connection regression
    // this contract forbids.
    let source = std::fs::read_to_string("src/lib.rs").expect("server source readable");
    let body = source
        .split("async fn ws_session")
        .nth(1)
        .expect("ws_session exists");
    let body = body.split("\n}").next().expect("function body bounds");
    assert!(
        !body.contains("seq"),
        "ws_session must not touch a local seq; draw from ServeState (contract 123)"
    );
}

#[tokio::test]
async fn test_ws_single_connection_seq_monotonic() {
    // Zero-regression: within one connection the session counter still
    // yields strictly increasing seq across two turns.
    let fixture = Arc::new(Fixture::with_turns(vec![
        vec![ProviderChunk::Text {
            text: "one".to_owned(),
        }],
        vec![ProviderChunk::Text {
            text: "two".to_owned(),
        }],
    ]));
    let addr = fixture.spawn("mono").await;
    let mut ws = connect(addr, "mono").await;
    let mut last = 0_u64;
    for turn in 1..=2 {
        send_input(&mut ws, &format!("turn {turn}")).await;
        // Four frames per scripted turn (prompt / started / delta /
        // turn_completed).
        for _ in 0..4 {
            let seq = next_seq(&mut ws).await.expect("frame");
            assert!(seq > last, "seq must strictly increase: {seq} <= {last}");
            last = seq;
        }
    }
    let _ = ws.close(None).await;
}

// --- Contract 031 auth unit scenarios ---
#[test]
fn test_valid_token_handshake() {
    let auth = configured("abc");
    assert!(
        auth.verify(&HandshakeToken(Some("abc".to_owned())))
            .is_authenticated()
    );
    assert_eq!(auth.source(), TokenSource::Configured);
}

#[test]
fn test_invalid_token_rejected() {
    let auth = configured("abc");
    let result = auth.verify(&HandshakeToken(Some("nope".to_owned())));
    assert!(!result.is_authenticated());
    assert_eq!(result.rejection_status(), 401);
}

#[test]
fn test_missing_token_rejected() {
    let auth = TokenAuth::generate();
    let result = auth.verify(&HandshakeToken(None));
    assert!(!result.is_authenticated());
    // An empty configured token never builds an auth state: present-but-empty
    // handshakes cannot authenticate against a vacuous token.
    assert!(matches!(
        TokenAuth::from_config(""),
        Err(AuthError::EmptyToken)
    ));
    assert!(matches!(
        TokenAuth::from_config("   "),
        Err(AuthError::EmptyToken)
    ));
    assert_eq!(result.rejection_status(), 401);
    // Query without a token parameter extracts to None.
    assert_eq!(token_from_query("foo=1&bar=2"), HandshakeToken(None));
    // Generated tokens round-trip through the query extraction.
    let extracted = token_from_query("x=1&token=gen");
    assert_eq!(extracted, HandshakeToken(Some("gen".to_owned())));
    // Percent-encoded tokens decode before comparison: a configured token
    // containing escapable characters still authenticates when the client
    // sends it through encodeURIComponent.
    let encoded = token_from_query("token=a%2Bb%3Dc");
    assert_eq!(encoded, HandshakeToken(Some("a+b=c".to_owned())));
    // Incomplete escapes: valid `%XX` pairs decode (even when the result is
    // not valid UTF-8 — replacement characters surface, never an accidental
    // match against a configured token).
    let literal = token_from_query("token=100%25");
    assert_eq!(literal, HandshakeToken(Some("100%".to_owned())));
    let truncated = token_from_query("token=%E4%B8");
    assert_eq!(truncated, HandshakeToken(Some("\u{FFFD}".to_owned())));
}

// --- Contract 165: the serve audit entry point ---

/// Builds the audit-enabled fixture (contract 165): one assembly with the
/// audit face armed — the same [`Fixture`] the transport scenarios use, no
/// second fixture type to keep in lockstep (review fix).
fn audit_fixture(turns: Vec<Vec<ProviderChunk>>) -> Arc<Fixture> {
    Arc::new(Fixture::with_turns_and_audit(turns, true))
}

/// The audit file a fixture's session appends to (contract 165 path shape:
/// `<project_root>/.shadow/audit/<session_id>.jsonl`).
fn audit_file_path(project_root: &Path, session_id: &str) -> PathBuf {
    shadow_server::driver::audit_log_path(project_root, session_id)
}

#[tokio::test]
async fn test_serve_turn_appends_audit_records() {
    // One turn with a tool call whose arguments carry a credential-shaped
    // key: the audit file gains the header + the audited events, and the
    // credential value is the redaction marker, never the original text
    // (the same projection the export face rides).
    let fixture = audit_fixture(vec![
        vec![ProviderChunk::ToolCall {
            call_id: "audit-call".to_owned(),
            tool_name: "read".to_owned(),
            arguments: serde_json::json!({ "path": "Cargo.toml", "api_key": "sk-secret-audit" }),
        }],
        vec![ProviderChunk::Text {
            text: "turn done".to_owned(),
        }],
    ]);
    let addr = fixture.spawn("audit").await;
    let mut ws = connect(addr, "audit").await;
    drive_turn(&mut ws, "run an audited turn").await;
    let _ = ws.close(None).await;

    let audit_path = audit_file_path(&fixture.project_root, &fixture.session_id);
    let content = std::fs::read_to_string(&audit_path)
        .unwrap_or_else(|e| panic!("audit file readable at {}: {e}", audit_path.display()));
    let mut lines = content.lines();
    let header = lines.next().expect("header line");
    assert!(
        header.contains("\"format\":\"shadow-audit\"")
            && header.contains("\"version\":1")
            && header.contains(&format!("\"session_id\":\"{}\"", fixture.session_id)),
        "header line carries format/version/session: {header}"
    );
    assert!(
        header.contains("\"generated_at\":\""),
        "header carries the generation stamp: {header}"
    );
    let records: Vec<serde_json::Value> = lines
        .map(|line| serde_json::from_str(line).expect("record line parses"))
        .collect();
    assert!(
        records.iter().any(|r| r["kind"] == "tool_call"),
        "the tool call is audited: {records:?}"
    );
    assert!(
        records
            .iter()
            .filter(|r| r["kind"] == "tool_call")
            .all(|r| r["summary"]
                .as_str()
                .is_some_and(|s| s.contains("<redacted>"))),
        "the tool_call summary carries the redacted argument shape"
    );
    assert!(
        !content.contains("sk-secret-audit"),
        "the credential value never reaches the audit file: {content}"
    );
    assert!(
        content.contains("<redacted>"),
        "the credential shape is the redaction marker"
    );
    // The audit file holds the same audited kinds in the same order as the
    // session file's projection (the seq vocabulary differs by design: the
    // store stamps its own authoritative session order at persist time,
    // while the audit record carries the in-turn event seq — the projection
    // promise is kind + order, not a shared counter).
    let session = fixture
        .store
        .load(&fixture.session_id)
        .expect("session loads");
    let session_kinds: Vec<String> = session
        .events
        .iter()
        .filter(|e| shadow_audit::is_audit_event(&e.kind))
        .map(|e| e.kind.type_name().to_owned())
        .collect();
    let audit_kinds: Vec<String> = records
        .iter()
        .filter_map(|r| r["kind"].as_str())
        .map(ToOwned::to_owned)
        .collect();
    assert_eq!(
        session_kinds, audit_kinds,
        "audit order == session projection order"
    );
}

#[tokio::test]
async fn test_audit_write_failure_warns_only() {
    // The audit file's parent is replaced by a regular file, so every
    // append fails at the OS level: the turn still completes, the session
    // still persists, and the WS client still sees the full stream — an
    // audit outage never costs the session anything (contract 031/165).
    let fixture = audit_fixture(vec![vec![ProviderChunk::Text {
        text: "still answered".to_owned(),
    }]]);
    // Pre-create a FILE where the audit directory would be created (same
    // resolution the harness makes: the fixture's project root).
    let audit_file = audit_file_path(&fixture.project_root, &fixture.session_id);
    let blocker_parent = audit_file.parent().expect("audit parent");
    std::fs::create_dir_all(blocker_parent.parent().expect("projects root"))
        .expect("projects root creates");
    std::fs::write(blocker_parent, "not a directory").expect("blocker file writes");

    let addr = fixture.spawn("audit-fail").await;
    let mut ws = connect(addr, "audit-fail").await;
    let frames = drive_turn(&mut ws, "audit fails, session must not").await;
    let _ = ws.close(None).await;

    let loaded = fixture
        .store
        .load(&fixture.session_id)
        .expect("session loads");
    assert_eq!(
        loaded.events.len(),
        frames.len(),
        "the full turn persisted despite the audit failure"
    );
    assert!(
        frames.iter().any(|v| v["type"] == "text_delta"),
        "the client stream is complete despite the audit failure"
    );
}

#[tokio::test]
async fn test_audit_disabled_zero_files() {
    // audit_enabled = false: the turn runs and persists, but no audit
    // directory or file is created anywhere under the project.
    let fixture = Arc::new(Fixture::with_turns_and_audit(
        vec![vec![ProviderChunk::Text {
            text: "unaudited answer".to_owned(),
        }]],
        false,
    ));
    let addr = fixture.spawn("audit-off").await;
    let mut ws = connect(addr, "audit-off").await;
    drive_turn(&mut ws, "no audit please").await;
    let _ = ws.close(None).await;

    // The turn ran and persisted normally.
    let loaded = fixture
        .store
        .load(&fixture.session_id)
        .expect("session loads");
    assert!(!loaded.events.is_empty(), "the turn persisted");
    // Zero audit files anywhere under the fixture's temp root (the project
    // root included — the face is disabled, nothing was written).
    let audit_root = fixture.project_root.join(".shadow").join("audit");
    assert!(
        !audit_root.exists(),
        "no audit directory appears when the face is disabled"
    );
}

/// Rule: closure-guards — the audit projection has a REAL production caller
/// in this crate (the driver appends through `shadow_audit::project` and
/// writes through `AuditLog::append`), the P-07 exclusion mechanized. The
/// header line comes from `AuditLog::with_header` — the log owns it, the
/// driver carries no per-turn header probe (review fix).
#[test]
fn test_audit_log_has_production_consumer_structural() {
    let driver = format!("{}/src/driver.rs", env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(&driver).expect("driver source readable");
    let production = source
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or(&source)
        .to_owned();
    assert!(
        production.contains("filter_map(shadow_audit::project)"),
        "the driver projects turn events through the audit crate's projection"
    );
    assert!(
        production.contains(".append(&record)"),
        "the driver appends through AuditLog, no second writer shape"
    );
    assert!(
        production.contains("AuditLog::with_header("),
        "the header line is owned by the audit crate's log constructor"
    );
    assert!(
        !production.contains("needs_header"),
        "no driver-side header probe: the log itself re-arms the header"
    );
}

/// Rule: closure-guards — both entry points consume the audit crate's
/// public surface and neither carries a second projection: the driver
/// projects through `shadow_audit::project`, the export command rides
/// `AuditLog::export_bytes` (the projection lives INSIDE the audit crate —
/// an even tighter single source), and both take the header line from the
/// audit crate's constructor.
#[test]
fn test_two_entries_share_single_projection_structural() {
    let driver = format!("{}/src/driver.rs", env!("CARGO_MANIFEST_DIR"));
    let driver_source = std::fs::read_to_string(&driver).expect("driver readable");
    let run = format!("{}/../shadow-cli/src/run.rs", env!("CARGO_MANIFEST_DIR"));
    let run_source = std::fs::read_to_string(&run).expect("run.rs readable");
    let production = |source: &str| {
        source
            .split("\n#[cfg(test)]\n")
            .next()
            .unwrap_or(source)
            .to_owned()
    };
    let driver_prod = production(&driver_source);
    assert!(
        driver_prod.contains("shadow_audit::project"),
        "driver.rs projects through shadow_audit::project (single source)"
    );
    let run_prod = production(&run_source);
    assert!(
        run_prod.contains("AuditLog::export_bytes("),
        "run.rs assembles export lines through AuditLog::export_bytes (single source inside the audit crate)"
    );
    for (name, prod) in [("driver.rs", &driver_prod), ("run.rs", &run_prod)] {
        assert!(
            prod.contains("AuditLog::with_header(") || prod.contains("AuditLog::header_line("),
            "{name} takes the header line from the audit crate's constructor"
        );
        assert!(
            !prod.contains("SENSITIVE_KEYS"),
            "{name} carries no local sensitive-key list (redaction stays in shadow-protocol)"
        );
    }
}

/// Sends a user_input_image frame (contract 181).
async fn send_input_image(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    text: &str,
    images: &[serde_json::Value],
) {
    ws.send(Message::text(
        serde_json::json!({ "type": "user_input_image", "text": text, "images": images })
            .to_string(),
    ))
    .await
    .expect("send");
}

#[tokio::test]
async fn test_ws_user_input_image_caps_reject() {
    // Contract 181: an over-cap submission is an error frame on the existing
    // Error vocabulary BEFORE any turn claims the slot; the images never
    // enter history.
    let fixture = Arc::new(Fixture::single_reply());
    let token = "cap-token";
    let addr = fixture.spawn(token).await;
    let mut ws = connect(addr, token).await;
    // Five images exceeds the four-per-message cap.
    let five = (0..5)
        .map(|_| {
            serde_json::json!({
                "media_type": "image/png",
                "data_base64": "aW1hZ2UtaTI="
            })
        })
        .collect::<Vec<_>>();
    send_input_image(&mut ws, "look", &five).await;
    let frame = next_json(&mut ws).await.expect("frame");
    assert_eq!(frame["type"], "error", "error frame: {frame}");
    let message = frame["kind"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("too many images"),
        "cap reason surfaces: {frame}"
    );

    // An invalid-base64 payload is likewise rejected before any turn.
    send_input_image(
        &mut ws,
        "look",
        &[serde_json::json!({
            "media_type": "image/png",
            "data_base64": "!!!not-base64!!!"
        })],
    )
    .await;
    let frame = next_json(&mut ws).await.expect("frame");
    assert_eq!(frame["type"], "error", "error frame: {frame}");
    assert!(
        frame["kind"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("invalid base64"),
        "decode reason surfaces: {frame}"
    );
}

#[tokio::test]
async fn test_ws_user_input_image_empty_degrades() {
    // Contract 181: an empty images array degenerates to the plain-text
    // path — the turn runs with a text-only user message.
    let fixture = Arc::new(Fixture::single_reply());
    let token = "degrade-token";
    let addr = fixture.spawn(token).await;
    let mut ws = connect(addr, token).await;
    send_input_image(&mut ws, "plain text only", &[]).await;
    let frames = read_to_turn_completed(&mut ws).await;
    assert!(
        frames.iter().any(|f| f["type"] == "user_prompt"),
        "the prompt event emitted: {:?}",
        frames.iter().map(|f| f["type"].clone()).collect::<Vec<_>>()
    );
    assert!(
        frames.iter().any(|f| f["type"] == "turn_completed"),
        "the turn completed"
    );
}

#[tokio::test]
async fn test_ws_user_input_image_full_chain() {
    // Contract 181 full chain, ACCEPTED path (contract 181 revision): a
    // vision session receives the upload, the turn runs, the persisted
    // user_prompt event carries the image, and every streamed frame stays
    // base64-free.
    let fixture = Arc::new(Fixture::vision_single_reply());
    let token = "full-chain-token";
    let addr = fixture.spawn(token).await;
    let mut ws = connect(addr, token).await;
    // A minimal valid png (1x1 red pixel).
    let png_base64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    send_input_image(
        &mut ws,
        "look at this",
        &[serde_json::json!({
            "media_type": "image/png",
            "data_base64": png_base64
        })],
    )
    .await;
    let frames = read_to_turn_completed(&mut ws).await;
    assert!(
        frames.iter().any(|f| f["type"] == "user_prompt"),
        "the upload ran a real turn: {:?}",
        frames.iter().map(|f| f["type"].clone()).collect::<Vec<_>>()
    );
    // The event frames never carry the base64 payload.
    let all_frames = frames
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<String>();
    assert!(
        !all_frames.contains("iVBOR"),
        "base64 absent from the frame stream"
    );
}

#[tokio::test]
async fn test_ws_user_input_image_media_type_whitelist() {
    // Contract 181 revision: a media_type outside the four-value IANA
    // whitelist is rejected before any decode, turn or history write — an
    // arbitrary string must never ride into the providers' image blocks.
    let fixture = Arc::new(Fixture::vision_single_reply());
    let token = "whitelist-token";
    let addr = fixture.spawn(token).await;
    let mut ws = connect(addr, token).await;
    send_input_image(
        &mut ws,
        "sneaky",
        &[serde_json::json!({
            "media_type": "text/html",
            "data_base64": "PGh0bWw+aGk8L2h0bWw+"
        })],
    )
    .await;
    let frame = next_json(&mut ws).await.expect("frame");
    assert_eq!(frame["type"], "error", "error frame: {frame}");
    assert!(
        frame["kind"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("unsupported media type"),
        "whitelist reason surfaces: {frame}"
    );
}

#[tokio::test]
async fn test_ws_user_input_image_preflight_length_reject() {
    // Contract 181 revision: a payload whose base64 length already exceeds
    // the decode cap is rejected BEFORE the decode allocation.
    let fixture = Arc::new(Fixture::vision_single_reply());
    let token = "preflight-token";
    let addr = fixture.spawn(token).await;
    let mut ws = connect(addr, token).await;
    // 5.4 MB of base64 — over the ~5 MB line cap the decode cap implies, so
    // the length gate rejects BEFORE any decode allocation. The payload is
    // padded 'A' (valid base64 for 4 MB) so the length gate, not the
    // decoder, is provably the rejection surface.
    let long_payload = "A".repeat(5_400_000);
    send_input_image(
        &mut ws,
        "huge",
        &[serde_json::json!({
            "media_type": "image/png",
            "data_base64": long_payload
        })],
    )
    .await;
    let frame = next_json(&mut ws).await.expect("frame");
    assert_eq!(frame["type"], "error", "error frame: {frame}");
    assert!(
        frame["kind"]["message"]
            .as_str()
            .unwrap_or_default()
            .contains("exceeds the size limit"),
        "length-cap reason surfaces: {frame}"
    );
}

// --- Contract 205: the startup profile on the serve faces ---

#[tokio::test]
async fn test_serve_assembles_with_minimal_profile() {
    // The serve instance's folded profile rides ServeHarness::new into
    // `store.create`: every session the process creates records it on its
    // header (the `debug` refusal precedent is unchanged — serve still
    // rejects `--debug`, profile acceptance is orthogonal).
    let dir = TempDir::new().expect("temp store dir");
    let spill = TempDir::new().expect("temp spill dir");
    let context = Arc::new(ToolContext::new(
        PathBuf::from("."),
        spill.path().to_path_buf(),
    ));
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(
        "serve-profile",
        vec![vec![ProviderChunk::Text {
            text: "ok".to_owned(),
        }]],
    ));
    let harness = shadow_sdk::AgentHarness::new(
        provider,
        Arc::new(shadow_core::tooling::builtin_registry()),
        &context,
    );
    let store = Arc::new(SessionStore::new(dir.path().to_path_buf()));
    let serve_harness = ServeHarness::new(
        harness,
        Arc::clone(&store),
        None,
        false,
        &dir.path().join("proj"),
        shadow_protocol::StartupProfile::Minimal,
    )
    .expect("session creates");
    let loaded = store.resume(serve_harness.session_id()).expect("resumes");
    assert_eq!(
        loaded.header.startup_profile,
        shadow_protocol::StartupProfile::Minimal,
        "the serve-created session records the minimal profile"
    );
}

#[tokio::test]
async fn test_minimal_webui_shows_marker() {
    // The /meta face is the WebUI's profile source: Minimal serves
    // "minimal", Full serves "full" (the zero-mark face). The HTML header
    // ships the marker chip either way — its VISIBILITY is the client's
    // decision from the meta value.
    let dir = TempDir::new().expect("temp store dir");
    let spill = TempDir::new().expect("temp spill dir");
    let context = Arc::new(ToolContext::new(
        PathBuf::from("."),
        spill.path().to_path_buf(),
    ));
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("webui-profile", Vec::new()));
    let harness = shadow_sdk::AgentHarness::new(
        provider,
        Arc::new(shadow_core::tooling::builtin_registry()),
        &context,
    );
    let store = Arc::new(SessionStore::new(dir.path().to_path_buf()));
    let serve_harness = ServeHarness::new(
        harness,
        store,
        None,
        false,
        &dir.path().join("proj"),
        shadow_protocol::StartupProfile::Minimal,
    )
    .expect("session creates");
    let state = ServeState {
        auth: configured("t"),
        assets: WebAssets::embedded(),
        questions: Arc::new(shadow_core::tools::ParkQuestionGate::new(Box::new(
            |_payload, _call_id| {},
        ))),
        startup_profile: shadow_protocol::StartupProfile::Minimal,
        event_seq: Arc::new(AtomicU64::new(0)),
        driver: Arc::new(ServeRunner::new(Box::new(serve_harness))),
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });
    let meta: serde_json::Value = http()
        .get(format!("http://{addr}/meta"))
        .send()
        .await
        .expect("meta fetch")
        .json()
        .await
        .expect("meta json");
    assert_eq!(
        meta["startup_profile"], "minimal",
        "the meta face names the minimal profile"
    );
    let index = http()
        .get(format!("http://{addr}/"))
        .send()
        .await
        .expect("index fetch")
        .text()
        .await
        .expect("index text");
    assert!(
        index.contains("profile-marker"),
        "the header ships the marker chip"
    );

    // The Full face: the same route answers "full" (zero-mark on the
    // client side is the meta value, not a missing route).
    let full_state = state_with(configured("t"), {
        let harness = shadow_sdk::AgentHarness::new(
            Arc::new(ScriptedProvider::new("webui-full", Vec::new())) as Arc<dyn Provider>,
            Arc::new(shadow_core::tooling::builtin_registry()),
            &context,
        );
        let serve_harness = ServeHarness::new(
            harness,
            Arc::new(SessionStore::new(dir.path().join("full"))),
            None,
            false,
            &dir.path().join("proj-full"),
            shadow_protocol::StartupProfile::Full,
        )
        .expect("full session creates");
        Arc::new(ServeRunner::new(Box::new(serve_harness)))
    });
    let listener2 = TcpListener::bind("127.0.0.1:0").await.expect("bind2");
    let addr2 = listener2.local_addr().expect("addr2");
    tokio::spawn(async move {
        let _ = axum::serve(listener2, router(full_state)).await;
    });
    let meta2: serde_json::Value = http()
        .get(format!("http://{addr2}/meta"))
        .send()
        .await
        .expect("full meta fetch")
        .json()
        .await
        .expect("full meta json");
    assert_eq!(
        meta2["startup_profile"], "full",
        "the full profile serves the zero-mark value"
    );
}
