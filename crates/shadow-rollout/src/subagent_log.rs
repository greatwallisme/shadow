//! Subagent run-log persistence (contract 211): the per-child JSONL files
//! the append-batch enforcement point diverts origin-bearing events into.
//!
//! Layout: `sessions/<parent_session_id>/subagents/<subagent_id>.jsonl`.
//! First line: a [`shadow_protocol::SubagentLogHeader`]; every following
//! line: one [`Event`] with a child-file-local dense `seq`. The file is a
//! PARALLEL sink — the parent session file keeps its exact
//! `persists_mid_turn` projection byte for byte, so a child's full
//! transcript survives on disk without growing the main session log.

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use shadow_protocol::{Event, SubagentLogHeader};

use super::store::SessionError;

/// The directory name under a parent session's own directory that holds
/// every child run log of that session.
pub(crate) const SUBAGENTS_DIR: &str = "subagents";

/// The on-disk path of one child's run log.
pub(crate) fn log_path(sessions_dir: &Path, session_id: &str, subagent_id: &str) -> PathBuf {
    sessions_dir
        .join(session_id)
        .join(SUBAGENTS_DIR)
        .join(format!("{subagent_id}.jsonl"))
}

/// Windows reserves a fixed set of base device names in every directory:
/// a file named `<reserved>.<ext>` can resolve to the device instead of a
/// regular file, silently misdirecting the log. The check is case-sensitive
/// at the constant level because the matcher uppercases the id first (Win32
/// name resolution is case-insensitive).
const WINDOWS_RESERVED_DEVICE_NAMES: [&str; 24] = [
    "CON", "PRN", "AUX", "NUL", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Whether a child id is safe to use as a file name. The runtime generates
/// UUIDs, but an origin record is data — a crafted id must never reach the
/// path layer: not empty, no parent component, no separator, and no Windows
/// reserved device name.
pub(crate) fn child_id_is_path_safe(subagent_id: &str) -> bool {
    if subagent_id.is_empty() || subagent_id == ".." || subagent_id.contains(['/', '\\']) {
        return false;
    }
    let upper = subagent_id.to_ascii_uppercase();
    !WINDOWS_RESERVED_DEVICE_NAMES.contains(&upper.as_str())
}

/// Serializes the first line of a child log file.
fn header_line(header: &SubagentLogHeader) -> String {
    serde_json::to_string(header).expect("subagent log header serializes")
}

/// Writes the optional header line plus the batch's event lines in ONE
/// append, assigning `start_seq + i` to each event, and fsyncs. Any I/O
/// failure — including a post-write sync failure — surfaces as `Err` for
/// the caller's best-effort handling; the count cache is then left stale
/// on purpose, so the next append re-counts from the file and the child
/// seq stays dense against whatever actually landed.
pub(crate) fn write_batch(
    path: &Path,
    header: Option<&SubagentLogHeader>,
    events: &[Event],
    start_seq: u64,
) -> Result<(), SessionError> {
    let mut lines = String::new();
    if let Some(header) = header {
        lines.push_str(&header_line(header));
        lines.push('\n');
    }
    for (index, event) in events.iter().enumerate() {
        let mut logged = event.clone();
        logged.seq = start_seq + index as u64;
        lines.push_str(&serde_json::to_string(&logged).expect("event serializes"));
        lines.push('\n');
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    file.write_all(lines.as_bytes())
        .map_err(|source| SessionError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    file.sync_all().map_err(|source| SessionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{SUBAGENTS_DIR, child_id_is_path_safe, log_path};
    use std::path::Path;

    #[test]
    fn test_log_path_layout() {
        // The layout is the correlation contract: the parent session id and
        // the child id are both path components, so any file tool can map a
        // log back to its session without opening it.
        let path = log_path(Path::new("/root/sessions"), "sess-1", "child-1");
        assert_eq!(
            path,
            Path::new("/root/sessions/sess-1")
                .join(SUBAGENTS_DIR)
                .join("child-1.jsonl")
        );
    }

    #[test]
    fn test_child_id_path_safety() {
        assert!(child_id_is_path_safe("01a0aece-51b4"));
        assert!(!child_id_is_path_safe(""));
        assert!(!child_id_is_path_safe(".."));
        assert!(!child_id_is_path_safe("a/b"));
        assert!(!child_id_is_path_safe("a\\b"));
        // Windows reserved device names resolve `<name>.jsonl` to the device
        // on the affected Windows versions, so they are unsafe as ids; the
        // match is case-insensitive and prefix-free ("console" stays safe).
        assert!(!child_id_is_path_safe("CON"));
        assert!(!child_id_is_path_safe("nul"));
        assert!(!child_id_is_path_safe("Com1"));
        assert!(!child_id_is_path_safe("lpt9"));
        assert!(child_id_is_path_safe("console"));
        assert!(child_id_is_path_safe("null-object"));
    }
}
