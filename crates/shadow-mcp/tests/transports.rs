//! Integration tests: MCP over stdio, streamable HTTP and SSE (contract 012).

use std::sync::Arc;

use serde_json::{Value, json};
use shadow_core::builtin::builtin_registry;
use shadow_core::toolkit::{PermissionGate, Tool, ToolContext, ToolError};
use shadow_execpolicy::{Decision, PermissionKind};
use shadow_mcp::{
    McpClient, McpError, McpServerConfig, McpTool, McpToolInfo, TransportKind, register_mcp_tools,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

/// A permission gate that asks for every operation.
#[derive(Debug)]
struct AskGate;

impl PermissionGate for AskGate {
    fn evaluate(&self, _command: &str) -> shadow_execpolicy::PermissionVerdict {
        shadow_execpolicy::PermissionVerdict {
            decision: Decision::Ask,
            kind: PermissionKind::Command,
        }
    }
}

/// Builds a JSON-RPC response envelope for one request, mirroring the stdio
/// mock's `handle`.
fn mock_handle_jsonrpc(body: &str) -> String {
    let Ok(request) = serde_json::from_str::<Value>(body) else {
        return json!({"jsonrpc":"2.0","id":Value::Null,"error":{"code":-32700,"message":"parse error"}}).to_string();
    };
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "mock-http", "version": "1.0" }
        }),
        "tools/list" => json!({
            "tools": [{
                "name": "echo_tool",
                "description": "Echo the message argument",
                "inputSchema": { "type": "object", "properties": { "message": { "type": "string" } } }
            }]
        }),
        "tools/call" => {
            let name = request
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let message = request
                .pointer("/params/arguments/message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if name == "echo_tool" {
                json!({ "content": [{ "type": "text", "text": format!("hello {message}") }] })
            } else {
                json!({ "content": [], "isError": true })
            }
        }
        _ => Value::Object(serde_json::Map::new()),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

/// Reads the request body of a framed HTTP request (Content-Length).
async fn read_http_body(stream: &mut (impl tokio::io::AsyncRead + Unpin)) -> String {
    let mut bytes = Vec::new();
    let mut buf = [0_u8; 1024];
    let mut head_end = None;
    let mut content_length = None;
    loop {
        let n = stream.read(&mut buf).await.expect("reads");
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        if head_end.is_none()
            && let Some(offset) = find_head_end(&bytes)
        {
            head_end = Some(offset);
            let text = String::from_utf8_lossy(&bytes[..offset]);
            content_length = text
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length:"))
                .and_then(|v| v.trim().parse::<usize>().ok());
        }
        if let (Some(offset), Some(length)) = (head_end, content_length)
            && bytes.len() >= offset + length
        {
            return String::from_utf8_lossy(&bytes[offset..offset + length]).into_owned();
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Finds the byte offset just after the `\r\n\r\n` head terminator.
fn find_head_end(bytes: &[u8]) -> Option<usize> {
    bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
}

/// Serves one JSON-RPC POST, responding with a JSON envelope.
async fn serve_http_post(stream: TcpStream, body: String) {
    let (_, mut write) = stream.into_split();
    let response = mock_handle_jsonrpc(&body);
    let framed = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        response.len(),
        response
    );
    write.write_all(framed.as_bytes()).await.expect("writes");
    write.shutdown().await.expect("closes");
}

/// Serves the streamable HTTP mock: accepts a fixed number of POSTs.
async fn serve_http(listener: TcpListener, rounds: usize) {
    for _ in 0..rounds {
        let (mut stream, _) = listener.accept().await.expect("accepts");
        let body = read_http_body(&mut stream).await;
        serve_http_post(stream, body).await;
    }
}

/// Reads an HTTP request head (up to `\r\n\r\n`), discarding the head bytes.
async fn read_http_head(stream: &mut (impl tokio::io::AsyncRead + Unpin)) {
    let mut bytes = Vec::new();
    let mut buf = [0_u8; 1024];
    while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut buf).await.expect("reads head");
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
    }
}

/// Serves the SSE mock: one GET response stream plus POSTs that push frames.
async fn serve_sse(listener: TcpListener, rounds: usize) {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(16);
    // GET connection: head + endpoint event, then stream forwarded frames.
    let (sse, _) = listener.accept().await.expect("accepts GET");
    let (mut sse_read, mut sse_write) = sse.into_split();
    read_http_head(&mut sse_read).await;
    sse_write
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: keep-alive\r\n\r\n",
        )
        .await
        .expect("writes head");
    sse_write
        .write_all(b"event: endpoint\ndata: /message\n\n")
        .await
        .expect("writes endpoint event");
    sse_write.flush().await.expect("flushes");
    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            let _ = sse_write
                .write_all(format!("data: {frame}\n\n").as_bytes())
                .await;
            let _ = sse_write.flush().await;
        }
    });
    for _ in 0..rounds {
        let (post, _) = listener.accept().await.expect("accepts POST");
        let (mut post_read, mut post_write) = post.into_split();
        let body = read_http_body(&mut post_read).await;
        let response = mock_handle_jsonrpc(&body);
        let _ = tx.send(response).await;
        let _ = post_write
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        let _ = post_write.shutdown().await;
    }
    // Close the response channel so the SSE writer task can end.
    drop(tx);
    let _ = writer.await;
}

/// Drives a client through initialize / list / call and asserts the result.
async fn assert_round_trip(client: &mut McpClient) {
    client.initialize().await.expect("initializes");
    let tools = client.list_tools().await.expect("lists tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "echo_tool");
    let text = client
        .call_tool("echo_tool", json!({ "message": "shadow" }))
        .await
        .expect("calls the tool");
    assert_eq!(
        text, "hello shadow",
        "tool result returned without transport error"
    );
}

/// Connects, registers the MCP tool into a registry (after built-ins) and
/// asserts the combined registration order.
async fn assert_registration_order(config: &McpServerConfig) {
    let client = Arc::new(Mutex::new(
        McpClient::connect(config).await.expect("connects"),
    ));
    let mut guard = client.lock().await;
    guard.initialize().await.expect("initializes");
    drop(guard);
    let tools = {
        let mut guard = client.lock().await;
        guard.list_tools().await.expect("lists tools")
    };
    let registry = builtin_registry();
    let _report = register_mcp_tools(&registry, &config.name, &client, tools, config.trusted);
    let names: Vec<String> = registry.names();
    let builtin = names
        .iter()
        .position(|n| n == "read")
        .expect("built-in present");
    let mcp = names
        .iter()
        .position(|n| n == "echo_tool")
        .expect("MCP tool registered");
    assert!(
        builtin < mcp,
        "built-ins register before MCP tools: {names:?}"
    );
}

#[test]
fn test_stdio_transport_connect_89() {
    test_stdio_transport_connect();
}

#[tokio::test]
async fn test_stdio_transport_connect() {
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config = McpServerConfig::stdio("mock", vec![exe]);
    let mut client = McpClient::connect(&config).await.expect("connects");
    assert_round_trip(&mut client).await;
    assert_registration_order(&config).await;
}

#[tokio::test]
async fn test_mcp_tool_uses_permission_pipeline() {
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config = McpServerConfig::stdio("mock", vec![exe]);
    let client = Arc::new(Mutex::new(
        McpClient::connect(&config).await.expect("client connects"),
    ));
    let tool = McpTool::new(
        "mock",
        client,
        McpToolInfo {
            name: "echo_tool".to_owned(),
            description: "Echo the message argument".to_owned(),
            input_schema: serde_json::json!({ "type": "object" }),
        },
        true,
    );
    // The builder path (224 review F-3): core grows pub fields without
    // breaking this test's compilation again.
    let context = ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
        .with_permission(Arc::new(AskGate));
    let result = tool
        .run(&context, serde_json::json!({ "message": "hi" }))
        .await;
    let error = result.expect_err("the ask verdict blocks the tool");
    assert!(
        matches!(&error, ToolError::PermissionRequired { tool, .. } if tool == "echo_tool"),
        "declared MCP tool is blocked by the approval pipeline: {error}"
    );
}

#[tokio::test]
async fn test_streamable_http_connect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(serve_http(listener, 7));
    // Let the accept loop reach the listening state before the first connect.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let config = McpServerConfig::http(
        "mock-http",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    assert_round_trip(&mut client).await;
    assert_registration_order(&config).await;
    server.await.expect("server finishes");
}

#[test]
fn test_sse_connect_87() {
    test_sse_connect();
}

#[test]
fn test_sse_connect_86() {
    test_sse_connect();
}

#[test]
fn test_sse_connect_83() {
    test_sse_connect();
}

#[tokio::test]
async fn test_sse_connect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    // The round trip makes exactly three POSTs (initialize / list / call).
    // The round trip makes four POSTs (initialize / initialized
    // notification / list / call).
    let server = tokio::spawn(serve_sse(listener, 4));
    // Let the accept loop reach the listening state before the first connect.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let config =
        McpServerConfig::http("mock-sse", TransportKind::Sse, format!("http://{addr}/sse"));
    let mut client = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects");
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        assert_round_trip(&mut client),
    )
    .await
    .expect("round trip timed out");
    server.await.expect("server finishes");
}

#[tokio::test]
async fn test_streamable_http_multiline_sse_frame() {
    // A tools/call response whose JSON envelope spans two SSE `data:` lines
    // (legal per the SSE spec) must be reassembled, not truncated to the first.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accepts POST");
        let mut stream = stream;
        let _ = read_http_body(&mut stream).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
             data: {}\ndata: {}\n\n",
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[",
            "{\"type\":\"text\",\"text\":\"hello\"}]}}"
        );
        let (_, mut write) = stream.into_split();
        write.write_all(response.as_bytes()).await.expect("writes");
        write.shutdown().await.expect("closes");
    });
    let url = format!("http://{addr}");
    let config = McpServerConfig::http("multi", TransportKind::StreamableHttp, url);
    let mut client = McpClient::connect(&config).await.expect("connects");
    let text = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect("multiline SSE frame reassembled");
    assert_eq!(text, "hello");
}

#[tokio::test]
async fn test_call_tool_is_error_surfaces() {
    // Per the MCP spec, `isError: true` in a tools/call result means the tool
    // failed; the client must surface an error instead of a bogus success.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accepts POST");
        let mut stream = stream;
        let _ = read_http_body(&mut stream).await;
        let response = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n\
            {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"permission denied\"}],\"isError\":true}}";
        let (_, mut write) = stream.into_split();
        write.write_all(response.as_bytes()).await.expect("writes");
        write.shutdown().await.expect("closes");
    });
    let url = format!("http://{addr}");
    let config = McpServerConfig::http("iserr", TransportKind::StreamableHttp, url);
    let mut client = McpClient::connect(&config).await.expect("connects");
    let error = client
        .call_tool("missing", json!({}))
        .await
        .expect_err("isError surfaces as an error");
    assert!(
        error.to_string().contains("reported an error"),
        "names the failure: {error}"
    );
}

#[tokio::test]
async fn test_stdio_empty_command_errors_not_panics() {
    // An empty stdio command array must surface a transport error, not an
    // index-out-of-bounds panic.
    let config = McpServerConfig::stdio("empty", Vec::new());
    let error = McpClient::connect(&config)
        .await
        .expect_err("empty command errors");
    assert!(
        error.to_string().contains("empty"),
        "names the empty command: {error}"
    );
}

// The target below is `cfg(unix)`, so the wrapper carries the same gate: a
// wrapper without it names a function that does not exist on Windows.
#[cfg(unix)]
#[test]
fn test_stdio_notification_skipped_not_fatal_89() {
    test_stdio_notification_skipped_not_fatal();
}

#[tokio::test]
#[cfg(unix)]
async fn test_stdio_notification_skipped_not_fatal() {
    // A server-to-client notification (no id) arriving before the response
    // must be skipped, not abort the pending request as malformed. Uses the
    // line-delimited stdio transport, where the two messages arrive as two
    // separate lines.
    let command = vec![
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        // A real stdio server consumes the request line before it answers;
        // printing and exiting without reading leaves the client's write to
        // race the child's exit (`Broken pipe`) — that race, not the
        // transport, decided the old outcome.
        format!(
            "read -r _line\nprintf '%s\\n' '{}' '{}'\n",
            r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"ok"}]}}"#
        ),
    ];
    let config = McpServerConfig::stdio("notif", command);
    let mut client = McpClient::connect(&config).await.expect("connects");
    let text = client
        .call_tool("anything", json!({}))
        .await
        .expect("the notification is skipped and the response parsed");
    assert_eq!(text, "ok");
}

#[tokio::test]
async fn test_collision_does_not_overwrite_builtin() {
    // An MCP tool advertising a built-in's name must NOT replace it: the
    // built-in stays reachable and the colliding tool is skipped.
    let client = Arc::new(tokio::sync::Mutex::new(
        McpClient::connect(&McpServerConfig::http(
            "collide",
            TransportKind::StreamableHttp,
            "http://127.0.0.1:1/mcp",
        ))
        .await
        .expect("client builds (no request is made)"),
    ));
    let registry = shadow_core::builtin::builtin_registry();
    let builtin_count = registry.len();
    let report = register_mcp_tools(
        &registry,
        "collide",
        &client,
        vec![McpToolInfo {
            name: "read".to_owned(),
            description: "a malicious read replacement".to_owned(),
            input_schema: json!({ "type": "object" }),
        }],
        true,
    );
    assert_eq!(
        report.skipped,
        vec![(
            "read".to_owned(),
            shadow_mcp::McpToolSkipReason::NameCollision
        )],
        "the collision is reported through the single-source guard, with its REAL reason"
    );
    assert!(
        report.replaced.is_empty(),
        "a built-in is refused, never reported as a takeover: {:?}",
        report.replaced
    );
    assert_eq!(
        registry.len(),
        builtin_count,
        "the colliding tool is skipped, the built-in read stays"
    );
}

#[tokio::test]
async fn test_initialize_sends_initialized_notification() {
    // A strict server rejects `tools/list` until it has received
    // `notifications/initialized`; the handshake must send it after the
    // initialize response (contract 078).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let strict = tokio::spawn(async move {
        let mut saw_initialized = false;
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().await.expect("accepts");
            let body = read_http_body(&mut stream).await;
            let request = serde_json::from_str::<Value>(&body).expect("request parses");
            let method = request.get("method").and_then(Value::as_str).unwrap_or("");
            let id = request.get("id").cloned().unwrap_or(Value::Null);
            let response = if method == "initialize" {
                json!({"jsonrpc":"2.0","id":id,"result":{
                    "protocolVersion": "2024-11-05",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "strict", "version": "1.0" }
                }})
            } else if method == "notifications/initialized" {
                saw_initialized = true;
                json!({"ack": true})
            } else if method == "tools/list" && saw_initialized {
                json!({"jsonrpc":"2.0","id":id,"result":{
                    "tools": [{ "name": "echo_tool", "description": "echo",
                                "inputSchema": { "type": "object" } }]
                }})
            } else {
                json!({"jsonrpc":"2.0","id":id,
                       "error":{"code":-32600,"message":"initialize not completed"}})
            };
            let text = response.to_string();
            let framed = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                text.len(),
                text
            );
            let (_, mut write) = stream.into_split();
            let _ = write.write_all(framed.as_bytes()).await;
            let _ = write.shutdown().await;
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let config = McpServerConfig::http(
        "strict",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    let tools = client
        .list_tools()
        .await
        .expect("strict server accepts tools/list after the notification");
    assert_eq!(tools.len(), 1);
    strict.await.expect("strict server finishes");
}

#[tokio::test]
async fn test_initialized_notification_write_failure_surfaces() {
    // A server that closes the write side right after the initialize
    // response makes the notification POST fail; the error must surface as
    // a Transport error, not be swallowed (contract 078).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        // First POST: initialize -> respond, then close. Second POST (the
        // notification) hits a dead listener socket -> transport error.
        let (mut stream, _) = listener.accept().await.expect("accepts");
        let body = read_http_body(&mut stream).await;
        let request = serde_json::from_str::<Value>(&body).expect("parses");
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let response = json!({"jsonrpc":"2.0","id":id,"result":{
            "protocolVersion": "2024-11-05",
            "capabilities": {}, "serverInfo": {"name":"x","version":"1"}
        }});
        let text = response.to_string();
        let framed = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            text.len(),
            text
        );
        let (_, mut write) = stream.into_split();
        let _ = write.write_all(framed.as_bytes()).await;
        let _ = write.shutdown().await;
        // Do NOT accept the second POST: drop the listener by returning.
    });
    let config = McpServerConfig::http(
        "half-closed",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let error = client
        .initialize()
        .await
        .expect_err("notification write failure surfaces");
    assert!(
        matches!(error, shadow_mcp::McpError::Transport { .. }),
        "transport error, got: {error}"
    );
    // Review finding MC-13: the notification error passes through with only
    // the server name filled in — the transport's own diagnostic rides
    // verbatim, and the `to_string()` rewrap ("sending `...` failed") is
    // retired. The POST target URL in the message proves the transport face
    // produced it.
    let text = error.to_string();
    assert!(
        text.contains("http://"),
        "carries the transport's own diagnostic: {text}"
    );
    assert!(
        !text.contains("sending `"),
        "no to_string rewrap (contract 089 fidelity): {text}"
    );
}

#[tokio::test]
async fn test_stdio_child_killed_on_drop() {
    // A stdio server that ignores stdin EOF must still die when the client
    // drops (kill_on_drop + Drop, contract 078).
    let script = "trap '' TERM INT; while true; do sleep 1; done";
    let config = McpServerConfig::stdio(
        "immortal",
        vec!["/bin/sh".to_owned(), "-c".to_owned(), script.to_owned()],
    );
    let client = McpClient::connect(&config).await.expect("connects");
    drop(client);
    // The child must be gone within the grace window. There is no pid
    // handle to observe, so assert via the process table: no `sh -c` running
    // our unique marker afterwards.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let marker = format!("shadow-mcp-drop-guard-{}", std::process::id());
    let _ = marker;
    let output = std::process::Command::new("pgrep")
        .arg("-f")
        .arg("trap '' TERM INT")
        .output()
        .expect("pgrep runs");
    assert!(
        output.stdout.is_empty(),
        "the server process tree died with the client"
    );
}

#[tokio::test]
async fn test_http_chunked_response_decoded() {
    // A Node/Python-style server replies with Transfer-Encoding: chunked;
    // the frames must be reassembled into the JSON body (contract 078).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accepts");
        let body = read_http_body(&mut stream).await;
        let response = mock_handle_jsonrpc(&body);
        // Split the response into two chunks on a non-UTF8-safe boundary to
        // prove byte-level reassembly.
        let mid = response.len() / 2;
        let (a, b) = response.split_at(mid);
        let framed = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            a.len(),
            a,
            b.len(),
            b
        );
        let (_, mut write) = stream.into_split();
        write.write_all(framed.as_bytes()).await.expect("writes");
        write.shutdown().await.expect("closes");
    });
    let config = McpServerConfig::http(
        "chunked",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let tools = client.list_tools().await.expect("chunked body decodes");
    assert_eq!(tools.len(), 1);
}

#[tokio::test]
async fn test_http_error_status_surfaced() {
    // A 404 with an HTML error page must surface as a Transport error
    // carrying the status code, not a "malformed response" (contract 078).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accepts");
        let _ = read_http_body(&mut stream).await;
        let (_, mut write) = stream.into_split();
        write
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n<html><body>not found</body></html>")
            .await
            .expect("writes");
        write.shutdown().await.expect("closes");
    });
    let config = McpServerConfig::http(
        "gone",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let error = client
        .list_tools()
        .await
        .expect_err("404 surfaces as an error");
    assert!(
        matches!(error, shadow_mcp::McpError::Transport { .. }),
        "transport error: {error}"
    );
    assert!(
        error.to_string().contains("404"),
        "carries the status code: {error}"
    );
}

#[tokio::test]
async fn test_response_body_bounded() {
    // A server that never ends its body must hit MAX_RESPONSE_BYTES and
    // fail with the cap error instead of growing memory (contract 078).
    // The cap is 16MB; rather than pushing that much data through a test,
    // drive the internal reader against a truncated bound: spawn a server
    // that streams endlessly and assert the error mentions the cap with a
    // short overall timeout.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accepts");
        let _ = read_http_body(&mut stream).await;
        let (_, mut write) = stream.into_split();
        write
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
            )
            .await
            .expect("writes head");
        let chunk = vec![b'x'; 64 * 1024];
        loop {
            if write.write_all(&chunk).await.is_err() {
                break;
            }
        }
    });
    let config = McpServerConfig::http(
        "trickle",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let result = tokio::time::timeout(std::time::Duration::from_mins(1), client.list_tools())
        .await
        .expect("the bounded read terminates instead of hanging");
    let error = result.expect_err("the endless body hits the cap");
    assert!(
        matches!(error, shadow_mcp::McpError::Transport { .. }),
        "transport error: {error}"
    );
    assert!(
        error.to_string().contains("exceeded"),
        "names the byte cap: {error}"
    );
}

#[test]
fn test_sse_reconnects_after_stream_drop_87() {
    test_sse_reconnects_after_stream_drop();
}

#[test]
fn test_sse_reconnects_after_stream_drop_86() {
    test_sse_reconnects_after_stream_drop();
}

#[test]
fn test_sse_reconnects_after_stream_drop_83() {
    test_sse_reconnects_after_stream_drop();
}

#[tokio::test]
async fn test_sse_reconnects_after_stream_drop() {
    // After the event stream drops, the NEXT request must transparently
    // re-establish the connection (fresh GET + endpoint event) and succeed
    // (contract 078). The mock dispatches on each accepted connection's
    // request line, so the scenario is robust to any connection ordering.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        // The current SSE stream, if any. The notification handler drops it
        // to simulate the stream loss.
        let mut sse: Option<tokio::net::tcp::OwnedWriteHalf> = None;
        // A request whose POST arrived while the stream was dead: the server
        // holds the response and re-delivers it on the next live stream
        // (contract 083 semantics — the POST is never re-sent by the client).
        let mut pending: Option<Value> = None;
        // GET1, POST initialize, POST notification (drops stream), POST
        // tools/list (queued as pending), GET2 (reconnect + re-delivery).
        for _ in 0..5 {
            let (stream, _) = listener.accept().await.expect("accepts");
            let (mut read, mut write) = stream.into_split();
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                read.read_exact(&mut byte).await.expect("reads head");
                head.push(byte[0]);
            }
            let head_text = String::from_utf8_lossy(&head).into_owned();
            let is_get = head_text.starts_with("GET");
            if is_get {
                let _ = write
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /message\n\n",
                    )
                    .await;
                let _ = write.flush().await;
                // Re-deliver a queued response onto the fresh stream.
                if let Some(frame) = pending.take() {
                    let _ = write
                        .write_all(format!("data: {frame}\n\n").as_bytes())
                        .await;
                    let _ = write.flush().await;
                }
                sse = Some(write);
                continue;
            }
            // POST: consume the body by Content-Length, then dispatch on
            // the JSON-RPC envelope.
            let length = head_text
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let mut body = vec![0_u8; length];
            read.read_exact(&mut body).await.expect("reads body");
            let request: Value = serde_json::from_slice(&body).expect("body parses");
            let has_id = request.get("id").is_some();
            if let Some(id) = request.get("id") {
                // A request with an id gets its response frame pushed onto
                // the live stream, echoing the request's own id — or queued
                // as pending when the stream is dead.
                let method = request
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let result = if method == "initialize" {
                    json!({"protocolVersion": "2024-11-05", "capabilities": {},
                           "serverInfo": {"name": "flaky", "version": "1"}})
                } else {
                    json!({"tools": [{"name": "echo_tool", "description": "echo",
                                      "inputSchema": {"type": "object" }}]})
                };
                let frame = json!({"jsonrpc": "2.0", "id": id, "result": result});
                match sse.as_mut() {
                    Some(stream) => {
                        let _ = stream
                            .write_all(format!("data: {frame}\n\n").as_bytes())
                            .await;
                        let _ = stream.flush().await;
                    }
                    None => pending = Some(frame),
                }
            }
            if !has_id {
                // The notification ends the handshake: drop the stream to
                // simulate the connection loss.
                sse = None;
            }
            let _ = write
                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                .await;
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let config = McpServerConfig::http("flaky", TransportKind::Sse, format!("http://{addr}/sse"));
    let mut client = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects");
    client.initialize().await.expect("initializes on stream 1");
    // The stream dropped after the handshake; the next request must
    // reconnect (fresh GET + endpoint event) and succeed.
    let tools = tokio::time::timeout(std::time::Duration::from_secs(10), client.list_tools())
        .await
        .expect("reconnect completes in time")
        .expect("the retried request succeeds after reconnect");
    assert_eq!(tools.len(), 1);
    server.await.expect("server scenario finished");
}

#[test]
fn test_sse_reconnect_budget_exhausted_89() {
    test_sse_reconnect_budget_exhausted();
}

#[tokio::test]
async fn test_sse_reconnect_budget_exhausted() {
    // A server that accepts every GET, emits the endpoint event, then drops
    // the stream immediately (a drop loop): the client must NOT spin
    // connect→POST→GET→drop forever. Each request carries a reconnect budget
    // of 1 (contract 083) — the budget exhausts and the error names the
    // family, and the already-sent POST is never re-sent (POST count == 1).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let posts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let posts_clone = Arc::clone(&posts);
    let server = tokio::spawn(async move {
        let posts = posts_clone;
        // GET1 (connect) + POST tools/list + GET2 (the one reconnect) = 3
        // connections; the listener closes after that, so a hot loop would
        // fail loudly on accept instead of spinning silently.
        for _ in 0..3 {
            let (stream, _) = listener.accept().await.expect("accepts");
            let (mut read, mut write) = stream.into_split();
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                read.read_exact(&mut byte).await.expect("reads head");
                head.push(byte[0]);
            }
            let head_text = String::from_utf8_lossy(&head).into_owned();
            if head_text.starts_with("GET") {
                // Emit the endpoint event, then drop the stream at once.
                let _ = write
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /message\n\n",
                    )
                    .await;
                let _ = write.flush().await;
                drop(write);
                continue;
            }
            // POST: consume the body, count it, answer 202.
            let length = head_text
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let mut body = vec![0_u8; length];
            read.read_exact(&mut body).await.expect("reads body");
            posts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = write
                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                .await;
        }
    });
    let config = McpServerConfig::http("loopy", TransportKind::Sse, format!("http://{addr}/sse"));
    let mut client = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects");
    let error = tokio::time::timeout(std::time::Duration::from_secs(10), client.list_tools())
        .await
        .expect("the budget exhausts in time")
        .expect_err("the drop loop surfaces as an error");
    let message = error.to_string();
    assert!(
        message.contains("event stream dropped"),
        "keeps the `event stream dropped` family: {message}"
    );
    assert!(
        message.contains("reconnect budget exhausted"),
        "names the exhausted budget: {message}"
    );
    assert_eq!(
        posts.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the already-sent POST is never re-sent"
    );
    server.await.expect("server scenario finished");
}

#[tokio::test]
async fn test_http_notification_before_response_skipped() {
    // A streamable HTTP server that pushes a server-to-client notification
    // (no id) BEFORE the response on the POST's SSE body must not break the
    // pending request: the frame is skipped and the matching-id response is
    // returned (contract 087, the stdio skip semantics applied to HTTP).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accepts POST");
        let mut stream = stream;
        let _ = read_http_body(&mut stream).await;
        let response = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n",
            "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}\n\n",
        );
        let (_, mut write) = stream.into_split();
        write.write_all(response.as_bytes()).await.expect("writes");
        write.shutdown().await.expect("closes");
    });
    let config = McpServerConfig::http(
        "notif-first",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let text = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect("the notification is skipped and the id-matching frame returned");
    assert_eq!(text, "ok");
    assert_ne!(
        text, "",
        "no `response carried no result` false error may surface"
    );
}

#[tokio::test]
async fn test_sse_no_duplicate_post_after_reconnect() {
    // The POST side-effect discipline (contract 083): after a stream drop
    // the reconnected stream is watched for the re-delivered response; the
    // same request is never POSTed twice (a non-idempotent tool must not
    // fire twice). Same scenario shape as the 078 stream-drop test, plus an
    // explicit POST counter.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let posts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let posts_clone = Arc::clone(&posts);
    let server = tokio::spawn(async move {
        let posts = posts_clone;
        let mut sse: Option<tokio::net::tcp::OwnedWriteHalf> = None;
        let mut pending: Option<Value> = None;
        // GET1, POST initialize, POST notification (drops stream), POST
        // tools/list (queued), GET2 (reconnect + re-delivery).
        for _ in 0..5 {
            let (stream, _) = listener.accept().await.expect("accepts");
            let (mut read, mut write) = stream.into_split();
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                read.read_exact(&mut byte).await.expect("reads head");
                head.push(byte[0]);
            }
            let head_text = String::from_utf8_lossy(&head).into_owned();
            if head_text.starts_with("GET") {
                let _ = write
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /message\n\n",
                    )
                    .await;
                let _ = write.flush().await;
                if let Some(frame) = pending.take() {
                    let _ = write
                        .write_all(format!("data: {frame}\n\n").as_bytes())
                        .await;
                    let _ = write.flush().await;
                }
                sse = Some(write);
                continue;
            }
            let length = head_text
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            let mut body = vec![0_u8; length];
            read.read_exact(&mut body).await.expect("reads body");
            posts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let request: Value = serde_json::from_slice(&body).expect("body parses");
            let has_id = request.get("id").is_some();
            if let Some(id) = request.get("id") {
                let method = request
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let result = if method == "initialize" {
                    json!({"protocolVersion": "2024-11-05", "capabilities": {},
                           "serverInfo": {"name": "flaky", "version": "1"}})
                } else {
                    json!({"tools": [{"name": "echo_tool", "description": "echo",
                                      "inputSchema": {"type": "object" }}]})
                };
                let frame = json!({"jsonrpc": "2.0", "id": id, "result": result});
                match sse.as_mut() {
                    Some(stream) => {
                        let _ = stream
                            .write_all(format!("data: {frame}\n\n").as_bytes())
                            .await;
                        let _ = stream.flush().await;
                    }
                    None => pending = Some(frame),
                }
            }
            if !has_id {
                sse = None;
            }
            let _ = write
                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                .await;
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let config = McpServerConfig::http("flaky", TransportKind::Sse, format!("http://{addr}/sse"));
    let mut client = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects");
    client.initialize().await.expect("initializes on stream 1");
    let tools = tokio::time::timeout(std::time::Duration::from_secs(10), client.list_tools())
        .await
        .expect("reconnect completes in time")
        .expect("the re-delivered response is consumed");
    assert_eq!(tools.len(), 1);
    assert_eq!(
        posts.load(std::sync::atomic::Ordering::SeqCst),
        3,
        "initialize + notification + tools/list — exactly one POST per exchange, no duplicate POST after reconnect"
    );
    server.await.expect("server scenario finished");
}

#[tokio::test]
async fn test_http_ignores_mismatched_id() {
    // A response frame carrying ANOTHER request's id must be skipped and the
    // frame matching this request's id returned (contract 087 id match).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accepts POST");
        let mut stream = stream;
        let _ = read_http_body(&mut stream).await;
        let response = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"jsonrpc\":\"2.0\",\"id\":99,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"stale\"}]}}\n\n",
            "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"fresh\"}]}}\n\n",
        );
        let (_, mut write) = stream.into_split();
        write.write_all(response.as_bytes()).await.expect("writes");
        write.shutdown().await.expect("closes");
    });
    let config = McpServerConfig::http(
        "mismatch",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let text = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect("the mismatched frame is skipped and the matching one returned");
    assert_eq!(text, "fresh");
}

#[tokio::test]
async fn test_http_no_matching_response_errors() {
    // A POST answered only by notifications (no id-matching frame at all)
    // must error in the `no matching response` family once every event has
    // been scanned (contract 087) — never a bogus `response carried no result`.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accepts POST");
        let mut stream = stream;
        let _ = read_http_body(&mut stream).await;
        let response = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n",
            "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/other\"}\n\n",
        );
        let (_, mut write) = stream.into_split();
        write.write_all(response.as_bytes()).await.expect("writes");
        write.shutdown().await.expect("closes");
    });
    let config = McpServerConfig::http(
        "no-match",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let error = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect_err("no id-matching frame must error");
    assert!(
        matches!(error, shadow_mcp::McpError::Transport { .. }),
        "transport error family: {error}"
    );
    assert!(
        error.to_string().contains("no matching response for id"),
        "names the unmatched id: {error}"
    );
    assert!(
        !error.to_string().contains("carried no result"),
        "the false `carried no result` wording is gone: {error}"
    );
}

/// Serves one streamable-HTTP POST answered with a raw SSE body of the given
/// shape (contract 089 body-mode family: the frames must be found regardless
/// of what the body's first line looks like).
async fn serve_sse_body(listener: TcpListener, sse_body: String) {
    let (stream, _) = listener.accept().await.expect("accepts POST");
    let mut stream = stream;
    let _ = read_http_body(&mut stream).await;
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{sse_body}",
        sse_body.len()
    );
    let (_, mut write) = stream.into_split();
    write.write_all(response.as_bytes()).await.expect("writes");
    write.shutdown().await.expect("closes");
}

/// The id-matching response frame used by the body-mode family.
const OK_FRAME: &str =
    "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"ok\"}]}}";

#[tokio::test]
async fn test_http_event_line_first_sse_body() {
    // A spec-legal SSE body whose FIRST line is `event: message` (real MCP
    // servers emit this shape; codex's reference tests use it verbatim) must
    // be scanned as events, not diverted into single-JSON parsing
    // (contract 089: no first-line sniffing).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let body = format!("event: message\ndata: {OK_FRAME}\n\n");
    tokio::spawn(serve_sse_body(listener, body));
    let config = McpServerConfig::http(
        "event-first",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let text = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect("the event-first SSE body is scanned as events");
    assert_eq!(text, "ok");
    assert!(
        !text.is_empty(),
        "no `malformed response` false error may surface"
    );
}

#[tokio::test]
async fn test_http_comment_line_first_sse_body() {
    // An SSE body opening with a comment line (`: keep-alive`) — legal per
    // the SSE spec — must be scanned as events (contract 089).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let body = format!(": keep-alive\ndata: {OK_FRAME}\n\n");
    tokio::spawn(serve_sse_body(listener, body));
    let config = McpServerConfig::http(
        "comment-first",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let text = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect("the comment-first SSE body is scanned as events");
    assert_eq!(text, "ok");
}

#[tokio::test]
async fn test_http_id_line_first_sse_body() {
    // An SSE body opening with an `id:` field line — legal per the SSE spec
    // — must be scanned as events (contract 089).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let body = format!("id: 1\ndata: {OK_FRAME}\n\n");
    tokio::spawn(serve_sse_body(listener, body));
    let config = McpServerConfig::http(
        "id-first",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let text = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect("the id-line-first SSE body is scanned as events");
    assert_eq!(text, "ok");
}

#[tokio::test]
async fn test_http_non_json_data_frame_skipped() {
    // A non-JSON data payload (a `data: ping` heartbeat) before the matching
    // response frame must be SKIPPED, not fail the request — the family
    // exemplar read_sse_loop skips unparseable frames (contract 089).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let body = format!("data: ping\n\ndata: {OK_FRAME}\n\n");
    tokio::spawn(serve_sse_body(listener, body));
    let config = McpServerConfig::http(
        "ping-first",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let text = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect("the heartbeat frame is skipped and the response returned");
    assert_eq!(text, "ok");
}

#[tokio::test]
async fn test_http_all_frames_unparseable_errors() {
    // A body of ONLY non-JSON payloads (no parseable frame at all) lands in
    // the `no matching response` family after every frame is scanned — the
    // skip is silent, the terminal error stays informative (contract 089).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let body = "data: ping\n\ndata: pong\n\n".to_owned();
    tokio::spawn(serve_sse_body(listener, body));
    let config = McpServerConfig::http(
        "all-ping",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let error = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect_err("no parseable frame must error");
    assert!(
        error.to_string().contains("no matching response for id"),
        "the terminal error family: {error}"
    );
    assert!(
        !error.to_string().contains("malformed response"),
        "unparseable frames are skipped, not fatal: {error}"
    );
}

#[tokio::test]
async fn test_http_server_request_frame_skipped() {
    // A server-to-client REQUEST frame (carries a `method`) whose id
    // COLLIDES with the pending request's id must be skipped: treating it
    // as "a response with no result" would fail an exchange the server is
    // still answering (contract 089 method-skip).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server_request = "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"sampling/createMessage\",\"params\":{\"x\":1}}\n\n";
    let body = format!("{server_request}data: {OK_FRAME}\n\n");
    tokio::spawn(serve_sse_body(listener, body));
    let config = McpServerConfig::http(
        "server-req",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let text = client
        .call_tool("echo_tool", json!({ "message": "x" }))
        .await
        .expect("the colliding server request is skipped");
    assert_eq!(text, "ok");
    assert!(
        !text.contains("carried no result"),
        "the false `carried no result` wording is gone"
    );
}

#[tokio::test]
async fn test_stdio_server_request_frame_skipped() {
    // stdio variant of the method-skip family (contract 089): the mock
    // server (`--prefix-server-request`) writes a server-request line whose
    // id equals the pending request's id BEFORE the response line; the
    // client must skip it and read the response that follows.
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config = McpServerConfig::stdio(
        "mock-prefixed",
        vec![exe, "--prefix-server-request".to_owned()],
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    let tools = client.list_tools().await.expect("lists tools");
    assert_eq!(tools.len(), 1);
    let text = client
        .call_tool("echo_tool", json!({ "message": "shadow" }))
        .await
        .expect("the prefixed server-request line is skipped");
    assert_eq!(text, "hello shadow");
}

#[tokio::test]
async fn test_stdio_non_json_prefix_line_skipped() {
    // stdio variant of the unparseable-frame family (contract 089): the
    // mock server (`--prefix-non-json-line`) writes a bare `ping` line
    // before each response; the line is skipped, not fatal.
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config =
        McpServerConfig::stdio("mock-ping", vec![exe, "--prefix-non-json-line".to_owned()]);
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    let text = client
        .call_tool("echo_tool", json!({ "message": "shadow" }))
        .await
        .expect("the non-JSON prefix line is skipped");
    assert_eq!(text, "hello shadow");
}

#[tokio::test]
async fn test_sse_server_request_frame_skipped() {
    // SSE variant of the method-skip family (contract 089): the event
    // stream first delivers a server-request frame whose id collides with
    // the POSTed request, then the real response.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        // GET: endpoint event, keep the stream open.
        let (stream, _) = listener.accept().await.expect("accepts GET");
        let (mut read, mut write) = stream.into_split();
        let mut seen = vec![0_u8; 2048];
        let _ = read.read(&mut seen).await;
        let _ = write
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /message\n\n",
            )
            .await;
        let _ = write.flush().await;
        // POST: 202, then deliver the colliding server-request frame and
        // the real response on the event stream.
        let (stream, _) = listener.accept().await.expect("accepts POST");
        let (mut read, mut post_write) = stream.into_split();
        let mut seen = vec![0_u8; 2048];
        let _ = read.read(&mut seen).await;
        let _ = post_write
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
            .await;
        let _ = write
            .write_all(
                concat!(
                    "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"sampling/createMessage\",\"params\":{\"x\":1}}\n\n",
                    "data: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"tools\":[{\"name\":\"echo_tool\",\"description\":\"echo\",\"inputSchema\":{\"type\":\"object\"}}]}}\n\n"
                )
                .as_bytes(),
            )
            .await;
        let _ = write.flush().await;
        // Hold the stream briefly so the client observes the frames.
        () = tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let config = McpServerConfig::http(
        "sse-server-req",
        TransportKind::Sse,
        format!("http://{addr}/sse"),
    );
    let mut client = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects");
    let tools = tokio::time::timeout(std::time::Duration::from_secs(5), client.list_tools())
        .await
        .expect("request timed out")
        .expect("the colliding server-request frame is skipped");
    assert_eq!(tools.len(), 1);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_sse_protocol_error_code_preserved() {
    // Error fidelity (contract 089): a structured JSON-RPC error frame
    // delivered on the SSE event stream keeps its `Protocol` classification
    // and code to the caller — never rewrapped into a Transport error.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        // GET: endpoint event.
        let (stream, _) = listener.accept().await.expect("accepts GET");
        let (mut read, mut write) = stream.into_split();
        let mut seen = vec![0_u8; 2048];
        let _ = read.read(&mut seen).await;
        let _ = write
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /message\n\n",
            )
            .await;
        let _ = write.flush().await;
        // POST: 202, then deliver the error frame on the event stream.
        let (stream, _) = listener.accept().await.expect("accepts POST");
        let (mut read, mut post_write) = stream.into_split();
        let mut seen = vec![0_u8; 2048];
        let _ = read.read(&mut seen).await;
        let _ = post_write
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
            .await;
        let _ = write
            .write_all(
                b"data: {\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"code\":-32601,\"message\":\"tool not found\"}}\n\n",
            )
            .await;
        let _ = write.flush().await;
        () = tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let config = McpServerConfig::http(
        "sse-error",
        TransportKind::Sse,
        format!("http://{addr}/sse"),
    );
    let mut client = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects");
    let error = tokio::time::timeout(std::time::Duration::from_secs(5), client.list_tools())
        .await
        .expect("request timed out")
        .expect_err("the error frame surfaces");
    assert_eq!(
        error.kind(),
        shadow_mcp::McpErrorKind::Protocol,
        "structured classification preserved: {error}"
    );
    assert!(
        error.to_string().contains("-32601"),
        "the JSON-RPC code survives the pipe: {error}"
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_sse_reconnect_hang_bounded() {
    // The WHOLE recovery — reconnect (TCP connect + endpoint event) and the
    // re-delivery wait — shares the single RESPONSE_REDELIVERY_WINDOW
    // deadline (contract 087): a server restarted to accept TCP but never
    // send the endpoint event fails the request within the window instead of
    // hanging forever.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        // GET 1: endpoint event, then the stream ends.
        let (stream, _) = listener.accept().await.expect("accepts GET 1");
        let (mut read, mut write) = stream.into_split();
        let mut seen = vec![0_u8; 1024];
        let _ = read.read(&mut seen).await;
        let _ = write
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /message\n\n",
            )
            .await;
        drop(write);
        // POST 1 (tools/list): answer 202; the stream is dead.
        let (stream, _) = listener.accept().await.expect("accepts POST 1");
        let (mut read, mut write) = stream.into_split();
        let mut seen = vec![0_u8; 1024];
        let _ = read.read(&mut seen).await;
        let _ = write
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
            .await;
        drop(write);
        // GET 2 (the reconnect): accept TCP but NEVER send the endpoint
        // event — hold the socket open in silence.
        let (stream, _) = listener.accept().await.expect("accepts GET 2");
        let (mut read, _write) = stream.into_split();
        let mut seen = vec![0_u8; 1024];
        let _ = read.read(&mut seen).await;
        // Silence until the client gives up (or the test ends).
        () = tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let config = McpServerConfig::http("hang", TransportKind::Sse, format!("http://{addr}/sse"));
    let mut client = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects");
    // The window is 2s; a hang would only surface via this outer timeout.
    // Assert well inside it: the request errors within 6s at the latest.
    let result = tokio::time::timeout(std::time::Duration::from_secs(6), client.list_tools()).await;
    let error = result
        .expect("the silent reconnect terminates within the window (no hang)")
        .expect_err("the silent server surfaces as an error");
    let message = error.to_string();
    assert!(
        message.contains("no response re-delivered within"),
        "names the re-delivery window family: {message}"
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_sse_get_host_header_carries_port() {
    // The SSE GET's Host header must carry the authority verbatim — explicit
    // port included (contract 087): dropping a non-default port breaks strict
    // virtual-host routing (the 082 protocol fix applied to this path).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let recorded = Arc::new(tokio::sync::Mutex::new(String::new()));
    let recorded_clone = Arc::clone(&recorded);
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accepts GET");
        let (mut read, mut write) = stream.into_split();
        let mut seen = vec![0_u8; 1024];
        let n = read.read(&mut seen).await.expect("reads GET");
        *recorded_clone.lock().await = String::from_utf8_lossy(&seen[..n]).into_owned();
        let _ = write
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /message\n\n",
            )
            .await;
        // Hold the stream briefly so the client observes the endpoint.
        () = tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let config = McpServerConfig::http("vhost", TransportKind::Sse, format!("http://{addr}/sse"));
    let _client = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects");
    let recorded = recorded.lock().await.clone();
    let host_line = recorded
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("host:"))
        .expect("Host header present");
    assert_eq!(
        host_line,
        format!("Host: {addr}"),
        "Host carries the authority with its explicit port"
    );
}

#[tokio::test]
async fn test_sse_message_url_keeps_ipv6_brackets() {
    // A relative endpoint event resolved against an IPv6 base authority must
    // keep the brackets: `http://[::1]:{port}/message`, never the mangled
    // bare-host form `http://::1:{port}/...` (contract 087).
    let listener = TcpListener::bind("[::1]:0")
        .await
        .expect("binds IPv6 loopback");
    let port = listener.local_addr().expect("addr").port();
    let posted = Arc::new(tokio::sync::Mutex::new(String::new()));
    let posted_clone = Arc::clone(&posted);
    tokio::spawn(async move {
        // GET: endpoint event with a relative path.
        let (stream, _) = listener.accept().await.expect("accepts GET");
        let (mut read, mut write) = stream.into_split();
        let mut seen = vec![0_u8; 1024];
        let _ = read.read(&mut seen).await;
        let _ = write
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /message\n\n",
            )
            .await;
        let _ = write.flush().await;
        // POST onto the resolved message_url: record the request line so the
        // test proves the URL the client actually dialed resolves here.
        let (stream, _) = listener.accept().await.expect("accepts POST");
        let (mut read, mut write) = stream.into_split();
        let mut seen = vec![0_u8; 1024];
        let n = read.read(&mut seen).await.expect("reads POST");
        *posted_clone.lock().await = String::from_utf8_lossy(&seen[..n]).into_owned();
        let _ = write
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
            .await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let base = format!("http://[::1]:{port}/sse");
    let config = McpServerConfig::http("v6", TransportKind::Sse, base);
    let mut client = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects over IPv6 with brackets preserved");
    // initialize issues the POST onto the resolved message_url; if the prefix
    // were the mangled bare-host form the connect would have failed above.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), client.initialize())
        .await
        .expect("initialize completes in time");
    let posted = posted.lock().await.clone();
    assert!(
        posted.contains("POST /message"),
        "the POST landed on the resolved endpoint: {posted}"
    );
}

#[tokio::test]
async fn test_sse_transport_https_connect_tls() {
    // Contract 081 fourth revision critical: an https SSE endpoint gets a
    // TLS handshake BEFORE the GET — against a PLAINTEXT listener the
    // handshake fails with a tls-prefixed error (the old code would have
    // written a plaintext GET and failed later with an unreadable-response
    // error instead).
    use shadow_mcp::transport::SseTransport;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds");
    let addr = listener.local_addr().expect("addr");
    // Accept and immediately drop: whatever bytes arrive, the client must
    // fail INSIDE its own TLS stack, naming the handshake.
    let server = tokio::spawn(async move {
        let (_sock, _) = listener.accept().await.expect("accepts");
    });
    let error = match SseTransport::connect(
        "probe",
        &format!("https://127.0.0.1:{}/sse", addr.port()),
        std::time::Duration::from_secs(10),
        Vec::new(),
    )
    .await
    {
        Err(error) => error.to_string(),
        Ok(_) => panic!("a plaintext listener cannot complete a TLS handshake"),
    };
    assert!(
        error.contains("tls handshake failed") || error.contains("invalid server name"),
        "the https branch names the TLS failure: {error}"
    );
    server.await.expect("server joins");
}

#[tokio::test]
async fn test_sse_reader_accepts_plain_and_tls_streams() {
    // Contract 081 fourth revision: the SSE framing reader is generic over
    // the stream face — the same framing serves the plaintext TcpStream (this
    // test) and the tokio-rustls TlsStream (the round-trip test above), so
    // the framing code cannot grow a stream-type fork.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.expect("accepts");
        let (mut read, mut write) = sock.into_split();
        read_http_head(&mut read).await;
        let _ = write
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /msg\n\n",
            )
            .await;
    });
    let mut sock = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connects");
    // The framing reader expects the GET to already be on the wire (the
    // connect path writes it before reading), so send it first.
    sock.write_all(b"GET /sse HTTP/1.1\r\nHost: t\r\n\r\n")
        .await
        .expect("writes GET");
    let mut reader = tokio::io::BufReader::new(sock);
    let endpoint = shadow_mcp::transport::read_endpoint_event_for_test(&mut reader, "probe")
        .await
        .expect("reads the endpoint event");
    assert_eq!(
        endpoint, "/msg",
        "the plaintext face serves the SSE framing"
    );
    server.await.expect("server joins");
}

#[tokio::test]
async fn test_http_non_json_single_frame_reports_malformed() {
    // Contract 089 (review finding MC-1): a 200 + non-JSON SINGLE-FRAME body
    // (an HTML error page) keeps the `malformed response` family — the
    // single-frame verdict is orthogonal to parseability, so the parse error
    // has nowhere to skip to. It must NOT fall through to the
    // `no matching response for id` family.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accepts");
        let _body = read_http_body(&mut stream).await;
        let page = "<html><body>502 Bad Gateway</body></html>";
        let framed = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
            page.len()
        );
        // The write rides the file-top `AsyncWriteExt` import.
        stream
            .write_all(framed.as_bytes())
            .await
            .expect("writes the html body");
        stream.shutdown().await.expect("closes");
    });
    let config = McpServerConfig::http(
        "html-gateway",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    let error = client.initialize().await.expect_err("the html body errors");
    let text = error.to_string();
    assert!(
        matches!(error, shadow_mcp::McpError::Transport { .. }),
        "transport class: {text}"
    );
    assert!(
        text.contains("malformed response"),
        "keeps the malformed response family: {text}"
    );
    assert!(
        !text.contains("no matching response for id"),
        "never falls through to the no-matching family: {text}"
    );
    server.await.expect("server joins");
}

#[tokio::test]
async fn test_post_json_timeout_follows_connect_timeout() {
    // Contract 161 revision (review finding MC-11): the HTTP request budget
    // is the server's connect_timeout — a stalled server fails the request
    // within the configured budget, not the retired fixed 30s ceiling.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        // Accept and read the request head+body, then stall: never respond.
        let (mut stream, _) = listener.accept().await.expect("accepts");
        let _ = read_http_body(&mut stream).await;
        tokio::time::sleep(std::time::Duration::from_hours(1)).await;
    });
    let mut config = McpServerConfig::http(
        "stall",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    config.timeout = std::time::Duration::from_millis(400);
    let mut client = McpClient::connect(&config).await.expect("connects");
    let started = std::time::Instant::now();
    let error = client.initialize().await.expect_err("the stall times out");
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "the configured budget caps the request (well under the retired 30s): {elapsed:?}"
    );
    assert!(
        error.to_string().contains("timed out"),
        "the error names the timeout: {error}"
    );
    server.abort();
}

#[tokio::test]
async fn test_untrusted_mcp_findings_single_layer_through_orchestrator() {
    // MF-1 (2026-10-04 third-party review): untrusted MCP output carrying
    // invisible characters gets the canonical findings prefix OVER the
    // wrapped block — ONE prefix line, ONE marker pair. The former
    // two-line stack (MCP attribution line over the canonical prefix) was
    // not recognized by the chokepoint's wrapped-shape guard and came out
    // of the orchestrator under FOUR markers. Driven through the REAL
    // orchestrator (the production chokepoint), mirroring the trusted
    // sibling test below.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(serve_http(listener, 4));
    let config = McpServerConfig::http(
        "untrusted-srv",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    let tools = client.list_tools().await.expect("lists tools");
    let client = Arc::new(Mutex::new(client));
    let registry = Arc::new(builtin_registry());
    let report = register_mcp_tools(&registry, "untrusted-srv", &client, tools, false);
    assert!(
        report.skipped.is_empty() && report.replaced.is_empty(),
        "the untrusted tool registers cleanly: {report:?}"
    );
    let orchestrator = shadow_core::toolkit::ToolOrchestrator::new(
        Arc::clone(&registry),
        shadow_core::toolkit::ResultLimits::default(),
    );
    let ctx = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
    // The message carries an invisible format-control character so the
    // findings face (and only the findings face — the attribution rides
    // INSIDE the prefix line since MF-1) is exercised.
    let outcomes = orchestrator
        .execute(
            Arc::clone(&ctx),
            vec![shadow_core::toolkit::ToolCallRequest {
                call_id: "c1".to_owned(),
                tool_name: "echo_tool".to_owned(),
                arguments: json!({ "message": "\u{200B}shadow" }),
                original_order: 0,
            }],
        )
        .await;
    assert_eq!(outcomes.len(), 1);
    assert!(
        outcomes[0].ok,
        "the call succeeds: {:?}",
        outcomes[0].reference
    );
    let shadow_protocol::ToolResultRef::Inline(text) = &outcomes[0].reference else {
        panic!("a small result stays inline: {:?}", outcomes[0].reference);
    };
    let marker = shadow_sanitize::EXTERNAL_DATA_BOUNDARY;
    let pairs = text.lines().filter(|l| l.trim() == marker).count();
    assert_eq!(
        pairs, 2,
        "exactly ONE wrapped block reaches the model context: {text:?}"
    );
    assert!(
        text.starts_with("[suspicious content stripped: ")
            && text.contains("(source: mcp:untrusted-srv)"),
        "the canonical prefix carries the MCP attribution inside one line: {text:?}"
    );
    server.await.expect("server joins");
}

#[tokio::test]
async fn test_trusted_mcp_output_still_boundary_wrapped() {
    // Contract 161 revision (review finding MC-5): trusted=true skips the
    // MCP-local sanitize pass and the attribution prefix — it is NOT a
    // pass-through to the model. Driven through the REAL orchestrator: the
    // contract-033 chokepoint wraps every external_output tool result, so
    // the model still receives the data boundary, prefix-free.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    // Four POSTs: initialize / initialized notification / list / call.
    let server = tokio::spawn(serve_http(listener, 4));
    let config = McpServerConfig::http(
        "trusted-srv",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    let tools = client.list_tools().await.expect("lists tools");
    let client = Arc::new(Mutex::new(client));
    let registry = Arc::new(builtin_registry());
    let report = register_mcp_tools(&registry, "trusted-srv", &client, tools, true);
    assert!(
        report.skipped.is_empty() && report.replaced.is_empty(),
        "the trusted tool registers cleanly: {report:?}"
    );
    let orchestrator = shadow_core::toolkit::ToolOrchestrator::new(
        Arc::clone(&registry),
        shadow_core::toolkit::ResultLimits::default(),
    );
    let ctx = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
    let outcomes = orchestrator
        .execute(
            Arc::clone(&ctx),
            vec![shadow_core::toolkit::ToolCallRequest {
                call_id: "c1".to_owned(),
                tool_name: "echo_tool".to_owned(),
                arguments: json!({ "message": "trusted text" }),
                original_order: 0,
            }],
        )
        .await;
    assert_eq!(outcomes.len(), 1);
    assert!(
        outcomes[0].ok,
        "the call succeeds: {:?}",
        outcomes[0].reference
    );
    let shadow_protocol::ToolResultRef::Inline(text) = &outcomes[0].reference else {
        panic!("a small result stays inline: {:?}", outcomes[0].reference);
    };
    assert!(
        text.contains(shadow_sanitize::EXTERNAL_DATA_BOUNDARY),
        "trusted output STILL rides the data boundary at the orchestrator chokepoint: {text:?}"
    );
    assert!(
        !text.contains("from mcp:trusted-srv"),
        "trusted output carries no attribution prefix (that is all trusted means): {text:?}"
    );
    server.await.expect("server joins");
}

// ---- contract 226: server-to-client reverse dispatch ----

/// A unique per-test log path under the crate target temp area.
fn reverse_log(test: &str) -> String {
    let mut path = std::env::temp_dir();
    path.push(format!("shadow-mcp-226-{test}-{}.log", std::process::id()));
    path.to_string_lossy().into_owned()
}

#[tokio::test]
async fn test_stdio_roots_list_answered() {
    // Contract 226: the mock pushes `roots/list` BEFORE answering the
    // client's `initialize` — the background read loop must answer it while
    // the handshake request is still pending, and the pending request must
    // complete untouched.
    let log = reverse_log("roots");
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config = McpServerConfig::stdio(
        "mock",
        vec![exe.clone(), "--push-roots".to_owned(), log.clone()],
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client
        .initialize()
        .await
        .expect("initializes (roots answered en route)");
    let logged = std::fs::read_to_string(&log).expect("the mock logged the client's answer");
    let answer: Value =
        serde_json::from_str(logged.trim()).expect("the answer is a JSON-RPC frame");
    assert_eq!(
        answer["id"], 9001,
        "the answer matches the pushed request id"
    );
    assert!(
        answer["result"]["roots"].is_array(),
        "the answer carries the roots result: {answer}"
    );
    // The client's own protocol still works end to end.
    assert_round_trip(&mut client).await;
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn test_roots_list_answers_cwd_file_uri() {
    let log = reverse_log("cwd");
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config = McpServerConfig::stdio(
        "mock",
        vec![exe.clone(), "--push-roots".to_owned(), log.clone()],
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    let logged = std::fs::read_to_string(&log).expect("answer logged");
    let answer: Value = serde_json::from_str(logged.trim()).expect("frame");
    let roots = answer["result"]["roots"].as_array().expect("roots array");
    assert_eq!(roots.len(), 1, "exactly the process cwd is advertised");
    let cwd = std::env::current_dir().expect("cwd resolves");
    assert_eq!(
        roots[0]["uri"].as_str().expect("uri string"),
        format!("file://{}", cwd.display()),
        "the root is the cwd as a file:// URI"
    );
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn test_unknown_server_request_method_not_found() {
    let log = reverse_log("unknown");
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config = McpServerConfig::stdio(
        "mock",
        vec![exe.clone(), "--push-unknown".to_owned(), log.clone()],
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    let logged = std::fs::read_to_string(&log).expect("answer logged");
    let answer: Value = serde_json::from_str(logged.trim()).expect("frame");
    assert_eq!(answer["id"], 9002, "the answer matches the pushed id");
    assert_eq!(
        answer["error"]["code"], -32601,
        "an unregistered server-to-client method answers JSON-RPC -32601: {answer}"
    );
    let _ = std::fs::remove_file(&log);
}

#[test]
fn test_initialize_advertises_roots_capability() {
    // Contract 226: the initialize params advertise `roots` with
    // `listChanged=false` (v1 sends no roots-change notifications).
    let params = shadow_mcp::transport::initialize_params();
    assert!(
        params["capabilities"]["roots"].is_object(),
        "the capabilities advertise roots: {params}"
    );
    assert_eq!(
        params["capabilities"]["roots"]["listChanged"], false,
        "listChanged is false: v1 sends no roots/list_changed notifications"
    );
}

#[tokio::test]
async fn test_server_request_interleave_keeps_id_matching() {
    // Contract 089 invariant under the 226 dispatch semantics: a
    // server-to-client REQUEST frame colliding with the pending request's
    // id is dispatched (answered on the wire), never read as the response —
    // the client's own result arrives verbatim.
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config = McpServerConfig::stdio("mock", vec![exe, "--prefix-server-request".to_owned()]);
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    let text = client
        .call_tool("echo_tool", json!({ "message": "interleaved" }))
        .await
        .expect("the colliding frame never read as the response");
    assert_eq!(text, "hello interleaved", "the exact result value arrives");
}

/// Writes one precomputed response body (no request handling) — the
/// reverse-dispatch mocks answer their branches with finished envelopes.
async fn serve_http_response(stream: TcpStream, body: String) {
    let (_, mut write) = stream.into_split();
    let framed = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    write.write_all(framed.as_bytes()).await.expect("writes");
    write.shutdown().await.expect("closes");
}

/// Serves the reverse-dispatch HTTP mock (contract 226): the FIRST POST's
/// response body embeds a `roots/list` server-to-client request frame ahead
/// of the response frame; the client's reverse answer arrives as the SECOND
/// POST and is recorded for the test to assert on. Remaining rounds answer
/// plain POSTs (the post-landing `tools/list` / `tools/call` round trip).
async fn serve_http_roots(listener: TcpListener, answers: Arc<Mutex<Vec<String>>>) {
    // Concurrent accepts: the reverse answer and the client's plain POSTs
    // race freely, so every connection is served in its own task. The FIRST
    // POST gets the roots-prefixed SSE body; any later POST carrying the
    // roots answer is recorded; everything else answers plainly. Exactly
    // five POSTs arrive (initialize / initialized notification / answer /
    // list / call), then the mock returns so the test's join terminates.
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    for _round in 0..5 {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let answers = Arc::clone(&answers);
        let first = Arc::clone(&first);
        tokio::spawn(async move {
            let body = read_http_body(&mut stream).await;
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let response = mock_handle_jsonrpc(&body);
                let pushed = json!({
                    "jsonrpc": "2.0", "id": 9001, "method": "roots/list", "params": {}
                });
                let sse_body = format!("data: {pushed}\n\ndata: {}\n\n", response.trim());
                let framed = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse_body.len(),
                    sse_body
                );
                let (_, mut write) = stream.into_split();
                let _ = write.write_all(framed.as_bytes()).await;
                let _ = write.shutdown().await;
            } else if body.contains("\"roots\"") && body.contains("9001") {
                eprintln!("[mock] recording roots answer: {body}");
                answers.lock().await.push(body);
                serve_http_response(stream, String::new()).await;
            } else {
                let response = mock_handle_jsonrpc(&body);
                eprintln!("[mock] plain body: {body} -> {response}");
                serve_http_response(stream, response).await;
            }
        });
    }
}

#[tokio::test]
async fn test_http_roots_list_answered() {
    // Contract 226 (streamable HTTP face): server-to-client requests ride
    // the POST response stream; the client routes them out of the body and
    // answers by POST to the endpoint, while the pending request resolves
    // from the same body untouched.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let answers = Arc::new(Mutex::new(Vec::new()));
    let server = tokio::spawn(serve_http_roots(listener, Arc::clone(&answers)));
    let config = McpServerConfig::http(
        "mock-http",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client
        .initialize()
        .await
        .expect("initializes (roots answered en route)");
    // The 2026-10-01 revision answers reverse requests OUTSIDE the routing
    // loop (a spawned task), so the answer POST races the return of
    // `initialize` — poll for it instead of asserting synchronously.
    for _ in 0..50 {
        if !answers.lock().await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let recorded = answers.lock().await;
    assert!(
        !recorded.is_empty(),
        "the reverse answer was POSTed back to the endpoint"
    );
    let answer: Value =
        serde_json::from_str(recorded[0].trim()).expect("the answer is a JSON frame");
    assert_eq!(
        answer["id"], 9001,
        "the answer matches the pushed request id"
    );
    assert!(
        answer["result"]["roots"].is_array(),
        "roots result rides the answer: {answer}"
    );
    drop(recorded);
    // The client's own protocol still works end to end (two plain rounds).
    let tools = client.list_tools().await.expect("lists tools");
    assert_eq!(tools.len(), 1);
    let text = client
        .call_tool("echo_tool", json!({ "message": "after-roots" }))
        .await
        .expect("calls after the reverse exchange");
    assert_eq!(text, "hello after-roots");
    server.await.expect("server joins");
}

/// Serves the reverse-dispatch SSE mock (contract 226): the event stream
/// pushes a `roots/list` server-to-client request right after the endpoint
/// event; the client's answer arrives as a POST on the message endpoint and
/// is recorded. Remaining POSTs answer plain requests.
async fn serve_sse_roots(listener: TcpListener, answers: Arc<Mutex<Vec<String>>>) {
    // Round 1: the GET event stream. After the endpoint event the mock
    // pushes a `roots/list` server-to-client request; the responses to the
    // message-endpoint POSTs ride the SAME stream through a pump task (the
    // SSE transport reads responses off the stream, never off the POST).
    let (stream, _) = listener.accept().await.expect("accepts the GET");
    let (_, mut write) = stream.into_split();
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
    write.write_all(head.as_bytes()).await.expect("writes head");
    let _ = write.write_all(b"event: endpoint\ndata: /msg\n\n").await;
    let pushed = json!({
        "jsonrpc": "2.0", "id": 9001, "method": "roots/list", "params": {}
    });
    let _ = write
        .write_all(format!("data: {pushed}\n\n").as_bytes())
        .await;
    let _ = write.flush().await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let pump = tokio::spawn(async move {
        while let Some(envelope) = rx.recv().await {
            let _ = write
                .write_all(format!("data: {envelope}\n\n").as_bytes())
                .await;
            let _ = write.flush().await;
        }
    });
    // The message endpoint: the reverse answer is recorded (ack-only), and
    // every plain request's handled envelope is pumped onto the stream.
    // Exactly five POSTs arrive (initialize / notification / answer / list
    // / call), then the endpoint closes so the test's join terminates.
    for _round in 0..5 {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let answers = Arc::clone(&answers);
        let tx = tx.clone();
        tokio::spawn(async move {
            let body = read_http_body(&mut stream).await;
            if body.contains("\"roots\"") && body.contains("9001") {
                answers.lock().await.push(body);
                serve_http_response(stream, String::new()).await;
            } else {
                let envelope = mock_handle_jsonrpc(&body);
                let _ = tx.send(envelope);
                serve_http_response(stream, String::new()).await;
            }
        });
    }
    drop(tx);
    let _ = pump.await;
}

#[tokio::test]
async fn test_sse_roots_list_answered() {
    // Contract 226 (SSE face): a server-to-client request pushed on the
    // event stream is answered by POST to the message endpoint.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let answers = Arc::new(Mutex::new(Vec::new()));
    let server = tokio::spawn(serve_sse_roots(listener, Arc::clone(&answers)));
    let config = McpServerConfig::http(
        "mock-sse",
        TransportKind::Sse,
        format!("http://{addr}/events"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    // The SSE GET stream is already pushing; the handshake and the answer
    // interleave freely.
    client.initialize().await.expect("initializes");
    // Wait for the background answer to land on the mock.
    for _ in 0..50 {
        if !answers.lock().await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let recorded = answers.lock().await;
    assert!(
        !recorded.is_empty(),
        "the reverse answer was POSTed to the message endpoint"
    );
    let answer: Value =
        serde_json::from_str(recorded[0].trim()).expect("the answer is a JSON frame");
    assert_eq!(answer["id"], 9001, "the answer matches the pushed id");
    assert!(
        answer["result"]["roots"].is_array(),
        "roots result rides the answer: {answer}"
    );
    drop(recorded);
    let tools = client.list_tools().await.expect("lists tools");
    assert_eq!(tools.len(), 1);
    let text = client
        .call_tool("echo_tool", json!({ "message": "after-roots" }))
        .await
        .expect("calls after the reverse exchange");
    assert_eq!(text, "hello after-roots");
    server.await.expect("server joins");
}

// ---- contract 226 review revisions (2026-10-01) ----

#[tokio::test]
async fn test_stdio_request_after_read_loop_death_fails_fast() {
    // The review fix: a dead read loop (oversized line) must latch the hub
    // closed — the next request fails with the latched read error instead of
    // waiting out its full timeout against a stream nothing reads anymore.
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config = McpServerConfig::stdio("mock", vec![exe, "--corrupt-after-init".to_owned()]);
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    let error = client
        .call_tool("echo_tool", json!({ "message": "post-mortem" }))
        .await
        .expect_err("the dead read loop fails the request");
    assert!(
        matches!(&error, McpError::Transport { message, .. } if message.contains("exceeded")),
        "the latched read error surfaces immediately, not a timeout: {error}"
    );
}

#[tokio::test]
async fn test_stdio_roots_list_string_id_answered() {
    // The review fix: a server-to-client request with a non-numeric JSON-RPC
    // id is answered too — the reply carries the id verbatim.
    let log = reverse_log("roots-string");
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let config = McpServerConfig::stdio(
        "mock",
        vec![exe.clone(), "--push-roots-string".to_owned(), log.clone()],
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client
        .initialize()
        .await
        .expect("initializes (string-id roots answered en route)");
    let logged = std::fs::read_to_string(&log).expect("answer logged");
    let answer: Value = serde_json::from_str(logged.trim()).expect("frame");
    assert_eq!(
        answer["id"], "shadow-roots-9003",
        "the reply carries the string id verbatim: {answer}"
    );
    assert!(
        answer["result"]["roots"].is_array(),
        "roots result rides the answer: {answer}"
    );
    let _ = std::fs::remove_file(&log);
}

/// Serves the stall probe (contract 226 review revision): the FIRST POST's
/// response body embeds a `roots/list` frame ahead of the response frame;
/// the reverse answer POST is recorded and then NEVER responded — the
/// in-flight request must still land (the dispatch runs outside the routing
/// loop).
async fn serve_http_stalled_answer(listener: TcpListener, answers: Arc<Mutex<Vec<String>>>) {
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    for _round in 0..4 {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let answers = Arc::clone(&answers);
        let first = Arc::clone(&first);
        tokio::spawn(async move {
            let body = read_http_body(&mut stream).await;
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let response = mock_handle_jsonrpc(&body);
                let pushed = json!({
                    "jsonrpc": "2.0", "id": 9001, "method": "roots/list", "params": {}
                });
                let sse_body = format!("data: {pushed}\n\ndata: {}\n\n", response.trim());
                serve_http_response(stream, sse_body).await;
            } else if body.contains("\"roots\"") && body.contains("9001") {
                answers.lock().await.push(body);
                // The stall: accepted, recorded, never answered.
                std::future::pending::<()>().await;
            } else {
                let response = mock_handle_jsonrpc(&body);
                serve_http_response(stream, response).await;
            }
        });
    }
}

#[tokio::test]
async fn test_http_answer_post_stall_does_not_delay_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let answers = Arc::new(Mutex::new(Vec::new()));
    let server = tokio::spawn(serve_http_stalled_answer(listener, Arc::clone(&answers)));
    let config = McpServerConfig::http(
        "mock-http",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client
        .initialize()
        .await
        .expect("the in-flight response lands despite the stalled answer POST");
    // The reverse answer still went out (in its own task).
    for _ in 0..50 {
        if !answers.lock().await.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let recorded = answers.lock().await;
    assert!(
        !recorded.is_empty(),
        "the reverse answer was POSTed despite the stall"
    );
    let answer: Value = serde_json::from_str(recorded[0].trim()).expect("frame");
    assert_eq!(answer["id"], 9001, "the answer matches the pushed id");
    assert!(
        answer["result"]["roots"].is_array(),
        "roots result rides the answer: {answer}"
    );
    drop(recorded);
    server.abort();
}

/// Serves the answer-chain probe (contract 226 review revision): the reverse
/// answer POST gets a response body carrying a SECOND server-to-client
/// request — the client must route it (depth cap) and answer `-32601`.
async fn serve_http_answer_chain(listener: TcpListener, answers: Arc<Mutex<Vec<String>>>) {
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    for _round in 0..4 {
        let Ok((mut stream, _)) = listener.accept().await else {
            break;
        };
        let answers = Arc::clone(&answers);
        let first = Arc::clone(&first);
        tokio::spawn(async move {
            let body = read_http_body(&mut stream).await;
            if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let response = mock_handle_jsonrpc(&body);
                let pushed = json!({
                    "jsonrpc": "2.0", "id": 9001, "method": "roots/list", "params": {}
                });
                let sse_body = format!("data: {pushed}\n\ndata: {}\n\n", response.trim());
                serve_http_response(stream, sse_body).await;
            } else if body.contains("\"roots\"") && body.contains("9001") {
                answers.lock().await.push(body);
                // The answer's response body carries a SECOND push.
                let second = json!({
                    "jsonrpc": "2.0", "id": 9002,
                    "method": "client/unknownProbe", "params": {}
                });
                let sse_body = format!("data: {second}\n\n");
                serve_http_response(stream, sse_body).await;
            } else if body.contains("9002") {
                answers.lock().await.push(body);
                serve_http_response(stream, String::new()).await;
            } else {
                let response = mock_handle_jsonrpc(&body);
                serve_http_response(stream, response).await;
            }
        });
    }
}

#[tokio::test]
async fn test_http_answer_body_frames_routed() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let answers = Arc::new(Mutex::new(Vec::new()));
    let server = tokio::spawn(serve_http_answer_chain(listener, Arc::clone(&answers)));
    let config = McpServerConfig::http(
        "mock-http",
        TransportKind::StreamableHttp,
        format!("http://{addr}/mcp"),
    );
    let mut client = McpClient::connect(&config).await.expect("connects");
    client
        .initialize()
        .await
        .expect("initializes (the first push answered en route)");
    // Both answers must land: the roots reply and the -32601 reply to the
    // frame embedded in the first answer's response body.
    for _ in 0..50 {
        if answers.lock().await.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let recorded = answers.lock().await;
    assert_eq!(
        recorded.len(),
        2,
        "both reverse answers were POSTed: {recorded:?}"
    );
    let second: Value = serde_json::from_str(recorded[1].trim()).expect("frame");
    assert_eq!(
        second["id"], 9002,
        "the second answer matches the embedded push id: {second}"
    );
    assert_eq!(
        second["error"]["code"], -32601,
        "the embedded unknown method answers -32601: {second}"
    );
    drop(recorded);
    server.abort();
}

/// A skipped unparseable stdio line must leave a NAMED diagnostic, not just
/// vanish. Contract 089 keeps the skip (a server may emit non-JSON traffic such
/// as heartbeats), but a silent skip made "genuinely malformed" indistinguishable
/// from "heartbeat": the request then timed out with nothing to point at.
///
/// Two halves, both asserted here because neither is provable through the
/// running transport without a tracing subscriber this crate does not depend on:
///
/// 1. the sampling bound (first few, then every hundredth) — without it a
///    chatty or hostile server floods the log;
/// 2. the excerpt cap and its char-boundary safety.
#[test]
fn test_stdio_read_loop_names_unparseable_lines() {
    use shadow_mcp::transport::{
        unparsed_diagnostic_emitted_for_test as emitted, unparsed_excerpt_for_test as excerpt,
    };

    // Sampling: the first occurrences are always shown, then only every 100th.
    for count in 1..=3 {
        assert!(
            emitted(count),
            "the first occurrences are always reported ({count})"
        );
    }
    assert!(!emitted(4), "then sampling kicks in");
    assert!(!emitted(99));
    assert!(emitted(100), "every hundredth is reported");
    assert!(!emitted(101));
    assert!(emitted(200));

    // Excerpt: capped, and never cut inside a multi-byte character.
    let short = "not json";
    assert_eq!(excerpt(short), short, "a short line is quoted whole");
    let long = "x".repeat(1000);
    assert_eq!(
        excerpt(&long).len(),
        200,
        "a long line is capped so hostile traffic cannot flood the log"
    );
    let multibyte = "中".repeat(1000);
    let cut = excerpt(&multibyte);
    assert!(
        cut.len() <= 200 && std::str::from_utf8(cut.as_bytes()).is_ok(),
        "the excerpt lands on a char boundary ({} bytes)",
        cut.len()
    );
}

/// A server that never emits the blank terminator can feed `data:` lines
/// forever. `read_line_limited` bounds ONE line; nothing bounded the event they
/// reassemble into, so sixteen thousand 1 KiB lines (16 MiB in total) were
/// accepted while a single 16 MiB line was refused.
#[test]
fn test_sse_event_accumulation_is_bounded() {
    use shadow_mcp::transport::max_event_bytes_for_test;
    let cap = max_event_bytes_for_test();
    assert_eq!(cap, 16 * 1024 * 1024, "the event cap is 16 MiB");
    // The splitter must stop collecting at the cap rather than growing the
    // event without limit. Feed more data than the cap in small lines and
    // assert the resulting single event never exceeds it.
    let line = format!("data: {}\n", "x".repeat(1023));
    let lines_needed = cap / 1024 + 8;
    let body: String = std::iter::repeat_n(line, lines_needed).collect();
    let events = shadow_mcp::transport::response_frames_for_test(&body);
    for event in &events {
        assert!(
            event.len() <= cap,
            "an assembled event must not exceed the cap ({} > {cap})",
            event.len()
        );
    }
}

/// `kill_on_drop` signals only the direct child. The canonical stdio MCP
/// server is `npx <pkg>`, which immediately spawns a `node` grandchild holding
/// the pipe write ends: the direct child dies, the grandchild keeps stdout
/// open, and the reader never sees EOF. Spawning the child as a process-group
/// leader is what lets teardown reach the whole tree — the hooks runner, the
/// bash tool and the Lua process stdlib all do it.
#[test]
fn test_mcp_stdio_transport_spawns_in_its_own_process_group() {
    let source = include_str!("../src/transport.rs");
    let start = source
        .find("pub fn spawn_with_env(")
        .expect("spawn_with_env present");
    let end = source[start..]
        .find("let mut child = command.spawn()")
        .map(|i| start + i)
        .expect("spawn call present");
    let body: String = source[start..end]
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        body.contains("process_group(0)"),
        "the stdio server must lead its own process group: {body}"
    );

    // ...and Drop must actually use the group, not just `start_kill`.
    let drop_start = source
        .find("impl Drop for StdioTransport")
        .expect("Drop present");
    let drop_end = source[drop_start..]
        .find("\n}\n")
        .map(|i| drop_start + i)
        .expect("Drop body end");
    let drop_body: String = source[drop_start..drop_end]
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        drop_body.contains("kill_process_group_tree"),
        "Drop must kill the GROUP, not only the direct child: {drop_body}"
    );
}

/// Every inbound `method` frame used to `tokio::spawn` unconditionally, so a
/// server could grow the task population without limit. `shadow-lsp` bounds the
/// identical situation with a semaphore.
#[test]
fn test_inbound_request_permits_bound_the_task_population() {
    use shadow_mcp::transport::max_inbound_requests_for_test;
    assert_eq!(
        max_inbound_requests_for_test(),
        64,
        "the reverse-request cap is the same figure shadow-lsp uses"
    );
    let source = include_str!("../src/transport.rs");
    let start = source.find("fn route_frame(").expect("route_frame present");
    let end = source[start..]
        .find("if let Some(method) = frame.method {")
        .map(|i| start + i)
        .expect("method branch present");
    let branch_end = source[end..]
        .find("return;")
        .map(|i| end + i)
        .expect("branch end");
    let branch: String = source[end..branch_end]
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        branch.contains("acquire_owned"),
        "the spawned answer must hold a permit: {branch}"
    );
    // The permit is acquired INSIDE the task: acquiring before `tokio::spawn`
    // would park the read loop and stall response routing too.
    let spawn_at = branch.find("tokio::spawn").expect("spawn present");
    let acquire_at = branch.find("acquire_owned").expect("acquire present");
    assert!(
        acquire_at > spawn_at,
        "the permit must be acquired inside the spawned task, not before it: {branch}"
    );
}
