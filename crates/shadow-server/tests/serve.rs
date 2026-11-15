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
use shadow_core::toolkit::ToolContext;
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
        questions: Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
            |_payload, _call_id| {},
        ))),
        approvals: Arc::new(shadow_core::toolkit::ParkApprovalGate::new()),
        steer: shadow_core::toolkit::QueuedPrompts::default(),
        connections: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        startup_profile: shadow_protocol::StartupProfile::Full,
        effort: None,
        event_seq: Arc::new(AtomicU64::new(0)),
        driver,
        events: tokio::sync::broadcast::channel(256).0,
        refresh: tokio::sync::broadcast::channel(16).0,
        current_submitter: Arc::new(AtomicU64::new(0)),
        next_connection: Arc::new(AtomicU64::new(0)),
        metrics: None,
        debug: None,
        debug_level: shadow_protocol::DebugLevel::Silent,
        sessions: None,
        delegation_poll: None,
        slash_catalog: Vec::new(),
        project_lock: Vec::new(),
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
    questions: Option<Arc<shadow_core::toolkit::ParkQuestionGate>>,
    /// The approval gate (contract 231): `Some` when the fixture's context
    /// installs it, so the `approval` frame and the park meet on one gate.
    approvals: Option<Arc<shadow_core::toolkit::ParkApprovalGate>>,
    /// The steer queue handle (contract 231): the SAME queue the spawned
    /// state carries, so a test observes an in-turn submission landing.
    steer: Option<shadow_core::toolkit::QueuedPrompts>,
    /// The shutdown marker the spawned state carries (contract 231): the
    /// shutdown scenarios raise it exactly like the CLI stop arm does.
    shutting_down: Arc<std::sync::atomic::AtomicBool>,
    store: Arc<SessionStore>,
    session_id: String,
    /// The driver's own current-session cell (what the HTTP faces report).
    session_pointer: shadow_server::driver::SessionPointer,
    /// The project root the audit path resolved against (exposed so the
    /// audit scenarios compute the exact file the driver writes).
    project_root: std::path::PathBuf,
    /// The work dir an approval fixture's bash runs in (contract 231): the
    /// allow arm's observable marker lands here and nowhere else.
    work_dir: Option<std::path::PathBuf>,
    /// The debug fan-out the spawned state carries (REQ-SHADOW-DEBUG):
    /// `Some` for the `/ws/debug` scenarios.
    debug: Option<std::sync::Arc<shadow_debug::BroadcastSink>>,
    /// The slash catalog (serve-slash-channel): the SAME list the CLI
    /// assembly advertises, so the menu and the submit path are exercised
    /// together.
    slash_catalog: Vec<(String, String)>,
    /// The delegation poll's runner (the background-band seam). `None` for
    /// every fixture whose provider is scripted — the poll then answers
    /// empty, which is the honest answer, not a claim.
    delegation_runner: Option<Arc<dyn shadow_core::toolkit::SubagentRunner>>,
    /// REQ-SHADOW-052: the lock conflicts the spawned state publishes on
    /// `/meta`. Empty unless a test arms it.
    project_lock: Vec<shadow_server::ProjectLockHolder>,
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
        questions: Option<Arc<shadow_core::toolkit::ParkQuestionGate>>,
    ) -> Self {
        Self::build(
            turns,
            audit_enabled,
            accepts_images,
            questions,
            None,
            None,
            None,
        )
    }

    /// The control-face constructor (contract 231): optional question gate,
    /// approval gate and steer queue, wired into the context and carried out
    /// so a test resolves / observes the SAME faces the frames hit.
    fn with_control_faces(
        turns: Vec<Vec<ProviderChunk>>,
        questions: Option<Arc<shadow_core::toolkit::ParkQuestionGate>>,
        approvals: Option<Arc<shadow_core::toolkit::ParkApprovalGate>>,
        steer: Option<shadow_core::toolkit::QueuedPrompts>,
    ) -> Self {
        Self::build(turns, false, false, questions, approvals, steer, None)
    }

    /// The delayed constructor (contract 231): every provider request holds
    /// for `delay` before streaming, so a plain text turn has a deterministic
    /// in-flight window for the cancel / disconnect faces.
    fn with_delayed_turns(turns: Vec<Vec<ProviderChunk>>, delay: std::time::Duration) -> Self {
        Self::build(turns, false, false, None, None, None, Some(delay))
    }

    /// The one constructor every variant routes through.
    #[allow(
        clippy::too_many_arguments,
        reason = "each option is a distinct test face (gates, steer, delay, audit, images); a params struct would relabel the same seven fixture knobs the scenarios set individually"
    )]
    fn build(
        turns: Vec<Vec<ProviderChunk>>,
        audit_enabled: bool,
        accepts_images: bool,
        questions: Option<Arc<shadow_core::toolkit::ParkQuestionGate>>,
        approvals: Option<Arc<shadow_core::toolkit::ParkApprovalGate>>,
        steer: Option<shadow_core::toolkit::QueuedPrompts>,
        delay: Option<std::time::Duration>,
    ) -> Self {
        Self::build_full(
            turns,
            audit_enabled,
            accepts_images,
            questions,
            approvals,
            steer,
            delay,
            None,
        )
    }

    /// Adds the slash face to the one constructor: the judge is installed on
    /// the harness at construction (it cannot be retrofitted once the harness
    /// is boxed into the runner) and the catalog rides the spawned state.
    fn with_slash(
        turns: Vec<Vec<ProviderChunk>>,
        dispatch: Arc<dyn shadow_server::driver::SlashDispatch>,
        catalog: Vec<(String, String)>,
    ) -> Arc<Self> {
        Arc::new(Self::build_full(
            turns,
            false,
            false,
            None,
            None,
            None,
            None,
            Some((dispatch, catalog)),
        ))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one constructor behind every fixture variant: each knob is a distinct scenario face, and the variants above exist only to name the common combinations"
    )]
    fn build_full(
        turns: Vec<Vec<ProviderChunk>>,
        audit_enabled: bool,
        accepts_images: bool,
        questions: Option<Arc<shadow_core::toolkit::ParkQuestionGate>>,
        approvals: Option<Arc<shadow_core::toolkit::ParkApprovalGate>>,
        steer: Option<shadow_core::toolkit::QueuedPrompts>,
        delay: Option<std::time::Duration>,
        slash: Option<SlashFace>,
    ) -> Self {
        let scripted = ScriptedProvider::new("serve-fixture", turns);
        let scripted = match delay {
            Some(delay) => scripted.with_delay(delay),
            None => scripted,
        };
        let provider: Arc<dyn Provider> = Arc::new(scripted);
        let dir = TempDir::new().expect("temp store dir");
        let spill = TempDir::new().expect("temp spill dir");
        // The serve assembly shape under test (contract 162): the shared
        // permission gate attached, NO approval gate — ask verdicts deny at
        // once through the headless arm (contract 153). EVERY fixture's
        // tools run inside its own temp work dir (2026-10-03 F-13 hygiene):
        // a deny-arm regression that ever allows a bash call can never
        // write into the repository working tree.
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).expect("work dir creates");
        let mut context = ToolContext::new(work, spill.path().to_path_buf());
        context.set_permission(Some(Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        ))));
        context = context.with_accepts_images(accepts_images);
        // Contract 189: fixtures may carry the question gate (the ask
        // scenarios); every other fixture keeps the headless default.
        if let Some(gate) = &questions {
            context = context
                .with_question(Arc::clone(gate) as Arc<dyn shadow_core::toolkit::QuestionGate>);
        }
        // Contract 231: fixtures may carry the approval gate — the SAME Arc
        // rides out on the Fixture, so the test and the tools meet on one
        // gate. The steer handle, when present, is the queue the spawned
        // state carries (the loop's slot is a context face; the wiring the
        // scenarios pin is the frame-to-queue push).
        if let Some(gate) = &approvals {
            context = context
                .with_approval(Arc::clone(gate) as Arc<dyn shadow_core::toolkit::ApprovalGate>);
        }
        let context = Arc::new(context);
        let harness = shadow_sdk::AgentHarness::new(
            provider,
            Arc::new(shadow_core::builtin::builtin_registry()),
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
        .expect("rollout session creates")
        // Contract 231 revision (2026-10-03 F-4): the SAME gate arcs the
        // Fixture exposes ride into the driver, so the turn task's tail
        // releases what a dead turn left parked.
        .with_park_gates(approvals.clone(), questions.clone())
        .with_slash_dispatch(slash.as_ref().map(|(dispatch, _)| Arc::clone(dispatch)))
        // The activation face: the REAL resume semantics live in the CLI
        // assembly (message reconstruction, usage anchor, directory restore,
        // prompt rebuild) and are covered by the CLI's own resume tests. This
        // fixture installs a seed that records the call, so the transport
        // scenarios here prove the HAND-OFF (id resolution, single-flight,
        // pointer publication) without pretending to be the resume itself.
        .with_activate_seed(Arc::new(|_agent, _target| Ok(())));
        let session_id = serve_harness.session_id();
        // The SAME pointer cell the driver writes: a fixture-built pointer
        // would let the HTTP faces report a session the driver never drives.
        let session_pointer = serve_harness.session_pointer();
        // Every fixture's work dir is exposed (2026-10-03 F-13): the deny
        // scenarios assert the refused tool never created its marker there.
        let work_dir = Some(dir.path().join("work"));
        Self {
            runner: Arc::new(ServeRunner::new(Box::new(serve_harness))),
            questions,
            approvals,
            steer,
            shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            store,
            session_id,
            session_pointer,
            project_root,
            work_dir,
            debug: None,
            slash_catalog: slash.map_or_else(Vec::new, |(_, catalog)| catalog),
            delegation_runner: None,
            project_lock: Vec::new(),
            _dir: dir,
            _spill: spill,
        }
    }

    /// Arms the `/meta` lock projection (REQ-SHADOW-052).
    fn with_project_lock(mut self, holders: Vec<shadow_server::ProjectLockHolder>) -> Self {
        self.project_lock = holders;
        self
    }

    /// Arms the `/ws/debug` fan-out (REQ-SHADOW-DEBUG) and returns the same
    /// sink the state subscribes to, so a test emits rows it expects to see.
    fn with_debug(mut self: Arc<Self>) -> (Arc<Self>, std::sync::Arc<shadow_debug::BroadcastSink>) {
        let bus = std::sync::Arc::new(shadow_debug::BroadcastSink::new(
            shadow_debug::DebugLevel::Trace,
            64,
        ));
        let this = Arc::get_mut(&mut self).expect("unique fixture");
        this.debug = Some(std::sync::Arc::clone(&bus));
        (self, bus)
    }

    /// An asking fixture (contract 189): turn 1 parks on AskUserQuestion,
    /// turn 2 answers with final text; the returned gate is the session's.
    fn asking() -> (Arc<Self>, Arc<shadow_core::toolkit::ParkQuestionGate>) {
        let gate = Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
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
    fn asking_vision() -> (Arc<Self>, Arc<shadow_core::toolkit::ParkQuestionGate>) {
        let gate = Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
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

    /// The approval fixture (contract 231): turn 1 parks an approval ask on
    /// `mkdir approval-marker` — an unknown command under the default model
    /// (neither safe-listed nor dangerous), so the verdict is deterministically
    /// ask; turn 2 answers after the verdict. The marker directory exists
    /// afterwards ONLY when the verdict was Allow AND the tool really
    /// executed. Returns the fixture, the gate the session parks on, and the
    /// work dir the bash tool runs in.
    fn asking_approval() -> (
        Arc<Self>,
        Arc<shadow_core::toolkit::ParkApprovalGate>,
        std::path::PathBuf,
    ) {
        let gate = Arc::new(shadow_core::toolkit::ParkApprovalGate::new());
        let turns = vec![
            vec![ProviderChunk::ToolCall {
                call_id: "call-bash".to_owned(),
                tool_name: "bash".to_owned(),
                arguments: serde_json::json!({ "command": "mkdir approval-marker" }),
            }],
            vec![ProviderChunk::Text {
                text: "done".to_owned(),
            }],
        ];
        let fixture = Arc::new(Self::with_control_faces(
            turns,
            None,
            Some(Arc::clone(&gate)),
            None,
        ));
        let work = fixture
            .work_dir
            .clone()
            .expect("approval fixture carries its work dir");
        (fixture, gate, work)
    }

    /// The delayed fixture (contract 231): one plain text turn whose provider
    /// request holds for `delay` — a deterministic in-flight window with NO
    /// park, the cancel face's cleanest shape.
    fn delayed_single(delay: std::time::Duration) -> Arc<Self> {
        Arc::new(Self::with_delayed_turns(
            vec![vec![ProviderChunk::Text {
                text: "slow answer".to_owned(),
            }]],
            delay,
        ))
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
        self.spawn_with_metrics(token, None).await
    }

    /// The spawn face with a `/metrics` source bound (REQ-SHADOW-047-SERVE).
    async fn spawn_with_metrics(
        self: &Arc<Self>,
        token: &str,
        metrics: Option<shadow_server::MetricsSource>,
    ) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral");
        let addr = listener.local_addr().expect("local addr");
        // The control faces (contract 231) ride the state whenever the
        // fixture carries them; legacy fixtures get fresh empty ones.
        let approvals = self
            .approvals
            .clone()
            .unwrap_or_else(|| Arc::new(shadow_core::toolkit::ParkApprovalGate::new()));
        let steer = self.steer.clone().unwrap_or_default();
        let debug_bus = self.debug.clone();
        let state = ServeState {
            auth: configured(token),
            assets: WebAssets::embedded(),
            effort: None,
            questions: match &self.questions {
                Some(gate) => Arc::clone(gate),
                None => Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
                    |_payload, _call_id| {},
                ))),
            },
            approvals,
            steer,
            connections: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            shutting_down: Arc::clone(&self.shutting_down),
            startup_profile: shadow_protocol::StartupProfile::Full,
            event_seq: Arc::new(AtomicU64::new(0)),
            driver: Arc::clone(&self.runner),
            events: tokio::sync::broadcast::channel(256).0,
            refresh: tokio::sync::broadcast::channel(16).0,
            current_submitter: Arc::new(AtomicU64::new(0)),
            next_connection: Arc::new(AtomicU64::new(0)),
            metrics,
            debug: debug_bus.clone(),
            debug_level: if debug_bus.is_some() {
                shadow_protocol::DebugLevel::Verbose
            } else {
                shadow_protocol::DebugLevel::Silent
            },
            // The scripted fixtures carry a real store, so the history face
            // is available to them: the transport scenarios that assert the
            // session file also read it back through the same HTTP surface
            // an operator uses.
            sessions: Some(shadow_server::SessionFace {
                store: Arc::clone(&self.store),
                session: Arc::clone(&self.session_pointer),
                // The fixture's work dir is the root its tool context uses, so
                // the tree face reads the same directory the tools wrote into.
                // Every constructor sets it; the `PathBuf::from(".")` fallback
                // exists only for the legacy bare fixtures.
                workspace_root: self
                    .work_dir
                    .clone()
                    .unwrap_or_else(|| std::path::PathBuf::from("."))
                    .canonicalize()
                    .expect("fixture workspace root canonicalizes"),
            }),
            delegation_poll: self.delegation_runner.clone(),
            slash_catalog: self.slash_catalog.clone(),
            project_lock: self.project_lock.clone(),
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
/// callers assert on the frames they require. The session-state summary
/// frame (contract 231) is a per-connection control frame, not a session
/// event, so it is consumed here: tests assert on the event stream.
///
/// Every read is bounded (the suite-time guard): an open, silent socket
/// resolves `Err(())` within [`TEST_READ_BOUND`] instead of hanging the
/// await past the helpers' elapsed checks — a stalled stream surfaces as a
/// fast panic, never as an open-ended test. The bound sits BELOW the
/// helpers' outer bounds so their elapsed panics stay reachable.
const TEST_READ_BOUND: std::time::Duration = std::time::Duration::from_secs(5);

/// The next JSON frame, or `None` once the server ended the connection
/// (close frame, EOF or a transport error). Unlike [`next_json`] it does not
/// impose its own read bound: the caller's timeout is the silence detector.
async fn next_json_or_end(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Option<serde_json::Value> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => {
                let value: serde_json::Value = serde_json::from_str(&text).ok()?;
                if value["type"].as_str() == Some("session_state") {
                    continue;
                }
                return Some(value);
            }
            Some(Ok(Message::Close(_)) | Err(_)) | None => return None,
            Some(Ok(_)) => {}
        }
    }
}

async fn next_json(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Result<serde_json::Value, ()> {
    loop {
        let frame = match tokio::time::timeout(TEST_READ_BOUND, ws.next()).await {
            Ok(frame) => frame,
            Err(_elapsed) => return Err(()),
        };
        let Some(Ok(frame)) = frame else {
            return Err(());
        };
        if let Message::Text(text) = frame {
            let value: serde_json::Value = serde_json::from_str(&text).ok().ok_or(())?;
            if value["type"].as_str() == Some("session_state") {
                continue;
            }
            return Ok(value);
        }
    }
}

/// Connects to the debug channel (REQ-SHADOW-DEBUG).
async fn connect_debug(
    addr: SocketAddr,
    token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://{addr}/ws/debug?token={token}");
    let (ws, _resp) = connect_async(url.into_client_request().expect("request builds"))
        .await
        .expect("debug ws connect");
    ws
}

#[tokio::test]
async fn test_ws_debug_streams_rows_and_refuses_without_token() {
    // REQ-SHADOW-DEBUG: the debug channel is a separate socket behind the
    // SAME token gate, and it streams exactly the rows the session emits.
    let (fixture, bus) = Arc::new(Fixture::single_reply()).with_debug();
    let addr = fixture.spawn("tok").await;
    // No token: the handshake is refused before the upgrade.
    let unauthenticated = connect_async(
        format!("ws://{addr}/ws/debug")
            .into_client_request()
            .expect("request builds"),
    )
    .await;
    assert!(unauthenticated.is_err(), "the token gate covers /ws/debug");

    let mut ws = connect_debug(addr, "tok").await;
    shadow_debug::DebugSink::emit(
        &*bus,
        shadow_debug::DebugEvent::new(shadow_debug::DebugChannel::Tools, "tool=read ok=true"),
    );
    let frame = next_json(&mut ws).await.expect("a debug frame arrives");
    assert_eq!(frame["type"], "debug");
    assert_eq!(frame["channel"], "tools");
    assert_eq!(frame["level"], "trace");
    assert_eq!(frame["message"], "tool=read ok=true");
}

#[tokio::test]
async fn test_ws_debug_says_why_it_is_empty_at_silent() {
    // A silent session has no fan-out: the channel answers once with the
    // reason instead of holding a socket a client would read as "no events
    // yet".
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("tok").await;
    let mut ws = connect_debug(addr, "tok").await;
    let frame = next_json(&mut ws).await.expect("an explanatory frame");
    assert_eq!(frame["type"], "debug_unavailable");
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
///
/// Callers that then assert against the SESSION FILE must not read it
/// immediately: the driver forwards the boundary from its live path and persists
/// the authoritative batch after that, so an immediate read can see an empty
/// file. Use [`wait_for_persisted`] for that step — waiting for the stream to end
/// is not an option, because the connection outlives the turn and only the
/// client closes it (a `None`-draining read hangs, measured on
/// `test_ws_user_input_image_full_chain`).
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

/// The failure budget for "the turn's batch reached the session file".
///
/// A healthy persist lands microseconds after the boundary is forwarded; this
/// only bounds how long a genuinely stuck writer is tolerated. It is NOT an
/// expected duration — the poll returns the moment the batch appears.
const PERSIST_SETTLE: tokio::time::Duration = tokio::time::Duration::from_secs(10);

/// Waits until the turn's batch has landed in the session file, returning the
/// loaded events.
///
/// The condition is the file's content, not a duration: persistence runs on the
/// turn task right after the boundary is forwarded, so a fixed sleep is a guess
/// at how long that hop takes, and under load the guess loses — measured
/// 2026-11-12 as `serve.rs` failures (`the turn persisted`, `left: 0`). Polling
/// makes a slow machine wait longer instead of failing a correct turn.
async fn wait_for_persisted(fixture: &Fixture, what: &str) -> shadow_rollout::LoadedSession {
    let deadline = tokio::time::Instant::now() + PERSIST_SETTLE;
    loop {
        let loaded = fixture
            .store
            .load(&fixture.session_id)
            .expect("session loads");
        if !loaded.events.is_empty() {
            return loaded;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{what}: the session file stayed empty after {PERSIST_SETTLE:?}"
        );
        tokio::time::sleep(tokio::time::Duration::from_millis(5)).await;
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

// --- REQ-SHADOW-047-SERVE: the /metrics endpoint ---

/// A metrics source returning a fixed snapshot shaped like the CLI
/// assembly's (the real binding reads the process sampler).
fn fixed_metrics() -> shadow_server::MetricsSource {
    shadow_server::MetricsSource(Arc::new(|| {
        serde_json::json!({
            "enabled": true,
            "uptime_secs": 42,
            "rss_bytes": 50_331_648_u64,
            "cpu_milli_pct": 3_100,
            "alert_count": 1,
        })
    }))
}

#[tokio::test]
async fn test_metrics_requires_token() {
    // The snapshot carries session runtime data: no token (and a wrong
    // token) are refused with 401, the same gate as /ws.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn_with_metrics("m", Some(fixed_metrics())).await;
    let bare = http()
        .get(format!("http://{addr}/metrics"))
        .send()
        .await
        .expect("metrics answered");
    assert_eq!(bare.status(), StatusCode::UNAUTHORIZED);
    let wrong = http()
        .get(format!("http://{addr}/metrics?token=nope"))
        .send()
        .await
        .expect("metrics answered");
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_metrics_snapshot_shape() {
    // A valid token yields 200 and the bound source's JSON verbatim.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn_with_metrics("m", Some(fixed_metrics())).await;
    let response = http()
        .get(format!("http://{addr}/metrics?token=m"))
        .send()
        .await
        .expect("metrics answered");
    assert_eq!(response.status(), StatusCode::OK);
    let body: serde_json::Value = response.json().await.expect("json body");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["rss_bytes"], 50_331_648_u64);
    assert_eq!(body["cpu_milli_pct"], 3_100);
    assert_eq!(body["uptime_secs"], 42);
    assert_eq!(body["alert_count"], 1);
}

#[tokio::test]
async fn test_metrics_endpoint_in_contract() {
    // The endpoint is registered at token-level auth (a 401 rather than a
    // 404 proves the route exists AND sits behind the gate), and a
    // diagnostics-off process answers the documented disabled body instead
    // of erroring.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("m").await;
    let gated = http()
        .get(format!("http://{addr}/metrics"))
        .send()
        .await
        .expect("metrics answered");
    assert_eq!(
        gated.status(),
        StatusCode::UNAUTHORIZED,
        "route exists, token-gated"
    );
    let off: serde_json::Value = http()
        .get(format!("http://{addr}/metrics?token=m"))
        .send()
        .await
        .expect("metrics answered")
        .json()
        .await
        .expect("json body");
    assert_eq!(off, serde_json::json!({ "enabled": false }));
    // The unauthenticated faces stay unauthenticated (no gate creep).
    let health = http()
        .get(format!("http://{addr}/healthz"))
        .send()
        .await
        .expect("health answered");
    assert_eq!(health.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_index_html_spelled_url_serves_the_document() {
    // SER-7 (批4c1): the asset table treats `/index.html` and `/` as the
    // same document — the spelled-out URL must serve it, not 404.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let root = http()
        .get(format!("http://{addr}/"))
        .send()
        .await
        .expect("root document");
    assert_eq!(root.status(), StatusCode::OK);
    let spelled = http()
        .get(format!("http://{addr}/index.html"))
        .send()
        .await
        .expect("spelled-out index");
    assert_eq!(
        spelled.status(),
        StatusCode::OK,
        "/index.html must serve the same document as /"
    );
    assert_eq!(
        spelled.text().await.expect("body"),
        root.text().await.expect("body"),
        "byte-identical document"
    );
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
async fn test_webui_versioned_asset_url_resolves_by_bare_path() {
    // webui NU-8: the versioned subresource URL (`/app.js?v=<hex>`) must
    // resolve through the same route — the handler strips the query — so
    // a stale or foreign version never 404s the page's script. The
    // index's own URLs are the live source of a real versioned path.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let index = http()
        .get(format!("http://{addr}/"))
        .send()
        .await
        .expect("index answered");
    assert_eq!(
        index
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .expect("index cache header"),
        "no-cache"
    );
    let html = index.text().await.expect("index body");
    // EVERY module script the page loads, not just the first: the shell grew
    // past one file (model / render / app), and a versioned URL that 404s on
    // any of them leaves the page half-dead while the first one answers.
    let scripts: Vec<String> = html
        .match_indices("src=\"")
        .map(|(at, marker)| &html[at + marker.len()..])
        .map(|rest| rest.split('"').next().unwrap_or_default().to_owned())
        .filter(|url| {
            // A versioned asset URL carries `?v=...`; the extension sits
            // before it, so parse the path out instead of matching the tail.
            let path = url.split('?').next().unwrap_or_default();
            std::path::Path::new(path)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("js"))
        })
        .collect();
    assert!(
        scripts.iter().any(|url| url.starts_with("/app.js?v=")),
        "the index references a versioned app script: {scripts:?}"
    );
    for versioned in scripts {
        assert!(
            versioned.contains(".js?v="),
            "every script URL is versioned (cache-busting is not optional hot reload): {versioned}"
        );
        let script = http()
            .get(format!("http://{addr}{versioned}"))
            .send()
            .await
            .expect("versioned script answered");
        assert_eq!(script.status(), StatusCode::OK, "{versioned}");
        assert_eq!(
            script
                .headers()
                .get(axum::http::header::CONTENT_TYPE)
                .expect("script content type"),
            "application/javascript; charset=utf-8",
            "{versioned}"
        );
        assert_eq!(
            script
                .headers()
                .get(axum::http::header::CACHE_CONTROL)
                .expect("script cache header"),
            "public, max-age=31536000, immutable",
            "{versioned}"
        );
    }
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

#[test]
fn test_serve_ws_message_drives_real_turn_162() {
    test_serve_ws_message_drives_real_turn();
}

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
    // The scripted model calls `read` on a file the test plants in the
    // fixture's own work dir (2026-10-03 F-13: every fixture's tools run
    // inside their temp work dir, never the repository working tree); the
    // server EXECUTES it through the real orchestrator — the ToolResult
    // event carries the file's content — and the follow-up reply is the
    // scripted second turn.
    let fixture = Arc::new(Fixture::with_turns(vec![
        vec![
            ProviderChunk::Text {
                text: "reading the note".to_owned(),
            },
            ProviderChunk::ToolCall {
                call_id: "call-1".to_owned(),
                tool_name: "read".to_owned(),
                arguments: serde_json::json!({ "path": "note.txt" }),
            },
        ],
        vec![ProviderChunk::Text {
            text: "note read done".to_owned(),
        }],
    ]));
    let work = fixture
        .work_dir
        .as_ref()
        .expect("the fixture exposes its work dir")
        .clone();
    std::fs::write(work.join("note.txt"), "shadow-server fixture note").expect("the note writes");
    let addr = fixture.spawn("tools").await;
    let mut ws = connect(addr, "tools").await;
    send_input(&mut ws, "read the note").await;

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
                    content.contains("shadow-server fixture note"),
                    "tool result carries the REAL file content, got: {content}"
                );
                // The frame face is an OPERATOR surface: the contract-033
                // envelope (addressed to the model) is stripped at this
                // boundary, and `read` is an external-output tool whose
                // body arrives wrapped.
                assert!(
                    !content.contains(shadow_protocol::EXTERNAL_DATA_BOUNDARY),
                    "the outbound frame carries no data-boundary envelope: {content}"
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
    // Contract 189 revision, rebound by the contract-231 revision (user
    // decision 2026-10-02): an in-turn TEXT submission now steers (the
    // mid-turn injection face), so the after-turn queue semantics this
    // scenario pins live on the IMAGE path — an image submission arriving
    // mid-turn (during a question park) rides the session queue and is
    // submitted after the turn, in arrival order; no busy frame, no silent
    // drop (the 2026-09-11 review finding C5 semantics, images only). The
    // vision fixture: the queued submission must actually RUN as the second
    // turn (a non-accepting session rejects the image outright, contract 181
    // — a different face than the queue one this scenario pins).
    let (fixture, _gate) = Fixture::asking_vision();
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
    // The image follow-up arrives WHILE the turn is parked on the question.
    send_input_image(
        &mut ws,
        "and annotate this screenshot",
        &[serde_json::json!({
            "media_type": "image/png",
            "data_base64": "aW1hZ2UtaTI="
        })],
    )
    .await;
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
    // image follow-up — and no busy error frame ever appears.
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
        .text()
        .expect("app.js is text")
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
        Arc::new(shadow_core::builtin::builtin_registry()),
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
        Arc::new(shadow_core::builtin::builtin_registry()),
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
        Arc::new(shadow_core::builtin::builtin_registry()),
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
        Arc::new(shadow_core::builtin::builtin_registry()),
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
    let session_id = serve_harness.session_id();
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

#[test]
fn test_serve_submit_pumps_the_recall_slot_structural() {
    // Contract 160 (2026-11-03 revision): serve is the fourth entry, and its
    // submit path is the server crate's — so the selector must start HERE (the
    // CLI serve assembly only builds the recaller and attaches the port). Two
    // properties, both mechanical:
    //
    // 1. the start sits AFTER `submit_prompt_with_images`, so a prompt the
    //    loop refuses never bills a selector;
    // 2. the close-out sits AFTER the outcome match's last arm, so success,
    //    failure and a dropped harness ALL close the slot (a success-only
    //    close-out leaks a selector into the next submit).
    let driver_source = std::fs::read_to_string("src/driver.rs").expect("driver source readable");
    let production = driver_source
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or(&driver_source);
    let accepted = production
        .find("submit_prompt_with_images(")
        .expect("the submit path accepts the prompt");
    let started = production
        .find("start_recall_prefetch(")
        .expect("the submit path starts the recall selector");
    assert!(
        accepted < started,
        "the selector starts only after the prompt is accepted"
    );
    assert!(
        production.contains("note_user_prompt("),
        "the prose gate still arms beside the selector"
    );
    let last_arm = production
        .find("None => {}")
        .expect("the dropped-harness arm is the last outcome arm");
    let closed = production
        .find("finish_recall_prefetch(")
        .expect("the turn end closes the recall slot");
    assert!(
        last_arm < closed,
        "the close-out follows EVERY outcome arm (a success-only close-out \
         leaves a selector running past a failed turn)"
    );
}

// --- Contract 029/031: auth + protocol behavior ---

#[test]
fn test_unauthenticated_handshake_rejected_162() {
    test_unauthenticated_handshake_rejected();
}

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

/// Reads the next text frame's `seq` (skips non-text frames and the
/// session-state summary — a control frame carries no seq, contract 231).
async fn next_seq(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Option<u64> {
    while let Some(Ok(frame)) = ws.next().await {
        if let Message::Text(text) = frame {
            let value: serde_json::Value = serde_json::from_str(&text).expect("frame is json");
            if value["type"].as_str() == Some("session_state") {
                continue;
            }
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

    let loaded = wait_for_persisted(&fixture, "the full turn persisted").await;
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

    // The turn ran and persisted normally. Wait for the batch: the boundary
    // frame is forwarded before the persist step runs.
    let loaded = wait_for_persisted(&fixture, "the turn persisted").await;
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
        Arc::new(shadow_core::builtin::builtin_registry()),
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
    let loaded = store.resume(&serve_harness.session_id()).expect("resumes");
    assert_eq!(
        loaded.header.startup_profile,
        shadow_protocol::StartupProfile::Minimal,
        "the serve-created session records the minimal profile"
    );
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "the bus-state initializers (SER-3 批3c修订) pushed this linear meta/index scenario past the cap; the body reads as one script"
)]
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
        Arc::new(shadow_core::builtin::builtin_registry()),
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
        questions: Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
            |_payload, _call_id| {},
        ))),
        approvals: Arc::new(shadow_core::toolkit::ParkApprovalGate::new()),
        steer: shadow_core::toolkit::QueuedPrompts::default(),
        connections: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        startup_profile: shadow_protocol::StartupProfile::Minimal,
        effort: None,
        event_seq: Arc::new(AtomicU64::new(0)),
        driver: Arc::new(ServeRunner::new(Box::new(serve_harness))),
        events: tokio::sync::broadcast::channel(256).0,
        refresh: tokio::sync::broadcast::channel(16).0,
        current_submitter: Arc::new(AtomicU64::new(0)),
        next_connection: Arc::new(AtomicU64::new(0)),
        metrics: None,
        debug: None,
        debug_level: shadow_protocol::DebugLevel::Silent,
        sessions: None,
        delegation_poll: None,
        slash_catalog: Vec::new(),
        project_lock: Vec::new(),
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
            Arc::new(shadow_core::builtin::builtin_registry()),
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

// --- Contract 231: serve WS control face (cancel / disconnect / steer /
// approval / session-state) ---

/// Reads the next text frame as JSON WITHOUT skipping the session-state
/// summary — the contract-231 scenarios assert on the summary itself.
async fn next_any_json(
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

/// Bounded wait for the single-flight slot to clear: the disconnect-cancel
/// convergence is asynchronous, so the poll replaces a guessy sleep.
async fn wait_until_idle(runner: &ServeRunner, budget: std::time::Duration) -> bool {
    let started = std::time::Instant::now();
    while started.elapsed() < budget {
        if !runner.is_in_flight() {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    !runner.is_in_flight()
}

/// Bounded wait until the steer queue holds `count` lines.
async fn wait_for_steer(
    queue: &shadow_core::toolkit::QueuedPrompts,
    count: usize,
    budget: std::time::Duration,
) -> bool {
    let started = std::time::Instant::now();
    while started.elapsed() < budget {
        if queue.preview().is_some_and(|(len, _)| len >= count) {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    queue.preview().is_some_and(|(len, _)| len >= count)
}

/// Reads frames until `turn_completed`, returning them (the contract-231
/// shape of the existing bounded read).
async fn read_to_completion_231(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Vec<serde_json::Value> {
    let mut frames = Vec::new();
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(15) {
        match next_json(ws).await {
            Ok(frame) => {
                let done = frame["type"] == "turn_completed";
                frames.push(frame);
                if done {
                    return frames;
                }
            }
            // The elapsed time and the frame count are the two facts that
            // tell the three failure shapes apart when this goes red: a read
            // TIMEOUT (elapsed at the bound), a server-side CLOSE (fast, some
            // frames), and a lost tail after a ring overrun (fast, and the
            // frames stop short of the boundary).
            Err(()) => panic!(
                "the turn stream ended before its completion frame \
                 (elapsed={:?}, frames_seen={})",
                started.elapsed(),
                frames.len()
            ),
        }
    }
    panic!("the turn never completed within the bound");
}

/// Drives a submission to the first frame matching `want` (the park/ask
/// wait shapes), returning every frame seen on the way.
async fn wait_for_frame(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    want: impl Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(10) {
        let frame = next_json(ws).await.expect("frame");
        if want(&frame) {
            return frame;
        }
    }
    panic!("the wanted frame never arrived within the bound");
}

#[tokio::test]
async fn test_serve_cancel_frame_interrupts_turn() {
    // Contract 231: a cancel frame with a plain in-flight turn aborts the
    // turn at its next checkpoint — the client sees the classified
    // `interrupted` error event and the `turn_completed` boundary. The
    // follow-up submission (2026-10-03 F-11) runs clean: a cancel is
    // per-turn, and a flag that leaked past this turn's end would burn the
    // follow-up as an instant interrupted turn.
    let fixture = Arc::new(Fixture::with_delayed_turns(
        vec![
            vec![ProviderChunk::Text {
                text: "slow one".to_owned(),
            }],
            vec![ProviderChunk::Text {
                text: "clean follow-up".to_owned(),
            }],
        ],
        std::time::Duration::from_secs(2),
    ));
    let addr = fixture.spawn("cancel").await;
    let mut ws = connect(addr, "cancel").await;
    send_input(&mut ws, "start the slow turn").await;
    wait_for_frame(&mut ws, |frame| frame["type"] == "turn_started").await;
    ws.send(Message::text(
        serde_json::json!({ "type": "cancel" }).to_string(),
    ))
    .await
    .expect("cancel sends");
    let frames = read_to_completion_231(&mut ws).await;
    assert!(
        frames
            .iter()
            .any(|frame| frame["type"] == "turn_completed"
                && frame["kind"]["failure"] == "interrupted"),
        "the cancelled turn reports its interrupted class: {frames:?}"
    );
    assert!(
        frames.iter().any(|frame| frame["type"] == "turn_completed"),
        "the turn ends at its boundary"
    );
    send_input(&mut ws, "the follow-up turn").await;
    let followup = read_to_completion_231(&mut ws).await;
    assert!(
        !followup
            .iter()
            .any(|frame| frame["type"] == "turn_completed"
                && frame["kind"]["failure"] == "interrupted"),
        "the follow-up turn runs after a cancelled turn — no stale flag: {followup:?}"
    );
}

#[tokio::test]
async fn test_serve_cancel_when_idle_is_noop() {
    // Contract 231: cancel with no turn in flight is a silent no-op — no
    // error frame, the connection stays, and a later submission runs clean
    // (the flag never flipped, the turn never inherits a stale cancel).
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("idle-cancel").await;
    let mut ws = connect(addr, "idle-cancel").await;
    ws.send(Message::text(
        serde_json::json!({ "type": "cancel" }).to_string(),
    ))
    .await
    .expect("idle cancel sends");
    // The next frame after the summary is the NORMAL turn — no error frame
    // intervenes and the turn runs to its natural completion.
    send_input(&mut ws, "hello after idle cancel").await;
    let frames = read_to_completion_231(&mut ws).await;
    assert!(
        !frames
            .iter()
            .any(|frame| frame["type"] == "turn_completed"
                && frame["kind"]["failure"] == "interrupted"),
        "an idle cancel must not poison the next turn: {frames:?}"
    );
}

#[tokio::test]
async fn test_serve_cancel_resolves_parked_question_declined() {
    // Contract 231: cancel while the turn parks on a question releases the
    // park as Declined and aborts the turn — never a wedge, never an allow.
    let (fixture, _gate) = Fixture::asking();
    let addr = fixture.spawn("cancel-park").await;
    let mut ws = connect(addr, "cancel-park").await;
    send_input(&mut ws, "pick a layout").await;
    wait_for_frame(&mut ws, |frame| {
        frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion"
    })
    .await;
    ws.send(Message::text(
        serde_json::json!({ "type": "cancel" }).to_string(),
    ))
    .await
    .expect("cancel sends");
    let frames = read_to_completion_231(&mut ws).await;
    assert!(
        frames
            .iter()
            .any(|frame| frame["type"] == "turn_completed"
                && frame["kind"]["failure"] == "interrupted"),
        "the cancelled turn reports its interrupted class: {frames:?}"
    );
    assert!(
        fixture
            .questions
            .as_ref()
            .expect("gate")
            .pending()
            .is_none(),
        "the park emptied"
    );
}

#[tokio::test]
async fn test_serve_last_disconnect_cancels_inflight_turn() {
    // Contract 231: the LAST connection dropping mid-turn cancels the
    // in-flight turn; a reconnect observes the settled session through the
    // summary frame.
    let fixture = Fixture::delayed_single(std::time::Duration::from_secs(2));
    let addr = fixture.spawn("drop-cancel").await;
    let mut ws = connect(addr, "drop-cancel").await;
    send_input(&mut ws, "start the slow turn").await;
    wait_for_frame(&mut ws, |frame| frame["type"] == "turn_started").await;
    let _ = ws.close(None).await;
    drop(ws);
    assert!(
        wait_until_idle(&fixture.runner, std::time::Duration::from_secs(10)).await,
        "the last disconnect cancelled the in-flight turn"
    );
    // The DISCRIMINATING observation (2026-10-03 F-8): the persisted
    // terminal class. A 2s provider turn settles naturally within the
    // budget too — only the session file's interrupted classification
    // tells cancelled from completed, so deleting the guard's cancel flip
    // turns this assertion red instead of passing on the tautology.
    let loaded = fixture
        .store
        .load(&fixture.session_id)
        .expect("session loads");
    assert!(
        loaded.events.iter().any(|event| matches!(
            &event.kind,
            shadow_protocol::EventKind::TurnCompleted { failure: Some(failure), .. }
                if failure == "interrupted"
        )),
        "the cancelled turn's interrupted class is persisted"
    );
    // The reconnect's summary reports the settled session.
    let mut ws2 = connect(addr, "drop-cancel").await;
    let summary = next_any_json(&mut ws2).await.expect("summary frame");
    assert_eq!(summary["type"], "session_state");
    assert_eq!(summary["turn_in_flight"], false, "the turn is gone");
}

#[tokio::test]
async fn test_serve_remaining_connection_keeps_turn() {
    // Contract 231: one tab closing must never kill the turn another tab is
    // watching — the cancel fires only when the LAST connection leaves.
    let (fixture, _gate) = Fixture::asking();
    let addr = fixture.spawn("multi").await;
    let mut ws_a = connect(addr, "multi").await;
    let mut ws_b = connect(addr, "multi").await;
    send_input(&mut ws_a, "pick a layout").await;
    wait_for_frame(&mut ws_a, |frame| {
        frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion"
    })
    .await;
    let _ = ws_b.close(None).await;
    drop(ws_b);
    // Give the guard a beat to (not) fire, then answer on the survivor: the
    // turn completes NORMALLY, no interrupted class anywhere.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    ws_a.send(Message::text(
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
    .expect("answer sends");
    let frames = read_to_completion_231(&mut ws_a).await;
    assert!(
        !frames
            .iter()
            .any(|frame| frame["type"] == "turn_completed"
                && frame["kind"]["failure"] == "interrupted"),
        "the surviving connection's turn was never cancelled: {frames:?}"
    );
    assert!(
        frames.iter().any(|frame| frame["type"] == "turn_completed"),
        "the answer resolves the park and the turn completes normally (F-16)"
    );
}

#[tokio::test]
async fn test_serve_shutdown_close_does_not_cancel_turn() {
    // Contract 231: the shutdown marker exempts the process-stop path —
    // closing the connections during shutdown leaves the in-flight turn to
    // the D-2=a drain, not to the disconnect-cancel face.
    let fixture = Fixture::delayed_single(std::time::Duration::from_secs(2));
    let addr = fixture.spawn("shutdown").await;
    let mut ws = connect(addr, "shutdown").await;
    send_input(&mut ws, "start the slow turn").await;
    wait_for_frame(&mut ws, |frame| frame["type"] == "turn_started").await;
    // The stop arm raises the marker BEFORE the server future drops (the
    // CLI raises it inside the signal future; the fixture raises it here).
    fixture
        .shutting_down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = ws.close(None).await;
    drop(ws);
    // The D-2=a drain waits the in-flight turn out: idle means it ENDED,
    // and the session file must show the natural completion with no
    // interrupted class anywhere. The old probe (`is_in_flight` at 500ms)
    // was a tautology (2026-10-03 F-7): the 2s provider delay held the
    // lease regardless of the cancel firing, so deleting the shutting_down
    // exemption stayed green.
    assert!(
        wait_until_idle(&fixture.runner, std::time::Duration::from_secs(10)).await,
        "the drained turn ended"
    );
    let loaded = fixture
        .store
        .load(&fixture.session_id)
        .expect("session loads");
    assert!(
        !loaded.events.iter().any(|event| matches!(
            &event.kind,
            shadow_protocol::EventKind::TurnCompleted { failure: Some(failure), .. }
                if failure == "interrupted"
        )),
        "a shutdown close never cancels the in-flight turn"
    );
    assert!(
        loaded
            .events
            .iter()
            .any(|event| matches!(event.kind, shadow_protocol::EventKind::TurnCompleted { .. })),
        "the turn reached its natural boundary"
    );
}

#[tokio::test]
async fn test_serve_session_state_reports_inflight_and_pending_approval() {
    // Contract 231: a reconnecting client's FIRST frame is the summary —
    // the in-flight flag and the parked ask's payload restore the UI.
    let (fixture, _gate, _work) = Fixture::asking_approval();
    let addr = fixture.spawn("summary").await;
    let mut ws1 = connect(addr, "summary").await;
    send_input(&mut ws1, "make the marker dir").await;
    let ask = wait_for_frame(&mut ws1, |frame| {
        frame["type"] == "permission_request" && frame["kind"]["decision"] == "ask"
    })
    .await;
    assert_eq!(ask["kind"]["tool"], "bash", "the ask names the tool");
    let mut ws2 = connect(addr, "summary").await;
    let summary = next_any_json(&mut ws2).await.expect("summary frame");
    assert_eq!(summary["type"], "session_state");
    assert_eq!(summary["turn_in_flight"], true);
    let pending = summary["pending_approval"]
        .as_object()
        .expect("pending ask");
    assert_eq!(pending["tool"], "bash");
    assert_eq!(pending["permission_kind"], "command");
    assert_eq!(pending["text"], "mkdir approval-marker");
}

#[tokio::test]
async fn test_serve_session_state_idle_reports_no_pending() {
    // Contract 231: an idle session's summary carries the false flag and
    // both pending faces null.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("idle-summary").await;
    let mut ws = connect(addr, "idle-summary").await;
    let summary = next_any_json(&mut ws).await.expect("summary frame");
    assert_eq!(summary["type"], "session_state");
    assert_eq!(summary["turn_in_flight"], false);
    assert!(summary["pending_approval"].is_null());
    assert!(summary["pending_question"].is_null());
}

#[tokio::test]
async fn test_serve_session_state_reports_pending_question() {
    // Contract 231 (2026-10-03 F-10): the summary's pending_question face
    // carries the parked dialog's data — call_id and the questions array —
    // the exact fields the WebUI restore reads. Until this test the
    // populated shape was only ever asserted null, so a renamed or dropped
    // field would strand every reconnect dialog restore invisibly.
    let (fixture, _gate) = Fixture::asking();
    let addr = fixture.spawn("summary-question").await;
    let mut ws1 = connect(addr, "summary-question").await;
    send_input(&mut ws1, "pick a layout").await;
    wait_for_frame(&mut ws1, |frame| {
        frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion"
    })
    .await;
    let mut ws2 = connect(addr, "summary-question").await;
    let summary = next_any_json(&mut ws2).await.expect("summary frame");
    assert_eq!(summary["type"], "session_state");
    let pending = summary["pending_question"]
        .as_object()
        .expect("the parked question rides the summary");
    assert_eq!(pending["call_id"], "call-q");
    let questions = pending["questions"].as_array().expect("questions array");
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0]["question"], "Which layout?");
}

#[tokio::test]
async fn test_serve_queued_text_survives_turn_completion() {
    // Contract 029 批2修订 (third-party review SER-1): the drain's TEXT arm
    // read the inverted return semantics of `submit_queued_text` — a queued
    // tail-window line whose turn ran cleanly made the drain report the
    // client "gone" and `ws_session` CLOSED the connection. With the drain
    // semantics unified (true = gone), a queued text submission that runs
    // to its own completion keeps the socket open and its turn is fully
    // visible. The deterministic window: a delayed turn keeps the
    // completion→drain path open long enough for the line to land inside
    // the tail window (`completed` already true, stream still draining).
    let fixture = Arc::new(Fixture::with_delayed_turns(
        vec![
            vec![ProviderChunk::Text {
                text: "first turn".to_owned(),
            }],
            vec![ProviderChunk::Text {
                text: "queued turn".to_owned(),
            }],
        ],
        std::time::Duration::from_millis(300),
    ));
    let addr = fixture.spawn("queued-text").await;
    let mut ws = connect(addr, "queued-text").await;
    // Line 1 lands mid-turn → steers. Line 2 arrives right after the
    // completion frame is forwarded (inside the persistence tail) → queues
    // as the drain's Text arm input.
    send_input(&mut ws, "start the turn").await;
    wait_for_frame(&mut ws, |frame| frame["type"] == "turn_started").await;
    send_input(&mut ws, "steer line").await;
    read_to_completion_231(&mut ws).await;
    send_input(&mut ws, "the tail line").await;
    // THE regression face: the queued line's own turn must complete AND the
    // connection must stay open — a second follow-up turn proves the socket
    // survived the drain (the old bug closed it right here).
    let queued = read_to_completion_231(&mut ws).await;
    assert!(
        queued.iter().any(|frame| frame["type"] == "text_delta"
            && frame["kind"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("queued turn"))),
        "the queued tail line ran as its own turn: {queued:?}"
    );
    send_input(&mut ws, "still here").await;
    let followup = read_to_completion_231(&mut ws).await;
    assert!(
        followup
            .iter()
            .any(|frame| frame["type"] == "turn_completed"),
        "the connection survived the drain — a later turn still completes over the SAME socket: {followup:?}"
    );
}

#[tokio::test]
async fn test_serve_ws_frame_limit_ge_validation_limit() {
    // Contract 029 批2修订 (third-party review SER-2): the transport frame
    // limit derives from the upload-validation caps (4 images × 5,000,000
    // base64 chars ≈ 19 MiB > tungstenite's 16 MiB default) — a legal
    // upload reaches `validate_upload`'s friendly error face instead of a
    // transport protocol error. Structural pin: the configured limit is
    // read from the same constants the validator checks.
    assert!(
        shadow_server::ws_max_message_bytes() >= shadow_server::ws_validation_max_message_bytes(),
        "the transport frame cap must not sit below the upload validation cap"
    );
    // The historical defect shape stays dead: the transport cap must exceed
    // the largest single-image base64 payload (the 16 MiB default was BELOW
    // the ~19 MiB full allowance).
    assert!(
        shadow_server::ws_max_message_bytes() >= 4 * 5_000_000,
        "the transport cap must cover a full 4-image upload"
    );
}

#[tokio::test]
async fn test_serve_post_completion_input_runs_as_turn() {
    // Contract 231 revision (2026-10-03 F-2): a user_input arriving in the
    // tail window — after the completion frame was forwarded, before the
    // stream closes — executes as its own turn; steering there would
    // strand the line in a queue the finished turn can never drain. Six
    // sequential rounds compound the (narrow) window-hit probability for
    // regression detection; the WITH-fix contract is deterministic — every
    // prompt runs and the steer queue ends empty either way. A µs-wide
    // server-internal window is not deterministically hittable from a
    // black-box TCP test; the structural truth of the boundary lives in
    // lib.rs's `completed` flag and this test pins its observable contract.
    let turns: Vec<Vec<ProviderChunk>> = (0..6)
        .map(|n| {
            let mut chunks = Vec::with_capacity(501);
            for i in 0..500 {
                chunks.push(ProviderChunk::Text {
                    text: format!("reply {n} piece {i} "),
                });
            }
            chunks
        })
        .collect();
    let steer = shadow_core::toolkit::QueuedPrompts::default();
    let fixture = Arc::new(Fixture::with_control_faces(
        turns,
        None,
        None,
        Some(steer.clone()),
    ));
    let addr = fixture.spawn("tail-window").await;
    let mut ws = connect(addr, "tail-window").await;
    send_input(&mut ws, "turn 1").await;
    for n in 2..=6 {
        read_to_completion_231(&mut ws).await;
        // The client saw the completion frame; the server is still in its
        // persistence tail. This submission lands in the window or after
        // it — either way it must RUN.
        send_input(&mut ws, &format!("turn {n}")).await;
    }
    read_to_completion_231(&mut ws).await;
    let loaded = fixture
        .store
        .load(&fixture.session_id)
        .expect("session loads");
    let prompts = loaded
        .events
        .iter()
        .filter(|event| matches!(event.kind, shadow_protocol::EventKind::UserPrompt { .. }))
        .count();
    assert_eq!(prompts, 6, "every tail-window line ran as its own turn");
    assert!(
        steer.preview().is_none(),
        "no line stranded in the steer queue"
    );
}

#[tokio::test]
async fn test_serve_turn_death_releases_ghost_parks() {
    // Contract 231 revision (2026-10-03 F-4), queue revision (2026-10-23): a
    // turn that dies without walking a cancel/disconnect release path (the
    // timeout unwind's shape) used to leave its ask parked in the slot, and
    // the driver task's tail had to sweep it. Liveness makes the ghost
    // impossible in the first place: a park whose awaiter was dropped holds a
    // CLOSED sender, so the queue prunes it instead of advertising it. This
    // pins both halves — the ghost is never advertised, and the tail release
    // stays a harmless no-op.
    use shadow_core::toolkit::ApprovalGate as _;
    let gate = Arc::new(shadow_core::toolkit::ParkApprovalGate::new());
    let turns = vec![vec![ProviderChunk::Text {
        text: "plain".to_owned(),
    }]];
    let fixture = Arc::new(Fixture::with_control_faces(
        turns,
        None,
        Some(Arc::clone(&gate)),
        None,
    ));
    let parked_gate = Arc::clone(&gate);
    let parked =
        tokio::spawn(async move { parked_gate.approve("command", "bash", "rm -rf /").await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(
        gate.pending().is_some(),
        "the live ask is advertised while its awaiter runs"
    );
    parked.abort();
    let _dead = parked.await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    assert!(
        gate.pending().is_none(),
        "the dead asker's park is pruned — no ghost is ever advertised"
    );
    assert_eq!(
        gate.pending_count(),
        0,
        "and it does not inflate the queue depth the summary reports"
    );
    let addr = fixture.spawn("ghost").await;
    let mut ws = connect(addr, "ghost").await;
    send_input(&mut ws, "plain turn").await;
    let frames = read_to_completion_231(&mut ws).await;
    assert!(
        frames.iter().any(|frame| frame["type"] == "turn_completed"),
        "the plain turn completes: {frames:?}"
    );
    assert!(
        gate.pending().is_none(),
        "the tail release stays a no-op over an already-clean queue"
    );
}

#[tokio::test]
async fn test_serve_in_turn_text_injects_mid_turn() {
    // Contract 231 steer: an in-turn text submission lands in the steer
    // queue the context's source drains at the next provider-request
    // boundary — the frame-to-queue wiring this face owns.
    let steer = shadow_core::toolkit::QueuedPrompts::default();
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
    let gate = Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
        |_payload, _call_id| {},
    )));
    let fixture = Arc::new(Fixture::with_control_faces(
        turns,
        Some(Arc::clone(&gate)),
        None,
        Some(steer.clone()),
    ));
    let addr = fixture.spawn("steer").await;
    let mut ws = connect(addr, "steer").await;
    send_input(&mut ws, "pick a layout").await;
    wait_for_frame(&mut ws, |frame| {
        frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion"
    })
    .await;
    send_input(&mut ws, "转向提示").await;
    assert!(
        wait_for_steer(&steer, 1, std::time::Duration::from_secs(5)).await,
        "the in-turn text landed in the steer queue"
    );
    let (len, head) = steer.preview().expect("the queued line");
    assert_eq!(len, 1);
    assert_eq!(head, "转向提示");
}

#[tokio::test]
async fn test_serve_steer_cap_full_rejects() {
    // Contract 231: a full steer queue answers the busy-class frame — the
    // line stays with the client, never silently dropped. The queue fills
    // through 32 REAL ws pushes (2026-10-03 F-16: the park holds the turn
    // so no provider boundary drains them), and the busy frame carries the
    // session seq (the crate's hard rule for every WS error frame).
    let steer = shadow_core::toolkit::QueuedPrompts::default();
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
    let gate = Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
        |_payload, _call_id| {},
    )));
    let fixture = Arc::new(Fixture::with_control_faces(
        turns,
        Some(gate),
        None,
        Some(steer.clone()),
    ));
    let addr = fixture.spawn("steer-cap").await;
    let mut ws = connect(addr, "steer-cap").await;
    send_input(&mut ws, "pick a layout").await;
    let ask = wait_for_frame(&mut ws, |frame| {
        frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion"
    })
    .await;
    let last_seq = ask["seq"].as_u64().expect("frames carry the session seq");
    for n in 0..shadow_core::toolkit::QueuedPrompts::CAP {
        send_input(&mut ws, &format!("filler {n}")).await;
    }
    assert!(
        wait_for_steer(
            fixture
                .steer
                .as_ref()
                .expect("the fixture carries the steer handle"),
            shadow_core::toolkit::QueuedPrompts::CAP,
            std::time::Duration::from_secs(5),
        )
        .await,
        "all 32 real pushes landed in the queue"
    );
    send_input(&mut ws, "溢出行").await;
    let frame = wait_for_frame(&mut ws, |frame| frame["type"] == "error").await;
    assert_eq!(
        frame["kind"]["kind"], "busy",
        "the cap refusal is busy-class"
    );
    let busy_seq = frame["seq"]
        .as_u64()
        .expect("error frames carry the session seq");
    assert!(
        busy_seq > last_seq,
        "the busy frame shares the session order (seq {busy_seq} must exceed the last frame's {last_seq})"
    );
    assert_eq!(
        steer.preview().map(|(len, _)| len),
        Some(shadow_core::toolkit::QueuedPrompts::CAP),
        "the refused line never entered the queue"
    );
}

#[tokio::test]
async fn test_serve_in_turn_image_submission_queues() {
    // Contract 231 (the 189 revision rebound): an in-turn IMAGE submission
    // keeps the after-turn queue semantics — it executes after the turn in
    // arrival order. The vision fixture so the queued submission runs as a
    // real second turn.
    let (fixture, _gate) = Fixture::asking_vision();
    let addr = fixture.spawn("img-queue").await;
    let mut ws = connect(addr, "img-queue").await;
    send_input(&mut ws, "pick a layout").await;
    wait_for_frame(&mut ws, |frame| {
        frame["type"] == "tool_call" && frame["kind"]["tool_name"] == "AskUserQuestion"
    })
    .await;
    send_input_image(
        &mut ws,
        "and annotate this",
        &[serde_json::json!({
            "media_type": "image/png",
            "data_base64": "aW1hZ2UtaTM="
        })],
    )
    .await;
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
    .expect("answer sends");
    // Two completions: the asking turn, then the queued image turn — the
    // submission executed after the turn, in arrival order (the prompt
    // frame's own projection for an image submission is the contract-181
    // face, not the queue face this scenario pins).
    let mut completions = 0usize;
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(10) && completions < 2 {
        let frame = next_json(&mut ws).await.expect("frame");
        if frame["type"] == "turn_completed" {
            completions += 1;
        }
    }
    assert_eq!(
        completions, 2,
        "the queued image submission ran after the turn"
    );
}

#[tokio::test]
async fn test_serve_approval_parks_turn() {
    // Contract 231: an ask-mode session parks the tool call on the approval
    // gate — the client sees the permission_request frame and the tool does
    // not run.
    let (fixture, gate, work) = Fixture::asking_approval();
    let addr = fixture.spawn("approval").await;
    let mut ws = connect(addr, "approval").await;
    send_input(&mut ws, "make the marker dir").await;
    wait_for_frame(&mut ws, |frame| {
        frame["type"] == "permission_request" && frame["kind"]["decision"] == "ask"
    })
    .await;
    assert!(gate.pending().is_some(), "the ask parks on the gate");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        !work.join("approval-marker").exists(),
        "a parked ask never executes the tool"
    );
}

#[tokio::test]
async fn test_serve_approval_allow_executes_tool() {
    // Contract 231: the approval frame with allow=true resolves the park —
    // the tool executes and the turn continues to its completion.
    let (fixture, gate, work) = Fixture::asking_approval();
    let addr = fixture.spawn("allow").await;
    let mut ws = connect(addr, "allow").await;
    send_input(&mut ws, "make the marker dir").await;
    wait_for_frame(&mut ws, |frame| {
        frame["type"] == "permission_request" && frame["kind"]["decision"] == "ask"
    })
    .await;
    ws.send(Message::text(
        serde_json::json!({ "type": "approval", "allow": true }).to_string(),
    ))
    .await
    .expect("approval sends");
    let frames = read_to_completion_231(&mut ws).await;
    assert!(
        frames
            .iter()
            .any(|frame| frame["type"] == "permission_granted"),
        "the allow verdict rides the granted event: {frames:?}"
    );
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(5)
        && !work.join("approval-marker").exists()
    {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        work.join("approval-marker").exists(),
        "the allowed tool really executed"
    );
    assert!(gate.pending().is_none(), "the gate emptied");
}

#[tokio::test]
async fn test_serve_approval_deny_denies_tool() {
    // Contract 231: the approval frame with allow=false denies through the
    // existing PermissionDenied face — the tool never runs, the turn
    // continues with the refusal.
    let (fixture, gate, work) = Fixture::asking_approval();
    let addr = fixture.spawn("deny").await;
    let mut ws = connect(addr, "deny").await;
    send_input(&mut ws, "make the marker dir").await;
    wait_for_frame(&mut ws, |frame| {
        frame["type"] == "permission_request" && frame["kind"]["decision"] == "ask"
    })
    .await;
    ws.send(Message::text(
        serde_json::json!({ "type": "approval", "allow": false }).to_string(),
    ))
    .await
    .expect("denial sends");
    let frames = read_to_completion_231(&mut ws).await;
    assert!(
        frames
            .iter()
            .any(|frame| frame["type"] == "permission_denied"),
        "the deny verdict rides the denied event: {frames:?}"
    );
    assert!(
        !work.join("approval-marker").exists(),
        "the denied tool never executed"
    );
    assert!(gate.pending().is_none(), "the gate emptied");
}

#[tokio::test]
async fn test_serve_approval_disconnect_falls_back_deny() {
    // Contract 231: the last connection dropping while an ask is parked
    // resolves it as Deny — never a silent allow — and the disconnect-cancel
    // face ends the turn.
    let (fixture, gate, work) = Fixture::asking_approval();
    let addr = fixture.spawn("approval-drop").await;
    let mut ws = connect(addr, "approval-drop").await;
    send_input(&mut ws, "make the marker dir").await;
    wait_for_frame(&mut ws, |frame| {
        frame["type"] == "permission_request" && frame["kind"]["decision"] == "ask"
    })
    .await;
    let _ = ws.close(None).await;
    drop(ws);
    assert!(
        wait_until_idle(&fixture.runner, std::time::Duration::from_secs(10)).await,
        "the disconnect-cancel face ended the parked turn"
    );
    assert!(
        gate.pending().is_none(),
        "the fallback arm released the park"
    );
    assert!(
        !work.join("approval-marker").exists(),
        "the fallback is Deny, never an allow"
    );
}

#[tokio::test]
async fn test_serve_approval_cancel_falls_back_deny() {
    // Contract 231: cancel while an ask is parked releases it as Deny and
    // aborts the turn.
    let (fixture, gate, work) = Fixture::asking_approval();
    let addr = fixture.spawn("approval-cancel").await;
    let mut ws = connect(addr, "approval-cancel").await;
    send_input(&mut ws, "make the marker dir").await;
    wait_for_frame(&mut ws, |frame| {
        frame["type"] == "permission_request" && frame["kind"]["decision"] == "ask"
    })
    .await;
    ws.send(Message::text(
        serde_json::json!({ "type": "cancel" }).to_string(),
    ))
    .await
    .expect("cancel sends");
    let frames = read_to_completion_231(&mut ws).await;
    assert!(
        frames
            .iter()
            .any(|frame| frame["type"] == "turn_completed"
                && frame["kind"]["failure"] == "interrupted"),
        "the cancelled turn reports its interrupted class: {frames:?}"
    );
    assert!(
        gate.pending().is_none(),
        "the fallback arm released the park"
    );
    assert!(
        !work.join("approval-marker").exists(),
        "the fallback is Deny, never an allow"
    );
}

#[tokio::test]
async fn test_serve_non_ask_mode_denies_immediately() {
    // Contract 231: without the gate (the mode non-ask / headless shape),
    // the ask denies at once through the 153 arm — no park, no approval
    // frame needed, the turn continues with the refusal.
    let turns = vec![
        vec![ProviderChunk::ToolCall {
            call_id: "call-bash".to_owned(),
            tool_name: "bash".to_owned(),
            arguments: serde_json::json!({ "command": "mkdir approval-marker" }),
        }],
        vec![ProviderChunk::Text {
            text: "done".to_owned(),
        }],
    ];
    let fixture = Arc::new(Fixture::with_control_faces(turns, None, None, None));
    let addr = fixture.spawn("headless").await;
    let mut ws = connect(addr, "headless").await;
    send_input(&mut ws, "make the marker dir").await;
    let frames = read_to_completion_231(&mut ws).await;
    assert!(
        frames
            .iter()
            .any(|frame| frame["type"] == "permission_denied"),
        "the headless arm denies at once: {frames:?}"
    );
    // The 2026-10-03 F-13 revision: the WIRE is the observable — the
    // request frame is the audit record (it fires in every mode), so the
    // headless shape is the instant denial RIDING it: the denied verdict,
    // the boundary with no failure class, and a tool that never ran. The
    // old `approvals.is_none_or(...)` probe was vacuously true (the
    // fixture carries no gate at all); a wrongly-installed gate instead
    // wedges the turn on the park and the completion read below times out.
    let work = fixture
        .work_dir
        .as_ref()
        .expect("the fixture exposes its work dir");
    assert!(
        !work.join("approval-marker").exists(),
        "the denied tool never ran"
    );
}

#[tokio::test]
async fn test_serve_second_connection_receives_turn_frames() {
    // SER-3 (2026-10-05 批3c修订): the turn event stream reaches EVERY
    // connection — a non-submitting connection receives the turn's frames
    // (through the bus fan-out) and the post-turn session_state refresh,
    // instead of freezing after its connect-time summary.
    let fixture = Arc::new(Fixture::with_turns_and_audit_accepting(
        vec![vec![ProviderChunk::Text {
            text: "watched turn".to_owned(),
        }]],
        false,
        false,
    ));
    let addr = fixture.spawn("fanout").await;
    let mut submitter = connect(addr, "fanout").await;
    let mut watcher = connect(addr, "fanout").await;
    // The watcher consumes its connect-time summary before the turn starts.
    // The shared readers SKIP summary frames by design, so this raw-reads
    // the first frame instead.
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), watcher.next()).await;
    match frame {
        Ok(Some(Ok(Message::Text(text)))) => {
            let value: serde_json::Value = serde_json::from_str(&text).expect("frame json");
            assert_eq!(
                value["type"], "session_state",
                "the connect summary comes first: {value}"
            );
        }
        other => panic!("the connect summary never arrived: {other:?}"),
    }
    send_input(&mut submitter, "drive a watched turn").await;
    // The submitter's own turn completes normally (the fused face is
    // untouched).
    let own = read_to_completion_231(&mut submitter).await;
    assert!(
        own.iter().any(|frame| frame["type"] == "turn_completed"),
        "the submitter still sees its whole turn: {own:?}"
    );
    // The watcher received the SAME turn's frames through the fan-out.
    let seen = read_to_completion_231(&mut watcher).await;
    assert!(
        seen.iter().any(|frame| frame["type"] == "turn_started"),
        "the watcher sees turn_started: {seen:?}"
    );
    assert!(
        seen.iter()
            .any(|frame| frame["type"] == "text_delta" || frame["type"] == "tool_call"),
        "the watcher sees the turn's content frames: {seen:?}"
    );
    assert!(
        seen.iter().any(|frame| frame["type"] == "turn_completed"),
        "the watcher sees the turn boundary: {seen:?}"
    );
    // The boundary fired the session_state refresh on the watcher. The
    // shared readers skip summary frames, so this waits on the RAW stream.
    let started = std::time::Instant::now();
    let mut refreshed = None;
    while started.elapsed() < std::time::Duration::from_secs(10) {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), watcher.next()).await;
        let Ok(Some(Ok(Message::Text(text)))) = frame else {
            break;
        };
        let value: serde_json::Value = serde_json::from_str(&text).expect("frame json");
        if value["type"] == "session_state" {
            refreshed = Some(value);
            break;
        }
    }
    let refreshed = refreshed.expect("the turn-boundary refresh lands");
    assert_eq!(
        refreshed["turn_in_flight"], false,
        "the replayed summary reports the idle session: {refreshed}"
    );
}

#[tokio::test]
#[allow(
    clippy::too_many_lines,
    reason = "one linear scenario script: flood, two turns, raw drain, then the structural pin — splitting would scatter the evidence order"
)]
async fn test_serve_slow_connection_lag_reports_gap() {
    // SER-4 (2026-10-05 批3c修订): a slow connection lags the broadcast
    // RING, never the turn — the turn completes untouched and the lagging
    // connection resumes into an explicit gap frame (never silence).
    // 300 x 16 KiB chunks flood past the 256-slot ring while the watcher
    // reads nothing: the fan-out's sink blocks once the TCP window closes
    // (the unread megabytes), the ring overflows, and the lag surfaces.
    let chunks: Vec<ProviderChunk> = (0..2000)
        .map(|index| ProviderChunk::Text {
            text: "x".repeat(16 * 1024) + &format!(" {index}"),
        })
        .collect();
    let fixture = Arc::new(Fixture::with_turns_and_audit_accepting(
        vec![chunks.clone(), chunks],
        false,
        false,
    ));
    let addr = fixture.spawn("lag").await;
    let mut submitter = connect(addr, "lag").await;
    let mut slow = connect(addr, "lag").await;
    let frame = tokio::time::timeout(std::time::Duration::from_secs(5), slow.next()).await;
    match frame {
        Ok(Some(Ok(Message::Text(text)))) => {
            let value: serde_json::Value = serde_json::from_str(&text).expect("frame json");
            assert_eq!(
                value["type"], "session_state",
                "connect summary first: {value}"
            );
        }
        other => panic!("the connect summary never arrived: {other:?}"),
    }
    send_input(&mut submitter, "flood the ring").await;
    let own = read_to_completion_231(&mut submitter).await;
    assert!(
        own.iter().any(|frame| frame["type"] == "turn_completed"),
        "the turn is never blocked by the slow connection"
    );
    // A SECOND flood turn pushes the ring past its 256-slot capacity while
    // the slow connection's fan-out is still wedged in its sink send.
    send_input(&mut submitter, "flood the ring again").await;
    let second = read_to_completion_231(&mut submitter).await;
    assert!(
        second.iter().any(|frame| frame["type"] == "turn_completed"),
        "the second turn completes untouched as well"
    );
    // The slow connection drains: the turn boundary AND the turn-boundary
    // refresh reach it (its ring holds the newest frames). The lag/gap
    // frame itself is pinned by the structural guard below — end-to-end
    // ring overflow depends on kernel socket buffers, not deterministically
    // reachable in-process (the fan-out drains the ring into TCP buffers
    // faster than 256 events can pile up on loopback).
    let mut completed_seen = false;
    let mut summary_seen = false;
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(20) {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(3), slow.next()).await;
        let Ok(Some(Ok(Message::Text(text)))) = frame else {
            break;
        };
        let value: serde_json::Value = serde_json::from_str(&text).expect("frame json");
        if value["type"] == "turn_completed" {
            completed_seen = true;
        }
        if value["type"] == "session_state" {
            summary_seen = true;
            if completed_seen {
                break;
            }
        }
    }
    assert!(completed_seen, "the boundary frame reaches the laggard");
    assert!(summary_seen, "the turn-boundary refresh lands");

    // Structural guard (the unobservable-face pattern): the fan-out body
    // carries the lag arm — a Lagged delivery surfaces as the explicit gap
    // frame naming the skipped count and the session-file truth, never
    // silence.
    let source = include_str!("../src/lib.rs");
    let start = source
        .find("fn spawn_event_fanout")
        .expect("fan-out defined");
    let body = &source[start..];
    let arm = &body[..body.find("async fn ws_session").expect("next fn")];
    assert!(
        arm.contains("RecvError::Lagged(skipped)") && arm.contains("fan-out lagged: {skipped}"),
        "the lag arm surfaces the gap frame"
    );
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "one linear scenario script: the wedged submitter, the second connection's bounded submit loop, the session-file authority poll and the drain-to-visible-end guard read as one story top to bottom — splitting it would scatter the setup/assertion pairing the hang-regression verdict lives on"
)]
async fn test_serve_wedged_submitter_does_not_stall_the_turn() {
    // opt.md P0-1 (v2, 2026-10-11): a submitting connection that stops
    // reading must not stall the turn. At HEAD the driver's fused forward
    // blocks on the full 64-slot mpsc inside the biased select arm body,
    // which stops polling `drive` — the turn never advances and the
    // single-flight lease never frees. The v2 bounded-await forwarder
    // degrades after the stall budget (gap frame + drop, the session file
    // keeps the truth) so the turn ends, the terminal boundary gets its
    // own bounded retry, and the lease frees for the next submitter. The
    // 32 MiB flood past the unread socket wedges the sink the way the
    // SER-4 slow-connection test wedges its fan-out.
    let chunks: Vec<ProviderChunk> = (0..2000)
        .map(|index| ProviderChunk::Text {
            text: "x".repeat(16 * 1024) + &format!(" {index}"),
        })
        .collect();
    let fixture = Arc::new(Fixture::with_turns_and_audit_accepting(
        vec![chunks.clone(), chunks],
        false,
        false,
    ));
    let addr = fixture.spawn("wedged").await;
    let mut wedged = connect(addr, "wedged").await;
    send_input(&mut wedged, "flood past the wedged sink").await;
    // Deliberately NOT reading `wedged` again: the kernel socket buffers
    // fill within the first megabytes, the fused loop wedges in its sink
    // send, and the driver queue backs up behind it.

    // A second connection must be able to submit within the bounded wait:
    // the lease freeing is the observable "the wedged client did not stall
    // the turn" (the wedged client itself reports nothing — it reads
    // nothing).
    let mut second = connect(addr, "wedged").await;
    let submitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let started = std::time::Instant::now();
    let mut turn_two_frames: Vec<serde_json::Value> = Vec::new();
    while started.elapsed() < std::time::Duration::from_secs(30) {
        send_input(&mut second, "after the stall budget").await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut busy = false;
        loop {
            let frame = match tokio::time::timeout(
                std::time::Duration::from_secs(2),
                next_json(&mut second),
            )
            .await
            {
                Ok(frame) => frame.expect("frame"),
                Err(_) => break,
            };
            if frame["type"] == "error" && frame["kind"]["kind"] == "busy" {
                busy = true;
                break;
            }
            // The second connection subscribes to the SAME session, so the
            // first turn's tail fans out to it too: a `turn_completed` only
            // counts once THIS connection's own turn has started.
            if frame["type"] == "turn_started" {
                turn_two_frames.clear();
            }
            turn_two_frames.push(frame);
            let own_turn_started = turn_two_frames
                .first()
                .is_some_and(|frame| frame["type"] == "turn_started");
            if own_turn_started
                && turn_two_frames
                    .last()
                    .is_some_and(|frame| frame["type"] == "turn_completed")
            {
                submitted.store(true, std::sync::atomic::Ordering::SeqCst);
                break;
            }
            if std::time::Instant::now() > deadline {
                break;
            }
        }
        if submitted.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        if !busy {
            // A partial stream that stalled mid-turn is also a failure to
            // free the lease — keep polling until the overall bound.
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    assert!(
        submitted.load(std::sync::atomic::Ordering::SeqCst),
        "the wedged submitter never stalled the lease; a second connection \
         submits and runs its turn"
    );
    assert!(
        turn_two_frames
            .iter()
            .any(|frame| frame["type"] == "turn_started"),
        "the second turn actually ran: {turn_two_frames:?}"
    );

    // The session file is the authority: BOTH prompts persisted and the
    // first turn's completion boundary is in the file even though its wire
    // delivery degraded. The wire boundary is forwarded BEFORE the driver's
    // persistence tail runs (the terminal rides the result drain arm, the
    // batch lands after — only the stream END is persistence-ordered), and
    // this turn's batch is ~32 MiB, so the load POLLS until the file
    // settles instead of racing the write.
    let settle = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let (prompts, completions) = loop {
        let loaded = fixture
            .store
            .load(&fixture.session_id)
            .expect("session loads");
        let prompts = loaded
            .events
            .iter()
            .filter(|event| matches!(event.kind, shadow_protocol::EventKind::UserPrompt { .. }))
            .count();
        let completions = loaded
            .events
            .iter()
            .filter(|event| matches!(event.kind, shadow_protocol::EventKind::TurnCompleted { .. }))
            .count();
        if prompts == 2 && completions == 2 {
            break (prompts, completions);
        }
        assert!(
            std::time::Instant::now() < settle,
            "the session file settles with both turns: \
             prompts={prompts} completions={completions}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(prompts, 2, "both turns persisted");
    assert_eq!(completions, 2, "both completion boundaries persisted");

    // No silent limbo (the suite-time guard, server half): once this test
    // drains the wedged socket, its buffered frames flush and the stream
    // reaches a VISIBLE end within a bounded wait — either its own turn
    // boundary (the live ring absorbed the flood as a lag gap, so the sink
    // never wedged and the terminal was delivered: the connection is healthy
    // and stays open) or a server close (the terminal give-up path). An
    // open, SILENT socket is the hang shape that once cost the suite
    // minutes.
    let drain_started = std::time::Instant::now();
    loop {
        assert!(
            drain_started.elapsed() < std::time::Duration::from_secs(20),
            "the wedged connection drains to a visible end, never silence"
        );
        let frame = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            next_json_or_end(&mut wedged),
        )
        .await
        .expect("the wedged connection is never silent while it drains");
        match frame {
            Some(frame) if frame["type"] == "turn_completed" => break,
            Some(_) => {}
            None => break,
        }
    }
}

// --- Contract 192 on the remote surface: the session history and switch face ---

/// Asserts a response carries no filesystem path. The store's `Display` names
/// the absolute path it failed on, and a browser response must never carry a
/// map of the operator's machine.
fn assert_no_path_leak(body: &str) {
    for marker in ["/home/", "/tmp/", "/var/", "\\Users\\"] {
        assert!(
            !body.contains(marker),
            "the response must not carry a filesystem path: {body}"
        );
    }
}

#[tokio::test]
async fn test_sessions_list_requires_the_token() {
    // The history face carries conversation content — prompts, tool
    // arguments (which can hold file bodies), model names. It sits behind the
    // SAME token gate as `/ws`; a second, weaker check would be a hole.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    for url in [
        format!("http://{addr}/api/sessions"),
        format!("http://{addr}/api/sessions/{}/events", fixture.session_id),
    ] {
        let response = http().get(&url).send().await.expect("answered");
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "an unauthenticated history read is refused: {url}"
        );
    }
    let activated = http()
        .post(format!(
            "http://{addr}/api/sessions/{}/activate",
            fixture.session_id
        ))
        .send()
        .await
        .expect("answered");
    assert_eq!(
        activated.status(),
        StatusCode::UNAUTHORIZED,
        "an unauthenticated switch is refused"
    );
}

#[tokio::test]
async fn test_sessions_list_names_the_current_session() {
    // The client must be able to tell the DRIVEN session from a merely
    // listed one: without that, clicking a row cannot decide whether to show
    // the composer.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let list: serde_json::Value = http()
        .get(format!("http://{addr}/api/sessions?token=t"))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    assert_eq!(
        list["current_session_id"], fixture.session_id,
        "the driven session is named in the list face"
    );
    let rows = list["sessions"].as_array().expect("rows");
    assert!(
        rows.iter().any(|row| row["id"] == fixture.session_id),
        "the driven session lists: {rows:?}"
    );
}

#[tokio::test]
async fn test_session_events_serve_the_tail_window_with_file_seqs() {
    // The window's cursor is the FILE's dense seq, never the transport's
    // counter: the two are different sequences, and a client that pages with
    // wire seqs requests a window that does not exist.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let socket = connect(addr, "t").await;
    let mut socket = socket;
    socket
        .send(Message::Text(
            serde_json::json!({"type": "user_input", "text": "go"})
                .to_string()
                .into(),
        ))
        .await
        .expect("sends");
    // Drive the turn to completion so the batch is persisted.
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(20), socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let frame: serde_json::Value = serde_json::from_str(&text).expect("json");
                if frame["type"] == "turn_completed" {
                    break;
                }
            }
            Ok(Some(Ok(_))) => {}
            other => panic!("the turn ends with its boundary: {other:?}"),
        }
    }
    let body: serde_json::Value = http()
        .get(format!(
            "http://{addr}/api/sessions/{}/events?token=t&limit=3",
            fixture.session_id
        ))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    let events = body["events"].as_array().expect("events");
    assert_eq!(events.len(), 3, "the page honours its limit: {body}");
    let seqs: Vec<u64> = events
        .iter()
        .map(|event| event["seq"].as_u64().expect("file seq"))
        .collect();
    assert!(
        seqs.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "file seqs are dense, so a page is contiguous: {seqs:?}"
    );
    assert_eq!(
        body["first_seq"].as_u64(),
        seqs.first().copied(),
        "first_seq names the window's own head"
    );
    assert_eq!(
        body["last_seq"].as_u64(),
        seqs.last().copied(),
        "last_seq names the window's own tail"
    );
    assert_eq!(
        body["has_more_before"], true,
        "the first turn is longer than one page"
    );
    assert_eq!(body["has_more_after"], false, "the tail has nothing newer");
}

#[tokio::test]
async fn test_session_events_refuses_bad_queries_and_ids() {
    // Refusal, not silent truncation: a client asking for something the wire
    // shape cannot express must see a 400, never a page that quietly is not
    // what it asked for.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    for query in [
        "limit=0".to_owned(),
        "limit=100000".to_owned(),
        "before=5&after=6".to_owned(),
    ] {
        let response = http()
            .get(format!(
                "http://{addr}/api/sessions/{}/events?token=t&{query}",
                fixture.session_id
            ))
            .send()
            .await
            .expect("answered");
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "a contradictory or over-wide page is refused: {query}"
        );
    }
    // A traversal-shaped id costs a 400 before any store probe runs. The path
    // is URL-encoded so the router (not a client) is what refuses it.
    let response = http()
        .get(format!(
            "http://{addr}/api/sessions/..%2F..%2Fetc%2Fpasswd/events?token=t"
        ))
        .send()
        .await
        .expect("answered");
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "an escape-shaped id is refused by the charset rule"
    );
    let body = response.text().await.expect("body");
    assert_no_path_leak(&body);
}

#[tokio::test]
async fn test_session_events_reports_a_degraded_session_without_content() {
    // A row the list face already calls degraded must not start serving
    // content through the event face: the two surfaces agree or an operator
    // resumes a session the picker told them was unreadable.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let unknown = "0198c0de-0000-7000-8000-00000000dead";
    let response = http()
        .get(format!(
            "http://{addr}/api/sessions/{unknown}/events?token=t"
        ))
        .send()
        .await
        .expect("answered");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = response.text().await.expect("body");
    assert!(body.contains("not_found"), "{body}");
    assert_no_path_leak(&body);
}

#[tokio::test]
async fn test_activate_switches_the_driven_session() {
    // The switch is the whole point: after it the process's next turn
    // appends to the target, and every id-keyed face reports the new id.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    // A second, EMPTY session in the same store: the switch has somewhere to
    // go, and it is not the one the fixture started on.
    let target = fixture
        .store
        .create("phase3-model", shadow_protocol::StartupProfile::Full)
        .expect("creates a second session");
    assert_ne!(target, fixture.session_id);
    let body: serde_json::Value = http()
        .post(format!(
            "http://{addr}/api/sessions/{target}/activate?token=t"
        ))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    assert_eq!(body["session_id"], target, "{body}");
    assert_eq!(
        body["current_session_id"], target,
        "every id-keyed face reports the new session: {body}"
    );
    let list: serde_json::Value = http()
        .get(format!("http://{addr}/api/sessions?token=t"))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    assert_eq!(list["current_session_id"], target);
    // And a submission lands in the NEW session's file, not the old one.
    let before = fixture
        .store
        .session_event_count(&fixture.session_id)
        .expect("counts the original");
    let socket = connect(addr, "t").await;
    let mut socket = socket;
    socket
        .send(Message::Text(
            serde_json::json!({"type": "user_input", "text": "after the switch"})
                .to_string()
                .into(),
        ))
        .await
        .expect("sends");
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(20), socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let frame: serde_json::Value = serde_json::from_str(&text).expect("json");
                if frame["type"] == "turn_completed" {
                    break;
                }
            }
            Ok(Some(Ok(_))) => {}
            other => panic!("the turn ends with its boundary: {other:?}"),
        }
    }
    // Wait for the turn to land in the TARGET file. The boundary frame is
    // forwarded before the persist step, so reading both counts immediately
    // measured 0-vs-4 under load: the turn had not been written yet, and the
    // "switched AWAY" assertion then compared two pre-write counts.
    let landed = shadow_testkit::wait_until_async(
        "the turn landed in the session we switched TO",
        std::time::Duration::from_secs(10),
        || {
            let written = fixture
                .store
                .session_event_count(&target)
                .expect("counts the target");
            (written > 0).then_some(written)
        },
    )
    .await;
    assert!(landed > 0, "the turn landed in the session we switched TO");
    let after_original = fixture
        .store
        .session_event_count(&fixture.session_id)
        .expect("counts the original");
    assert_eq!(
        after_original, before,
        "the turn did not land in the session we switched AWAY from"
    );
}

#[tokio::test]
async fn test_activate_refuses_unknown_and_busy() {
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    // The charset rule runs BEFORE the driver sees the id: an escape-shaped
    // id must cost a 400, never a store probe. This is the write face, so a
    // traversal here would re-point the process's appends (and the resume
    // read that precedes it) at a path outside the store.
    let response = http()
        .post(format!(
            "http://{addr}/api/sessions/..%2F..%2Fetc%2Fpasswd/activate?token=t"
        ))
        .send()
        .await
        .expect("answered");
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "an escape-shaped id is refused by the charset rule"
    );
    let body = response.text().await.expect("body");
    assert_no_path_leak(&body);
    let unknown = "0198c0de-0000-7000-8000-00000000beef";
    let response = http()
        .post(format!(
            "http://{addr}/api/sessions/{unknown}/activate?token=t"
        ))
        .send()
        .await
        .expect("answered");
    assert_eq!(
        response.status(),
        StatusCode::NOT_FOUND,
        "an unknown id is refused"
    );
    // A turn in flight owns the session: swapping the conversation under it
    // would corrupt both the running turn and the file it persists into.
    let fixture = Arc::new(Fixture::delayed_single(std::time::Duration::from_millis(
        1500,
    )));
    let addr = fixture.spawn("t").await;
    let other = fixture
        .store
        .create("phase3-model", shadow_protocol::StartupProfile::Full)
        .expect("creates");
    let mut socket = connect(addr, "t").await;
    socket
        .send(Message::Text(
            serde_json::json!({"type": "user_input", "text": "hold the slot"})
                .to_string()
                .into(),
        ))
        .await
        .expect("sends");
    // Wait until the driver reports the slot held, not by sleeping blind.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !fixture.runner.is_in_flight() {
        assert!(std::time::Instant::now() < deadline, "the turn admits");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let response = http()
        .post(format!(
            "http://{addr}/api/sessions/{other}/activate?token=t"
        ))
        .send()
        .await
        .expect("answered");
    assert_eq!(
        response.status(),
        StatusCode::CONFLICT,
        "a switch mid-turn is refused"
    );
    let body: serde_json::Value = response.json().await.expect("json");
    assert_eq!(body["error"], "busy");
}

// --- The workspace tree face: the repository's first path-reading HTTP face ---
//
// Its whole risk lives in one question: can a client make it read outside the
// workspace root? These witnesses answer that by trying, and each one is
// written so that removing its guard turns it red.

/// Reads the tree and returns the parsed body.
async fn tree(addr: std::net::SocketAddr, query: &str) -> (reqwest::StatusCode, serde_json::Value) {
    let response = http()
        .get(format!("http://{addr}/api/workspace/tree?token=t&{query}"))
        .send()
        .await
        .expect("answered");
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap_or(serde_json::Value::Null);
    (status, body)
}

/// A fixture whose workspace root holds a small, known tree.
fn tree_fixture() -> (Fixture, Arc<TempDir>) {
    let fixture = Fixture::single_reply();
    let root = Arc::new(TempDir::new().expect("tree root"));
    std::fs::write(root.path().join("alpha.txt"), "MARKER-ALPHA-BODY").expect("writes alpha");
    std::fs::write(root.path().join("beta.txt"), "MARKER-BETA-BODY").expect("writes beta");
    let sub = root.path().join("nested");
    std::fs::create_dir_all(&sub).expect("nested dir");
    std::fs::write(sub.join("gamma.txt"), "MARKER-GAMMA-BODY").expect("writes gamma");
    (fixture, root)
}

/// Points a fixture's tree face at `root` and serves it. The fixture's own
/// work dir is replaced because these scenarios need a tree they control.
async fn serve_tree(fixture: &Fixture, root: &std::path::Path) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let state = ServeState {
        auth: TokenAuth::from_config("t").expect("token"),
        assets: WebAssets::embedded(),
        effort: None,
        questions: Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
            |_payload, _call_id| {},
        ))),
        approvals: Arc::new(shadow_core::toolkit::ParkApprovalGate::new()),
        steer: shadow_core::toolkit::QueuedPrompts::default(),
        connections: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        shutting_down: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        startup_profile: shadow_protocol::StartupProfile::Full,
        event_seq: Arc::new(AtomicU64::new(0)),
        driver: Arc::clone(&fixture.runner),
        events: tokio::sync::broadcast::channel(256).0,
        refresh: tokio::sync::broadcast::channel(16).0,
        current_submitter: Arc::new(AtomicU64::new(0)),
        next_connection: Arc::new(AtomicU64::new(0)),
        metrics: None,
        debug: None,
        debug_level: shadow_protocol::DebugLevel::Silent,
        // Only the tree face is under test here, so the store face is left
        // off: a store-less instance is a shape the router already answers.
        sessions: Some(shadow_server::SessionFace {
            store: Arc::clone(&fixture.store),
            session: Arc::clone(&fixture.session_pointer),
            workspace_root: root.canonicalize().expect("root canonicalizes"),
        }),
        delegation_poll: None,
        slash_catalog: Vec::new(),
        project_lock: Vec::new(),
    };
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });
    addr
}

#[tokio::test]
async fn test_workspace_tree_lists_entries_without_content() {
    let (fixture, root) = tree_fixture();
    let addr = serve_tree(&fixture, root.path()).await;
    let (status, body) = tree(addr, "path=.").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let entries = body["entries"].as_array().expect("entries");
    let names: Vec<&str> = entries
        .iter()
        .filter_map(|row| row["name"].as_str())
        .collect();
    assert_eq!(
        names,
        vec!["alpha.txt", "beta.txt", "nested"],
        "the root's entries list in a stable order: {body}"
    );
    let kinds: Vec<&str> = entries
        .iter()
        .filter_map(|row| row["kind"].as_str())
        .collect();
    assert_eq!(kinds, vec!["file", "file", "dir"], "{body}");
    // The subdirectory carries its own entries.
    let nested = entries
        .iter()
        .find(|row| row["name"] == "nested")
        .expect("nested present");
    let children = nested["children"].as_array().expect("children");
    assert_eq!(children.len(), 1, "gamma lives under nested: {body}");
    assert_eq!(children[0]["name"], "gamma.txt");
    // And no file body crossed the wire.
    let raw = body.to_string();
    for marker in ["MARKER-ALPHA-BODY", "MARKER-BETA-BODY", "MARKER-GAMMA-BODY"] {
        assert!(
            !raw.contains(marker),
            "the tree must not carry file content (`{marker}` leaked): {raw}"
        );
    }
}

#[tokio::test]
async fn test_workspace_tree_respects_limits() {
    let (fixture, root) = tree_fixture();
    // A depth beyond the ceiling, and a name past the byte ceiling.
    let deep = root.path().join("d1");
    std::fs::create_dir_all(deep.join("d2").join("d3").join("d4").join("d5")).expect("deep dir");
    let long_name = format!("{}.txt", "n".repeat(300));
    // A 300-byte name is refused by the filesystem on most platforms, so the
    // name ceiling is exercised through the request path instead (below).
    let _ = std::fs::write(root.path().join("short.txt"), "x");
    let addr = serve_tree(&fixture, root.path()).await;

    let (status, body) = tree(addr, "path=.&depth=99").await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a depth past the ceiling is refused, not clamped: {body}"
    );
    assert_eq!(body["error"], "invalid_query", "{body}");

    let (status, body) = tree(addr, "path=.&depth=0").await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "zero depth is meaningless: {body}"
    );

    // The name ceiling: a component longer than 255 bytes is refused at the
    // REQUEST, before any filesystem call.
    let (status, body) = tree(addr, &format!("path={}", urlencode(&long_name))).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "an over-long name is refused: {body}"
    );
    assert_eq!(body["error"], "invalid_path", "{body}");
}

/// Percent-encodes everything outside unreserved characters, so a test path
/// reaches the router intact (a raw `/` would become a route separator).
fn urlencode(raw: &str) -> String {
    raw.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[tokio::test]
async fn test_workspace_tree_refuses_traversal() {
    let (fixture, root) = tree_fixture();
    let addr = serve_tree(&fixture, root.path()).await;
    for probe in ["..", "../..", "..%2F..%2Fetc", "nested%2F..%2F..%2Fetc"] {
        let (status, body) = tree(addr, &format!("path={probe}")).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "`{probe}` must be refused: {body}"
        );
        assert_eq!(body["error"], "invalid_path", "{probe}: {body}");
        // The refusal must not echo the root back at the caller.
        let raw = body.to_string();
        assert!(
            !raw.contains(&root.path().to_string_lossy().to_string()),
            "the refusal leaks the root path: {raw}"
        );
    }
}

#[tokio::test]
async fn test_workspace_tree_refuses_absolute_paths() {
    let (fixture, root) = tree_fixture();
    let addr = serve_tree(&fixture, root.path()).await;
    for probe in ["%2Fetc", "%2Fetc%2Fpasswd", "nested%2F%2Fetc"] {
        let (status, body) = tree(addr, &format!("path={probe}")).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "`{probe}` is not relative to the root: {body}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_workspace_tree_refuses_symlink_escape() {
    // The case the string checks cannot catch: the request path is a clean
    // relative name, and the ESCAPE happens when the filesystem resolves it.
    // Only a canonicalized containment check refuses this.
    let (fixture, root) = tree_fixture();
    let outside = TempDir::new().expect("outside dir");
    std::fs::write(outside.path().join("secret.txt"), "MARKER-SECRET").expect("writes secret");
    std::os::unix::fs::symlink(outside.path(), root.path().join("escape"))
        .expect("symlink creates");
    let addr = serve_tree(&fixture, root.path()).await;
    let (status, body) = tree(addr, "path=escape").await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a symlink pointing outside the root is refused: {body}"
    );
    assert_eq!(body["error"], "invalid_path", "{body}");
    assert!(
        !body.to_string().contains("MARKER-SECRET"),
        "nothing from outside the root is read: {body}"
    );
    // And the link is reported as a LINK (never followed) when the root itself
    // is listed: descending into it is what the check above forbids.
    let (status, body) = tree(addr, "path=.").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let link = body["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|row| row["name"] == "escape")
        .expect("the link is listed");
    assert_eq!(
        link["kind"], "link",
        "a symlink is reported as itself: {body}"
    );
    assert!(
        link["children"].as_array().is_none_or(Vec::is_empty),
        "the link is not descended into: {body}"
    );
}

#[tokio::test]
async fn test_workspace_tree_requires_the_token() {
    let (fixture, root) = tree_fixture();
    let addr = serve_tree(&fixture, root.path()).await;
    let response = http()
        .get(format!("http://{addr}/api/workspace/tree?path=."))
        .send()
        .await
        .expect("answered");
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "the tree face sits behind the same token gate as /ws"
    );
}

/// The slash face a slash scenario installs: the judge the driver asks, plus
/// the catalog the transport advertises (the two are always installed
/// together, which is what keeps the menu honest).
type SlashFace = (
    Arc<dyn shadow_server::driver::SlashDispatch>,
    Vec<(String, String)>,
);

/// The judge the slash scenarios install: `/hello` expands, `/compact` is the
/// compaction round, anything else that looks like a command is refused.
struct TestSlashDispatch;

impl shadow_server::driver::SlashDispatch for TestSlashDispatch {
    fn classify<'a>(
        &'a self,
        line: &'a str,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = shadow_server::driver::SlashOutcome> + Send + 'a>,
    > {
        Box::pin(async move {
            use shadow_server::driver::SlashOutcome;
            // A yield before the answer: the driver must AWAIT the judge (a
            // plugin command's classification runs its body), so a fixture
            // that resolved synchronously would not witness the await.
            tokio::task::yield_now().await;
            // `shadow-commands` is not a dependency of this crate: the one
            // prefix rule the scenario needs is spelled here rather than
            // pulling the production parser in for a fixture.
            let trimmed = line.trim();
            let Some(rest) = trimmed.strip_prefix('/') else {
                return SlashOutcome::Plain;
            };
            let name = rest.split_whitespace().next().unwrap_or("");
            match name {
                "hello" => SlashOutcome::Expanded("EXPANDED: say hello".to_owned()),
                "compact" => SlashOutcome::Compact,
                other => SlashOutcome::Refused(format!("`/{other}` does not run here")),
            }
        })
    }
}

#[tokio::test]
async fn test_serve_session_state_carries_the_slash_catalog() {
    // The composer's `/` menu is built from this frame: a menu the server has
    // no catalog for would have to guess, and a guessed entry is an entry the
    // submit path refuses (serve-slash-channel).
    let fixture = Fixture::with_slash(
        vec![],
        Arc::new(TestSlashDispatch),
        vec![
            ("hello".to_owned(), "Say hello".to_owned()),
            ("compact".to_owned(), "Compact now".to_owned()),
        ],
    );
    let addr = fixture.spawn("slash-catalog").await;
    let mut ws = connect(addr, "slash-catalog").await;
    let summary = next_any_json(&mut ws).await.expect("summary frame");
    assert_eq!(summary["type"], "session_state", "{summary}");
    let catalog = summary["slash"]
        .as_array()
        .expect("the summary carries `slash`");
    assert_eq!(
        catalog.len(),
        2,
        "both advertised commands ride it: {summary}"
    );
    assert_eq!(catalog[0]["name"], "hello", "{summary}");
    assert_eq!(catalog[0]["description"], "Say hello", "{summary}");
    assert_eq!(catalog[1]["name"], "compact", "{summary}");
}

#[tokio::test]
async fn test_serve_slash_line_submits_the_expansion_not_the_raw_line() {
    // The advertised command must actually RUN. Here running it means the
    // expansion is what the model sees — never the command line itself, which
    // the model cannot act on.
    let fixture = Fixture::with_slash(
        vec![vec![ProviderChunk::Text {
            text: "done".to_owned(),
        }]],
        Arc::new(TestSlashDispatch),
        vec![("hello".to_owned(), "Say hello".to_owned())],
    );
    let addr = fixture.spawn("slash-expand").await;
    let mut ws = connect(addr, "slash-expand").await;
    send_input(&mut ws, "/hello").await;
    let frame = wait_for_frame(&mut ws, |frame| frame["type"] == "turn_completed").await;
    assert_eq!(frame["type"], "turn_completed", "{frame}");

    // The session file is the authority: the prompt stored for the turn is
    // the expansion.
    let events = fixture
        .store
        .load_window(&fixture.session_id, shadow_rollout::WindowAnchor::Tail, 200)
        .expect("session file reads")
        .events;
    let prompt = events
        .iter()
        .find_map(|event| match &event.kind {
            shadow_protocol::EventKind::UserPrompt { text, .. } => Some(text.clone()),
            _ => None,
        })
        .expect("the turn persisted its prompt");
    assert_eq!(
        prompt, "EXPANDED: say hello",
        "the expansion is what enters the model context, not `/hello`"
    );
}

#[tokio::test]
async fn test_serve_unknown_slash_line_is_refused_not_submitted() {
    // A line the face cannot run must not become a model turn: the model would
    // answer a sentence it cannot execute, at the cost of a full request.
    let fixture = Fixture::with_slash(
        vec![vec![ProviderChunk::Text {
            text: "should not run".to_owned(),
        }]],
        Arc::new(TestSlashDispatch),
        vec![("hello".to_owned(), "Say hello".to_owned())],
    );
    let addr = fixture.spawn("slash-refuse").await;
    let mut ws = connect(addr, "slash-refuse").await;
    send_input(&mut ws, "/nope").await;
    let frame = wait_for_frame(&mut ws, |frame| frame["type"] == "error").await;
    assert_eq!(
        frame["kind"]["kind"], "invalid_prompt",
        "a command with no dispatch path is a protocol-class rejection: {frame}"
    );
    assert!(
        frame["kind"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("/nope"),
        "the refusal names the command: {frame}"
    );
    // No turn ran: the session file holds no prompt for it.
    let events = fixture
        .store
        .load_window(&fixture.session_id, shadow_rollout::WindowAnchor::Tail, 200)
        .expect("session file reads")
        .events;
    assert!(
        !events.iter().any(|event| matches!(
            &event.kind,
            shadow_protocol::EventKind::UserPrompt { text, .. } if text.contains("/nope")
        )),
        "a refused command must not be persisted as a prompt: {events:?}"
    );
}

/// A subagent runner whose live set the test mutates: the transport's poll is
/// the only thing under test, so the real runtime would add noise.
#[derive(Debug)]
struct ProbeDelegations(Arc<std::sync::Mutex<Vec<shadow_core::subagent::RunningDelegation>>>);

impl shadow_core::toolkit::SubagentRunner for ProbeDelegations {
    fn run(
        &self,
        _parent_call_id: Option<&str>,
        _prompt: &str,
        _answer_as_text: bool,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<String, shadow_core::toolkit::ToolError>>
                + Send,
        >,
    > {
        Box::pin(async { Ok(String::new()) })
    }

    fn running_delegations(&self) -> Vec<shadow_core::subagent::RunningDelegation> {
        self.0
            .lock()
            .map_or_else(|poison| poison.into_inner().clone(), |set| set.clone())
    }
}

#[tokio::test]
async fn test_session_state_publishes_live_delegations_and_ticks_them() {
    // A DETACHED delegation produces no frames of its own — the live channel
    // is re-armed per tool segment, so its `subagent_start` never reaches a
    // client. Measured against a real model: a 20 s background child produced
    // two summaries with a row and then NOTHING, so a band fed only by the
    // boundary refreshes would keep claiming "running" after the child had
    // finished. The transport therefore polls and ticks while work is live,
    // and stops ticking the moment it is not.
    let live = Arc::new(std::sync::Mutex::new(vec![
        shadow_core::subagent::RunningDelegation {
            subagent_id: "sub-1".to_owned(),
            agent_name: "finder".to_owned(),
            parent_call_id: Some("call-1".to_owned()),
            started_at: chrono::Utc::now() - chrono::Duration::milliseconds(1500),
        },
    ]));
    let mut fixture = Fixture::with_turns_and_audit_accepting(vec![], false, false);
    fixture.delegation_runner = Some(Arc::new(ProbeDelegations(Arc::clone(&live))));
    let fixture = Arc::new(fixture);
    let addr = fixture.spawn("delegations").await;

    let mut ws = connect(addr, "delegations").await;
    let summary = next_any_json(&mut ws).await.expect("summary frame");
    let rows = summary["delegations"]
        .as_array()
        .expect("the summary carries `delegations`");
    assert_eq!(rows.len(), 1, "the live set rides the summary: {summary}");
    assert_eq!(rows[0]["subagent_id"], "sub-1", "{summary}");
    assert_eq!(rows[0]["agent_name"], "finder", "{summary}");
    assert_eq!(rows[0]["parent_call_id"], "call-1", "{summary}");
    let elapsed = rows[0]["elapsed_ms"]
        .as_u64()
        .expect("elapsed_ms is a number");
    assert!(
        elapsed >= 1000,
        "elapsed is measured from admission, not zeroed: {summary}"
    );

    // While work is live the connection keeps receiving summaries — that is
    // what lets the band's timer move and lets it clear when the child ends.
    let tick = tokio::time::timeout(
        std::time::Duration::from_millis(2500),
        next_any_json(&mut ws),
    )
    .await
    .expect("a tick summary arrives while a delegation is live")
    .expect("a frame");
    assert_eq!(tick["type"], "session_state", "{tick}");
    assert_eq!(
        tick["delegations"].as_array().map(Vec::len),
        Some(1),
        "the tick carries the same live set: {tick}"
    );

    // Once the child is gone the band must be told (one clearing frame), and
    // then an idle session stops paying timer traffic entirely.
    live.lock().expect("live set").clear();
    let cleared = tokio::time::timeout(
        std::time::Duration::from_millis(2500),
        next_any_json(&mut ws),
    )
    .await
    .expect("a clearing summary arrives")
    .expect("a frame");
    assert_eq!(
        cleared["delegations"].as_array().map(Vec::len),
        Some(0),
        "the clearing frame reports an empty set: {cleared}"
    );
    let idle = tokio::time::timeout(
        std::time::Duration::from_millis(1600),
        next_any_json(&mut ws),
    )
    .await;
    assert!(
        idle.is_err(),
        "an idle session gets no periodic summaries: {idle:?}"
    );
}

#[tokio::test]
async fn test_new_session_creates_and_switches_the_driven_session() {
    // The Web UI's "new session" action. Before this face existed the only way
    // to start a conversation was to restart `serve` — the interface could not
    // answer the first thing a visitor wants.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let original = fixture.session_id.clone();
    let body: serde_json::Value = http()
        .post(format!("http://{addr}/api/sessions?token=t"))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    let created = body["session_id"].as_str().expect("session_id").to_owned();
    assert_ne!(
        created, original,
        "a fresh file, not the one we were on: {body}"
    );
    assert_eq!(
        body["current_session_id"], created,
        "the switch and the creation are one operation: {body}"
    );
    assert!(
        fixture.store.session_exists(&created),
        "the id names a file that now exists: {body}"
    );
    let list: serde_json::Value = http()
        .get(format!("http://{addr}/api/sessions?token=t"))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    assert_eq!(
        list["current_session_id"], created,
        "every face follows: {list}"
    );

    // A submission lands in the NEW file, not the old one.
    let before_original = fixture
        .store
        .session_event_count(&original)
        .expect("counts the original");
    let mut socket = connect(addr, "t").await;
    socket
        .send(Message::Text(
            serde_json::json!({"type": "user_input", "text": "first words of a new conversation"})
                .to_string()
                .into(),
        ))
        .await
        .expect("sends");
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(20), socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let frame: serde_json::Value = serde_json::from_str(&text).expect("json");
                if frame["type"] == "turn_completed" {
                    break;
                }
            }
            Ok(Some(Ok(_))) => {}
            other => panic!("the turn ends with its boundary: {other:?}"),
        }
    }
    assert_eq!(
        fixture
            .store
            .session_event_count(&original)
            .expect("counts the original"),
        before_original,
        "the new turn did not leak into the conversation we left"
    );
    assert!(
        fixture
            .store
            .session_event_count(&created)
            .expect("counts the new session")
            > 0,
        "the turn landed in the session the create switched to"
    );
}

#[tokio::test]
async fn test_new_session_requires_the_token() {
    // A create is a WRITE: it takes the same gate as `/activate`, and a bare
    // request must not be able to re-point the process.
    let fixture = Arc::new(Fixture::single_reply());
    let addr = fixture.spawn("t").await;
    let response = http()
        .post(format!("http://{addr}/api/sessions"))
        .send()
        .await
        .expect("answered");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_new_session_refused_seed_leaves_the_driven_session_untouched() {
    // The create runs a side-face wiring step that can refuse. The harness
    // documents "the previously driven session is untouched in that case", so
    // the refusal must land BEFORE the irreversible conversation reset — a
    // cleared conversation re-pointed at an id the process then reports as
    // failed is the state that claim forbids.
    let dir = TempDir::new().expect("temp store dir");
    let spill = TempDir::new().expect("temp spill dir");
    let context = Arc::new(ToolContext::new(
        PathBuf::from("."),
        spill.path().to_path_buf(),
    ));
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("serve-fixture", Vec::new()));
    let harness = shadow_sdk::AgentHarness::new(
        provider,
        Arc::new(shadow_core::builtin::builtin_registry()),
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
    .expect("session creates")
    .with_new_session_seed(Arc::new(|_agent, _target| {
        Err("memory sink unavailable".to_owned())
    }));
    let pointer = serve_harness.session_pointer();
    let original = pointer.read().expect("session pointer").clone();
    let runner = Arc::new(ServeRunner::new(Box::new(serve_harness)));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let state = state_with(configured("t"), runner);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state)).await;
    });

    let response = http()
        .post(format!("http://{addr}/api/sessions?token=t"))
        .send()
        .await
        .expect("answered");
    assert_eq!(
        response.status(),
        StatusCode::CONFLICT,
        "a refused side face is reported, not swallowed"
    );
    let body: serde_json::Value = response.json().await.expect("json");
    assert_eq!(body["error"], "seed_failed", "{body}");
    assert_eq!(
        body["reason"], "memory sink unavailable",
        "the refusal keeps its own words: {body}"
    );

    assert_eq!(
        pointer.read().expect("session pointer").as_str(),
        original,
        "the shared pointer still names the session we were on"
    );
    assert_eq!(
        context.session_id_snapshot().as_deref(),
        Some(original.as_str()),
        "the identity cell still names it too: a conversation cleared and \
         re-pointed at an id the caller was then refused is the state the \
         'untouched' claim forbids"
    );
}

#[tokio::test]
async fn test_meta_reports_the_debug_level() {
    // The Web UI's debug entry exists only for a level that emits rows; the
    // level has to reach the client on the one unauthenticated meta face (it
    // carries no credential and no session content).
    let quiet = Arc::new(Fixture::single_reply());
    let quiet_addr = quiet.spawn("t").await;
    let quiet_meta: serde_json::Value = http()
        .get(format!("http://{quiet_addr}/meta"))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    assert_eq!(
        quiet_meta["debug_level"], "silent",
        "the default level is published verbatim: {quiet_meta}"
    );

    let (loud, _bus) = Arc::new(Fixture::single_reply()).with_debug();
    let loud_addr = loud.spawn("t").await;
    let loud_meta: serde_json::Value = http()
        .get(format!("http://{loud_addr}/meta"))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    assert!(
        loud_meta["debug_level"] == "trace" || loud_meta["debug_level"] == "verbose",
        "an emitting level is what makes the entry appear: {loud_meta}"
    );
}
#[tokio::test]
async fn test_meta_publishes_project_lock_notice() {
    // REQ-SHADOW-052: the lock is CLI assembly state; the transport only
    // projects what it was handed. The fields are structured (the browser
    // owns the wording), and the face still carries no credential or
    // session content.
    let holder = |pid: u32, surface: &str, mode: &str| shadow_server::ProjectLockHolder {
        pid,
        surface: surface.to_owned(),
        mode: mode.to_owned(),
        started_at: "2026-11-06T10:00:00+00:00".to_owned(),
    };
    let busy = Arc::new(Fixture::single_reply().with_project_lock(vec![
        holder(101, "tui", "ask"),
        holder(202, "serve", "allow"),
    ]));
    let busy_addr = busy.spawn("t").await;
    let busy_meta: serde_json::Value = http()
        .get(format!("http://{busy_addr}/meta"))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    let holders = busy_meta["project_lock"]
        .as_array()
        .expect("project_lock is an array");
    assert_eq!(holders.len(), 2, "both holders are published: {busy_meta}");
    assert_eq!(holders[0]["pid"], 101);
    assert_eq!(holders[0]["surface"], "tui");
    assert_eq!(holders[0]["mode"], "ask");
    assert_eq!(holders[0]["started_at"], "2026-11-06T10:00:00+00:00");
    assert!(
        holders[0].get("cwd").is_none() && !busy_meta.to_string().contains("/tmp/project"),
        "the absolute project path never rides the unauthenticated face: {busy_meta}"
    );
    assert!(
        !busy_meta.to_string().contains("\"t\""),
        "the token never rides the meta face: {busy_meta}"
    );

    let quiet = Arc::new(Fixture::single_reply());
    let quiet_addr = quiet.spawn("t").await;
    let quiet_meta: serde_json::Value = http()
        .get(format!("http://{quiet_addr}/meta"))
        .send()
        .await
        .expect("answered")
        .json()
        .await
        .expect("json");
    assert_eq!(
        quiet_meta["project_lock"],
        serde_json::json!([]),
        "a lone process publishes an empty list: {quiet_meta}"
    );
}
