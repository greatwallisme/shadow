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
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};

use shadow_protocol::{Event, SUBAGENT_LOG_FORMAT_ID, SubagentLogHeader};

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

/// One child's run log as read back (contract 213 revision): the typed
/// header plus every parseable event line, in file order.
#[derive(Debug, Clone, PartialEq)]
pub struct SubagentRunLog {
    pub header: SubagentLogHeader,
    pub events: Vec<Event>,
}

/// Reads one child's run log (contract 213 revision). The log is written
/// by the CORE producer side — it never passes through the TUI consumer
/// channel, so a lagging consumer (the `live view lagged` resync, which
/// drops in-flight broadcast events) can never starve it. That makes it
/// the completeness source for any view over a child's work. Returns
/// `None` when the child has no log on disk: the write face is
/// best-effort, so an absent file is a normal state, not an error.
/// Corrupt event lines are skipped. The header line must parse AND
/// self-declare [`SUBAGENT_LOG_FORMAT_ID`] (the 2026-09-22 review fix —
/// the "never readable as a forked session" invariant is enforced by the
/// format id, not just by field shapes), or the file is treated as
/// absent; the `version` stays a diagnostic label, the header shape's
/// parse errors are the schema gate.
pub fn read_run_log(
    sessions_dir: &Path,
    session_id: &str,
    subagent_id: &str,
) -> Result<Option<SubagentRunLog>, SessionError> {
    let path = log_path(sessions_dir, session_id, subagent_id);
    let Ok(file) = std::fs::File::open(&path) else {
        return Ok(None);
    };
    let mut lines = std::io::BufReader::new(file).lines();
    let header = match lines.next() {
        Some(Ok(line)) => match serde_json::from_str::<SubagentLogHeader>(&line) {
            Ok(header) if header.format == SUBAGENT_LOG_FORMAT_ID => header,
            _ => return Ok(None),
        },
        _ => return Ok(None),
    };
    let mut events = Vec::new();
    for line in lines {
        let line = line.map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        if let Ok(event) = serde_json::from_str(&line) {
            events.push(event);
        }
    }
    Ok(Some(SubagentRunLog { header, events }))
}

/// Writes the optional header line plus the batch's event lines in ONE
/// append, assigning `start_seq + i` to each event. Deliberately NO fsync:
/// the child run log is a best-effort diagnostics face (the session JSONL
/// is the authoritative record), and a per-batch sync is a per-child
/// syscall tax a fan-out batch cannot amortize — a crash loses at most the
/// current in-flight batch of log lines, never parent data. Any I/O
/// failure surfaces as `Err` for the caller's best-effort handling; the
/// count cache is then left stale on purpose, so the next append re-counts
/// from the file and the child seq stays dense against whatever actually
/// landed.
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{SUBAGENTS_DIR, SubagentLogHeader, child_id_is_path_safe, log_path, read_run_log};
    use shadow_protocol::{Event, EventKind};

    use std::path::Path;

    fn child_event(seq: u64) -> Event {
        Event {
            seq,
            ts: chrono::Utc::now(),
            turn_id: "child-1".to_owned(),
            kind: EventKind::SubagentStop {
                subagent_id: "child-1".to_owned(),
                ok: true,
            },
            origin: None,
        }
    }

    #[test]
    fn test_read_run_log_roundtrip_and_absent_file() {
        // The read face (contract 213 revision): write_batch's output reads
        // back as the typed header plus the dense-seq events; an absent
        // file is `None` (best-effort write face = a normal state), and a
        // header-less file reads as nothing.
        let dir = std::env::temp_dir().join(format!("shadow-read-log-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sess").join(SUBAGENTS_DIR)).expect("mkdir");
        let path = log_path(&dir, "sess", "child-1");
        let header = SubagentLogHeader::new(
            "sess".to_owned(),
            "child-1".to_owned(),
            "worker".to_owned(),
            None,
            chrono::Utc::now(),
        );
        super::write_batch(&path, Some(&header), &[child_event(1), child_event(2)], 1)
            .expect("writes");
        let log = read_run_log(&dir, "sess", "child-1")
            .expect("reads")
            .expect("log exists");
        assert_eq!(log.header.subagent_id, "child-1");
        assert_eq!(log.events.len(), 2);
        // The dense-seq claim is witnessed, not just the row count (review
        // RO-8): the read face returns child-local seqs 1..=n starting at the
        // write's base.
        let seqs: Vec<u64> = log.events.iter().map(|event| event.seq).collect();
        assert_eq!(seqs, vec![1, 2], "dense child-local seq from base 1");
        assert!(
            read_run_log(&dir, "sess", "absent")
                .expect("reads")
                .is_none()
        );
        std::fs::write(&path, "not json\n").expect("overwrites");
        assert!(
            read_run_log(&dir, "sess", "child-1")
                .expect("reads")
                .is_none(),
            "a header-less file is treated as absent"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn test_read_run_log_rejects_foreign_format_id() {
        // The 2026-09-22 review fix: the "never readable as a forked
        // session" invariant is ENFORCED by the format id, not just by field
        // shapes — a header carrying every required field but a foreign
        // format id reads as absent.
        let dir =
            std::env::temp_dir().join(format!("shadow-read-log-foreign-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sess").join(SUBAGENTS_DIR)).expect("mkdir");
        let path = log_path(&dir, "sess", "child-1");
        let mut header = SubagentLogHeader::new(
            "sess".to_owned(),
            "child-1".to_owned(),
            "worker".to_owned(),
            None,
            chrono::Utc::now(),
        );
        header.format = "shadow-session".to_owned();
        super::write_batch(&path, Some(&header), &[child_event(1)], 1).expect("writes");
        assert!(
            read_run_log(&dir, "sess", "child-1")
                .expect("reads")
                .is_none(),
            "a foreign format id is not a child run log"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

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
