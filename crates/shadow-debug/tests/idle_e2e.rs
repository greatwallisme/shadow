//! The negative twin of `spin_e2e` (REQ-SHADOW-047-DIAG): an idle process
//! must produce samples and ZERO alerts. Its own test binary on purpose —
//! sampling is process-wide, so a burner thread in a sibling test of the
//! same binary would (correctly) be observed and break the idle premise.

use std::time::Duration;

use shadow_debug::DiagConfig;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_live_idle_stays_quiet() {
    // The negative twin: an idle process sampled for 2s at a 100ms cadence
    // must produce samples and ZERO alerts — the observer must not cry wolf.
    let home = std::env::temp_dir().join(format!("shadow-debug-e2e-idle-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let config = DiagConfig::new(true, 100, 50_000, 1, 10_000, 60_000, 5, 1, home.clone());
    let handle = shadow_debug::spawn(
        config,
        std::sync::Arc::new(std::sync::RwLock::new(None)),
        None,
        |_alert| {},
    )
    .expect("diagnostics spawn");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(handle.snapshot().is_some(), "the sampler produced samples");
    assert_eq!(
        handle.alert_count(),
        0,
        "idle produces no alerts: {:?}",
        handle.alerts()
    );
    drop(handle);
    let _ = std::fs::remove_dir_all(&home);
}
