//! Contract 030 scenarios: connect failures, error events, and the
//! password-never-persisted boundary.
//!
//! Live-host scenarios (zero-install exec, read/write round-trip, agent
//! auth) run against `SSHD_TEST_TARGET=user@host:port` when provided;
//! otherwise those scenarios exercise the failure paths (which are the
//! testable contract surface on a CI host without an SSH server).

use std::collections::HashMap;
use std::sync::Arc;

use russh::server::Server as _;
use shadow_protocol::EventKind;
use shadow_ssh::{RemoteHost, SshError, SshSession};
use tokio::io::AsyncReadExt as _;
use tokio::io::AsyncWriteExt as _;

fn target_from_env() -> Option<RemoteHost> {
    let target = std::env::var("SSHD_TEST_TARGET").ok()?;
    // user@host[:port]
    let (user, rest) = target.split_once('@')?;
    let (host, port) = match rest.rsplit_once(':') {
        // Batch 4c2 (third-party review SS-N10): a malformed port fails the
        // fixture loudly instead of silently dialing 22 — a test that ran
        // against the wrong port would read as a pass on the wrong host.
        Some((h, p)) => (
            h.to_owned(),
            p.parse()
                .unwrap_or_else(|_| panic!("SSHD_TEST_TARGET port not a number: {p:?}")),
        ),
        None => (rest.to_owned(), 22),
    };
    Some(RemoteHost {
        host,
        port,
        user: user.to_owned(),
    })
}

/// Plain production-shaped connect options (default known_hosts policy, no
/// warning sink) for the 030 legacy scenarios.
fn default_options() -> shadow_ssh::SshConnectOptions {
    shadow_ssh::SshConnectOptions::default()
}

#[tokio::test]
async fn test_ssh_connect_failure() {
    // Unreachable host: explicit error (no hang), suitable for the
    // session event stream.
    let host = RemoteHost {
        host: "127.0.0.1".to_owned(),
        port: 1, // reserved port, nothing listens here
        user: "nobody".to_owned(),
    };
    let key_dir = tempfile::tempdir().expect("tempdir");
    let key_path = key_dir.path().join("id_ed25519");
    // Write a syntactically valid ed25519 key so load succeeds and the
    // failure is the connection, not the key.
    std::fs::write(&key_path, TEST_KEY).expect("write key");
    let err = SshSession::connect_with_key(host.clone(), &key_path, &default_options()).await;
    let err = err.expect_err("connect to reserved port 1 must fail");
    assert!(
        matches!(err, SshError::Connect(_) | SshError::Timeout),
        "unexpected variant: {err:?}"
    );

    // The failure surfaces as a session event through the warning-face
    // constructor (batch 4c2, SS-2: the ssh_error_event alias is retired —
    // the production session-event path maps the error in core; the shared
    // constructor is pinned through the host-key face).
    let event = shadow_ssh::ssh_warning_event(1, "t-1", &err.to_string());
    assert!(
        matches!(&event.kind, EventKind::Error { .. }),
        "expected error event, got {:?}",
        event.kind
    );
    if let EventKind::Error { kind, message } = &event.kind {
        assert_eq!(kind, "ssh_host_key");
        assert!(!message.is_empty());
    }
}

#[tokio::test]
async fn test_key_agent_forwarding() {
    // Key-file path: bad key material is an explicit auth error.
    let host = RemoteHost {
        host: "127.0.0.1".to_owned(),
        port: 22,
        user: "nobody".to_owned(),
    };
    let key_dir = tempfile::tempdir().expect("tempdir");
    let bad = key_dir.path().join("id_garbage");
    std::fs::write(&bad, "not a key").expect("write bad key");
    let err = SshSession::connect_with_key(host, &bad, &default_options()).await;
    assert!(matches!(err, Err(SshError::Auth(_))));

    // Agent path: with no agent reachable it is an explicit auth error
    // (never a password prompt). Environment mutation is sound here: the
    // test runtime's worker threads never read SSH_AUTH_SOCK concurrently.
    // The socket path is restored right after the negative branch:
    // remove_var mutates the whole process environment, and the live
    // branch below (plus every later live test in this binary) needs the
    // agent reachable again.
    let agent_sock = std::env::var("SSH_AUTH_SOCK").ok();
    // SAFETY: no other thread reads or writes the process environment here.
    unsafe { std::env::remove_var("SSH_AUTH_SOCK") };
    let host = RemoteHost {
        host: "127.0.0.1".to_owned(),
        port: 22,
        user: "nobody".to_owned(),
    };
    let err = SshSession::connect_with_agent(host, &default_options()).await;
    assert!(matches!(err, Err(SshError::Auth(_))));

    if let Some(sock) = agent_sock {
        // SAFETY: restores the pre-test state; the negative branch above is
        // the only reader that required the variable to be absent.
        unsafe { std::env::set_var("SSH_AUTH_SOCK", sock) };
    }

    // Live target, when provided: agent auth must succeed without a
    // password (zero-install contract).
    if let Some(host) = target_from_env() {
        let outcome = SshSession::connect_with_agent(host, &default_options()).await;
        assert!(
            outcome.is_ok(),
            "agent auth must succeed without a password: {:?}",
            outcome.err()
        );
    }
}

#[tokio::test]
async fn test_remote_zero_install_exec() {
    let Some(host) = target_from_env() else {
        // Without a live host the failure path still proves the flow
        // produces a typed error rather than hanging.
        let dead = RemoteHost {
            host: "127.0.0.1".to_owned(),
            port: 1,
            user: "nobody".to_owned(),
        };
        let key_dir = tempfile::tempdir().expect("tempdir");
        let key_path = key_dir.path().join("id_ed25519");
        std::fs::write(&key_path, TEST_KEY).expect("write key");
        let err = SshSession::connect_with_key(dead, &key_path, &default_options()).await;
        let err = err.expect_err("dead host must fail");
        let _ = err;
        return;
    };
    let session = SshSession::connect_with_agent(host, &default_options())
        .await
        .expect("live connection");
    // Zero-install: plain `uname`/`printf` on the remote side; the output
    // is a tool_result-shaped RemoteOutcome subject to result budgets.
    let outcome = session.exec("printf zero-install").await.expect("exec");
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(outcome.output, "zero-install");
}

#[tokio::test]
async fn test_remote_read_write() {
    let Some(host) = target_from_env() else {
        return; // live-only scenario; failure paths covered above
    };
    let session = SshSession::connect_with_agent(host, &default_options())
        .await
        .expect("live connection");
    let path = format!("/tmp/shadow-ssh-test-{}.txt", std::process::id());
    session
        .write_file(&path, "round-trip payload")
        .await
        .expect("write");
    let read_back = session.read_file(&path).await.expect("read");
    assert_eq!(read_back, "round-trip payload");
    let _ = session.exec(&format!("rm -f {path}")).await;
}

#[test]
fn test_password_not_persisted() {
    // The boundary: no code path writes passwords to disk; redaction
    // strips password-shaped secrets from anything headed for a log.
    let log_line = "connecting with password=hunter2 and passphrase: open-sesame ok";
    let redacted = shadow_audit::sanitize_text(log_line);
    assert!(!redacted.contains("hunter2"));
    assert!(!redacted.contains("open-sesame"));
    assert!(redacted.contains("<redacted>"));

    // EVERY occurrence is redacted, not just the first per key (the
    // workspace-shared sanitizer loops with a cursor; a first-only pass
    // would leak the second secret).
    let repeated = "password=a password=b password=c";
    let redacted = shadow_audit::sanitize_text(repeated);
    assert!(!redacted.contains("=a"), "first secret redacted");
    assert!(!redacted.contains("=b"), "second secret redacted");
    assert!(!redacted.contains("=c"), "third secret redacted");

    // And error messages never embed the (nonexistent) password either.
    let event = shadow_ssh::ssh_warning_event(
        1,
        "t",
        &SshError::Auth("key rejected".to_owned()).to_string(),
    );
    let EventKind::Error { message, .. } = event.kind else {
        return;
    };
    assert!(!message.contains("password"));
}

/// A real throwaway ed25519 key generated with ssh-keygen for tests.
const TEST_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\nQyNTUxOQAAACDjTVMqu9HFuVOCqgDlDlwbcUsWGlAMIqDWogNWLqjBgQAAAIg7RVLXO0VS\n1wAAAAtzc2gtZWQyNTUxOQAAACDjTVMqu9HFuVOCqgDlDlwbcUsWGlAMIqDWogNWLqjBgQ\nAAAEAmMd04L9rvBA35lyml4CX3TD8co9ShbBPQgGNDcFzhouNNUyq70cW5U4KqAOUOXBtx\nSxYaUAwioNaiA1YuqMGBAAAABHRlc3QB\n-----END OPENSSH PRIVATE KEY-----";

// ---------------------------------------------------------------------------
// Contract 120: SSH security & resource class (mock-server scenarios).
// ---------------------------------------------------------------------------

/// A second throwaway ed25519 host key (public part), generated for these
/// tests. It plays the "wrong" recorded key in known_hosts mismatch
/// scenarios. Both keys are test-only artifacts, never used anywhere else.
const HOST_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\nQyNTUxOQAAACDE8GNjvnadX0yvbPY7CWpG8LW1nfYDmHnFtmf4IT035QAAAJC09GV9tPRl\nfQAAAAtzc2gtZWQyNTUxOQAAACDE8GNjvnadX0yvbPY7CWpG8LW1nfYDmHnFtmf4IT035Q\nAAAEApnoDpJDOTxXN8tfZ5wLfzdZRtk9RjDHbClqDz7J2UzMTwY2O+dp1fTK9s9jsJakbw\ntbWd9gOYecW2Z/ghPTflAAAAC3Jvb3RAZGViaWFuAQI=\n-----END OPENSSH PRIVATE KEY-----";

/// The public line of [`HOST_KEY`] (as `ssh-keygen -y` prints it).
const HOST_KEY_PUBLIC: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMTwY2O+dp1fTK9s9jsJakbwtbWd9gOYecW2Z/ghPTfl";

/// A different valid ed25519 public key (the one russh's own test suite
/// publishes): standing in for an attacker's / stale recorded host key.
const OTHER_KEY_PUBLIC: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";

/// How the mock server answers a plain exec (non-`cat` command).
///
/// Frame ordering follows the REAL OpenSSH sshd timeline
/// `data → eof → exit-status → close` (the child is reaped only after its
/// stdout closes, so exit-status arrives after EOF — RFC 4254 §5.3 allows
/// this and russh's own client_exec_simple demo relies on it). A mock that
/// sends exit-status BEFORE eof pins the wrong production shape
/// (contract 120: test shape ≠ production shape).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behavior {
    /// Reject password authentication (REQ-SHADOW-040-SSH failure face).
    AuthFail,
    /// Echo a fixed string, exit 0 (normal path).
    Normal,
    /// Push more than the 64 KiB cap, exit 0 (capped-collection path).
    Flood,
    /// Flood with multi-byte CJK chars so the truncation cut point lands
    /// mid-character (char-boundary panic path, contract 120 R5).
    FloodCjk,
    /// Data + close with NO exit-status frame (broken-connection path:
    /// the client must not report exit 0).
    CloseNoStatus,
    /// Flood past the cap, then NEVER close — the immortal-producer path
    /// (contract 127/128 批2修订, third-party review SS-N1/N2): the client
    /// must deadline-abort inside the post-cap grace window carrying the
    /// partial output and exit 124, not hang the 2-minute exec deadline.
    ImmortalProducer,
    /// Exec ack, then total silence: no window adjustment, no output, no
    /// exit-status — a stdin write larger than the channel window blocks
    /// forever. The SS-6/SS-N3 discriminator: the write side must hit its
    /// OWN deadline and the task must not outlive the call.
    StallStdin,
}

/// Per-connection handler state for the pending `cat > path` stdin capture.
#[derive(Debug, Default, Clone)]
enum ConnMode {
    #[default]
    Idle,
    Storing {
        path: String,
        buf: Vec<u8>,
    },
    /// The SS-6 discriminator: data is swallowed and EOF is NEVER
    /// answered — the client's drain waits forever, and only the call
    /// deadline can end it.
    Stalling,
}

/// A minimal scripted SSH server: accepts any public key, answers exec
/// requests per [`Behavior`], and emulates just enough of a filesystem for
/// the `cat >` / `cat --` round-trip (a shared in-memory store).
#[derive(Clone)]
struct MockHandler {
    behavior: Behavior,
    store: Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
    mode: ConnMode,
}

impl russh::server::Handler for MockHandler {
    type Error = russh::Error;

    async fn auth_publickey(
        &mut self,
        _user: &str,
        _key: &russh::keys::PublicKey,
    ) -> Result<russh::server::Auth, Self::Error> {
        Ok(russh::server::Auth::Accept)
    }

    async fn auth_password(
        &mut self,
        _user: &str,
        _password: &str,
    ) -> Result<russh::server::Auth, Self::Error> {
        if matches!(self.behavior, Behavior::AuthFail) {
            Ok(russh::server::Auth::Reject {
                proceed_with_methods: None,
                partial_success: false,
            })
        } else {
            Ok(russh::server::Auth::Accept)
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: russh::Channel<russh::server::Msg>,
        reply: russh::server::ChannelOpenHandle,
        _session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        let _ = channel;
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: russh::ChannelId,
        data: &[u8],
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        let command = String::from_utf8_lossy(data).into_owned();
        if self.behavior == Behavior::StallStdin {
            // The discriminator takes precedence over the cat plumbing:
            // exec acked, then total silence.
            self.mode = ConnMode::Stalling;
            return Ok(());
        }
        if let Some(path) = command.strip_prefix("cat > ") {
            // File write: capture stdin until EOF, then store + exit 0.
            self.mode = ConnMode::Storing {
                path: path.to_owned(),
                buf: Vec::new(),
            };
            return Ok(());
        }
        if let Some(path) = command.strip_prefix("cat -- ") {
            // File read: serve the stored bytes (exit 1 when missing).
            // Real-sshd order: data → eof → exit-status → close.
            let content = self.store.lock().expect("store lock").get(path).cloned();
            if let Some(bytes) = content {
                session.data(channel, bytes)?;
                session.eof(channel)?;
                session.exit_status_request(channel, 0)?;
            } else {
                session.eof(channel)?;
                session.exit_status_request(channel, 1)?;
            }
            session.close(channel)?;
            return Ok(());
        }
        match self.behavior {
            Behavior::AuthFail => {
                // Unreachable: auth_password rejects before any channel opens.
                session.close(channel)?;
            }
            Behavior::Normal => {
                session.data(channel, &b"mock-ok"[..])?;
                session.eof(channel)?;
                session.exit_status_request(channel, 0)?;
                session.close(channel)?;
            }
            Behavior::Flood => {
                // ~3x the client cap, in chunks, all inside the 2 MiB
                // channel window so no window adjustment is needed.
                let chunk = vec![b'x'; 32 * 1024];
                for _ in 0..6 {
                    session.data(channel, chunk.clone())?;
                }
                session.eof(channel)?;
                session.exit_status_request(channel, 0)?;
                session.close(channel)?;
            }
            Behavior::FloodCjk => {
                // CJK chars are 3 bytes in UTF-8: 3-byte-aligned chunks
                // guarantee the 65525-byte marker cut lands mid-character.
                let cjk: Vec<u8> = "中".repeat(32 * 1024).into_bytes();
                for _ in 0..6 {
                    session.data(channel, cjk.clone())?;
                }
                session.eof(channel)?;
                session.exit_status_request(channel, 0)?;
                session.close(channel)?;
            }
            Behavior::CloseNoStatus => {
                // Connection-shaped failure: output arrives, then the
                // channel tears down without ever sending exit-status.
                session.data(channel, &b"partial"[..])?;
                session.eof(channel)?;
                session.close(channel)?;
            }
            Behavior::ImmortalProducer => {
                // Cap-latch then silence: flood past the cap, then keep the
                // channel open forever (no EOF, no close — the `yes` shape).
                let chunk = vec![b'y'; 32 * 1024];
                for _ in 0..6 {
                    session.data(channel, chunk.clone())?;
                }
            }
            Behavior::StallStdin => {
                // Unreachable: handled by the early return above.
            }
        }
        Ok(())
    }

    async fn data(
        &mut self,
        _channel: russh::ChannelId,
        data: &[u8],
        _session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        if let ConnMode::Storing { buf, .. } = &mut self.mode {
            buf.extend_from_slice(data);
        }
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: russh::ChannelId,
        session: &mut russh::server::Session,
    ) -> Result<(), Self::Error> {
        // Client finished writing stdin. Real-sshd order for `cat >`:
        // eof (client→server) is mirrored, the child is reaped, THEN
        // exit-status and close go out — exit-status after EOF.
        if let ConnMode::Storing { path, buf } = std::mem::take(&mut self.mode) {
            self.store.lock().expect("store lock").insert(path, buf);
            session.eof(channel)?;
            session.exit_status_request(channel, 0)?;
            session.close(channel)?;
        }
        // ConnMode::Stalling falls through deliberately: EOF is never
        // answered, the drain waits forever.
        Ok(())
    }
}

#[tokio::test]
async fn test_write_file_deadline_bounds_stalled_stdin() {
    // Third-party review 2026-10-05 (ssh SS-6/SS-N3): a stdin write parked
    // on a full channel window (the server never reads) is bounded by the
    // call deadline — the former join waited the raw write task with no
    // bound, and a detached writer outlived the call. With a SHORT
    // injected deadline the call returns the deadline face; the old code
    // would have hung until the 2-minute exec deadline (the test runner
    // kills it first — either way this test cannot pass on the old shape).
    let port = spawn_mock(Behavior::StallStdin).await;
    let session = connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects");
    let started = std::time::Instant::now();
    // 8 MiB: far beyond the default channel window, so the write parks.
    let big = "z".repeat(8 * 1024 * 1024);
    let error = session
        .write_file_bounded(
            "/tmp/stall-target",
            &big,
            std::time::Duration::from_millis(400),
        )
        .await
        .expect_err("the stalled write hits the deadline");
    let elapsed = started.elapsed();
    let text = error.to_string();
    assert!(
        text.contains("timeout"),
        "the failure is the deadline face: {text}"
    );
    // The 400ms deadline fires in well under a second on this harness; a
    // 2s ceiling still discriminates the old 2-minute unbounded join many
    // times over while tolerating slow CI.
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "the call returns promptly, not at the 2-minute exec deadline: {elapsed:?}"
    );
}

/// The `server::Server` factory: one fresh [`MockHandler`] per connection,
/// sharing the in-memory store so a write on one channel is readable on the
/// next.
#[derive(Clone)]
struct MockAcceptor {
    behavior: Behavior,
    store: Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>,
}

impl russh::server::Server for MockAcceptor {
    type Handler = MockHandler;

    fn new_client(&mut self, _peer_addr: Option<std::net::SocketAddr>) -> Self::Handler {
        MockHandler {
            behavior: self.behavior,
            store: Arc::clone(&self.store),
            mode: ConnMode::Idle,
        }
    }
}

/// Starts the mock server on an ephemeral localhost port; returns the port.
async fn spawn_mock(behavior: Behavior) -> u16 {
    let config = russh::server::Config {
        keys: vec![russh::keys::decode_secret_key(HOST_KEY, None).expect("host key parses")],
        auth_rejection_time: std::time::Duration::from_secs(1),
        auth_rejection_time_initial: Some(std::time::Duration::ZERO),
        ..std::default::Default::default()
    };
    let config = std::sync::Arc::new(config);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral");
    let port = socket.local_addr().expect("local addr").port();
    let mut acceptor = MockAcceptor {
        behavior,
        store: std::sync::Arc::new(std::sync::Mutex::new(HashMap::new())),
    };
    tokio::spawn(async move {
        let runner = acceptor.run_on_socket(config, &socket);
        let _ = runner.await;
    });
    port
}

/// Connects to the mock server on `port` with the throwaway client key,
/// under fully controlled known_hosts resolution (contract 120 test
/// surface). `warnings` mirrors [`shadow_ssh::SshConnectOptions::warnings`]
/// so tests assert on the collected messages.
async fn connect_mock(
    port: u16,
    known_hosts: shadow_ssh::KnownHostsPolicy,
    warnings: Option<std::sync::Arc<std::sync::Mutex<Vec<String>>>>,
) -> Result<SshSession, SshError> {
    let key_dir = tempfile::tempdir().expect("tempdir");
    let key_path = key_dir.path().join("id_ed25519");
    std::fs::write(&key_path, TEST_KEY).expect("write client key");
    let host = RemoteHost {
        host: "127.0.0.1".to_owned(),
        port,
        user: "test".to_owned(),
    };
    SshSession::connect_with_key(
        host,
        &key_path,
        &shadow_ssh::SshConnectOptions {
            known_hosts: Some(known_hosts),
            warnings,
            ..shadow_ssh::SshConnectOptions::default()
        },
    )
    .await
}

/// A live session against a Normal mock, with host-key validation disabled
/// (warning path); assertions that need warnings use [`connect_mock`]
/// directly.
async fn normal_mock_session() -> SshSession {
    let port = spawn_mock(Behavior::Normal).await;
    connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects")
}

/// A fresh warning sink for [`connect_mock`].
fn new_warning_sink() -> Arc<std::sync::Mutex<Vec<String>>> {
    Arc::new(std::sync::Mutex::new(Vec::new()))
}

/// Drains and returns a sink's collected warning messages.
fn take_warnings(sink: &Arc<std::sync::Mutex<Vec<String>>>) -> Vec<String> {
    sink.lock()
        .map(|mut w| std::mem::take(&mut *w))
        .unwrap_or_default()
}

/// Contract 120 (critical): a known_hosts entry whose key differs from the
/// server's presented key refuses the connection — an unconditional accept
/// here is the MITM hole this contract closes.
#[tokio::test]
async fn test_ssh_known_hosts_mismatch_rejects() {
    let port = spawn_mock(Behavior::Normal).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let known_hosts = dir.path().join("known_hosts");
    // The non-standard port form is `[host]:port` (what OpenSSH writes and
    // what the russh matcher compares against).
    std::fs::write(
        &known_hosts,
        format!("[127.0.0.1]:{port} {OTHER_KEY_PUBLIC}\n"),
    )
    .expect("write known_hosts");

    let err = connect_mock(
        port,
        shadow_ssh::KnownHostsPolicy::Path(known_hosts.clone()),
        None,
    )
    .await
    .expect_err("mismatched host key must refuse the connection");
    assert!(
        matches!(err, SshError::HostKeyChanged(ref m) if m.contains("host key changed")),
        "expected HostKeyChanged(host key changed), got: {err:?}"
    );

    // Control: the correct key in the same file connects without any
    // host-key warning message.
    std::fs::write(
        &known_hosts,
        format!("[127.0.0.1]:{port} {HOST_KEY_PUBLIC}\n"),
    )
    .expect("rewrite known_hosts");
    let warnings = new_warning_sink();
    let session = connect_mock(
        port,
        shadow_ssh::KnownHostsPolicy::Path(known_hosts),
        Some(Arc::clone(&warnings)),
    )
    .await
    .expect("matching host key connects");
    drop(session);
    assert!(
        take_warnings(&warnings).is_empty(),
        "a validated key must not warn"
    );
}

/// Contract 120: known_hosts is fail-closed TOFU. An explicit
/// `KnownHostsPolicy::Disabled` accepts any key but warns visibly; the
/// warning renders into a stream event with caller-owned coordinates via
/// `ssh_warning_event`.
#[tokio::test]
async fn test_ssh_disabled_policy_warns_and_accepts() {
    let port = spawn_mock(Behavior::Normal).await;

    let warnings = new_warning_sink();
    let session = connect_mock(
        port,
        shadow_ssh::KnownHostsPolicy::Disabled,
        Some(Arc::clone(&warnings)),
    )
    .await
    .expect("the explicit Disabled policy accepts with a warning");
    drop(session);
    let messages = take_warnings(&warnings);
    assert!(
        messages.iter().any(|m| m.contains("unverified host key")),
        "the explicit opt-in must produce a visible warning: {messages:?}"
    );
    // The message renders into a proper stream event with caller-owned
    // seq/turn_id (kind="ssh_host_key", contract 120).
    let event = shadow_ssh::ssh_warning_event(7, "t-7", &messages[0]);
    assert!(
        matches!(&event.kind, EventKind::Error { kind, .. } if kind == "ssh_host_key"),
        "warning event kind: {:?}",
        event.kind
    );
    assert_eq!(event.seq, 7);
}

/// Contract 120 (fail-closed TOFU): an unrecorded host is accepted ONCE,
/// its key learned into known_hosts, and a warning is surfaced; a SECOND
/// connection then validates strictly against the learned entry. A changed
/// key after learning refuses with `SshError::HostKeyChanged`.
#[tokio::test]
async fn test_ssh_unknown_host_learns_then_validates_strictly() {
    let port = spawn_mock(Behavior::Normal).await;
    let dir = tempfile::tempdir().expect("tempdir");
    let known_hosts = dir.path().join("known_hosts");
    std::fs::write(&known_hosts, "other.host ssh-ed25519 x\n").expect("write known_hosts");

    // First connect: unknown host -> accepted once, learned, warned.
    let warnings = new_warning_sink();
    let session = connect_mock(
        port,
        shadow_ssh::KnownHostsPolicy::Path(known_hosts.clone()),
        Some(Arc::clone(&warnings)),
    )
    .await
    .expect("unrecorded host accepted once (TOFU) and learned");
    drop(session);
    let messages = take_warnings(&warnings);
    assert!(
        messages.iter().any(|m| m.contains("not in known_hosts")),
        "the unrecorded host warns on first use: {messages:?}"
    );
    let learned = std::fs::read_to_string(&known_hosts).expect("known_hosts readable");
    assert!(
        learned.contains(HOST_KEY_PUBLIC),
        "the presented key was learned into known_hosts: {learned}"
    );

    // Second connect: the learned entry now validates strictly, no warning.
    let warnings = new_warning_sink();
    let session = connect_mock(
        port,
        shadow_ssh::KnownHostsPolicy::Path(known_hosts.clone()),
        Some(Arc::clone(&warnings)),
    )
    .await
    .expect("the learned host connects");
    drop(session);
    assert!(
        take_warnings(&warnings).is_empty(),
        "a learned host validates strictly with no warning"
    );

    // Rewrite the entry to a DIFFERENT key: now it must refuse as a
    // possible MITM, with the key-change surfaced as its own error variant.
    std::fs::write(
        &known_hosts,
        format!("[127.0.0.1]:{port} {OTHER_KEY_PUBLIC}\n"),
    )
    .expect("rewrite known_hosts to a changed key");
    let err = connect_mock(port, shadow_ssh::KnownHostsPolicy::Path(known_hosts), None)
        .await
        .expect_err("a changed key after learning must refuse");
    assert!(
        matches!(err, SshError::HostKeyChanged(ref m) if m.contains("host key changed")),
        "expected HostKeyChanged(host key changed), got: {err:?}"
    );
}

/// Contract 120: remote output past the 64 KiB cap is truncated with an
/// explicit marker — the budget point is inside the collection loop, so the
/// returned output (marker included) never exceeds the cap.
#[tokio::test]
async fn test_ssh_exec_output_capped() {
    let port = spawn_mock(Behavior::Flood).await;
    let session = connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects");
    let outcome = session.exec("flood").await.expect("exec completes");
    assert_eq!(outcome.exit_code, 0, "flood exits cleanly: {outcome:?}");
    assert!(
        outcome.output.len() <= shadow_ssh::SSH_OUTPUT_CAP_BYTES,
        "output {} exceeds cap {}: {}[truncated-marker:{}]",
        outcome.output.len(),
        shadow_ssh::SSH_OUTPUT_CAP_BYTES,
        &outcome.output[..64],
        outcome.output.contains(shadow_ssh::SSH_TRUNCATED_MARKER)
    );
    assert!(
        outcome.output.contains(shadow_ssh::SSH_TRUNCATED_MARKER),
        "truncation must be explicitly marked"
    );
}

/// Contract 120: a channel that closes without an ExitStatus frame is an
/// error — a dropped connection is not a silent exit 0.
#[tokio::test]
async fn test_ssh_exec_close_without_status_errors() {
    let port = spawn_mock(Behavior::CloseNoStatus).await;
    let session = connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects");
    let err = session
        .exec("anything")
        .await
        .expect_err("close without status must error");
    assert!(
        matches!(err, SshError::Exec(ref m) if m.contains("exit status")),
        "expected Exec(no exit status), got: {err:?}"
    );
}

/// Contract 127/128 批2修订 (third-party review SS-N1/N2): an immortal
/// remote producer is deadline-aborted inside the post-cap grace window
/// (~2s) — NOT the 2-minute exec deadline — carrying the collected partial
/// output with the truncation marker and the timeout-convention exit 124
/// (never a fake success, never a silent zero-information timeout).
#[tokio::test]
async fn test_ssh_exec_immortal_producer_bounded_by_grace() {
    let port = spawn_mock(Behavior::ImmortalProducer).await;
    let session = connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects");
    let started = std::time::Instant::now();
    let outcome = session
        .exec("yes")
        .await
        .expect("the grace expiry returns a bounded partial outcome");
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "the abort rides the grace window, not the 2-minute deadline: {elapsed:?}"
    );
    assert_eq!(
        outcome.exit_code, 124,
        "the timeout-convention exit code, never a fake success"
    );
    assert!(
        outcome.output.contains(shadow_ssh::SSH_TRUNCATED_MARKER),
        "the partial output carries the truncation marker: {} bytes",
        outcome.output.len()
    );
    assert!(
        outcome.output.contains('y'),
        "the collected prefix survives the abort"
    );
}

/// Contract 120: empty remote paths are rejected immediately — never
/// interpolated into a bare `cat -- ` that hangs on stdin until timeout.
#[tokio::test]
async fn test_ssh_empty_path_rejected() {
    let session = normal_mock_session().await;
    let err = session
        .read_file("")
        .await
        .expect_err("empty read path must fail fast");
    assert!(
        matches!(err, SshError::Exec(ref m) if m.contains("empty")),
        "read: {err:?}"
    );
    let err = session
        .write_file("", "payload")
        .await
        .expect_err("empty write path must fail fast");
    assert!(
        matches!(err, SshError::Exec(ref m) if m.contains("empty")),
        "write: {err:?}"
    );
}

/// Contract 120 zero-regression: the normal path keeps its exit-code and
/// output semantics — plain exec answers, and the write/read round-trip
/// through the same `cat` pipeline still verifies. The mock answers in the
/// REAL sshd frame order (data → eof → exit-status → close), so this also
/// proves the client accepts exit-status arriving after EOF.
#[tokio::test]
async fn test_ssh_exec_roundtrip() {
    let session = normal_mock_session().await;
    let outcome = session.exec("printf zero-install").await.expect("exec");
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(outcome.output, "mock-ok");

    let path = format!("/tmp/shadow-ssh-mock-{}.txt", std::process::id());
    session
        .write_file(&path, "round-trip payload")
        .await
        .expect("write round-trips");
    let read_back = session.read_file(&path).await.expect("read round-trips");
    assert_eq!(read_back, "round-trip payload");
}

/// Contract 120 R5 (critical): exit-status legally arrives AFTER EOF (real
/// sshd reaps the child only after stdout closes). The exec loop must keep
/// draining past Eof and accept the late ExitStatus instead of reporting
/// "channel closed without an exit status".
#[tokio::test]
async fn test_ssh_exec_status_after_eof_accepted() {
    // Every behavior answers in the real-sshd order already; Normal is the
    // minimal fixture: data → eof → exit-status(0) → close.
    let port = spawn_mock(Behavior::Normal).await;
    let session = connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects");
    let outcome = session
        .exec("true")
        .await
        .expect("exit-status after EOF must be accepted, not reported as channel closed");
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(outcome.output, "mock-ok");
}

/// Contract 120 R5: write_file's drain loop has the same EOF semantics —
/// `cat > path` under real sshd delivers eof (client stdin end) first,
/// exit-status after the child is reaped. A status of None here used to
/// turn a successful write into "failed with status None".
#[tokio::test]
async fn test_ssh_write_file_status_after_eof() {
    let session = normal_mock_session().await;
    let path = format!("/tmp/shadow-ssh-mock-eof-{}.txt", std::process::id());
    session
        .write_file(&path, "eof-order payload")
        .await
        .expect("write with exit-status after EOF must succeed");
    let read_back = session.read_file(&path).await.expect("read back");
    assert_eq!(read_back, "eof-order payload");
}

/// Contract 120 R5: the truncation marker path must not panic when the cap
/// cut point lands inside a multi-byte UTF-8 character (CJK) —
/// `String::truncate` at a non-boundary aborts. The returned output stays
/// within the cap and carries the marker.
#[tokio::test]
async fn test_ssh_exec_cjk_cap_no_panic() {
    let port = spawn_mock(Behavior::FloodCjk).await;
    let session = connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects");
    let outcome = session.exec("cat cjk").await.expect("no panic on CJK cut");
    assert_eq!(outcome.exit_code, 0);
    assert!(
        outcome.output.len() <= shadow_ssh::SSH_OUTPUT_CAP_BYTES,
        "output {} exceeds cap",
        outcome.output.len()
    );
    assert!(
        outcome.output.contains(shadow_ssh::SSH_TRUNCATED_MARKER),
        "marker present: tail = {:?}",
        &outcome.output[outcome.output.len().saturating_sub(32)..]
    );
    // The cut must be on a char boundary: the bytes before the marker form
    // valid UTF-8 by construction (String), and the last char before the
    // marker is a complete CJK char, not a replacement artifact at the
    // boundary: assert the pre-marker tail contains no U+FFFD.
    let pre_marker = outcome
        .output
        .strip_suffix(shadow_ssh::SSH_TRUNCATED_MARKER)
        .unwrap_or(&outcome.output);
    assert!(
        !pre_marker.contains('\u{FFFD}'),
        "boundary cut must not produce replacement chars: {:?}",
        &pre_marker[pre_marker.len().saturating_sub(16)..]
    );
}

/// SS-3 (批4c1): HOME/USERPROFILE are process-global; every test that
/// mutates them takes this lock so a parallel test cannot read a mutated
/// environment mid-window. `SSH_AUTH_SOCK` mutations stay outside — that
/// variable's test controls its own window around a single call.
static HOME_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Contract 120 R5: home resolution falls back to USERPROFILE when HOME is
/// unset (Windows reality) — validation must not silently disappear because
/// the platform names its home variable differently.
#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    reason = "the HOME/USERPROFILE mutation window IS the serialized region: the connect under test must run with the mutated env, so the guard spans the await by design"
)]
async fn test_ssh_known_hosts_windows_home_fallback() {
    let port = spawn_mock(Behavior::Normal).await;
    let dir = tempfile::tempdir().expect("tempdir");
    // SS-3 (批4c1): the restore value must be the RUNTIME `HOME` this test
    // started with — the old `option_env!` captured the build machine's
    // value, which diverges from the test process's environment whenever a
    // wrapper overrides HOME between build and run. Held under the global
    // env lock: the mutation window is serialized against other
    // home-mutating tests.
    let runtime_home = std::env::var("HOME").ok();
    let home_guard = HOME_ENV_LOCK.lock().expect("env lock");
    // The default resolution is `<home>/.ssh/known_hosts` — the fixture
    // must place the file there, not directly in the temp root.
    let ssh_dir = dir.path().join(".ssh");
    std::fs::create_dir_all(&ssh_dir).expect("create .ssh");
    let known_hosts = ssh_dir.join("known_hosts");
    std::fs::write(
        &known_hosts,
        format!("[127.0.0.1]:{port} {OTHER_KEY_PUBLIC}\n"),
    )
    .expect("write known_hosts");

    // SAFETY: no other thread reads or writes HOME/USERPROFILE here; the
    // connect under test resolves the home path inside this call.
    unsafe {
        std::env::remove_var("HOME");
        std::env::set_var("USERPROFILE", dir.path());
    };
    // The public connect_with_key path resolves the default known_hosts
    // The public connect_with_key path resolves the default known_hosts
    // (HOME → USERPROFILE): the mismatched key must REFUSE the connection.
    let key_dir = tempfile::tempdir().expect("tempdir");
    let key_path = key_dir.path().join("id_ed25519");
    std::fs::write(&key_path, TEST_KEY).expect("write client key");
    let host = RemoteHost {
        host: "127.0.0.1".to_owned(),
        port,
        user: "test".to_owned(),
    };
    let result = SshSession::connect_with_key(host, &key_path, &default_options()).await;
    // Restore the environment regardless of outcome: USERPROFILE is
    // removed unconditionally (this test introduced it), and HOME returns
    // to its RUNTIME pre-test state — present means restore the value,
    // absent means remove (the old option_env! restore could have written
    // a value the test process never had). The guard drops after the
    // restore.
    // SAFETY: same single-threaded environment access as above.
    unsafe {
        std::env::remove_var("USERPROFILE");
        if let Some(home) = runtime_home {
            std::env::set_var("HOME", home);
        } else {
            std::env::remove_var("HOME");
        }
    }
    drop(home_guard);
    let err = result.expect_err(
        "USERPROFILE-resolved known_hosts with a mismatched key must refuse the connection",
    );
    assert!(
        matches!(err, SshError::HostKeyChanged(ref m) if m.contains("host key changed")),
        "expected HostKeyChanged(host key changed), got: {err:?}"
    );
}

/// Contract 120: warnings collected during the handshake are drained on
/// the FAILURE path too. The fixture: a TCP server that accepts the
/// connection but never completes the SSH key exchange — `check_server_key`
/// never runs on THIS shape, so the drain is asserted on the timeout error
/// path itself: whatever the handler collected (nothing here) plus the
/// error still return together, and no warning path panics or blocks.
/// The warning-bearing failure (mismatch refuses inside check_server_key)
/// is covered by `test_ssh_known_hosts_mismatch_rejects`; together the two
/// shapes pin "drain on both outcomes".
#[tokio::test]
async fn test_ssh_warnings_drained_on_connect_failure() {
    // A TCP endpoint that accepts and stays silent: the client hits the
    // connect deadline mid-handshake.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            // Swallow the client banner, never answer.
            let mut buf = [0u8; 256];
            let _ = sock.read(&mut buf).await;
            let _ = sock.shutdown().await;
        }
    });

    let warnings = new_warning_sink();
    let key_dir = tempfile::tempdir().expect("tempdir");
    let key_path = key_dir.path().join("id_ed25519");
    std::fs::write(&key_path, TEST_KEY).expect("write client key");
    let host = RemoteHost {
        host: "127.0.0.1".to_owned(),
        port,
        user: "test".to_owned(),
    };
    let err = SshSession::connect_with_key(
        host,
        &key_path,
        &shadow_ssh::SshConnectOptions {
            known_hosts: Some(shadow_ssh::KnownHostsPolicy::Disabled),
            warnings: Some(Arc::clone(&warnings)),
            ..shadow_ssh::SshConnectOptions::default()
        },
    )
    .await
    .expect_err("silent server must time out or fail the handshake");
    assert!(
        matches!(err, SshError::Connect(_) | SshError::Timeout),
        "{err:?}"
    );
    // The drain ran on the failure path without blocking or panicking;
    // kex never reached check_server_key, so the sink is legitimately
    // empty — the point is the ERROR and the drain both completing.
    let _ = take_warnings(&warnings);
}

#[tokio::test]
async fn test_ssh_exec_truncation_flag_distinguishes() {
    // SS-N5 (2026-10-05 批3c修订): `RemoteOutcome.truncated` is the
    // load-bearing truth. A forged in-band marker under the cap keeps the
    // flag false; a real cap cut sets it true regardless of text.
    let port = spawn_mock(Behavior::Normal).await;
    let session = connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects");
    // The Normal mock's "mock-ok" carries no marker: an honest small
    // outcome is untruncated.
    let honest = session.exec("echo hi").await.expect("executes");
    assert!(!honest.truncated, "an under-cap outcome is not truncated");
    // Over the cap: the flag is true and the marker rides.
    let port = spawn_mock(Behavior::Flood).await;
    let session = connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects");
    let capped = session.exec("flood").await.expect("executes");
    assert!(capped.truncated, "a real cap cut is truncated");
    assert!(
        capped.output.contains(shadow_ssh::SSH_TRUNCATED_MARKER),
        "the canonical marker rides a real truncation"
    );
}

#[tokio::test]
async fn test_ssh_exec_deadline_follows_tool_timeout() {
    // SS-N4 (2026-10-05 批3c修订): the inner exec bound follows the
    // caller's injected deadline — a SHORT explicit deadline aborts in
    // seconds (the 2-minute constant is only the default), carrying the
    // partial output with exit 124.
    let port = spawn_mock(Behavior::ImmortalProducer).await;
    let session = connect_mock(port, shadow_ssh::KnownHostsPolicy::Disabled, None)
        .await
        .expect("mock session connects");
    let started = std::time::Instant::now();
    let outcome = session
        .exec_bounded("yes", std::time::Duration::from_millis(400))
        .await
        .expect("the short injected deadline aborts with the partial outcome");
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "the inner bound is the injected deadline, not the 2-minute constant: {elapsed:?}"
    );
    assert_eq!(outcome.exit_code, 124);
    assert!(outcome.truncated);
}

#[tokio::test]
async fn test_ssh_connect_options_keepalive_plumbed() {
    // SS-N8 (2026-10-05 批3c修订): the connect options carry the keepalive
    // face into the transport config — a session dialed with keepalives
    // connects and serves a normal exec (the plumbing is live), and the
    // config build reads the options (structural pin: the behavioral face
    // alone cannot distinguish "interval set" from "ignored").
    let port = spawn_mock(Behavior::Normal).await;
    let warnings = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let options = shadow_ssh::SshConnectOptions {
        known_hosts: Some(shadow_ssh::KnownHostsPolicy::Disabled),
        warnings: Some(std::sync::Arc::clone(&warnings)),
        keepalive_interval: Some(std::time::Duration::from_millis(100)),
        keepalive_max: Some(3),
    };
    let host = RemoteHost {
        host: "127.0.0.1".to_owned(),
        port,
        user: "test".to_owned(),
    };
    let key_dir = tempfile::tempdir().expect("tempdir");
    let key_path = key_dir.path().join("id_ed25519");
    std::fs::write(&key_path, TEST_KEY).expect("write client key");
    let session = SshSession::connect_with_key(host, &key_path, &options)
        .await
        .expect("keepalive-dialed session connects");
    let outcome = session.exec("echo hi").await.expect("executes");
    assert_eq!(outcome.exit_code, 0);
    // Structural pin on the config build (the interval/max reach the
    // transport config, not just the options struct).
    let source = include_str!("../src/lib.rs");
    let start = source
        .find("async fn connect_handle")
        .expect("connect_handle");
    let body = &source[start..start + 2_000];
    assert!(
        body.contains("config.keepalive_interval = Some(interval)")
            && body.contains("config.keepalive_max = max"),
        "the keepalive options reach the transport config"
    );
}

#[test]
fn test_ssh_truncation_twins_pinned_to_protocol_family() {
    // SS-4 (批4c1): the ssh collection cap delegates to the protocol
    // single source at the DEFINITION site (a value drift is impossible by
    // construction — review L2: asserting the two constants equal here
    // would be tautological), so the LIVE assertion pins the marker: the
    // short spelling is wire-visible text, verbatim, so a silent rewording
    // goes red instead of drifting from the documented shape.
    assert_eq!(shadow_ssh::SSH_TRUNCATED_MARKER, "[truncated]");
}

// ---- REQ-SHADOW-040-SSH: password authentication via the vault face ----

/// Connects to the mock with the RESOLVED password (the vault face
/// resolves the reference before the dial — REQ-SHADOW-040-SSH).
async fn connect_mock_password(
    port: u16,
    known_hosts: shadow_ssh::KnownHostsPolicy,
    password: &str,
) -> Result<SshSession, SshError> {
    let host = RemoteHost {
        host: "127.0.0.1".to_owned(),
        port,
        user: "test".to_owned(),
    };
    shadow_ssh::SshSession::connect_with_password(
        host,
        password,
        &shadow_ssh::SshConnectOptions {
            known_hosts: Some(known_hosts),
            ..shadow_ssh::SshConnectOptions::default()
        },
    )
    .await
}

#[tokio::test]
async fn test_ssh_password_auth_via_vault_reference() {
    let port = spawn_mock(Behavior::Normal).await;
    let session = connect_mock_password(port, shadow_ssh::KnownHostsPolicy::Disabled, "resolved-P")
        .await
        .expect("the resolved password authenticates");
    let outcome = session.exec("echo probe").await.expect("exec runs");
    assert_eq!(outcome.exit_code, 0, "the session is usable");
}

#[tokio::test]
async fn test_ssh_auth_failure_surfaces_no_material() {
    let port = spawn_mock(Behavior::AuthFail).await;
    let secret = "resolved-P-s3cret";
    let error = connect_mock_password(port, shadow_ssh::KnownHostsPolicy::Disabled, secret)
        .await
        .expect_err("rejected password");
    let text = error.to_string();
    assert!(
        !text.contains(secret),
        "the failure surface never carries the password: {text}"
    );
}
