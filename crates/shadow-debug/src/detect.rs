//! The detector: threshold rules over the sample window. Four alert kinds
//! (the `RESOURCE_ALERT_*` vocabulary): `spin_suspected` (single core hot
//! AND the event-stream heartbeat stagnant), `cpu_sustained` (the windowed
//! average past the threshold, whether or not events flow), `memory_growth`
//! (RSS slope over the window past budget), `loop_lag` (the sampler's own
//! wake lag). Each kind carries a re-arm state so a sustained condition fires
//! once, not every tick.

use chrono::{DateTime, Utc};
use shadow_protocol::event::{
    RESOURCE_ALERT_CPU_SUSTAINED, RESOURCE_ALERT_LOOP_LAG, RESOURCE_ALERT_MEMORY_GROWTH,
    RESOURCE_ALERT_SPIN_SUSPECTED,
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

/// The memory-growth episode (2026-10-21 hysteresis): a fired episode stays
/// open across short slope dips, re-fires only past a further growth step,
/// and closes only after a full calm slope window.
#[derive(Debug, Default, Clone, Copy)]
struct GrowthEpisode {
    /// RSS at the last fire; `None` while no episode is open.
    fired_at_rss: Option<u64>,
    /// When the slope first went calm inside an open episode.
    calm_since: Option<DateTime<Utc>>,
}

/// The threshold detector. Pure over the sample window — time and heartbeat
/// come in as parameters, so tests drive synthetic sequences.
#[derive(Debug)]
pub struct Detector {
    stall_cpu_milli_pct: u32,
    stall_secs: u64,
    rss_growth_bytes_per_min: u64,
    loop_lag_ms: u64,
    cpu_sustained_secs: u64,
    spin: Episode,
    memory: GrowthEpisode,
    lag: Episode,
    sustained: Episode,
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
            cpu_sustained_secs: config.cpu_sustained_secs,
            spin: Episode::default(),
            memory: GrowthEpisode::default(),
            lag: Episode::default(),
            sustained: Episode::default(),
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
        // A spin is the stronger diagnosis of the same hot core: while its
        // episode is open the sustained rule stays quiet.
        let spinning = self.spin.since.is_some();
        if let Some(alert) = self.check_cpu_sustained(window, now, spinning) {
            fired.push(alert);
        }
        self.alert_window = !fired.is_empty() || self.alert_window && self.any_episode_open();
        fired
    }

    fn any_episode_open(&self) -> bool {
        self.spin.since.is_some()
            || self.memory.fired_at_rss.is_some()
            || self.lag.since.is_some()
            || self.sustained.since.is_some()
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
                watcher_phase: crate::watcher_phase(),
                hot_stack: crate::capture_hot_stack(latest),
                at: now,
            });
        }
        self.spin = Episode::default();
        None
    }

    /// memory_growth: the RSS slope across the window exceeds the per-minute
    /// budget (scaled to the actual window span). Hysteresis (2026-10-21):
    /// once fired, the episode re-fires only after RSS grows a further
    /// [`GROWTH_REFIRE_WINDOWS`] budgets past the last fire, and closes only
    /// after a full calm slope window — a slope that dips for a few samples
    /// no longer re-arms it (the field report wrote 20 bundles for one
    /// climb). The alert carries the CPU reading and hot thread too.
    fn check_memory(
        &mut self,
        window: &[MetricsSampleRecord],
        now: DateTime<Utc>,
    ) -> Option<AlertRecord> {
        let slope_window = tail_span(window, 60);
        let (Some(oldest), Some(latest)) = (slope_window.first(), slope_window.last()) else {
            self.memory = GrowthEpisode::default();
            return None;
        };
        let secs = span_secs(slope_window).max(1);
        // Baseline gate (2026-10-23): the slope needs a window long enough for
        // a rate to MEAN anything. Without it the rule fired on process
        // start-up — measured: 2 s uptime, 34 MB RSS, `memory_growth` alert —
        // because two adjacent samples and `max(1)` turn normal warm-up
        // allocator churn into "hundreds of MB per minute". A slope over fewer
        // than `MIN_GROWTH_WINDOW_SECS` is not evidence of growth.
        if secs < MIN_GROWTH_WINDOW_SECS {
            return None;
        }
        let growing = latest.rss_bytes > oldest.rss_bytes
            && (latest.rss_bytes - oldest.rss_bytes) * 60 / secs > self.rss_growth_bytes_per_min;
        let step = self
            .rss_growth_bytes_per_min
            .saturating_mul(GROWTH_REFIRE_WINDOWS);
        match self.memory.fired_at_rss {
            None if growing => {}
            None => return None,
            Some(fired_at) if growing => {
                self.memory.calm_since = None;
                if latest.rss_bytes < fired_at.saturating_add(step) {
                    return None;
                }
            }
            Some(_) => {
                let calm_since = *self.memory.calm_since.get_or_insert(now);
                if (now - calm_since).num_seconds() >= 60 {
                    self.memory = GrowthEpisode::default();
                }
                return None;
            }
        }
        self.memory = GrowthEpisode {
            fired_at_rss: Some(latest.rss_bytes),
            calm_since: None,
        };
        Some(AlertRecord {
            alert: RESOURCE_ALERT_MEMORY_GROWTH,
            cpu_milli_pct: Some(latest.cpu_milli_pct),
            rss_bytes: Some(latest.rss_bytes),
            duration_ms: span_ms(slope_window),
            hot_thread: latest.hot_threads.first().map(|thread| thread.name.clone()),
            watcher_phase: crate::watcher_phase(),
            hot_stack: crate::capture_hot_stack(latest),
            at: now,
        })
    }

    /// cpu_sustained: the process CPU averaged over the trailing
    /// `cpu_sustained_secs` window sits at/above the threshold — no
    /// stagnation requirement (2026-10-21). The window must be covered by
    /// samples, so a short burst at startup cannot fire it.
    ///
    /// Coverage is measured in MILLISECONDS (2026-10-22 field fix). The
    /// former whole-second comparison (`span_secs >= cpu_sustained_secs`)
    /// made the rule unfirable in production: the slice starts at the first
    /// sample at/after the cutoff, and a real `Utc::now()` sequence carries
    /// arbitrary sub-second scheduler delay, so that sample always sits after
    /// the cutoff and the truncated span read one second short (29 < 30) on
    /// every tick. A 400-run probe over independently jittered hot rings
    /// fired 0 times.
    ///
    /// The fix belongs in [`tail_span`], which now keeps the sample that
    /// straddles the cutoff: the slice then spans the whole window by
    /// construction, and the millisecond comparison needs no fudge factor.
    fn check_cpu_sustained(
        &mut self,
        window: &[MetricsSampleRecord],
        now: DateTime<Utc>,
        spinning: bool,
    ) -> Option<AlertRecord> {
        let span = tail_span(window, self.cpu_sustained_secs);
        let required_ms = self.cpu_sustained_secs.saturating_mul(1000);
        let covered = span_ms(span) >= required_ms;
        let average = if span.is_empty() {
            0
        } else {
            span.iter()
                .map(|sample| u64::from(sample.cpu_milli_pct))
                .sum::<u64>()
                / span.len() as u64
        };
        if !covered || average < u64::from(self.stall_cpu_milli_pct) {
            self.sustained = Episode::default();
            return None;
        }
        let episode = &mut self.sustained;
        episode.since.get_or_insert(now);
        if episode.fired || spinning {
            return None;
        }
        episode.fired = true;
        let latest = span.last()?;
        Some(AlertRecord {
            alert: RESOURCE_ALERT_CPU_SUSTAINED,
            cpu_milli_pct: Some(u32::try_from(average).unwrap_or(u32::MAX)),
            rss_bytes: Some(latest.rss_bytes),
            duration_ms: span_ms(span),
            hot_thread: latest.hot_threads.first().map(|thread| thread.name.clone()),
            watcher_phase: crate::watcher_phase(),
            hot_stack: crate::capture_hot_stack(latest),
            at: now,
        })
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
                    watcher_phase: crate::watcher_phase(),
                    hot_stack: None,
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

/// How many per-minute growth budgets RSS must climb past the last
/// memory-growth fire before the same episode fires again.
const GROWTH_REFIRE_WINDOWS: u64 = 2;

/// The minimum covered span before a memory slope is trusted.
///
/// 30 s is three times the sampling cadence's worth of drift and long enough
/// that process warm-up (allocator arena setup, first-request buffers) has
/// settled. Below it, two samples can differ by megabytes for reasons that have
/// nothing to do with a leak.
const MIN_GROWTH_WINDOW_SECS: u64 = 30;

/// The trailing slice covering the last `secs`, by record timestamps.
///
/// The slice starts one sample BEFORE the cutoff when one exists (2026-10-22
/// field fix). Starting at the first sample at/after the cutoff looks
/// equivalent but is not: a real `Utc::now()` cadence carries arbitrary
/// sub-second scheduler delay, so that sample always lands strictly after
/// the cutoff and the slice spans slightly LESS than `secs` — which made a
/// coverage gate of `span >= secs` unsatisfiable on every tick (see
/// [`Detector::check_cpu_sustained`]). Including the straddling sample makes
/// the slice cover the window by construction. Every caller measures
/// coverage, a slope or a run length over the slice, so one extra leading
/// observation is inside their meaning — and dropping it would be the one
/// loss of information that cannot be recovered.
fn tail_span(window: &[MetricsSampleRecord], secs: u64) -> &[MetricsSampleRecord] {
    let Some(latest) = window.last() else {
        return &[];
    };
    let cutoff = latest.ts - chrono::Duration::seconds(i64::try_from(secs).unwrap_or(i64::MAX));
    let start = window
        .iter()
        .position(|sample| sample.ts >= cutoff)
        .unwrap_or(0)
        .saturating_sub(1);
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
                tid: Some(7),
                cpu_milli_pct,
            }],
            thread_roles: None,
            memory: None,
            watcher: None,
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
    fn test_memory_growth_needs_minimum_window() {
        // Baseline gate (2026-10-23): a slope shorter than
        // MIN_GROWTH_WINDOW_SECS is not evidence of growth. The pre-fix rule
        // fired at 2 s uptime / 34 MB RSS because two adjacent samples plus
        // `max(1)` turned warm-up allocator churn into "hundreds of MB/min".
        let mut detector = Detector::new(&config());
        // Two samples 5 s apart, RSS climbing fast enough that the naive
        // slope would clear the budget — but the span is below the window.
        let window = vec![
            sample(0, 100, 34_000_000, Some(1)),
            sample(5, 100, 74_000_000, Some(1)),
        ];
        let now = window.last().expect("window").ts;
        let alerts = detector.evaluate(&window, 10, now);
        assert!(
            alerts.is_empty(),
            "a sub-window slope must not alert: {alerts:?}"
        );

        // The same growth over a long-enough span DOES alert, so the test
        // proves the threshold rather than pinning "never alerts".
        let mut detector = Detector::new(&config());
        let long: Vec<_> = (0..=60)
            .map(|i| {
                sample(
                    i,
                    100,
                    100_000_000 + u64::try_from(i).unwrap_or(0) * 1_666_666,
                    Some(1),
                )
            })
            .collect();
        let now = long.last().expect("window").ts;
        let alerts = detector.evaluate(&long, 10, now);
        assert_eq!(
            alerts.len(),
            1,
            "the same slope over a full window alerts: {alerts:?}"
        );
        assert_eq!(alerts[0].alert, RESOURCE_ALERT_MEMORY_GROWTH);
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
    fn test_detector_cpu_sustained_while_progressing() {
        // 2026-10-21 field report: a turn burned 40-100% of a core for
        // minutes WHILE events kept flowing — the spin rule (hot AND
        // stagnant) never fired. The sustained rule needs no stagnation:
        // a trailing-window average over the threshold fires once, with the
        // reading and the hot thread.
        let mut detector = Detector::new(&config());
        let window: Vec<_> = (0..=30)
            .map(|i| sample(i, if i % 5 == 0 { 20_000 } else { 70_000 }, 1000, Some(1)))
            .collect();
        let now = window.last().expect("window").ts;
        let alerts = detector.evaluate(&window, 5, now);
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        let alert = &alerts[0];
        assert_eq!(alert.alert, RESOURCE_ALERT_CPU_SUSTAINED);
        assert!(alert.cpu_milli_pct.is_some_and(|cpu| cpu >= 50_000));
        assert_eq!(alert.hot_thread.as_deref(), Some("hot-worker"));
        assert!(alert.duration_ms >= 30_000);
        assert!(
            detector.evaluate(&window, 5, now).is_empty(),
            "a sustained episode fires once"
        );
    }

    #[test]
    fn test_cpu_sustained_fires_on_non_periodic_timestamps() {
        // 2026-10-22 field fix (review_tmp #1): the `covered` gate used to
        // compare WHOLE seconds, so a real `Utc::now()` cadence — whose
        // sub-second delay is arbitrary, never periodic — always read one
        // second short and the rule never fired in production (measured:
        // 0 fires over 400 independently jittered hot rings).
        //
        // The fixture below is deliberately NOT periodic, unlike `jittered`
        // whose `37 * (i % 3)` period divides 30 and therefore places a
        // sample exactly on the cutoff — the accident that kept the older
        // test green while the feature was inert.
        let mut fired = 0;
        let mut seed: u64 = 0x5eed;
        for _ in 0..64 {
            let config = config();
            let mut ring = crate::ring::SampleRing::new(config.ring_samples);
            for index in 0..90i64 {
                // A cheap LCG stands in for the scheduler: a different
                // sub-second offset on every sample, with no repeating
                // period to align on.
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let delay_ns = i64::try_from((seed >> 33) % 1_000_000_000).expect("fits in i64");
                let mut record = sample(0, 99_000, 1000, Some(1));
                record.ts += Duration::seconds(index) + Duration::nanoseconds(delay_ns);
                ring.push(record);
            }
            let window = ring.window(Duration::seconds(
                i64::try_from(config.detect_window_secs()).expect("fits"),
            ));
            let now = window.last().expect("window").ts;
            let mut detector = Detector::new(&config);
            if detector
                .evaluate(&window, 5, now)
                .iter()
                .any(|alert| alert.alert == RESOURCE_ALERT_CPU_SUSTAINED)
            {
                fired += 1;
            }
        }
        assert_eq!(fired, 64, "every fully hot non-periodic run must fire");
    }

    #[test]
    fn test_cpu_sustained_still_ignores_a_short_window() {
        // The gap tolerance must not become a free pass: a hot run clearly
        // shorter than the rule's span still has to stay quiet (the "short
        // burst at startup" guard the coverage gate exists for).
        let config = config();
        let mut ring = crate::ring::SampleRing::new(config.ring_samples);
        // 20 samples at a 1s cadence = a 19s run, well under 30s.
        for index in 0..20 {
            ring.push(sample(index, 99_000, 1000, Some(1)));
        }
        let window = ring.window(Duration::seconds(200));
        let now = window.last().expect("window").ts;
        let mut detector = Detector::new(&config);
        assert!(
            detector
                .evaluate(&window, 5, now)
                .iter()
                .all(|alert| alert.alert != RESOURCE_ALERT_CPU_SUSTAINED),
            "a 19s hot run must not satisfy a 30s window"
        );
    }

    #[test]
    fn test_cpu_sustained_beyond_60s_fires_through_sampler_window() {
        // review_tmp #1: `cpu_sustained_secs = 120` is accepted config, but
        // the sampler used to hand the detector only max(stall_secs, 60)s,
        // so the `covered` gate could never pass. Drive the real ring and
        // the sampler's window span with a jittered 1s cadence pinned hot.
        let config = config().with_cpu_sustained_secs(120);
        assert!(config.detect_window_secs() >= 120);
        let mut ring = crate::ring::SampleRing::new(config.ring_samples);
        for index in 0..200 {
            ring.push(jittered(index, 99_000));
        }
        let window = ring.window(Duration::seconds(
            i64::try_from(config.detect_window_secs()).expect("fits"),
        ));
        let now = window.last().expect("window").ts;
        let mut detector = Detector::new(&config);
        let alerts = detector.evaluate(&window, 5, now);
        assert!(
            alerts
                .iter()
                .any(|alert| alert.alert == RESOURCE_ALERT_CPU_SUSTAINED),
            "{alerts:?}"
        );
    }

    #[test]
    fn test_detector_cpu_sustained_ignores_short_bursts() {
        // Short bursts are expected (a big render, a parse): a window whose
        // AVERAGE stays under the threshold never fires.
        let mut detector = Detector::new(&config());
        let window: Vec<_> = (0..=30)
            .map(|i| sample(i, if i < 8 { 100_000 } else { 2_000 }, 1000, Some(1)))
            .collect();
        let now = window.last().expect("window").ts;
        assert!(detector.evaluate(&window, 5, now).is_empty());
    }

    #[test]
    fn test_detector_memory_alert_carries_cpu_and_hysteresis() {
        // The memory alert carries the CPU reading and the hot thread, and a
        // slope that dips under budget for a moment does NOT re-arm the
        // episode (the field report: 20 bundles for one growth episode):
        // only a growth step past the last fire, or a full calm window,
        // fires again.
        let mut detector = Detector::new(&config());
        let mib = 1024 * 1024;
        let grow = |from: i64, base: u64| -> Vec<MetricsSampleRecord> {
            (from..=from + 60)
                .map(|i| {
                    sample(
                        i,
                        45_000,
                        base + u64::try_from(i - from).unwrap_or(0) * 2 * mib,
                        Some(1),
                    )
                })
                .collect()
        };
        let first = grow(0, 100 * mib);
        let now = first.last().expect("window").ts;
        let alerts = detector.evaluate(&first, 5, now);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].alert, RESOURCE_ALERT_MEMORY_GROWTH);
        assert_eq!(alerts[0].cpu_milli_pct, Some(45_000));
        assert_eq!(alerts[0].hot_thread.as_deref(), Some("hot-worker"));
        // A flat window of a few samples (slope under budget) …
        let flat: Vec<_> = (61..=70)
            .map(|i| sample(i, 45_000, 220 * mib, Some(1)))
            .collect();
        let now = flat.last().expect("window").ts;
        assert!(detector.evaluate(&flat, 5, now).is_empty());
        // … then a little more growth: still the same episode, no refire.
        let small = grow(71, 220 * mib).into_iter().take(10).collect::<Vec<_>>();
        let now = small.last().expect("window").ts;
        assert!(
            detector.evaluate(&small, 5, now).is_empty(),
            "a brief dip does not re-arm the growth episode"
        );
        // A further growth step past the re-fire step fires again.
        let big = grow(81, 400 * mib);
        let now = big.last().expect("window").ts;
        let alerts = detector.evaluate(&big, 5, now);
        assert_eq!(alerts.len(), 1, "a new growth step re-fires: {alerts:?}");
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
