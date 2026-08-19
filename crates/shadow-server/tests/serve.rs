//! Contract 029 + 031 integration scenarios over a real serve listener:
//! WS streaming, Web UI hosting, and token authentication.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use axum::http::StatusCode;
use futures::{SinkExt, StreamExt};
use shadow_protocol::Event;
use shadow_server::auth::{AuthError, HandshakeToken, TokenAuth, TokenSource, token_from_query};
use shadow_server::{ServeState, router};
use shadow_webui::WebAssets;
use tokio::net::TcpListener;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

fn configured(token: &str) -> TokenAuth {
    TokenAuth::from_config(token).expect("valid configured token")
}

fn state_with(auth: TokenAuth) -> ServeState {
    ServeState {
        auth,
        assets: WebAssets::embedded(),
        event_seq: Arc::new(AtomicU64::new(0)),
    }
}

/// Binds an ephemeral port, serves the router on it, returns the address.
async fn spawn_server(auth: TokenAuth) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, router(state_with(auth))).await;
    });
    addr
}

fn http() -> reqwest::Client {
    reqwest::Client::new()
}

#[tokio::test]
async fn test_serve_listens_on_addr() {
    // `shadow serve --addr 127.0.0.1:<ephemeral>` equivalent: the port is
    // in listening state (TCP connect + HTTP health check succeed).
    let addr = spawn_server(configured("t")).await;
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
async fn test_ws_bidirectional_streaming() {
    let addr = spawn_server(configured("sekret")).await;
    let url = format!("ws://{addr}/ws?token=sekret");
    let req = url.into_client_request().expect("request builds");
    let (mut ws, _resp) = connect_async(req).await.expect("ws connect");
    ws.send(Message::text(
        r#"{"type":"user_input","text":"hello stream"}"#,
    ))
    .await
    .expect("send");

    // The reply is the event stream: turn_started, user_prompt echo,
    // text_delta. Frames arrive continuously, one event per frame.
    let mut saw_text_delta = false;
    let mut last_seq = 0;
    for _ in 0..3 {
        let Some(Ok(frame)) = ws.next().await else {
            break;
        };
        if let Message::Text(text) = frame {
            let value: serde_json::Value =
                serde_json::from_str(&text).expect("event frame is json");
            // Browser contract: the discriminator lives at the frame top
            // level AND the payload nests under `kind` (app.js reads both).
            let top_type = value["type"].as_str().expect("top-level type");
            let nested_type = value["kind"]["type"].as_str().expect("nested kind type");
            assert_eq!(top_type, nested_type, "mirrored discriminator");
            let seq = value["seq"].as_u64().expect("seq");
            assert!(seq > last_seq, "seq monotonic across the session");
            last_seq = seq;
            if top_type == "text_delta" {
                saw_text_delta = true;
            }
            let event: Event = serde_json::from_str(&text).expect("frame parses as Event");
            let _ = event;
        }
    }
    assert!(saw_text_delta, "must receive a text_delta event");
    // A second message continues the session-wide seq (never restarts).
    ws.send(Message::text(r#"{"type":"user_input","text":"again"}"#))
        .await
        .expect("second send");
    let Some(Ok(Message::Text(text))) = ws.next().await else {
        panic!("second turn must stream");
    };
    let value: serde_json::Value = serde_json::from_str(&text).expect("frame is json");
    let seq = value["seq"].as_u64().expect("seq");
    assert!(
        seq > last_seq,
        "seq continues across messages: {seq} <= {last_seq}"
    );
    let _ = ws.close(None).await;
}

#[tokio::test]
async fn test_webui_remote_drive() {
    // The Web UI flow: fetch the page, then drive a session over WS from
    // it. Fetching the served page and exchanging events over the socket
    // proves the remote-drive loop end to end (a headless stand-in for
    // the browser: same GET + same WS frames the JS issues).
    let addr = spawn_server(configured("ui")).await;

    // 1. UI page is served with the embedded document.
    let page = http()
        .get(format!("http://{addr}/"))
        .send()
        .await
        .expect("index served");
    assert_eq!(page.status(), StatusCode::OK);
    let body = page.text().await.expect("body");
    assert!(body.contains("shadow"));
    assert!(body.contains("/app.js"));

    // 2. Remote session driven over WS produces events echoed to the client.
    let url = format!("ws://{addr}/ws?token=ui");
    let req = url.into_client_request().expect("request builds");
    let (mut ws, _resp) = connect_async(req).await.expect("ws connect");
    ws.send(Message::text(r#"{"type":"user_input","text":"drive"}"#))
        .await
        .expect("send");
    let mut events = 0;
    while let Some(Ok(frame)) = ws.next().await {
        if matches!(frame, Message::Text(_)) {
            events += 1;
            if events >= 3 {
                break;
            }
        }
    }
    assert!(events >= 3, "remote session must produce events");
    let _ = ws.close(None).await;
}

#[tokio::test]
async fn test_webui_asset_load_failure() {
    // A missing asset path answers 404; the server keeps serving.
    let addr = spawn_server(configured("t")).await;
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
async fn test_unauthenticated_handshake_rejected() {
    let addr = spawn_server(configured("right")).await;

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
    let addr = spawn_server(configured("t")).await;
    let url = format!("ws://{addr}/ws?token=t");
    let req = url.into_client_request().expect("request builds");
    let (mut ws, _resp) = connect_async(req).await.expect("ws connect");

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
    // The reconnect shape derived from the real WebUI flow (app.js
    // exponential backoff): connection 1 consumes seq 1..3, then the
    // socket drops and the client reconnects — connection 2 must continue
    // at 4, never restarting the session order per connection.
    let addr = spawn_server(configured("recon")).await;
    let url = format!("ws://{addr}/ws?token=recon");

    let (mut ws1, _resp) = connect_async(url.as_str().into_client_request().expect("req"))
        .await
        .expect("ws connect 1");
    ws1.send(Message::text(r#"{"type":"user_input","text":"first"}"#))
        .await
        .expect("send 1");
    let mut conn1_seqs = Vec::new();
    for _ in 0..3 {
        let seq = next_seq(&mut ws1).await.expect("frame on connection 1");
        conn1_seqs.push(seq);
    }
    let _ = ws1.close(None).await;

    let (mut ws2, _resp) = connect_async(url.as_str().into_client_request().expect("req"))
        .await
        .expect("ws connect 2 (reconnect)");
    ws2.send(Message::text(r#"{"type":"user_input","text":"second"}"#))
        .await
        .expect("send 2");
    let first_on_reconnect = next_seq(&mut ws2).await.expect("frame on connection 2");
    let mut all_seqs = conn1_seqs.clone();
    all_seqs.push(first_on_reconnect);

    // First frame after reconnect continues past everything connection 1
    // consumed (no restart at 1).
    assert!(
        first_on_reconnect > *conn1_seqs.last().expect("connection 1 got frames"),
        "reconnect must not restart seq: connection 1 saw {conn1_seqs:?}, reconnect started at {first_on_reconnect}"
    );
    // Across both connections the seq set has no duplicates: the counter
    // is session-wide, not per-connection.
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
    // Error frames draw from the same session counter as normal frames:
    // a connection that already consumed normal frames, then errors,
    // must emit its error frame with the next session seq (continuing
    // the normal frames it just sent, not a fresh sequence).
    let addr = spawn_server(configured("errseq")).await;
    let url = format!("ws://{addr}/ws?token=errseq");
    let (mut ws, _resp) = connect_async(url.into_client_request().expect("req"))
        .await
        .expect("ws connect");
    ws.send(Message::text(
        r#"{"type":"user_input","text":"before error"}"#,
    ))
    .await
    .expect("send normal");
    let mut last_normal = 0;
    for _ in 0..3 {
        let seq = next_seq(&mut ws).await.expect("normal frame");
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
    // yields strictly increasing seq (the pre-123 single-connection
    // semantics, now backed by the shared counter).
    let addr = spawn_server(configured("mono")).await;
    let url = format!("ws://{addr}/ws?token=mono");
    let (mut ws, _resp) = connect_async(url.into_client_request().expect("req"))
        .await
        .expect("ws connect");
    let mut last = 0u64;
    for turn in 0..2 {
        ws.send(Message::text(format!(
            r#"{{"type":"user_input","text":"turn {turn}"}}"#
        )))
        .await
        .expect("send");
        for _ in 0..3 {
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
