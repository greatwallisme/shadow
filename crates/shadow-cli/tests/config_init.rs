//! Contract 134: `shadow config --init` writes the commented sample
//! `shadow.toml` to the current directory and never overwrites an existing
//! one; the generated sample must load through `ConfigLoader` without a
//! security violation.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

fn binary() -> &'static str {
    env!("CARGO_BIN_EXE_shadow")
}

/// Creates a unique temp cwd and returns a guard that removes it on drop.
fn temp_root() -> (PathBuf, TempGuard) {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shadow-config-init-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir creates");
    (dir.clone(), TempGuard { path: dir })
}

struct TempGuard {
    path: PathBuf,
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Runs `shadow config --init` inside `dir`.
fn run_init(dir: &PathBuf) -> std::process::Output {
    Command::new(binary())
        .current_dir(dir)
        .args(["config", "--init"])
        .output()
        .expect("shadow config spawns")
}

#[test]
fn test_config_init_writes_sample_to_cwd() {
    let (dir, _guard) = temp_root();
    let output = run_init(&dir);
    assert!(output.status.success(), "exit code 0");
    let path = dir.join("shadow.toml");
    assert!(path.exists(), "the sample lands at <cwd>/shadow.toml");
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    assert!(
        stdout.contains(path.to_string_lossy().as_ref()),
        "stdout names the written path: {stdout}"
    );
}

#[test]
fn test_config_init_sample_round_trips_through_loader_139() {
    test_config_init_sample_round_trips_through_loader();
}

#[test]
fn test_config_init_sample_round_trips_through_loader() {
    let (dir, _guard) = temp_root();
    let output = run_init(&dir);
    assert!(output.status.success(), "sample writes before loading");
    // The generated sample must be a living template: it loads hermetically
    // (empty env, no global layer) and carries no security violation — a
    // self-violating sample would record a project-layer credential key.
    let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::<String, String>::new()))
        .with_project_dir(&dir)
        .load()
        .expect("the generated sample must load");
    assert!(
        config.violations().is_empty(),
        "the sample must not self-violate: {:?}",
        config.violations()
    );
    assert_eq!(config.get_str("effort.default"), Some("medium"));
    assert_eq!(config.permission_mode(), "ask");
    assert_eq!(config.default_provider(), Some("deepseek"));
    assert_eq!(config.provider_model("deepseek"), Some("deepseek-v4-flash"));
}

#[test]
fn test_config_init_refuses_to_overwrite_existing() {
    let (dir, _guard) = temp_root();
    std::fs::write(dir.join("shadow.toml"), "anchor").expect("writes anchor file");
    let output = run_init(&dir);
    assert_eq!(output.status.code(), Some(2), "refusal exits 2");
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("already exists"),
        "stderr explains: {stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("shadow.toml")).expect("reads"),
        "anchor",
        "the existing file stays byte-identical"
    );
}

#[cfg(unix)]
#[test]
fn test_config_init_refuses_dangling_symlink() {
    // A dangling symlink counts as "exists" (contract 139): the write must
    // never follow the link and materialize the sample at the target path.
    let (dir, _guard) = temp_root();
    std::os::unix::fs::symlink(dir.join("no-such-target"), dir.join("shadow.toml"))
        .expect("creates dangling symlink");
    let output = run_init(&dir);
    assert_eq!(output.status.code(), Some(2), "refusal exits 2");
    assert!(
        !dir.join("no-such-target").exists(),
        "the link target must not be created"
    );
    assert!(
        std::fs::symlink_metadata(dir.join("shadow.toml")).is_ok(),
        "the link itself is untouched"
    );
}
