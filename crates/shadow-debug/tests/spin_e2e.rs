//! End-to-end reproduction of the field fault (REQ-SHADOW-047-DIAG): a
//! thread burning one core while the event stream makes no progress must
//! be detected as `spin_suspected` by the LIVE sampler task, attributed to
//! the burning thread by name, and leave an incident bundle whose thread
//! table names it — the exact localization the user could not get before.

// The whole file is a single `cfg(target_os = "linux")` test (it reads
// /proc and signals a burner thread), so every import below is linux-only.
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::time::Duration;

#[cfg(target_os = "linux")]
use shadow_debug::{AlertRecord, DiagConfig};
#[cfg(target_os = "linux")]
use shadow_protocol::event::RESOURCE_ALERT_SPIN_SUSPECTED;

/// The burner publishes its own kernel tid here (a process-wide atomic, not a
/// `thread_local`: the test thread reads it, and a thread_local set on the
/// burner is invisible to every other thread).
#[cfg(target_os = "linux")]
static BURNER_TID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_live_spin_detected_and_attributed() {
    let home = std::env::temp_dir().join(format!("shadow-debug-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    // 100ms cadence, 1s stall window, threshold half a core: the burner
    // pins ~one full core, far above it.
    let config = DiagConfig::new(true, 100, 50_000, 1, 10_000, 60_000, 5, 1, home.clone());
    let (tx, rx) = std::sync::mpsc::channel::<AlertRecord>();
    let handle = shadow_debug::spawn(
        config,
        std::sync::Arc::new(std::sync::RwLock::new(Some("e2e".to_owned()))),
        None,
        move |alert| {
            let _ = tx.send(alert.clone());
        },
    )
    .expect("diagnostics spawn");

    let stop = Arc::new(AtomicBool::new(false));
    let burner_stop = Arc::clone(&stop);
    let burner = std::thread::Builder::new()
        .name("spin-burner".to_owned())
        .spawn(move || {
            // SAFETY: gettid takes no arguments and reports this thread's own
            // kernel id.
            let own = unsafe { libc::syscall(libc::SYS_gettid) } as u64;
            BURNER_TID.store(own, Ordering::SeqCst);
            let mut x: u64 = 0;
            while !burner_stop.load(Ordering::Relaxed) {
                x = std::hint::black_box(x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1));
            }
            x
        })
        .expect("burner spawns");

    // No event heartbeat is bumped: the stream is stagnant by construction.
    let alert = tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if let Ok(alert) = rx.recv_timeout(Duration::from_millis(200))
                && alert.alert == RESOURCE_ALERT_SPIN_SUSPECTED
            {
                return Some(alert);
            }
        }
        None
    })
    .await
    .expect("waiter joins");
    stop.store(true, Ordering::Relaxed);
    let _ = burner.join();

    let alert = alert.expect("spin_suspected fires within 10s");
    assert_eq!(
        alert.hot_thread.as_deref(),
        Some("spin-burner"),
        "the burning thread is named: {alert:?}"
    );
    assert!(
        alert.cpu_milli_pct.is_some_and(|cpu| cpu >= 50_000),
        "the reading is over threshold: {alert:?}"
    );

    // The incident bundle names the burner in its thread table.
    let incidents = home.join("incidents");
    let bundle = std::fs::read_dir(&incidents)
        .expect("incidents dir")
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains("spin_suspected")
        })
        .expect("a spin bundle was written");
    let threads = std::fs::read_to_string(bundle.path().join("threads.txt")).expect("thread table");
    assert!(threads.contains("spin-burner"), "{threads}");

    // The CODE-attribution half: `spawn()` armed the capture handler, so the
    // alert carries the burner's stack and the bundle renders it as
    // module-relative coordinates.
    let stack = alert
        .hot_stack
        .as_ref()
        .expect("a spin alert carries the hot thread's captured stack");
    assert!(
        !stack.frames.is_empty(),
        "the burner was running, so its stack has frames: {stack:?}"
    );
    // `handler_tid` is the PROCESS's burner tid — evidence the signal reached
    // the thread the alert named, not merely that some handler ran.
    let burner_tid = stack
        .handler_tid
        .expect("the unix capture reports which thread its handler ran on");
    let named_tid = BURNER_TID.load(Ordering::SeqCst);
    assert_ne!(named_tid, 0, "the burner published its tid");
    assert_eq!(
        burner_tid, named_tid,
        "the captured stack belongs to the thread the alert named"
    );
    let crash = std::fs::read_to_string(bundle.path().join("crash.txt")).expect("crash record");
    assert!(
        crash.contains("hot thread stack"),
        "the bundle must carry the captured stack block: {crash}"
    );
    assert!(
        crash.contains("+0x"),
        "every frame is a module-relative coordinate, not a bare runtime address: {crash}"
    );
    // And the offline symbolizer must be able to read that block back.
    let coordinates = shadow_debug::symbolize::parse_coordinates(&crash);
    assert_eq!(
        coordinates.len(),
        stack.frames.len(),
        "the rendered block round-trips through the symbolizer's parser"
    );
    assert!(handle.alert_count() >= 1);
    drop(handle);
    let _ = std::fs::remove_dir_all(&home);
}
