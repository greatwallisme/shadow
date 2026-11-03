//! The panic hook: writes a crash bundle (panic message, location, the
//! panicking thread's stack) into the incidents root, then chains to the
//! previously installed hook. Release binaries ship `strip = "symbols"` by
//! decision, so frames record `module+0xoffset` coordinates; symbolization is
//! an offline step against the matching unstripped build.
//!
//! Why not `{Backtrace:?}`: on a stripped binary its formatter keeps only
//! frames that have a symbol name, so the whole capture renders `Backtrace []`
//! — measured on four real crash bundles (2026-10-27 ×2, 2026-11-01 ×2), all
//! with empty `crash.txt`, `samples.jsonl`, `threads.txt` and `traces.log`.
//! Taking the frame addresses ourselves keeps every frame, and the bundle now
//! carries the sample ring, the per-thread table, the log ring and the session
//! id through the same writer the alert face uses.
//!
//! The hook NEVER replaces the default behavior: the previous hook runs
//! after the capture, so the terminal-restore-on-unwind discipline
//! (contract 050) is untouched.

use std::path::PathBuf;

use crate::DiagShare;
use crate::hot_stack::{self, CapturedStack};
use crate::incident::IncidentWriter;

/// The panic's message and location, for the crash record's head.
fn panic_head(info: &std::panic::PanicHookInfo<'_>) -> (String, String) {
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
    (message, location)
}

/// The panicking thread's stack, in the same coordinate system alerts use.
///
/// When the capture handler is armed the signal round-trip is preferred (it
/// records exactly the frames the hot-thread path records). The `backtrace`
/// crate is the fallback for a process that never armed it (a panic during
/// early startup): it still yields instruction pointers, which
/// [`CapturedStack`] renders as `module+0xoffset`.
fn panic_stack() -> CapturedStack {
    if hot_stack::is_armed()
        && let Some(target) = hot_stack::current_target()
        && let Some(stack) = hot_stack::capture(target)
    {
        return stack;
    }
    let mut frames = Vec::new();
    backtrace::trace(|frame| {
        frames.push(frame.ip() as usize);
        true
    });
    CapturedStack::new(frames, false)
}

/// Renders the full crash record: panic facts, thread, and the address-level
/// stack.
fn crash_record(info: &std::panic::PanicHookInfo<'_>) -> String {
    let (message, location) = panic_head(info);
    let stack = panic_stack();
    format!(
        "panic: {message}\nlocation: {location}\nthread: {}\n\n{}",
        std::thread::current().name().unwrap_or("<unnamed>"),
        stack.render("backtrace (innermost first; module+0xoffset, symbolize offline):"),
    )
}

/// The capture half, split from hook installation so tests drive it without
/// touching process-global panic state.
fn capture(info: &std::panic::PanicHookInfo<'_>, incidents_root: &std::path::Path, keep: usize) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let crash = crash_record(info);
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
///
/// This variant writes the crash file only (early startup, or a caller with no
/// diagnostics assembly). IO failures inside the hook are swallowed (a dying
/// process must not double-panic on a full disk).
pub fn install_panic_hook(incidents_root: PathBuf, keep: usize) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        capture(info, &incidents_root, keep);
        previous(info);
    }));
}

/// Installs the crash-capture hook with access to the live diagnostics face, so
/// the panic bundle carries the sample ring, the thread table, the log ring and
/// the session id — the three sidecars that were 0 bytes in every historical
/// panic bundle.
///
/// Must be called AFTER the sampler has spawned: the share is what the sampler
/// fills.
pub fn install_panic_hook_with_share(share: DiagShare) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let crash = crash_record(info);
            let _ = crate::incident::write_bundle(&share.shared, "panic", None, Some(&crash));
        }));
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
            std::env::temp_dir().join(format!("shadow-debug-test-panic-{}", std::process::id()));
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
        assert!(
            crash.contains("+0x"),
            "frames are module-relative coordinates, not `Backtrace []`: {crash}"
        );
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn test_panic_hook_chains_previous() {
        let _guard = HOOK_TEST_MUTEX.lock();
        let temp =
            std::env::temp_dir().join(format!("shadow-debug-test-chain-{}", std::process::id()));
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
