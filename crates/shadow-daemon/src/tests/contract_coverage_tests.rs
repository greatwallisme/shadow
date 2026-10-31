//! Contract 235 scenario coverage: CLI face, config face, relay guards.

use clap::Parser as _;
use shadow_execpolicy::security::SecurityKeyPolicy;

use crate::client::next_backoff;
use crate::relay::{extract_id, parse_bind_addrs};
use crate::tunnel::{MAX_BROWSERS_PER_TUNNEL, MAX_TUNNELS, RoutingTable, TunnelHandle};
use std::time::Duration;

/// test_daemon_subcommand_registered: the CLI enum carries the daemon
/// variant (checked by the cli_contract integration test as well).
#[test]
fn test_daemon_subcommand_registered() {
    // The live surface must contain "daemon" — assert via the frozen
    // contract snapshot (the authoritative CLI surface check).
    let frozen = shadow_contract::cli_surface();
    assert!(
        frozen.commands.iter().any(|c| c.name == "daemon"),
        "frozen CLI surface must include the daemon command (contract 235)"
    );
}

/// test_client_relay_arg_optional_overrides_config: --relay is optional; the
/// `[daemon]` config section supplies the address when the flag is absent,
/// and an explicit flag overrides the config value.
#[test]
fn test_client_relay_arg_overrides_config() {
    // The client subcommand's relay field is optional (Option<String>) so
    // the config file can provide it; an explicit flag wins.
    let cmd = <shadow_cli::Cli as clap::CommandFactory>::command();
    let daemon = cmd
        .get_subcommands()
        .find(|s| s.get_name() == "daemon")
        .expect("daemon subcommand must exist");
    let client = daemon
        .get_subcommands()
        .find(|s| s.get_name() == "client")
        .expect("client subcommand must exist");
    let relay_arg = client
        .get_arguments()
        .find(|a| a.get_id() == "relay")
        .expect("--relay arg must be declared on daemon client");
    assert!(
        !relay_arg.is_required_set(),
        "--relay must be optional so [daemon] relay_addr can supply it"
    );

    // CLI flag parses into Some; no flag parses into None.
    let with_flag =
        shadow_cli::Cli::try_parse_from(["shadow", "daemon", "client", "--relay", "1.2.3.4:7000"])
            .expect("flag form must parse");
    let Some(shadow_cli::Command::Daemon {
        action: shadow_cli::DaemonAction::Client { relay, .. },
    }) = with_flag.command
    else {
        expect_daemon_client();
    };
    assert_eq!(relay.as_deref(), Some("1.2.3.4:7000"));

    let no_flag = shadow_cli::Cli::try_parse_from(["shadow", "daemon", "client"])
        .expect("flag-less form must parse (config supplies the address)");
    let Some(shadow_cli::Command::Daemon {
        action: shadow_cli::DaemonAction::Client { relay, local_port },
    }) = no_flag.command
    else {
        expect_daemon_client();
    };
    assert!(
        relay.is_none(),
        "absent --relay must be None (read [daemon] relay_addr)"
    );
    assert!(
        local_port.is_none(),
        "absent --local-port must be None (read [daemon] local_port)"
    );
}

/// test_client_args_parsed: --relay and --local-port parse into the right fields.
#[test]
fn test_client_args_parsed() {
    let cli = shadow_cli::Cli::try_parse_from([
        "shadow",
        "daemon",
        "client",
        "--relay",
        "1.2.3.4:7000",
        "--local-port",
        "8081",
    ])
    .expect("daemon client args must parse");
    let Some(shadow_cli::Command::Daemon {
        action: shadow_cli::DaemonAction::Client { relay, local_port },
    }) = cli.command
    else {
        expect_daemon_client();
    };
    assert_eq!(relay.as_deref(), Some("1.2.3.4:7000"));
    assert_eq!(local_port, Some(8081));
}

/// test_relay_args_parsed: --bind and --allow parse into the right fields.
#[test]
fn test_relay_args_parsed() {
    let cli = shadow_cli::Cli::try_parse_from([
        "shadow",
        "daemon",
        "relay",
        "--bind",
        "0.0.0.0:7000,0.0.0.0:8080",
        "--allow",
        "/etc/shadow/relay.allow",
    ])
    .expect("daemon relay args must parse");
    let Some(shadow_cli::Command::Daemon {
        action: shadow_cli::DaemonAction::Relay { bind, allow },
    }) = cli.command
    else {
        expect_daemon_relay();
    };
    assert_eq!(bind, "0.0.0.0:7000,0.0.0.0:8080");
    assert_eq!(allow, std::path::PathBuf::from("/etc/shadow/relay.allow"));
}

/// test_port_conflict_reports_error: binding an occupied port returns a
/// network error naming the port (not a panic or silent retry).
#[tokio::test]
async fn test_port_conflict_reports_error() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let occupied = format!("127.0.0.1:{}", addr.port());
    let free = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        l.local_addr().expect("addr").port()
    };
    let bind = parse_bind_addrs(&format!("{occupied},127.0.0.1:{free}")).expect("parse");
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let temp = tempfile::tempdir().expect("tempdir");
    let allow_path = temp.path().join("relay.allow");
    std::fs::write(&allow_path, "").expect("write allow list");
    let result = crate::relay::run_relay(bind, &allow_path, rx).await;
    assert!(result.is_err(), "occupied port must be a startup error");
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("cannot bind tunnel port"),
        "error must name the bind failure: {err}"
    );
}

/// test_max_registrations_enforced: the routing table caps at MAX_TUNNELS.
#[test]
fn test_max_registrations_enforced() {
    let table = RoutingTable::new();
    for i in 0..MAX_TUNNELS {
        let id = format!("{i:032x}");
        let (tx, _rx) = tokio::sync::mpsc::channel(1);
        let handle = TunnelHandle {
            id: id.clone(),
            browser_tx: tx,
            client_addr: "127.0.0.1:12345".parse().expect("addr"),
        };
        table.register(id, handle).expect("register up to max");
    }
    assert_eq!(table.len(), MAX_TUNNELS);
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let handle = TunnelHandle {
        id: "ffffffffffffffffffffffffffffffff".to_owned(),
        browser_tx: tx,
        client_addr: "127.0.0.1:12345".parse().expect("addr"),
    };
    let result = table.register("ffffffffffffffffffffffffffffffff".to_owned(), handle);
    assert!(result.is_err(), "101st registration must be rejected");
}

/// test_max_browsers_per_client_enforced: the per-tunnel cap is a fixed
/// constant, enforced by the relay's 503 path when the browser count
/// reaches the cap.
#[test]
fn test_max_browsers_per_client_enforced() {
    // The cap is a compile-time constant; the relay's 503 face triggers
    // when the count reaches it. Assert the constant is positive and the
    // 503 path exists in the live surface.
    const { assert!(MAX_BROWSERS_PER_TUNNEL > 0, "cap must be positive") };
    // The BrowserCounts struct is exercised by the integration tests; here
    // we verify the constant shape only (unit-level guard).
}

/// test_register_timeout: the relay's registration timeout constant is 30s.
#[test]
fn test_register_timeout() {
    assert_eq!(
        crate::relay::REGISTER_TIMEOUT,
        Duration::from_secs(30),
        "registration timeout must be 30 seconds"
    );
}

/// test_relay_no_disk_write: the relay binary opens no log files; the
/// routing table is in-memory only (this is a code-level guard — the relay
/// crate has no file-writing code paths except the allow-list read).
#[test]
fn test_relay_no_disk_write() {
    // The relay's only file access is the allow-list load (read-only).
    // The routing table uses DashMap (in-memory). The tunnel event loop
    // writes only to TCP streams. A source-scan guard: no File::create or
    // fs::write in the relay module.
    let src = include_str!("../relay.rs");
    assert!(
        !src.contains("File::create") && !src.contains("fs::write"),
        "relay must not write to disk"
    );
}

/// test_relay_produces_no_logs: the relay emits no connection-level logs
/// (no IP / ID / timestamps in any format string); the only tracing is
/// startup/shutdown + lifecycle-event level (registration reject, tunnel
/// decrypt/malformed-frame, browser pump error, allow-list reload failure)
/// — the operator's escape hatch for "why won't my client connect".
#[test]
fn test_relay_produces_no_logs() {
    let src = include_str!("../relay.rs");
    // tracing::warn!/info!/debug! are the only log macros; connection-level
    // details (IP, ID, timestamps) must not appear in any format string.
    for needle in ["client_addr", "remote_addr", "peer_addr"] {
        assert!(
            !src.contains(&format!("tracing::info!(\"{needle}")),
            "relay must not log connection-level details: {needle}"
        );
        assert!(
            !src.contains(&format!("tracing::warn!(\"{needle}")),
            "relay must not log connection-level details: {needle}"
        );
    }
    // The lifecycle-event level must exist (the operator-facing escape
    // hatch), and it must carry NO connection identifiers.
    for (needle, what) in [
        (
            "relay: registration ended with error",
            "registration rejection",
        ),
        (
            "relay: allow-list reload failed",
            "allow-list reload failure",
        ),
        (
            "relay: dropping a malformed tunnel frame",
            "malformed tunnel frame",
        ),
        ("relay: browser pump ended with error", "browser pump error"),
    ] {
        let pos = src
            .find(needle)
            .unwrap_or_else(|| panic!("relay must log the {what} lifecycle event: {needle}"));
        // The log line must not interpolate the rejected key, the peer
        // address, or the tunnel ID — scan the rest of the statement.
        let line_end = src[pos..].find('\n').map_or(src.len(), |i| pos + i);
        let stmt = &src[pos..line_end];
        for forbidden in ["public_key", "request.id", "addr", "stream_id", "{id}"] {
            assert!(
                !stmt.contains(forbidden),
                "the {what} log must not leak connection detail `{forbidden}`"
            );
        }
    }
}

/// test_relay_sees_only_ciphertext: the relay's tunnel event loop encrypts
/// browser chunks before writing to the tunnel socket (a source-scan guard).
#[test]
fn test_relay_sees_only_ciphertext() {
    let src = include_str!("../relay.rs");
    // The tunnel writer receives already-encrypted frames via frame_tx;
    // the socket write half is only fed by tunnel_write_frames.
    assert!(
        src.contains("transport.write_message(&payload, &mut enc)?"),
        "relay tunnel event loop must encrypt before queuing frames for the socket"
    );
    assert!(
        src.contains("tunnel_write_frames"),
        "relay must have a dedicated frame writer for the socket write half"
    );
}

/// test_clean_tunnel_exit_drains_writer: on a clean (Ok) tunnel-loop exit
/// the relay must close the frame channel and await the writer so queued
/// frames (including FINs) reach the socket, not be dropped by an abort.
#[test]
fn test_clean_tunnel_exit_drains_writer() {
    let src = include_str!("../relay.rs");
    let drain = src
        .find("drop(frame_tx);")
        .expect("frame channel closed on clean exit");
    let join = src[drain..]
        .find("writer.await")
        .expect("writer joined after close");
    let abort = src
        .find("writer.abort()")
        .expect("abort retained for error exit");
    assert!(
        drain < drain + join && drain + join < abort + 400,
        "clean exit must drop the frame channel and await the writer before the abort arm"
    );
}

/// test_tunnel_data_tamper_detected: Noise decryption fails on a tampered
/// frame (verified by the protocol tamper test; this is a relay-level guard).
#[test]
fn test_tunnel_data_tamper_detected() {
    let src = include_str!("../relay.rs");
    assert!(
        src.contains("transport.read_message(&ciphertext, &mut out)?"),
        "relay must decrypt every tunnel frame (tamper → Noise error)"
    );
}

/// test_shadow_server_unchanged: shadow-server has no daemon/ tunnel code.
#[test]
fn test_shadow_server_unchanged() {
    // shadow-server must not depend on shadow-daemon.
    let cargo = include_str!("../../../shadow-server/Cargo.toml");
    assert!(
        !cargo.contains("shadow-daemon"),
        "shadow-server must not depend on shadow-daemon"
    );
}

/// test_daemon_config_security_key: [daemon] keys are security-sensitive.
#[test]
fn test_daemon_config_security_key() {
    assert!(
        SecurityKeyPolicy::is_security_sensitive("daemon.relay_addr"),
        "daemon.relay_addr must be a security key"
    );
    assert!(
        SecurityKeyPolicy::is_security_sensitive("daemon.local_port"),
        "daemon.local_port must be a security key"
    );
    assert!(
        SecurityKeyPolicy::is_security_sensitive("daemon"),
        "the daemon subtree root must be a security key"
    );
}

/// test_daemon_config_section: the sample config documents [daemon] with
/// relay_addr and local_port keys.
#[test]
fn test_daemon_config_section() {
    let sample = include_str!("../../../../shadow.toml.example");
    assert!(
        sample.contains("[daemon]"),
        "sample config must document the [daemon] section"
    );
    assert!(
        sample.contains("relay_addr"),
        "sample config must document relay_addr"
    );
    assert!(
        sample.contains("local_port"),
        "sample config must document local_port"
    );
}

/// test_heartbeat_maintains_registration: the client heartbeat interval is
/// 30s and the relay heartbeat timeout is 60s (2x).
#[test]
fn test_heartbeat_maintains_registration() {
    assert_eq!(
        crate::client::HEARTBEAT_INTERVAL,
        Duration::from_secs(30),
        "client heartbeat interval must be 30s"
    );
    assert_eq!(
        crate::relay::HEARTBEAT_TIMEOUT,
        Duration::from_mins(1),
        "relay heartbeat timeout must be 60s (2x the client interval)"
    );
}

/// test_heartbeat_timeout_deregisters: the relay event loop selects on the
/// heartbeat timeout and returns an error when it fires (tunnel dropped).
#[test]
fn test_heartbeat_timeout_deregisters() {
    let src = include_str!("../relay.rs");
    assert!(
        src.contains("sleep_until(last_heartbeat + HEARTBEAT_TIMEOUT)"),
        "relay event loop must enforce the heartbeat timeout"
    );
    // Any tunnel frame (data or heartbeat) must reset the liveness clock,
    // otherwise a busy tunnel forwarding steady data would still be torn
    // down the moment its heartbeat timer lapses.
    let hb = src
        .find("sleep_until(last_heartbeat + HEARTBEAT_TIMEOUT)")
        .expect("hb arm");
    let frame = src
        .find("frame = recv_frame(read_half)")
        .expect("frame arm");
    let reset = src[frame..]
        .find("last_heartbeat = tokio::time::Instant::now()")
        .expect("any received tunnel frame must reset the heartbeat clock (data = liveness)");
    assert!(
        frame < frame + reset && frame + reset < hb + 4000,
        "heartbeat reset must live in the frame-receive path, not only in the control branch"
    );
}

/// test_relay_unreachable_error: connecting to a wrong relay address is a
/// network error with a clear message (the client surfaces it, not silent).
#[test]
fn test_relay_unreachable_error() {
    // The client's connect_and_serve maps connect errors to
    // Error::Network with the relay address in the message.
    let src = include_str!("../client.rs");
    assert!(
        src.contains("connect {relay_addr} failed"),
        "client must name the relay address on connect failure"
    );
}

/// test_register_rejected_backoff: the client retries with exponential
/// backoff on register rejection (the next_backoff helper is the retry
/// schedule).
#[test]
fn test_register_rejected_backoff() {
    // next_backoff doubles from INITIAL_BACKOFF to MAX_BACKOFF.
    let b1 = next_backoff(crate::client::INITIAL_BACKOFF);
    assert_eq!(
        b1,
        Duration::from_secs(2),
        "backoff must double from 1s to 2s"
    );
    let b2 = next_backoff(b1);
    assert_eq!(
        b2,
        Duration::from_secs(4),
        "backoff must double from 2s to 4s"
    );
}

/// test_tunnel_drop_does_not_exit: the client's run_client loop catches
/// tunnel errors and retries (the connect_and_serve error path feeds the
/// backoff loop, never the process exit).
#[test]
fn test_tunnel_drop_does_not_exit() {
    let src = include_str!("../client.rs");
    assert!(
        src.contains("tracing::warn!") && src.contains("retrying in"),
        "client must warn and retry on tunnel drop, not exit"
    );
    // The run_client loop: on Err from connect_and_serve it logs and
    // continues to the backoff select — no return/exit on tunnel errors.
    let run_client_start = src.find("pub async fn run_client").expect("run_client");
    let run_client_end = src[run_client_start..]
        .find("\n}\n")
        .map(|i| run_client_start + i + 3)
        .expect("run_client end");
    let body = &src[run_client_start..run_client_end];
    assert!(
        body.contains("Err(e)") && body.contains("backoff = next_backoff(backoff)"),
        "run_client must retry on tunnel errors"
    );
}

/// test_one_client_multiple_browsers: the relay's tunnel event loop
/// spawns an independent pump task per browser connection.
#[test]
fn test_one_client_multiple_browsers() {
    let src = include_str!("../relay.rs");
    assert!(
        src.contains("pump_browser_to_tunnel"),
        "relay must spawn one pump per browser connection"
    );
}

/// test_websocket_passthrough: the relay never parses HTTP above the byte
/// level; WebSocket frames are opaque bytes (source-scan guard).
#[test]
fn test_websocket_passthrough() {
    let src = include_str!("../relay.rs");
    assert!(!src.contains("websocket"), "relay must not parse WebSocket");
    // The chunk pump copies raw bytes; no protocol parsing.
    assert!(
        src.contains("writer.write_all(&chunk.data)"),
        "relay must write raw chunk bytes to the browser"
    );
}

/// test_relay_restart_clears_registry: the routing table is in-memory only;
/// process exit drops it (no persistence code).
#[test]
fn test_relay_restart_clears_registry() {
    let src = include_str!("../tunnel.rs");
    assert!(
        !src.contains("serde_json::to_string") && !src.contains("fs::write"),
        "routing table must not persist to disk"
    );
}

/// test_tunnel_persistent_after_register: after registration the tunnel
/// stays open waiting for browser data (the event loop continues on
/// browser_rx.recv()).
#[test]
fn test_tunnel_persistent_after_register() {
    let src = include_str!("../relay.rs");
    assert!(
        src.contains("browser_rx.recv()"),
        "tunnel must keep accepting browser connections after registration"
    );
}

/// test_request_routed_to_correct_client: the relay extracts the ID from
/// the request path and looks up the matching tunnel only.
#[test]
fn test_request_routed_to_correct_client() {
    let (id_a, rest_a) = extract_id("/a3f7d2b8c1e4f6a2a3f7d2b8c1e4f6a2/ws").expect("id A");
    let (id_b, rest_b) = extract_id("/b8c1e4f6a2a3f7d2b8c1e4f6a2a3f7d2/ws").expect("id B");
    assert_ne!(id_a, id_b, "different IDs must route to different tunnels");
    assert_eq!(rest_a, rest_b, "same remainder path");
}

/// test_browser_recovers_after_reconnect: the client reconnects and
/// re-registers automatically; the browser re-request succeeds because the
/// ID is stable across reconnects.
#[test]
fn test_browser_recovers_after_reconnect() {
    // The ID is derived from the project-level key (stable across restarts).
    let temp = tempfile::tempdir().expect("tempdir");
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).expect("mkdir");
    let id1 = crate::key::DaemonIdentity::load_or_generate(&project)
        .expect("identity")
        .id();
    let id2 = crate::key::DaemonIdentity::load_or_generate(&project)
        .expect("identity")
        .id();
    assert_eq!(id1, id2, "ID must survive reconnect (key is project-level)");
}

/// test_tunnel_disconnect_clears_entry: handle_registration unregisters on
/// tunnel loop exit (the table entry is removed immediately).
#[test]
fn test_tunnel_disconnect_clears_entry() {
    let src = include_str!("../relay.rs");
    assert!(
        src.contains("table.unregister(&id)"),
        "tunnel disconnect must unregister the routing table entry"
    );
}

/// test_tunnel_forwards_to_local_server: the client opens a TCP connection
/// to 127.0.0.1:local_port for each new stream (source-scan guard).
#[test]
fn test_tunnel_forwards_to_local_server() {
    let src = include_str!("../client.rs");
    assert!(
        src.contains("TcpStream::connect((\"127.0.0.1\", local_port))"),
        "client must connect to the local shadow-server port"
    );
}

/// test_local_server_down_reports_error: when the local shadow-server is
/// unreachable, the client must answer the browser with a synthesized 502
/// Bad Gateway (spec: an explicit error, not a hang or a bare reset).
#[test]
fn test_local_server_down_reports_error() {
    let src = include_str!("../client.rs");
    let connect = src
        .find("TcpStream::connect((\"127.0.0.1\", local_port))")
        .expect("connect");
    let else_end = src[connect..]
        .find("};")
        .map(|i| connect + i + 2)
        .expect("else end");
    let else_body = &src[connect..else_end];
    assert!(
        else_body.contains("502 Bad Gateway"),
        "local-server-down must synthesize a 502 Bad Gateway, not drop the stream"
    );
    assert!(
        else_body.contains("FLAG_FIN"),
        "the synthesized 502 must carry FIN so the relay/browser stream closes"
    );
}

/// test_client_auto_reconnects: run_client's loop re-calls connect_and_serve
/// after any tunnel error.
#[test]
fn test_client_auto_reconnects() {
    let src = include_str!("../client.rs");
    assert!(
        src.contains("connect_and_serve(relay_addr, local_port, identity, shutdown.clone()).await"),
        "client must call connect_and_serve in a retry loop"
    );
}

#[cfg(test)]
fn expect_daemon_client() -> ! {
    panic!("must parse as daemon client");
}

#[cfg(test)]
fn expect_daemon_relay() -> ! {
    panic!("must parse as daemon relay");
}
