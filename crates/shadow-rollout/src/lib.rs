//! `shadow-rollout` — session persistence (contract 003 / REQ-SHADOW-011).
//!
//! Sessions are append-only JSONL event logs under `<project>/.shadow/sessions/`
//! (HLD §2). The first line is a [`shadow_protocol::SessionHeader`]; every
//! following line is one [`shadow_protocol::Event`]. Zero database
//! dependencies: the file *is* the state.

pub mod atomic;
pub(crate) mod flock;
pub mod history;
pub mod store;
pub(crate) mod subagent_log;

pub use history::{HISTORY_MAX_ENTRIES, HistoryEntry, HistoryLog};
pub use store::{
    CheckpointFact, EventWindow, ExportFormat, LoadedSession, SESSION_RETENTION_DAYS,
    SESSION_RETENTION_SECS, SessionDegraded, SessionError, SessionStore, SessionSummary,
    SessionSweepReport, SessionTitle, WindowAnchor, ensure_sessions_dir, export_projection,
    generate_session_id, session_file_name, sessions_dir_under, todo_file_name,
};
pub use subagent_log::{SubagentRunLog, read_run_log};
