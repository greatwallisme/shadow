//! The panic hook: writes a crash bundle (panic message, location, and an
//! address-level backtrace) into the incidents root, then chains to the
//! previously installed hook. Release binaries ship `strip = "symbols"` by
//! decision, so frames record addresses; symbolization is an offline step
//! against the matching unstripped build.
//!
//! The hook NEVER replaces the default behavior: the previous hook runs
//! after the capture, so the terminal-restore-on-unwind discipline
//! (contract 050) is untouched.

use std::path::PathBuf;

use crate::incident::IncidentWriter;

/// The capture half, split from hook installation so tests drive it without
/// touching process-global panic state.
fn capture(info: &std::panic::PanicHookInfo<'_>, incidents_root: &std::path::Path, keep: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let location = info.location().map_or_else(
            || "unknown".to_owned(),
            |location| format!("{}:{}", location.file(), location.line()),
        );
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|text| (*text).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string payload".to_owned());
        // std's capture (forced: independent of RUST_BACKTRACE) — no crate
        // dependency, and frames still resolve to addresses on a stripped
        // release binary.
        let backtrace = std::backtrace::Backtrace::force_capture();
        let crash = format!(
            "panic: {message}\nlocation: {location}\nthread: {}\n\nbacktrace (addresses; symbolize offline against the unstripped build):\n{backtrace:?}",
            std::thread::current().name().unwrap_or("<unnamed>"),
        );
        let writer = IncidentWriter::new(incidents_root.to_path_buf(), keep);
        let _ = writer.write(
            "panic",
            crate::incident::BundlePayload {
                crash: Some(&crash),
                ..crate::incident::BundlePayload::default()
            },
        );
    }));
}

/// Installs the crash-capture hook over whatever hook is currently set.
/// IO failures inside the hook are swallowed (a dying process must not
/// double-panic on a full disk).
pub fn install_panic_hook(incidents_root: PathBuf, keep: usize) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        capture(info, &incidents_root, keep);
        previous(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    /// The two hook tests mutate process-global panic state: serialize them
    /// so a restored hook never races an installed one.
    static HOOK_TEST_MUTEX: Mutex<()> = Mutex::new(());

    #[test]
    fn test_panic_hook_writes_crash_file() {
        let _guard = HOOK_TEST_MUTEX.lock();
        let temp =
            std::env::temp_dir().join(format!("shadow-diag-test-panic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        install_panic_hook(temp.clone(), 5);
        let _ = std::panic::catch_unwind(|| panic!("synthetic diag probe"));
        let _ = std::panic::take_hook(); // restore default so later failures print normally
        let entries: Vec<_> = std::fs::read_dir(&temp)
            .expect("incidents root reads")
            .flatten()
            .collect();
        assert_eq!(entries.len(), 1, "one crash bundle");
        let crash =
            std::fs::read_to_string(entries[0].path().join("crash.txt")).expect("crash reads");
        assert!(crash.contains("synthetic diag probe"), "{crash}");
        assert!(crash.contains("backtrace"), "{crash}");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_panic_hook_chains_previous() {
        let _guard = HOOK_TEST_MUTEX.lock();
        let temp =
            std::env::temp_dir().join(format!("shadow-diag-test-chain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&temp);
        let called = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&called);
        std::panic::set_hook(Box::new(move |_info| {
            flag.store(true, Ordering::Relaxed);
        }));
        install_panic_hook(temp.clone(), 5);
        let _ = std::panic::catch_unwind(|| panic!("chain probe"));
        let _ = std::panic::take_hook();
        assert!(
            called.load(Ordering::Relaxed),
            "the previous hook still runs"
        );
        let _ = std::fs::remove_dir_all(&temp);
    }
}
