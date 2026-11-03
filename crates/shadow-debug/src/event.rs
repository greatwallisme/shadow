//! One debug row.
//!
//! Deliberately carries NO level: the sink was armed at a level, and stamping
//! it at emission keeps the two from disagreeing — a report cannot claim
//! `verbose` while the session runs `trace`.

use shadow_protocol::{DebugChannel, DebugField};

/// One debug row, before it reaches a sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugEvent {
    /// The subsystem group the row belongs to.
    channel: DebugChannel,
    /// The redacted, human-readable summary.
    message: String,
    /// The redacted structured fields.
    fields: Vec<DebugField>,
}

impl DebugEvent {
    /// A row with no structured fields.
    #[must_use]
    pub fn new(channel: DebugChannel, message: impl Into<String>) -> Self {
        Self {
            channel,
            message: message.into(),
            fields: Vec::new(),
        }
    }

    /// Attaches a whole field list.
    #[must_use]
    pub fn with_fields(mut self, fields: Vec<DebugField>) -> Self {
        self.fields = fields;
        self
    }

    /// Attaches one structured field. Chained calls read as one row's column
    /// list; the cap is enforced once at the sink boundary, not here.
    #[must_use]
    pub fn field(mut self, key: &str, value: impl std::fmt::Display) -> Self {
        self.fields.push(DebugField {
            key: key.to_owned(),
            value: value.to_string(),
        });
        self
    }

    /// The channel this row belongs to.
    #[must_use]
    pub fn channel(&self) -> DebugChannel {
        self.channel
    }

    /// The redacted summary.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The structured fields.
    #[must_use]
    pub fn fields(&self) -> &[DebugField] {
        &self.fields
    }

    /// Consumes the row into its parts (the sinks serialize it).
    #[must_use]
    pub fn into_parts(self) -> (DebugChannel, String, Vec<DebugField>) {
        (self.channel, self.message, self.fields)
    }
}

/// A row that is already a report: lets a caller emit a pre-built
/// [`DebugEvent`] through [`crate::report::emit_if_armed`] without a wrapper
/// struct, while keeping the lazy build closure as the only call shape.
impl crate::report::DebugReport for DebugEvent {
    fn report(&self) -> DebugEvent {
        self.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::FIELD_DURATION_MS;

    #[test]
    fn test_event_chains_fields_in_order() {
        let event = DebugEvent::new(DebugChannel::Loop, "phase=provider")
            .field(FIELD_DURATION_MS, 12)
            .field("phase", "provider");
        assert_eq!(event.channel(), DebugChannel::Loop);
        assert_eq!(event.message(), "phase=provider");
        let keys: Vec<&str> = event.fields().iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, vec![FIELD_DURATION_MS, "phase"]);
        let values: Vec<&str> = event.fields().iter().map(|f| f.value.as_str()).collect();
        assert_eq!(values, vec!["12", "provider"]);
    }

    #[test]
    fn test_event_defaults_to_no_fields() {
        let event = DebugEvent::new(DebugChannel::Tools, "call");
        assert!(event.fields().is_empty(), "a row may carry no columns");
    }

    #[test]
    fn test_into_parts_matches_accessors() {
        let event = DebugEvent::new(DebugChannel::Store, "flush").field("rows", 3);
        let (channel, message, fields) = event.into_parts();
        assert_eq!(channel, DebugChannel::Store);
        assert_eq!(message, "flush");
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0].key, "rows");
    }
}
