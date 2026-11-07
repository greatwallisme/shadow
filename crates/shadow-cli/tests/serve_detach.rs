//! REQ-SHADOW-051: `shadow serve --detach` survives the parent shell and
//! still hands back a copy-pasteable URL.
//!
//! The assertions are deliberately process-level: `setsid` / detached process
//! groups are not observable in-process, and the whole point is that the
//! server outlives the command that started it.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows_sys::Win32::Foundation::CloseHandle;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

/// Kills a detached pid on drop, so a failed assertion leaks no server.
struct DetachedGuard(Option<u32>);

impl Drop for DetachedGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            terminate(pid);
        }
    }
}

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A successful HTTP GET of the page (status line only; no browser needed).
fn page_answers(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let Some((authority, path)) = rest.split_once('/') else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect(authority) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let request = format!("GET /{path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 32];
    let Ok(read) = stream.read(&mut head) else {
        return false;
    };
    head[..read].starts_with(b"HTTP/1.1 200")
}

#[cfg(unix)]
fn terminate(pid: u32) {
    // SAFETY: sending SIGTERM to a pid this test started; no memory is
    // touched and a vanished process is an expected race.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
}

#[cfg(windows)]
fn terminate(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .status();
}

#[cfg(not(any(unix, windows)))]
fn terminate(_pid: u32) {}

fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: signal 0 performs no action; it only probes existence.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(windows)]
    {
        // SAFETY: a process-access query; the handle is closed below.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return false;
        }
        // SAFETY: the handle was just opened and is non-null.
        let waited = unsafe { WaitForSingleObject(handle, 0) };
        // SAFETY: the handle is owned by this call and closed exactly once.
        unsafe { CloseHandle(handle) };
        // WAIT_TIMEOUT means it is still running; any other answer is "gone".
        waited != 0
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// The operator's actual hazard is the SSH close, which makes the kernel
/// deliver SIGHUP to the session's terminal group. `setsid` takes the child
/// out of that group, and the child also ignores the signal explicitly — an
/// explicit SIGHUP is the deterministic stand-in for "the shell went away".
#[cfg(unix)]
fn assert_survives_hangup(pid: u32, url: &str) {
    // SAFETY: SIGHUP to a pid this test started; the child is expected to
    // survive, and a vanished process is an expected race.
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGHUP);
    };
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        alive(pid),
        "a detached serve survives SIGHUP (the SSH-disconnect shape)"
    );
    assert!(
        page_answers(url),
        "and it still answers after the hangup: {url}"
    );
}

#[cfg(not(unix))]
fn assert_survives_hangup(_pid: u32, _url: &str) {}

/// The log carries the startup URL, so it inherits the credential handling:
/// owner-only on Unix.
#[cfg(unix)]
fn assert_log_owner_only(log: &std::path::Path) {
    let permissions = std::fs::metadata(log).expect("log metadata").permissions();
    let mode = std::os::unix::fs::PermissionsExt::mode(&permissions) & 0o777;
    assert_eq!(mode, 0o600, "the detached log is owner-only: {mode:o}");
}

#[cfg(not(unix))]
fn assert_log_owner_only(_log: &std::path::Path) {}

#[test]
fn test_detached_serve_survives_parent_exit() {
    let root = std::env::temp_dir().join(format!("shadow-serve-detach-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("temp root");
    let _root_guard = TempGuard(root.clone());

    let mut parent = Command::new(env!("CARGO_BIN_EXE_shadow"))
        .args(["serve", "--detach", "--addr", "127.0.0.1:0"])
        .current_dir(&root)
        .env("SHADOW_SERVE_TOKEN", "detach-token")
        .env_remove("SHADOW_SERVE_DETACHED")
        .env_remove("SHADOW_VAULT_PASSPHRASE")
        // A serve inside the test must not inherit a project layer (or the
        // trust override from the developer's shell).
        .env_remove("SHADOW_TRUST_PROJECT")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("shadow serve --detach spawns");

    let stdout = parent.stdout.take().expect("stdout");
    let mut lines = BufReader::new(stdout).lines();
    let deadline = Instant::now() + Duration::from_mins(1);
    let mut url: Option<String> = None;
    let mut pid: Option<u32> = None;
    while Instant::now() < deadline {
        let Some(Ok(line)) = lines.next() else { break };
        if let Some(rest) = line.strip_prefix("shadow: serving on ") {
            url = Some(rest.to_owned());
            continue;
        }
        if let Some(rest) = line.strip_prefix("shadow: detached pid ") {
            pid = rest
                .split(';')
                .next()
                .and_then(|value| value.trim().parse::<u32>().ok());
        }
    }
    let status = parent.wait().expect("parent exits");
    drop(lines);
    let url = url.expect("the parent prints the copy-pasteable URL");
    assert!(
        status.success(),
        "the parent exits 0 after a real listen, got {status}"
    );
    assert!(
        url.starts_with("http://127.0.0.1:") && url.ends_with("/?token=detach-token"),
        "one-line URL carries the real port and the configured token: {url}"
    );
    let pid = pid.expect("the parent prints the detached pid");
    let mut guard = DetachedGuard(Some(pid));

    // The parent is gone; the server still answers.
    let answer_deadline = Instant::now() + Duration::from_secs(20);
    let mut answered = false;
    while Instant::now() < answer_deadline {
        if page_answers(&url) {
            answered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        answered,
        "the detached server serves {url} after the parent exited"
    );

    let log = root.join(".shadow").join("serve.log");
    let log_text = std::fs::read_to_string(&log).expect("the detached log exists");
    // The log holds the startup URL: owner-only is the readable boundary, not
    // the project directory's umask.
    assert_log_owner_only(&log);
    assert!(
        log_text.contains("shadow: serving on "),
        "the child's startup line lands in {}",
        log.display()
    );
    // But the DURABLE copy is redacted: nothing truncates or rotates this
    // file, so a configured (long-lived, shared) token written here would live
    // in the project directory forever. The operator gets the real URL from
    // the parent's terminal line instead.
    assert!(
        !log_text.contains("detach-token"),
        "the configured token never lands in the durable log: {log_text}"
    );
    assert!(
        log_text.contains("token=%3Credacted%3E") || log_text.contains("token=<redacted>"),
        "the durable line carries a placeholder: {log_text}"
    );
    // The URL the parent printed came from THIS child's sidecar, not from the
    // shared log — and the sidecar (which carries the token) does not outlive
    // the hand-off.
    let sidecars: Vec<_> = std::fs::read_dir(root.join(".shadow"))
        .expect("shadow dir reads")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("serve.ready."))
        .collect();
    assert!(
        sidecars.is_empty(),
        "the readiness sidecar is removed once the parent has the URL: {sidecars:?}"
    );
    assert!(
        alive(pid),
        "the detached process is still alive after the parent returned"
    );

    assert_survives_hangup(pid, &url);

    terminate(pid);
    let stop_deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < stop_deadline && (alive(pid) || page_answers(&url)) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!alive(pid), "SIGTERM stops the detached server");
    assert!(
        !page_answers(&url),
        "the listener is released after the detached server stops"
    );
    guard.0 = None;
}
