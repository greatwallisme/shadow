//! Bounded rings: the sample ring and the shared capacity discipline.

use std::collections::VecDeque;

use shadow_protocol::metrics_log::MetricsSampleRecord;

/// A bounded FIFO ring of samples: pushes past capacity evict the oldest.
/// The memory bound is the contract — a leaking face must never turn the
/// observer into the problem.
#[derive(Debug)]
pub struct SampleRing {
    cap: usize,
    inner: VecDeque<MetricsSampleRecord>,
}

impl SampleRing {
    /// Creates an empty ring holding at most `cap` samples.
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            // Grows on demand: reserving the full bound up front would put
            // an hour of samples on the idle heap at startup (the RSS gate
            // measures 200ms in, before the first sample exists).
            inner: VecDeque::new(),
        }
    }

    /// Pushes one sample, evicting the oldest when full.
    pub fn push(&mut self, sample: MetricsSampleRecord) {
        if self.inner.len() >= self.cap {
            self.inner.pop_front();
        }
        self.inner.push_back(sample);
    }

    /// The ring contents, oldest first.
    #[must_use]
    pub fn samples(&self) -> Vec<MetricsSampleRecord> {
        self.inner.iter().cloned().collect()
    }

    /// The samples covering the last `span` (by record timestamps), oldest
    /// first.
    #[must_use]
    pub fn window(&self, span: chrono::Duration) -> Vec<MetricsSampleRecord> {
        let Some(latest) = self.inner.back() else {
            return Vec::new();
        };
        let cutoff = latest.ts - span;
        self.inner
            .iter()
            .filter(|sample| sample.ts >= cutoff)
            .cloned()
            .collect()
    }

    /// Current depth.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Whether the ring holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};

    fn sample_at(ts: DateTime<Utc>, rss: u64) -> MetricsSampleRecord {
        MetricsSampleRecord {
            ts,
            rss_bytes: rss,
            vms_bytes: 0,
            cpu_milli_pct: 0,
            threads: 1,
            fds: None,
            loop_lag_ms: None,
            hot_threads: Vec::new(),
            thread_roles: None,
            memory: None,
            watcher: None,
        }
    }

    #[test]
    fn test_ring_buffer_cap() {
        let mut ring = SampleRing::new(3600);
        for index in 0..10_000u64 {
            ring.push(sample_at(Utc::now(), index));
        }
        assert_eq!(ring.len(), 3600, "only the newest 3600 survive");
        let samples = ring.samples();
        assert_eq!(samples.first().map(|s| s.rss_bytes), Some(6400));
        assert_eq!(samples.last().map(|s| s.rss_bytes), Some(9999));
        assert!(
            samples
                .windows(2)
                .all(|pair| pair[0].rss_bytes < pair[1].rss_bytes),
            "oldest-first order holds"
        );
    }

    #[test]
    fn test_ring_window_by_timestamp() {
        let base = Utc::now();
        let mut ring = SampleRing::new(16);
        for index in 0..10i64 {
            ring.push(sample_at(
                base + chrono::Duration::seconds(index),
                index as u64,
            ));
        }
        let window = ring.window(chrono::Duration::seconds(3));
        assert_eq!(window.len(), 4, "cutoff is inclusive of the boundary");
        assert_eq!(window.first().map(|s| s.rss_bytes), Some(6));
    }
}
