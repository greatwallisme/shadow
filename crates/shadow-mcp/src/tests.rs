//! Unit tests for MCP sanitization and connect failure (contract 012).

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use crate::{McpClient, McpErrorKind, McpServerConfig};
use shadow_sanitize::EXTERNAL_DATA_BOUNDARY;

#[test]
fn test_untrusted_server_sanitized() {
    // Untrusted content carrying invisible control characters (BEL, ESC, NUL).
    let dirty = "hello\u{0007}\u{001b}[31mworld\u{0000}";
    // The sanitize single source is shadow_sanitize itself (review finding
    // MC-12 retired the crate-local wrapper): the tests consume it directly,
    // exactly like the production faces do.
    let cleaned = shadow_sanitize::sanitize_for_model_context(dirty);
    assert!(
        cleaned.contains(EXTERNAL_DATA_BOUNDARY),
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
    let cleaned = shadow_sanitize::sanitize_for_model_context(hidden);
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
    // 2026-10-06 批4a MF-6: McpError::event_kind retired — the session
    // error event face is McpWiringWarning::event_kind (MC-4); the kind
    // label still rides the McpErrorKind::event_name single source.
    assert_eq!(
        error.kind().event_name(),
        "mcp_transport",
        "the session error label is single-sourced on the kind"
    );
}

#[test]
fn test_sse_head_bounded_86() {
    test_sse_head_bounded();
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
    // The alias is generic over the buffered stream: a plain TcpStream rides
    // the same framing as the production SseFace (plaintext face).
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
async fn test_sse_line_bounded() {
    // A peer trickling an endless single line (no newline) must trip the
    // 16MB line cap — the single-source MAX_BODY_BYTES alias (contract 086:
    // same value as the response-body cap, one protocol source) — instead of
    // growing client memory without limit. Driven through the line reader
    // directly with an in-memory stream of 16MB + 1 unterminated bytes.
    let oversized = vec![b'x'; 16 * 1024 * 1024 + 1];
    let mut reader = tokio::io::BufReader::new(oversized.as_slice());
    let mut line = String::new();
    let outcome = crate::transport::read_line_limited_for_test(&mut reader, &mut line)
        .await
        .expect("no io error on an in-memory stream");
    let error = outcome.expect_err("the unterminated oversized line hits the cap");
    assert!(error.contains("exceeded"), "names the line cap: {error}");
}

#[test]
fn test_sse_reconnect_failure_bounded_83() {
    test_sse_reconnect_failure_bounded();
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
    let parsed = shadow_protocol::http::parse_http_response(chunked_misleading_length, "GET")
        .expect("parses");
    assert_eq!(parsed.status, 200);
    assert_eq!(parsed.body, b"hello", "chunked wins over Content-Length");

    let length_delimited = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello world";
    let parsed =
        shadow_protocol::http::parse_http_response(length_delimited, "GET").expect("parses");
    assert_eq!(parsed.body, b"hello", "Content-Length truncates");

    let read_to_close = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello";
    let parsed = shadow_protocol::http::parse_http_response(read_to_close, "GET").expect("parses");
    assert_eq!(parsed.body, b"hello", "no delimiter: read to close");
}

#[test]
fn test_http_consts_single_source() {
    // Structural guard (contract 086): the local HTTP cap definitions are
    // GONE — the head cap and the line cap both consume the
    // shadow_protocol::http single source. A re-introduced `const MAX_*`
    // would drift from the protocol source the day one side is tuned.
    let source = include_str!("transport.rs");
    let non_test = source.split("#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !non_test.contains("const MAX_HEAD_BYTES"),
        "MAX_HEAD_BYTES must be consumed from shadow_protocol::http, not defined locally"
    );
    assert!(
        !non_test.contains("const MAX_LINE_BYTES"),
        "MAX_LINE_BYTES must be consumed from shadow_protocol::http, not defined locally"
    );
    assert!(
        non_test.contains("use shadow_protocol::http::MAX_HEAD_BYTES"),
        "the head cap references the protocol single source"
    );
    assert!(
        non_test.contains("use shadow_protocol::http::MAX_BODY_BYTES as MAX_LINE_BYTES"),
        "the line cap references the protocol single source"
    );
}

#[test]
fn test_sse_reconnect_budget_single_source_87() {
    test_sse_reconnect_budget_single_source();
}

#[test]
fn test_sse_reconnect_budget_single_source() {
    // Structural guard (contract 083): every SseTransport request/reconnect
    // method must carry a budget parameter — a recursive request/reconnect
    // pair without a budget is the unbounded reconnect loop this contract
    // closes. Scans method signatures, not bodies.
    let source = include_str!("transport.rs");
    let non_test = source.split("#[cfg(test)]").next().unwrap_or(source);
    // Slice out the `impl SseTransport` block (up to the next top-level
    // `impl ` / end), then accumulate each multi-line `fn` signature.
    let impl_block = non_test
        .split("impl SseTransport")
        .nth(1)
        .and_then(|rest| rest.split("\nimpl ").next())
        .unwrap_or("");
    let mut offenders: Vec<String> = Vec::new();
    let mut signature = String::new();
    for line in impl_block.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("async fn ") || trimmed.starts_with("fn ") {
            signature = trimmed.to_owned();
        } else if !signature.is_empty() {
            signature.push(' ');
            signature.push_str(trimmed);
        } else {
            continue;
        }
        if !signature.contains(')') {
            continue; // signature still spanning lines
        }
        let is_request_path =
            signature.contains("fn request_once") || signature.contains("fn reconnect_");
        if is_request_path && !signature.contains("budget") {
            offenders.push(
                signature
                    .split('(')
                    .next()
                    .unwrap_or(&signature)
                    .trim_start_matches("async fn ")
                    .to_owned(),
            );
        }
        signature.clear();
    }
    assert!(
        offenders.is_empty(),
        "SseTransport request/reconnect methods without a budget parameter: {offenders:?} (contract 083: every reconnect-capable path carries the budget)"
    );
}

#[test]
fn test_transport_url_parsing_single_source() {
    // Structural guard (contract 087): URL parsing must not be re-implemented
    // locally — the local `fn parse_http_url` (and any private sibling) is
    // gone and the SSE connect path consumes shadow_protocol::http::parse_url.
    // Same shape as the 086 guard that sealed local `const MAX_*` definitions.
    let source = include_str!("transport.rs");
    let non_test = source.split("#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !non_test.contains("fn parse_http_url"),
        "URL parsing must be consumed from shadow_protocol::http::parse_url, not re-defined locally"
    );
    assert!(
        non_test.contains("shadow_protocol::http::parse_url"),
        "the SSE connect path references the protocol single source for URL parsing"
    );
    assert!(
        non_test.contains("Host: {authority}"),
        "the SSE GET Host header carries the authority verbatim (port and IPv6 brackets kept)"
    );
    // Contract 226 revision: inbound-frame id routing lives in ONE place —
    // FrameHub::handle_frame (the reverse-dispatch hub the three transports
    // share). The `as_u64` family pin follows the single point.
    assert!(
        non_test.contains("frame.id.as_u64()"),
        "FrameHub::handle_frame must route response frames by id (as_u64 family, contract 087)"
    );
}

#[test]
fn test_parse_url_single_source_family() {
    // Table-driven family (contract 087): the former local parse_http_url
    // cases, migrated to the shadow-protocol single source — connect host,
    // port, path and the verbatim authority (IPv6 brackets / explicit port /
    // malformed port families keep their coverage, no downgrade).
    let cases: &[(&str, &str, u16, &str, &str)] = &[
        (
            "http://example.com/x",
            "example.com",
            80,
            "/x",
            "example.com",
        ),
        (
            "http://127.0.0.1:9090/x",
            "127.0.0.1",
            9090,
            "/x",
            "127.0.0.1:9090",
        ),
        ("http://[::1]:8080/x", "::1", 8080, "/x", "[::1]:8080"),
        ("http://[::1]/x", "::1", 80, "/x", "[::1]"),
        ("http://host:80/x", "host", 80, "/x", "host:80"),
        ("http://example.com", "example.com", 80, "/", "example.com"),
    ];
    for (url, host, port, path, authority) in cases {
        let parsed = shadow_protocol::http::parse_url(url)
            .unwrap_or_else(|e| panic!("`{url}` must parse: {e}"));
        assert_eq!(&parsed.0, host, "connect host for `{url}`");
        assert_eq!(&parsed.1, port, "port for `{url}`");
        assert_eq!(&parsed.2, path, "path for `{url}`");
        assert_eq!(&parsed.3, authority, "verbatim authority for `{url}`");
    }
    // Malformed port family: the error names the bad port.
    let error = shadow_protocol::http::parse_url("http://host:notaport/x")
        .expect_err("a non-numeric port must fail");
    assert!(
        error.contains("invalid port"),
        "names the malformed port: {error}"
    );
    // Unsupported scheme family (contract 081 revision): https is now a
    // VALID single-source scheme, so the rejected family is everything else.
    let error = shadow_protocol::http::parse_url("ftp://host/x")
        .expect_err("only http(s):// is supported by the single source");
    assert!(
        error.contains("only http:// and https://"),
        "names the scheme family: {error}"
    );
}

#[test]
fn test_frame_hub_insert_shares_close_lock_order_structural() {
    // Third-party review 2026-10-05 (mcp MF-4): insert's check-then-insert
    // must be atomic against close — both must take `closed` then `pending`
    // in the SAME order, or a close racing between insert's two steps
    // drains an empty table while the sender lands inside a hub that is
    // already closed (the request then waits out its full timeout). The
    // behavioral face of the race is a µs window no black-box test can
    // enter; this structural pin can.
    let source = include_str!("transport.rs");
    // Whitespace-flattened: the chained `.pending\n.lock()` form must
    // match the same needles as the plain form (fmt stability).
    let flat: String = source.split_whitespace().collect();
    let insert = flat.find("fninsert(&self").expect("insert fn");
    let close = flat.find("fnclose(&self").expect("close fn");
    let insert_body = &flat[insert..close];
    let close_body = &flat[close..];
    // insert: closed lock acquired BEFORE the pending lock.
    let insert_closed = insert_body
        .find("self.closed.lock()")
        .expect("insert takes closed");
    let insert_pending = insert_body
        .find("self.pending")
        .expect("insert takes pending");
    assert!(
        insert_closed < insert_pending,
        "insert takes closed then pending (no window between the steps)"
    );
    // close: the same order, so no lock inversion is possible.
    let close_closed = close_body
        .find("self.closed.lock()")
        .expect("close takes closed");
    let close_pending = close_body
        .find("self.pending")
        .expect("close takes pending");
    assert!(
        close_closed < close_pending,
        "close takes closed then pending (same order as insert)"
    );
}

#[test]
fn test_frame_classification_single_source() {
    // Structural guard (contract 089): SSE body-mode detection must not
    // depend on the response body's first line — no `starts_with("data:")`
    // sniffing branch may exist — and the RpcResponse consumers must skip
    // frames carrying a `method` (server-to-client requests/notifications).
    let source = include_str!("transport.rs");
    let non_test = source.split("#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !non_test.contains("starts_with(\"data:\")"),
        "body-mode detection must scan for SSE field lines anywhere in the body, not sniff the first line (contract 089)"
    );
    // Contract 226 revision (089 method-skip evolved to method-dispatch): a
    // frame carrying a `method` is routed to the reverse dispatcher INSIDE
    // FrameHub::handle_frame and NEVER reaches the pending table — the
    // 089 invariant (an id collision must not read as "no result") is now
    // enforced at the single router every transport shares.
    assert!(
        non_test.contains("if let Some(method) = frame.method"),
        "inbound frames carrying a `method` must dispatch through FrameHub, never the pending table (contract 089/226)"
    );
    let router_callers = non_test.matches("hub.route_frame(").count();
    assert!(
        router_callers >= 3,
        "all three read points (stdio loop, http POST body, SSE loop) route frames through the single hub; found {router_callers}"
    );
    // The method capture exists on the wire type itself.
    let protocol = include_str!("protocol.rs");
    assert!(
        protocol.contains("pub method: Option<String>"),
        "RpcResponse must capture the optional `method` field (contract 089)"
    );
}

#[test]
fn test_sse_error_pipe_no_rewrap() {
    // Structural guard (contract 089): the SSE response channel's consumers
    // must not reclassify a structured error through `to_string()` into a
    // Transport variant — the `fill_server` fidelity helper is the only
    // mapping applied.
    let source = include_str!("transport.rs");
    let non_test = source.split("#[cfg(test)]").next().unwrap_or(source);
    let sse_consumers = non_test
        .split("impl SseTransport")
        .nth(1)
        .and_then(|rest| rest.split("\nimpl ").next())
        .unwrap_or("");
    assert!(
        !sse_consumers.contains("error.to_string()"),
        "SseTransport consumers must pass structured errors through fill_server, not rewrap via to_string() (contract 089)"
    );
    assert!(
        sse_consumers.contains("fill_server(error, server)"),
        "the SSE error pipe maps only the server name via fill_server (contract 089)"
    );
}

#[test]
fn test_response_frames_body_mode_family() {
    // Table-driven family (contract 089): every body shape resolves to the
    // same frames — first-line sniffing is gone, an `event:`/comment/`id:`
    // prelude does not divert a data-bearing SSE body into single-JSON
    // parsing, and a plain JSON body stays a single frame. Exercised
    // through the same helper the transport consumes.
    let payload = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
    let cases: &[(&str, &[&str])] = &[
        // SSE bodies with any legal prelude shape.
        ("data-first", &[payload]),
        ("event-first", &[payload]),
        ("comment-first", &[payload]),
        ("id-line-first", &[payload]),
        // A trailing blank line changes nothing.
        ("data-first-trailing-blank", &[payload]),
        // Multiple events yield multiple frames, in order.
        ("two-events", &["ping", payload]),
        // A plain JSON document (no SSE field lines anywhere) is one frame
        // identical to the body.
        ("plain-json", &[payload]),
    ];
    let bodies: Vec<(&str, String)> = vec![
        ("data-first", format!("data: {payload}\n")),
        (
            "event-first",
            format!("event: message\ndata: {payload}\n\n"),
        ),
        (
            "comment-first",
            format!(": keep-alive\ndata: {payload}\n\n"),
        ),
        ("id-line-first", format!("id: 1\ndata: {payload}\n\n")),
        ("data-first-trailing-blank", format!("data: {payload}\n\n")),
        ("two-events", format!("data: ping\n\ndata: {payload}\n\n")),
        ("plain-json", payload.to_owned()),
    ];
    for ((name, body), expected) in bodies.iter().zip(cases.iter()) {
        let (expected_name, expected_frames) = expected;
        assert_eq!(name, expected_name, "case table stays aligned");
        let frames = crate::transport::response_frames_for_test(body);
        assert_eq!(
            &frames, expected_frames,
            "body shape `{name}` resolves to its frame family"
        );
    }
}

#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    reason = "the process-wide proxy plan IS the serialized region: the dial under test must run with the installed plan, so the guard spans the await by design (the ssh HOME-lock precedent)"
)]
async fn test_sse_proxy_dial_negotiates_through_a_real_proxy() {
    // Contract 234: the proxy dial converts the tokio socket with
    // `into_std` (which PRESERVES non-blocking) and then runs a SYNCHRONOUS
    // CONNECT exchange on it. Without switching back to blocking mode the
    // negotiation failed instantly with `WouldBlock`; this test drives the
    // real dial against a loopback CONNECT proxy so that regression cannot
    // return.
    use shadow_protocol::proxy::{ProxyPlan, install_plan};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    static PLAN_LOCK: Mutex<()> = Mutex::new(());
    let _lock = PLAN_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("proxy binds");
    let proxy_port = listener.local_addr().expect("addr").port();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorder = Arc::clone(&seen);
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let mut head = Vec::new();
        let mut byte = [0_u8; 1];
        loop {
            if sock.read_exact(&mut byte).await.is_err() {
                return;
            }
            head.push(byte[0]);
            if head.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        recorder
            .lock()
            .expect("record")
            .push(String::from_utf8_lossy(&head).into_owned());
        let _ = sock
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await;
        // Keep the tunnel open until the client drops it.
        let mut sink = [0_u8; 64];
        let _ = sock.read(&mut sink).await;
    });
    install_plan(Some(
        ProxyPlan::build(
            Some(&format!("http://127.0.0.1:{proxy_port}")),
            None,
            &|_| None,
        )
        .expect("builds")
        .expect("configured"),
    ));
    let outcome = crate::transport::dial_sse_socket_for_test(
        "probe",
        "http://proxy-target.test/sse",
        "proxy-target.test",
        80,
        "proxy-target.test:80".to_owned(),
        false,
        Duration::from_secs(5),
    )
    .await;
    install_plan(None);
    outcome.expect("the CONNECT exchange completes on the converted socket");
    let head = seen
        .lock()
        .expect("record")
        .first()
        .cloned()
        .unwrap_or_default();
    assert!(
        head.starts_with("CONNECT proxy-target.test:80 "),
        "the tunnel request reached the proxy: {head:?}"
    );
}

#[tokio::test]
async fn test_sse_transport_https_round_trip_tls() {
    // Contract 081 fifth revision critical: the FULL https happy path — a
    // local TLS loopback server (the pinned self-signed certificate, served
    // via the test-only root injected through `SseTransport::tls_config`)
    // hands out the SSE endpoint event and the transport reads it through
    // the DECRYPTED stream, then resolves the message URL to https. The
    // plaintext-listener negative case stays in the integration suite
    // (`test_sse_transport_https_connect_tls`).
    use crate::transport::SseTransport;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let cert =
        CertificateDer::from(include_bytes!("../tests/fixtures/test-self-signed.der").to_vec());
    let key = PrivateKeyDer::Pkcs8(
        include_bytes!("../tests/fixtures/test-self-signed-key.der")
            .to_vec()
            .into(),
    );
    let server_config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .expect("server config builds");
    let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(server_config));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.expect("accepts");
        let mut tls = acceptor.accept(sock).await.expect("tls handshake");
        let mut head = Vec::new();
        let mut buf = [0_u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tls.read(&mut buf).await.expect("reads GET head");
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        tls.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /msg\n\n",
        )
        .await
        .expect("writes SSE response over TLS");
        tls.flush().await.expect("flushes TLS stream");
    });
    let transport = SseTransport::connect(
        "probe",
        &format!("https://127.0.0.1:{}/sse", addr.port()),
        std::time::Duration::from_secs(10),
        Vec::new(),
    )
    .await
    .expect("TLS SSE connect succeeds against the TLS loopback");
    assert_eq!(
        transport.message_url(),
        format!("https://127.0.0.1:{}/msg", addr.port()),
        "the endpoint resolves to https following the base scheme"
    );
    server.await.expect("server joins");
}

#[test]
fn test_initialize_notify_error_passthrough_guard() {
    // Structural guard (contract 089, review finding MC-13, review fix):
    // the `initialize` notification arm must not reclassify the
    // notification error through `to_string()` into a Transport variant
    // with textual prefix surgery — `fill_server` (server field rewritten
    // only) is the single mapping applied, exactly like the SSE error
    // pipe. The scan is scoped to the `initialize` arm itself (the spec's
    // scanned face), the same section discipline as the SSE-pipe guard —
    // a whole-file substring ban would red on unrelated future
    // `.to_string()` uses the contract never governed.
    let source = include_str!("client.rs");
    let start = source
        .find("pub async fn initialize")
        .expect("guard precondition: the scanned face exists");
    let rest = &source[start..];
    let end = rest.find("pub async fn list_tools").unwrap_or(rest.len());
    let arm = &rest[..end];
    assert!(
        !arm.contains(".to_string()"),
        "the initialize notify arm must pass errors through fill_server — no \
         to_string() rewrap (contract 089, MC-13)"
    );
    assert!(
        arm.contains("fill_server(error, &self.server)"),
        "the notify arm routes through the fidelity helper"
    );
}

#[test]
fn test_registration_diagnostics_map_to_no_session_event() {
    // Review fix: the registration diagnostics (contract-077 collision
    // skips, contract-164 takeovers) carry their own warning class — NOT
    // one of the three `McpErrorKind` failure classes — so they map to
    // `None` and never enter the session error stream, exactly as
    // `from_label`'s contract documents. A degraded registration is not a
    // transport/protocol/handshake failure.
    let skip = crate::McpWiringWarning {
        server: "mock".to_owned(),
        kind: crate::REGISTRATION_WARNING_LABEL,
        message: "tool(s) skipped by name collision: echo_tool".to_owned(),
    };
    assert!(
        crate::error::McpErrorKind::from_label(skip.kind).is_none(),
        "the registration class is not an error class"
    );
    assert!(
        skip.event_kind().is_none(),
        "a registration diagnostic never becomes a session error event"
    );
    // The three failure classes still map (the negative face must not
    // over-filter).
    for kind in [
        crate::error::McpErrorKind::Transport,
        crate::error::McpErrorKind::Protocol,
        crate::error::McpErrorKind::Handshake,
    ] {
        assert!(
            crate::error::McpErrorKind::from_label(kind.label()) == Some(kind),
            "the failure classes round-trip through the single table"
        );
    }
}

#[test]
fn test_home_dir_resolution_single_source() {
    // Structural guard (contract 186 revision, review finding MC-8): the
    // catalog's home resolution consumes the `shadow_protocol::platform`
    // single source — no local `HOME` / `USERPROFILE` env read may reappear
    // in this crate's non-test source (the third copy the review retired).
    let source = include_str!("catalog.rs");
    let non_test = source.split("#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !non_test.contains("var_os(\"HOME\")") && !non_test.contains("var_os(\"USERPROFILE\")"),
        "catalog.rs must not re-define home resolution (shadow_protocol::platform is the single source)"
    );
    assert!(
        non_test.contains("shadow_protocol::platform::home_dir()"),
        "catalog_dir consumes the protocol single source"
    );
}

#[tokio::test]
async fn test_sse_absolute_http_endpoint_downgrade_rejected() {
    // Contract 081 revision (review finding MC-6): an https session whose
    // endpoint event carries an ABSOLUTE `http://` URL is refused outright —
    // a server (or whoever controls its output) must not be able to pull the
    // `initialize` / `tools/call` bodies onto a plaintext channel. The
    // connect fails naming the downgrade, and no POST ever reaches the
    // demanded endpoint.
    use crate::transport::SseTransport;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let cert =
        CertificateDer::from(include_bytes!("../tests/fixtures/test-self-signed.der").to_vec());
    let key = PrivateKeyDer::Pkcs8(
        include_bytes!("../tests/fixtures/test-self-signed-key.der")
            .to_vec()
            .into(),
    );
    let server_config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .expect("server config builds");
    let acceptor = tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(server_config));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    // A second listener plays the demanded plaintext endpoint: it must never
    // see a connection.
    let plain = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let plain_addr = plain.local_addr().expect("plain addr");
    let server = tokio::spawn(async move {
        let (sock, _) = listener.accept().await.expect("accepts");
        let mut tls = acceptor.accept(sock).await.expect("tls handshake");
        let mut head = Vec::new();
        let mut buf = [0_u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tls.read(&mut buf).await.expect("reads GET head");
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        tls.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: http://127.0.0.1:{}/message\n\n",
                plain_addr.port()
            )
            .as_bytes(),
        )
        .await
        .expect("writes the downgrade endpoint event");
        tls.flush().await.expect("flushes TLS stream");
    });
    let error = SseTransport::connect(
        "downgrade",
        &format!("https://127.0.0.1:{}/sse", addr.port()),
        std::time::Duration::from_secs(10),
        Vec::new(),
    )
    .await
    .expect_err("the plaintext downgrade endpoint is refused");
    assert!(
        matches!(error, crate::McpError::Transport { .. }),
        "transport error: {error}"
    );
    assert!(
        error.to_string().contains("never downgraded"),
        "names the downgrade refusal: {error}"
    );
    // The demanded plaintext endpoint never receives a connection within the
    // observation window (the refusal happens client-side, before any POST).
    let probe = tokio::time::timeout(std::time::Duration::from_millis(150), plain.accept()).await;
    assert!(
        probe.is_err(),
        "no POST reached the demanded plaintext endpoint"
    );
    server.await.expect("server joins");
}

#[tokio::test]
async fn test_sse_absolute_unknown_scheme_endpoint_rejected() {
    // Batch 4c2 (third-party review MF-9): an endpoint event carrying an
    // ABSOLUTE URL with an unknown scheme (`ftp://…`) is refused, not
    // glued onto the base authority as a path — the `Err(_)` arm of the
    // scheme probe only handles relative endpoints.
    use crate::transport::SseTransport;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt as _;
        let (mut sock, _) = listener.accept().await.expect("accepts");
        let mut head = Vec::new();
        let mut buf = [0_u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut buf).await.expect("reads GET head");
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        sock.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: ftp://example.invalid/message\n\n",
        )
        .await
        .expect("writes the unknown-scheme endpoint event");
        sock.flush().await.expect("flushes");
    });
    let error = SseTransport::connect(
        "unknown-scheme",
        &format!("http://127.0.0.1:{}/sse", addr.port()),
        std::time::Duration::from_secs(10),
        Vec::new(),
    )
    .await
    .expect_err("the unknown-scheme endpoint is refused");
    assert!(
        error.to_string().contains("unsupported scheme"),
        "names the scheme refusal: {error}"
    );
    server.await.expect("server joins");
}

#[tokio::test]
async fn test_sse_relative_endpoint_with_embedded_scheme_url_resolves() {
    // Review round 2 (R1): a RELATIVE endpoint whose query merely embeds a
    // URL (`/messages?return_to=https://other/sse`) must base-resolve as
    // before — `contains("://")` misrejected it as an "unsupported scheme".
    use crate::transport::SseTransport;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt as _;
        let (mut sock, _) = listener.accept().await.expect("accepts");
        let mut head = Vec::new();
        let mut buf = [0_u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut buf).await.expect("reads GET head");
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        sock.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /messages?return_to=https://other/sse\n\n",
        )
        .await
        .expect("writes the relative endpoint with an embedded URL");
        sock.flush().await.expect("flushes");
    });
    let transport = SseTransport::connect(
        "relative-with-url",
        &format!("http://127.0.0.1:{}/sse", addr.port()),
        std::time::Duration::from_secs(10),
        Vec::new(),
    )
    .await
    .expect("the relative endpoint resolves");
    drop(transport);
    server.await.expect("server joins");
}

#[test]
fn test_roots_uri_percent_encodes_special_characters() {
    // The file_uri builder (contract 226, 2026-10-01 review revision):
    // spaces and non-ASCII percent-encode into a legal RFC 8089 URI, and a
    // Windows drive path becomes `file:///C:/...`.
    let tmp = std::env::temp_dir().join(format!(
        "shadow-226-uri-{}-spacey dir 中文",
        std::process::id()
    ));
    std::fs::create_dir_all(&tmp).expect("creates");
    let uri = crate::transport::file_uri(&tmp);
    let _ = std::fs::remove_dir(&tmp);
    assert!(uri.starts_with("file:///"), "authority form: {uri}");
    assert!(uri.contains("%20"), "the space is encoded: {uri}");
    assert!(!uri.contains(' '), "no raw space survives: {uri}");
    assert!(
        uri.contains("%E4%B8%AD"),
        "CJK encodes per UTF-8 byte: {uri}"
    );
    assert_eq!(
        crate::transport::file_uri(std::path::Path::new("C:\\Users\\dev")),
        "file:///C:/Users/dev",
        "the Windows drive shape"
    );
}

#[tokio::test]
async fn test_sse_get_extra_headers_managed_skipped_ctl_refused() {
    // The stream GET face enforces the same two header rules as the POST
    // face (the protocol single source): managed headers are skipped
    // (Host is derived here) and a control character is a classified
    // refusal, never wire bytes.
    use crate::transport::SseTransport;
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt as _;
        let (mut sock, _) = listener.accept().await.expect("accepts");
        let mut head = Vec::new();
        let mut buf = [0_u8; 4096];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut buf).await.expect("reads GET head");
            if n == 0 {
                break;
            }
            head.extend_from_slice(&buf[..n]);
        }
        sock.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /messages\n\n",
        )
        .await
        .expect("writes the endpoint event");
        sock.flush().await.expect("flushes");
        String::from_utf8_lossy(&head).into_owned()
    });
    let _transport = SseTransport::connect(
        "header-rules",
        &format!("http://127.0.0.1:{}/sse", addr.port()),
        std::time::Duration::from_secs(10),
        vec![
            ("Host".to_owned(), "evil.example".to_owned()),
            ("Authorization".to_owned(), "Bearer tok-4".to_owned()),
        ],
    )
    .await
    .expect("managed-skip connect succeeds");
    let captured = server.await.expect("server joins");
    assert_eq!(
        captured.matches("Host:").count(),
        1,
        "the managed Host pair is skipped, not duplicated: {captured}"
    );
    assert!(
        !captured.contains("evil.example"),
        "the operator Host value never reaches the wire: {captured}"
    );
    assert!(
        captured.contains("Authorization: Bearer tok-4"),
        "the custom pair rides the GET: {captured}"
    );

    // The ctl refusal: a header value carrying CRLF is a classified
    // transport error, never request bytes.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("binds");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = listener.accept().await;
    });
    let error = SseTransport::connect(
        "ctl-refusal",
        &format!("http://127.0.0.1:{}/sse", addr.port()),
        std::time::Duration::from_secs(10),
        vec![("X-Smuggle".to_owned(), "a\r\nInjected: y".to_owned())],
    )
    .await
    .expect_err("a control character is refused before the wire");
    assert!(
        error.to_string().contains("control character"),
        "the refusal names the class: {error}"
    );
    server.abort();
}

#[tokio::test]
async fn test_mcp_http_header_vault_reference_sent() {
    // The wiring face resolves references BEFORE the transport sees them:
    // the transport receives plain pairs and every outbound POST carries
    // them (REQ-SHADOW-040-MCP).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds");
    let port = listener.local_addr().expect("addr").port();
    let server = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt as _;
        let (mut sock, _) = listener.accept().await.expect("accepts");
        let mut received = Vec::new();
        let mut buf = vec![0_u8; 4096];
        loop {
            let n = tokio::io::AsyncReadExt::read(&mut sock, &mut buf)
                .await
                .expect("reads");
            received.extend_from_slice(&buf[..n]);
            if received.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let text = String::from_utf8_lossy(&received).into_owned();
        let body = "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = sock.write_all(response.as_bytes()).await;
        text
    });
    let mut transport = crate::transport::HttpTransport::new(
        "probe",
        format!("http://127.0.0.1:{port}/mcp"),
        std::time::Duration::from_secs(5),
        vec![("Authorization".to_owned(), "Bearer tok-3".to_owned())],
    );
    use_trait_request(&mut transport).await;
    let captured = server.await.expect("server task");
    assert!(
        captured.contains("Authorization: Bearer tok-3"),
        "the resolved header rides every POST: {captured}"
    );
}

/// The trait face the client uses, exercised directly.
async fn use_trait_request(transport: &mut crate::transport::HttpTransport) {
    use crate::transport::JsonRpcTransport as _;
    let _ = transport
        .request("probe", "tools/list", serde_json::json!({}))
        .await;
}
