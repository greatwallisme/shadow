//! Unit tests for MCP sanitization and connect failure (contract 012).

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use crate::{DATA_BOUNDARY, McpClient, McpErrorKind, McpServerConfig, sanitize_for_context};
use shadow_protocol::EventKind;

#[test]
fn test_untrusted_server_sanitized() {
    // Untrusted content carrying invisible control characters (BEL, ESC, NUL).
    let dirty = "hello\u{0007}\u{001b}[31mworld\u{0000}";
    let cleaned = sanitize_for_context(dirty);
    assert!(
        cleaned.contains(DATA_BOUNDARY),
        "content is data-boundary wrapped"
    );
    assert!(!cleaned.contains('\u{0007}'), "BEL stripped");
    assert!(!cleaned.contains('\u{001b}'), "ESC stripped");
    assert!(!cleaned.contains('\u{0000}'), "NUL stripped");
    assert!(cleaned.contains("hello"), "visible text preserved");
    assert!(cleaned.contains("world"));

    // Contract 033 layers: invisible Unicode (tag characters, bidi
    // overrides) is stripped before the boundary wrap.
    let hidden = "safe\u{E_0052}\u{E_004D}\u{202E}text";
    let cleaned = sanitize_for_context(hidden);
    assert!(!cleaned.contains('\u{E_0052}'), "tag chars stripped");
    assert!(!cleaned.contains('\u{202E}'), "bidi override stripped");
    assert!(cleaned.contains("safetext"), "visible text preserved");
}

#[tokio::test]
async fn test_mcp_connect_failure() {
    // A stdio server whose command does not exist cannot be spawned.
    let config = McpServerConfig::stdio("nope", vec!["/nonexistent/mcp-server".to_owned()]);
    let error = McpClient::connect(&config)
        .await
        .expect_err("connect fails");
    assert_eq!(
        error.kind(),
        McpErrorKind::Transport,
        "connect failure is a transport error: {error}"
    );
    // The error maps to a session `error` event (contract 012 事件流).
    let event = error.event_kind();
    assert!(
        matches!(&event, EventKind::Error { kind, .. } if kind == "mcp_transport"),
        "maps to a session error event: {event:?}"
    );
}

#[tokio::test]
async fn test_sse_head_bounded() {
    // A server streaming an endless head without the `\r\n\r\n` terminator
    // must trip the head cap instead of accumulating forever (contract 078).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accepts");
        let (mut read, mut write) = stream.into_split();
        let mut seen = [0_u8; 1024];
        let _ = read.read(&mut seen).await;
        let chunk = vec![b'H'; 8 * 1024];
        loop {
            if write.write_all(&chunk).await.is_err() {
                break;
            }
        }
    });
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connects");
    // The head reader expects a GET to have been sent (the server waits for
    // it before streaming its endless head).
    stream
        .write_all(b"GET /sse HTTP/1.1\r\nHost: t\r\n\r\n")
        .await
        .expect("writes GET");
    let mut reader = tokio::io::BufReader::new(stream);
    let error = crate::transport::read_endpoint_event_for_test(&mut reader, "bounded")
        .await
        .expect_err("the endless head trips the cap");
    assert!(
        error.contains("head exceeded"),
        "names the head cap: {error}"
    );
}

#[tokio::test]
async fn test_sse_reconnect_failure_bounded() {
    // After a stream drop, exactly one reconnect is attempted; when the
    // re-established GET cannot deliver an endpoint event the error surfaces
    // immediately (no reconnect storm, contract 078).
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        // GET 1: serve the endpoint event, then drop the stream so the
        // client's event channel dies.
        let (stream, _) = listener.accept().await.expect("accepts GET 1");
        let (mut read, mut write) = stream.into_split();
        let mut buf = [0_u8; 1024];
        let _ = read.read(&mut buf).await;
        let _ = write
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /message\n\n",
            )
            .await;
        drop(write);
        // POST 1 (the retried request): accept it and answer 202, but never
        // feed the (dead) event stream.
        let (stream, _) = listener.accept().await.expect("accepts POST 1");
        let (mut read, mut write) = stream.into_split();
        let _ = read.read(&mut buf).await;
        let _ = write
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
            .await;
        drop(write);
        // GET 2 (the reconnect): accept it and close without the endpoint
        // event, so the reconnect itself fails.
        let (stream, _) = listener.accept().await.expect("accepts GET 2");
        let (mut read, _write) = stream.into_split();
        let _ = read.read(&mut buf).await;
        // Closing the socket without a response fails the endpoint read.
    });
    let config = McpServerConfig::http(
        "flaky",
        crate::TransportKind::Sse,
        format!("http://{addr}/sse"),
    );
    let mut client = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        McpClient::connect(&config),
    )
    .await
    .expect("connect timed out")
    .expect("connects");
    let error = tokio::time::timeout(std::time::Duration::from_secs(10), client.list_tools())
        .await
        .expect("the failed reconnect terminates")
        .expect_err("the reconnect failure surfaces");
    assert_eq!(
        error.kind(),
        McpErrorKind::Transport,
        "transport error: {error}"
    );
    assert!(
        error.to_string().contains("reconnect failed"),
        "names the reconnect failure: {error}"
    );
    server.await.expect("server scenario finished");
}

#[test]
fn test_parse_http_response_delimiting_precedence() {
    // chunked > Content-Length > read-to-close (contract 078 parser).
    let chunked_misleading_length = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
    let parsed =
        shadow_protocol::http::parse_http_response(chunked_misleading_length).expect("parses");
    assert_eq!(parsed.status, 200);
    assert_eq!(parsed.body, b"hello", "chunked wins over Content-Length");

    let length_delimited = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello world";
    let parsed = shadow_protocol::http::parse_http_response(length_delimited).expect("parses");
    assert_eq!(parsed.body, b"hello", "Content-Length truncates");

    let read_to_close = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello";
    let parsed = shadow_protocol::http::parse_http_response(read_to_close).expect("parses");
    assert_eq!(parsed.body, b"hello", "no delimiter: read to close");
}
