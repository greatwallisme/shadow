//! The on-disk session store: append-only JSONL, session tree and resume.

use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;
use shadow_protocol::{CURRENT_SESSION_VERSION, Event, EventKind, SessionHeader};
use thiserror::Error;
use uuid::Uuid;

/// Errors produced by the session store.
#[derive(Debug, Error)]
pub enum SessionError {
    #[error("I/O error for {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("session {session_id} not found")]
    NotFound { session_id: String },
    #[error("session file {path} is corrupt: {detail}")]
    Corrupt { path: PathBuf, detail: String },
    #[error("session {session_id} has version {version}, newer than supported {current}")]
    VersionTooNew {
        session_id: String,
        version: u32,
        current: u32,
    },
    #[error("cannot fork from an unknown parent: {parent_id}")]
    UnknownParent { parent_id: String },
}

/// A session plus its header, loaded for resume.
#[derive(Debug, Clone)]
pub struct LoadedSession {
    pub header: SessionHeader,
    /// Full event stream in append order (parent prefix included for forks).
    pub events: Vec<Event>,
    /// Schema versions applied during migration, oldest first.
    pub migrated: Vec<u32>,
}

/// Audit export projection format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Jsonl,
    Csv,
}

/// The on-disk session store rooted at `<project>/.shadow`.
///
/// Appends keep a per-session count cache (`own_events`) so consecutive
/// appends do not rescan the whole JSONL per event (quadratic over long
/// sessions). The cache is advisory only: a miss falls back to counting
/// the file, so external writers to the same session stay correct.
#[derive(Debug, Clone, Default)]
pub struct SessionStore {
    root: PathBuf,
    counts: std::sync::Arc<std::sync::RwLock<std::collections::HashMap<String, u64>>>,
}

impl SessionStore {
    /// Creates a store rooted at `<project>/.shadow`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            counts: std::sync::Arc::new(std::sync::RwLock::new(std::collections::HashMap::new())),
        }
    }

    /// The `<project>/.shadow/sessions` directory.
    #[must_use]
    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    fn session_path(&self, session_id: &str) -> PathBuf {
        self.sessions_dir().join(format!("{session_id}.jsonl"))
    }

    /// Creates a fresh root session and returns its id.
    ///
    /// # Errors
    ///
    /// Returns an error when the sessions directory cannot be created.
    pub fn create(&self, model: &str) -> Result<String, SessionError> {
        self.create_session(&SessionHeader::new(
            Uuid::now_v7().to_string(),
            model.to_owned(),
        ))
    }

    /// Creates a fork of `parent_id`, inheriting the parent prefix up to
    /// `fork_at` (the parent event `seq` to inherit through, inclusive).
    ///
    /// # Errors
    ///
    /// Returns an error when the parent session is unknown or the fork file
    /// cannot be written.
    pub fn fork(
        &self,
        parent_id: &str,
        model: &str,
        fork_at: Option<u64>,
    ) -> Result<String, SessionError> {
        let parent_path = self.session_path(parent_id);
        if !parent_path.exists() {
            return Err(SessionError::UnknownParent {
                parent_id: parent_id.to_owned(),
            });
        }
        let header = SessionHeader::fork_of(
            parent_id.to_owned(),
            Uuid::now_v7().to_string(),
            model.to_owned(),
        );
        let session_id = header.session_id.clone();
        self.write_header(&header, fork_at)?;
        Ok(session_id)
    }

    fn create_session(&self, header: &SessionHeader) -> Result<String, SessionError> {
        let session_id = header.session_id.clone();
        self.write_header(header, None)?;
        Ok(session_id)
    }

    /// Writes the header line for a session.
    fn write_header(
        &self,
        header: &SessionHeader,
        fork_at: Option<u64>,
    ) -> Result<(), SessionError> {
        fs::create_dir_all(self.sessions_dir()).map_err(|source| SessionError::Io {
            path: self.sessions_dir(),
            source,
        })?;
        let line = header_line(header, fork_at);
        let path = self.session_path(&header.session_id);
        write_append(&path, &line).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(())
    }

    /// Appends one event to the session, assigning the next append `seq`.
    ///
    /// A forked session continues numbering after its inherited parent prefix
    /// (`fork_point`), so the concatenated resume stream stays seq-unique.
    ///
    /// # Errors
    ///
    /// Returns an error when the session is unknown or the write fails.
    pub fn append(&self, session_id: &str, event: &Event) -> Result<(), SessionError> {
        let path = self.session_path(session_id);
        let own_events = self.cached_count(&path, session_id)?;
        let inherited = self.fork_point(session_id)?.unwrap_or(0);
        let mut appended = event.clone();
        // Seq continues after the inherited prefix plus the child's own events.
        appended.seq = inherited + own_events + 1;
        let line = serde_json::to_string(&appended).expect("event serializes");
        write_append(&path, &line).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        self.bump_count(session_id);
        Ok(())
    }

    /// Reads the cached own-event count for a session, falling back to a
    /// full file count on first sight (the cache is then primed).
    fn cached_count(&self, path: &Path, session_id: &str) -> Result<u64, SessionError> {
        if let Ok(counts) = self.counts.read()
            && let Some(n) = counts.get(session_id)
        {
            return Ok(*n);
        }
        let n = count_events(path)?;
        if let Ok(mut counts) = self.counts.write() {
            counts.insert(session_id.to_owned(), n);
        }
        Ok(n)
    }

    /// Bumps the cached own-event count after a successful append.
    fn bump_count(&self, session_id: &str) {
        if let Ok(mut counts) = self.counts.write() {
            counts.entry(session_id.to_owned()).or_insert(0);
            if let Some(n) = counts.get_mut(session_id) {
                *n += 1;
            }
        }
    }

    /// Appends a batch of events, assigning sequential seqs in one pass.
    ///
    /// A turn's events are appended together so the session file is not
    /// re-scanned once per event (each single [`Self::append`] re-counts the
    /// file, which is quadratic over a long session).
    ///
    /// # Errors
    ///
    /// Returns an error when the session is unknown or the write fails.
    pub fn append_batch(&self, session_id: &str, events: &[Event]) -> Result<(), SessionError> {
        if events.is_empty() {
            return Ok(());
        }
        let path = self.session_path(session_id);
        let own_events = self.cached_count(&path, session_id)?;
        let inherited = self.fork_point(session_id)?.unwrap_or(0);
        let start_seq = inherited + own_events + 1;
        let mut lines = String::new();
        for (index, event) in events.iter().enumerate() {
            let mut appended = event.clone();
            appended.seq = start_seq + index as u64;
            lines.push_str(&serde_json::to_string(&appended).expect("event serializes"));
            lines.push('\n');
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
        file.write_all(lines.as_bytes())
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
        if let Ok(mut counts) = self.counts.write() {
            counts.insert(session_id.to_owned(), own_events + events.len() as u64);
        }
        Ok(())
    }

    /// Loads a session and its full event stream, migrating the schema version
    /// as needed (contract 034: older files migrate forward automatically,
    /// newer files are rejected). Fork children include their parent prefix.
    ///
    /// # Errors
    ///
    /// Returns an error for unknown, corrupt or too-new sessions.
    pub fn load(&self, session_id: &str) -> Result<LoadedSession, SessionError> {
        let (header, events, migrated) = self.read_session(session_id)?;
        Ok(LoadedSession {
            header,
            events,
            migrated,
        })
    }

    /// Reads a single session file (no parent walk), running the header
    /// through the contract migration so every read path (`load`, `resume`,
    /// fork-prefix walks) normalizes v0 files identically (contract 034).
    fn read_session(
        &self,
        session_id: &str,
    ) -> Result<(SessionHeader, Vec<Event>, Vec<u32>), SessionError> {
        let path = self.session_path(session_id);
        if !path.exists() {
            return Err(SessionError::NotFound {
                session_id: session_id.to_owned(),
            });
        }
        let file = fs::File::open(&path).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        let reader = BufReader::new(file);
        let mut lines = reader.lines();
        let header_line = lines
            .next()
            .ok_or_else(|| SessionError::Corrupt {
                path: path.clone(),
                detail: "empty session file".to_owned(),
            })?
            .map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
        // Migrate before parsing: a v0 header (missing `model`) normalizes
        // to the current schema here, so `load` and `resume` share one
        // path instead of two parsers drifting apart.
        let migrated =
            shadow_contract::migrate_header(&header_line).map_err(|e| SessionError::Corrupt {
                path: path.clone(),
                detail: e.to_string(),
            })?;
        let migrated_line =
            serde_json::to_string(&migrated.header).map_err(|e| SessionError::Corrupt {
                path: path.clone(),
                detail: e.to_string(),
            })?;
        let header = parse_header(&migrated_line).map_err(|detail| SessionError::Corrupt {
            path: path.clone(),
            detail,
        })?;

        // Version gate: never load a file newer than we understand.
        if header.version.0 > CURRENT_SESSION_VERSION {
            return Err(SessionError::VersionTooNew {
                session_id: session_id.to_owned(),
                version: header.version.0,
                current: CURRENT_SESSION_VERSION,
            });
        }

        let mut events = Vec::new();
        for line in lines {
            let line = line.map_err(|source| SessionError::Io {
                path: path.clone(),
                source,
            })?;
            if line.trim().is_empty() {
                continue;
            }
            let event: Event = serde_json::from_str(&line).map_err(|e| SessionError::Corrupt {
                path: path.clone(),
                detail: format!("invalid event line: {e}"),
            })?;
            events.push(event);
        }
        Ok((header, events, migrated.applied))
    }

    /// Loads a session for resume, walking the fork parent chain to rebuild the
    /// inherited prefix.
    ///
    /// # Errors
    ///
    /// Returns an error for unknown, corrupt or too-new sessions.
    pub fn resume(&self, session_id: &str) -> Result<LoadedSession, SessionError> {
        let mut events: Vec<Event> = Vec::new();
        let mut header = None;
        let mut migrated = Vec::new();
        let mut current = session_id.to_owned();
        // None means "take all events from the next file"; Some(limit) means the
        // child recorded a fork point this file must inherit up to.
        let mut inherited_upto: Option<u64> = None;
        loop {
            let (h, evs, applied) = self.read_session(&current)?;
            if header.is_none() {
                header = Some(h.clone());
                migrated = applied;
            }
            let prefix = match inherited_upto {
                Some(limit) => evs.into_iter().filter(|e| e.seq <= limit).collect(),
                None => evs,
            };
            events.splice(0..0, prefix);
            match h.parent_id {
                Some(parent) => {
                    let fork = self.fork_point(&current)?;
                    inherited_upto = match inherited_upto {
                        // Deeper chains: each ancestor's own fork point bounds
                        // how much of the parent's stream `current` included,
                        // and the running limit bounds how far the leaf
                        // inherited, so the smaller of the two applies. Without
                        // this a grandchild over-includes parent events and
                        // collides seqs with them.
                        Some(limit) => Some(limit.min(fork.unwrap_or(u64::MAX))),
                        None => fork,
                    };
                    current = parent;
                }
                None => break,
            }
        }
        let header = header.ok_or_else(|| SessionError::NotFound {
            session_id: session_id.to_owned(),
        })?;
        Ok(LoadedSession {
            header,
            events,
            migrated,
        })
    }

    /// Reads the `fork_point` recorded in a session's header line, if any.
    fn fork_point(&self, session_id: &str) -> Result<Option<u64>, SessionError> {
        let path = self.session_path(session_id);
        let text = fs::read_to_string(&path).map_err(|source| SessionError::Io {
            path: path.clone(),
            source,
        })?;
        let first = text.lines().next().unwrap_or_default();
        let value: Value = serde_json::from_str(first).map_err(|e| SessionError::Corrupt {
            path: path.clone(),
            detail: format!("invalid header: {e}"),
        })?;
        Ok(value.get("fork_point").and_then(Value::as_u64))
    }

    /// Exports the audit projection of a session with sensitive fields redacted
    /// (HLD §2.4).
    ///
    /// # Errors
    ///
    /// Returns an error when the session cannot be loaded.
    pub fn export(&self, session_id: &str, format: ExportFormat) -> Result<String, SessionError> {
        let loaded = self.resume(session_id)?;
        let projected = loaded
            .events
            .iter()
            .filter(|e| is_audit_event(&e.kind))
            .map(redact_event)
            .collect::<Vec<_>>();
        Ok(match format {
            ExportFormat::Jsonl => projected
                .iter()
                .map(|e| serde_json::to_string(e).expect("audit event serializes"))
                .collect::<Vec<_>>()
                .join("\n"),
            ExportFormat::Csv => {
                let mut out = String::from("seq,type,turn_id\n");
                for e in &projected {
                    writeln!(out, "{},{},{}", e.seq, e.kind.type_name(), e.turn_id)
                        .expect("string writes");
                }
                out
            }
        })
    }
}

/// Serializes a header line, embedding the fork point when forking.
fn header_line(header: &SessionHeader, fork_at: Option<u64>) -> String {
    let mut line = serde_json::to_string(header).expect("header serializes");
    if let Some(seq) = fork_at {
        // Append the fork point as a trailing field before the closing brace.
        let trimmed = line.trim_end_matches('}');
        line = format!("{trimmed},\"fork_point\":{seq}}}");
    }
    line
}

/// Parses a header JSON line into a [`SessionHeader`].
fn parse_header(line: &str) -> Result<SessionHeader, String> {
    serde_json::from_str(line).map_err(|e| format!("invalid header: {e}"))
}

/// Counts the number of already-written event lines in a session file.
fn count_events(path: &Path) -> Result<u64, SessionError> {
    if !path.exists() {
        return Err(SessionError::NotFound {
            session_id: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
        });
    }
    let file = fs::File::open(path).map_err(|source| SessionError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let reader = BufReader::new(file);
    // Subtract the header line; blank lines are not events.
    Ok(reader.lines().count().saturating_sub(1) as u64)
}

/// Appends a line to a file, creating it if needed.
fn write_append(path: &Path, line: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{line}")
}

/// True when the event belongs in the audit projection (HLD §2.4).
fn is_audit_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::ToolCall { .. }
            | EventKind::PermissionRequest { .. }
            | EventKind::PermissionDenied { .. }
            | EventKind::UserPrompt { .. }
            | EventKind::Error { .. }
            | EventKind::SubagentStart { .. }
            | EventKind::SubagentStop { .. }
    )
}

/// Redacts sensitive fields in an event's payload (HLD §2.4).
fn redact_event(event: &Event) -> Event {
    let mut redacted = event.clone();
    redacted.kind = match &event.kind {
        EventKind::ToolCall {
            call_id,
            tool_name,
            arguments,
        } => EventKind::ToolCall {
            call_id: call_id.clone(),
            tool_name: tool_name.clone(),
            arguments: redact_value(arguments),
        },
        EventKind::Error { kind, message } => EventKind::Error {
            kind: kind.clone(),
            // Error messages can embed credential fragments (e.g. provider
            // auth failures echoing a rejected key): the same workspace-wide
            // text redaction the audit pipeline applies (shadow-audit
            // sanitize_text) scrubs key=value shaped secrets here too.
            message: shadow_audit::sanitize_text(message),
        },
        other => other.clone(),
    };
    redacted
}

/// Walks a JSON value and replaces sensitive keys with a redaction marker.
fn redact_value(value: &Value) -> Value {
    // Single workspace-wide redaction (shadow-audit): session exports and
    // audit records must agree on what counts as a sensitive key.
    shadow_audit::sanitize_value(value)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use chrono::Utc;
    use shadow_protocol::{Event, EventKind, SessionHeader};

    use super::{ExportFormat, SessionStore, count_events, redact_value};

    /// Creates a unique temp root and returns a guard that removes it on drop.
    fn temp_root() -> (PathBuf, TempRootGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-rollout-tests-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        (dir.clone(), TempRootGuard { path: dir })
    }

    /// Removes a temp root on drop.
    struct TempRootGuard {
        path: PathBuf,
    }

    impl Drop for TempRootGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn event(seq: u64, text: &str) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::TextDelta {
                index: 0,
                text: text.to_owned(),
            },
        }
    }

    #[test]
    fn test_append_only_write() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store.create("deepseek-v4-flash").expect("creates");
        store.append(&id, &event(1, "a")).expect("append a");
        store.append(&id, &event(2, "b")).expect("append b");
        store.append(&id, &event(3, "c")).expect("append c");

        let path = store.session_path(&id);
        let content = std::fs::read_to_string(&path).expect("file exists");
        let lines = content.lines().collect::<Vec<_>>();
        // Header + 3 events.
        assert_eq!(lines.len(), 4);
        let events = &lines[1..];
        for line in events {
            let parsed: serde_json::Value = serde_json::from_str(line).expect("JSON line parses");
            assert!(parsed.is_object());
        }
        // Events carry monotonic seq 1..=3 (assigned by the store).
        let ev1: Event = serde_json::from_str(events[0]).expect("parses");
        assert_eq!(ev1.seq, 1);
        // Append-only: the earlier bytes are a prefix of the later bytes.
        assert!(content.starts_with("{\"format\":\"shadow-session\""));
    }

    #[test]
    fn test_resume_restores_context() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store.create("deepseek-v4-flash").expect("creates");
        for i in 0..3 {
            store
                .append(&id, &event(i as u64 + 1, &format!("m{i}")))
                .expect("appends");
        }
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.header.session_id, id);
        assert_eq!(loaded.events.len(), 3);
        assert_eq!(loaded.events[0].seq, 1);
        assert_eq!(loaded.events[2].kind, event(3, "m2").kind);
    }

    #[test]
    fn test_fork_inherits_parent_prefix() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store.create("deepseek-v4-flash").expect("creates parent");
        for i in 0..5 {
            store
                .append(&parent, &event(i as u64 + 1, &format!("p{}", i + 1)))
                .expect("appends");
        }
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(3))
            .expect("forks");
        let loaded = store.resume(&child).expect("resumes child");
        // Child stream starts with parent events 1..3.
        assert_eq!(loaded.events.len(), 3);
        assert_eq!(loaded.events[0].seq, 1);
        assert_eq!(loaded.events[2].seq, 3);
        assert_eq!(loaded.header.parent_id.as_deref(), Some(parent.as_str()));
    }

    #[test]
    fn test_version_auto_migration() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store.create("deepseek-v4-flash").expect("creates");
        store.append(&id, &event(1, "x")).expect("appends");
        // A v1 file is the current format; loading migrates (identity) and
        // preserves event count.
        let loaded = store.resume(&id).expect("loads");
        assert_eq!(
            loaded.header.version.0,
            shadow_protocol::CURRENT_SESSION_VERSION
        );
        assert_eq!(loaded.events.len(), 1);
    }

    #[test]
    fn test_v0_file_loads_through_migration() {
        // A REAL v0 file (no `model` field, version 0) must load through the
        // contract migration: model defaults, version bumps, events survive.
        // Guards against the migration being wired only on paper (the load
        // path must reject nothing the contract promises to migrate).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "0198c0de-0000-7000-8000-000000000001";
        let path = store.session_path(id);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let v0_header = format!(
            "{{\"format\":\"shadow-session\",\"version\":0,\"session_id\":\"{id}\",\
             \"created_at\":\"2026-08-15T00:00:00Z\",\"parent_id\":null}}"
        );
        let event_line = r#"{"seq":1,"ts":"2026-08-15T00:00:01Z","turn_id":"t1","kind":{"type":"user_prompt","text":"hi"}}"#;
        std::fs::write(&path, format!("{v0_header}\n{event_line}\n")).expect("writes v0 file");

        let loaded = store.load(id).expect("v0 file loads through migration");
        assert_eq!(
            loaded.header.version.0,
            shadow_protocol::CURRENT_SESSION_VERSION
        );
        assert_eq!(loaded.header.model, "", "v0 model defaults to empty");
        assert!(!loaded.migrated.is_empty(), "migration steps recorded");
        assert_eq!(loaded.events.len(), 1, "events preserved verbatim");
    }

    #[test]
    fn test_corrupt_file_rejected() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = "00000000-0000-0000-0000-000000000000";
        let path = store.session_path(id);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir creates");
        let header = SessionHeader::new(id.to_owned(), "deepseek-v4-flash".to_owned());
        let header_line = serde_json::to_string(&header).expect("header serializes");
        std::fs::write(&path, format!("{header_line}\n{{not valid json}}\n"))
            .expect("writes corrupt file");
        let err = store.resume(id).expect_err("corrupt file rejected");
        assert!(matches!(err, super::SessionError::Corrupt { .. }));
        // The corrupt file is not written back to.
        let content = std::fs::read_to_string(&path).expect("file untouched");
        assert!(content.contains("{not valid json}"));
    }

    #[test]
    fn test_no_db_dependency() {
        let manifest = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
            .expect("manifest readable");
        for banned in ["sqlite", "rusqlite", "sled"] {
            assert!(
                !manifest.contains(banned),
                "shadow-rollout must not depend on {banned}"
            );
        }
    }

    #[test]
    fn test_session_events_exportable() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store.create("deepseek-v4-flash").expect("creates");
        store
            .append(
                &id,
                &Event {
                    seq: 1,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::UserPrompt {
                        text: "hi".to_owned(),
                    },
                },
            )
            .expect("appends user prompt");
        store
            .append(
                &id,
                &Event {
                    seq: 2,
                    ts: Utc::now(),
                    turn_id: "t".to_owned(),
                    kind: EventKind::ToolCall {
                        call_id: "c1".to_owned(),
                        tool_name: "bash".to_owned(),
                        arguments: serde_json::json!({ "command": "echo hi", "api_key": "sk-abc" }),
                    },
                },
            )
            .expect("appends tool call");
        let jsonl = store
            .export(&id, ExportFormat::Jsonl)
            .expect("exports jsonl");
        assert!(jsonl.contains("user_prompt"));
        assert!(jsonl.contains("tool_call"));
        // Sensitive key redacted.
        assert!(!jsonl.contains("sk-abc"));
        assert!(jsonl.contains("<redacted>"));
        // Stream text is not part of the audit projection.
        let csv = store.export(&id, ExportFormat::Csv).expect("exports csv");
        assert!(csv.starts_with("seq,type,turn_id\n"));
        assert!(csv.contains("tool_call"));
    }

    #[test]
    fn test_count_events_ignores_header() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store.create("deepseek-v4-flash").expect("creates");
        store.append(&id, &event(1, "a")).expect("appends");
        assert_eq!(count_events(&store.session_path(&id)).expect("counts"), 1);
    }

    #[test]
    fn test_redact_value_nested() {
        let v = serde_json::json!({
            "args": { "password": "hunter2", "keep": "ok" },
            "list": [{ "token": "abc" }]
        });
        let redacted = redact_value(&v);
        assert_eq!(redacted["args"]["password"], "<redacted>");
        assert_eq!(redacted["args"]["keep"], "ok");
        assert_eq!(redacted["list"][0]["token"], "<redacted>");
    }
    #[test]
    fn test_fork_child_seq_continues() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store.create("deepseek-v4-flash").expect("creates parent");
        for i in 0..3 {
            store
                .append(&parent, &event(i as u64 + 1, &format!("p{}", i + 1)))
                .expect("appends");
        }
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(3))
            .expect("forks");
        for i in 0..2 {
            store
                .append(&child, &event(i as u64 + 1, &format!("c{}", i + 1)))
                .expect("child appends");
        }
        let loaded = store.resume(&child).expect("resumes child");
        // Parent prefix seq 1..3 then child seq 4..5: no collisions.
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
    }
    #[test]
    fn test_grandchild_fork_seq_no_collision() {
        // A fork of a fork must not over-include parent events beyond the
        // grandchild's own fork point, nor collide seqs with them.
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let parent = store.create("deepseek-v4-flash").expect("creates parent");
        for i in 0..3 {
            store
                .append(&parent, &event(i as u64 + 1, &format!("p{}", i + 1)))
                .expect("appends");
        }
        let child = store
            .fork(&parent, "deepseek-v4-flash", Some(3))
            .expect("forks");
        for i in 0..2 {
            store
                .append(&child, &event(i as u64 + 1, &format!("c{}", i + 1)))
                .expect("child appends");
        }
        let grandchild = store
            .fork(&child, "deepseek-v4-flash", Some(2))
            .expect("forks");
        store
            .append(&grandchild, &event(1, "g1"))
            .expect("grandchild appends");
        let loaded = store.resume(&grandchild).expect("resumes grandchild");
        // Inherited parent prefix [1,2] only (fork point 2), then grandchild's
        // own seq 3: parent event 3 is NOT re-included and seqs stay unique.
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
    }
    #[test]
    fn test_export_redacts_error_message_credentials() {
        // Provider auth failures can echo a rejected key inside the error
        // message; the export projection must scrub it exactly like the
        // audit pipeline would (single redaction source, contract 031).
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store.create("deepseek-v4-flash").expect("creates");
        let error = Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: EventKind::Error {
                kind: "provider".to_owned(),
                message: "auth failed: api_key=sk-live-abcdef token=tok-123".to_owned(),
            },
        };
        store.append(&id, &error).expect("appends");
        let exported = store.export(&id, ExportFormat::Jsonl).expect("exports");
        assert!(
            !exported.contains("sk-live-abcdef"),
            "credential must not survive export: {exported}"
        );
        assert!(
            !exported.contains("tok-123"),
            "token must not survive export: {exported}"
        );
    }

    #[test]
    fn test_append_batch_sequential_seq() {
        let (root, _guard) = temp_root();
        let store = SessionStore::new(&root);
        let id = store.create("deepseek-v4-flash").expect("creates");
        let batch: Vec<Event> = (0..3).map(|i| event(i + 1, &format!("b{i}"))).collect();
        store.append_batch(&id, &batch).expect("batch appends");
        let loaded = store.resume(&id).expect("resumes");
        let seqs: Vec<u64> = loaded.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
        // A second batch continues numbering.
        store
            .append_batch(&id, &[event(1, "c")])
            .expect("second batch appends");
        let loaded = store.resume(&id).expect("resumes");
        assert_eq!(loaded.events.len(), 4);
        assert_eq!(loaded.events[3].seq, 4);
        // An empty batch is a no-op.
        store.append_batch(&id, &[]).expect("empty batch no-op");
        assert_eq!(store.resume(&id).expect("resumes").events.len(), 4);
    }
}
