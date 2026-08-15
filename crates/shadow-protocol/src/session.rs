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
}

impl SessionHeader {
    /// Creates a header for a fresh root session.
    #[must_use]
    pub fn new(session_id: String, model: String) -> Self {
        Self {
            format: SessionFormat::default(),
            version: SessionVersion(crate::CURRENT_SESSION_VERSION),
            session_id,
            created_at: Utc::now(),
            parent_id: None,
            model,
        }
    }

    /// Creates a header for a fork whose parent prefix lives in `parent_id`.
    #[must_use]
    pub fn fork_of(parent_id: String, session_id: String, model: String) -> Self {
        Self {
            format: SessionFormat::default(),
            version: SessionVersion(crate::CURRENT_SESSION_VERSION),
            session_id,
            created_at: Utc::now(),
            parent_id: Some(parent_id),
            model,
        }
    }
}
