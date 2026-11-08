//! Memory-bound witness for the frame read (2026-11-08 hardening).
//!
//! The classification test (`test_vault_oversized_frame_classified_not_read_whole`)
//! proves the refusAL; this file proves the READ stays bounded, which is the
//! part that matters against a planted large file. It is measured, not
//! asserted structurally: a 512 MiB sparse fixture is opened, and the process's
//! peak virtual size (`VmPeak`) must not grow anywhere near its size.
//!
//! Why a high-water mark: `VmPeak` only ever rises, so reading it before and
//! after the open gives exactly the open's contribution. An unbounded
//! `fs::read` would raise it by the file's full length and fail the bound.
//!
//! Sparse on purpose: the fixture costs no disk space, and the read of zero
//! pages is cheap — the assertion is about allocation, not throughput.

use std::path::PathBuf;

use shadow_vault::{Scope, VaultFile};

/// The fixture's logical size. Far above [`shadow_vault`]'s 16 MiB frame bound
/// while staying comfortably inside a CI tmpfs as a sparse file.
const FIXTURE_LEN: u64 = 512 * 1024 * 1024;

/// The largest peak-size growth the bounded read may cause: the 16 MiB read
/// window plus allocator slack. A whole-file read would add 512 MiB.
const MAX_PEAK_GROWTH_KIB: u64 = 64 * 1024;

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(tag: &str) -> (PathBuf, TempDirGuard) {
    let dir = std::env::temp_dir().join(format!("shadow-vault-bound-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("test dir creation");
    (dir.clone(), TempDirGuard(dir))
}

/// The process's peak virtual size in KiB, when the kernel exposes it.
fn vmpeak_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|line| {
        line.strip_prefix("VmPeak:")?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

#[test]
fn test_vault_oversized_frame_read_stays_bounded() {
    let (dir, _guard) = temp_dir("peak");
    let path = dir.join("planted.enc");
    let file = std::fs::File::create(&path).expect("create sparse fixture");
    file.set_len(FIXTURE_LEN).expect("sparse length");
    drop(file);

    let Some(before) = vmpeak_kib() else {
        // No VmPeak surface: the classification test still covers the refusAl,
        // and this witness is not measurable on the platform.
        return;
    };
    let error = VaultFile::open(&path, Scope::User).expect_err("over-limit frame refused");
    let after = vmpeak_kib().expect("VmPeak readable before, so after too");

    assert!(
        matches!(error, shadow_vault::VaultError::Corrupt("oversized")),
        "the planted file is a classified oversized frame: {error}"
    );
    assert!(
        after.saturating_sub(before) <= MAX_PEAK_GROWTH_KIB,
        "opening a {FIXTURE_LEN}-byte file must not allocate its length: \
         VmPeak grew {before} -> {after} KiB (bound {MAX_PEAK_GROWTH_KIB} KiB)"
    );
}
