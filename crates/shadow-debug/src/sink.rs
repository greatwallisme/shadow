//! Where debug rows go.
//!
//! One trait, three implementations, composed with [`Tee`]:
//!
//! - [`NullSink`] — the default a module holds when the host installed nothing,
//!   so an emitting site never needs an `Option` branch.
//! - [`FileSink`] — appends JSON lines to `<project>/.shadow/debug/events.jsonl`
//!   with bounded rotation. This is the durable face: a row that only ever
//!   existed on a live bus is gone when the screen scrolls.
//! - [`BroadcastSink`] — fans rows out to in-process subscribers (the TUI panel
//!   and the `/ws/debug` socket).
//!
//! A sink must never park the caller. The file sink writes through a mutex
//! around one already-open handle (short critical section, no fsync per row);
//! the broadcast sink is `try_send`-shaped and drops on a full ring.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use shadow_protocol::{DebugField, DebugLevel};

use crate::event::DebugEvent;
use crate::report::bounded_fields;

/// Where debug rows go.
///
/// `Send + Sync` because a sink is shared across tasks and threads; the
/// implementation owns its internal synchronisation.
pub trait DebugSink: Send + Sync + std::fmt::Debug {
    /// The level the session armed this sink at.
    fn level(&self) -> DebugLevel;

    /// Whether this sink emits at all. Defaults to the level's own answer, so
    /// an implementation cannot disagree with its own [`Self::level`].
    fn is_armed(&self) -> bool {
        self.level().emits_traces()
    }

    /// Emits one row. Must not block the caller.
    fn emit(&self, event: DebugEvent);
}

/// A shared sink handle. Emitting modules hold this, not a concrete sink, so the
/// host chooses the implementations without the module knowing.
pub type SinkHandle = std::sync::Arc<dyn DebugSink>;

/// A sink that emits nothing — the default a module holds when the host did not
/// install one.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullSink;

impl DebugSink for NullSink {
    fn level(&self) -> DebugLevel {
        DebugLevel::Off
    }

    fn emit(&self, _event: DebugEvent) {}
}

/// The rotation ceiling for `events.jsonl`: 8 MiB rotates to `.1` and the
/// previous `.1` is dropped, so the pair stays bounded for the process lifetime.
pub const EVENTS_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// Appends JSON lines to one file with bounded rotation.
///
/// A write failure (full disk, a root that turned read-only after assembly) is
/// dropped rather than propagated: the sink describes work that already
/// happened, so failing it must not fail that work. The failure is not silent:
/// it warns once and drops the broken handle so the next row reopens the path
/// (a transient full disk heals; a path that became a directory keeps warning
/// instead of promising a log that never grows).
#[derive(Debug)]
pub struct FileSink {
    path: PathBuf,
    level: DebugLevel,
    file: Mutex<Option<std::fs::File>>,
    /// One-shot guard for the "this sink stopped writing" warning.
    warned: std::sync::atomic::AtomicBool,
}

impl FileSink {
    /// Opens (creating as needed) the event log at `path`.
    #[must_use]
    pub fn open(path: PathBuf, level: DebugLevel) -> Self {
        let file = Self::open_file(&path).ok();
        Self {
            path,
            level,
            file: Mutex::new(file),
            warned: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// A sink with no file: every append is a no-op. Used when the host has no
    /// writable debug root.
    #[must_use]
    pub fn disabled(level: DebugLevel) -> Self {
        Self {
            path: PathBuf::new(),
            level,
            file: Mutex::new(None),
            warned: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn open_file(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    }

    /// Rotates `path` to `path.1` (dropping the older generation), then opens
    /// the fresh file.
    ///
    /// The ORDER is the whole correctness condition: a handle opens the inode
    /// it was created on, so opening the replacement BEFORE the rename hands
    /// the sink a handle to the file just moved away — every later row lands
    /// in `events.jsonl.1`, `events.jsonl` stops existing, and the next
    /// rotation renames a fresh empty file over the retained history. The
    /// destination is removed first because Windows `rename` refuses to
    /// replace an existing file (unix replacement is equivalent).
    ///
    /// A failed rename leaves the current handle in place: the file then grows
    /// past the cap, which is strictly better than losing the rows.
    fn rotate(&self, slot: &mut Option<std::fs::File>) {
        let rotated = self.path.with_extension("jsonl.1");
        drop(std::fs::remove_file(&rotated));
        if std::fs::rename(&self.path, &rotated).is_err() {
            return;
        }
        *slot = Self::open_file(&self.path).ok();
    }

    /// The log path (the pointer line prints it).
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether the file is actually writable.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.file.lock().is_ok_and(|file| file.is_some())
    }

    /// The newest `limit` rows as JSON lines, oldest first — the `/debug`
    /// panel's event section. Reads the file WITHOUT taking the append handle,
    /// so a read can never hold the writer's lock, and reads the rotated tail
    /// first so a rotation mid-read cannot hide the older half.
    #[must_use]
    pub fn tail_at(path: &Path, limit: usize) -> Vec<String> {
        let mut rows: Vec<String> = Vec::new();
        for candidate in [path.with_extension("jsonl.1"), path.to_path_buf()] {
            let Ok(body) = std::fs::read_to_string(&candidate) else {
                continue;
            };
            rows.extend(body.lines().map(str::to_owned));
        }
        if rows.len() > limit {
            rows.drain(..rows.len() - limit);
        }
        rows
    }
}

impl DebugSink for FileSink {
    fn level(&self) -> DebugLevel {
        self.level
    }

    fn emit(&self, event: DebugEvent) {
        let Ok(mut guard) = self.file.lock() else {
            return;
        };
        // A missing handle is retried: the path may have been moved, or a
        // transient failure cleared it. Both are cheap to re-check (one
        // `open(2)` per dropped row, only while the sink is broken).
        if guard.is_none() {
            *guard = Self::open_file(&self.path).ok();
        }
        let Some(file) = guard.as_mut() else {
            return;
        };
        // The cap lives here — one enforcement point for every emitter.
        let Some(fields) = bounded_fields(event.fields().to_vec()) else {
            return;
        };
        let (channel, message, _) = event.into_parts();
        let row = serde_json::json!({
            "ts": chrono::Utc::now().to_rfc3339(),
            "channel": channel.as_str(),
            "level": self.level.as_str(),
            "message": shadow_protocol::truncate_debug_message(&message),
            "fields": fields,
        });
        let mut line = row.to_string();
        line.push('\n');
        if file.write_all(line.as_bytes()).is_err() || file.flush().is_err() {
            // The row is lost either way (the sink describes work that already
            // happened), but an operator who was promised a log at this path
            // must learn that it stopped. Drop the handle so the next row
            // reopens it; a permanent cause then warns exactly once per open.
            *guard = None;
            if !self.warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!(
                    path = %self.path.display(),
                    "debug event log stopped accepting writes; rows are being dropped"
                );
            }
            return;
        }
        // Rotate AFTER the write so a single oversized row is recorded once.
        if file
            .metadata()
            .is_ok_and(|meta| meta.len() >= EVENTS_MAX_BYTES)
        {
            Self::rotate(self, &mut guard);
        }
    }
}

/// Fans rows out to in-process subscribers (the TUI `/debug` panel, the
/// `/ws/debug` socket). A full ring drops the row rather than blocking the
/// emitter — the file sink is the durable copy.
#[derive(Debug)]
pub struct BroadcastSink {
    level: DebugLevel,
    tx: tokio::sync::broadcast::Sender<DebugEvent>,
}

impl BroadcastSink {
    /// Builds a fan-out sink with `capacity` slots.
    #[must_use]
    pub fn new(level: DebugLevel, capacity: usize) -> Self {
        Self {
            level,
            tx: tokio::sync::broadcast::channel(capacity).0,
        }
    }

    /// Subscribes a consumer (one per panel / socket connection).
    #[must_use]
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<DebugEvent> {
        self.tx.subscribe()
    }

    /// How many consumers are attached.
    #[must_use]
    pub fn receiver_count(&self) -> usize {
        self.tx.receiver_count()
    }
}

/// Records every row in memory — the sink test faces use across crates.
///
/// It lives HERE, not in each consumer's test module: a capture type defined
/// next to `shadow-provider`'s tests would be a second sink implementation,
/// which is exactly what the contract forbids.
#[derive(Debug)]
pub struct CollectingSink {
    level: DebugLevel,
    rows: Mutex<Vec<DebugEvent>>,
}

impl CollectingSink {
    /// A recording sink at `level`.
    #[must_use]
    pub fn new(level: DebugLevel) -> Self {
        Self {
            level,
            rows: Mutex::new(Vec::new()),
        }
    }

    /// A snapshot of every row recorded so far.
    #[must_use]
    pub fn rows(&self) -> Vec<DebugEvent> {
        shadow_protocol::lock::lock(&self.rows).clone()
    }

    /// How many rows were recorded.
    #[must_use]
    pub fn len(&self) -> usize {
        shadow_protocol::lock::lock(&self.rows).len()
    }

    /// Whether nothing was recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl DebugSink for CollectingSink {
    fn level(&self) -> DebugLevel {
        self.level
    }

    fn emit(&self, event: DebugEvent) {
        shadow_protocol::lock::lock(&self.rows).push(event);
    }
}

impl DebugSink for BroadcastSink {
    fn level(&self) -> DebugLevel {
        self.level
    }

    fn emit(&self, event: DebugEvent) {
        // `SendError` means "no subscriber", which is fine; a lagged consumer
        // is the consumer's problem, not the emitter's.
        let _unused = self.tx.send(event);
    }
}

/// Composes two sinks: every row goes to both.
///
/// This is how a session writes the file AND feeds the panel without either
/// side knowing about the other. `Tee` is also how a level change composes: the
/// file stays at `trace` while the broadcast is dropped entirely when the panel
/// is closed.
#[derive(Debug)]
pub struct Tee {
    level: DebugLevel,
    left: SinkHandle,
    right: SinkHandle,
}

impl Tee {
    /// Composes two sinks at `level` (the caller's armed level, which must be
    /// the lower of the two).
    #[must_use]
    pub fn new(level: DebugLevel, left: SinkHandle, right: SinkHandle) -> Self {
        Self { level, left, right }
    }
}

impl DebugSink for Tee {
    fn level(&self) -> DebugLevel {
        self.level
    }

    fn emit(&self, event: DebugEvent) {
        self.left.emit(event.clone());
        self.right.emit(event);
    }
}

/// One debug row as a single human line: `channel level message`.
///
/// The single projection for the TUI panel, the webui row and the pointer line,
/// so the three faces cannot drift into three formats.
#[must_use]
pub fn row_text(channel: &str, level: &str, message: &str) -> String {
    format!("{channel} {level} {message}")
}

/// Renders one JSON log line into [`row_text`]'s shape. A row that does not
/// parse (a truncated write) is returned verbatim — dropping it would hide the
/// corruption.
#[must_use]
pub fn row_text_from_json(line: &str) -> String {
    serde_json::from_str::<serde_json::Value>(line).map_or_else(
        |_| line.to_owned(),
        |value| {
            row_text(
                value["channel"].as_str().unwrap_or("?"),
                value["level"].as_str().unwrap_or("?"),
                value["message"].as_str().unwrap_or(""),
            )
        },
    )
}

/// Builds the one wire frame shape a debug row takes on a socket or a
/// notification (webui `/ws/debug`, rpc `agent.debug` params).
///
/// One builder for both faces: two hand-written `json!` sites drifted into
/// different key sets before, and a client then had to know which transport
/// it was reading.
#[must_use]
pub fn frame_value(event: &DebugEvent, level: DebugLevel) -> serde_json::Value {
    let (channel, message, fields): (_, String, Vec<DebugField>) = (
        event.channel(),
        event.message().to_owned(),
        event.fields().to_vec(),
    );
    serde_json::json!({
        "channel": channel.as_str(),
        "level": level.as_str(),
        "message": shadow_protocol::truncate_debug_message(&message),
        "fields": fields,
    })
}

/// Serializes one row for a socket frame (webui `/ws/debug`).
#[must_use]
pub fn frame_json(event: &DebugEvent, level: DebugLevel) -> String {
    let mut value = frame_value(event, level);
    if let Some(map) = value.as_object_mut() {
        map.insert("type".to_owned(), serde_json::Value::from("debug"));
    }
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use shadow_protocol::DebugChannel;

    fn row(channel: DebugChannel, message: &str) -> DebugEvent {
        DebugEvent::new(channel, message)
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("shadow-debug-sink-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn test_null_sink_builds_nothing() {
        // The default a module holds when the host installed nothing. It must
        // answer `is_armed` false so `emit_if_armed` never runs the builder —
        // no `Option` branch at the emitting site, and no wasted formatting.
        let builds = std::sync::atomic::AtomicUsize::new(0);
        assert!(!NullSink.is_armed());
        assert_eq!(NullSink.level(), DebugLevel::Off);
        crate::report::emit_if_armed(&NullSink, || {
            builds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            crate::event::DebugEvent::new(DebugChannel::Loop, "never")
        });
        assert_eq!(
            builds.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the report builder never runs behind a NullSink"
        );
        NullSink.emit(row(DebugChannel::Loop, "never"));
    }

    #[test]
    fn test_file_sink_appends_json_lines_in_order() {
        let dir = temp_dir("append");
        let path = dir.join("events.jsonl");
        let sink = FileSink::open(path.clone(), DebugLevel::Trace);
        assert!(sink.is_open(), "the file opened");
        sink.emit(
            DebugEvent::new(DebugChannel::Provider, "request model=m")
                .field(crate::field::FIELD_BYTES, 42),
        );
        sink.emit(DebugEvent::new(DebugChannel::Loop, "turn outcome=ok"));
        let body = std::fs::read_to_string(&path).expect("log body");
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 2, "one line per row: {body}");
        let first: serde_json::Value = serde_json::from_str(lines[0]).expect("parses");
        assert_eq!(first["channel"], "provider");
        assert_eq!(first["level"], "trace");
        assert_eq!(first["message"], "request model=m");
        assert_eq!(first["fields"][0]["key"], crate::field::FIELD_BYTES);
        let second: serde_json::Value = serde_json::from_str(lines[1]).expect("parses");
        assert_eq!(second["channel"], "loop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_sink_disabled_writes_nothing() {
        let sink = FileSink::disabled(DebugLevel::Trace);
        assert!(!sink.is_open());
        sink.emit(row(DebugChannel::Loop, "never"));
    }

    #[test]
    fn test_file_sink_truncates_the_message() {
        let dir = temp_dir("truncate");
        let path = dir.join("events.jsonl");
        let sink = FileSink::open(path.clone(), DebugLevel::Trace);
        let long = "x".repeat(shadow_protocol::DEBUG_MESSAGE_MAX_CHARS * 2);
        sink.emit(row(DebugChannel::Provider, &long));
        let body = std::fs::read_to_string(&path).expect("log body");
        assert!(
            body.contains("…[truncated]"),
            "an 80 KB request dump is bounded at the sink"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_sink_refuses_over_cap_fields() {
        let dir = temp_dir("cap");
        let path = dir.join("events.jsonl");
        let sink = FileSink::open(path.clone(), DebugLevel::Trace);
        let over: Vec<DebugField> = (0..=shadow_protocol::DEBUG_FIELDS_MAX)
            .map(|index| DebugField {
                key: "k".to_owned(),
                value: index.to_string(),
            })
            .collect();
        sink.emit(DebugEvent::new(DebugChannel::Tools, "over").with_fields(over));
        sink.emit(row(DebugChannel::Loop, "kept"));
        let body = std::fs::read_to_string(&path).expect("log body");
        assert_eq!(
            body.lines().count(),
            1,
            "the over-cap row is refused, the next one still lands: {body}"
        );
        assert!(body.contains("kept"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_sink_rotation_keeps_the_live_file_live() {
        // The defect this pins: opening the replacement handle BEFORE the
        // rename handed the sink the inode being rotated away, so every row
        // after the first rotation landed in `events.jsonl.1`, `events.jsonl`
        // stopped existing, and the NEXT rotation renamed a fresh empty file
        // over the retained history. Driven by shrinking the cap instead of
        // writing 8 MiB.
        let dir = temp_dir("rotate");
        let path = dir.join("events.jsonl");
        let sink = FileSink::open(path.clone(), DebugLevel::Trace);
        // Fill past the cap with two rows, then force one rotation.
        std::fs::write(
            &path,
            vec![b'x'; usize::try_from(EVENTS_MAX_BYTES).expect("cap")],
        )
        .expect("padding writes");
        sink.emit(row(DebugChannel::Loop, "trigger"));
        sink.emit(row(DebugChannel::Loop, "after-rotation"));

        assert!(path.is_file(), "the live log exists after rotating");
        let live = std::fs::read_to_string(&path).expect("live log reads");
        assert!(
            live.contains("after-rotation"),
            "the post-rotation row lands in the LIVE file: {live:?}"
        );
        let rotated = std::fs::read_to_string(path.with_extension("jsonl.1"))
            .expect("the rotated tail exists");
        assert!(
            rotated.contains("trigger") && !rotated.contains("after-rotation"),
            "the trigger row belongs to the rotated generation, the next row does not: {rotated:?}"
        );

        // A second rotation must not destroy the generation it replaces, and
        // the live file must keep receiving rows afterwards.
        std::fs::write(
            &path,
            vec![b'y'; usize::try_from(EVENTS_MAX_BYTES).expect("cap")],
        )
        .expect("padding writes");
        sink.emit(row(DebugChannel::Loop, "second-rotation"));
        sink.emit(row(DebugChannel::Loop, "after-second"));
        let live = std::fs::read_to_string(&path).expect("live log reads");
        assert!(live.contains("after-second"), "{live:?}");
        let rotated = std::fs::read_to_string(path.with_extension("jsonl.1"))
            .expect("the rotated tail exists");
        assert!(
            rotated.starts_with("yy")
                && rotated.contains("second-rotation")
                && !rotated.contains("after-second"),
            "the newest generation replaced the older one: {rotated:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_file_sink_reopens_once_the_path_recovers() {
        // A sink that opens onto an unusable path keeps the inert handle and
        // retries on the next row, so a transient cause (a directory squatting
        // on the file during startup, a mount that appears later) does not
        // leave the session's log dead for the rest of the process. The
        // write-error half of the same path is structurally identical (both
        // branches assign `None`), but a write error cannot be produced
        // portably in a unit test: on unix a handle to an unlinked inode keeps
        // accepting writes.
        let dir = temp_dir("heal");
        let path = dir.join("events.jsonl");
        std::fs::create_dir(&path).expect("directory squats on the path");
        let sink = FileSink::open(path.clone(), DebugLevel::Trace);
        assert!(!sink.is_open(), "the squatted path opens no handle");
        sink.emit(row(DebugChannel::Loop, "lost"));
        std::fs::remove_dir(&path).expect("the squatter goes away");
        sink.emit(row(DebugChannel::Loop, "healed"));
        let body = std::fs::read_to_string(&path).expect("log body");
        assert!(body.contains("healed"), "{body}");
        assert!(!body.contains("lost"), "{body}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_tail_at_reads_rotated_tail_first() {
        let dir = temp_dir("tail");
        let path = dir.join("events.jsonl");
        std::fs::write(path.with_extension("jsonl.1"), "{\"a\":1}\n").expect("rotated tail");
        std::fs::write(&path, "{\"a\":2}\n{\"a\":3}\n").expect("live file");
        let rows = FileSink::tail_at(&path, 10);
        assert_eq!(rows.len(), 3, "both halves are read: {rows:?}");
        let rows = FileSink::tail_at(&path, 2);
        assert_eq!(rows.len(), 2, "the limit keeps the NEWEST rows");
        assert!(rows[1].contains("\"a\":3"), "newest last: {rows:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_broadcast_sink_fans_out_to_every_subscriber() {
        let sink = BroadcastSink::new(DebugLevel::Trace, 16);
        let mut first = sink.subscribe();
        let mut second = sink.subscribe();
        assert_eq!(sink.receiver_count(), 2);
        sink.emit(row(DebugChannel::Hooks, "hook face=pre_tool_use"));
        for rx in [&mut first, &mut second] {
            let received = rx.try_recv().expect("each subscriber gets the row");
            assert_eq!(received.channel(), DebugChannel::Hooks);
        }
    }

    #[tokio::test]
    async fn test_broadcast_sink_without_subscriber_does_not_fail_the_emitter() {
        let sink = BroadcastSink::new(DebugLevel::Trace, 4);
        // No subscriber: the send error is discarded, not propagated.
        sink.emit(row(DebugChannel::Store, "flush"));
    }

    #[tokio::test]
    async fn test_tee_writes_both_sides() {
        let dir = temp_dir("tee");
        let path = dir.join("events.jsonl");
        let file = std::sync::Arc::new(FileSink::open(path.clone(), DebugLevel::Trace));
        let broadcast = std::sync::Arc::new(BroadcastSink::new(DebugLevel::Trace, 8));
        let mut rx = broadcast.subscribe();
        let tee = Tee::new(DebugLevel::Trace, file, broadcast);
        tee.emit(row(DebugChannel::Context, "prompt memory=0"));
        assert!(
            std::fs::read_to_string(&path)
                .expect("log body")
                .contains("prompt memory=0"),
            "the file side received the row"
        );
        let received = rx.try_recv().expect("the broadcast side received the row");
        assert_eq!(received.message(), "prompt memory=0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_row_text_projection_is_one_format() {
        assert_eq!(
            row_text("provider", "trace", "request model=m"),
            "provider trace request model=m"
        );
        let line = serde_json::json!({
            "channel": "loop", "level": "trace", "message": "turn outcome=ok"
        })
        .to_string();
        assert_eq!(row_text_from_json(&line), "loop trace turn outcome=ok");
    }

    #[test]
    fn test_row_text_from_json_keeps_unparsable_rows_verbatim() {
        // A truncated write must stay visible: dropping it would hide the
        // corruption behind an empty panel.
        assert_eq!(row_text_from_json("{\"channel\":\"lo"), "{\"channel\":\"lo");
    }

    #[test]
    fn test_frame_json_carries_channel_level_and_fields() {
        let event = DebugEvent::new(DebugChannel::Tools, "call tool=read ok=true")
            .field(crate::field::FIELD_DURATION_MS, 12);
        let frame: serde_json::Value =
            serde_json::from_str(&frame_json(&event, DebugLevel::Trace)).expect("frame JSON");
        assert_eq!(frame["type"], "debug");
        assert_eq!(frame["channel"], "tools");
        assert_eq!(frame["level"], "trace");
        assert_eq!(frame["fields"][0]["key"], crate::field::FIELD_DURATION_MS);
    }
}
