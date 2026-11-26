//! Contract 001 workspace verification tests.
//!
//! These assert the workspace skeleton invariants: it builds, produces a single
//! `shadow` binary, stays under the idle memory baseline, keeps `shadow-core`
//! free of UI dependencies and the workspace free of banned dependencies.

use std::path::{Path, PathBuf};
use std::process::Command;

use shadow_protocol::{Event, EventKind};

/// Serializes the tests that shell out to `cargo build`.
///
/// Each such test drives a real cargo invocation against the shared target
/// directory. Run concurrently they contend on cargo's package-cache file lock
/// ("Blocking waiting for file lock on package cache") and, on a loaded runner,
/// time out — observed in CI as `test_three_platform_build` and
/// `test_workspace_cargo_build` failing on all three attempts. Serializing them
/// costs a few seconds and removes the contention entirely; the assertions
/// themselves are unchanged.
static CARGO_BUILD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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
    // Hold for the whole build: see CARGO_BUILD_LOCK.
    let _serial = CARGO_BUILD_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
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

/// Reads one `kB`-valued field out of a `/proc` file.
#[cfg(target_os = "linux")]
fn proc_kb(path: &str, field: &str) -> Option<u64> {
    let content = std::fs::read_to_string(path).expect("proc file readable");
    content
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .and_then(|rest| rest.trim().strip_suffix("kB"))
        .and_then(|kb| kb.trim().parse::<u64>().ok())
}

/// Spawns `shadow rpc`, holds stdin open, and returns `(VmRSS kB,
/// AnonHugePages kB)` once the runtime has reached its idle baseline.
///
/// `AnonHugePages` is the direct readout of whether the process took
/// transparent huge pages — the quantity the allocator policy pins.
///
/// The child runs from this crate's directory so the measurement does not
/// depend on the caller's cwd: `shadow rpc` loads project context, and the repo
/// root carries `.shadow/` (skills, memory) that the crate dir does not — worth
/// ~3 MB, which is exactly what this gate cannot afford to leave to chance.
#[cfg(target_os = "linux")]
fn idle_allocator_probe(env: &[(&str, &str)]) -> (u64, u64) {
    let bin = env!("CARGO_BIN_EXE_shadow");
    let mut command = Command::new(bin);
    command
        .arg("rpc")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("shadow rpc spawns");
    // Give the runtime a moment to reach its idle baseline.
    std::thread::sleep(std::time::Duration::from_millis(200));
    let pid = child.id();
    let rss_kb = proc_kb(&format!("/proc/{pid}/status"), "VmRSS:").expect("VmRSS present");
    let huge_kb = proc_kb(&format!("/proc/{pid}/smaps_rollup"), "AnonHugePages:")
        .expect("AnonHugePages present");
    let _ = child.stdin.take();
    let _ = child.kill();
    let _ = child.wait();
    (rss_kb, huge_kb)
}

/// The steady-state RSS gate (contract 233). The ceiling was raised from
/// 50 MB to 60 MB on 2026-10-19 by operator decision: the old line left
/// ~1.5 MB of headroom, so ordinary dependency growth tripped it and the
/// measurement itself oscillated 51.2-51.6 MB on a clean tree in this
/// environment. The function name tracks the live ceiling; the capability
/// scenario pins it by filter and is renamed in lockstep.
#[test]
fn test_idle_rss_under_60mb() {
    #[cfg(target_os = "linux")]
    {
        let (rss_kb, _) = idle_allocator_probe(&[]);
        assert!(
            rss_kb < 60 * 1024,
            "idle RSS {rss_kb}kB < 60MB steady state (mimalloc purge_delay=0, contract 233)",
        );
    }
    // RSS measurement is Linux-specific, so on other platforms this test has
    // nothing to measure and simply ends. (The old `assert!(true)` drew
    // clippy's constant-assertion lint.)
    #[cfg(not(target_os = "linux"))]
    {}
}

/// The binary pins its own allocator policy from a pre-main initializer, so
/// neither the environment nor the entry point can reopen it. The pin has to
/// live there: mimalloc latches these options during its own startup, which
/// happens before `main`.
///
/// Both hostile settings carry their own witness in this run:
/// - honouring `MIMALLOC_ALLOW_THP=1` shows `AnonHugePages` of 8192 kB instead
///   of 0 — this is the deterministic half, and the one that moves RSS;
/// - honouring `MIMALLOC_ARENA_EAGER_COMMIT=1` pushes the idle RSS back over
///   the 60 MB line (61.0-61.4 MB from this crate's directory, measured
///   2026-11-06 on the debug build).
///
/// On a host whose THP policy is `madvise`/`never` the huge-page half passes
/// vacuously; the RSS half holds everywhere.
#[test]
fn test_idle_rss_allocator_policy_is_pinned() {
    #[cfg(target_os = "linux")]
    {
        let (rss_kb, huge_kb) = idle_allocator_probe(&[
            ("MIMALLOC_ARENA_EAGER_COMMIT", "1"),
            ("MIMALLOC_ALLOW_THP", "1"),
        ]);
        assert!(
            rss_kb < 60 * 1024,
            "idle RSS {rss_kb}kB stays under 60MB with the allocator policy forced off via env",
        );
        assert_eq!(
            huge_kb, 0,
            "the process takes no transparent huge pages (contract 233)",
        );
    }
    // RSS measurement is Linux-specific, so on other platforms this test has
    // nothing to measure and simply ends. (The old `assert!(true)` drew
    // clippy's constant-assertion lint.)
    #[cfg(not(target_os = "linux"))]
    {}
}

#[test]
fn test_three_platform_build() {
    // Hold for the whole build: see CARGO_BUILD_LOCK.
    let _serial = CARGO_BUILD_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Per-platform leg of the three-platform CI matrix: each runner verifies
    // its own target. The contract's "三平台同源可编译" asks whether the same
    // source COMPILES here, which `cargo check` answers exactly; the release
    // LINK is exercised by the `package` job (which builds the shipped binary
    // on all four targets).
    //
    // This used to run `cargo build --release`, and that is what broke CI: a
    // full release build inside a test adds ~1 GB of objects to `target/` on a
    // runner that already holds the debug build, and the disk fills up
    // mid-run — every later test then fails with `No space left on device`
    // (observed: aws-lc-sys emitting `error writing to /tmp/cc*.s`). Checking
    // is both the honest scope of this contract scenario and cheap enough to
    // run in-process.
    let root = workspace_root();
    let status = Command::new("cargo")
        .args(["check", "-p", "shadow-cli"])
        .current_dir(&root)
        .status()
        .expect("cargo runs");
    assert!(status.success(), "the crate compiles on this platform");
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

/// A library crate must not write straight to process stderr.
///
/// `eprintln!` bypasses the workspace debug surface entirely: no level gating,
/// no file rotation, and it interleaves with a live TUI frame. Every library
/// crate has `shadow_debug` (or an owner that does) as the emission face, so
/// the only remaining sites are executable entry points and tests.
///
/// `shadow-rollout` carried the single production offender (a session-flush
/// sync warning); this guard keeps a second one from appearing.
#[test]
fn test_no_production_eprintln_in_library_crates() {
    let root = workspace_root();
    let crates_dir = root.join("crates");
    let mut offenders = Vec::new();
    for entry in std::fs::read_dir(&crates_dir).expect("crates dir") {
        let current_crate = entry.expect("entry").path();
        let src = current_crate.join("src");
        if !src.is_dir() {
            continue;
        }
        for path in rust_sources_under(&src) {
            // Only `.rs` under `src/`, and NOT the `bin/` subtree: a binary
            // entry point owns the process's stderr legitimately.
            if path.components().any(|c| c.as_os_str() == "bin") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("source reads");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            let code: String = non_test
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            if code.contains("eprintln!(") {
                offenders.push(path.display().to_string());
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these library sources write to stderr directly; use the debug sink instead: {offenders:#?}"
    );
}

fn rust_sources_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(rust_sources_under(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    out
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
