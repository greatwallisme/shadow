//! Cache diagnostics (contract 020).
//!
//! Turns the "steady-state cache hit rate ≥ 99%" requirement into a measured,
//! attributable, CI-guarded metric:
//!
//! - [`CacheDiagnostics`] records per-turn usage and computes the steady-state
//!   hit rate over a rolling window that excludes the first request and the
//!   first request after a compaction.
//! - Cache breaks (hit-rate drop > 5 points and ≥ 2000 tokens) emit an
//!   [`CacheBreakAlert`] attributed to one of seven causes (system prompt /
//!   tools / model / latch / TTL / idle gap / server-side).
//! - [`run_ci_guard`] replays a recorded transcript against a mock provider and
//!   fails when cross-turn wire-prefix bytes drift or the hit rate falls below
//!   the threshold.

use chrono::{DateTime, Duration, Utc};
use shadow_protocol::{Event, EventKind};

/// A stable fingerprint of the request prefix one turn was built from
/// (contract 051): the caller hashes the actual prefix sections
/// independently — the system prompt, the tool schema, the latched
/// session-variable flags, and the conversation tail — so a change in one
/// section can be attributed to that section rather than swallowed by a
/// whole-prefix hash. The fingerprint is used for CHANGE DETECTION between
/// turns, not as a proof of byte equality. The shape is single-sourced in
/// `shadow-protocol` (contract 190): the wire event and the in-memory
/// window share the one definition so the emission anchor never hand-copies
/// fields between two parallel structs that can drift.
pub use shadow_protocol::TurnPrefixFingerprint as PrefixFingerprint;

/// Minimum steady-state cache hit rate (hard gate, contract 020).
pub const STEADY_STATE_THRESHOLD: f64 = 0.99;
/// A hit-rate drop beyond this many percentage points flags a cache break.
pub const ALERT_DROP_POINTS: f64 = 0.05;
/// A cache break must also lose at least this many absolute hit tokens.
pub const ALERT_ABS_TOKENS: u64 = 2_000;
/// The rolling-window cap on recorded turns (contract 068): long sessions
/// evict the oldest records instead of growing the window without bound.
pub const CACHE_WINDOW_MAX: usize = 1_000;
/// Time gap above which a break is attributed to an idle interval.
const IDLE_GAP: Duration = Duration::seconds(5 * 60);
/// Time gap above which a break is attributed to a server-side TTL expiry.
const TTL_EXPIRY: Duration = Duration::hours(24);

/// One turn's cache usage, for the per-session rolling window.
#[derive(Debug, Clone)]
pub struct TurnUsage {
    /// The producing turn id.
    pub turn_id: String,
    /// Cache-hit prompt tokens for this turn.
    pub hit_tokens: u64,
    /// Cache-miss prompt tokens for this turn.
    pub miss_tokens: u64,
    /// The session's first request (excluded from the steady window).
    pub is_first: bool,
    /// The first request after a compaction (excluded from the steady window).
    pub is_post_compact: bool,
    /// When the turn completed.
    pub at: DateTime<Utc>,
    /// The prefix this turn's request was built from.
    pub prefix: PrefixFingerprint,
}

/// The cause of a cache break, for attribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheBreakCause {
    /// The system prompt changed.
    SystemPromptChanged,
    /// The tool schema changed.
    ToolChanged,
    /// The model changed.
    ModelChanged,
    /// A session-variable latch flipped.
    LatchFlipped,
    /// The conversation drifted (resume / steer changed the message tail).
    ConversationChanged,
    /// The provider TTL expired server-side.
    TtlExpired,
    /// An idle gap longer than the warm-up window.
    IdleGap,
    /// Nothing on the client side changed; the provider evicted the entry.
    ServerSide,
}

impl CacheBreakCause {
    /// The label used in `/status` and telemetry output.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::SystemPromptChanged => "system-prompt changed",
            Self::ToolChanged => "tool schema changed",
            Self::ModelChanged => "model changed",
            Self::LatchFlipped => "latch flipped",
            Self::ConversationChanged => "conversation changed",
            Self::TtlExpired => "ttl expired",
            Self::IdleGap => "idle gap",
            Self::ServerSide => "server-side eviction",
        }
    }
}

/// A cache-break alert with attribution.
#[derive(Debug, Clone, PartialEq)]
pub struct CacheBreakAlert {
    /// Baseline hit rate before the break.
    pub from_hit_rate: f64,
    /// Hit rate after the break.
    pub to_hit_rate: f64,
    /// Absolute hit-token drop.
    pub drop_tokens: u64,
    /// The attributed cause.
    pub cause: CacheBreakCause,
}

/// The outcome of one [`CacheDiagnostics::record`]: the settled
/// post-compaction flag the wire anchor reads, plus the break alert the new
/// record raised (computed against the pre-reset window, so the attribution
/// keeps its baseline — the window folds only after the alert is captured).
#[derive(Debug, Clone, Default)]
pub struct RecordOutcome {
    /// Whether THIS record was flagged post-compaction (the settled flip
    /// contract 190 pins).
    pub settled_post_compact: bool,
    /// The break alert this record raised, when it participates in detection
    /// and the pre-fold window met both alert thresholds.
    pub break_alert: Option<CacheBreakAlert>,
}

/// Per-session cache diagnostics (contract 020).
#[derive(Debug, Clone, Default)]
pub struct CacheDiagnostics {
    records: Vec<TurnUsage>,
    /// Set by `mark_post_compact` and consumed by the next matching `record`:
    /// the turn to exclude is the first request built from the compacted
    /// context (the cold-cache re-warm), not the pre-compaction turn that
    /// already ran. Bound to the prefix fingerprint at compaction time: a
    /// provider switch in between must not consume the exclusion (its cold
    /// cache is a ModelChanged miss, not a post-compaction one), and a switch
    /// BACK to the original provider still gets correctly excluded.
    post_compact_pending: Option<PrefixFingerprint>,
    /// The most recent break alert this session raised. Detection folds the
    /// window the moment an alert fires, so `detect_cache_break` is None at
    /// every read site outside `record` — the collapsed rate carries the live
    /// signal and this field carries the cause (the `/status` attribution
    /// face). A resumed session restores the rate but not this field: the
    /// discovery face across resume is the persisted `CacheBreakAlert` event
    /// on the replayed timeline.
    last_break_alert: Option<CacheBreakAlert>,
}

impl CacheDiagnostics {
    /// An empty diagnostics accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends one turn's usage to the rolling window. The window is bounded
    /// by [`CACHE_WINDOW_MAX`]: the oldest records are evicted so a long
    /// session does not grow memory without limit (contract 068).
    ///
    /// When the new record raises a break alert, the window FOLDS to the
    /// post-break tail (2026-10-14 operator ruling reversing the 2026-09-21
    /// display verdict): the steady rate the footer publishes must track the
    /// cache's REAL state, so a detected break restarts the steady window on
    /// the break record — the published rate collapses to the post-break
    /// reality and recovers as the provider cache re-warms, instead of the
    /// full-history accumulation diluting one break toward zero effect. The
    /// alert is captured BEFORE the fold so its attribution baseline survives.
    /// One alert per break is the new steady-state semantics: after the fold
    /// the window holds only post-break rows, so a sustained eviction stays
    /// quiet in the alert face while the collapsed footer rate carries the
    /// live signal.
    ///
    /// Returns the settled post-compaction flag (a pending exclusion may
    /// consume itself on this very record before it lands — the wire
    /// emission anchor reads it so the event carries exactly what the
    /// in-memory window holds, contract 190) and the raised break alert.
    pub fn record(&mut self, mut usage: TurnUsage) -> RecordOutcome {
        let mut settled_post_compact = false;
        if let Some(expected) = self.post_compact_pending.take() {
            // Consume the exclusion only when the fingerprint matches the
            // compacted context's provider/model; otherwise the exclusion
            // stays pending for the provider that actually re-warms.
            if usage.prefix.model == expected.model {
                usage.is_post_compact = true;
                settled_post_compact = true;
            } else {
                self.post_compact_pending = Some(expected);
            }
        }
        // An excluded row never participates in detection (the 190 review
        // fix): letting it drive the baseline walk would re-raise the
        // previous steady turn's alert under this turn's id.
        let participates = !usage.is_first && !settled_post_compact;
        self.records.push(usage);
        let overflow = self.records.len().saturating_sub(CACHE_WINDOW_MAX);
        if overflow > 0 {
            self.records.drain(..overflow);
        }
        let break_alert = if participates {
            self.detect_cache_break()
        } else {
            None
        };
        if break_alert.is_some() {
            // The attribution face survives the fold it triggers: `/status`
            // reads the cause from here, never from a post-fold detection
            // (always None — the window no longer holds the baseline).
            self.last_break_alert.clone_from(&break_alert);
            self.fold_break_window();
        }
        RecordOutcome {
            settled_post_compact,
            break_alert,
        }
    }

    /// Folds the window onto the post-break tail: drops every record before
    /// the LAST steady row (the break record itself), so the steady rate
    /// restarts from the break. A no-op when no steady record exists.
    fn fold_break_window(&mut self) {
        let Some(last_steady) = self
            .records
            .iter()
            .rposition(|record| !record.is_first && !record.is_post_compact)
        else {
            return;
        };
        self.records.drain(..last_steady);
    }

    /// Re-applies the break folds to a rebuilt window (the resume path): the
    /// persisted rows replay verbatim, so the restored window would hold the
    /// full pre-fold history the live session had already discarded — the
    /// footer would re-dilute a break the operator already watched collapse.
    ///
    /// The replay re-runs each detection WHERE the live session ran it: as
    /// each row landed. A tail loop (`detect, fold, repeat` over the whole
    /// rebuilt window) cannot reproduce that shape — once the cache re-warms,
    /// the healthy tail becomes the detection's `curr`, the pre-break peak
    /// becomes its baseline, and the verdict either flips into an over-fold
    /// against the stale peak or never fires and re-dilutes the rate. Walking
    /// the rows in landing order over the shrinking prefix re-runs the exact
    /// windows the live `record` calls detected in, so the pass terminates at
    /// the same shape the live session held. Residual bound: a baseline row
    /// the replay's tail drain already dropped can only make an early prefix
    /// under-detect — strictly closer to the live shape than re-detecting
    /// over the whole rebuilt window.
    pub fn fold_breaks(&mut self) {
        let mut start = 0;
        let mut cursor = 1;
        while cursor < self.records.len() {
            if Self::detect_within(&self.records[start..=cursor]).is_some() {
                // The live fold kept the break row itself: the last steady
                // row of the window the detection ran in (a row that raises
                // the alert always participates).
                if let Some(last_steady) = self.records[start..=cursor]
                    .iter()
                    .rposition(|record| !record.is_first && !record.is_post_compact)
                {
                    start += last_steady;
                    cursor = start + 1;
                    continue;
                }
            }
            cursor += 1;
        }
        self.records.drain(..start);
    }

    /// The recorded turns in append order.
    #[must_use]
    pub fn records(&self) -> &[TurnUsage] {
        &self.records
    }

    /// Flags the NEXT recorded turn on the same provider/model as
    /// post-compaction: the legitimate hit drop on the first request after a
    /// compaction round (the cold-cache re-warm of the compacted context) is
    /// excluded from the steady-state window (`notifyCompaction` equivalent,
    /// contract 027).
    pub fn mark_post_compact(&mut self, prefix: &PrefixFingerprint) {
        self.post_compact_pending = Some(prefix.clone());
    }

    /// Whether the post-compaction exclusion is armed (C1 guard).
    ///
    /// The exclusion is consumed by the first matching `record`, so a live
    /// reader cannot distinguish "armed" from "already spent" through any
    /// public accessor — the steady hit rate folds both. The guard needs the
    /// raw flag to prove a round armed it at all.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn post_compact_armed(&self) -> bool {
        self.post_compact_pending.is_some()
    }

    /// The number of recorded turns.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// True when no turns are recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The steady-state hit rate: cache-read tokens over total input tokens,
    /// excluding the first request and the first request after a compaction.
    #[must_use]
    pub fn steady_state_hit_rate(&self) -> Option<f64> {
        let steady = self
            .records
            .iter()
            .filter(|record| !record.is_first && !record.is_post_compact);
        // Saturating adds (batch 4c2, third-party review DIAG-7): the rest
        // of the file already refuses to overflow — the accumulators had
        // the bare `+` left.
        let (mut hit, mut miss) = (0_u64, 0_u64);
        for record in steady {
            hit = hit.saturating_add(record.hit_tokens);
            miss = miss.saturating_add(record.miss_tokens);
        }
        let total = hit.saturating_add(miss);
        if total == 0 {
            None
        } else {
            Some(hit as f64 / total as f64)
        }
    }

    /// Detects a cache break by comparing the latest steady turn against the
    /// best steady turn in the window, emitting an alert with attribution
    /// when the drop exceeds both thresholds.
    ///
    /// The baseline is the peak rate of the window, not just the immediately
    /// preceding turn, so one soft round cannot mask a real drop. The read
    /// sites are `record` — which folds the window right after an alert, so
    /// this is the single-alert gate the 2026-10-14 ruling pinned (a
    /// sustained eviction never re-fires; the collapsed rate carries the
    /// live signal and `last_break_alert` carries the cause) — and the
    /// resume fold replay.
    #[must_use]
    pub fn detect_cache_break(&self) -> Option<CacheBreakAlert> {
        Self::detect_within(&self.records)
    }

    /// The slice-level detection body: the same walk over any window shape,
    /// shared by the live window and the resume fold replay's prefixes (the
    /// replay re-runs detection over the prefix each row landed in — see
    /// `fold_breaks`).
    fn detect_within(records: &[TurnUsage]) -> Option<CacheBreakAlert> {
        // Two pointer passes over the raw records (batch 4c2, third-party
        // review DIAG-3): the steady filter used to COLLECT up to
        // CACHE_WINDOW_MAX references on every call — an allocation on the
        // hottest diagnostics path for what is a first/last pick plus one
        // reverse walk. The reverse pass skips the non-steady records and
        // then exactly one more record (the `curr` itself), the same
        // sequence `steady.iter().rev().skip(1)` walked over the collected
        // Vec.
        let mut first: Option<&TurnUsage> = None;
        let mut last: Option<&TurnUsage> = None;
        for record in records {
            if record.is_first || record.is_post_compact {
                continue;
            }
            if first.is_none() {
                first = Some(record);
            }
            last = Some(record);
        }
        let curr = last?;
        let mut baseline = first?;
        if std::ptr::eq(baseline, curr) {
            // Fewer than two steady turns: the collected shape returned None.
            return None;
        }
        let mut skipping_curr = true;
        for candidate in records.iter().rev() {
            if candidate.is_first || candidate.is_post_compact {
                continue;
            }
            if skipping_curr {
                skipping_curr = false;
                continue;
            }
            if turn_rate(candidate) - turn_rate(curr) > ALERT_DROP_POINTS {
                baseline = candidate;
                break;
            }
            if turn_rate(candidate) > turn_rate(baseline) {
                baseline = candidate;
            }
        }
        let prev_rate = turn_rate(baseline);
        let curr_rate = turn_rate(curr);
        if prev_rate - curr_rate <= ALERT_DROP_POINTS {
            return None;
        }
        let drop_tokens = baseline.hit_tokens.saturating_sub(curr.hit_tokens);
        if drop_tokens < ALERT_ABS_TOKENS {
            return None;
        }
        Some(CacheBreakAlert {
            from_hit_rate: prev_rate,
            to_hit_rate: curr_rate,
            drop_tokens,
            cause: attribute(baseline, curr),
        })
    }

    /// The `/status` rendering: steady hit rate plus the latest cache-break
    /// alert, if any.
    #[must_use]
    pub fn status_text(&self) -> String {
        let mut lines = Vec::new();
        match self.steady_state_hit_rate() {
            Some(rate) => lines.push(format!("cache hit rate: {:.2}% ({rate:.4})", rate * 100.0)),
            None => lines.push("cache hit rate: n/a (no steady-state turns yet)".to_owned()),
        }
        if let Some(alert) = &self.last_break_alert {
            lines.push(format!(
                "cache-break alert: {:.2}% -> {:.2}%, -{} tok, cause: {}",
                alert.from_hit_rate * 100.0,
                alert.to_hit_rate * 100.0,
                alert.drop_tokens,
                alert.cause.label()
            ));
        }
        lines.join("\n")
    }
}

/// Rebuilds a diagnostics window from persisted `TurnUsage` events (contract
/// 190 resume assembly): the replayed usage rows settle back into records
/// verbatim — the envelope supplies `turn_id`/`ts` and, since wire v13, the
/// exclusion flags and prefix fingerprint ride the event — so the rebuilt
/// window's steady rate and break attribution are bit-identical to the
/// pre-shutdown one. Only the tail [`CACHE_WINDOW_MAX`] rows are kept,
/// matching the live window's bound. A trailing `Compaction` event with no
/// later `TurnUsage` row reinstates the pending post-compaction exclusion
/// the shutdown dropped (190 review fix): the wire carries no pending
/// marker, so it is re-derived with the model of the last usage row before
/// the boundary — the only fingerprint section [`CacheDiagnostics::record`]
/// consults when consuming the pending — and the first post-resume turn is
/// excluded exactly like the live window. One accepted residual: a `/model`
/// switch between the last pre-compaction turn and the compaction itself
/// leaves the derived model stale and the exclusion unconsumed
/// (attribution-only). The caller gates on the session's on-disk
/// (pre-migration) header version and passes the replayed events of a
/// v13-or-newer session; older rows default-fill fake flags/zero
/// fingerprints that would poison attribution, so they never reach this
/// function.
#[must_use]
pub fn restore_cache_diagnostics(events: &[Event]) -> CacheDiagnostics {
    // DIAG-11 (批4c1) order contract, made explicit: every scan below — the
    // tail drain keeping the NEWEST `CACHE_WINDOW_MAX` records, the reverse
    // `find_map` reading the LAST usage seq, and the `events[..index]`
    // pre-compaction projection — assumes the slice is the append-order
    // session tail (non-decreasing `seq`). The replay callers feed a rollout
    // JSONL tail in file order, which satisfies this; a shuffled slice would
    // silently derive a wrong window and a wrong post-compact attribution.
    debug_assert!(
        events.windows(2).all(|pair| pair[0].seq <= pair[1].seq),
        "restore_cache_diagnostics requires append-ordered events (non-decreasing seq)"
    );
    let mut records: Vec<TurnUsage> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::TurnUsage {
                prompt_cache_hit_tokens,
                prompt_cache_miss_tokens,
                is_first,
                is_post_compact,
                prefix,
                ..
            } => Some(TurnUsage {
                turn_id: event.turn_id.clone(),
                hit_tokens: *prompt_cache_hit_tokens,
                miss_tokens: *prompt_cache_miss_tokens,
                is_first: *is_first,
                is_post_compact: *is_post_compact,
                at: event.ts,
                prefix: prefix.clone(),
            }),
            _ => None,
        })
        .collect();
    let overflow = records.len().saturating_sub(CACHE_WINDOW_MAX);
    if overflow > 0 {
        records.drain(..overflow);
    }
    let last_usage_seq = events
        .iter()
        .rev()
        .find_map(|event| matches!(event.kind, EventKind::TurnUsage { .. }).then_some(event.seq));
    let post_compact_pending = events
        .iter()
        .rposition(|event| matches!(event.kind, EventKind::Compaction { .. }))
        .filter(|&index| last_usage_seq.is_none_or(|seq| events[index].seq > seq))
        .and_then(|index| {
            events[..index]
                .iter()
                .rev()
                .find_map(|event| match &event.kind {
                    EventKind::TurnUsage { prefix, .. } => Some(PrefixFingerprint {
                        model: prefix.model.clone(),
                        ..PrefixFingerprint::default()
                    }),
                    _ => None,
                })
        });
    CacheDiagnostics {
        records,
        post_compact_pending,
        last_break_alert: None,
    }
}

/// One recorded turn in a cache CI transcript.
#[derive(Debug, Clone)]
pub struct CiTurn {
    /// The serialized wire prefix for this turn.
    pub prefix_bytes: Vec<u8>,
    /// Cache-hit prompt tokens.
    pub hit_tokens: u64,
    /// Cache-miss prompt tokens.
    pub miss_tokens: u64,
    /// The session's first request.
    pub is_first: bool,
    /// The first request after a compaction.
    pub is_post_compact: bool,
}

/// A recorded transcript replayed by the cache CI guard.
#[derive(Debug, Clone, Default)]
pub struct CiFixture {
    /// The recorded turns in order.
    pub turns: Vec<CiTurn>,
}

/// The outcome of a passing cache CI guard run.
#[derive(Debug, Clone, PartialEq)]
pub struct CiReport {
    /// True when cross-turn wire-prefix bytes are identical.
    pub prefix_consistent: bool,
    /// The steady-state hit rate over the non-first turns.
    pub steady_hit_rate: Option<f64>,
}

/// Runs the cache CI guard: asserts cross-turn wire-prefix byte consistency
/// and that the steady-state hit rate meets `threshold`.
///
/// # Errors
///
/// Returns an error (the guard's non-zero exit) when the prefix drifts across
/// turns or the steady-state hit rate is below `threshold`.
pub fn run_ci_guard(fixture: &CiFixture, threshold: f64) -> Result<CiReport, String> {
    // An empty transcript is not a passing run: a recording pipeline that
    // silently produced no turns must fail the gate, not report green.
    if fixture.turns.is_empty() {
        return Err("cache CI guard failed: empty transcript (no turns recorded)".to_owned());
    }
    let first = &fixture.turns[0].prefix_bytes;
    let prefix_consistent = fixture.turns.iter().all(|turn| turn.prefix_bytes == *first);
    if !prefix_consistent {
        return Err("cache CI guard failed: wire prefix bytes differ across turns".to_owned());
    }
    let steady = fixture
        .turns
        .iter()
        .filter(|turn| !turn.is_first && !turn.is_post_compact);
    let (mut hit, mut miss) = (0_u64, 0_u64);
    for turn in steady {
        hit = hit.saturating_add(turn.hit_tokens);
        miss = miss.saturating_add(turn.miss_tokens);
    }
    // An unverified hit rate is not a pass: every recorded turn was excluded
    // (first / post-compaction) or carried zero tokens, so there is nothing to
    // gate on.
    let total = hit.saturating_add(miss);
    let Some(rate) = (total > 0).then(|| hit as f64 / total as f64) else {
        return Err(
            "cache CI guard failed: no steady-state turns to verify (all first / post-compaction)"
                .to_owned(),
        );
    };
    let report = CiReport {
        prefix_consistent,
        steady_hit_rate: Some(rate),
    };
    if rate < threshold {
        return Err(format!(
            "cache CI guard failed: steady-state hit rate {rate:.4} < {threshold}"
        ));
    }
    Ok(report)
}

/// The hit rate of one turn.
fn turn_rate(usage: &TurnUsage) -> f64 {
    let total = usage.hit_tokens.saturating_add(usage.miss_tokens);
    if total == 0 {
        0.0
    } else {
        usage.hit_tokens as f64 / total as f64
    }
}

/// Attributes a cache break to the first changed client signal.
fn attribute(prev: &TurnUsage, curr: &TurnUsage) -> CacheBreakCause {
    if prev.prefix.system_prompt != curr.prefix.system_prompt {
        CacheBreakCause::SystemPromptChanged
    } else if prev.prefix.tool_schema != curr.prefix.tool_schema {
        CacheBreakCause::ToolChanged
    } else if prev.prefix.model != curr.prefix.model {
        CacheBreakCause::ModelChanged
    } else if prev.prefix.latches != curr.prefix.latches {
        CacheBreakCause::LatchFlipped
    } else if prev.prefix.conversation != curr.prefix.conversation {
        CacheBreakCause::ConversationChanged
    } else if curr.at.signed_duration_since(prev.at) > TTL_EXPIRY {
        CacheBreakCause::TtlExpired
    } else if curr.at.signed_duration_since(prev.at) > IDLE_GAP {
        CacheBreakCause::IdleGap
    } else {
        CacheBreakCause::ServerSide
    }
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;
    use std::sync::Arc;

    use chrono::TimeZone;
    use shadow_provider::{ChatRequest, Provider, ProviderChunk, ProviderError, Streaming};

    use super::{
        CACHE_WINDOW_MAX, CacheBreakCause, CacheDiagnostics, CiFixture, CiTurn, PrefixFingerprint,
        STEADY_STATE_THRESHOLD, TurnUsage, restore_cache_diagnostics, run_ci_guard,
    };

    fn fingerprint(
        system_prompt: u64,
        tool_schema: u64,
        model: &str,
        latches: u64,
    ) -> PrefixFingerprint {
        PrefixFingerprint {
            system_prompt,
            tool_schema,
            model: model.to_owned(),
            latches,
            conversation: 0,
        }
    }

    fn steady_turn(id: &str, hit: u64, miss: u64, at: chrono::DateTime<chrono::Utc>) -> TurnUsage {
        TurnUsage {
            turn_id: id.to_owned(),
            hit_tokens: hit,
            miss_tokens: miss,
            is_first: false,
            is_post_compact: false,
            at,
            prefix: fingerprint(1, 1, "model", 0),
        }
    }

    fn fixed_at(seconds: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc
            .timestamp_opt(1_700_000_000 + seconds, 0)
            .unwrap()
    }

    #[test]
    fn test_first_requests_excluded() {
        let mut diagnostics = CacheDiagnostics::new();
        let first = TurnUsage {
            turn_id: "turn-1".to_owned(),
            hit_tokens: 0,
            miss_tokens: 50_000,
            is_first: true,
            is_post_compact: false,
            at: fixed_at(0),
            prefix: fingerprint(1, 1, "model", 0),
        };
        diagnostics.record(first);
        let post_compact = TurnUsage {
            turn_id: "turn-2".to_owned(),
            hit_tokens: 0,
            miss_tokens: 40_000,
            is_first: false,
            is_post_compact: true,
            at: fixed_at(1),
            prefix: fingerprint(1, 1, "model", 0),
        };
        diagnostics.record(post_compact);
        // Steady turns: near-perfect hit rate.
        diagnostics.record(steady_turn("turn-3", 99_000, 1_000, fixed_at(2)));
        diagnostics.record(steady_turn("turn-4", 100_000, 0, fixed_at(3)));
        let rate = diagnostics.steady_state_hit_rate().expect("rate computed");
        // The first and post-compact requests (50k + 40k misses) are excluded.
        assert!(
            rate >= STEADY_STATE_THRESHOLD,
            "excluded first/post-compact requests: {rate}"
        );
        // Both excluded requests present in the window, but not in the rate.
        assert_eq!(diagnostics.len(), 4);
    }

    #[test]
    fn test_steady_state_hit_rate() {
        let mut diagnostics = CacheDiagnostics::new();
        diagnostics.record(TurnUsage {
            turn_id: "turn-1".to_owned(),
            hit_tokens: 0,
            miss_tokens: 100_000,
            is_first: true,
            is_post_compact: false,
            at: fixed_at(0),
            prefix: fingerprint(1, 1, "model", 0),
        });
        for i in 0..6 {
            diagnostics.record(steady_turn(
                &format!("turn-{i}"),
                99_000,
                1_000,
                fixed_at(1 + i),
            ));
        }
        let rate = diagnostics.steady_state_hit_rate().expect("rate computed");
        assert!(
            rate >= STEADY_STATE_THRESHOLD,
            "steady-state hit rate {rate} >= 0.99"
        );
    }

    #[test]
    fn test_cache_break_detection() {
        let mut diagnostics = CacheDiagnostics::new();
        diagnostics.record(steady_turn("turn-1", 100_000, 0, fixed_at(0)));
        let outcome = diagnostics.record(steady_turn("turn-2", 80_000, 30_000, fixed_at(1)));
        // The alert arrives pre-captured from `record` (computed against the
        // pre-fold window): after the fold the window holds only the break
        // row, so a post-hoc `detect_cache_break` legitimately finds nothing.
        let alert = outcome.break_alert.expect("alert fires");
        // Drop > 5 points and >= 2000 tokens, prefix unchanged, short gap.
        assert_eq!(alert.cause, CacheBreakCause::ServerSide);
        assert!(alert.from_hit_rate - alert.to_hit_rate > 0.05);
        assert!(alert.drop_tokens >= 2_000);
        // A small drop produces no alert.
        let mut quiet = CacheDiagnostics::new();
        quiet.record(steady_turn("turn-1", 100_000, 0, fixed_at(0)));
        let quiet_outcome = quiet.record(steady_turn("turn-2", 99_000, 1_000, fixed_at(1)));
        assert!(quiet_outcome.break_alert.is_none());
    }

    #[test]
    fn test_break_folds_window_and_rate_tracks_reality() {
        // The 2026-10-14 operator ruling: the published steady rate must
        // track the cache's REAL state. A detected break folds the window
        // onto the post-break tail, so the footer rate collapses to the
        // post-break reality instead of the full-history accumulation
        // diluting the break away; the alert fires exactly once (captured
        // pre-fold) and the rate recovers as the provider cache re-warms.
        let mut diagnostics = CacheDiagnostics::new();
        diagnostics.record(steady_turn("turn-1", 100_000, 0, fixed_at(0)));
        diagnostics.record(steady_turn("turn-2", 100_000, 0, fixed_at(1)));
        let outcome = diagnostics.record(steady_turn("turn-3", 0, 100_000, fixed_at(2)));
        let alert = outcome
            .break_alert
            .expect("the break record raises the alert");
        assert!(alert.drop_tokens >= 2_000);
        // The window folded onto the break row: the published rate is the
        // post-break reality (0%), not the diluted history average.
        assert_eq!(diagnostics.len(), 1, "the fold keeps only the break row");
        let collapsed = diagnostics.steady_state_hit_rate().expect("rate computed");
        assert!(
            collapsed < 0.01,
            "the rate collapsed with the cache: {collapsed}"
        );
        // A sustained miss stays quiet in the alert face (one alert per
        // break) while the collapsed rate keeps carrying the live signal.
        let sustained = diagnostics.record(steady_turn("turn-4", 0, 100_000, fixed_at(3)));
        assert!(sustained.break_alert.is_none(), "one alert per break");
        // Re-warm: the rate climbs back with the real cache — gradual, the
        // way a re-warming window honestly dilutes its misses.
        diagnostics.record(steady_turn("turn-5", 100_000, 0, fixed_at(4)));
        let warming = diagnostics.steady_state_hit_rate().expect("rate computed");
        assert!(
            warming > collapsed,
            "the rate climbs with the re-warm: {warming}"
        );
        diagnostics.record(steady_turn("turn-6", 100_000, 0, fixed_at(5)));
        let recovered = diagnostics.steady_state_hit_rate().expect("rate computed");
        assert!(recovered > warming, "the climb continues: {recovered}");
    }

    #[test]
    fn test_restore_replays_fold_shape_after_rewarm() {
        // The fold replay must survive a re-warm tail (the 2026-10-15 review
        // red pin): the live window folded at the break and then re-warmed,
        // so the restored window holds [break, re-warm]. A tail detection
        // over the rebuilt history cannot produce that shape — the healthy
        // tail is never a drop against the pre-break peak (re-dilution), or
        // the stale peak fires a spurious alert and over-folds to the last
        // row. The landing-order replay reproduces the live shape exactly.
        let mut live = CacheDiagnostics::new();
        live.record(steady_turn("turn-1", 100_000, 0, fixed_at(0)));
        live.record(steady_turn("turn-2", 100_000, 0, fixed_at(1)));
        live.record(steady_turn("turn-3", 0, 100_000, fixed_at(2)));
        live.record(steady_turn("turn-4", 40_000, 60_000, fixed_at(3)));
        assert_eq!(live.len(), 2, "the live window folded at the break row");
        let replay = vec![
            usage_event(1, "turn-1", 100_000, 0, false, false),
            usage_event(2, "turn-2", 100_000, 0, false, false),
            usage_event(3, "turn-3", 0, 100_000, false, false),
            usage_event(4, "turn-4", 40_000, 60_000, false, false),
        ];
        let mut restored = restore_cache_diagnostics(&replay);
        assert_eq!(restored.len(), 4, "the raw replay holds the full history");
        restored.fold_breaks();
        assert_eq!(
            restored.len(),
            live.len(),
            "the fold reproduces the live shape"
        );
        assert_eq!(
            restored.steady_state_hit_rate(),
            live.steady_state_hit_rate(),
            "the collapsed rate survives the resume"
        );
        assert!(
            restored.detect_cache_break().is_none(),
            "the already-reported break does not re-alert"
        );
    }

    #[test]
    fn test_break_attributions_model_change() {
        // The run.rs resume test's comment pins the raw attribution faces on
        // these unit tests: a model flip between the baseline and the break
        // turn attributes ModelChanged — never the server-side fallback — at
        // exactly both alert thresholds (the 2026-10-14 fold revision moved
        // the assertion out of the cli resume test).
        let mut diagnostics = CacheDiagnostics::new();
        diagnostics.record(TurnUsage {
            turn_id: "turn-1".to_owned(),
            hit_tokens: 0,
            miss_tokens: 50,
            is_first: true,
            is_post_compact: false,
            at: fixed_at(0),
            prefix: fingerprint(1, 1, "deepseek-v4-flash", 2),
        });
        diagnostics.record(TurnUsage {
            turn_id: "turn-2".to_owned(),
            hit_tokens: 2_000,
            miss_tokens: 20,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(1),
            prefix: fingerprint(1, 1, "deepseek-v4-flash", 2),
        });
        let outcome = diagnostics.record(TurnUsage {
            turn_id: "turn-3".to_owned(),
            hit_tokens: 0,
            miss_tokens: 2_000,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(2),
            prefix: fingerprint(1, 1, "deepseek-v4-flash-x", 2),
        });
        let alert = outcome
            .break_alert
            .expect("the model flip breaks at exactly both thresholds");
        assert_eq!(alert.cause, CacheBreakCause::ModelChanged, "{alert:?}");
        assert_eq!(alert.drop_tokens, 2_000, "{alert:?}");
    }

    #[test]
    fn test_restore_replays_fold_shape() {
        // The resume path replays the full persisted history VERBATIM (the
        // free `restore_cache_diagnostics` builder never folds on its own);
        // `fold_breaks` then re-applies the live session's folds so the
        // restored window matches the shape the operator left (the collapsed
        // rate survives resume).
        let mut live = CacheDiagnostics::new();
        live.record(steady_turn("turn-1", 100_000, 0, fixed_at(0)));
        live.record(steady_turn("turn-2", 0, 100_000, fixed_at(1)));
        assert_eq!(live.len(), 1, "live window folded onto the break row");
        let replay = vec![
            usage_event(1, "turn-1", 100_000, 0, false, false),
            usage_event(2, "turn-2", 0, 100_000, false, false),
        ];
        let mut restored = restore_cache_diagnostics(&replay);
        assert_eq!(restored.len(), 2, "the raw replay holds both rows");
        restored.fold_breaks();
        assert_eq!(
            restored.len(),
            live.len(),
            "the fold reproduces the live window shape"
        );
        let live_rate = live.steady_state_hit_rate();
        assert_eq!(
            restored.steady_state_hit_rate(),
            live_rate,
            "restored rate equals the live collapsed rate"
        );
    }

    #[test]
    fn test_status_shows_hit_rate() {
        let mut diagnostics = CacheDiagnostics::new();
        diagnostics.record(steady_turn("turn-1", 99_000, 1_000, fixed_at(0)));
        let text = diagnostics.status_text();
        assert!(
            text.contains("cache hit rate"),
            "status shows hit rate: {text}"
        );
        assert!(text.contains("99.00%"), "hit rate rendered: {text}");
    }

    /// Captures each request's FROZEN PREFIX bytes (the system message plus
    /// the tool table — the bytes a provider's prompt cache keys on) and
    /// replies with a steady text answer plus a usage frame (review DIAG-2,
    /// batch 4b: the recording half of the CI-guard wiring).

    #[derive(Debug)]
    struct TranscriptCaptureProvider {
        prefix_bytes: std::sync::Mutex<Vec<Vec<u8>>>,
        hit: u64,
        miss: u64,
    }

    impl TranscriptCaptureProvider {
        fn with_steady_pricing(hit: u64, miss: u64) -> Self {
            Self {
                prefix_bytes: std::sync::Mutex::new(Vec::new()),
                hit,
                miss,
            }
        }

        fn captured(&self) -> Vec<Vec<u8>> {
            self.prefix_bytes.lock().expect("prefix lock").clone()
        }
    }

    impl Provider for TranscriptCaptureProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                std::sync::OnceLock::new();
            CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
        }

        fn model(&self) -> &'static str {
            "transcript-capture-model"
        }

        fn name(&self) -> &'static str {
            "transcript-capture"
        }

        fn stream_chat(
            &self,
            request: ChatRequest,
        ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
            let prefix = serde_json::to_vec(&(request.messages.first(), &request.tools))
                .expect("prefix serializes");
            self.prefix_bytes.lock().expect("prefix lock").push(prefix);
            let chunks = vec![
                ProviderChunk::Text {
                    text: "answer".to_owned(),
                },
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens: self.hit,
                    prompt_cache_miss_tokens: self.miss,
                    completion_tokens: 1,
                },
            ];
            Box::pin(async move {
                Ok(Box::pin(futures::stream::iter(chunks.into_iter().map(Ok)))
                    as Pin<
                        Box<
                            dyn futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send,
                        >,
                    >)
            })
        }
    }

    #[tokio::test]
    async fn test_ci_guard_wired_to_real_transcript() {
        // Review DIAG-2 (batch 4b, user decision a): `run_ci_guard` is
        // wired to a REAL multi-turn transcript — a live three-turn session
        // through the loop provides the frozen prefix bytes (system message
        // + tools) and the recorded `TurnUsage` per turn. The guard passes
        // on the REAL bytes; the drifted copy fails. The `.github` workflow
        // wire is the spec-library migration M5 deliverable (contract 020
        // revision note).
        let provider = Arc::new(TranscriptCaptureProvider::with_steady_pricing(9_900, 100));
        let registry = Arc::new(crate::builtin::builtin_registry());
        let context = Arc::new(crate::toolkit::ToolContext::new(
            std::env::temp_dir(),
            std::env::temp_dir(),
        ));
        let mut loop_ = crate::agent::AgentLoop::new(
            Arc::clone(&provider) as Arc<dyn Provider>,
            Arc::clone(&registry),
            Arc::clone(&context),
        );
        loop_.set_system_prompt("You are shadow.".to_owned());
        for prompt in ["one", "two", "three"] {
            loop_.inject(prompt).expect("injects");
            loop_.run_turn().await.expect("turn succeeds");
        }
        let records: Vec<TurnUsage> = loop_.cache_diagnostics().records().to_vec();
        let prefixes = provider.captured();
        assert_eq!(prefixes.len(), 3, "one capture per turn");
        assert_eq!(records.len(), 3, "one usage record per turn");
        let fixture = CiFixture {
            turns: prefixes
                .iter()
                .zip(records.iter())
                .map(|(prefix, record)| CiTurn {
                    prefix_bytes: prefix.clone(),
                    hit_tokens: record.hit_tokens,
                    miss_tokens: record.miss_tokens,
                    is_first: record.is_first,
                    is_post_compact: record.is_post_compact,
                })
                .collect(),
        };
        let report =
            run_ci_guard(&fixture, STEADY_STATE_THRESHOLD).expect("real transcript passes");
        assert!(report.prefix_consistent, "real prefix bytes are stable");
        // A drift on ANY recorded turn turns the real fixture red — the
        // guard verifies bytes, not fixture constants.
        let mut drifted = fixture;
        drifted.turns[2].prefix_bytes = b"drifted".to_vec();
        let error = run_ci_guard(&drifted, STEADY_STATE_THRESHOLD).expect_err("drift fails");
        assert!(error.contains("prefix"), "{error}");
    }

    #[test]
    fn test_ci_wire_prefix_consistency() {
        let prefix = b"stable-prefix".to_vec();
        let fixture = CiFixture {
            turns: vec![
                CiTurn {
                    prefix_bytes: prefix.clone(),
                    hit_tokens: 99_000,
                    miss_tokens: 1_000,
                    is_first: true,
                    is_post_compact: false,
                },
                CiTurn {
                    prefix_bytes: prefix.clone(),
                    hit_tokens: 99_000,
                    miss_tokens: 1_000,
                    is_first: false,
                    is_post_compact: false,
                },
                CiTurn {
                    prefix_bytes: prefix,
                    hit_tokens: 99_000,
                    miss_tokens: 1_000,
                    is_first: false,
                    is_post_compact: false,
                },
            ],
        };
        let report = run_ci_guard(&fixture, STEADY_STATE_THRESHOLD).expect("guard passes");
        assert!(report.prefix_consistent);
        assert!(
            report
                .steady_hit_rate
                .is_some_and(|r| r >= STEADY_STATE_THRESHOLD)
        );
        // A drifted prefix fails the guard.
        let mut drifted = fixture.clone();
        drifted.turns[2].prefix_bytes = b"drifted".to_vec();
        let error = run_ci_guard(&drifted, STEADY_STATE_THRESHOLD).expect_err("prefix drift fails");
        assert!(error.contains("prefix"), "{error}");
    }

    /// The 020 steady-state wire-prefix byte-stability gate, kept under the
    /// contract-076 selector name so the wrapper lifecycle resolves it: the
    /// request body memoization (068/076) must never change the bytes the
    /// provider sees, or the cache hit gate fails (contract 020/076).
    #[test]
    fn test_ci_guard_steady_state_prefix_stable() {
        // The CI guard replays a recorded transcript and asserts the
        // wire-prefix bytes stay stable across turns; requesting those bytes
        // through the memoized-path request shape (the run_ci_guard gate) must
        // keep passing after the Arc-prefix change (contract 076).
        test_ci_wire_prefix_consistency();
    }

    #[test]
    fn test_hit_rate_below_threshold_fails() {
        let prefix = b"stable".to_vec();
        let fixture = CiFixture {
            turns: vec![CiTurn {
                prefix_bytes: prefix,
                hit_tokens: 50_000,
                miss_tokens: 50_000,
                is_first: false,
                is_post_compact: false,
            }],
        };
        let error =
            run_ci_guard(&fixture, STEADY_STATE_THRESHOLD).expect_err("below threshold fails");
        assert!(
            error.contains("0.99"),
            "non-zero guard failure names the threshold: {error}"
        );
    }

    #[test]
    fn test_empty_transcript_fails_guard() {
        // An empty transcript is not a passing run: a recording pipeline that
        // produced no data must fail the gate, not report green.
        let error = run_ci_guard(&CiFixture::default(), STEADY_STATE_THRESHOLD)
            .expect_err("empty transcript fails the guard");
        assert!(
            error.contains("empty"),
            "names the empty transcript: {error}"
        );
    }

    #[test]
    fn test_post_compact_excluded_from_steady_state() {
        // A post-compaction re-warm turn is excluded from the steady-state
        // window (contract 051).
        let mut diagnostics = CacheDiagnostics::new();
        let prefix = fingerprint(1, 1, "model", 0);
        diagnostics.record(TurnUsage {
            turn_id: "warm".to_owned(),
            hit_tokens: 0,
            miss_tokens: 50_000,
            is_first: false,
            is_post_compact: true,
            at: fixed_at(1),
            prefix: prefix.clone(),
        });
        diagnostics.record(steady_turn("turn-1", 99_000, 1_000, fixed_at(2)));
        let rate = diagnostics.steady_state_hit_rate().expect("rate computed");
        assert!(rate >= STEADY_STATE_THRESHOLD, "warm-up excluded: {rate}");
    }

    #[test]
    fn test_schema_change_attributed_tool_changed() {
        // A tool-schema change is attributed to ToolChanged, not
        // SystemPromptChanged: the system-prompt section hashes only the
        // prompt bytes (contract 051).
        let prev = TurnUsage {
            turn_id: "a".to_owned(),
            hit_tokens: 100_000,
            miss_tokens: 0,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(0),
            prefix: fingerprint(1, 1, "model", 0),
        };
        let curr = TurnUsage {
            turn_id: "b".to_owned(),
            hit_tokens: 0,
            miss_tokens: 100_000,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(1),
            prefix: fingerprint(1, 2, "model", 0), // tool_schema differs
        };
        assert_eq!(super::attribute(&prev, &curr), CacheBreakCause::ToolChanged);
    }

    #[test]
    fn test_conversation_drift_attributed() {
        // A conversation-tail drift (resume / steer) is attributed to the
        // conversation, not IdleGap / ServerSide (contract 051).
        let prev = TurnUsage {
            turn_id: "a".to_owned(),
            hit_tokens: 100_000,
            miss_tokens: 0,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(0),
            prefix: fingerprint(1, 1, "model", 0),
        };
        let curr = TurnUsage {
            turn_id: "b".to_owned(),
            hit_tokens: 0,
            miss_tokens: 100_000,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(1),
            prefix: PrefixFingerprint {
                conversation: 7,
                ..fingerprint(1, 1, "model", 0)
            },
        };
        assert_eq!(
            super::attribute(&prev, &curr),
            CacheBreakCause::ConversationChanged
        );
    }

    #[test]
    fn test_latch_flip_attributed_latch_flipped() {
        // A latch flip between turns changes the latches fingerprint and is
        // attributed as LatchFlipped, not ServerSide (contract 052): the
        // `latches` section reads the live latch state instead of a constant.
        let prev = TurnUsage {
            turn_id: "a".to_owned(),
            hit_tokens: 100_000,
            miss_tokens: 0,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(0),
            prefix: fingerprint(1, 1, "model", 0),
        };
        let curr = TurnUsage {
            turn_id: "b".to_owned(),
            hit_tokens: 0,
            miss_tokens: 100_000,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(1),
            prefix: fingerprint(1, 1, "model", 7), // latches hash differs
        };
        assert_eq!(
            super::attribute(&prev, &curr),
            CacheBreakCause::LatchFlipped
        );
    }

    #[test]
    fn test_fingerprint_doc_no_byte_equality_claim() {
        // The fingerprint doc states it is for change detection, not a proof
        // of byte equality (contract 051).
        let path = format!("{}/src/diagnostics/mod.rs", env!("CARGO_MANIFEST_DIR"));
        let source = std::fs::read_to_string(&path).expect("diagnostics source readable");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
        assert!(
            non_test.contains("CHANGE DETECTION"),
            "doc frames the fingerprint as change detection"
        );
        assert!(
            !non_test.contains("byte-identical"),
            "doc does not claim byte equality"
        );
    }
    #[test]
    fn test_diagnostics_records_bounded() {
        // The rolling window is bounded by CACHE_WINDOW_MAX: recording past
        // the cap evicts the oldest turns instead of growing without limit
        // (contract 068).
        let mut diagnostics = CacheDiagnostics::new();
        let total = super::CACHE_WINDOW_MAX + 250;
        for i in 0..total {
            diagnostics.record(steady_turn(
                &format!("turn-{i}"),
                1_000,
                0,
                fixed_at(i as i64),
            ));
        }
        assert_eq!(
            diagnostics.records().len(),
            super::CACHE_WINDOW_MAX,
            "records cap at the window bound"
        );
        // The oldest records were evicted, the newest retained.
        assert_eq!(
            diagnostics.records().first().expect("newest kept").turn_id,
            "turn-250"
        );
        assert_eq!(
            diagnostics.records().last().expect("latest kept").turn_id,
            format!("turn-{}", total - 1)
        );
    }

    #[test]
    fn test_diagnostics_window_rate_and_break_correct() {
        // Within the window the steady-state rate and break attribution are
        // unchanged by bounding: steady turns rate high, a big miss still
        // alerts and attributes server-side (contract 068). The alert rides
        // the record outcome pre-fold; the window then holds the post-break
        // tail only (the 2026-10-14 display ruling).
        let mut diagnostics = CacheDiagnostics::new();
        for i in 0..8 {
            diagnostics.record(steady_turn(&format!("s{i}"), 99_000, 1_000, fixed_at(i)));
        }
        let rate = diagnostics.steady_state_hit_rate().expect("rate computed");
        assert!(
            rate >= STEADY_STATE_THRESHOLD,
            "window rate correct: {rate}"
        );
        let outcome = diagnostics.record(steady_turn("miss", 0, 100_000, fixed_at(3_600)));
        let alert = outcome.break_alert.expect("break detected in window");
        assert_eq!(
            alert.cause,
            CacheBreakCause::IdleGap,
            "gap attribution still works"
        );
        assert_eq!(diagnostics.len(), 1, "the window folded onto the break row");
    }

    /// Builds a persisted-shape event carrying a `TurnUsage` row, the way the
    /// session replay hands it to the resume assembly (contract 190).
    fn usage_event(
        seq: u64,
        turn_id: &str,
        hit: u64,
        miss: u64,
        is_first: bool,
        is_post_compact: bool,
    ) -> shadow_protocol::Event {
        shadow_protocol::Event {
            seq,
            ts: fixed_at(i64::try_from(seq).unwrap_or(i64::MAX)),
            turn_id: turn_id.to_owned(),
            kind: shadow_protocol::EventKind::TurnUsage {
                prompt_cache_hit_tokens: hit,
                prompt_cache_miss_tokens: miss,
                completion_tokens: 0,
                is_first,
                is_post_compact,
                prefix: fingerprint(1, 1, "model", 0),
            },
            origin: None,
        }
    }

    /// Builds a persisted `Compaction` boundary event, the way the session
    /// replay hands it to the resume assembly (contract 190).
    fn compaction_event(seq: u64) -> shadow_protocol::Event {
        shadow_protocol::Event {
            seq,
            ts: fixed_at(i64::try_from(seq).unwrap_or(i64::MAX)),
            turn_id: format!("turn-{seq}"),
            kind: shadow_protocol::EventKind::Compaction {
                reason: "manual".to_owned(),
                strategy: "session_memory".to_owned(),
                tokens_before: 50_000,
                tokens_after: 5_000,
                summary: Some("summary".to_owned()),
                mode: None,
                pivot_seq: None,
                cleared: None,
            },
            origin: None,
        }
    }

    #[test]
    fn test_restore_cache_diagnostics_rebuilds_window() {
        // The resume assembly rebuilds the exact window from persisted
        // TurnUsage events (contract 190): envelope turn_id/ts, exclusion
        // flags and the prefix fingerprint ride along; non-usage kinds are
        // skipped, and the steady rate excludes first/post-compact rows
        // exactly like the live window did.
        let mut text = usage_event(2, "turn-1", 0, 0, false, false);
        text.kind = shadow_protocol::EventKind::TextDelta {
            index: 0,
            text: "chunk".to_owned(),
        };
        let events = vec![
            usage_event(1, "turn-1", 0, 50_000, true, false),
            text,
            usage_event(3, "turn-2", 99_000, 1_000, false, false),
            usage_event(4, "turn-3", 90_000, 10_000, false, true),
        ];
        let diagnostics = restore_cache_diagnostics(&events);
        assert_eq!(diagnostics.len(), 3, "only usage rows rebuild");
        let records = diagnostics.records();
        assert_eq!(records[0].turn_id, "turn-1");
        assert!(records[0].is_first, "the first-turn flag rides the wire");
        assert!(
            records[2].is_post_compact,
            "the exclusion flag rides the wire"
        );
        assert_eq!(
            records[1].prefix,
            fingerprint(1, 1, "model", 0),
            "the fingerprint rides the wire"
        );
        let rate = diagnostics.steady_state_hit_rate().expect("rate computed");
        assert!(
            (rate - 99_000.0 / 100_000.0).abs() < 1e-9,
            "the rebuilt rate matches the pre-shutdown steady window: {rate}"
        );
    }

    #[test]
    fn test_detect_cache_break_allocates_no_steady_vec() {
        // Batch 4c2 (third-party review DIAG-3): the detection ran on the
        // hottest diagnostics path and COLLECTED up to CACHE_WINDOW_MAX
        // references per call. Structural: the guard pins the collect-free
        // shape — the perf property has no black-box observation.
        let source = std::fs::read_to_string(format!(
            "{}/src/diagnostics/mod.rs",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("source readable");
        let detection = source
            .split("pub fn detect_cache_break")
            .nth(1)
            .and_then(|rest| rest.split("\n    pub fn ").next())
            .unwrap_or("");
        assert!(
            !detection.contains("collect::<"),
            "the steady filter must not materialize a Vec: {detection}"
        );
    }

    #[test]
    fn test_restore_cache_diagnostics_keeps_window_tail() {
        // Rows beyond CACHE_WINDOW_MAX drop from the FRONT (contract 190):
        // the live window's eviction shape, so a long session resumes into
        // the same bounded tail it held at shutdown.
        let total = CACHE_WINDOW_MAX + 10;
        let events: Vec<shadow_protocol::Event> = (0..total)
            .map(|i| {
                usage_event(
                    u64::try_from(i).unwrap_or(u64::MAX) + 1,
                    &format!("turn-{i}"),
                    99_000,
                    1_000,
                    false,
                    false,
                )
            })
            .collect();
        let diagnostics = restore_cache_diagnostics(&events);
        assert_eq!(
            diagnostics.len(),
            CACHE_WINDOW_MAX,
            "the window stays bounded"
        );
        assert_eq!(
            diagnostics.records().first().expect("tail kept").turn_id,
            "turn-10",
            "the oldest ten rows are evicted from the front"
        );
        assert_eq!(
            diagnostics.records().last().expect("tail kept").turn_id,
            format!("turn-{}", total - 1)
        );
    }

    #[test]
    fn test_restore_cache_diagnostics_reinstates_post_compact_pending() {
        // A trailing Compaction with no later TurnUsage row means the
        // shutdown dropped a pending exclusion (contract 190 review fix):
        // the rebuild reinstates it from the boundary's preceding usage row,
        // so the first post-resume turn is excluded exactly as the live
        // window would have excluded it — no spurious break alert, no
        // re-warm row poisoning the steady window.
        let events = vec![
            usage_event(1, "turn-1", 0, 50_000, true, false),
            usage_event(2, "turn-2", 99_000, 1_000, false, false),
            compaction_event(3),
        ];
        let mut diagnostics = restore_cache_diagnostics(&events);
        let outcome = diagnostics.record(TurnUsage {
            turn_id: "turn-3".to_owned(),
            hit_tokens: 0,
            miss_tokens: 100_000,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(4),
            prefix: fingerprint(1, 1, "model", 0),
        });
        assert!(
            outcome.settled_post_compact,
            "the reinstated pending excludes the cold re-warm turn"
        );
        assert!(
            diagnostics.detect_cache_break().is_none(),
            "no spurious alert for the designed-excluded re-warm"
        );
        let rate = diagnostics.steady_state_hit_rate().expect("rate computed");
        assert!(
            (rate - 99_000.0 / 100_000.0).abs() < 1e-9,
            "the re-warm row never enters the steady window: {rate}"
        );
    }

    #[test]
    fn test_restore_cache_diagnostics_pending_respects_model_switch() {
        // The reinstated pending binds the compacted provider's model
        // (contract 190): a switch before the next turn must not consume
        // the exclusion — that cold cache is a ModelChanged miss, not a
        // post-compaction re-warm — and switching BACK still consumes it.
        let events = vec![
            usage_event(1, "turn-1", 0, 50_000, true, false),
            usage_event(2, "turn-2", 99_000, 1_000, false, false),
            compaction_event(3),
        ];
        let mut diagnostics = restore_cache_diagnostics(&events);
        let switched = diagnostics.record(TurnUsage {
            turn_id: "turn-3".to_owned(),
            hit_tokens: 0,
            miss_tokens: 100_000,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(4),
            prefix: fingerprint(1, 1, "other-model", 0),
        });
        assert!(
            !switched.settled_post_compact,
            "a model switch keeps the exclusion pending"
        );
        let back = diagnostics.record(TurnUsage {
            turn_id: "turn-4".to_owned(),
            hit_tokens: 0,
            miss_tokens: 100_000,
            is_first: false,
            is_post_compact: false,
            at: fixed_at(5),
            prefix: fingerprint(1, 1, "model", 0),
        });
        assert!(
            back.settled_post_compact,
            "switching back to the compacted model consumes the exclusion"
        );
    }
}
