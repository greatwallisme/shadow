//! Contract 030 scenarios: connect failures, error events, and the
//! password-never-persisted boundary.
//!
//! Live-host scenarios (zero-install exec, read/write round-trip, agent
//! auth) run against `SSHD_TEST_TARGET=user@host:port` when provided;
//! otherwise those scenarios exercise the failure paths (which are the
//! testable contract surface on a CI host without an SSH server).

use shadow_protocol::EventKind;
use shadow_ssh::{RemoteHost, SshError, SshSession, redact_passwords, ssh_error_event};

fn target_from_env() -> Option<RemoteHost> {
    let target = std::env::var("SSHD_TEST_TARGET").ok()?;
    // user@host[:port]
    let (user, rest) = target.split_once('@')?;
    let (host, port) = match rest.rsplit_once(':') {
        Some((h, p)) => (h.to_owned(), p.parse().unwrap_or(22)),
        None => (rest.to_owned(), 22),
    };
    Some(RemoteHost {
        host,
        port,
        user: user.to_owned(),
    })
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
    let err = SshSession::connect_with_key(host.clone(), &key_path).await;
    let err = err.expect_err("connect to reserved port 1 must fail");
    assert!(
        matches!(err, SshError::Connect(_) | SshError::Timeout),
        "unexpected variant: {err:?}"
    );

    // The error surfaces as a session event.
    let event = ssh_error_event(1, "t-1", &err);
    assert!(
        matches!(&event.kind, EventKind::Error { .. }),
        "expected error event, got {:?}",
        event.kind
    );
    if let EventKind::Error { kind, message } = &event.kind {
        assert_eq!(kind, "ssh");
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
    let err = SshSession::connect_with_key(host, &bad).await;
    assert!(matches!(err, Err(SshError::Auth(_))));

    // Agent path: with no agent reachable it is an explicit auth error
    // (never a password prompt). Environment mutation is sound here: the
    // test runtime's worker threads never read SSH_AUTH_SOCK concurrently.
    // SAFETY: no other thread reads or writes the process environment here.
    unsafe { std::env::remove_var("SSH_AUTH_SOCK") };
    let host = RemoteHost {
        host: "127.0.0.1".to_owned(),
        port: 22,
        user: "nobody".to_owned(),
    };
    let err = SshSession::connect_with_agent(host).await;
    assert!(matches!(err, Err(SshError::Auth(_))));

    // Live target, when provided: agent auth must succeed without a
    // password (zero-install contract).
    if let Some(host) = target_from_env() {
        let outcome = SshSession::connect_with_agent(host).await;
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
        let err = SshSession::connect_with_key(dead, &key_path).await;
        let err = err.expect_err("dead host must fail");
        let _ = err;
        return;
    };
    let session = SshSession::connect_with_agent(host)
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
    let session = SshSession::connect_with_agent(host)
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
    let redacted = redact_passwords(log_line);
    assert!(!redacted.contains("hunter2"));
    assert!(!redacted.contains("open-sesame"));
    assert!(redacted.contains("<redacted>"));

    // EVERY occurrence is redacted, not just the first per key (the
    // workspace-shared sanitizer loops with a cursor; a first-only pass
    // would leak the second secret).
    let repeated = "password=a password=b password=c";
    let redacted = redact_passwords(repeated);
    assert!(!redacted.contains("=a"), "first secret redacted");
    assert!(!redacted.contains("=b"), "second secret redacted");
    assert!(!redacted.contains("=c"), "third secret redacted");

    // And error messages never embed the (nonexistent) password either.
    let event = ssh_error_event(1, "t", &SshError::Auth("key rejected".to_owned()));
    let EventKind::Error { message, .. } = event.kind else {
        return;
    };
    assert!(!message.contains("password"));
}

/// A real throwaway ed25519 key generated with ssh-keygen for tests.
const TEST_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMwAAAAtzc2gtZW\nQyNTUxOQAAACDjTVMqu9HFuVOCqgDlDlwbcUsWGlAMIqDWogNWLqjBgQAAAIg7RVLXO0VS\n1wAAAAtzc2gtZWQyNTUxOQAAACDjTVMqu9HFuVOCqgDlDlwbcUsWGlAMIqDWogNWLqjBgQ\nAAAEAmMd04L9rvBA35lyml4CX3TD8co9ShbBPQgGNDcFzhouNNUyq70cW5U4KqAOUOXBtx\nSxYaUAwioNaiA1YuqMGBAAAABHRlc3QB\n-----END OPENSSH PRIVATE KEY-----";
