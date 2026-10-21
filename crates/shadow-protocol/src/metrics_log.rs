//! Metrics-log file family schema (REQ-SHADOW-047): the single source for
//! the runtime resource-sampling JSONL files under the shadow diagnostics
//! home (`<HOME>/.shadow/diagnostics/metrics/`). The first line is a
//! [`MetricsLogHeader`]; every following line is one [`MetricsSampleRecord`].
//! The format is deliberately NOT the session-file format: samples are
//! voluminous per-process telemetry that must never ride the session
//! vocabulary (the rare in-session face is [`EventKind::ResourceAlert`]),
//! hence its own format id, independent of [`FORMAT_ID`](crate::session::FORMAT_ID)
//! and of `CURRENT_SESSION_VERSION` — the [`SubagentLogHeader`] precedent.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// File format identifier for a metrics-log file (REQ-SHADOW-047).
pub const METRICS_LOG_FORMAT_ID: &str = "shadow-metrics-log";

/// Current version of the metrics-log file format (REQ-SHADOW-047).
/// Independent of the session schema version: the metrics log is a separate
/// file family whose records are process telemetry, not conversation events.
pub const METRICS_LOG_VERSION: u32 = 1;

/// The first line of a metrics-log `.jsonl` file (REQ-SHADOW-047).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsLogHeader {
    /// File format identifier; always [`METRICS_LOG_FORMAT_ID`].
    pub format: String,
    /// Metrics-log format version; starts at [`METRICS_LOG_VERSION`].
    pub version: u32,
    /// The session this process serves, when one is bound at assembly time
    /// (`None` for session-less faces such as a bare `shadow stats`).
    pub session_id: Option<String>,
    /// The sampled process id.
    pub pid: u32,
    /// When the sampler opened the file.
    pub started_at: DateTime<Utc>,
    /// The shadow binary version string (`env!("CARGO_PKG_VERSION")` at the
    /// writer — the schema records it as plain text).
    pub shadow_version: String,
    /// The platform triple word (e.g. `linux-x86_64`): the reader's cue for
    /// which optional fields a record family can carry.
    pub platform: String,
}

impl MetricsLogHeader {
    /// Creates a header stamping the format id and version from the schema
    /// constants (never caller-supplied).
    #[must_use]
    pub fn new(
        session_id: Option<String>,
        pid: u32,
        started_at: DateTime<Utc>,
        shadow_version: String,
        platform: String,
    ) -> Self {
        Self {
            format: METRICS_LOG_FORMAT_ID.to_owned(),
            version: METRICS_LOG_VERSION,
            session_id,
            pid,
            started_at,
            shadow_version,
            platform,
        }
    }
}

/// One sampled process resource record (REQ-SHADOW-047): a line in a
/// metrics-log file. Only numbers, timestamps and thread names — telemetry
/// that carries no conversation content and no sensitive keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsSampleRecord {
    /// Sample time.
    pub ts: DateTime<Utc>,
    /// Resident set size in bytes.
    pub rss_bytes: u64,
    /// Virtual memory size in bytes.
    pub vms_bytes: u64,
    /// Process CPU usage over the sample interval in milli-percent of one
    /// core (100_000 = one fully busy core; may exceed it on multi-core
    /// bursts).
    pub cpu_milli_pct: u32,
    /// Live thread count.
    pub threads: u32,
    /// Open file descriptor count; `None` on platforms without a cheap fd
    /// face (omitted on the wire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fds: Option<u32>,
    /// Event-loop wake lag measured by the sampler's own interval probe;
    /// `None` before the first probe read (omitted on the wire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loop_lag_ms: Option<u64>,
    /// The hottest threads by CPU delta over the interval (top 3, hottest
    /// first); empty when the platform backend carries no per-thread face
    /// (omitted on the wire).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hot_threads: Vec<HotThreadSample>,
}

/// One thread's CPU attribution within a [`MetricsSampleRecord`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotThreadSample {
    /// The thread name (`comm` on Linux) — the attribution key a spin
    /// investigation correlates with the harness's named threads.
    pub name: String,
    /// The thread's CPU usage over the sample interval in milli-percent of
    /// one core.
    pub cpu_milli_pct: u32,
}

#[cfg(test)]
mod tests {
    use super::{
        HotThreadSample, METRICS_LOG_FORMAT_ID, METRICS_LOG_VERSION, MetricsLogHeader,
        MetricsSampleRecord,
    };
    use chrono::{DateTime, Utc};

    fn epoch() -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).expect("epoch")
    }

    #[test]
    fn test_metrics_log_header_roundtrip() {
        // The header's serde shape is the file's first line: a roundtrip
        // must preserve every binding field, and the format id / version
        // must be stamped by the constructor (never caller-supplied).
        let header = MetricsLogHeader::new(
            Some("session-1".to_owned()),
            4242,
            epoch(),
            "0.1.0".to_owned(),
            "linux-x86_64".to_owned(),
        );
        let line = serde_json::to_string(&header).expect("header serializes");
        let parsed: MetricsLogHeader = serde_json::from_str(&line).expect("header parses");
        assert_eq!(parsed, header);
        assert_eq!(parsed.format, METRICS_LOG_FORMAT_ID);
        assert_eq!(parsed.version, METRICS_LOG_VERSION);
        assert_eq!(parsed.session_id.as_deref(), Some("session-1"));
        assert_eq!(parsed.pid, 4242);
    }

    #[test]
    fn test_metrics_sample_record_roundtrip() {
        // Both field shapes roundtrip: the fully-populated record and the
        // degraded one (no fd face, no lag read yet, no thread attribution).
        // Degraded fields are OMITTED on the wire (skip_serializing_if) and
        // default back on read, so a platform without the face writes lean
        // lines a reader still parses.
        let full = MetricsSampleRecord {
            ts: epoch(),
            rss_bytes: 48 * 1024 * 1024,
            vms_bytes: 1024 * 1024 * 1024,
            cpu_milli_pct: 3_500,
            threads: 12,
            fds: Some(64),
            loop_lag_ms: Some(2),
            hot_threads: vec![HotThreadSample {
                name: "tokio-runtime-worker".to_owned(),
                cpu_milli_pct: 2_100,
            }],
        };
        let bare = MetricsSampleRecord {
            ts: epoch(),
            rss_bytes: 40 * 1024 * 1024,
            vms_bytes: 900 * 1024 * 1024,
            cpu_milli_pct: 100,
            threads: 3,
            fds: None,
            loop_lag_ms: None,
            hot_threads: Vec::new(),
        };
        let bare_line = serde_json::to_string(&bare).expect("bare serializes");
        assert!(
            !bare_line.contains("fds") && !bare_line.contains("loop_lag_ms"),
            "degraded fields stay off the wire: {bare_line}"
        );
        assert!(
            !bare_line.contains("hot_threads"),
            "an empty attribution stays off the wire: {bare_line}"
        );
        for record in [full, bare] {
            let line = serde_json::to_string(&record).expect("serializes");
            let back: MetricsSampleRecord = serde_json::from_str(&line).expect("roundtrips");
            assert_eq!(back, record);
        }
    }
}
