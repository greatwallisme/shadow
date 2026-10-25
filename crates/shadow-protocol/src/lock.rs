//! The single answer to "what do we do when a lock is poisoned?".
//!
//! Before this module the workspace carried three different answers scattered
//! across 26 production files: recover with `PoisonError::into_inner()`, crash
//! with `.expect("... poison")`, or silently degrade with `.lock().ok()`. A
//! reader could not tell what this codebase's position was, and the three
//! choices behave completely differently at failure time — continue on possibly
//! inconsistent data, abort the process, or quietly do nothing.
//!
//! Two stances, both named:
//!
//! - [`lock`] / [`read`] / [`write`] — RECOVER. The crate-wide default. Every
//!   lock here guards plain data whose write is a single field assignment or a
//!   collection insert, so a panic mid-write cannot leave a half-inserted
//!   entry and the post-panic state is usable. Propagating the poison would
//!   turn an unrelated panic into a second, misleading failure at every
//!   subsequent touch, and in the TUI it would risk not returning the terminal.
//! - [`lock_verified`] — PANIC. Reserved for state whose inconsistency would
//!   silently corrupt a cache-prefix invariant (contract 005): the prompt and
//!   latch value table is the only production caller. Using it anywhere else
//!   needs a reason in the doc comment at the call site.
//!
//! `CircuitBreaker` is deliberately NOT covered: its read path fails CLOSED
//! (an open breaker on a poisoned lock), which is a third stance with its own
//! justification — see `shadow-provider`'s reliability envelope.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Takes the mutex guard, IGNORING poisoning.
///
/// See the module docs for why recovery is the default here.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Takes the read guard, IGNORING poisoning.
pub fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

/// Takes the write guard, IGNORING poisoning.
pub fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

/// Takes the mutex guard, PANICKING on poisoning.
///
/// Reserved for state whose inconsistency would silently corrupt a
/// cache-prefix invariant (contract 005): the prompt/latch value table is the
/// only production caller. Anywhere else this must be justified inline — the
/// point of the named function is that the deliberate crash is visible at the
/// call site instead of hiding behind a bare `.expect()`.
///
/// # Panics
///
/// Panics when `mutex` is poisoned.
#[expect(
    clippy::panic,
    reason = "the deliberate crash IS this function's contract; callers pick it precisely because continuing would corrupt a prefix invariant"
)]
pub fn lock_verified<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|_| panic!("lock poisoned under a cache-prefix invariant"))
}

/// Takes the read guard, PANICKING on poisoning.
///
/// The [`RwLock`] arm of [`lock_verified`]: same reserved audience (state whose
/// inconsistency would corrupt a cache-prefix invariant, contract 005).
///
/// # Panics
///
/// Panics when `lock` is poisoned.
#[expect(
    clippy::panic,
    reason = "the deliberate crash IS this function's contract; callers pick it precisely because continuing would corrupt a prefix invariant"
)]
pub fn read_verified<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read()
        .unwrap_or_else(|_| panic!("lock poisoned under a cache-prefix invariant"))
}

/// The `Arc<RwLock<_>>` arm: shared handles are the common shape once a lock
/// is handed to a background component, and threading `&*arc` through every
/// call site would only add noise.
///
/// # Panics
///
/// Panics when `lock` is poisoned.
pub fn read_verified_shared<T>(lock: &Arc<RwLock<T>>) -> RwLockReadGuard<'_, T> {
    read_verified(lock.as_ref())
}

/// Takes the write guard, PANICKING on poisoning.
///
/// The [`RwLock`] arm of [`lock_verified`].
///
/// # Panics
///
/// Panics when `lock` is poisoned.
#[expect(
    clippy::panic,
    reason = "the deliberate crash IS this function's contract; callers pick it precisely because continuing would corrupt a prefix invariant"
)]
pub fn write_verified<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|_| panic!("lock poisoned under a cache-prefix invariant"))
}

/// The `Arc<RwLock<_>>` arm of [`write_verified`].
///
/// # Panics
///
/// Panics when `lock` is poisoned.
pub fn write_verified_shared<T>(lock: &Arc<RwLock<T>>) -> RwLockWriteGuard<'_, T> {
    write_verified(lock.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_poison_handling_has_one_home() {
        // Structural guard (opt-lock-policy §3): the workspace answers "what do
        // we do when a lock is poisoned?" in exactly ONE place. Before this
        // module the answer was three different things across 26 files —
        // `PoisonError::into_inner()` in 72 sites, `.expect("... poison")` in 13,
        // `.lock().ok()` in 14 — so a reader could not state the codebase's
        // position and the three choices failed completely differently.
        //
        // Only two files may mention the mechanics:
        //   - `lock.rs` (this module, the implementation), and
        //   - `lib.rs`-level re-exports if any.
        // Everything else calls `lock` / `read` / `write` / `*_verified`.
        //
        // The scan skips whole-file test modules (`tests.rs`) and integration
        // test dirs: they are not production policy.
        let crates_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates/ root");
        let mut offenders = Vec::new();
        let mut stack = vec![crates_root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    // Never descend into build output or VCS metadata.
                    if path
                        .file_name()
                        .is_some_and(|n| n == "target" || n == ".git")
                    {
                        continue;
                    }
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                if path.file_name().is_some_and(|n| n == "tests.rs") {
                    continue;
                }
                if path.to_string_lossy().contains("/tests/") {
                    continue;
                }
                if path.ends_with("shadow-protocol/src/lock.rs") {
                    continue;
                }
                let Ok(source) = std::fs::read_to_string(&path) else {
                    continue;
                };
                // Production prefix only: a `#[cfg(test)]` block's poison
                // handling is test scaffolding, not policy.
                let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
                // `into_inner()` also exists on non-lock types (image encoders,
                // RefCell); only the poison-plumbing forms count.
                for needle in [
                    "PoisonError::into_inner",
                    "poisoned.into_inner()",
                    "flag values lock not poisoned",
                ] {
                    if production.contains(needle) {
                        offenders.push(format!("{}: {needle}", path.display()));
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "poison handling must route through shadow_protocol::lock; found raw \
             mechanics in:\n{}",
            offenders.join("\n")
        );
    }

    #[test]
    fn test_lock_recovers_from_poison() {
        let mutex = Mutex::new(7);
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = mutex.lock().expect("first lock");
            panic!("poison it");
        }));
        assert!(
            poisoned.is_err(),
            "the helper's panic must have poisoned the lock"
        );
        assert!(
            mutex.try_lock().is_err(),
            "the lock really is poisoned (the guard was dropped during unwinding)"
        );
        // Recovery is the whole point: the value is still readable.
        assert_eq!(*lock(&mutex), 7);
    }

    #[test]
    fn test_rwlock_read_and_write_recover_from_poison() {
        let lock_cell = RwLock::new(String::from("before"));
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = lock_cell.write().expect("first write");
            panic!("poison it");
        }));
        assert!(poisoned.is_err(), "the panic must have poisoned the lock");
        assert_eq!(*read(&lock_cell), "before", "reads recover");
        write(&lock_cell).push_str(" after");
        assert_eq!(*read(&lock_cell), "before after", "writes recover");
    }

    #[test]
    fn test_lock_verified_panics_on_poison() {
        let mutex = Mutex::new(1);
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = mutex.lock().expect("first lock");
            panic!("poison it");
        }));
        assert!(poisoned.is_err());
        let observed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            drop(lock_verified(&mutex));
        }));
        assert!(
            observed.is_err(),
            "the verified stance must refuse poisoned state"
        );
    }

    #[test]
    fn test_lock_verified_passes_a_healthy_lock() {
        let mutex = Mutex::new(41);
        assert_eq!(*lock_verified(&mutex), 41);
    }
}
