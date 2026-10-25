//! Shadow's reasoning effort ladder (contracts 021 / 080 / 135 / 190).
//!
//! Lives at the crate's shared vocabulary level rather than inside one adapter:
//! every adapter speaks it (OpenAI clamps `Max` to `high` on the wire, DeepSeek
//! sends the verbatim tier, Anthropic maps it to a thinking budget), and the
//! core's session latch stores it. Keeping it in `openai` made the other two
//! adapters reach sideways into a sibling vendor module.

use std::str::FromStr;

/// Shadow's reasoning effort levels (contract 021 inference control).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EffortLevel {
    Low,
    #[default]
    Medium,
    High,
    Max,
}

impl EffortLevel {
    /// The tier's canonical name (contract 190 single source): the session
    /// latch slot value, log lines and display surfaces share this spelling,
    /// so an effort flip hashes identically everywhere it is observed.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }

    /// The provider reasoning parameter value for this level. `Max` saturates
    /// to `high` — OpenAI chat-completions only accepts the low/medium/high
    /// family, so wiring `max` verbatim got every effort=max request
    /// rejected with a 400 (contract 080). `FromStr` still accepts `max`, so
    /// the CLI surface is unchanged; only the wire value is clamped.
    #[must_use]
    pub fn reasoning_effort(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High | Self::Max => "high",
        }
    }

    /// The verbatim wire value without the compatibility clamp (contract
    /// 135): endpoints whose thinking mode accepts `max` natively (DeepSeek)
    /// receive the configured tier as-is instead of the saturated `high`.
    /// Shares the one spelling table with [`Self::as_str`] so the wire face
    /// and the latch/display face can never drift apart (contract 190).
    #[must_use]
    pub fn reasoning_effort_verbatim(self) -> &'static str {
        self.as_str()
    }
}

impl FromStr for EffortLevel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "max" => Ok(Self::Max),
            other => Err(format!(
                "invalid effort level `{other}` (expected low/medium/high/max)"
            )),
        }
    }
}
