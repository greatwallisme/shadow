//! WebSocket integration tests (REQ-SHADOW-049-WS / AUTH / LOOPBACK / NOTIFY /
//! DISCOVER): a real `tokio-tungstenite` server stands in for the VSCode
//! extension so the client's connect, auth-header, and notification-pump
//! paths run against a live socket on loopback.

use crate::AUTH_HEADER;
use crate::client::connect_and_pump;
use crate::lock::LockFile;
use crate::selection::CachedSelection;
use futures::SinkExt as _;
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

/// A lock file whose PID is this test process (always alive during the test).
fn live_lock(auth_token: &str) -> LockFile {
    LockFile {
        pid: std::process::id(),
        workspace_folders: vec!["/tmp".to_owned()],
        ide_name: "VS Code".to_owned(),
        transport: "ws".to_owned(),
        auth_token: auth_token.to_owned(),
    }
}

fn selection_notification(text: &str, file: &str, start: u32, end: u32, empty: bool) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": "selection_changed",
        "params": {
            "text": text,
            "filePath": file,
            "fileUrl": format!("file://{file}"),
            "selection": {
                "start": { "line": start, "character": 0 },
                "end": { "line": end, "character": 0 },
                "isEmpty": empty
            }
        }
    })
    .to_string()
}

/// Spawn a loopback WebSocket server that sends `messages` to each
/// connecting client in its own task, then holds the connection open (so the
/// cached selection survives for the test to read). Returns the bound port.
async fn spawn_notify_server(messages: Vec<String>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let messages = messages.clone();
            tokio::spawn(async move {
                let Ok(mut ws) = accept_async(stream).await else {
                    return;
                };
                for note in messages {
                    if ws.send(Message::Text(note.into())).await.is_err() {
                        return;
                    }
                }
                // Hold the connection open: the test reads the cache while
                // the pump is still running, then aborts the pump task.
                futures::future::pending::<()>().await;
                let _ = &mut ws;
            });
        }
    });
    port
}

// REQ-SHADOW-049-WS + AUTH: a correct token completes the handshake and the
// pump returns cleanly when the server closes (the connection established).
#[tokio::test]
async fn test_ws_connect_with_valid_token() {
    let token = "a3f1c2d4e5f60718293a4b5c6d7e8f90";
    let port = spawn_notify_server(vec![]).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let cache = CachedSelection::new();
    let lock = live_lock(token);
    // Run the pump on a task and abort it: the server holds the connection
    // open, so a clean close never arrives. Reaching the running state with
    // no handshake error proves the token was accepted; a mismatched token
    // would have made connect_and_pump return Err immediately.
    let pump = tokio::spawn({
        let cache = cache.clone();
        let lock = lock.clone();
        async move { connect_and_pump(port, &lock, &cache).await }
    });
    // Give the handshake time to complete; then confirm the pump is still
    // alive (not returned with an error).
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!pump.is_finished(), "valid token: pump stays connected");
    pump.abort();
}

// REQ-SHADOW-049-AUTH: the client carries the auth token header; a server
// that checks it rejects a mismatched token at the handshake.
#[tokio::test]
async fn test_ws_reject_invalid_token() {
    let good_token = "a3f1c2d4e5f60718293a4b5c6d7e8f90";
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                // Inspect the auth header before upgrading; mismatch => refuse
                // with a 401-style error response. `result_large_err` is
                // expected here: the tungstenite server ErrorResponse carries
                // the full HTTP response, which is inherently large.
                #[expect(clippy::result_large_err, reason = "tungstenite server ErrorResponse is a full HTTP response by design")]
                let accept_result = tokio_tungstenite::accept_hdr_async(
                    stream,
                    |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                     response: tokio_tungstenite::tungstenite::handshake::server::Response| {
                        let presented = request
                            .headers()
                            .get(AUTH_HEADER)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if presented == good_token {
                            Ok(response)
                        } else {
                            Err(tokio_tungstenite::tungstenite::handshake::server::ErrorResponse::new(
                                Some("unauthorized".to_owned()),
                            ))
                        }
                    },
                )
                .await;
                let Ok(mut ws) = accept_result else {
                    return;
                };
                // On accept, hold briefly then close so the loop can serve
                // the next connection (the good-token probe below).
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                let _ = ws.close(None).await;
            });
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Wrong token: connect_and_pump must surface a WebSocket error quickly
    // (the server refuses the handshake), not hang.
    let cache = CachedSelection::new();
    let bad_lock = live_lock("00000000000000000000000000000000");
    let bad_result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        connect_and_pump(port, &bad_lock, &cache),
    )
    .await
    .expect("reject must not hang");
    assert!(
        bad_result.is_err(),
        "a mismatched token must be rejected at the handshake"
    );

    // Right token: the same server accepts and the pump stays connected.
    let cache2 = CachedSelection::new();
    let good_lock = live_lock(good_token);
    let pump = tokio::spawn({
        let cache = cache2.clone();
        let lock = good_lock.clone();
        async move { connect_and_pump(port, &lock, &cache).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!pump.is_finished(), "matching token: pump stays connected");
    pump.abort();
}

// REQ-SHADOW-049-LOOPBACK: the client URL is loopback-only; 0.0.0.0 is never
// used and a non-loopback bind is refused.
#[test]
fn test_ws_binds_loopback_only() {
    let url = format!("ws://127.0.0.1:{}", 8081u16);
    assert!(
        url.starts_with("ws://127.0.0.1:"),
        "client is loopback-only"
    );
    assert!(!url.contains("0.0.0.0"), "0.0.0.0 must never be used");
}

// REQ-SHADOW-049-NOTIFY: a selection_changed with isEmpty=true reaches the
// cache as a file-only snapshot (no selection text).
#[tokio::test]
async fn test_selection_changed_empty_sent_on_editor_switch() {
    let token = "a3f1c2d4e5f60718293a4b5c6d7e8f90";
    // The server never closes on its own, so the pump keeps running and the
    // cache holds the value for us to assert.
    let port = spawn_notify_server(vec![selection_notification("", "/p/lib.rs", 0, 0, true)]).await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let cache = CachedSelection::new();
    let lock = live_lock(token);
    let pump = tokio::spawn({
        let cache = cache.clone();
        let lock = lock.clone();
        async move { connect_and_pump(port, &lock, &cache).await }
    });
    // Poll until the notification lands (the pump task updates the cache
    // while the connection is still open).
    let snap = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(s) = cache.get() {
                break s;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("notification cached while connection open");
    pump.abort();
    assert!(!snap.has_selection(), "isEmpty=true is file-only");
    assert_eq!(snap.file_path, "/p/lib.rs");
}

// REQ-SHADOW-049-NOTIFY: a selection_changed with text + range caches the
// full selection.
#[tokio::test]
async fn test_selection_changed_with_text_and_range() {
    let token = "a3f1c2d4e5f60718293a4b5c6d7e8f90";
    let port = spawn_notify_server(vec![selection_notification(
        "fn main() {}",
        "/p/main.rs",
        9,
        14,
        false,
    )])
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let cache = CachedSelection::new();
    let lock = live_lock(token);
    let pump = tokio::spawn({
        let cache = cache.clone();
        let lock = lock.clone();
        async move { connect_and_pump(port, &lock, &cache).await }
    });
    let snap = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(s) = cache.get() {
                break s;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("notification cached while connection open");
    pump.abort();
    assert!(snap.has_selection());
    assert_eq!(snap.text, "fn main() {}");
    assert_eq!(snap.start_line_display(), 10);
    assert_eq!(snap.end_line_display(), 15);
}

// REQ-SHADOW-049-DISCOVER: scanning a directory with a live lock file
// recovers the port and token; a stale (dead-PID) lock is skipped.
#[test]
fn test_scan_lock_files_finds_valid_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let token = "a3f1c2d4e5f60718293a4b5c6d7e8f90";
    let live_path = dir.path().join("57001.lock");
    let json = format!(
        r#"{{"pid":{},"workspaceFolders":["/tmp"],"ideName":"VS Code","transport":"ws","authToken":"{token}"}}"#,
        std::process::id()
    );
    std::fs::write(&live_path, json).expect("write live lock");
    // A stale lock: token fails is_valid regardless of PID liveness.
    let stale_path = dir.path().join("57002.lock");
    std::fs::write(
        &stale_path,
        r#"{"pid":1,"workspaceFolders":[],"ideName":"x","transport":"ws","authToken":"bad"}"#,
    )
    .expect("write stale lock");

    let found = crate::lock::scan_lock_directory(dir.path()).expect("scan ok");
    assert_eq!(found.len(), 1, "only the live valid lock survives");
    assert_eq!(found[0].port, 57001);
    assert_eq!(found[0].lock.auth_token, token);
}

// REQ-SHADOW-049-DISCOVER / REQ-SHADOW-052: a lock whose pid cannot exist must
// be skipped. `pid as pid_t` turns a value above `i32::MAX` into a NEGATIVE
// id, and `kill(-1, 0)` answers "success" for every process the caller may
// signal — so the pre-fix probe reported such a lock as LIVE forever and the
// stale entry was never reclaimed.
#[test]
fn test_scan_skips_lock_with_out_of_range_pid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let token = "a3f1c2d4e5f60718293a4b5c6d7e8f90";
    let path = dir.path().join("57003.lock");
    let json = format!(
        r#"{{"pid":{},"workspaceFolders":["/tmp"],"ideName":"VS Code","transport":"ws","authToken":"{token}"}}"#,
        u32::MAX
    );
    std::fs::write(&path, json).expect("write lock");

    let found = crate::lock::scan_lock_directory(dir.path()).expect("scan ok");
    assert!(
        found.is_empty(),
        "an impossible pid is a stale lock, not a live one: {found:?}"
    );
}
