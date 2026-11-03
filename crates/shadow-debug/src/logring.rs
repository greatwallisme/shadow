//! The in-memory log ring: a tracing `Layer` keeping the last N formatted
//! lines so an incident bundle can carry the recent log tail without the
//! reader needing the log file at hand.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use tracing::field::{Field, Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::layer::Context;

/// A bounded, cloneable handle to the ring of formatted log lines.
#[derive(Debug, Clone)]
pub struct LogRing {
    inner: Arc<Mutex<VecDeque<String>>>,
    cap: usize,
}

impl LogRing {
    /// Creates an empty ring holding at most `cap` lines.
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            // Grows on demand (the sample ring's discipline): an idle
            // process never pays for log lines it has not produced.
            inner: Arc::new(Mutex::new(VecDeque::new())),
            cap: cap.max(1),
        }
    }

    /// Pushes one formatted line, evicting the oldest when full.
    pub fn push(&self, line: String) {
        if let Ok(mut ring) = self.inner.lock() {
            if ring.len() >= self.cap {
                ring.pop_front();
            }
            ring.push_back(line);
        }
    }

    /// The buffered lines, oldest first.
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        self.inner
            .lock()
            .map(|ring| ring.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// The tracing layer face: formats `level target: message key=value` rows
/// into the ring. Deliberately plain — the incident reader is a human under
/// stress, not a log pipeline.
#[derive(Debug)]
pub struct RingLayer {
    ring: LogRing,
}

impl RingLayer {
    /// Creates a layer feeding `ring`.
    #[must_use]
    pub fn new(ring: LogRing) -> Self {
        Self { ring }
    }
}

/// The message/fields extractor: `message` first, then the remaining fields.
#[derive(Default)]
struct LineVisitor {
    message: Option<String>,
    fields: Vec<String>,
}

impl Visit for LineVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        } else {
            self.fields.push(format!("{}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_owned());
        } else {
            self.fields.push(format!("{}={value}", field.name()));
        }
    }
}

impl<S> Layer<S> for RingLayer
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut visitor = LineVisitor::default();
        event.record(&mut visitor);
        let mut line = format!("{} {}", meta.level(), meta.target());
        if let Some(message) = visitor.message {
            let _ = write!(line, ": {message}");
        }
        for field in visitor.fields {
            let _ = write!(line, " {field}");
        }
        self.ring.push(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::prelude::*;

    #[test]
    fn test_ring_trace_layer_captures() {
        let ring = LogRing::new(4);
        let layer = RingLayer::new(ring.clone());
        let subscriber = tracing_subscriber::registry().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            for index in 0..6 {
                tracing::warn!(index, answer = 42, "probe line");
            }
        });
        let lines = ring.lines();
        assert_eq!(lines.len(), 4, "the ring caps at its bound");
        assert!(
            lines[0].contains("WARN") && lines[0].contains("probe line"),
            "level and message ride the line: {}",
            lines[0]
        );
        assert!(
            lines[0].contains("shadow_debug"),
            "the target module rides the line: {}",
            lines[0]
        );
        assert!(lines[3].contains("index=5"), "the newest line survives");
        assert!(
            lines[0].contains("index=2"),
            "the oldest kept line is index 2"
        );
    }
}
