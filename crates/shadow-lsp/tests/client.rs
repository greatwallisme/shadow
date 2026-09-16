//! Integration tests: the shadow-lsp client over the JSON-scripted mock
//! server binary and in-memory duplex pipes (contract 202).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::future::join_all;
use serde_json::{Value, json};
use shadow_lsp::{
    ClientState, Connection, ConnectionState, FrameDecoder, LspClient, LspClientConfig, LspError,
    Position, PublishDiagnostics, encode_frame,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
use tokio::sync::mpsc::UnboundedReceiver;

/// The mock server binary path (cargo builds it for this test target).
fn mock_bin() -> &'static str {
    env!("CARGO_BIN_EXE_shadow-lsp-mock")
}

/// Writes a mock script into `dir` and returns its path.
fn write_script(dir: &tempfile::TempDir, script: &Value) -> std::path::PathBuf {
    let path = dir.path().join("script.json");
    std::fs::write(
        &path,
        serde_json::to_string_pretty(script).expect("script serializes"),
    )
    .expect("script writes");
    path
}

/// Builds a client config driving the mock binary with `script`; the method
/// log path is appended to the script and returned alongside.
fn mock_config(dir: &tempfile::TempDir, script: Value) -> (LspClientConfig, std::path::PathBuf) {
    let log = dir.path().join("methods.log");
    let mut script = script;
    script["log"] = json!(log);
    let script_path = write_script(dir, &script);
    let mut config = LspClientConfig::new(
        "mock",
        vec![
            mock_bin().to_owned(),
            script_path.to_string_lossy().into_owned(),
        ],
    );
    config.startup_timeout = Duration::from_secs(5);
    config.request_timeout = Duration::from_secs(5);
    config.shutdown_timeout = Duration::from_secs(2);
    config.retry_base_delay = Duration::from_millis(1);
    (config, log)
}

/// Reads the mock's method log (one method per line).
fn read_log(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .expect("log readable")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Polls `condition` every 10ms for up to 2s.
async fn wait_for(condition: impl Fn() -> bool) -> bool {
    for _ in 0..200 {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// The server end of an in-memory pipe pair (the test plays the server).
/// The decoder persists across reads so coalesced frames are never lost.
struct ServerEnd {
    reader: DuplexStream,
    writer: DuplexStream,
    decoder: FrameDecoder,
}

impl ServerEnd {
    /// Reads one inbound frame body as JSON.
    async fn read_message(&mut self) -> Value {
        if let Ok(Some(body)) = self.decoder.next_frame() {
            return serde_json::from_slice(&body).expect("client frame is json");
        }
        let mut chunk = [0_u8; 4096];
        loop {
            let read = self.reader.read(&mut chunk).await.expect("pipe readable");
            assert!(read > 0, "client closed the stream unexpectedly");
            self.decoder.feed(&chunk[..read]);
            if let Ok(Some(body)) = self.decoder.next_frame() {
                return serde_json::from_slice(&body).expect("client frame is json");
            }
        }
    }

    /// Writes one outbound frame.
    async fn write_message(&mut self, value: Value) {
        let body = serde_json::to_vec(&value).expect("serializes");
        self.writer
            .write_all(&encode_frame(&body))
            .await
            .expect("pipe writable");
        self.writer.flush().await.expect("pipe flushable");
    }

    /// Answers the pending request `id` with a result.
    async fn respond(&mut self, id: u64, result: Value) {
        self.write_message(json!({"jsonrpc": "2.0", "id": id, "result": result}))
            .await;
    }

    /// Pushes a server-to-client notification.
    async fn push_notification(&mut self, method: &str, params: Value) {
        self.write_message(json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await;
    }
}

/// Builds an initialized client over an in-memory pipe pair: the initialize
/// handshake completes eagerly here so every test starts from an initialized
/// client (the B8 gate refuses protocol operations before it).
async fn in_memory_client_with_timeout(request_timeout: Duration) -> (Arc<LspClient>, ServerEnd) {
    let (client_writer, server_reader) = tokio::io::duplex(65_536);
    let (server_writer, client_reader) = tokio::io::duplex(65_536);
    let conn = Connection::from_io("mem", client_reader, client_writer);
    let mut config = LspClientConfig::new("mem", Vec::new());
    config.request_timeout = request_timeout;
    config.retry_base_delay = Duration::from_millis(1);
    let client = Arc::new(LspClient::over_connection(conn, &config));
    let mut server = ServerEnd {
        reader: server_reader,
        writer: server_writer,
        decoder: FrameDecoder::new(),
    };
    // The real handshake runs on its own task (initialize awaits its
    // response) while this task plays the server: answer `initialize`, then
    // drain the `initialized` notification. Only `initialize()` sets the
    // client's initialized flag, so the manual dance alone would leave the
    // B8 gate closed.
    let handshake = tokio::spawn({
        let client = Arc::clone(&client);
        let config = config.clone();
        async move { client.initialize(&config).await }
    });
    let initialize = server.read_message().await;
    assert_eq!(
        initialize["method"], "initialize",
        "the handshake opens the session"
    );
    server
        .respond(
            initialize["id"].as_u64().expect("numeric id"),
            json!({"capabilities": {}}),
        )
        .await;
    let initialized = server.read_message().await;
    assert_eq!(initialized["method"], "initialized");
    handshake
        .await
        .expect("handshake task joins")
        .expect("in-memory handshake succeeds");
    (client, server)
}

/// The default in-memory pair (500ms per-request budget).
async fn in_memory_client() -> (Arc<LspClient>, ServerEnd) {
    in_memory_client_with_timeout(Duration::from_millis(500)).await
}

/// A raw connection over an in-memory pair (connection-face tests: the
/// server-request handler, the shutdown gate, the id normalization).
fn in_memory_connection() -> (Arc<Connection>, ServerEnd) {
    let (client_writer, server_reader) = tokio::io::duplex(65_536);
    let (server_writer, client_reader) = tokio::io::duplex(65_536);
    let conn = Arc::new(Connection::from_io("mem", client_reader, client_writer));
    let server = ServerEnd {
        reader: server_reader,
        writer: server_writer,
        decoder: FrameDecoder::new(),
    };
    (conn, server)
}

/// A diagnostics-callback capture channel (async receiver: a blocking recv
/// would stall the single-threaded runtime and starve the read loop).
fn diagnostics_capture() -> (
    UnboundedReceiver<PublishDiagnostics>,
    Box<dyn Fn(PublishDiagnostics) + Send>,
) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let callback: Box<dyn Fn(PublishDiagnostics) + Send> = Box::new(move |notification| {
        let _ = sender.send(notification);
    });
    (receiver, callback)
}

const DOC_URI: &str = "file:///tmp/crate/src/main.rs";

fn range_json(line: u32, start: u32, end: u32) -> Value {
    json!({
        "start": {"line": line, "character": start},
        "end": {"line": line, "character": end}
    })
}

// ---------- mock-server process tests ----------

#[tokio::test]
async fn test_lsp_initialize_handshake_declares_capabilities() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut config, log) = mock_config(&dir, json!({"echo_initialize_params": true}));
    config.initialization_options = Some(json!({"customOption": {"depth": 3}}));
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    let result = client
        .server_initialize_result()
        .expect("initialize result kept");
    let params = &result["params"];
    assert_eq!(params["clientInfo"]["name"], "shadow");
    assert_eq!(
        params["processId"].as_u64(),
        Some(u64::from(std::process::id()))
    );
    let root = params["rootUri"].as_str().expect("rootUri is a string");
    // The oracle is the INVERSE transform, not a copied formula (review
    // round E1): decode the wire URI back to a path and compare — this
    // holds on every platform, where the old
    // `format!("file://{}", cwd)` oracle codified the implementation's
    // Linux branch and could never catch a Windows backslash regression.
    assert_eq!(
        shadow_protocol::uri::file_path(root).as_ref(),
        std::env::current_dir()
            .expect("cwd")
            .to_string_lossy()
            .as_ref()
    );
    assert_eq!(
        params["initializationOptions"],
        json!({"customOption": {"depth": 3}})
    );
    assert_eq!(
        params["capabilities"]["general"]["positionEncodings"],
        json!(["utf-16"])
    );
    assert!(
        params["capabilities"].get("workspace").is_none(),
        "workspace.configuration stays undeclared without settings"
    );
    client.stop().await;
    assert_eq!(
        read_log(&log),
        ["initialize", "initialized", "shutdown", "exit"]
    );

    // With settings configured, workspace.configuration IS declared.
    let dir2 = tempfile::tempdir().expect("tempdir");
    let (mut config2, _log2) = mock_config(&dir2, json!({"echo_initialize_params": true}));
    config2.settings = Some(json!({"rust-analyzer": {"check": {"command": "clippy"}}}));
    let client2 = LspClient::connect(&config2)
        .await
        .expect("handshake succeeds");
    let result2 = client2
        .server_initialize_result()
        .expect("initialize result kept");
    assert_eq!(
        result2["params"]["capabilities"]["workspace"]["configuration"],
        json!(true)
    );
    client2.stop().await;
}

#[tokio::test]
async fn test_lsp_handshake_timeout_is_handshake_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut config, _log) = mock_config(&dir, json!({"silent": true}));
    config.startup_timeout = Duration::from_millis(150);
    let conn = Connection::spawn(&config.name, &config.command, &config.env).expect("mock spawns");
    let client = LspClient::over_connection(conn, &config);
    let error = client
        .initialize(&config)
        .await
        .expect_err("handshake times out");
    assert!(
        matches!(error, LspError::Handshake { .. }),
        "timeout classifies as Handshake: {error}"
    );
    assert!(error.to_string().contains("timed out"), "{error}");
    client.kill_and_reap().await;
    assert!(client.child_exited(), "the unresponsive child was reaped");
}

#[tokio::test]
async fn test_lsp_nine_operations_map_to_methods() {
    let item_range = range_json(0, 0, 9);
    let item = json!({
        "name": "target_fn",
        "kind": 12,
        "uri": DOC_URI,
        "range": item_range,
        "selectionRange": item_range
    });
    let script = json!({
        "request_rules": [
            {"method": "textDocument/prepareCallHierarchy", "result": [item]},
            {"method": "callHierarchy/incomingCalls", "result": []},
            {"method": "callHierarchy/outgoingCalls", "result": []}
        ]
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_config(&dir, script);
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    let position = Position::one_based(1, 1).expect("valid position");
    client
        .definition(DOC_URI, position)
        .await
        .expect("definition");
    client
        .references(DOC_URI, position)
        .await
        .expect("references");
    client.hover(DOC_URI, position).await.expect("hover");
    client
        .document_symbols(DOC_URI)
        .await
        .expect("documentSymbol");
    client
        .workspace_symbols("target")
        .await
        .expect("workspaceSymbol");
    client
        .implementation(DOC_URI, position)
        .await
        .expect("implementation");
    client
        .prepare_call_hierarchy(DOC_URI, position)
        .await
        .expect("prepareCallHierarchy");
    client
        .incoming_calls(DOC_URI, position)
        .await
        .expect("incomingCalls");
    client
        .outgoing_calls(DOC_URI, position)
        .await
        .expect("outgoingCalls");
    client.stop().await;
    assert_eq!(
        read_log(&log),
        [
            "initialize",
            "initialized",
            "textDocument/definition",
            "textDocument/references",
            "textDocument/hover",
            "textDocument/documentSymbol",
            "workspace/symbol",
            "textDocument/implementation",
            "textDocument/prepareCallHierarchy",
            "textDocument/prepareCallHierarchy",
            "callHierarchy/incomingCalls",
            "textDocument/prepareCallHierarchy",
            "callHierarchy/outgoingCalls",
            "shutdown",
            "exit",
        ]
    );
}

#[tokio::test]
async fn test_lsp_content_modified_retry_succeeds() {
    // The success rule exists so the third attempt returns a REAL payload
    // (review round E3: without it the mock's Null echo fell through and
    // `is_ok()` on an empty parse masqueraded as "received a normal
    // result").
    let script = json!({
        "request_rules": [
            {"method": "textDocument/definition", "times_error": {"code": -32801, "count": 2}},
            {"method": "textDocument/definition",
             "result": {"uri": "file:///result.rs",
                        "range": {"start": {"line": 0, "character": 4},
                                  "end": {"line": 0, "character": 9}}}}
        ]
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_config(&dir, script);
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    let position = Position::one_based(1, 1).expect("valid position");
    let locations = client
        .definition(DOC_URI, position)
        .await
        .expect("third attempt succeeds");
    // The retry-success payload is asserted FIELD BY FIELD: a wrong id
    // route or a parse regression can no longer hide behind an empty vec.
    // The wire range {0,4}-{0,9} reads back 1-based at the protocol
    // boundary (the single conversion point).
    assert_eq!(locations.len(), 1, "{locations:?}");
    assert_eq!(locations[0].uri, "file:///result.rs");
    assert_eq!(locations[0].range.start.line, 1);
    assert_eq!(locations[0].range.start.character, 5);
    assert_eq!(locations[0].range.end.line, 1);
    assert_eq!(locations[0].range.end.character, 10);
    let attempts = read_log(&log)
        .into_iter()
        .filter(|method| method == "textDocument/definition")
        .count();
    assert_eq!(attempts, 3, "two -32801 replies then one success");
    client.stop().await;
}

#[tokio::test]
async fn test_lsp_content_modified_retry_exhausted_is_protocol_error() {
    let script = json!({
        "request_rules": [
            {"method": "textDocument/definition", "times_error": {"code": -32801, "count": 99}}
        ]
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_config(&dir, script);
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    let position = Position::one_based(1, 1).expect("valid position");
    let error = client
        .definition(DOC_URI, position)
        .await
        .expect_err("retries exhaust");
    assert!(
        matches!(error, LspError::Protocol { code: -32801, .. }),
        "exhausted retries classify as Protocol -32801: {error}"
    );
    let attempts = read_log(&log)
        .into_iter()
        .filter(|method| method == "textDocument/definition")
        .count();
    assert_eq!(
        attempts, 4,
        "initial attempt plus three retries, then terminal"
    );
    client.stop().await;
}

#[tokio::test]
async fn test_lsp_server_pushed_diagnostics_are_received() {
    let diagnostic = json!({
        "range": range_json(0, 1, 5),
        "severity": 1,
        "message": "boom from the server"
    });
    let script = json!({
        "push": [{
            "after": "initialized",
            "delay_ms": 30,
            "notification": {
                "method": "textDocument/publishDiagnostics",
                "params": {
                    "uri": DOC_URI,
                    "version": 1,
                    "diagnostics": [diagnostic]
                }
            }
        }]
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, _log) = mock_config(&dir, script);
    let conn = Connection::spawn(&config.name, &config.command, &config.env).expect("mock spawns");
    let client = LspClient::over_connection(conn, &config);
    let (mut receiver, callback) = diagnostics_capture();
    client.on_diagnostics(callback);
    client
        .initialize(&config)
        .await
        .expect("handshake succeeds");
    client
        .did_open(DOC_URI, "rust", "fn main() {}\n")
        .await
        .expect("didOpen");
    // A concurrent request must route its response undisturbed by the push.
    let position = Position::one_based(1, 2).expect("valid position");
    let hover = client
        .hover(DOC_URI, position)
        .await
        .expect("hover resolves");
    assert!(hover.is_none(), "the mock echo carries no hover contents");
    let notification = tokio::time::timeout(Duration::from_secs(2), receiver.recv())
        .await
        .expect("pushed diagnostics arrive in time")
        .expect("channel stays open");
    assert_eq!(notification.uri, DOC_URI);
    assert_eq!(notification.version, Some(1));
    assert_eq!(notification.diagnostics.len(), 1);
    assert_eq!(notification.diagnostics[0].message, "boom from the server");
    client.stop().await;
}

#[tokio::test]
async fn test_lsp_child_crash_sets_error_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, _log) = mock_config(&dir, json!({"exit_after_initialized": 1}));
    let crash_count = Arc::new(AtomicUsize::new(0));
    // Registered BEFORE the handshake (review round E2): the mock dies on
    // `initialized` — INSIDE the handshake — so the old post-`connect`
    // registration raced the die(), left the one-shot slot `None` and
    // swallowed the callback (an intermittent red with no code defect).
    let conn = Connection::spawn(&config.name, &config.command, &config.env).expect("mock spawns");
    let client = LspClient::over_connection(conn, &config);
    let counter = Arc::clone(&crash_count);
    client.on_crash(Box::new(move |_reason| {
        counter.fetch_add(1, Ordering::Relaxed);
    }));
    client
        .initialize(&config)
        .await
        .expect("handshake succeeds");
    assert!(
        wait_for(|| client.state() == ClientState::Error).await,
        "a non-zero child exit flips the client to the error state"
    );
    assert!(
        wait_for(|| crash_count.load(Ordering::Relaxed) == 1).await,
        "the crash callback fired"
    );
    assert_eq!(
        crash_count.load(Ordering::Relaxed),
        1,
        "the crash callback fired exactly once"
    );
    client.kill_and_reap().await;
}

#[tokio::test]
async fn test_lsp_stop_follows_shutdown_exit_kill_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_config(&dir, json!({}));
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    client.stop().await;
    assert_eq!(
        read_log(&log),
        ["initialize", "initialized", "shutdown", "exit"]
    );
    assert!(client.child_exited(), "the child was reaped by stop");
    assert_eq!(client.state(), ClientState::Error);
}

#[tokio::test]
async fn test_lsp_no_requests_beyond_surface() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_config(&dir, json!({}));
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    let position = Position::one_based(1, 1).expect("valid position");
    client.hover(DOC_URI, position).await.expect("hover");
    client
        .references(DOC_URI, position)
        .await
        .expect("references");
    client.stop().await;
    assert_eq!(
        read_log(&log),
        [
            "initialize",
            "initialized",
            "textDocument/hover",
            "textDocument/references",
            "shutdown",
            "exit",
        ],
        "nothing beyond the declared surface (no completion/codeAction/rename/formatting/$ methods)"
    );
}

#[tokio::test]
async fn test_lsp_jsonrpc_error_not_retried() {
    let script = json!({
        "request_rules": [
            {"method": "textDocument/hover", "times_error": {"code": -32600, "count": 99}}
        ]
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_config(&dir, script);
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    let position = Position::one_based(1, 1).expect("valid position");
    let error = client
        .hover(DOC_URI, position)
        .await
        .expect_err("terminal protocol error");
    assert!(
        matches!(error, LspError::Protocol { code: -32600, .. }),
        "non-ContentModified errors classify as Protocol with their code: {error}"
    );
    let attempts = read_log(&log)
        .into_iter()
        .filter(|method| method == "textDocument/hover")
        .count();
    assert_eq!(attempts, 1, "no retry for non--32801 codes");
    client.stop().await;
}

#[tokio::test]
async fn test_lsp_spawn_failure_is_transport_error() {
    let config = LspClientConfig::new("ghost", vec!["/nonexistent/shadow-lsp-nowhere".to_owned()]);
    let error = LspClient::connect(&config).await.expect_err("spawn fails");
    assert!(
        matches!(error, LspError::Transport { .. }),
        "spawn failure classifies as Transport: {error}"
    );
    let event = error.event_kind();
    assert!(
        matches!(&event, shadow_protocol::EventKind::Error { kind, .. } if kind == "lsp_transport"),
        "spawn failure maps to a session lsp_transport error event: {event:?}"
    );
}

// ---------- in-memory pipe tests (the test plays the server) ----------

#[tokio::test]
async fn test_lsp_stale_diagnostics_are_dropped() {
    let (client, mut server) = in_memory_client().await;
    let (mut receiver, callback) = diagnostics_capture();
    client.on_diagnostics(callback);
    client
        .did_open(DOC_URI, "rust", "fn a() {}\n")
        .await
        .expect("didOpen");
    let _open = server.read_message().await;
    client
        .did_change(DOC_URI, "fn a() {}\nfn b() {}\n")
        .await
        .expect("didChange 2");
    let _change2 = server.read_message().await;
    client
        .did_change(DOC_URI, "fn a() {}\nfn b() {}\nfn c() {}\n")
        .await
        .expect("didChange 3");
    let _change3 = server.read_message().await;
    assert_eq!(client.document_version(DOC_URI), Some(3));

    let stale = json!({
        "uri": DOC_URI,
        "version": 2,
        "diagnostics": [{"range": range_json(0, 0, 1), "severity": 2, "message": "stale note"}]
    });
    server
        .push_notification("textDocument/publishDiagnostics", stale)
        .await;
    assert!(
        wait_for(|| client.stale_dropped_count() == 1).await,
        "the version-2 notification was dropped against local version 3"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(150), receiver.recv())
            .await
            .is_err(),
        "a stale notification never reaches the callback"
    );

    let fresh = json!({
        "uri": DOC_URI,
        "version": 3,
        "diagnostics": [{"range": range_json(1, 0, 1), "severity": 1, "message": "fresh note"}]
    });
    server
        .push_notification("textDocument/publishDiagnostics", fresh)
        .await;
    let notification = tokio::time::timeout(Duration::from_secs(2), receiver.recv())
        .await
        .expect("the current-version notification is delivered in time")
        .expect("channel stays open");
    assert_eq!(notification.version, Some(3));
}

#[tokio::test]
async fn test_lsp_diagnostics_without_version_kept() {
    let (client, mut server) = in_memory_client().await;
    let (mut receiver, callback) = diagnostics_capture();
    client.on_diagnostics(callback);
    client
        .did_open(DOC_URI, "rust", "fn a() {}\n")
        .await
        .expect("didOpen");
    let _open = server.read_message().await;
    client
        .did_change(DOC_URI, "fn a() {}\nfn b() {}\n")
        .await
        .expect("didChange 2");
    let _change2 = server.read_message().await;
    client
        .did_change(DOC_URI, "fn a() {}\nfn b() {}\nfn c() {}\n")
        .await
        .expect("didChange 3");
    let _change3 = server.read_message().await;
    assert_eq!(client.document_version(DOC_URI), Some(3));

    let no_version = json!({
        "uri": DOC_URI,
        "diagnostics": [{"range": range_json(2, 0, 1), "severity": 3, "message": "unversioned note"}]
    });
    server
        .push_notification("textDocument/publishDiagnostics", no_version)
        .await;
    let notification = tokio::time::timeout(Duration::from_secs(2), receiver.recv())
        .await
        .expect("a version-less notification is treated as current")
        .expect("channel stays open");
    assert_eq!(notification.version, None);
    assert_eq!(notification.diagnostics[0].message, "unversioned note");
    assert_eq!(client.stale_dropped_count(), 0);
}

#[tokio::test]
async fn test_lsp_document_sync_versions_increment() {
    let (client, mut server) = in_memory_client().await;
    let version = client
        .did_open(DOC_URI, "rust", "fn a() {}\n")
        .await
        .expect("didOpen");
    assert_eq!(version, 1);
    let open = server.read_message().await;
    assert_eq!(open["method"], "textDocument/didOpen");
    assert_eq!(open["params"]["textDocument"]["version"], json!(1));
    assert_eq!(open["params"]["textDocument"]["languageId"], "rust");

    let version = client
        .did_change(DOC_URI, "fn a() {}\nfn b() {}\n")
        .await
        .expect("didChange 2");
    assert_eq!(version, 2);
    let change2 = server.read_message().await;
    assert_eq!(change2["method"], "textDocument/didChange");
    assert_eq!(change2["params"]["textDocument"]["version"], json!(2));
    let edits = change2["params"]["contentChanges"]
        .as_array()
        .expect("array");
    assert_eq!(edits.len(), 1, "full-text single-element contentChanges");
    assert_eq!(edits[0]["text"], "fn a() {}\nfn b() {}\n");
    assert!(edits[0].get("range").is_none(), "no range = full document");

    let version = client
        .did_change(DOC_URI, "fn a() {}\nfn b() {}\nfn c() {}\n")
        .await
        .expect("didChange 3");
    assert_eq!(version, 3);
    let change3 = server.read_message().await;
    assert_eq!(change3["params"]["textDocument"]["version"], json!(3));

    client.did_save(DOC_URI).await.expect("didSave");
    let save = server.read_message().await;
    assert_eq!(save["method"], "textDocument/didSave");

    client.did_close(DOC_URI).await.expect("didClose");
    let close = server.read_message().await;
    assert_eq!(close["method"], "textDocument/didClose");
    assert_eq!(client.document_version(DOC_URI), None);

    let error = client
        .did_change(DOC_URI, "fn d() {}\n")
        .await
        .expect_err("unopened didChange");
    // A local precondition violation, not a server verdict (review round B6).
    assert!(matches!(error, LspError::Usage { .. }), "{error}");
}

#[tokio::test]
async fn test_lsp_request_timeout_is_transport_error() {
    let (client, mut server) = in_memory_client_with_timeout(Duration::from_millis(100)).await;
    let (mut receiver, callback) = diagnostics_capture();
    client.on_diagnostics(callback);
    let position = Position::one_based(4, 2).expect("valid position");
    let handle = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.hover(DOC_URI, position).await }
    });
    let request = server.read_message().await;
    assert_eq!(request["method"], "textDocument/hover");
    // The server never answers: the per-request timeout must fire.
    let result = handle.await.expect("hover task joins");
    let error = result.expect_err("the request times out");
    assert!(
        matches!(&error, LspError::Transport { message, .. } if message.contains("timed out")),
        "request timeout classifies as Transport with a timeout message: {error}"
    );
    assert_eq!(
        client.state(),
        ClientState::Active,
        "the read loop survived"
    );
    // The server-push face is still functional after the timeout.
    server
        .push_notification(
            "textDocument/publishDiagnostics",
            json!({"uri": DOC_URI, "diagnostics": [{"range": range_json(0, 0, 1), "message": "later"}]}),
        )
        .await;
    let notification = tokio::time::timeout(Duration::from_secs(2), receiver.recv())
        .await
        .expect("notifications keep flowing after a request timeout")
        .expect("channel stays open");
    assert_eq!(notification.diagnostics[0].message, "later");
}

#[tokio::test]
async fn test_lsp_position_one_based_conversion() {
    let (client, mut server) = in_memory_client().await;
    let position = Position::one_based(10, 5).expect("valid position");
    let handle = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.hover(DOC_URI, position).await }
    });
    let request = server.read_message().await;
    assert_eq!(
        request["params"]["position"],
        json!({"line": 9, "character": 4}),
        "the wire position is 0-based"
    );
    let id = request["id"].as_u64().expect("numeric id");
    server
        .respond(
            id,
            json!({"contents": {"kind": "markdown", "value": "docs at point"}}),
        )
        .await;
    let result = handle.await.expect("hover task joins");
    let hover = result.expect("hover resolves").expect("hover contents");
    assert_eq!(hover.contents, "docs at point");

    let handle = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.definition(DOC_URI, position).await }
    });
    let request = server.read_message().await;
    let id = request["id"].as_u64().expect("numeric id");
    server
        .respond(id, json!([{"uri": DOC_URI, "range": range_json(0, 0, 5)}]))
        .await;
    let result = handle.await.expect("definition task joins");
    let locations = result.expect("definition resolves");
    assert_eq!(locations.len(), 1);
    assert_eq!(
        locations[0].range.start,
        Position {
            line: 1,
            character: 1
        },
        "results display 1-based"
    );
    assert_eq!(
        locations[0].range.end,
        Position {
            line: 1,
            character: 6
        }
    );
}

#[tokio::test]
async fn test_lsp_call_hierarchy_two_phase_first_item() {
    let (client, mut server) = in_memory_client().await;
    let item_range = range_json(2, 0, 8);
    let item_a = json!({
        "name": "caller_a",
        "kind": 12,
        "uri": DOC_URI,
        "range": item_range,
        "selectionRange": item_range
    });
    let item_b = json!({
        "name": "caller_b",
        "kind": 12,
        "uri": DOC_URI,
        "range": item_range,
        "selectionRange": item_range
    });
    let position = Position::one_based(3, 1).expect("valid position");
    let handle = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.incoming_calls(DOC_URI, position).await }
    });
    let prepare = server.read_message().await;
    assert_eq!(prepare["method"], "textDocument/prepareCallHierarchy");
    let id = prepare["id"].as_u64().expect("numeric id");
    server.respond(id, json!([item_a.clone(), item_b])).await;
    let calls = server.read_message().await;
    assert_eq!(calls["method"], "callHierarchy/incomingCalls");
    assert_eq!(
        calls["params"]["item"], item_a,
        "the FIRST prepare item is echoed verbatim into the follow-up request"
    );
    let id = calls["id"].as_u64().expect("numeric id");
    server.respond(id, json!([])).await;
    let result = handle.await.expect("incoming-calls task joins");
    let calls = result.expect("incoming calls resolve");
    assert!(calls.is_empty());
}

#[tokio::test]
async fn test_lsp_concurrent_responses_routed_by_id() {
    let (client, mut server) = in_memory_client().await;
    let position = Position::one_based(7, 3).expect("valid position");
    let hover_handle = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.hover(DOC_URI, position).await }
    });
    let definition_handle = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.definition(DOC_URI, position).await }
    });
    let first = server.read_message().await;
    let second = server.read_message().await;
    let (hover_request, definition_request) = if first["method"] == "textDocument/hover" {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(hover_request["method"], "textDocument/hover");
    assert_eq!(definition_request["method"], "textDocument/definition");
    // Answer the SECOND request first (out of order).
    let definition_id = definition_request["id"].as_u64().expect("numeric id");
    server
        .respond(
            definition_id,
            json!([{"uri": DOC_URI, "range": range_json(6, 2, 9)}]),
        )
        .await;
    let hover_id = hover_request["id"].as_u64().expect("numeric id");
    server
        .respond(
            hover_id,
            json!({"contents": {"kind": "plaintext", "value": "hover doc"}}),
        )
        .await;
    let hover_result = hover_handle.await.expect("hover task joins");
    let definition_result = definition_handle.await.expect("definition task joins");
    let hover = hover_result
        .expect("hover resolves")
        .expect("hover contents");
    assert_eq!(hover.contents, "hover doc");
    let locations = definition_result.expect("definition resolves");
    assert_eq!(locations.len(), 1);
    assert_eq!(
        locations[0].range.start,
        Position {
            line: 7,
            character: 3
        }
    );
}

#[tokio::test]
async fn test_lsp_unknown_notifications_ignored() {
    let (client, mut server) = in_memory_client().await;
    server
        .push_notification("window/logMessage", json!({"type": 3, "message": "noise"}))
        .await;
    server
        .push_notification(
            "$/progress",
            json!({"token": "t", "value": {"kind": "begin"}}),
        )
        .await;
    // An unknown server-to-client REQUEST: answered MethodNotFound per protocol.
    server
        .write_message(
            json!({"jsonrpc": "2.0", "id": 77, "method": "custom/unknownThing", "params": {}}),
        )
        .await;
    let reply = server.read_message().await;
    assert_eq!(reply["id"], json!(77));
    assert_eq!(reply["error"]["code"], json!(-32601), "{reply}");

    // In-flight routing is undisturbed by the unknown traffic.
    let position = Position::one_based(1, 1).expect("valid position");
    let handle = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.hover(DOC_URI, position).await }
    });
    let request = server.read_message().await;
    assert_eq!(request["method"], "textDocument/hover");
    let id = request["id"].as_u64().expect("numeric id");
    server
        .respond(
            id,
            json!({"contents": {"kind": "plaintext", "value": "fine"}}),
        )
        .await;
    let result = handle.await.expect("hover task joins");
    let hover = result.expect("hover resolves").expect("hover contents");
    assert_eq!(hover.contents, "fine");
    assert_eq!(client.state(), ClientState::Active);
}

#[tokio::test]
async fn test_lsp_stdin_eof_fails_pending_requests() {
    let (client, mut server) = in_memory_client().await;
    let position = Position::one_based(2, 2).expect("valid position");
    let handle = tokio::spawn({
        let client = Arc::clone(&client);
        async move { client.hover(DOC_URI, position).await }
    });
    let request = server.read_message().await;
    assert_eq!(request["method"], "textDocument/hover");
    // The server vanishes without answering (no exit signal, just EOF).
    drop(server);
    let result = handle.await.expect("hover task joins");
    let error = result.expect_err("EOF fails the in-flight request");
    assert!(
        matches!(&error, LspError::Transport { message, .. } if message.contains("in flight")),
        "stdio EOF classifies as Transport mentioning the in-flight request: {error}"
    );
    assert!(
        wait_for(|| client.state() == ClientState::Error).await,
        "EOF flips the client to the error state"
    );
}

// ---------- transport hardening (review round) ----------

#[tokio::test]
async fn test_lsp_write_deadline_fails_a_hung_stream() {
    // The peer never reads: once the duplex buffer fills, an unbounded
    // write would hang forever and take every later operation with it.
    let (client_writer, _unread_reader) = tokio::io::duplex(65_536);
    let (_silent_writer, client_reader) = tokio::io::duplex(65_536);
    let connection = Connection::from_io("mem", client_reader, client_writer);
    let big = "x".repeat(200_000);
    let started = std::time::Instant::now();
    let error = connection
        .request("test/big", json!({ "text": big }), None)
        .await
        .expect_err("the write deadline fires");
    let elapsed = started.elapsed();
    assert!(
        matches!(&error, LspError::Transport { message, .. } if message.contains("write timed out")),
        "the hung write surfaces as a transport timeout: {error}"
    );
    // Review round #20: the structural facts below ARE the assertions — the
    // former 4s..8s wall-clock window pinned the 5s deadline exactly and
    // went red under loaded-machine scheduling jitter (the E5/a202c3f
    // flake class). Only a coarse hang-protection cap stays.
    assert!(
        elapsed < Duration::from_secs(30),
        "the deadline bounds the write: {elapsed:?}"
    );
    assert_eq!(
        connection.state(),
        ConnectionState::Dead,
        "a half-written frame corrupts every later byte: the connection cannot recover"
    );
    assert!(
        connection
            .dead_reason()
            .is_some_and(|reason| reason.contains("write timed out")),
        "the death record names the write timeout"
    );
}

#[tokio::test]
async fn test_lsp_stop_lets_natural_exit_land_within_grace() {
    // The server needs 150ms of bookkeeping after the exit notification —
    // well inside the 500ms grace — so stop must NOT kill it mid-flight.
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_config(&dir, json!({"exit_delay_ms": 150}));
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    client.stop().await;
    assert!(client.child_exited(), "the child was reaped");
    assert!(
        read_log(&log).iter().any(|line| line == "graceful_exit"),
        "the server finished its own bookkeeping before any kill: {:?}",
        read_log(&log)
    );
    assert_eq!(client.state(), ClientState::Error);
}

#[tokio::test]
async fn test_lsp_stop_kills_after_the_grace_exhausts() {
    // A server that never finishes its exit cannot hold stop hostage: the
    // grace exhausts, the kill fires and stop stays bounded.
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, log) = mock_config(&dir, json!({"exit_delay_ms": 60_000}));
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    client.stop().await;
    // Review round #20: `child_exited` + the absent `graceful_exit` are the
    // assertions — the former `elapsed < 2s` window measured scheduler
    // jitter as much as the kill. The test's own completion bounds stop
    // (a hung stop would hang the test at the await below).
    assert!(
        client.child_exited(),
        "the overstaying child was killed and reaped"
    );
    assert!(
        !read_log(&log).iter().any(|line| line == "graceful_exit"),
        "the kill landed before the server's sleep finished"
    );
}

#[tokio::test]
async fn test_lsp_slow_server_request_handler_never_stalls_routing() {
    let (connection, mut server) = in_memory_connection();
    connection.set_server_request_handler(Arc::new(|_method, _params| {
        Box::pin(async {
            // Deliberately slower than every assertion below.
            tokio::time::sleep(Duration::from_secs(1)).await;
            Some(Ok(json!("handled slowly")))
        })
    }));
    let mut handles = Vec::new();
    for _ in 0..100 {
        let conn = Arc::clone(&connection);
        handles.push(tokio::spawn(async move {
            conn.request("test/hover", json!({}), Some(Duration::from_secs(5)))
                .await
        }));
    }
    let mut ids = Vec::new();
    for _ in 0..100 {
        let request = server.read_message().await;
        assert_eq!(request["method"], "test/hover");
        ids.push(request["id"].as_u64().expect("numeric id"));
    }
    // The slow server-to-client request goes out; its handler now sleeps a
    // full second on the client side.
    server
        .write_message(json!({
            "jsonrpc": "2.0",
            "id": "srv-1",
            "method": "workspace/anything",
            "params": {}
        }))
        .await;
    // Every response routes while that handler is still sleeping.
    for id in &ids {
        server
            .write_message(json!({"jsonrpc": "2.0", "id": id, "result": {"ok": true}}))
            .await;
    }
    let results = tokio::time::timeout(Duration::from_millis(500), join_all(handles))
        .await
        .expect("all responses route while the handler is still sleeping");
    for joined in results {
        let value = joined
            .expect("request task joins")
            .expect("request resolves");
        assert_eq!(value["ok"], json!(true));
    }
    // The slow handler's answer lands once its sleep is done.
    let answer = server.read_message().await;
    assert_eq!(answer["id"], json!("srv-1"));
    assert_eq!(answer["result"], json!("handled slowly"));
    assert_eq!(connection.state(), ConnectionState::Active);
}

#[tokio::test]
async fn test_lsp_answer_then_quick_exit_delivers_the_result() {
    // The server answers and vanishes in the same breath: the queued reply
    // must be routed before the EOF death can drain the pending slots.
    let script = json!({
        "request_rules": [
            {"method": "textDocument/definition",
             "result": [{"uri": DOC_URI, "range": range_json(0, 0, 4)}]}
        ],
        "exit_after_response": "textDocument/definition"
    });
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, _log) = mock_config(&dir, script);
    let client = LspClient::connect(&config)
        .await
        .expect("handshake succeeds");
    let position = Position::one_based(1, 1).expect("valid position");
    let locations = client
        .definition(DOC_URI, position)
        .await
        .expect("the reply survives the immediate exit");
    assert_eq!(locations.len(), 1);
    assert_eq!(locations[0].uri, DOC_URI);
    client.kill_and_reap().await;
}

#[tokio::test]
async fn test_lsp_requests_refused_while_shutting_down() {
    let (connection, mut server) = in_memory_connection();
    let stop = tokio::spawn({
        let conn = Arc::clone(&connection);
        async move { conn.stop(Duration::from_secs(10)).await }
    });
    let shutdown = server.read_message().await;
    assert_eq!(shutdown["method"], "shutdown");
    assert!(
        wait_for(|| connection.state() == ConnectionState::ShuttingDown).await,
        "stop enters the shutting-down window"
    );
    let request_error = connection
        .request("test/late", json!({}), Some(Duration::from_secs(1)))
        .await
        .expect_err("the gate refuses requests while shutting down");
    assert!(
        matches!(&request_error, LspError::Transport { message, .. }
            if message.contains("shutting down")),
        "{request_error}"
    );
    let notify_error = connection
        .notify("test/late", json!({}))
        .await
        .expect_err("the gate refuses notifications while shutting down");
    assert!(
        matches!(&notify_error, LspError::Transport { message, .. }
            if message.contains("shutting down")),
        "{notify_error}"
    );
    // stop()'s own round-trip is the one writer allowed inside the window.
    let id = shutdown["id"].as_u64().expect("numeric id");
    server.respond(id, Value::Null).await;
    let exit = server.read_message().await;
    assert_eq!(exit["method"], "exit");
    stop.await.expect("stop joins");
    assert_eq!(connection.state(), ConnectionState::Dead);
}

#[tokio::test]
async fn test_lsp_string_normalized_response_id_routes() {
    let (connection, mut server) = in_memory_connection();
    let handle = tokio::spawn({
        let conn = Arc::clone(&connection);
        async move {
            conn.request("test/hover", json!({}), Some(Duration::from_secs(5)))
                .await
        }
    });
    let request = server.read_message().await;
    let id = request["id"].as_u64().expect("numeric id");
    // A proxy/gateway may normalize the numeric id to its string form.
    server
        .write_message(json!({"jsonrpc": "2.0", "id": id.to_string(), "result": {"fine": true}}))
        .await;
    let value = handle
        .await
        .expect("request task joins")
        .expect("the string-normalized echo still routes");
    assert_eq!(value["fine"], json!(true));
    assert_eq!(connection.state(), ConnectionState::Active);
}

#[tokio::test]
async fn test_lsp_mock_refuses_never_triggerable_after() {
    // Review round E7: an `after` outside the trigger vocabulary could
    // never fire — the mock refuses the script at startup (non-zero exit)
    // instead of letting the test die on a misleading receive-timeout.
    let dir = tempfile::tempdir().expect("tempdir");
    let (config, _log) = mock_config(
        &dir,
        json!({
            "push": [{
                "after": "textDocument/completion",
                "notification": {
                    "method": "textDocument/publishDiagnostics",
                    "params": {"uri": DOC_URI, "version": 1, "diagnostics": []}
                }
            }]
        }),
    );
    let error = LspClient::connect(&config)
        .await
        .expect_err("the mock refuses the script");
    assert!(
        matches!(
            error,
            LspError::Handshake { .. } | LspError::Transport { .. }
        ),
        "startup refusal reads as a start failure: {error}"
    );
    // Review round #17: `exit` sits in the SAME class — the dispatch arm
    // ends the connection before any trigger could fire, so the vocabulary
    // must not admit it either.
    let (config, _log) = mock_config(
        &dir,
        json!({
            "push": [{
                "after": "exit",
                "notification": {
                    "method": "textDocument/publishDiagnostics",
                    "params": {"uri": DOC_URI, "version": 1, "diagnostics": []}
                }
            }]
        }),
    );
    let error = LspClient::connect(&config)
        .await
        .expect_err("the mock refuses the exit trigger too");
    assert!(
        matches!(
            error,
            LspError::Handshake { .. } | LspError::Transport { .. }
        ),
        "the exit-trigger refusal reads as a start failure: {error}"
    );
}

#[tokio::test]
async fn test_lsp_server_request_flood_does_not_wedge_the_client() {
    // Review round #2: the read loop → dispatch queue is bounded (256) and
    // server-request answers are concurrency-capped (64), so a flood of
    // server→client requests meets backpressure instead of unbounded growth
    // — and the client's own request still completes once the flood is
    // answered (the decoupling survives the bound).
    const FLOOD: usize = 400;
    let (connection, mut server) = in_memory_connection();
    let handle = tokio::spawn({
        let conn = Arc::clone(&connection);
        async move {
            conn.request("test/hover", json!({}), Some(Duration::from_secs(30)))
                .await
        }
    });
    for index in 0..FLOOD {
        server
            .write_message(json!({
                "jsonrpc": "2.0",
                "id": format!("srv-{index}"),
                "method": "workspace/flood",
                "params": {}
            }))
            .await;
    }
    // Drain every inbound message: the flood's method-not-found answers
    // (no handler installed) plus the client's own request wherever it
    // interleaves — the answers need not arrive in flood order, since the
    // semaphore releases handlers concurrently.
    let mut answered = 0_usize;
    let mut client_request_id = None;
    while answered < FLOOD {
        let message = server.read_message().await;
        if message.get("method").is_some() {
            client_request_id = Some(message["id"].as_u64().expect("numeric id"));
            continue;
        }
        assert_eq!(
            message["error"]["code"], -32601,
            "an unanswered handler replies method-not-found: {message}"
        );
        answered += 1;
    }
    assert!(client_request_id.is_some(), "the request landed mid-flood");
    server
        .respond(client_request_id.expect("seen above"), json!({"ok": true}))
        .await;
    let value = tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("the client's own request completes despite the flood")
        .expect("request task joins")
        .expect("request resolves");
    assert_eq!(value["ok"], json!(true));
    assert_eq!(connection.state(), ConnectionState::Active);
}

#[cfg(unix)]
#[tokio::test]
async fn test_lsp_nonzero_exit_dies_without_waiting_for_the_harvest_window() {
    // Review round #7: a non-zero child exit is death NOW. The stdout
    // harvest window exists for natural exits (answered-but-unread frames
    // may still drain); a crash that sat through it left the state Active
    // for up to 500ms, so the manager handed out a doomed client and the
    // failure misattributed as a bare broken pipe. The backgrounded sleep
    // inherits stdout and outlives the shell, so EOF cannot race the crash
    // — the death reason is the discriminator (no "stdout never reached
    // EOF" suffix, unlike the harvest-window path).
    let connection = Connection::spawn(
        "crash",
        &[
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "(sleep 2) & exit 3".to_owned(),
        ],
        &[],
    )
    .expect("sh spawns");
    assert!(
        wait_for(|| connection.state() == ConnectionState::Dead).await,
        "the crash flips the connection dead"
    );
    let reason = connection
        .dead_reason()
        .expect("dead connections carry a reason");
    assert!(
        reason.contains("exit status: 3"),
        "the death reason carries the exit status: {reason}"
    );
    assert!(
        !reason.contains("stdout never reached EOF"),
        "the crash dies without waiting for the harvest window: {reason}"
    );
    connection.kill_and_reap().await;
}
