//! Session file header and versioning (HLD §2.1, §2.5).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// File format identifier for shadow session files.
pub const FORMAT_ID: &str = "shadow-session";

/// Marker for the header line of a session file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionFormat(pub String);

impl Default for SessionFormat {
    fn default() -> Self {
        Self(FORMAT_ID.to_owned())
    }
}

/// Version marker wrapper for forward/backward compatible migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SessionVersion(pub u32);

/// The startup profile a session runs under (contract 205). Full is the
/// complete assembly; Minimal is the reduced startup face (`--minimal` /
/// `SHADOW_MINIMAL=1`). The profile is folded once at the dispatch entry
/// and recorded on the session header — the header field is the resume-time
/// single source (the flag only shapes NEW sessions).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupProfile {
    /// The complete assembly: every discovery face, hook, MCP server, LSP
    /// server and prompt layer the configuration asks for.
    #[default]
    Full,
    /// The reduced startup face: discovery gates closed at the assembly
    /// layer, the minimal prompt asset, the six-core tool set.
    Minimal,
}

impl StartupProfile {
    /// The wire word written into the session header (`"full"` /
    /// `"minimal"`); the same words the TUI / WebUI markers render. serde
    /// (`rename_all`) owns the vocabulary — this view must stay equal to
    /// it, which [`Self::as_str`]'s lockstep test pins against
    /// `serde_json::to_value` rather than a second literal list.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Minimal => "minimal",
        }
    }

    /// True for the reduced startup face — the single predicate the
    /// assembly-layer gates consume.
    #[must_use]
    pub fn is_minimal(self) -> bool {
        matches!(self, Self::Minimal)
    }
}

/// The first line of a session `.jsonl` file.
///
/// Carries the schema version for migration (HLD §2.5) and the branch/fork
/// relationship (`parent_id`) for the session tree (HLD §2.1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionHeader {
    pub format: SessionFormat,
    pub version: SessionVersion,
    pub session_id: String,
    pub created_at: DateTime<Utc>,
    /// Parent session id when this session is a fork/branch.
    pub parent_id: Option<String>,
    /// Model name; defaulted during v0 -> v1 migration (older headers lack it).
    #[serde(default)]
    pub model: String,
    /// The startup profile this session runs under (contract 205); the
    /// serde default keeps every pre-v19 header deserializing as Full.
    #[serde(default)]
    pub startup_profile: StartupProfile,
}

impl SessionHeader {
    /// Creates a header for a fresh root session.
    #[must_use]
    pub fn new(session_id: String, model: String, startup_profile: StartupProfile) -> Self {
        Self {
            format: SessionFormat::default(),
            version: SessionVersion(crate::CURRENT_SESSION_VERSION),
            session_id,
            created_at: Utc::now(),
            parent_id: None,
            model,
            startup_profile,
        }
    }

    /// Creates a header for a fork whose parent prefix lives in `parent_id`.
    #[must_use]
    pub fn fork_of(
        parent_id: String,
        session_id: String,
        model: String,
        startup_profile: StartupProfile,
    ) -> Self {
        Self {
            format: SessionFormat::default(),
            version: SessionVersion(crate::CURRENT_SESSION_VERSION),
            session_id,
            created_at: Utc::now(),
            parent_id: Some(parent_id),
            model,
            startup_profile,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FORMAT_ID, SessionHeader, StartupProfile};

    #[test]
    fn test_startup_profile_wire_words_roundtrip() {
        // serde owns the wire vocabulary (`rename_all`); `as_str` is a
        // derived view pinned HERE against the actual serde output for
        // every variant — never against a second literal list.
        for (profile, serde_word) in [
            (StartupProfile::Full, "full"),
            (StartupProfile::Minimal, "minimal"),
        ] {
            let wire = serde_json::to_value(profile)
                .ok()
                .and_then(|wire| wire.as_str().map(str::to_owned));
            assert_eq!(
                wire.as_deref(),
                Some(serde_word),
                "as_str must stay equal to the serde wire word: {profile:?}"
            );
            assert_eq!(profile.as_str(), serde_word);
        }
        let minimal = SessionHeader::new("s".to_owned(), "m".to_owned(), StartupProfile::Minimal);
        assert_eq!(minimal.startup_profile, StartupProfile::Minimal);
        assert!(StartupProfile::Minimal.is_minimal());
        assert!(!StartupProfile::Full.is_minimal());
        assert_eq!(FORMAT_ID, "shadow-session");
    }
}
