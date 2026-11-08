//! Process-level witness for the memory hardening (2026-11-08).
//!
//! `VmLck` in `/proc/self/status` is a PROCESS-WIDE quantity, so an assertion
//! about it only means something when this test owns the whole binary — that
//! is why it lives in its own integration test file instead of beside the unit
//! tests, where a parallel test's temporary region would perturb the reading.
//!
//! The mitigation is best-effort by design (containers commonly run with
//! `RLIMIT_MEMLOCK = 0`), so the test has two honest outcomes:
//!
//! - the kernel allowed `mlock` → the locked amount rises on unlock and drops
//!   back on lock (that is the mitigation actually working);
//! - the kernel refused → the store still round-trips (hardening never becomes
//!   a functional prerequisite).
//!
//! Anything else — a rise that never falls back, or a failed round-trip — is a
//! real defect and fails.

use std::path::PathBuf;

use shadow_vault::{Scope, VaultFile};

/// A RAII cleanup guard: the fixture directory is removed on drop.
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(tag: &str) -> (PathBuf, TempDirGuard) {
    let dir = std::env::temp_dir().join(format!("shadow-vault-pin-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir creation");
    (dir.clone(), TempDirGuard(dir))
}

/// The process's locked-memory size in KiB, when the kernel exposes it.
fn vmlck_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|line| {
        line.strip_prefix("VmLck:")?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

#[test]
fn test_vault_unlock_pins_kek_against_swap() {
    let (dir, _guard) = temp_dir("kek");
    let path = dir.join("vault.enc");
    let mut vault = VaultFile::create(&path, Scope::Project, "pass-alpha").expect("create");
    vault.set("k", "s3cret-value").expect("set");
    // Start from a locked handle: `create` leaves the store unlocked.
    vault.lock();
    assert!(!vault.is_unlocked());

    let before = vmlck_kib();
    vault.unlock("pass-alpha").expect("unlock");
    let unlocked = vmlck_kib();

    // The functional half holds unconditionally: a refused mlock must never
    // make an unlocked store unusable.
    assert_eq!(
        vault.get("k").expect("get after unlock").as_str(),
        "s3cret-value"
    );

    match (before, unlocked) {
        (Some(before), Some(unlocked)) if unlocked > before => {
            // The kernel allowed mlock: the KEK region is genuinely pinned.
            // Locking must then release it (checked below), or the mitigation
            // would leak page locks on every unlock/lock cycle.
            vault.lock();
            if let Some(relocked) = vmlck_kib() {
                assert!(
                    relocked <= before,
                    "locking must release the KEK's page locks: {before} -> {relocked} KiB"
                );
            }
        }
        (Some(before), Some(unlocked)) => {
            // Equal readings mean the kernel refused the lock (containers
            // routinely run with RLIMIT_MEMLOCK = 0). The functional assertion
            // above already proved the documented best-effort contract: the
            // store works, the pages are simply unpinned.
            assert_eq!(
                unlocked, before,
                "a locked page count can only rise or stay flat: {before} -> {unlocked} KiB"
            );
            vault.lock();
        }
        _ => {
            // No VmLck surface (non-Linux or an unreadable /proc): pinning is
            // not measurable here, and the store already round-tripped.
            vault.lock();
        }
    }
}
