//! The compact activity-log projection — the dream reflection's primary
//! data source (the CC KAIROS `logs/` layer): one digest line per session
//! event, prefix-coded (`>` user, `<` assistant, `.` tool, `##` session
//! head), folded into per-day files under the memory directory's `logs/`.
//!
//! Reading raw session JSONL burns the reflection's token budget on JSON
//! envelopes (one tool-result line alone can dwarf a whole digest file);
//! the digest carries the same signal at line density. The session store
//! stays the durable record — the projection is derived, rebuildable, and
//! the digest lines point at the JSONL for narrow grep follow-ups.

use std::collections::BTreeMap;
use std::io::{BufRead, Write as _};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use shadow_memory::MemoryStore;
use shadow_protocol::{Event, EventKind};

/// Per-line character budget: a digest line points at signal, it does not
/// carry it — an over-long user prompt or argument blob clips on a char
/// boundary with an ellipsis (the same boundary discipline the index lines
/// use).
const LINE_MAX_CHARS: usize = 200;

/// The tool-argument snippet budget inside a `.` line (the full arguments
/// stay in the JSONL transcript).
const ARGS_SNIPPET_CHARS: usize = 80;

/// Session files newer than this window are projected; anything older is
/// behind the dream prompt's own "most recent 1-3 days" reading window, so
/// digest lines for it would never be read.
const SESSION_LOOKBACK_DAYS: i64 = 3;

/// Hard cap on session files examined per projection (newest mtime first):
/// a store with hundreds of old sessions must not turn one dream into a
/// whole-store replay.
const MAX_SESSION_FILES: usize = 20;

/// The projection outcome: the directory the dream prompt names as its
/// digest source, plus the failure reason when the projection degraded —
/// `None` logs everything projected; `Some` means the pass falls back to
/// transcripts alone (or keeps a partial digest), and the reason rides the
/// pass diagnostics, never a silent loss (the MEM-6 lesson).
pub(crate) struct ActivityLogProjection {
    pub logs_dir: PathBuf,
    pub error: Option<String>,
}

/// The per-session projection cursor, persisted beside the digest files:
/// session file name -> last projected event `seq`. A crash between the
/// digest append and the cursor write re-projects at most the tail lines;
/// the cursor.tmp + rename swap keeps the write itself atomic.
#[derive(Debug, Default, serde::Deserialize, serde::Serialize)]
struct ActivityCursor {
    sessions: std::collections::HashMap<String, u64>,
}

/// Projects the recent session files into the per-day digest files under
/// `<memory dir>/logs/YYYY/MM/YYYY-MM-DD.md` and returns where they live.
/// The `logs/` subdirectory is invisible to the topic scan (top-level
/// `.md` names only), so digest files can never enter the index or the
/// settle.
pub(crate) fn project(
    store: &MemoryStore,
    transcript_dir: &Path,
    now: DateTime<Utc>,
) -> ActivityLogProjection {
    let logs_dir = store.dir().join("logs");
    let degrade = |error: String| ActivityLogProjection {
        logs_dir: transcript_dir.to_path_buf(),
        error: Some(error),
    };
    // The digest root exists before anything else reads or writes into it
    // (the cursor write below needs it even on a fully-empty projection).
    if let Err(error) = std::fs::create_dir_all(&logs_dir) {
        return degrade(format!("cannot create the activity-log dir: {error}"));
    }
    let sessions_dir = transcript_dir.join("sessions");
    if !sessions_dir.is_dir() {
        // No session store beside the memory dir (a bare store fixture):
        // nothing to project and nothing wrong — the digest is simply empty.
        return ActivityLogProjection {
            logs_dir,
            error: None,
        };
    }
    let cursor_path = logs_dir.join(".activity-cursor.json");
    let mut cursor = std::fs::read(&cursor_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ActivityCursor>(&bytes).ok())
        .unwrap_or_default();
    // Newest-mtime first, capped; a file already carrying a cursor entry
    // stays in scope regardless of age (a session resumed after a pause
    // must keep appending to its digest).
    let mut candidates: Vec<(PathBuf, std::time::SystemTime)> = sessions_dir
        .read_dir()
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|path| {
            let mtime = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()?;
            Some((path, mtime))
        })
        .collect();
    candidates.sort_by_key(|&(_, mtime)| std::cmp::Reverse(mtime));
    candidates.truncate(MAX_SESSION_FILES);
    let lookback = chrono::Duration::days(SESSION_LOOKBACK_DAYS);
    let mut per_day: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (path, mtime) in &candidates {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let last = cursor.sessions.get(name).copied();
        let in_window = mtime
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|age| DateTime::from_timestamp(age.as_secs() as i64, 0))
            .is_some_and(|mtime| now.signed_duration_since(mtime) <= lookback);
        if !in_window && last.is_none() {
            continue;
        }
        let session_id = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("session");
        if let Some(max_seq) = project_session_file(path, session_id, last, &mut per_day) {
            // A zero high-water means the read yielded nothing parseable (a
            // just-created or still-flushing session file): leaving the
            // cursor unset keeps `header_pending` armed, so the session head
            // lands with the first real digest line instead of being lost to
            // an empty first read (seq is 1-based, so any parsed event
            // exceeds it).
            if max_seq > 0 {
                cursor.sessions.insert(name.to_owned(), max_seq);
            }
        }
    }
    // Past-cursor entries for files that vanished only accumulate; prune
    // them so the cursor stays proportional to the store.
    cursor
        .sessions
        .retain(|name, _| sessions_dir.join(name).exists());
    if let Err(error) = write_digest_days(&logs_dir, &per_day) {
        return degrade(format!("cannot write the activity digest: {error}"));
    }
    // Days that received no event this run are never re-written, so a day
    // that grew oversized BEFORE the budget existed would stay oversized for
    // ever (measured: 213–384 KB per day on this machine). Stat-only in the
    // steady state; the read happens only for a file over budget.
    if let Err(error) = cap_oversized_days(&logs_dir) {
        return degrade(format!("cannot cap the activity digest: {error}"));
    }
    if let Err(error) = write_cursor(&cursor_path, &cursor) {
        return degrade(format!("cannot advance the activity-log cursor: {error}"));
    }
    ActivityLogProjection {
        logs_dir,
        error: None,
    }
}

/// Projects one session file into the per-day buffers, returning the new
/// high-water `seq` — `None` when the file could not be read at all (the
/// cursor for it stays untouched, so the next pass retries it).
fn project_session_file(
    path: &Path,
    session_id: &str,
    last: Option<u64>,
    per_day: &mut BTreeMap<String, Vec<String>>,
) -> Option<u64> {
    let file = std::fs::File::open(path).ok()?;
    let mut max_seq = last.unwrap_or(0);
    let mut header_pending = last.is_none();
    for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(event) = serde_json::from_str::<Event>(&line) else {
            continue;
        };
        if event.seq <= max_seq {
            continue;
        }
        if let Some(digest) = digest_line(&event) {
            if header_pending {
                header_pending = false;
                let short: String = session_id.chars().take(8).collect();
                per_day.entry(day_of(event.ts)).or_default().push(format!(
                    "## {} session {}",
                    event.ts.format("%H:%M"),
                    short
                ));
            }
            per_day.entry(day_of(event.ts)).or_default().push(digest);
        }
        max_seq = event.seq;
    }
    Some(max_seq)
}

/// Per-day digest byte budget. Measured on this machine before the cap: one
/// day's digest reached 213–384 KB (2.1k–3.8k lines), and the dream prompt
/// told the reflection to read the most recent 1–3 days — so a single pass
/// pulled ~0.6–1 MB of digest into a forked session on top of the inherited
/// conversation, and then ran out of its whole budget before it could write
/// anything. The digest exists to point at signal: past this budget the
/// OLDEST lines are dropped and the file says so, so the pass always reads a
/// bounded, recent window.
pub(crate) const DAY_MAX_BYTES: usize = 48 * 1024;

/// The marker written at the head of a truncated day file, so a reader can
/// tell a short day from a capped one.
fn truncation_marker(dropped: usize) -> String {
    format!(
        "> [digest truncated: {dropped} older line(s) dropped at the {DAY_MAX_BYTES}-byte daily budget]"
    )
}

/// Appends each day's new digest lines to `logs/YYYY/MM/YYYY-MM-DD.md`, then
/// trims the day file back under [`DAY_MAX_BYTES`] by dropping its oldest
/// lines (a day bucket is chronological, so the tail is the newest signal).
fn write_digest_days(
    logs_dir: &Path,
    per_day: &BTreeMap<String, Vec<String>>,
) -> Result<(), String> {
    for (day, lines) in per_day {
        let parts: Vec<&str> = day.split('-').collect();
        let year = parts.first().copied().unwrap_or("other");
        let month = parts.get(1).copied().unwrap_or("day");
        let day_dir = logs_dir.join(year).join(month);
        std::fs::create_dir_all(&day_dir)
            .map_err(|error| format!("cannot create {year}/{month}: {error}"))?;
        let day_path = day_dir.join(format!("{day}.md"));
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&day_path)
            .map_err(|error| format!("cannot open {day}: {error}"))?;
        for line in lines {
            writeln!(file, "{line}").map_err(|error| format!("cannot append {day}: {error}"))?;
        }
        drop(file);
        cap_day_file(&day_path)?;
    }
    Ok(())
}

/// Caps every day file under `logs/` that exceeded [`DAY_MAX_BYTES`],
/// including days no session touched this run. Best-effort per file: one
/// unreadable or unwritable day must not fail the whole projection.
fn cap_oversized_days(logs_dir: &Path) -> Result<(), String> {
    for year in std::fs::read_dir(logs_dir).into_iter().flatten().flatten() {
        let year_dir = year.path();
        if !year_dir.is_dir() {
            continue;
        }
        for month in std::fs::read_dir(&year_dir).into_iter().flatten().flatten() {
            let month_dir = month.path();
            if !month_dir.is_dir() {
                continue;
            }
            for day in std::fs::read_dir(&month_dir)
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = day.path();
                if path.extension().is_none_or(|ext| ext != "md") {
                    continue;
                }
                let oversized =
                    std::fs::metadata(&path).is_ok_and(|meta| meta.len() > DAY_MAX_BYTES as u64);
                if oversized {
                    cap_day_file(&path)?;
                }
            }
        }
    }
    Ok(())
}

/// Trims one day file to [`DAY_MAX_BYTES`] from the tail. Byte-identical
/// content skips the rewrite, so a day under budget costs one read.
fn cap_day_file(day_path: &Path) -> Result<(), String> {
    let Ok(content) = std::fs::read_to_string(day_path) else {
        return Ok(());
    };
    if content.len() <= DAY_MAX_BYTES {
        return Ok(());
    }
    let lines: Vec<&str> = content.lines().collect();
    // Walk from the end so the newest lines survive; a previous truncation
    // marker is not content — it is rewritten below and never counted.
    let total_lines = lines
        .iter()
        .filter(|line| !line.starts_with("> [digest truncated:"))
        .count();
    let mut kept: Vec<&str> = Vec::new();
    let mut bytes = 0usize;
    for line in lines.iter().rev() {
        if line.starts_with("> [digest truncated:") {
            continue;
        }
        let cost = line.len() + 1;
        if bytes + cost > DAY_MAX_BYTES {
            break;
        }
        bytes += cost;
        kept.push(line);
    }
    let dropped = total_lines - kept.len();
    if dropped == 0 {
        return Ok(());
    }
    kept.reverse();
    let mut rendered = truncation_marker(dropped);
    rendered.push('\n');
    for line in kept {
        rendered.push_str(line);
        rendered.push('\n');
    }
    std::fs::write(day_path, rendered)
        .map_err(|error| format!("cannot trim the day digest: {error}"))
}

/// Swaps the cursor file atomically (tmp + rename): a torn cursor costs at
/// most a re-projection of the tail lines, never a corrupt digest.
fn write_cursor(cursor_path: &Path, cursor: &ActivityCursor) -> Result<(), String> {
    let bytes = serde_json::to_vec(cursor).map_err(|error| format!("cursor serialize: {error}"))?;
    let tmp = cursor_path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|error| format!("cursor write: {error}"))?;
    std::fs::rename(&tmp, cursor_path).map_err(|error| format!("cursor swap: {error}"))
}

/// The day bucket for one event (`YYYY-MM-DD`, UTC — the same clock the
/// session timestamps carry, so bucketing never disagrees with the line
/// times).
fn day_of(ts: DateTime<Utc>) -> String {
    ts.format("%Y-%m-%d").to_string()
}

/// Renders one event as its digest line, or `None` for the kinds the
/// digest does not carry (streaming deltas, reasoning, lifecycle and
/// usage faces, successful tool results — the call line already carries
/// the intent; the digest adds results only when they FAILED).
fn digest_line(event: &Event) -> Option<String> {
    let time = event.ts.format("%H:%M");
    match &event.kind {
        EventKind::UserPrompt { text, .. } => Some(format!("> {time} {}", clip(&fold(text)))),
        EventKind::Steer { instruction } => {
            Some(format!("> {time} [steer] {}", clip(&fold(instruction))))
        }
        EventKind::AssistantText { text, .. } => Some(format!("< {time} {}", clip(&fold(text)))),
        EventKind::ToolCall {
            tool_name,
            arguments,
            ..
        } => Some(format!(
            ". {time} {tool_name} {}",
            clip_with(&fold(&arguments.to_string()), ARGS_SNIPPET_CHARS)
        )),
        EventKind::ToolResult {
            ok: false,
            tool_name,
            ..
        } => Some(format!(
            ". {time} {} failed",
            tool_name.clone().unwrap_or_default()
        )),
        _ => None,
    }
}

/// Collapses whitespace runs (newlines, tabs, control padding) into single
/// spaces so one event stays one digest line.
fn fold(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Clips to [`LINE_MAX_CHARS`] on a char boundary with an ellipsis.
fn clip(text: &str) -> String {
    clip_with(text, LINE_MAX_CHARS)
}

/// Clips to a char-boundary budget with an ellipsis. Shared beyond the
/// digest: the settle's parse-reason diagnostics carry model-authored bytes
/// (`MalformedLine` echoes the offending line verbatim) and ride the same
/// fragment budget discipline.
pub(crate) fn clip_with(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let clipped: String = text.chars().take(max).collect();
    format!("{clipped}…")
}
