//! Secret-bearing memory: dedicated mappings that never reach swap or a
//! core dump, and zeroize before they leave.
//!
//! Why a dedicated mapping instead of a `Box`/`Vec` of the same size: the
//! key encryption key and the decrypted entry table are the only two byte
//! ranges that, together, open everything. A heap allocation shares its
//! page with unrelated allocations (so `mlock` would either lock neighbours
//! or leave the tail unprotected), and the allocator may hand the freed
//! bytes to unrelated code that later reads them. An anonymous mapping is
//! exact-sized, page-aligned, exclusively ours, and gone (`munmap`) the
//! moment we are done — no allocator reuse window at all.
//!
//! Hardening is **best-effort** (a known, accepted trade-off): containers
//! routinely run with `RLIMIT_MEMLOCK = 0`, and a vault that refused to
//! unlock there would be worse than one without the mitigation. When the
//! kernel refuses `mlock` the region reports [`SecretRegion::is_pinned`]
//! `false` and everything else works unchanged — the encryption never
//! depended on it. `MADV_DONTDUMP` is Linux-only; elsewhere the call is
//! absent, not faked.
//!
//! Both Linux-only steps are `#[cfg(unix)]` (the crate already gates its
//! `libc` dependency that way); the portable fallback is a zeroizing
//! `Box<[u8]>` so the API and its zeroize guarantee hold on every platform.

use crate::error::VaultError;

#[cfg(unix)]
use std::ptr::NonNull;

#[cfg(unix)]
pub(crate) struct SecretRegion {
    ptr: NonNull<u8>,
    /// The logical length the caller asked for.
    len: usize,
    /// The mapped length (page-rounded) — what `munmap` and the advice calls
    /// must see.
    map_len: usize,
    /// Whether `mlock` succeeded. Best-effort, never an error.
    pinned: bool,
}

#[cfg(not(unix))]
pub(crate) struct SecretRegion {
    buf: Box<[u8]>,
    len: usize,
}

// SAFETY: the region owns its mapping exclusively — no aliasing, no interior
// sharing, and the pointer is only revealed through borrows of `self`. Moving
// it between threads moves the ownership of that range with it.
#[cfg(unix)]
unsafe impl Send for SecretRegion {}
// SAFETY: as above; shared access goes through `&self`, which only exposes an
// immutable slice of a range this value uniquely owns.
#[cfg(unix)]
unsafe impl Sync for SecretRegion {}

#[cfg(unix)]
impl SecretRegion {
    /// Allocates a zeroed, best-effort-locked region of `len` bytes.
    ///
    /// # Errors
    ///
    /// [`VaultError::Io`] when the kernel refuses the mapping itself (address
    /// space exhausted). A refused `mlock`/`madvise` is NOT an error — it only
    /// leaves the region unpinned.
    pub(crate) fn new(len: usize) -> Result<Self, VaultError> {
        let len = len.max(1);
        let page = page_size();
        let map_len = len.div_ceil(page) * page;
        // SAFETY: a fresh anonymous private mapping; no fd, no offset. The
        // returned pointer is checked before use.
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(VaultError::Io(std::io::Error::last_os_error()));
        }
        // SAFETY: `mmap` just returned a non-null, non-failed, page-aligned
        // pointer for `map_len` bytes we own.
        let ptr = unsafe { NonNull::new_unchecked(raw.cast::<u8>()) };
        // Both calls are best-effort and their failures are *not* surfaced:
        // `mlock` on a mapping is populated by the kernel, and DONTDUMP keeps
        // these bytes out of a core file. A host without the capability loses
        // the mitigation, never the vault.
        // SAFETY: `ptr`/`map_len` describe the live mapping above.
        let pinned = unsafe { libc::mlock(raw, map_len) } == 0;
        #[cfg(target_os = "linux")]
        {
            // SAFETY: same live mapping; a no-op advice request.
            let _ = unsafe { libc::madvise(raw, map_len, libc::MADV_DONTDUMP) };
        }
        Ok(Self {
            ptr,
            len,
            map_len,
            pinned,
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        // SAFETY: `self` owns `len` initialized bytes at `ptr`.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    pub(crate) fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: exclusive borrow of `self`, so no other reference to the
        // range is live; the region owns `len` bytes.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }

    /// Whether the range is actually locked in physical memory. `false` means
    /// the kernel refused (e.g. `RLIMIT_MEMLOCK = 0`), not that anything
    /// failed. Exercised by the unit test only: production never branches on
    /// it (the mitigation is best-effort by design), and the process-level
    /// `VmLck` witness measures the effect from the outside.
    #[cfg(test)]
    pub(crate) fn is_pinned(&self) -> bool {
        self.pinned
    }

    /// The mapping's base address — the coordinate the `VmFlags` diagnostic
    /// test uses to find this region in `smaps`. Gated to the only target
    /// whose test reads it: a plain `cfg(test)` gate leaves it dead code (and
    /// a warning) on macOS/BSD test builds.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn base_address(&self) -> usize {
        self.ptr.as_ptr() as usize
    }
}

#[cfg(unix)]
impl Drop for SecretRegion {
    fn drop(&mut self) {
        // Zero BEFORE unlocking/mapping away: unlocking a page that still
        // holds the key would make the mitigation pointless.
        self.as_mut_slice().fill(0);
        std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
        // SAFETY: both calls target the live mapping this value owns; the
        // results are intentionally ignored (unlock/unmap of a mapping we are
        // abandoning has no recoverable failure mode).
        unsafe {
            let raw = self.ptr.as_ptr().cast::<libc::c_void>();
            if self.pinned {
                libc::munlock(raw, self.map_len);
            }
            libc::munmap(raw, self.map_len);
        }
    }
}

#[cfg(not(unix))]
impl SecretRegion {
    /// The portable fallback: a zeroing allocation without the page-level
    /// mitigations (no `mlock`/`MADV_DONTDUMP` outside unix).
    ///
    /// # Errors
    ///
    /// Never — a `Box<[u8]>` allocation aborts the process on OOM, which is
    /// the platform's own policy.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the portable twin keeps the unix API shape (mmap there can fail), so callers need no cfg"
    )]
    pub(crate) fn new(len: usize) -> Result<Self, VaultError> {
        Ok(Self {
            buf: vec![0_u8; len.max(1)].into_boxed_slice(),
            len: len.max(1),
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    pub(crate) fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.buf[..self.len]
    }
}

#[cfg(not(unix))]
impl Drop for SecretRegion {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.buf.zeroize();
    }
}

#[cfg(unix)]
fn page_size() -> usize {
    // SAFETY: `sysconf` with a constant name has no preconditions.
    let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(size).unwrap_or(4096).max(1)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// The Linux-only half of the memory-hardening witness: the region's own
    /// mapping must carry the `dd` (`MADV_DONTDUMP`) flag. The process-level
    /// `VmLck` witness lives in `tests/mem_pinning.rs`, where it owns the
    /// binary and cannot be perturbed by parallel tests.
    #[cfg(target_os = "linux")]
    #[test]
    fn test_pinned_region_is_marked_non_dumpable() {
        let mut region = SecretRegion::new(32).expect("region");
        region.as_mut_slice().copy_from_slice(&[0xAB; 32]);
        let base = region.base_address();
        let Ok(smaps) = std::fs::read_to_string("/proc/self/smaps") else {
            // Best-effort capability: a kernel without smaps cannot answer.
            return;
        };
        let mut inside = false;
        let mut flags = None;
        for line in smaps.lines() {
            if let Some((start, rest)) = line.split_once('-')
                && let Some(end) = rest.split_whitespace().next()
                && let (Ok(start), Ok(end)) = (
                    usize::from_str_radix(start, 16),
                    usize::from_str_radix(end, 16),
                )
            {
                inside = base >= start && base < end;
                continue;
            }
            if inside && let Some(rest) = line.strip_prefix("VmFlags:") {
                flags = Some(rest.to_owned());
                break;
            }
        }
        let flags = flags.expect("the region's mapping appears in smaps");
        assert!(
            flags.split_whitespace().any(|flag| flag == "dd"),
            "the secret mapping must be marked MADV_DONTDUMP: {flags}"
        );
    }

    #[test]
    fn test_secret_region_zeroes_and_reports_pin_state() {
        let mut region = SecretRegion::new(64).expect("region");
        assert_eq!(region.len(), 64);
        assert_eq!(region.as_slice(), &[0_u8; 64], "regions start zeroed");
        region.as_mut_slice().fill(0x7F);
        assert!(region.as_slice().iter().all(|byte| *byte == 0x7F));
        // Pin state is reported honestly; the value itself is host-dependent
        // (containers commonly deny mlock) and no assertion depends on it.
        let _pinned = region.is_pinned();
    }
}
