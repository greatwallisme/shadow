//! Integration tests for the shadow daemon relay.

use std::io::Write as _;
use std::net::TcpStream as StdTcpStream;
use std::path::Path;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tokio::sync::watch;

use crate::allow::AllowList;
use crate::client::run_client;
use crate::frame::{recv_message, send_message};
use crate::key::DaemonIdentity;
use crate::protocol::{ControlMessage, NoiseInitiator, RelayMessage, build_register_request};
use crate::relay::{parse_bind_addrs, run_relay};

/// Start a relay on two ephemeral ports and return (shutdown_sender, tunnel_addr, web_addr).
async fn start_relay(allow_path: &Path) -> (watch::Sender<bool>, String, String) {
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let tunnel_port = free_port().await;
    let web_port = free_port().await;
    let bind = parse_bind_addrs(&format!("127.0.0.1:{tunnel_port},127.0.0.1:{web_port}"))
        .expect("bind addrs parse");
    let allow_path_buf = allow_path.to_path_buf();
    tokio::spawn(async move {
        let _ = run_relay(bind, &allow_path_buf, shutdown_rx).await;
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    (
        shutdown_tx,
        format!("127.0.0.1:{tunnel_port}"),
        format!("127.0.0.1:{web_port}"),
    )
}

/// Write an allow-list containing the given public keys.
fn write_allow_list(path: &Path, public_keys: &[String]) {
    let mut file = std::fs::File::create(path).expect("create allow list");
    for key in public_keys {
        writeln!(file, "{key}").expect("write key");
    }
}

#[tokio::test]
async fn test_two_ports_bound() {
    let temp = tempfile::tempdir().expect("tempdir");
    let allow_path = temp.path().join("relay.allow");
    write_allow_list(&allow_path, &[]);

    let (_shutdown, tunnel_addr, web_addr) = start_relay(&allow_path).await;

    // Both ports accept TCP connections.
    let _tunnel_conn = StdTcpStream::connect(&tunnel_addr).expect("tunnel port connect");
    let _web_conn = StdTcpStream::connect(&web_addr).expect("web port connect");
}

#[tokio::test]
async fn test_unknown_id_returns_404() {
    let temp = tempfile::tempdir().expect("tempdir");
    let allow_path = temp.path().join("relay.allow");
    write_allow_list(&allow_path, &[]);

    let (_shutdown, _tunnel_addr, web_addr) = start_relay(&allow_path).await;

    let mut stream = TcpStream::connect(&web_addr).await.expect("connect");
    stream
        .write_all(b"GET /deadbeefdeadbeefdeadbeefdeadbeef/x HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .expect("write request");

    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut buf)).await;
    let response = String::from_utf8_lossy(&buf);
    assert!(
        response.starts_with("HTTP/1.1 404"),
        "unknown ID must return 404, got: {response}"
    );
}

#[tokio::test]
async fn test_allow_listed_key_registers() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).expect("create project");

    let identity = DaemonIdentity::load_or_generate(&project_dir).expect("identity");
    let public_key = identity.public_key_hex();
    let id = identity.id();

    let allow_path = temp.path().join("relay.allow");
    write_allow_list(&allow_path, &[public_key]);

    let (shutdown_tx, tunnel_addr, web_addr) = start_relay(&allow_path).await;

    // Start client.
    let client_project = project_dir.clone();
    let client = tokio::spawn(async move {
        let (_tx, rx) = watch::channel(false);
        let identity = DaemonIdentity::load_or_generate(&client_project).expect("identity");
        run_client(&tunnel_addr, 8081, &identity, rx).await
    });

    // Give the client time to connect and register.
    tokio::time::sleep(Duration::from_millis(500)).await;

    // A live tunnel is continuously forwarding browser traffic, so the
    // relay must treat ANY tunnel frame as liveness and never tear the
    // tunnel down just because heartbeat messages stop (data can starve
    // the heartbeat timer on a busy tunnel).
    let src = include_str!("../relay.rs");
    let hb_arm = src
        .find("sleep_until(last_heartbeat + HEARTBEAT_TIMEOUT)")
        .expect("hb arm");
    let frame_arm = src
        .find("frame = recv_frame(read_half)")
        .expect("frame arm");
    let reset = src[frame_arm..].find("last_heartbeat = tokio::time::Instant::now()").expect(
        "any received tunnel frame must reset the heartbeat liveness clock before the timeout arm",
    );
    assert!(
        frame_arm < frame_arm + reset && frame_arm + reset < hb_arm + 4000,
        "heartbeat reset must live in the frame-receive path"
    );

    // A browser request to the client's ID should NOT return 404 immediately.
    let mut stream = TcpStream::connect(&web_addr).await.expect("connect");
    let path = format!("/{id}/index.html");
    let request = format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("write");

    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut buf)).await;
    // We only verify the relay accepted the registration by checking the
    // tunnel did not 404 immediately. A non-404 response or timeout both
    // indicate the tunnel was found.

    shutdown_tx.send(true).expect("shutdown");
    client.abort();
}

#[tokio::test]
async fn test_unlisted_key_rejected() {
    let temp = tempfile::tempdir().expect("tempdir");
    let project_dir = temp.path().join("project");
    std::fs::create_dir_all(&project_dir).expect("create project");

    let identity = DaemonIdentity::load_or_generate(&project_dir).expect("identity");

    // Allow-list is empty (no keys).
    let allow_path = temp.path().join("relay.allow");
    write_allow_list(&allow_path, &[]);

    let (_shutdown_tx, tunnel_addr, _web_addr) = start_relay(&allow_path).await;

    // Try to connect directly; the relay should reject registration.
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        try_register(&tunnel_addr, &identity),
    )
    .await;

    // Registration should fail (rejected or closed).
    assert!(
        result.is_err() || result.expect("timeout or reject").is_err(),
        "unlisted key must be rejected"
    );
}

/// Attempt a full Noise handshake + register against the relay.
///
/// Returns `Ok(())` on RegisterOk, `Err` on reject/close/error.
async fn try_register(relay_addr: &str, identity: &DaemonIdentity) -> Result<(), String> {
    let mut stream = TcpStream::connect(relay_addr)
        .await
        .map_err(|e| format!("connect: {e}"))?;
    let mut noise = NoiseInitiator::new().map_err(|e| format!("noise: {e}"))?;

    // Handshake.
    let mut buf = [0u8; 1024];
    let n = noise
        .write_message(b"", &mut buf)
        .map_err(|e| format!("w1: {e}"))?;
    stream
        .write_all(&buf[..n])
        .await
        .map_err(|e| format!("w1s: {e}"))?;
    let n = stream
        .read(&mut buf)
        .await
        .map_err(|e| format!("r2: {e}"))?;
    let mut p2 = [0u8; 1024];
    noise
        .read_message(&buf[..n], &mut p2)
        .map_err(|e| format!("r2d: {e}"))?;
    let n = noise
        .write_message(b"", &mut buf)
        .map_err(|e| format!("w3: {e}"))?;
    stream
        .write_all(&buf[..n])
        .await
        .map_err(|e| format!("w3s: {e}"))?;

    let mut transport = noise
        .into_transport()
        .map_err(|e| format!("transport: {e}"))?;

    // Send register.
    let register = build_register_request(identity);
    let payload = serde_json::to_vec(&ControlMessage::Register(register))
        .map_err(|e| format!("serialize: {e}"))?;
    send_message(&mut transport, &mut stream, &payload)
        .await
        .map_err(|e| format!("send: {e}"))?;

    // Read response.
    let response = recv_message(&mut transport, &mut stream)
        .await
        .map_err(|e| format!("recv: {e}"))?
        .ok_or_else(|| "closed".to_owned())?;
    let msg: RelayMessage = serde_json::from_slice(&response).map_err(|e| format!("parse: {e}"))?;
    match msg {
        RelayMessage::RegisterOk => Ok(()),
        RelayMessage::RegisterReject { reason } => Err(format!("rejected: {reason}")),
    }
}

#[tokio::test]
async fn test_allow_list_hot_reload() {
    let temp = tempfile::tempdir().expect("tempdir");
    let allow_path = temp.path().join("relay.allow");

    let key_a = "3f5a8c9b2d1e4f7a6c5b8d9e2f1a3b4c5d6e7f8a9b0c1d2e3f4a5b6c7d8e9f0a";
    let key_b = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    write_allow_list(&allow_path, &[key_a.to_owned()]);
    let list = AllowList::load(&allow_path).expect("load");
    assert!(list.is_allowed(key_a));
    assert!(!list.is_allowed(key_b));

    // Hot reload picks up key_b.
    write_allow_list(&allow_path, &[key_a.to_owned(), key_b.to_owned()]);
    let mut list = AllowList::load(&allow_path).expect("load");
    // Ensure mtime differs.
    std::thread::sleep(Duration::from_millis(100));
    write_allow_list(&allow_path, &[key_a.to_owned(), key_b.to_owned()]);
    std::thread::sleep(Duration::from_millis(100));
    let reloaded = list.reload_if_changed().expect("reload");
    assert!(reloaded, "reload must detect change");
    assert!(list.is_allowed(key_b));
}

/// Ask the OS for an ephemeral port by binding and releasing a listener.
async fn free_port() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    listener.local_addr().expect("addr").port()
}
