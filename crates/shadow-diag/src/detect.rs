//! The detector: threshold rules over the sample window. Three alert kinds
//! (the `RESOURCE_ALERT_*` vocabulary): `spin_suspected` (single core hot
//! AND the event-stream heartbeat stagnant), `memory_growth` (RSS slope over
//! the window past budget), `loop_lag` (the sampler's own wake lag). Each
//! kind carries a re-arm state so a sustained condition fires once, not
//! every tick.

use chrono::{DateTime, Utc};
use shadow_protocol::event::{
    RESOURCE_ALERT_LOOP_LAG, RESOURCE_ALERT_MEMORY_GROWTH, RESOURCE_ALERT_SPIN_SUSPECTED,
};
use shadow_protocol::metrics_log::MetricsSampleRecord;

use crate::{AlertRecord, DiagConfig};

/// The per-kind episode state: when the condition started and whether the
/// alert already fired for the episode.
#[derive(Debug, Default, Clone, Copy)]
struct Episode {
    since: Option<DateTime<Utc>>,
    fired: bool,
}

/// The threshold detector. Pure over the sample window — time and heartbeat
/// come in as parameters, so tests drive synthetic sequences.
#[derive(Debug)]
pub struct Detector {
    stall_cpu_milli_pct: u32,
    stall_secs: u64,
    rss_growth_bytes_per_min: u64,
    loop_lag_ms: u64,
    spin: Episode,
    memory: Episode,
    lag: Episode,
    /// The last evaluation time the event heartbeat advanced: the anchor
    /// that turns per-tick deltas into run-wide stagnation.
    last_progress: Option<DateTime<Utc>>,
    /// Set once any alert fired and cleared after a full window without
    /// one — drives the metrics writer's alert-window flush cadence.
    alert_window: bool,
}

impl Detector {
    /// Creates a detector from the diagnostics config.
    #[must_use]
    pub fn new(config: &DiagConfig) -> Self {
        Self {
            stall_cpu_milli_pct: config.stall_cpu_milli_pct,
            stall_secs: config.stall_secs,
            rss_growth_bytes_per_min: config.rss_growth_mb_per_min * 1024 * 1024,
            loop_lag_ms: config.loop_lag_ms,
            spin: Episode::default(),
            memory: Episode::default(),
            lag: Episode::default(),
            last_progress: None,
            alert_window: false,
        }
    }

    /// Whether the alert window (post-fire observation) is active.
    #[must_use]
    pub fn alert_window_active(&self) -> bool {
        self.alert_window
    }

    /// Evaluates the window (samples oldest-first, covering at least
    /// `stall_secs` when available) plus the heartbeat delta since the
    /// previous evaluation. Returns every newly-fired alert.
    pub fn evaluate(
        &mut self,
        window: &[MetricsSampleRecord],
        heartbeat_delta: u64,
        now: DateTime<Utc>,
    ) -> Vec<AlertRecord> {
        let mut fired = Vec::new();
        if let Some(alert) = self.check_spin(window, heartbeat_delta, now) {
            fired.push(alert);
        }
        if let Some(alert) = self.check_memory(window, now) {
            fired.push(alert);
        }
        if let Some(alert) = self.check_loop_lag(window, now) {
            fired.push(alert);
        }
        self.alert_window = !fired.is_empty() || self.alert_window && self.any_episode_open();
        fired
    }

    fn any_episode_open(&self) -> bool {
        self.spin.since.is_some() || self.memory.since.is_some() || self.lag.since.is_some()
    }

    /// spin_suspected: every sample in the stall window sits at/above the
    /// CPU threshold AND the heartbeat made no progress across it.
    fn check_spin(
        &mut self,
        window: &[MetricsSampleRecord],
        heartbeat_delta: u64,
        now: DateTime<Utc>,
    ) -> Option<AlertRecord> {
        // Progress is tracked ACROSS evaluations: the heartbeat delta only
        // covers the interval since the previous tick, so stagnation over a
        // multi-second run is "no progress since `last_progress`".
        if heartbeat_delta > 0 {
            self.last_progress = Some(now);
        }
        let latest = window.last()?;
        // The trailing hot run: walk back while every sample is over the
        // threshold. Its first sample's timestamp starts the run.
        let run_start = window
            .iter()
            .rev()
            .take_while(|sample| sample.cpu_milli_pct >= self.stall_cpu_milli_pct)
            .last()
            .map(|sample| sample.ts);
        // The stagnant spin starts at the LATER of the hot run's start and
        // the last observed progress. Measured in milliseconds: whole-second
        // truncation made a jittered 1s cadence never reach `stall_secs`.
        let stagnant_since = match (run_start, self.last_progress) {
            (Some(start), Some(progress)) => Some(start.max(progress)),
            (start, None) => start,
            (None, Some(_)) => None,
        };
        let stagnant_ms = stagnant_since.map_or(0, |since| {
            u64::try_from((latest.ts - since).num_milliseconds()).unwrap_or(0)
        });
        if stagnant_since.is_some() && stagnant_ms >= self.stall_secs.saturating_mul(1000) {
            let episode = &mut self.spin;
            episode.since.get_or_insert(now);
            if episode.fired {
                return None;
            }
            episode.fired = true;
            return Some(AlertRecord {
                alert: RESOURCE_ALERT_SPIN_SUSPECTED,
                cpu_milli_pct: Some(latest.cpu_milli_pct),
                rss_bytes: Some(latest.rss_bytes),
                duration_ms: stagnant_ms,
                hot_thread: latest.hot_threads.first().map(|thread| thread.name.clone()),
                at: now,
            });
        }
        self.spin = Episode::default();
        None
    }

    /// memory_growth: the RSS slope across the window exceeds the per-minute
    /// budget (scaled to the actual window span).
    fn check_memory(
        &mut self,
        window: &[MetricsSampleRecord],
        now: DateTime<Utc>,
    ) -> Option<AlertRecord> {
        let slope_window = tail_span(window, 60);
        let (Some(oldest), Some(latest)) = (slope_window.first(), slope_window.last()) else {
            self.memory = Episode::default();
            return None;
        };
        let secs = span_secs(slope_window).max(1);
        let growing = latest.rss_bytes > oldest.rss_bytes
            && (latest.rss_bytes - oldest.rss_bytes) * 60 / secs > self.rss_growth_bytes_per_min;
        if growing {
            let episode = &mut self.memory;
            episode.since.get_or_insert(now);
            if episode.fired {
                return None;
            }
            episode.fired = true;
            return Some(AlertRecord {
                alert: RESOURCE_ALERT_MEMORY_GROWTH,
                cpu_milli_pct: None,
                rss_bytes: Some(latest.rss_bytes),
                duration_ms: span_ms(slope_window),
                hot_thread: None,
                at: now,
            });
        }
        self.memory = Episode::default();
        None
    }

    /// loop_lag: the latest wake-lag probe exceeds the threshold.
    fn check_loop_lag(
        &mut self,
        window: &[MetricsSampleRecord],
        now: DateTime<Utc>,
    ) -> Option<AlertRecord> {
        let latest_lag = window.last().and_then(|sample| sample.loop_lag_ms);
        match latest_lag {
            Some(lag) if lag >= self.loop_lag_ms => {
                let episode = &mut self.lag;
                episode.since.get_or_insert(now);
                if episode.fired {
                    return None;
                }
                episode.fired = true;
                let latest = window.last()?;
                Some(AlertRecord {
                    alert: RESOURCE_ALERT_LOOP_LAG,
                    cpu_milli_pct: Some(latest.cpu_milli_pct),
                    rss_bytes: Some(latest.rss_bytes),
                    duration_ms: lag,
                    hot_thread: None,
                    at: now,
                })
            }
            _ => {
                self.lag = Episode::default();
                None
            }
        }
    }
}

/// The trailing slice covering the last `secs`, by record timestamps.
fn tail_span(window: &[MetricsSampleRecord], secs: u64) -> &[MetricsSampleRecord] {
    let Some(latest) = window.last() else {
        return &[];
    };
    let cutoff = latest.ts - chrono::Duration::seconds(i64::try_from(secs).unwrap_or(i64::MAX));
    let start = window
        .iter()
        .position(|sample| sample.ts >= cutoff)
        .unwrap_or(0);
    &window[start..]
}

/// The window's covered span in whole seconds (0 for a single sample).
fn span_secs(window: &[MetricsSampleRecord]) -> u64 {
    let (Some(first), Some(last)) = (window.first(), window.last()) else {
        return 0;
    };
    u64::try_from((last.ts - first.ts).num_seconds()).unwrap_or(0)
}

/// The window's covered span in milliseconds.
fn span_ms(window: &[MetricsSampleRecord]) -> u64 {
    let (Some(first), Some(last)) = (window.first(), window.last()) else {
        return 0;
    };
    u64::try_from((last.ts - first.ts).num_milliseconds()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn config() -> DiagConfig {
        DiagConfig::new(
            true,
            1000,
            50_000,
            10,
            50,
            500,
            20,
            7,
            std::path::PathBuf::from("/tmp"),
        )
    }

    fn sample(
        offset_secs: i64,
        cpu_milli_pct: u32,
        rss_bytes: u64,
        lag: Option<u64>,
    ) -> MetricsSampleRecord {
        MetricsSampleRecord {
            ts: DateTime::from_timestamp(1_700_000_000, 0).expect("epoch")
                + Duration::seconds(offset_secs),
            rss_bytes,
            vms_bytes: 0,
            cpu_milli_pct,
            threads: 1,
            fds: None,
            loop_lag_ms: lag,
            hot_threads: vec![shadow_protocol::metrics_log::HotThreadSample {
                name: "hot-worker".to_owned(),
                cpu_milli_pct,
            }],
        }
    }

    #[test]
    fn test_detector_spin_suspected() {
        // 12 samples over 11s all hot, heartbeat flat: fires once with the
        // hot thread attributed; a second evaluation does not refire.
        let mut detector = Detector::new(&config());
        let window: Vec<_> = (0..12).map(|i| sample(i, 99_000, 1000, Some(1))).collect();
        let now = window.last().expect("window").ts;
        let alerts = detector.evaluate(&window, 0, now);
        assert_eq!(alerts.len(), 1);
        let alert = &alerts[0];
        assert_eq!(alert.alert, RESOURCE_ALERT_SPIN_SUSPECTED);
        assert_eq!(alert.hot_thread.as_deref(), Some("hot-worker"));
        assert_eq!(alert.cpu_milli_pct, Some(99_000));
        assert!(alert.duration_ms >= 10_000);
        assert!(
            detector.evaluate(&window, 0, now).is_empty(),
            "a sustained episode fires once"
        );
    }

    /// A live-shaped sample: 1s cadence with sub-second scheduling jitter
    /// (the real sampler never lands on exact second boundaries).
    fn jittered(index: i64, cpu_milli_pct: u32) -> MetricsSampleRecord {
        let mut record = sample(0, cpu_milli_pct, 1000, Some(1));
        record.ts += Duration::milliseconds(index * 1000 + 37 * (index % 3));
        record
    }

    #[test]
    fn test_detector_spin_fires_on_jittered_cadence() {
        // Regression (live e2e red, 2026-10-21): 15 hot samples on a
        // jittered 1s cadence cover >10s of sustained spin; the detector
        // must fire even though no two samples sit exactly stall_secs apart.
        let mut detector = Detector::new(&config());
        let window: Vec<_> = (0..15).map(|i| jittered(i, 99_000)).collect();
        let now = window.last().expect("window").ts;
        let alerts = detector.evaluate(&window, 0, now);
        assert_eq!(alerts.len(), 1, "a 14s jittered hot run fires");
        assert!(alerts[0].duration_ms >= 10_000, "{:?}", alerts[0]);
    }

    #[test]
    fn test_detector_spin_resets_on_progress_inside_the_run() {
        // Stagnation means no progress across the WHOLE stall window: a hot
        // run whose event stream advanced 3s ago has only 3s of stagnant
        // spin, which is under the 10s budget.
        let mut detector = Detector::new(&config());
        let window: Vec<_> = (0..15).map(|i| jittered(i, 99_000)).collect();
        let progress_at = window[11].ts;
        assert!(detector.evaluate(&window[..12], 1, progress_at).is_empty());
        let now = window.last().expect("window").ts;
        assert!(
            detector.evaluate(&window, 0, now).is_empty(),
            "only 3s stagnant since the last progress"
        );
    }

    #[test]
    fn test_detector_spin_requires_stagnant_heartbeat() {
        // Hot CPU but the heartbeat ADVANCES: honest heavy work, no alert.
        let mut detector = Detector::new(&config());
        let window: Vec<_> = (0..12).map(|i| sample(i, 99_000, 1000, Some(1))).collect();
        let now = window.last().expect("window").ts;
        assert!(detector.evaluate(&window, 5, now).is_empty());
    }

    #[test]
    fn test_detector_memory_growth() {
        // 0 -> 100 MiB over one minute: slope 100 MiB/min > 50 budget.
        let mut detector = Detector::new(&config());
        let window: Vec<_> = (0..=60)
            .map(|i| {
                sample(
                    i,
                    100,
                    100_000_000 + u64::try_from(i).unwrap_or(0) * 1_666_666,
                    Some(1),
                )
            })
            .collect();
        let now = window.last().expect("window").ts;
        let alerts = detector.evaluate(&window, 10, now);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].alert, RESOURCE_ALERT_MEMORY_GROWTH);
        assert_eq!(alerts[0].rss_bytes, Some(199_999_960));
    }

    #[test]
    fn test_detector_loop_lag() {
        let mut detector = Detector::new(&config());
        let window: Vec<_> = (0..3).map(|i| sample(i, 100, 1000, Some(2_000))).collect();
        let now = window.last().expect("window").ts;
        let alerts = detector.evaluate(&window, 10, now);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].alert, RESOURCE_ALERT_LOOP_LAG);
        assert_eq!(alerts[0].duration_ms, 2_000);
    }

    #[test]
    fn test_detector_idle_no_false_positive() {
        // The idle steady state (the budget line's own face): a calm window
        // with a heartbeat tick must fire nothing.
        let mut detector = Detector::new(&config());
        let window: Vec<_> = (0..30)
            .map(|i| sample(i, 500, 50_000_000 + i as u64 * 1024, Some(2)))
            .collect();
        let now = window.last().expect("window").ts;
        assert!(detector.evaluate(&window, 1, now).is_empty());
        assert!(!detector.alert_window_active());
    }

    #[test]
    fn test_detector_rearm_after_recovery() {
        let mut detector = Detector::new(&config());
        let hot: Vec<_> = (0..12).map(|i| sample(i, 99_000, 1000, Some(1))).collect();
        let now = hot.last().expect("window").ts;
        assert_eq!(detector.evaluate(&hot, 0, now).len(), 1);
        let calm: Vec<_> = (12..24).map(|i| sample(i, 500, 1000, Some(1))).collect();
        let now = calm.last().expect("window").ts;
        assert!(detector.evaluate(&calm, 0, now).is_empty());
        let hot_again: Vec<_> = (24..36).map(|i| sample(i, 99_000, 1000, Some(1))).collect();
        let now = hot_again.last().expect("window").ts;
        assert_eq!(
            detector.evaluate(&hot_again, 0, now).len(),
            1,
            "a recovered detector fires on the next episode"
        );
    }
}
