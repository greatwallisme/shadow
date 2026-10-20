//! Contract 001 workspace verification tests.
//!
//! These assert the workspace skeleton invariants: it builds, produces a single
//! `shadow` binary, stays under the idle memory baseline, keeps `shadow-core`
//! free of UI dependencies and the workspace free of banned dependencies.

use std::path::{Path, PathBuf};
use std::process::Command;

use shadow_protocol::{Event, EventKind};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn test_workspace_cargo_build() {
    let root = workspace_root();
    let status = Command::new("cargo")
        .args(["build", "--workspace"])
        .current_dir(&root)
        .status()
        .expect("cargo runs");
    assert!(status.success(), "workspace builds with exit 0");
}

#[test]
fn test_single_binary_output() {
    let bin = env!("CARGO_BIN_EXE_shadow");
    assert!(Path::new(bin).exists(), "shadow executable exists at {bin}");
}

/// The steady-state RSS gate (contract 233). The ceiling was raised from
/// 50 MB to 60 MB on 2026-10-19 by operator decision: the old line left
/// ~1.5 MB of headroom, so ordinary dependency growth tripped it and the
/// measurement itself oscillated 51.2-51.6 MB on a clean tree in this
/// environment. The function name keeps `50mb` because the contract
/// scenario pins it by filter — renaming would break that reference for no
/// behavioral gain.
#[test]
fn test_idle_rss_under_50mb() {
    #[cfg(target_os = "linux")]
    {
        let bin = env!("CARGO_BIN_EXE_shadow");
        // `shadow rpc` idles on stdin: keep the pipe open and measure RSS.
        let mut child = Command::new(bin)
            .arg("rpc")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("shadow rpc spawns");
        // Give the runtime a moment to reach its idle baseline.
        std::thread::sleep(std::time::Duration::from_millis(200));
        let pid = child.id();
        let status_path = format!("/proc/{pid}/status");
        let content = std::fs::read_to_string(&status_path).expect("proc status readable");
        let rss_kb = content
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .and_then(|rest| rest.trim().strip_suffix("kB"))
            .and_then(|kb| kb.trim().parse::<u64>().ok())
            .expect("VmRSS present");
        let _ = child.stdin.take();
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            rss_kb < 60 * 1024,
            "idle RSS {rss_kb}kB < 60MB steady state (mimalloc purge_delay=0, contract 233)",
        );
    }
    #[cfg(not(target_os = "linux"))]
    {
        // RSS measurement is Linux-specific; other platforms run in CI legs.
        assert!(true);
    }
}

#[test]
fn test_three_platform_build() {
    // Per-platform leg of the three-platform CI matrix: each runner verifies its
    // own target. On Linux this validates the Linux build of the same source.
    let root = workspace_root();
    let status = Command::new("cargo")
        .args(["build", "--release", "-p", "shadow-cli"])
        .current_dir(&root)
        .status()
        .expect("cargo runs");
    assert!(status.success(), "release build succeeds on this platform");
}

/// A guarded temp directory removed on drop, including panic unwind
/// (contract 040 `delete temp files immediately`).
struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new() -> Self {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "shadow-invalid-manifest-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("temp dir creates");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn test_invalid_workspace_manifest_rejected() {
    let guard = TempDirGuard::new();
    let dir = guard.path.clone();
    std::fs::write(dir.join("Cargo.toml"), "this is not [valid toml\n").expect("writes");
    let output = Command::new("cargo")
        .args(["metadata"])
        .current_dir(&dir)
        .output()
        .expect("cargo metadata runs");
    assert!(
        !output.status.success(),
        "invalid manifest is rejected with non-zero exit"
    );
}

#[test]
fn test_deps_smoke_tokio_serde() {
    // A shadow-protocol event survives a serde round-trip inside a tokio task.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime builds");
    runtime.block_on(async {
        let original = Event {
            seq: 1,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::TextDelta {
                index: 0,
                text: "hello".to_owned(),
            },
            origin: None,
        };
        let json = serde_json::to_string(&original).expect("serializes");
        let decoded: Event = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(decoded, original, "field-for-field round-trip");
    });
}

#[test]
fn test_core_crate_no_tui_dep() {
    let root = workspace_root();
    let manifest = std::fs::read_to_string(root.join("crates/shadow-core/Cargo.toml"))
        .expect("manifest reads");
    for banned in ["ratatui", "crossterm"] {
        assert!(
            !manifest.contains(banned),
            "shadow-core must not depend on {banned}"
        );
    }
}

#[test]
fn test_no_banned_deps() {
    let root = workspace_root();
    let manifests = glob::glob(&root.join("crates/*/Cargo.toml").to_string_lossy())
        .expect("glob parses")
        .chain([Ok(root.join("Cargo.toml"))])
        .filter_map(Result::ok);
    for manifest_path in manifests {
        let content = std::fs::read_to_string(&manifest_path).expect("manifest reads");
        for banned in [
            "sqlite",
            "rusqlite",
            "sled",
            "responses",
            "ollama",
            "llama.cpp",
        ] {
            assert!(
                !content.contains(banned),
                "{} must not reference {banned}",
                manifest_path.display()
            );
        }
    }
}
