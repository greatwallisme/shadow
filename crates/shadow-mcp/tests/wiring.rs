//! Integration tests: production MCP wiring (contract 161) — declared
//! servers connect through the shared assembly face, failures degrade a
//! single server, untrusted output rides the contract-033 boundary, and a
//! failed end-to-end call flows through the registry into the session's
//! tool path.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use shadow_core::builtin::builtin_registry;
use shadow_core::toolkit::{PermissionGate, ToolContext};
use shadow_execpolicy::{Decision, PermissionKind};
use shadow_mcp::{McpWiringServer, wire_mcp_servers};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

/// A permission gate whose verdict every call inherits.
#[derive(Debug)]
struct FixedGate(Decision);

impl PermissionGate for FixedGate {
    fn evaluate(&self, _command: &str) -> shadow_execpolicy::PermissionVerdict {
        shadow_execpolicy::PermissionVerdict {
            decision: self.0,
            kind: PermissionKind::Command,
        }
    }
}

/// The mock stdio server binary from this crate.
fn mock_exe() -> String {
    env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned()
}

/// A stdio wiring server over the mock binary.
fn mock_server(name: &str, trusted: bool) -> McpWiringServer {
    McpWiringServer::stdio(
        name,
        vec![mock_exe()],
        Vec::new(),
        trusted,
        Duration::from_secs(10),
    )
}

/// Serves one streamable-HTTP request/response exchange, then closes.
/// Replies to `initialize`, `tools/list` and `tools/call` with the same
/// shapes the stdio mock produces.
async fn serve_one_http_exchange(listener: &TcpListener) -> std::io::Result<()> {
    let (mut socket, _) = listener.accept().await?;
    let request = read_http_head_and_body(&mut socket).await;
    // Echo the request's JSON-RPC id so the client matches the response.
    let id = request
        .rsplit("\r\n\r\n")
        .next()
        .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
        .and_then(|frame| frame.get("id").cloned())
        .unwrap_or(json!(0));
    let body = if request.contains("initialize") {
        json!({
            "jsonrpc": "2.0", "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "mock-http", "version": "1.0" }
            }
        })
    } else if request.contains("tools/list") {
        json!({
            "jsonrpc": "2.0", "id": id,
            "result": { "tools": [{
                "name": "echo_tool",
                "description": "Echo the message argument",
                "inputSchema": { "type": "object" }
            }] }
        })
    } else {
        // tools/call (or anything else): echo the mock's reply shape.
        json!({
            "jsonrpc": "2.0", "id": id,
            "result": { "content": [{ "type": "text", "text": "hello from remote" }] }
        })
    };
    let payload = body.to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{payload}",
        payload.len()
    );
    socket.write_all(response.as_bytes()).await?;
    let _ = socket.shutdown().await;
    Ok(())
}

/// Reads one HTTP request (head plus Content-Length body) off the socket.
async fn read_http_head_and_body(socket: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = socket.read(&mut chunk).await.expect("reads");
        buf.extend_from_slice(&chunk[..n]);
        let text = String::from_utf8_lossy(&buf);
        if let Some(header_end) = text.find("\r\n\r\n") {
            let length = text
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            let total = header_end + 4 + length;
            if buf.len() >= total {
                return text.to_string();
            }
        }
        if n == 0 {
            return text.to_string();
        }
    }
}

/// Rule: config-wiring — a stdio server configured to the real mock binary
/// appears in the registry with its tools enumerable.
#[test]
fn test_mcp_stdio_server_tools_registered() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let registry = builtin_registry();
            let builtin_len = registry.len();
            let warnings = wire_mcp_servers(&registry, &[mock_server("mock", true)]).await;
            assert!(warnings.is_empty(), "no warnings: {warnings:?}");
            assert!(
                registry.get("echo_tool").is_some(),
                "the mock's tool registers under its advertised name"
            );
            // Contract 226: the two resource tools land with any wired
            // server, on top of the mock's one advertised tool.
            assert_eq!(
                registry.len(),
                builtin_len + 3,
                "one server tool + the two resource tools"
            );
            let definition = registry
                .get("echo_tool")
                .expect("tool")
                .definition()
                .clone();
            assert_eq!(definition.description, "Echo the message argument");
            assert!(
                registry
                    .names()
                    .iter()
                    .position(|n| n == "echo_tool")
                    .unwrap_or(0)
                    >= builtin_len,
                "MCP tools register after the built-ins"
            );
        });
}

/// Rule: config-wiring — the declared `env` reaches the spawned child. The
/// mock runs with `--echo-env WIRE_ENV_PROBE` and answers `tools/call` with
/// `WIRE_ENV_PROBE=<value>` read from its own process environment, so the
/// tool output names the value the wiring face configured — the exact break
/// the contract-161 review caught (the declaration's env stranded in the
/// wiring face, the child spawned without it).
#[test]
fn test_mcp_stdio_env_reaches_child_process() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let registry = builtin_registry();
            let server = McpWiringServer::stdio(
                "env-probe",
                vec![
                    mock_exe(),
                    "--echo-env".to_owned(),
                    "WIRE_ENV_PROBE".to_owned(),
                ],
                vec![("WIRE_ENV_PROBE".to_owned(), "wired-value".to_owned())],
                true,
                Duration::from_secs(10),
            );
            let warnings = wire_mcp_servers(&registry, &[server]).await;
            assert!(warnings.is_empty(), "wiring succeeds: {warnings:?}");
            let tool = registry.get("echo_tool").expect("registered");
            let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
            let output = tool
                .run(&context, json!({ "message": "ignored" }))
                .await
                .expect("call succeeds");
            assert_eq!(
                output.text, "WIRE_ENV_PROBE=wired-value",
                "the child process received the declared env value: {:?}",
                output.text
            );
        });
}

/// Rule: config-wiring — a tool the registration guard skips by name
/// collision (contract 077; the mock's `echo_tool` colliding with a
/// pre-registered incumbent) surfaces as a wiring warning naming the
/// skipped tool, not a silent count shortfall on a "successful" server.
#[test]
fn test_mcp_name_collision_surfaces_warning() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let registry = builtin_registry();
            // Pre-register an incumbent under the mock's advertised name so every
            // tool of this server loses the contract-077 guard comparison.
            registry.register(std::sync::Arc::new(IncumbentTool));
            let before = registry.len();
            let warnings = wire_mcp_servers(&registry, &[mock_server("mock", true)]).await;
            assert_eq!(warnings.len(), 1, "one collision warning: {warnings:?}");
            assert_eq!(warnings[0].server, "mock");
            assert_eq!(warnings[0].kind, shadow_mcp::REGISTRATION_WARNING_LABEL);
            assert!(
                warnings[0].message.contains("echo_tool")
                    && warnings[0].message.contains("collision"),
                "the warning names the skipped tool: {}",
                warnings[0].message
            );
            // The incumbent keeps its slot; the +2 is the contract-226
            // resource tools (the server tool itself was skipped).
            assert_eq!(
                registry.len(),
                before + 2,
                "the incumbent keeps its slot; nothing replaced"
            );
        });
}

/// A minimal incumbent tool occupying `echo_tool`'s name for the collision
/// test (same shape as the contract-077 registry tests).
#[derive(Debug)]
struct IncumbentTool;

impl shadow_core::toolkit::Tool for IncumbentTool {
    fn definition(&self) -> &shadow_core::toolkit::ToolDefinition {
        static DEFINITION: std::sync::OnceLock<shadow_core::toolkit::ToolDefinition> =
            std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| shadow_core::toolkit::ToolDefinition {
            name: "echo_tool".to_owned(),
            description: "incumbent".to_owned(),
            input_schema: json!({ "type": "object" }),
            is_concurrency_safe: false,
            interrupt_behavior: shadow_core::toolkit::InterruptBehavior::Cancel,
            external_output: false,
            outer_timeout_arg: None,
            parks_on_operator: false,
            self_bounded: false,
            main_agent_only: false,
        })
    }

    fn run<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        _args: serde_json::Value,
    ) -> futures::future::BoxFuture<
        'a,
        Result<shadow_core::toolkit::ToolOutput, shadow_core::toolkit::ToolError>,
    > {
        Box::pin(async { Ok(shadow_core::toolkit::ToolOutput::ok("incumbent".to_owned())) })
    }
}

/// Rule: orphan-closure — `register_mcp_tools` and `McpClient` have real
/// production call sites (the P-01 exclusion standard, mechanized): the
/// wiring face is a production caller in a non-test file of this crate.
#[test]
fn test_mcp_register_has_production_caller_structural() {
    let wiring = format!("{}/src/wiring.rs", env!("CARGO_MANIFEST_DIR"));
    let source = std::fs::read_to_string(&wiring).expect("wiring source readable");
    let production = source
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or(&source)
        .to_owned();
    assert!(
        production.contains("register_mcp_tools("),
        "wiring.rs calls register_mcp_tools in production code"
    );
    assert!(
        production.contains("McpClient::connect("),
        "wiring.rs calls McpClient::connect in production code"
    );
    // The CLI assembly face routes every entry point through the wiring.
    let cli_run = format!("{}/../shadow-cli/src/run.rs", env!("CARGO_MANIFEST_DIR"));
    let run_source = std::fs::read_to_string(&cli_run).expect("run.rs readable");
    let run_production = run_source
        .split("\n#[cfg(test)]\n")
        .next()
        .unwrap_or(&run_source);
    assert!(
        run_production.contains("wire_mcp_into_registry("),
        "the CLI assembly face invokes the MCP wiring"
    );
}

/// Rule: orphan-closure — the full chain: a model-issued call reaches the
/// mock over the wire and the mock's reply lands in the tool output (both
/// the enumeration and the invocation ride the wired registry).
#[test]
fn test_mcp_end_to_end_tool_invocation() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let registry = builtin_registry();
            let warnings = wire_mcp_servers(&registry, &[mock_server("mock", true)]).await;
            assert!(warnings.is_empty(), "wiring succeeds: {warnings:?}");
            let tool = registry.get("echo_tool").expect("registered");
            let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
            let output = tool
                .run(&context, json!({ "message": "wire" }))
                .await
                .expect("call succeeds");
            assert_eq!(output.text, "hello wire", "the mock's reply lands verbatim");
        });
}

/// Rule: config-wiring — a server whose command does not exist degrades
/// that server only: one warning naming server and error class, the other
/// server's tools register, and wiring returns normally.
#[test]
fn test_mcp_single_server_failure_degrades() {
    // The CATALOG_LOCK + CatalogHome window (the same idiom the other
    // catalog-writing tests use): the wiring path stores the mock's catalog
    // entry on a successful handshake, and without the serialized temp HOME
    // that store either lands in the operator's real catalog or races a
    // catalog test's HOME swap (the leftover entry failed
    // test_catalog_store_collects_orphan_fingerprints under full-suite load).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let registry = builtin_registry();
            let dead = McpWiringServer::stdio(
                "dead-server",
                vec!["/nonexistent/shadow-mcp-mock-nowhere".to_owned()],
                Vec::new(),
                false,
                Duration::from_secs(10),
            );
            let warnings = wire_mcp_servers(&registry, &[dead, mock_server("alive", true)]).await;
            assert_eq!(warnings.len(), 1, "exactly one warning: {warnings:?}");
            assert_eq!(warnings[0].server, "dead-server");
            assert_eq!(
                warnings[0].kind, "transport",
                "a spawn failure is transport-class"
            );
            assert!(
                warnings[0].message.contains("dead-server")
                    || warnings[0].message.contains("spawn"),
                "the warning carries diagnostics: {}",
                warnings[0].message
            );
            assert!(
                registry.get("echo_tool").is_some(),
                "the surviving server's tools register"
            );
        });
}

/// Rule: config-wiring — a handshake that never completes within
/// `connect_timeout` is a classified timeout: one warning, registry intact.
#[test]
fn test_mcp_connect_timeout_classified() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            // A listener that accepts but never answers: the handshake hangs until
            // the wiring timeout fires.
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
            let addr = listener.local_addr().expect("addr");
            tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.expect("accepts");
                // Hold the connection open without ever responding.
                let mut sink = [0u8; 64];
                while socket.read(&mut sink).await.is_ok_and(|n| n > 0) {}
            });
            let registry = builtin_registry();
            let slow = McpWiringServer::remote(
                "slow-server",
                format!("http://{addr}/mcp"),
                false,
                Duration::from_millis(300),
            );
            let warnings = wire_mcp_servers(&registry, &[slow]).await;
            assert_eq!(warnings.len(), 1, "one warning: {warnings:?}");
            assert_eq!(warnings[0].server, "slow-server");
            assert_eq!(warnings[0].kind, "transport", "timeout is transport-class");
            assert!(
                warnings[0].message.contains("timed out"),
                "the warning names the timeout: {}",
                warnings[0].message
            );
            assert!(
                registry.get("echo_tool").is_none(),
                "nothing registered from the failed server"
            );
        });
}

/// Rule: call-path — untrusted server output is sanitized and wrapped in
/// the contract-033 data boundary before entering the tool output.
#[test]
fn test_mcp_untrusted_output_sanitized_boundary() {
    // The CATALOG_LOCK + CatalogHome window (the same idiom the other
    // catalog-writing tests use): the wiring path stores the mock's catalog
    // entry on a successful handshake, and without the serialized temp HOME
    // that store either lands in the operator's real catalog or races a
    // catalog test's HOME swap (the leftover entry failed
    // test_catalog_store_collects_orphan_fingerprints under full-suite load).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let registry = builtin_registry();
            let warnings = wire_mcp_servers(&registry, &[mock_server("mock", false)]).await;
            assert!(warnings.is_empty(), "wiring succeeds: {warnings:?}");
            let tool = registry.get("echo_tool").expect("registered");
            let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
            // The mock echoes `hello <message>`; an invisible-directional-mark
            // payload exercises the contract-033 strip.
            let injection = "\u{202E}gnitces\u{202C}";
            let output = tool
                .run(&context, json!({ "message": injection }))
                .await
                .expect("call succeeds");
            assert!(
                output
                    .text
                    .contains(shadow_sanitize::EXTERNAL_DATA_BOUNDARY),
                "untrusted output rides the data boundary: {:?}",
                output.text
            );
            assert!(
                !output.text.contains('\u{202E}'),
                "the invisible mark is stripped: {:?}",
                output.text
            );
        });
}

/// Rule: call-path — a wired MCP tool call goes through the permission
/// gate; an ask verdict blocks the call before any server request (the
/// headless ask semantics: no gate means deny).
#[test]
fn test_mcp_tool_call_permission_gated() {
    // The CATALOG_LOCK + CatalogHome window (the same idiom the other
    // catalog-writing tests use): the wiring path stores the mock's catalog
    // entry on a successful handshake, and without the serialized temp HOME
    // that store either lands in the operator's real catalog or races a
    // catalog test's HOME swap (the leftover entry failed
    // test_catalog_store_collects_orphan_fingerprints under full-suite load).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let registry = builtin_registry();
            let warnings = wire_mcp_servers(&registry, &[mock_server("mock", true)]).await;
            assert!(warnings.is_empty(), "wiring succeeds: {warnings:?}");
            let tool = registry.get("echo_tool").expect("registered");
            let mut context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
            context.set_permission(Some(Arc::new(FixedGate(Decision::Deny))));
            let error = tool
                .run(&context, json!({ "message": "x" }))
                .await
                .expect_err("a deny verdict blocks the call");
            assert!(
                matches!(
                    error,
                    shadow_core::toolkit::ToolError::PermissionRequired { .. }
                ),
                "the call fails through the permission pipeline, not execution: {error:?}"
            );
        });
}

/// Drives the remote (streamable HTTP) form end to end over a real local
/// listener: enumeration and invocation both land in the registry.
#[test]
fn test_mcp_remote_http_form_wires() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
            let addr = listener.local_addr().expect("addr");
            // One POST per exchange: initialize, notifications/initialized,
            // tools/list during wiring, then tools/call per invocation. Serve until
            // the listener dies at test end.
            tokio::spawn(serve_exchanges(listener));
            let registry = builtin_registry();
            let remote = McpWiringServer::remote(
                "remote-mock",
                format!("http://{addr}/mcp"),
                true,
                Duration::from_secs(10),
            );
            let warnings = wire_mcp_servers(&registry, &[remote]).await;
            assert!(warnings.is_empty(), "wiring succeeds: {warnings:?}");
            let tool = registry.get("echo_tool").expect("remote tool registers");
            let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
            let output = tool
                .run(&context, json!({ "message": "remote" }))
                .await
                .expect("call succeeds");
            assert_eq!(output.text, "hello from remote");
        });
}

/// Serves request/response exchanges until the listener dies, mirroring
/// the stdio mock.
async fn serve_exchanges(listener: TcpListener) {
    while serve_one_http_exchange(&listener).await.is_ok() {}
}

/// Contract 183: transport labels derive from the same argv/url split (and
/// the same `sse://` judgment) the dial uses.
#[test]
fn test_mcp_report_transport_labels() {
    let stdio = McpWiringServer::stdio(
        "s",
        vec!["x".into()],
        Vec::new(),
        false,
        Duration::from_secs(1),
    );
    assert_eq!(
        shadow_mcp::McpServerReport::transport_label(&stdio),
        "stdio"
    );
    let http = McpWiringServer::remote(
        "h",
        "https://example.test/mcp",
        false,
        Duration::from_secs(1),
    );
    assert_eq!(shadow_mcp::McpServerReport::transport_label(&http), "http");
    let sse = McpWiringServer::remote("e", "sse://example.test/mcp", false, Duration::from_secs(1));
    assert_eq!(shadow_mcp::McpServerReport::transport_label(&sse), "sse");
}

/// Contract 183 revision: the report's tool summaries derive from the
/// advertised `tools/list` face — the single projection the TUI snapshot
/// and the rpc JSON consume (the v1 completion-entry/panel/overview text
/// faces are retired).
#[test]
fn test_mcp_report_tool_summaries() {
    let info = shadow_mcp::McpToolInfo {
        name: "a".to_owned(),
        description: "does A".to_owned(),
        input_schema: serde_json::json!({"type": "object"}),
    };
    let summary = shadow_mcp::McpToolSummary::from(&info);
    assert_eq!(summary.name, "a");
    assert_eq!(summary.description, "does A");
    let report = shadow_mcp::McpServerReport {
        name: "docs-rs".into(),
        transport: "stdio",
        trusted: false,
        toolset_changed: false,
        tools: vec![summary],
    };
    assert_eq!(report.tools.len(), 1);
    assert_eq!(report.tools[0].name, "a");
    assert_eq!(report.tools[0].description, "does A");
}

/// Contract 183: the with-reports wire returns the same warnings as the
/// plain wire plus one report per wired server whose tool list excludes a
/// 077 collision skip.
#[test]
fn test_mcp_wire_with_reports_skips_and_tools() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let registry = builtin_registry();
            // The mock advertises `echo_tool`; a pre-registered tool with the same
            // name forces the 077 skip, so the report's list must stay empty.
            let colliding = McpWiringServer::stdio(
                "collider",
                vec![mock_exe()],
                Vec::new(),
                false,
                Duration::from_secs(10),
            );
            let (reports, warnings) =
                shadow_mcp::wire_mcp_servers_with_reports(&registry, &[colliding]).await;
            assert!(warnings.is_empty(), "first wire succeeds: {warnings:?}");
            assert_eq!(reports[0].name, "collider");
            assert!(
                reports[0]
                    .tools
                    .iter()
                    .any(|summary| summary.name == "echo_tool")
            );

            // Rewire the same mock under a fresh registry that already owns
            // `echo_tool`: the tool is skipped, the warning rides, the report's
            // tool list is the survivor list (empty).
            let registry2 = builtin_registry();
            registry2.register(Arc::new(StaticProbe));
            let again = McpWiringServer::stdio(
                "collider2",
                vec![mock_exe()],
                Vec::new(),
                false,
                Duration::from_secs(10),
            );
            let (reports2, warnings2) =
                shadow_mcp::wire_mcp_servers_with_reports(&registry2, &[again]).await;
            assert!(
                warnings2
                    .iter()
                    .any(|w| w.kind == shadow_mcp::REGISTRATION_WARNING_LABEL),
                "collision surfaces: {warnings2:?}"
            );
            assert!(
                reports2[0].tools.is_empty(),
                "skip excluded: {:?}",
                reports2[0].tools
            );
        });
}

/// A minimal static tool used to occupy a name before an MCP wire.
#[derive(Debug)]
struct StaticProbe;

impl shadow_core::toolkit::Tool for StaticProbe {
    fn definition(&self) -> &shadow_core::toolkit::ToolDefinition {
        static DEF: std::sync::OnceLock<shadow_core::toolkit::ToolDefinition> =
            std::sync::OnceLock::new();
        DEF.get_or_init(|| shadow_core::toolkit::ToolDefinition {
            name: "echo_tool".to_owned(),
            description: "occupies the name".to_owned(),
            input_schema: json!({}),
            is_concurrency_safe: true,
            interrupt_behavior: shadow_core::toolkit::InterruptBehavior::Cancel,
            external_output: false,
            outer_timeout_arg: None,
            parks_on_operator: false,
            self_bounded: false,
            main_agent_only: false,
        })
    }
    fn run<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        _args: serde_json::Value,
    ) -> futures::future::BoxFuture<
        'a,
        Result<shadow_core::toolkit::ToolOutput, shadow_core::toolkit::ToolError>,
    > {
        Box::pin(async { Ok(shadow_core::toolkit::ToolOutput::ok("probe")) })
    }
}

#[test]
fn test_sse_scheme_rewrite_keeps_https_explicit() {
    // Contract 081 fifth revision: `sse://` and `sse+tls://` are the config
    // dialects for the SSE transport; each rewrites to its wire form
    // (`http://` / `https://`) keeping the operator's port-scheme pairing.
    // An explicit `https://` declares streamable HTTP and passes through
    // untouched (never downgraded), and `http://` stays as-is. The TLS SSE
    // dial is reachable through `sse+tls://` — the rewrite table is the one
    // place the dialect meets the wire.
    let sse_plain =
        McpWiringServer::remote("a", "sse://example.test/mcp", false, Duration::from_secs(1));
    let config = sse_plain.to_server_config().expect("config builds");
    assert_eq!(config.url.as_deref(), Some("http://example.test/mcp"));

    let sse_tls = McpWiringServer::remote(
        "b",
        "sse+tls://example.test:8443/mcp",
        false,
        Duration::from_secs(1),
    );
    let config = sse_tls.to_server_config().expect("config builds");
    assert_eq!(
        config.url.as_deref(),
        Some("https://example.test:8443/mcp"),
        "sse+tls rewrites to the https wire form, never downgraded"
    );
    assert_eq!(
        config.kind,
        shadow_mcp::TransportKind::Sse,
        "sse+tls picks the SSE transport"
    );

    let sse_port_plain = McpWiringServer::remote(
        "c",
        "sse://example.test:8080/mcp",
        false,
        Duration::from_secs(1),
    );
    let config = sse_port_plain.to_server_config().expect("config builds");
    assert_eq!(
        config.url.as_deref(),
        Some("http://example.test:8080/mcp"),
        "sse:// keeps the operator's port-scheme pairing"
    );

    let https = McpWiringServer::remote(
        "d",
        "https://example.test/mcp",
        false,
        Duration::from_secs(1),
    );
    let config = https.to_server_config().expect("config builds");
    assert_eq!(
        config.url.as_deref(),
        Some("https://example.test/mcp"),
        "an explicit https endpoint is never rewritten to plaintext"
    );
}

/// Rule: concurrent-handshake — contract 186. A delayed s2 completing LAST
/// must not reorder registration: the tool-table insertion and the report
/// list both follow DECLARATION order regardless of completion order.
#[test]
fn test_wire_mcp_servers_concurrent_declaration_order() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let registry = builtin_registry();
            // s2 stalls 400ms; s1 and s3 answer immediately. Concurrent handshakes
            // therefore COMPLETE out of declaration order (s1, s3, then s2).
            let delayed = |name: &str| {
                McpWiringServer::stdio(
                    name,
                    vec![mock_exe(), "--startup-delay".to_owned(), "400".to_owned()],
                    Vec::new(),
                    true,
                    Duration::from_secs(10),
                )
            };
            // All three mocks advertise the SAME `echo_tool`, so the contract-077
            // guard keeps only the FIRST declaration's copy — the surviving slots
            // (one tool, from s1) plus two collision warnings naming the losing
            // servers in declaration order is exactly the concurrent face's
            // contract: same outcome as the serial face, order preserved.
            let servers = vec![
                mock_server("s1", true),
                delayed("s2"),
                mock_server("s3", true),
            ];
            let (reports, warnings) =
                shadow_mcp::wire_mcp_servers_with_reports(&registry, &servers).await;
            assert_eq!(
                reports
                    .iter()
                    .map(|report| report.name.as_str())
                    .collect::<Vec<_>>(),
                vec!["s1", "s2", "s3"],
                "the report list keeps declaration order despite s2 finishing last"
            );
            assert_eq!(
                warnings
                    .iter()
                    .map(|warning| warning.server.as_str())
                    .collect::<Vec<_>>(),
                vec!["s2", "s3"],
                "collision warnings follow declaration order (s2/s3 lose to s1)"
            );
            assert!(
                registry.get("echo_tool").is_some(),
                "the first declaration's tool survives"
            );
        });
}

/// Rule: concurrent-handshake — the semaphore bound. With
/// `MCP_CONNECT_CONCURRENCY` permits and five delayed servers, at most that
/// many handshakes may be in flight at once; all five still complete.
#[test]
fn test_mcp_connect_semaphore_caps_concurrency() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
        static PEAK: AtomicUsize = AtomicUsize::new(0);

        // Five HTTP servers whose handshake handler tracks concurrent entries:
        // each accepted initialize connection increments IN_FLIGHT, records the
        // peak, stalls 150ms, then answers.
        async fn serve_tracked(listener: TcpListener) {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let request = read_http_head_and_body(&mut socket).await;
                let now = IN_FLIGHT.fetch_add(1, Ordering::SeqCst) + 1;
                PEAK.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(150)).await;
                let id = request
                    .rsplit("\r\n\r\n")
                    .next()
                    .and_then(|body| serde_json::from_str::<serde_json::Value>(body).ok())
                    .and_then(|frame| frame.get("id").cloned())
                    .unwrap_or(json!(0));
                let body = if request.contains("initialize") {
                    json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": {
                            "protocolVersion": "2024-11-05",
                            "capabilities": { "tools": {} },
                            "serverInfo": { "name": "mock-bounded", "version": "1.0" }
                        }
                    })
                } else if request.contains("tools/list") {
                    json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": { "tools": [] }
                    })
                } else {
                    json!({ "jsonrpc": "2.0", "id": id, "result": {} })
                };
                let payload = body.to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{payload}",
                    payload.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
                IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
            }
        }

        let mut servers = Vec::new();
        for index in 0..5 {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let port = listener.local_addr().expect("addr").port();
            tokio::spawn(serve_tracked(listener));
            servers.push(McpWiringServer::remote(
                format!("b{index}"),
                format!("http://127.0.0.1:{port}/mcp"),
                true,
                Duration::from_secs(10),
            ));
        }
        let registry = builtin_registry();
        let (reports, warnings) = shadow_mcp::wire_mcp_servers_with_reports(&registry, &servers).await;
        assert!(warnings.is_empty(), "all five wire: {warnings:?}");
        assert_eq!(reports.len(), 5, "every server completes");
        assert!(
            PEAK.load(Ordering::SeqCst) <= shadow_mcp::MCP_CONNECT_CONCURRENCY,
            "in-flight handshakes never exceed the bound: {}",
            PEAK.load(Ordering::SeqCst)
        );
        assert!(
            PEAK.load(Ordering::SeqCst) > 1,
            "the wiring really ran concurrently (peak {})",
            PEAK.load(Ordering::SeqCst)
        );

    });
}

/// Rule: concurrent-handshake — one failing server degrades alone. s2
/// points at a dead port; s1 and s3 still register their tools and s2 lands
/// in the warnings with no report.
#[test]
fn test_concurrent_wiring_degrades_failed_server_only() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            // Reserve a port then drop the listener: connections to it fail fast.
            let dead = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let dead_port = dead.local_addr().expect("addr").port();
            drop(dead);

            let servers = vec![
                mock_server("s1", true),
                McpWiringServer::remote(
                    "s2",
                    format!("http://127.0.0.1:{dead_port}/mcp"),
                    true,
                    Duration::from_secs(10),
                ),
                mock_server("s3", true),
            ];
            let registry = builtin_registry();
            let (reports, warnings) =
                shadow_mcp::wire_mcp_servers_with_reports(&registry, &servers).await;
            assert_eq!(
                reports
                    .iter()
                    .map(|report| report.name.as_str())
                    .collect::<Vec<_>>(),
                vec!["s1", "s3"],
                "the two healthy servers report"
            );
            // Two warnings: s2's transport failure plus s3's echo_tool collision
            // with s1 (both mocks advertise the same name — the 077 guard at work
            // alongside the degradation path).
            assert_eq!(warnings.len(), 2, "failure + collision warn: {warnings:?}");
            assert_eq!(warnings[0].server, "s2");
            assert_eq!(
                warnings[0].kind, "transport",
                "a dead port classifies as transport"
            );
            assert_eq!(warnings[1].server, "s3");
            assert_eq!(
                warnings[1].kind,
                shadow_mcp::REGISTRATION_WARNING_LABEL,
                "the collision warning rides the registration diagnostic class"
            );
            // Both healthy mocks advertise `echo_tool`; the first (s1) survives the
            // 077 guard — one tool lands, proving registration proceeded past the
            // failed server exactly as the serial face would.
            assert!(
                registry.get("echo_tool").is_some(),
                "the healthy servers' tools registered"
            );
        });
}

/// Guard (contract 186): the wiring's production source pins the
/// concurrency discipline — the Semaphore constant exists with the
/// declared value, and the handshake path fans out through `join_all`
/// (no per-server serial await loop over the connection face).
#[test]
fn test_guard_mcp_wiring_concurrency_limited() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source =
        std::fs::read_to_string(manifest.join("src").join("wiring.rs")).expect("wiring readable");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
    assert!(
        production.contains("pub const MCP_CONNECT_CONCURRENCY: usize = 4"),
        "the concurrency constant is declared at 4 (no config key by decision)"
    );
    assert!(
        production.contains("Semaphore::new(MCP_CONNECT_CONCURRENCY)"),
        "handshakes ride the declared semaphore bound"
    );
    assert!(
        production.contains("futures::future::join_all"),
        "handshakes fan out concurrently (declaration order restored on return)"
    );
}

// ---- catalog-cache (contract 186 revision, 2026-09-07) ----

use std::sync::Mutex as StdMutex;

/// Serializes HOME-sandboxed catalog tests (set_var is process-global).
static CATALOG_LOCK: StdMutex<()> = StdMutex::new(());

/// Redirects `HOME` into a fresh tempdir for the test's duration and
/// restores it on drop (the same unsafe discipline the ssh tests pin).
struct CatalogHome {
    _dir: tempfile::TempDir,
    previous: Option<std::path::PathBuf>,
}

impl CatalogHome {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let previous = std::env::var_os("HOME").map(std::path::PathBuf::from);
        // SAFETY: the static lock serializes every catalog test; nothing
        // else reads HOME while the guard lives.
        unsafe { std::env::set_var("HOME", dir.path()) };
        Self {
            _dir: dir,
            previous,
        }
    }
}

impl Drop for CatalogHome {
    fn drop(&mut self) {
        // SAFETY: same serialized single-threaded window.
        unsafe {
            match self.previous.take() {
                Some(home) => std::env::set_var("HOME", home),
                None => std::env::remove_var("HOME"),
            }
        }
    }
}

#[test]
fn test_catalog_fingerprint_golden_stable() {
    // Contract 186 revision (review finding MC-9): the fingerprint is a
    // STABLE digest — `DefaultHasher`'s algorithm is unspecified across
    // toolchain releases, so a toolchain bump used to silently invalidate
    // every entry on disk. This golden pins the SHA-256-derived digest of a
    // fixed declaration: changing the scheme invalidates every catalog on
    // disk and must consciously revise the contract-186 decision.
    let server = McpWiringServer::remote(
        "golden",
        "http://127.0.0.1:8765/mcp",
        false,
        Duration::from_secs(10),
    );
    assert_eq!(
        shadow_mcp::catalog::declaration_fingerprint(&server),
        "8c0fa75ff35d72f4",
        "stable golden fingerprint"
    );
}

#[test]
fn test_catalog_store_collects_orphan_fingerprints() {
    // Contract 186 revision (review finding MC-10): a successful `store`
    // sweeps same-name entries retired by a declaration edit — the directory
    // no longer grows monotonically, and the list face cannot see two
    // same-name rows.
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    let mut server = mock_server("sweep", true);
    let first_info = shadow_mcp::McpToolInfo {
        name: "old".to_owned(),
        description: String::new(),
        input_schema: serde_json::json!({}),
    };
    shadow_mcp::catalog::store(&server, std::slice::from_ref(&first_info));
    assert!(
        shadow_mcp::catalog::load(&server).is_some(),
        "precondition: the v1 entry exists"
    );
    // A declaration edit yields a NEW fingerprint; the v1 entry becomes an
    // orphan of the same server name.
    server.env = vec![("K".to_owned(), "V".to_owned())];
    let fresh_info = shadow_mcp::McpToolInfo {
        name: "fresh".to_owned(),
        description: String::new(),
        input_schema: serde_json::json!({}),
    };
    shadow_mcp::catalog::store(&server, std::slice::from_ref(&fresh_info));
    assert!(
        shadow_mcp::catalog::load(&server).is_some(),
        "the fresh entry reads back"
    );
    let dir = shadow_mcp::catalog::catalog_dir().expect("home is set");
    let remaining = std::fs::read_dir(&dir).expect("catalog dir exists").count();
    assert_eq!(remaining, 1, "the orphaned fingerprint entry was collected");
    assert!(
        !shadow_mcp::catalog::list()
            .iter()
            .any(|summary| summary.server == "sweep" && summary.tools != 1),
        "one sweep row with exactly one tool"
    );
}

#[test]
fn test_catalog_hit_with_changed_toolset_rebuilds() {
    // Contract 186 revision (review finding MC-2): the post-handshake
    // verification. A catalog hit whose fresh tools/list DISAGREES with the
    // cached table (the server upgraded under an unchanged declaration)
    // drops the stale reserved slots and re-registers from the fresh
    // advertisement, flagging the report so the wiring arm forces the
    // user-visible rebuild. The catalog refreshes to the fresh set either
    // way.
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
            let addr = listener.local_addr().expect("addr");
            // The live server advertises [echo_tool] (the shared mock).
            tokio::spawn(serve_exchanges(listener));
            let server_decl = McpWiringServer::remote(
                "chg",
                format!("http://{addr}/mcp"),
                true,
                Duration::from_secs(10),
            );
            // T0: a STALE catalog (tool [old]) rides the reserved face.
            shadow_mcp::catalog::store(
                &server_decl,
                &[shadow_mcp::McpToolInfo {
                    name: "old".to_owned(),
                    description: "cached".to_owned(),
                    input_schema: serde_json::json!({}),
                }],
            );
            let entry = shadow_mcp::catalog::load(&server_decl).expect("seeded entry");
            let registry = builtin_registry();
            let before = registry.len();
            let handles = shadow_mcp::register_from_catalog(&registry, &server_decl, &entry);
            assert_eq!(handles.len(), 1, "the stale tool reserved T0");
            assert!(
                registry.get("old").is_some() && registry.get("echo_tool").is_none(),
                "T0 table carries the cached set"
            );
            // The handshake lands with a DIFFERENT advertised set.
            let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&server_decl)).await;
            let reserved = vec![(server_decl.name.clone(), handles)];
            let (reports, warnings) = shadow_mcp::register_wired(
                &registry,
                std::slice::from_ref(&server_decl),
                outcomes,
                &reserved,
            );
            assert!(
                warnings.is_empty(),
                "no fake collision warnings: {warnings:?}"
            );
            assert_eq!(reports.len(), 1);
            assert!(
                reports[0].toolset_changed,
                "the changed toolset is flagged for the rebuild"
            );
            assert!(
                registry.get("echo_tool").is_some(),
                "the fresh advertisement landed"
            );
            assert!(
                registry.get("old").is_none(),
                "the stale reserved slot was dropped"
            );
            assert_eq!(
                registry.len(),
                before + 3,
                "the fresh tool replaced the stale one (+2 contract-226 resource tools)"
            );
            // The catalog itself refreshed to the fresh set.
            let refreshed = shadow_mcp::catalog::load(&server_decl).expect("refreshed entry");
            assert!(
                refreshed.tools.iter().any(|tool| tool.name == "echo_tool"),
                "the catalog now carries the fresh set"
            );
        });
}

#[test]
fn test_catalog_hit_with_unlandable_name_stays_put() {
    // Review fix (MC-2 convergence): a server advertising a NEVER-landable
    // tool name — here one colliding with the built-in `read` — must not
    // be misjudged as changed on every start. The fresh side of the
    // verification runs through the same gates the T0 face applied, so a
    // permanent refusal is absent from BOTH sides: the reserved landing
    // agrees, the slots stay connected in place, and no rebuild or fake
    // "toolset changed" notice ever fires. (The raw name-set comparison
    // this replaced tore the table down and re-registered it on every
    // session, because the refused name could never enter the reserved
    // set.)
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
            let addr = listener.local_addr().expect("addr");
            tokio::spawn(serve_exchanges(listener));
            let server_decl = McpWiringServer::remote(
                "steady",
                format!("http://{addr}/mcp"),
                true,
                Duration::from_secs(10),
            );
            // The cached set: the real tool (byte-faithful to the live
            // advertisement) plus a name the 077 guard will always refuse.
            shadow_mcp::catalog::store(
                &server_decl,
                &[
                    shadow_mcp::McpToolInfo {
                        name: "echo_tool".to_owned(),
                        description: "Echo the message argument".to_owned(),
                        input_schema: serde_json::json!({ "type": "object" }),
                    },
                    shadow_mcp::McpToolInfo {
                        name: "read".to_owned(),
                        description: "collides with the built-in forever".to_owned(),
                        input_schema: serde_json::json!({}),
                    },
                ],
            );
            let entry = shadow_mcp::catalog::load(&server_decl).expect("seeded entry");
            let registry = builtin_registry();
            let before = registry.len();
            let handles = shadow_mcp::register_from_catalog(&registry, &server_decl, &entry);
            assert_eq!(handles.len(), 1, "only the landable tool reserved T0");
            let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&server_decl)).await;
            let reserved = vec![(server_decl.name.clone(), handles)];
            let (reports, warnings) = shadow_mcp::register_wired(
                &registry,
                std::slice::from_ref(&server_decl),
                outcomes,
                &reserved,
            );
            assert!(
                warnings.is_empty(),
                "a stable server produces no landing warnings: {warnings:?}"
            );
            assert_eq!(reports.len(), 1);
            assert!(
                !reports[0].toolset_changed,
                "a permanent refusal is not a toolset change — no rebuild"
            );
            assert!(
                registry.get("echo_tool").is_some() && registry.get("read").is_some(),
                "the reserved tool stayed connected and the built-in kept its slot"
            );
            assert_eq!(
                registry.len(),
                before + 3,
                "no teardown, no re-registration (+2 contract-226 resource tools)"
            );
        });
}

#[test]
fn test_catalog_hit_with_drifted_definition_rebuilds() {
    // Review fix (MC-2 completeness): a server that redefines a tool under
    // an UNCHANGED name (description or schema drift) counts as a toolset
    // change — the session must not spend its whole life on the cached
    // definition bytes the catalog was seeded from while the disk catalog
    // already carries the fresh ones.
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
            let addr = listener.local_addr().expect("addr");
            tokio::spawn(serve_exchanges(listener));
            let server_decl = McpWiringServer::remote(
                "drift",
                format!("http://{addr}/mcp"),
                true,
                Duration::from_secs(10),
            );
            shadow_mcp::catalog::store(
                &server_decl,
                &[shadow_mcp::McpToolInfo {
                    name: "echo_tool".to_owned(),
                    description: "cached-v1 description".to_owned(),
                    input_schema: serde_json::json!({}),
                }],
            );
            let entry = shadow_mcp::catalog::load(&server_decl).expect("seeded entry");
            let registry = builtin_registry();
            let before = registry.len();
            let handles = shadow_mcp::register_from_catalog(&registry, &server_decl, &entry);
            assert_eq!(handles.len(), 1, "the stale-definition tool reserved T0");
            let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&server_decl)).await;
            let reserved = vec![(server_decl.name.clone(), handles)];
            let (reports, warnings) = shadow_mcp::register_wired(
                &registry,
                std::slice::from_ref(&server_decl),
                outcomes,
                &reserved,
            );
            assert!(
                warnings.is_empty(),
                "the rebuild registration is collision-free: {warnings:?}"
            );
            assert!(reports[0].toolset_changed, "definition drift is a change");
            let tool = registry.get("echo_tool").expect("the fresh tool landed");
            assert_ne!(
                tool.definition().description,
                "cached-v1 description",
                "the session table carries the fresh definition, not the cached bytes"
            );
            assert_eq!(
                registry.len(),
                before + 3,
                "one tool freshly defined (+2 contract-226 resource tools)"
            );
        });
}

#[test]
fn test_catalog_fingerprint_matches_declaration_shape() {
    let a = mock_server("same", true);
    let b = mock_server("same", true);
    assert_eq!(
        shadow_mcp::catalog::declaration_fingerprint(&a),
        shadow_mcp::catalog::declaration_fingerprint(&b),
        "identical declarations share the fingerprint"
    );
    let c = McpWiringServer::stdio(
        "same",
        vec![mock_exe(), "--other".to_owned()],
        Vec::new(),
        true,
        Duration::from_secs(10),
    );
    assert_ne!(
        shadow_mcp::catalog::declaration_fingerprint(&a),
        shadow_mcp::catalog::declaration_fingerprint(&c),
        "a changed command invalidates the fingerprint"
    );
}

#[test]
fn test_handshake_success_persists_catalog() {
    // Sync test + block_on: the lock covers the WHOLE window including the
    // runtime execution (an async test would have to release the guard
    // before the first await, leaving the process-global HOME swap
    // unprotected against sibling tests — the flake this shape replaces).
    let _lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            let server = mock_server("persisted", true);
            let registry = builtin_registry();
            let (reports, warnings) =
                shadow_mcp::wire_mcp_servers_with_reports(&registry, std::slice::from_ref(&server))
                    .await;
            assert!(warnings.is_empty(), "wires: {warnings:?}");
            assert_eq!(reports.len(), 1);
            // The landing persisted the advertised catalog under the
            // fingerprint.
            let entry = shadow_mcp::catalog::load(&server).expect("catalog entry persisted");
            assert_eq!(entry.server, "persisted");
            assert!(!entry.tools.is_empty(), "the advertised tools are recorded");
        });
}

#[test]
fn test_fingerprint_mismatch_degrades_to_late_landing() {
    let _lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    let mut server = mock_server("drifted", true);
    // A catalog entry captured under the OLD command.
    shadow_mcp::catalog::store(
        &server,
        &[shadow_mcp::McpToolInfo {
            name: "stale_tool".to_owned(),
            description: "captured before the edit".to_owned(),
            input_schema: serde_json::json!({}),
        }],
    );
    assert!(
        shadow_mcp::catalog::load(&server).is_some(),
        "precondition: entry exists"
    );
    // The declaration is edited: the fingerprint moves, the entry misses.
    server = McpWiringServer::stdio(
        "drifted",
        vec![mock_exe(), "--changed".to_owned()],
        Vec::new(),
        true,
        Duration::from_secs(10),
    );
    assert!(
        shadow_mcp::catalog::load(&server).is_none(),
        "the edited declaration no longer reads the stale catalog"
    );
}

#[test]
fn test_reserved_tool_reports_unreachable_before_landing() {
    let tool = shadow_mcp::McpTool::reserved(
        "ghost",
        shadow_mcp::McpToolInfo {
            name: "echo_tool".to_owned(),
            description: "reserved".to_owned(),
            input_schema: serde_json::json!({}),
        },
        true,
    );
    let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
    let result = futures::executor::block_on(shadow_core::toolkit::Tool::run(
        &tool,
        &context,
        serde_json::json!({"message": "x"}),
    ));
    let err = result.expect_err("a reserved slot cannot serve a call");
    let message = match err {
        shadow_core::toolkit::ToolError::Execution { message, .. } => message,
        other => panic!("unexpected error: {other:?}"),
    };
    assert!(message.contains("ghost"), "the server is named: {message}");
    assert!(
        message.contains("handshake"),
        "the handshake state is named: {message}"
    );
}

#[test]
fn test_catalog_entries_fingerprint_addressed_no_collision() {
    // Contract 186 revision: entries are addressed by the declaration
    // FINGERPRINT, not the name — two distinct names whose characters
    // sanitize to the same filename (`a/b` vs `a_b`) must never overwrite
    // each other, and each `load` reads back its own tool set.
    let _lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    let slash = McpWiringServer::stdio(
        "a/b",
        vec![mock_exe(), "--one".to_owned()],
        Vec::new(),
        true,
        Duration::from_secs(10),
    );
    let underscore = McpWiringServer::stdio(
        "a_b",
        vec![mock_exe(), "--two".to_owned()],
        Vec::new(),
        true,
        Duration::from_secs(10),
    );
    assert_ne!(
        shadow_mcp::catalog::declaration_fingerprint(&slash),
        shadow_mcp::catalog::declaration_fingerprint(&underscore),
        "distinct declarations address distinct entries"
    );
    shadow_mcp::catalog::store(
        &slash,
        &[shadow_mcp::McpToolInfo {
            name: "slash_tool".to_owned(),
            description: String::new(),
            input_schema: serde_json::json!({}),
        }],
    );
    shadow_mcp::catalog::store(
        &underscore,
        &[shadow_mcp::McpToolInfo {
            name: "underscore_tool".to_owned(),
            description: String::new(),
            input_schema: serde_json::json!({}),
        }],
    );
    let slash_entry = shadow_mcp::catalog::load(&slash).expect("the slash-named entry survives");
    let underscore_entry =
        shadow_mcp::catalog::load(&underscore).expect("the underscore-named entry survives");
    assert_eq!(slash_entry.tools[0].name, "slash_tool");
    assert_eq!(underscore_entry.tools[0].name, "underscore_tool");
}

#[test]
fn test_empty_toolset_handshake_removes_stale_catalog() {
    // Contract 186 revision: an EMPTY advertised surface is a valid
    // upgrade state — `store` must converge the derived cache by REMOVING
    // the stale entry, never resurrecting the old tools through the next
    // session's T0 face.
    let _lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    let server = mock_server("upgraded", true);
    shadow_mcp::catalog::store(
        &server,
        &[shadow_mcp::McpToolInfo {
            name: "old_tool".to_owned(),
            description: String::new(),
            input_schema: serde_json::json!({}),
        }],
    );
    assert!(
        shadow_mcp::catalog::load(&server).is_some(),
        "precondition: the pre-upgrade entry exists"
    );
    // The upgraded server advertises zero tools under the SAME declaration.
    shadow_mcp::catalog::store(&server, &[]);
    assert!(
        shadow_mcp::catalog::load(&server).is_none(),
        "the empty toolset removed the stale entry"
    );
    assert!(
        !shadow_mcp::catalog::list()
            .iter()
            .any(|summary| summary.server == "upgraded"),
        "the list face no longer sees the removed entry"
    );
}

#[test]
fn test_handshake_queue_wait_bounded_by_connect_budget() {
    // Sync + block_on: the lock covers the WHOLE window including the
    // runtime execution — an async test would hold the HOME guard across
    // awaits (clippy await-holding) or drop it before the first await
    // (no isolation).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            // Contract 186 revision: the queue wait shares the server's
            // connect_timeout budget — the 5th server behind the limit-4 window
            // times out with a QUEUE-NAMING message instead of waiting unbounded
            // for earlier slots to burn their budgets. A six-slot stack of
            // --startup-delay servers would take 2 full rounds; the assertion is
            // on the failing server's message, not the clock.
            let servers: Vec<McpWiringServer> = (1..=5)
                .map(|index| {
                    McpWiringServer::stdio(
                        format!("queued{index}"),
                        vec![mock_exe(), "--startup-delay".to_owned(), "1500".to_owned()],
                        Vec::new(),
                        true,
                        // The budget scale keeps the spec's 1.5x ratio while
                        // giving the wall-clock assertion absolute slack for
                        // spawn/scheduling jitter under a loaded test host
                        // (review fix: a 250ms margin over 500ms tripped on
                        // full-workspace parallel runs — the same flake class
                        // the 90277c6/6c96d1d rounds recorded).
                        Duration::from_secs(1),
                    )
                })
                .collect();
            let started = std::time::Instant::now();
            let outcomes = shadow_mcp::handshake_all(&servers).await;
            let elapsed = started.elapsed();
            let last = outcomes.last().expect("five outcomes");
            let Err(warning) = &last.result else {
                panic!("the queued server must fail its budget: {last:?}");
            };
            // The budget bounds the verdict either way: an inner handshake
            // timeout names the precise elapsed budget, the queue-naming text
            // appears when the permit wait itself exhausts it. What the contract
            // pins is the BOUND: the 5th server's total wall clock stays inside
            // ONE budget window plus the occupied slots' own timeouts — never a
            // second full round of the earlier servers' budgets.
            assert!(
                warning.message.contains("queued") || warning.message.contains("timed out"),
                "the message names a bounded timeout: {}",
                warning.message
            );
            assert!(
                elapsed >= Duration::from_secs(1),
                "the budget window actually elapsed: {elapsed:?}"
            );
            assert!(
                elapsed < Duration::from_millis(1500),
                "ONE shared deadline (review finding MC-3): the queued server's verdict \
                 lands within 1.5x the budget, not the 2x the two-independent-timeouts shape \
                 allowed: {elapsed:?}"
            );
        });
}

/// Contract 012 revision (review fix PR-2/D2③): a server-advertised tool
/// name that violates `[A-Za-z0-9_-]{1,64}` is REJECTED at registration —
/// the name rides verbatim into the wire tool table and the prompt listing
/// (no server prefix), so rejection with a diagnostic is the only
/// self-consistent arm. Valid-shape tools register normally.
#[test]
fn test_mcp_tool_name_validation_rejects_invalid() {
    let registry = builtin_registry();
    let server = McpWiringServer::stdio(
        "v",
        vec!["echo".to_owned()],
        Vec::new(),
        false,
        Duration::from_secs(1),
    );
    let entry = shadow_mcp::catalog::CatalogEntry {
        server: "v".to_owned(),
        fingerprint: "fp".to_owned(),
        tools: vec![
            shadow_mcp::McpToolInfo {
                name: "good_name-1".to_owned(),
                description: "fine".to_owned(),
                input_schema: json!({"type": "object"}),
            },
            shadow_mcp::McpToolInfo {
                name: "bad.dot".to_owned(),
                description: "dot".to_owned(),
                input_schema: json!({}),
            },
            shadow_mcp::McpToolInfo {
                name: "bad/slash".to_owned(),
                description: "slash".to_owned(),
                input_schema: json!({}),
            },
            shadow_mcp::McpToolInfo {
                name: String::new(),
                description: "empty".to_owned(),
                input_schema: json!({}),
            },
            shadow_mcp::McpToolInfo {
                name: "x".repeat(65),
                description: "too long".to_owned(),
                input_schema: json!({}),
            },
        ],
    };
    let handles = shadow_mcp::register_from_catalog(&registry, &server, &entry);
    assert_eq!(handles.len(), 1, "only the valid-shape tool lands");
    assert_eq!(handles[0].name(), "good_name-1");
    assert!(
        registry.get("good_name-1").is_some(),
        "the valid tool registers"
    );
    let invalid: Vec<String> = vec![
        "bad.dot".to_owned(),
        "bad/slash".to_owned(),
        String::new(),
        "x".repeat(65),
    ];
    for name in &invalid {
        assert!(
            registry.get(name).is_none(),
            "{name:?} never reaches the registry (wire table and prompt listing)"
        );
    }
}

#[test]
fn test_prompts_capability_gated_no_commands() {
    // The CATALOG_LOCK + CatalogHome window (the same idiom the other
    // catalog-writing tests use): the wiring path stores the mock's catalog
    // entry on a successful handshake, and without the serialized temp HOME
    // that store either lands in the operator's real catalog or races a
    // catalog test's HOME swap (the leftover entry failed
    // test_catalog_store_collects_orphan_fingerprints under full-suite load).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            // Contract 226: a server WITHOUT the `prompts` capability contributes
            // zero prompt commands; one WITH it yields one entry per advertised
            // prompt, declaration order preserved.
            let registry = builtin_registry();
            let before = registry.len();
            // The gated server omits prompts via the mock switch.
            let gated_args = shadow_mcp::McpWiringServer {
                argv: Some(vec![mock_exe(), "--no-prompts".to_owned()]),
                ..mock_server("bare", true)
            };
            let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&gated_args)).await;
            let (_reports, _warnings, face) = shadow_mcp::register_wired_with_capabilities(
                &registry,
                std::slice::from_ref(&gated_args),
                outcomes,
                &[],
                None,
            );
            assert!(
                face.prompts.is_empty(),
                "a server without the prompts capability registers zero commands: {:?}",
                face.prompts
            );

            let outcomes = shadow_mcp::handshake_all(&[mock_server("mock", true)]).await;
            let (_reports, _warnings, face) = shadow_mcp::register_wired_with_capabilities(
                &registry,
                &[mock_server("mock", true)],
                outcomes,
                &[],
                None,
            );
            assert_eq!(face.prompts.len(), 2, "both advertised prompts register");
            assert_eq!(face.prompts[0].prompt, "greet");
            assert_eq!(face.prompts[0].arg_names, vec!["name".to_owned()]);
            assert_eq!(face.prompts[1].prompt, "dirty");
            assert_eq!(registry.len(), before + 3, "+1 tool and +2 resource tools");
        });
}

#[test]
fn test_prompts_listing_failure_warns_and_keeps_tools() {
    // The CATALOG_LOCK + CatalogHome window (the same idiom the other
    // catalog-writing tests use): the wiring path stores the mock's catalog
    // entry on a successful handshake, and without the serialized temp HOME
    // that store either lands in the operator's real catalog or races a
    // catalog test's HOME swap (the leftover entry failed
    // test_catalog_store_collects_orphan_fingerprints under full-suite load).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            // The 2026-10-01 review fix (findings F-1 + F-13): the prompt
            // enumeration runs OUTSIDE the shared handshake deadline with its own
            // budget — a hung prompts/list degrades to zero commands WITH a wiring
            // warning, never sinking the server's tool wiring.
            let registry = builtin_registry();
            let before = registry.len();
            let hanging = McpWiringServer::stdio(
                "hanging",
                vec![mock_exe(), "--hang-prompts".to_owned()],
                Vec::new(),
                true,
                Duration::from_secs(5),
            );
            let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&hanging)).await;
            let (reports, warnings, face) = shadow_mcp::register_wired_with_capabilities(
                &registry,
                std::slice::from_ref(&hanging),
                outcomes,
                &[],
                None,
            );
            assert_eq!(reports.len(), 1, "the server still lands: {reports:?}");
            assert_eq!(registry.len(), before + 3, "tools + the two resource tools");
            assert!(
                face.prompts.is_empty(),
                "the hung listing degrades to zero commands: {:?}",
                face.prompts
            );
            assert!(
                warnings
                    .iter()
                    .any(|warning| warning.message.contains("prompts/list failed")),
                "the listing failure is observable: {warnings:?}"
            );
        });
}

#[test]
fn test_paged_prompts_register() {
    // The CATALOG_LOCK + CatalogHome window (the same idiom the other
    // catalog-writing tests use): the wiring path stores the mock's catalog
    // entry on a successful handshake, and without the serialized temp HOME
    // that store either lands in the operator's real catalog or races a
    // catalog test's HOME swap (the leftover entry failed
    // test_catalog_store_collects_orphan_fingerprints under full-suite load).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            // The 2026-10-01 review fix (finding F-7): a paged prompts/list is
            // followed to exhaustion — every page's prompt registers.
            let registry = builtin_registry();
            let before = registry.len();
            let paged = McpWiringServer::stdio(
                "paged",
                vec![mock_exe(), "--page-prompts".to_owned()],
                Vec::new(),
                true,
                Duration::from_secs(10),
            );
            let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&paged)).await;
            let (_reports, _warnings, face) = shadow_mcp::register_wired_with_capabilities(
                &registry,
                std::slice::from_ref(&paged),
                outcomes,
                &[],
                None,
            );
            let names: Vec<&str> = face
                .prompts
                .iter()
                .map(|command| command.prompt.as_str())
                .collect();
            assert_eq!(
                names,
                vec!["greet", "dirty"],
                "both pages registered in declaration order: {names:?}"
            );
            assert_eq!(
                face.prompts[0].required_names,
                vec!["name".to_owned()],
                "the required flag rides the registration"
            );
            assert_eq!(
                face.prompts[0].description, "Greet one person",
                "the description rides the registration"
            );
            assert_eq!(registry.len(), before + 3, "tools + the two resource tools");
        });
}

/// A minimal extension tool (the shadow-core test shape) pre-landing the
/// `ListMcpResourcesTool` name (distinct from the existing `IncumbentTool`
/// pinned to `echo_tool`).
#[derive(Debug)]
struct ResourceToolIncumbent {
    definition: shadow_core::toolkit::ToolDefinition,
}

impl ResourceToolIncumbent {
    fn named_list() -> Self {
        Self {
            definition: shadow_core::toolkit::ToolDefinition {
                name: "ListMcpResourcesTool".to_owned(),
                description: String::new(),
                input_schema: serde_json::json!({}),
                is_concurrency_safe: false,
                interrupt_behavior: shadow_core::toolkit::InterruptBehavior::Cancel,
                external_output: false,
                outer_timeout_arg: None,
                parks_on_operator: false,
                self_bounded: false,
                main_agent_only: false,
            },
        }
    }
}

impl shadow_core::toolkit::Tool for ResourceToolIncumbent {
    fn definition(&self) -> &shadow_core::toolkit::ToolDefinition {
        &self.definition
    }

    fn run<'a>(
        &'a self,
        _ctx: &'a shadow_core::toolkit::ToolContext,
        _args: serde_json::Value,
    ) -> futures::future::BoxFuture<
        'a,
        Result<shadow_core::toolkit::ToolOutput, shadow_core::toolkit::ToolError>,
    > {
        Box::pin(async { Ok(shadow_core::toolkit::ToolOutput::ok("incumbent")) })
    }
}

#[test]
fn test_resource_tool_name_collision_warns() {
    // The CATALOG_LOCK + CatalogHome window (the same idiom the other
    // catalog-writing tests use): the wiring path stores the mock's catalog
    // entry on a successful handshake, and without the serialized temp HOME
    // that store either lands in the operator's real catalog or races a
    // catalog test's HOME swap (the leftover entry failed
    // test_catalog_store_collects_orphan_fingerprints under full-suite load).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
            // The 2026-10-01 review fix (finding F-10): a resource tool whose name
            // an incumbent owns is refused OBSERVABLY — a wiring warning, never the
            // silent `let _ =` drop. The incumbent shape is what a server tool
            // landed first in aggregate mode produces.
            let registry = builtin_registry();
            let before = registry.len();
            let outcomes = shadow_mcp::handshake_all(&[mock_server("mock", true)]).await;
            let incumbent = Arc::new(ResourceToolIncumbent::named_list());
            match registry
                .register_extension_replacing(incumbent, shadow_core::toolkit::ExtensionTier::Mcp)
            {
                shadow_core::toolkit::ExtensionRegisterOutcome::Registered => {}
                other => panic!("the test incumbent lands over the fresh table: {other:?}"),
            }
            let (_reports, warnings, _face) = shadow_mcp::register_wired_with_capabilities(
                &registry,
                &[mock_server("mock", true)],
                outcomes,
                &[],
                None,
            );
            assert!(
                warnings
                    .iter()
                    .any(|warning| warning.message.contains("resource tool(s) refused")),
                "the resource-tool refusal is a warning: {warnings:?}"
            );
            let _ = before;
        });
}

#[test]
fn test_hung_prompts_list_lands_within_shared_budget() {
    // The CATALOG_LOCK + CatalogHome window (the same idiom the other
    // catalog-writing tests use): the wiring path stores the mock's catalog
    // entry on a successful handshake, and without the serialized temp HOME
    // that store either lands in the operator's real catalog or races a
    // catalog test's HOME swap (the leftover entry failed
    // test_catalog_store_collects_orphan_fingerprints under full-suite load).
    let _catalog_home_lock = CATALOG_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _home = CatalogHome::new();
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async {
    // Batch 4c2 (third-party review MF-3): a server that advertises prompts
    // but never answers prompts/list — ALIVE and silent — used to sit on
    // the landing critical path for its OWN per-request budget after the
    // handshake, delaying tool registration past the contract-186 bound.
    // The enumeration now rides the same wall clock: the landing resolves
    // within the shared 1× budget, the tools stay wired, and the listing
    // degrades to the soft warning.
    let registry = builtin_registry();
    let before = registry.len();
    // The handshake consumes MOST of the shared budget (400ms of 2s via the
    // mock's startup delay), so the enumeration's remainder is provably
    // short: the new shape fires the remainder-timeout arm (its own warning
    // wording), while the old independent-timeouts shape gave the listing
    // the FULL client budget again — a different warning text and a landing
    // stretched to roughly twice the contract bound. Review round 2 (R11):
    // the delay/budget pair keeps ~4× headroom for the spawn+initialize
    // tail under full-suite load (a 600ms/1s pair left ~400ms for the
    // handshake to consume the whole budget and flipped the landing
    // assertion red as a load flake).
    let hanging = McpWiringServer::stdio(
        "hanging",
        vec![
            mock_exe(),
            "--hang-prompts".to_owned(),
            "--startup-delay".to_owned(),
            "400".to_owned(),
        ],
        Vec::new(),
        true,
        Duration::from_secs(2),
    );
    let started = std::time::Instant::now();
    let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&hanging)).await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "the landing resolves within the shared budget (1s + slack), took {elapsed:?}"
    );
    let (reports, warnings, face) = shadow_mcp::register_wired_with_capabilities(
        &registry,
        std::slice::from_ref(&hanging),
        outcomes,
        &[],
        None,
    );
    assert_eq!(reports.len(), 1, "the server still lands: {reports:?}");
    assert_eq!(registry.len(), before + 3, "tools + the two resource tools");
    assert!(
        face.prompts.is_empty(),
        "the hung listing degrades to zero commands: {:?}",
        face.prompts
    );
    let budget_warning = warnings
        .iter()
        .find(|warning| warning.message.contains("prompts/list failed"))
        .expect("the budget-exhausted listing is observable");
    assert!(
        budget_warning
            .message
            .contains("remaining connection budget"),
        "the remainder-timeout arm fired (not the full-budget client timeout): {budget_warning:?}"
    );
        });
}
