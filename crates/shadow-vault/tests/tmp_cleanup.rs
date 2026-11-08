//! Failure-path witness for the atomic write's temp-file cleanup (2026-11-08).
//!
//! `test_vault_atomic_write_and_permissions` asserts "no temp file lingers"
//! on the SUCCESS path (rename consumes it). The contract's atomic-write
//! clause also says `失败路径亦清理` — a failed write must remove its temp
//! frame — and that half had no witness, which is exactly how a `?` that
//! propagates ahead of the cleanup block stays invisible.
//!
//! The failure is staged with `RLIMIT_FSIZE`, the one portable way to make a
//! write fail after the file has already been created: with `SIGXFSZ`
//! ignored the kernel returns `EFBIG` instead of killing the process.
//!
//! The limit is process-wide AND governs regular files, so installing it in
//! the test process itself is wrong twice over: it is not per-test, and when
//! `cargo test` stdout is an already-large regular file (`cargo test > log`)
//! the harness's own report write is refused too, killing the process with
//! `SIGXFSZ` and erasing the diagnosis. The body therefore runs in a
//! re-executed child whose stdio are PIPES — pipes are exempt from
//! `RLIMIT_FSIZE`, so a failed assertion still reports normally.
//!
//! unix-only: `RLIMIT_FSIZE` and `SIGXFSZ` are POSIX concepts.

#![cfg(unix)]

use std::path::PathBuf;
use std::process::Command;

use shadow_vault::{Scope, VaultFile};

/// The test this file owns, by the name libtest knows it under. The parent
/// re-invokes the binary with `--exact <this>` so the child runs only here.
const TEST_NAME: &str = "test_vault_failed_write_removes_its_temp_file";

/// Set in the re-executed child; its presence is what makes the run take the
/// body branch instead of spawning another child.
const CHILD_FLAG: &str = "SHADOW_VAULT_TMP_CLEANUP_CHILD";

/// The write limit the child installs. Large enough for the small frame the
/// store is created with, far too small for the frame the failing `set`
/// serializes (the JSON table plus header plus tag crosses it).
const WRITE_LIMIT: u64 = 1024;

/// The value that pushes the serialized table past [`WRITE_LIMIT`].
const OVERSIZED_VALUE_LEN: usize = 8 * 1024;

/// A RAII cleanup guard: the fixture directory is removed on drop.
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(tag: &str) -> (PathBuf, TempDirGuard) {
    let dir = std::env::temp_dir().join(format!("shadow-vault-tmpf-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir creation");
    (dir.clone(), TempDirGuard(dir))
}

/// Every entry in `dir`, sorted — the observable the cleanup invariant is
/// stated in.
fn dir_names(dir: &PathBuf) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// Caps `RLIMIT_FSIZE` for the child and restores the previous limit on drop,
/// so a later write in the same process cannot be silently refused.
///
/// `SIGXFSZ` is ignored (not restored) on purpose: the default disposition
/// terminates the process, and this binary's child exits right after.
struct FileSizeLimit {
    previous: libc::rlimit,
}

impl FileSizeLimit {
    fn install(limit: u64) -> Self {
        let mut previous = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: both calls target this process's own limits; the buffers
        // outlive the calls and are only read back in `Drop`.
        unsafe {
            assert_eq!(
                libc::getrlimit(libc::RLIMIT_FSIZE, &raw mut previous),
                0,
                "the current write limit is readable: {}",
                std::io::Error::last_os_error()
            );
            let ignored = libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            assert_ne!(ignored, libc::SIG_ERR, "SIGXFSZ disposition installs");
            let requested = libc::rlimit {
                rlim_cur: limit,
                rlim_max: limit.min(previous.rlim_max),
            };
            assert_eq!(
                libc::setrlimit(libc::RLIMIT_FSIZE, &raw const requested),
                0,
                "the write limit installs: {}",
                std::io::Error::last_os_error()
            );
        };
        Self { previous }
    }
}

impl Drop for FileSizeLimit {
    fn drop(&mut self) {
        // SAFETY: restoring the limit captured in `install`. A failure here
        // has no recovery; the child exits right after.
        unsafe {
            let _ = libc::setrlimit(libc::RLIMIT_FSIZE, &raw const self.previous);
        }
    }
}

/// The assertion body: create a store, cap the write size, then make a `set`
/// fail mid-write and check the directory is unchanged.
fn assert_failed_write_cleans_up() {
    let (dir, _guard) = temp_dir("failed");
    let path = dir.join("vault.enc");
    let mut vault = VaultFile::create(&path, Scope::Project, "pass-alpha").expect("create");
    vault
        .set("k", "small")
        .expect("the small frame fits under the limit");
    drop(vault);

    let baseline_frame = std::fs::read(&path).expect("frame readable");
    let baseline_names = dir_names(&dir);

    // Installed only after the fixture is written, so exactly the frame under
    // test is affected; the guard restores the limit on drop.
    let _limit = FileSizeLimit::install(WRITE_LIMIT);

    let mut vault = VaultFile::open(&path, Scope::Project).expect("open");
    vault.unlock("pass-alpha").expect("unlock");
    let error = vault
        .set("big", &"x".repeat(OVERSIZED_VALUE_LEN))
        .expect_err("a frame over RLIMIT_FSIZE cannot be written");
    assert!(
        matches!(error, shadow_vault::VaultError::Io(_)),
        "the over-limit write is an io failure: {error}"
    );
    drop(vault);

    // The invariant: the temp frame is created BEFORE the write that fails,
    // so it only disappears because the failure path removes it.
    assert_eq!(
        dir_names(&dir),
        baseline_names,
        "a failed write must not leave its temp frame behind"
    );
    assert_eq!(
        std::fs::read(&path).expect("frame readable"),
        baseline_frame,
        "the previous frame is untouched by the failure"
    );
}

#[test]
fn test_vault_failed_write_removes_its_temp_file() {
    if std::env::var_os(CHILD_FLAG).is_some() {
        assert_failed_write_cleans_up();
        return;
    }
    let exe = std::env::current_exe().expect("the test binary's own path");
    // `output()` gives the child PIPES. That is the point: `RLIMIT_FSIZE`
    // never applies to a pipe, so the child's own report survives the limit
    // it installs and a failed assertion reaches us intact.
    let output = Command::new(&exe)
        .args(["--exact", TEST_NAME, "--nocapture"])
        .env(CHILD_FLAG, "1")
        .output()
        .expect("re-run the test binary");
    assert!(
        output.status.success(),
        "the child must verify the cleanup invariant (status {:?})\n--- child stdout ---\n{}\n--- child stderr ---\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains(&format!("test {TEST_NAME} ... ok")),
        "the child actually ran the body rather than filtering it out:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
}
