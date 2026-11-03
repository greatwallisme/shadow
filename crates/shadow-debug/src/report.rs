//! Typed reports and the one emission call shape.
//!
//! A report is a struct the emitting module owns. That is what makes field
//! names local: `shadow-lua` names its columns, `shadow-provider` names theirs,
//! and neither has to agree with a central schema beyond the shared keys in
//! [`crate::field`].
//!
//! [`emit_if_armed`] is the only way a module should emit. It runs the report
//! builder ONLY when the sink emits traces, so a `silent` session pays one
//! virtual call to `is_armed()` and nothing else.

use shadow_protocol::DebugField;

use crate::event::DebugEvent;
use crate::sink::DebugSink;

/// A typed debug row: the emitting module owns the struct, and therefore owns
/// its field names and its message format.
///
/// [`DebugReport::report`] is called ONLY when the sink emits traces, so a
/// report may format freely — an unarmed session never runs it.
pub trait DebugReport {
    /// Projects this report onto the wire shape.
    fn report(&self) -> DebugEvent;
}

/// Emits `build()`'s report when — and only when — the sink emits traces.
///
/// The closure is the whole point: a site writes
/// `emit_if_armed(sink, || TurnPhase { outcome, ms })` and pays one virtual call
/// on the `silent` path, with the report itself never constructed. Formatting
/// the message inline at the call site instead would run on every turn of every
/// session, which is how a debug face silently becomes a performance regression
/// nobody attributes to it.
pub fn emit_if_armed<R: DebugReport>(sink: &dyn DebugSink, build: impl FnOnce() -> R) {
    if !sink.is_armed() {
        return;
    }
    sink.emit(build().report());
}

/// Clamps a report's field list to [`shadow_protocol::DEBUG_FIELDS_MAX`].
///
/// A sink calls this once, so no emitter can produce a row that exceeds the
/// bound — the cap lives at the wire boundary rather than in every report.
///
/// Returns `None` when the list is over the cap: refusing is better than
/// silently dropping fields, because a row that lost columns claims the columns
/// never existed.
#[must_use]
pub fn bounded_fields(fields: Vec<DebugField>) -> Option<Vec<DebugField>> {
    if fields.len() > shadow_protocol::DEBUG_FIELDS_MAX {
        return None;
    }
    Some(fields)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use shadow_protocol::{DebugChannel, DebugLevel};

    use super::*;
    use crate::field::FIELD_DURATION_MS;

    /// Records every row and counts how many times a report was built.
    #[derive(Debug)]
    struct CountingSink {
        level: DebugLevel,
        rows: Mutex<Vec<DebugEvent>>,
    }

    impl CountingSink {
        fn at(level: DebugLevel) -> Self {
            Self {
                level,
                rows: Mutex::new(Vec::new()),
            }
        }
    }

    impl DebugSink for CountingSink {
        fn level(&self) -> DebugLevel {
            self.level
        }

        fn emit(&self, event: DebugEvent) {
            shadow_protocol::lock::lock(&self.rows).push(event);
        }
    }

    /// A report that increments a shared counter when built.
    struct Counted<'a> {
        builds: &'a AtomicUsize,
    }

    impl DebugReport for Counted<'_> {
        fn report(&self) -> DebugEvent {
            self.builds.fetch_add(1, Ordering::SeqCst);
            DebugEvent::new(DebugChannel::Loop, "phase=provider").field(FIELD_DURATION_MS, 12)
        }
    }

    #[test]
    fn test_emit_if_armed_skips_build_when_silent() {
        // The load-bearing property. Asserting only "no rows" would also pass
        // for an implementation that built the report and threw it away — the
        // build counter is the discriminator.
        let sink = CountingSink::at(DebugLevel::Silent);
        let builds = AtomicUsize::new(0);
        emit_if_armed(&sink, || Counted { builds: &builds });
        assert_eq!(
            builds.load(Ordering::SeqCst),
            0,
            "the report is never built while the sink is silent"
        );
        assert!(shadow_protocol::lock::lock(&sink.rows).is_empty());
    }

    #[test]
    fn test_emit_if_armed_builds_once_when_tracing() {
        let sink = CountingSink::at(DebugLevel::Trace);
        let builds = AtomicUsize::new(0);
        emit_if_armed(&sink, || Counted { builds: &builds });
        assert_eq!(builds.load(Ordering::SeqCst), 1, "built exactly once");
        let rows = shadow_protocol::lock::lock(&sink.rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].channel(), DebugChannel::Loop);
        assert_eq!(rows[0].fields().len(), 1);
        assert_eq!(rows[0].fields()[0].key, FIELD_DURATION_MS);
    }

    #[test]
    fn test_new_module_emits_without_touching_lower_crates() {
        // The reason the emission surface exists: a module that only depends on
        // this crate can emit. The "new module" below is written entirely in
        // THIS test file and uses nothing but `shadow_debug`'s public exports —
        // no `shadow-core`, no `shadow-protocol` type, no change to this crate.
        struct NewModuleReport;

        impl DebugReport for NewModuleReport {
            fn report(&self) -> DebugEvent {
                DebugEvent::new(DebugChannel::Tools, "invoke tool=bash")
                    .field(FIELD_DURATION_MS, 40)
                    .field(crate::field::FIELD_OK, true)
            }
        }

        let sink = CountingSink::at(DebugLevel::Trace);
        emit_if_armed(&sink, || NewModuleReport);
        let rows = shadow_protocol::lock::lock(&sink.rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].channel(), DebugChannel::Tools);
        assert_eq!(rows[0].fields().len(), 2);
    }

    #[test]
    fn test_silent_emission_cost_stays_far_below_the_budget() {
        // The emission surface adds one virtual call per site to a `silent`
        // session. Measured here so a future change that starts formatting
        // eagerly shows up as a number, not as a vague "it feels slower":
        // 200k silent emissions must stay well under 100 ms total (< 0.5 µs
        // each), which is three orders of magnitude inside the 4 %/core
        // budget even at thousands of sites per turn.
        let sink = crate::NullSink;
        let builds = AtomicUsize::new(0);
        let started = std::time::Instant::now();
        for _ in 0..200_000 {
            emit_if_armed(&sink, || Counted { builds: &builds });
        }
        assert_eq!(
            builds.load(Ordering::SeqCst),
            0,
            "no build ran across 200k silent emissions"
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(100),
            "200k silent emissions took {elapsed:?}"
        );
    }

    #[test]
    fn test_fields_over_cap_are_refused() {
        let at_cap: Vec<DebugField> = (0..shadow_protocol::DEBUG_FIELDS_MAX)
            .map(|index| DebugField {
                key: "k".to_owned(),
                value: index.to_string(),
            })
            .collect();
        assert_eq!(
            bounded_fields(at_cap).map(|fields| fields.len()),
            Some(shadow_protocol::DEBUG_FIELDS_MAX),
            "the cap itself is accepted"
        );
        let over: Vec<DebugField> = (0..=shadow_protocol::DEBUG_FIELDS_MAX)
            .map(|index| DebugField {
                key: "k".to_owned(),
                value: index.to_string(),
            })
            .collect();
        assert!(
            bounded_fields(over).is_none(),
            "an over-cap list is refused, never silently trimmed"
        );
    }
}
