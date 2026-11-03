//! Debug wire vocabulary (REQ-SHADOW-DEBUG): channels, levels, fields and the
//! two bounds every row is clamped to.
//!
//! This module is DATA ONLY. The emission mechanism — the sink trait, the
//! report trait, the file/broadcast implementations — lives in `shadow-debug`,
//! so this crate stays zero-behaviour (REQ-SHADOW-DEBUG: `shadow-protocol` MUST
//! NOT carry traits, closures or sink implementations).
//!
//! The channel list is a closed enum, the same discipline as [`crate::EventKind`]:
//! a third party (including a Lua plugin) cannot invent a channel name, because
//! an open vocabulary turns the panel into an unbounded set of columns nobody
//! signed up to render. Adding a channel is a code change reviewed against its
//! consumers, not a string.

use serde::{Deserialize, Serialize};

/// The channel names in declaration order — the catalogue that
/// [`DebugChannel::ALL`] and the parser both reference.
pub const DEBUG_CHANNELS: [&str; 9] = [
    "loop", "provider", "context", "tools", "hooks", "gating", "store", "resource", "memory",
];

/// The level names in declaration order.
pub const DEBUG_LEVELS: [&str; 4] = ["off", "silent", "trace", "verbose"];

/// The maximum number of structured fields one row may carry.
///
/// Over-cap rows are REFUSED by the sink rather than trimmed: a row that lost
/// columns would claim those columns never existed.
pub const DEBUG_FIELDS_MAX: usize = 32;

/// The maximum number of `char`s in one row's message.
///
/// The historical defect was a whole provider request body concatenated into
/// one line — 80,936 bytes for a three-message fixture. Counting `char`s (not
/// bytes) keeps the cut on a UTF-8 boundary.
pub const DEBUG_MESSAGE_MAX_CHARS: usize = 512;

/// Appended to a message that was cut at [`DEBUG_MESSAGE_MAX_CHARS`]. The
/// marker is part of the single truncation implementation so every consumer
/// (file sink, socket frame, panel) shows the same signal.
pub const DEBUG_TRUNCATION_MARKER: &str = "…[truncated]";

/// A subsystem group a debug row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugChannel {
    /// Turn loop progress and outcomes.
    Loop,
    /// Provider requests, responses, retries and warm-up.
    Provider,
    /// Prompt assembly and context accounting.
    Context,
    /// Tool dispatch and duration.
    Tools,
    /// Hook dispatch and decisions.
    Hooks,
    /// Approval / capability gating.
    Gating,
    /// Session store and rollout persistence.
    Store,
    /// Resource sampling and detector fires.
    Resource,
    /// Memory recall and extraction.
    Memory,
}

impl DebugChannel {
    /// Every channel, in catalogue order.
    pub const ALL: [Self; 9] = [
        Self::Loop,
        Self::Provider,
        Self::Context,
        Self::Tools,
        Self::Hooks,
        Self::Gating,
        Self::Store,
        Self::Resource,
        Self::Memory,
    ];

    /// The wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Loop => DEBUG_CHANNELS[0],
            Self::Provider => DEBUG_CHANNELS[1],
            Self::Context => DEBUG_CHANNELS[2],
            Self::Tools => DEBUG_CHANNELS[3],
            Self::Hooks => DEBUG_CHANNELS[4],
            Self::Gating => DEBUG_CHANNELS[5],
            Self::Store => DEBUG_CHANNELS[6],
            Self::Resource => DEBUG_CHANNELS[7],
            Self::Memory => DEBUG_CHANNELS[8],
        }
    }

    /// Parses a wire name, refusing anything outside the catalogue.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|channel| channel.as_str() == name)
    }
}

/// Parses a channel name, naming the legal set on failure.
///
/// # Errors
///
/// Returns a message listing every legal channel when `name` is not one.
pub fn parse_channel(name: &str) -> Result<DebugChannel, String> {
    DebugChannel::from_name(name).ok_or_else(|| {
        format!(
            "unknown debug channel {name:?}; expected one of: {}",
            DEBUG_CHANNELS.join(", ")
        )
    })
}

/// How much debug output a session emits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DebugLevel {
    /// Nothing at all: no sink, no files, no panels.
    Off,
    /// The default: mechanisms assembled, no rows emitted.
    Silent,
    /// One row per decision point.
    Trace,
    /// Trace plus the physical payload summaries (request bodies, context
    /// accounting).
    Verbose,
}

impl DebugLevel {
    /// Every level, in catalogue order.
    pub const ALL: [Self; 4] = [Self::Off, Self::Silent, Self::Trace, Self::Verbose];

    /// The wire / config name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => DEBUG_LEVELS[0],
            Self::Silent => DEBUG_LEVELS[1],
            Self::Trace => DEBUG_LEVELS[2],
            Self::Verbose => DEBUG_LEVELS[3],
        }
    }

    /// Parses a config value.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.as_str() == name)
    }

    /// Whether this level emits debug rows at all.
    ///
    /// `Silent` assembles the machinery and emits nothing — that is the
    /// default, so a caller never pays the construction of a report unless the
    /// session asked for one.
    #[must_use]
    pub const fn emits_traces(self) -> bool {
        matches!(self, Self::Trace | Self::Verbose)
    }
}

/// Parses a level name, naming the legal set on failure.
///
/// # Errors
///
/// Returns a message listing every legal level when `name` is not one.
pub fn parse_level(name: &str) -> Result<DebugLevel, String> {
    DebugLevel::from_name(name).ok_or_else(|| {
        format!(
            "unknown debug level {name:?}; expected one of: {}",
            DEBUG_LEVELS.join(", ")
        )
    })
}

/// One structured field on a debug row.
///
/// The value is always a string on the wire: a numeric fact never needs its own
/// variant, and a typed field would force every emitter to agree on a schema it
/// does not own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugField {
    /// The field key (snake_case by convention; shared spellings live in
    /// `shadow-debug::field`).
    pub key: String,
    /// The rendered value.
    pub value: String,
}

/// Cuts `message` to [`DEBUG_MESSAGE_MAX_CHARS`], appending
/// [`DEBUG_TRUNCATION_MARKER`] when it was cut.
///
/// Counts `char`s rather than bytes so the cut never splits a UTF-8 sequence.
#[must_use]
pub fn truncate_debug_message(message: &str) -> String {
    if message.chars().count() <= DEBUG_MESSAGE_MAX_CHARS {
        return message.to_owned();
    }
    let mut truncated: String = message.chars().take(DEBUG_MESSAGE_MAX_CHARS).collect();
    truncated.push_str(DEBUG_TRUNCATION_MARKER);
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_channels_catalogue_matches_enum() {
        // Pin both directions: a variant missing from the catalogue would be
        // unprintable, an extra catalogue entry would name nothing.
        assert_eq!(DEBUG_CHANNELS.len(), DebugChannel::ALL.len());
        for (index, channel) in DebugChannel::ALL.into_iter().enumerate() {
            assert_eq!(channel.as_str(), DEBUG_CHANNELS[index]);
            assert_eq!(DebugChannel::from_name(channel.as_str()), Some(channel));
        }
        let names: Vec<&str> = DEBUG_CHANNELS.to_vec();
        assert_eq!(
            names,
            vec![
                "loop", "provider", "context", "tools", "hooks", "gating", "store", "resource",
                "memory",
            ],
            "the nine channel names are exact"
        );
    }

    #[test]
    fn test_unknown_channel_name_is_rejected() {
        // A third party's custom name must be refused, and the refusal must
        // tell the caller the whole legal set (a bare `None` leaves them
        // guessing which of nine spellings was wanted).
        assert_eq!(DebugChannel::from_name("plugin.custom"), None);
        let error = parse_channel("plugin.custom").expect_err("custom channels are closed out");
        for legal in DEBUG_CHANNELS {
            assert!(error.contains(legal), "{error:?} names {legal}");
        }
    }

    #[test]
    fn test_levels_catalogue_matches_enum() {
        assert_eq!(DEBUG_LEVELS.len(), DebugLevel::ALL.len());
        for (index, level) in DebugLevel::ALL.into_iter().enumerate() {
            assert_eq!(level.as_str(), DEBUG_LEVELS[index]);
            assert_eq!(DebugLevel::from_name(level.as_str()), Some(level));
        }
        assert_eq!(
            DEBUG_LEVELS,
            ["off", "silent", "trace", "verbose"],
            "one level vocabulary, four values"
        );
    }

    #[test]
    fn test_only_trace_and_verbose_emit() {
        // `silent` is the default: the machinery is assembled and produces
        // nothing, which is what makes the lazy emission path affordable.
        assert!(!DebugLevel::Off.emits_traces());
        assert!(!DebugLevel::Silent.emits_traces());
        assert!(DebugLevel::Trace.emits_traces());
        assert!(DebugLevel::Verbose.emits_traces());
    }

    #[test]
    fn test_unknown_level_name_is_rejected() {
        assert_eq!(DebugLevel::from_name("debug"), None);
        let error = parse_level("debug").expect_err("the old six-value vocabulary is retired");
        for legal in DEBUG_LEVELS {
            assert!(error.contains(legal), "{error:?} names {legal}");
        }
    }

    #[test]
    fn test_truncate_leaves_short_messages_alone() {
        let short = "x".repeat(DEBUG_MESSAGE_MAX_CHARS);
        assert_eq!(truncate_debug_message(&short), short);
    }

    #[test]
    fn test_truncate_cuts_on_a_char_boundary() {
        // A byte-index cut inside a multi-byte character would panic at the
        // read site — the historical 80 KB dump is exactly the shape that
        // reaches this function.
        let long = "会话".repeat(DEBUG_MESSAGE_MAX_CHARS);
        let out = truncate_debug_message(&long);
        assert!(out.ends_with(DEBUG_TRUNCATION_MARKER));
        let body = out.strip_suffix(DEBUG_TRUNCATION_MARKER).expect("marker");
        assert_eq!(body.chars().count(), DEBUG_MESSAGE_MAX_CHARS);
        assert!(out.chars().count() < long.chars().count());
    }

    #[test]
    fn test_field_roundtrips_on_the_wire() {
        let field = DebugField {
            key: "duration_ms".to_owned(),
            value: "12".to_owned(),
        };
        let wire = serde_json::to_value(&field).expect("serializes");
        assert_eq!(wire["key"], "duration_ms");
        assert_eq!(wire["value"], "12");
        let back: DebugField = serde_json::from_value(wire).expect("deserializes");
        assert_eq!(back, field);
    }
}
