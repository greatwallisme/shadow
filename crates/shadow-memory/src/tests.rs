//! Tests for cross-session structured memory (contract 025).

use chrono::{TimeZone, Utc};

use super::{
    DreamPass, INDEX_MAX_BYTES, INDEX_MAX_LINES, MemoryEntry, MemoryError, MemoryStore, MemoryType,
    RECALL_MAX_PICKS, absolutize_dates, sanitize_root,
};

fn temp_base() -> std::path::PathBuf {
    // Each test gets its own directory: tests run in parallel threads within
    // one process, and a shared store would race on the index and the lock.
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("shadow-memory-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp base");
    dir
}

fn store() -> MemoryStore {
    MemoryStore::open(&temp_base(), std::path::Path::new("/root/project/shadow"))
        .expect("store opens")
}

fn entry(name: &str, description: &str, kind: MemoryType, body: &str) -> MemoryEntry {
    MemoryEntry {
        name: name.to_owned(),
        description: description.to_owned(),
        kind,
        body: body.to_owned(),
    }
}

#[test]
fn test_theme_file_frontmatter() {
    let e = entry(
        "user-prefers-uv",
        "prefers uv for Python",
        MemoryType::Feedback,
        "body text",
    );
    let markdown = e.to_markdown();
    let parsed = MemoryEntry::from_markdown(&markdown).expect("parses");
    assert_eq!(parsed.name, "user-prefers-uv");
    assert_eq!(parsed.description, "prefers uv for Python");
    assert_eq!(parsed.kind, MemoryType::Feedback);
    assert_eq!(parsed.body, "body text");
    // An unknown type is rejected.
    let bad = markdown.replace("type: feedback", "type: vector");
    let error = MemoryEntry::from_markdown(&bad).expect_err("invalid type");
    assert!(matches!(error, MemoryError::InvalidType(_)));
}

#[test]
fn test_theme_file_frontmatter_malformed_line_errors() {
    // A frontmatter line without a colon is a user typo: it must error, not
    // be silently skipped (field silently missing).
    let e = entry("t", "hook", MemoryType::Project, "body");
    let markdown = e.to_markdown().replace("type: project", "type project");
    let error = MemoryEntry::from_markdown(&markdown).expect_err("malformed line");
    assert!(matches!(error, MemoryError::MalformedLine(_)));
}

#[test]
fn test_memory_index_limit() {
    let store = store();
    // Fill the index to the cap.
    let lines: Vec<String> = (0..INDEX_MAX_LINES)
        .map(|i| format!("- [topic-{i}](topic-{i}.md) — hook {i}"))
        .collect();
    store.write_index_capped(&lines).expect("write");
    assert_eq!(store.read_index().len(), INDEX_MAX_LINES);
    // Appending one more prunes back under the cap.
    store
        .append(&entry("new-topic", "new hook", MemoryType::Project, "body"))
        .expect("append");
    let index = store.read_index();
    assert!(index.len() <= INDEX_MAX_LINES);
    assert!(index.iter().any(|line| line.contains("new-topic")));
    // The byte cap holds too.
    let big: Vec<String> = vec!["x".repeat(200)];
    store.write_index_capped(&big).expect("write big");
    assert!(
        std::fs::read_to_string(store.index_path())
            .expect("index")
            .len()
            <= INDEX_MAX_BYTES + 200
    );
}

#[test]
fn test_grep_based_recall() {
    let store = store();
    for i in 0..8 {
        store
            .append(&entry(
                &format!("topic-{i}"),
                &format!("hook {i}"),
                MemoryType::Project,
                &format!("needle-{i} payload"),
            ))
            .expect("append");
    }
    let hits = store.grep_recall("needle-3");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "topic-3");
    // A query matching every topic still returns at most 5 per round.
    let all = store.grep_recall("payload");
    assert_eq!(all.len(), RECALL_MAX_PICKS);
    // No vector machinery in the manifest.
    let manifest = include_str!("../Cargo.toml");
    assert!(!manifest.contains("embedding"));
    assert!(!manifest.contains("vector"));
    assert!(!manifest.contains("qdrant"));
}

#[test]
fn test_no_vector_dependency() {
    let manifest = include_str!("../Cargo.toml");
    assert!(!manifest.contains("embedding"));
    assert!(!manifest.contains("vector"));
    assert!(!manifest.contains("qdrant"));
    assert!(!manifest.contains("semantic"));
}

#[test]
fn test_dream_four_phases() {
    let store = store();
    // Redundant entries: a duplicated name plus a stale relative date.
    store
        .append(&entry(
            "dup",
            "first hook",
            MemoryType::Project,
            "alpha body yesterday",
        ))
        .expect("append");
    std::fs::write(
        store.dir().join("dup-2.md"),
        entry("dup", "first hook", MemoryType::Project, "second body").to_markdown(),
    )
    .expect("write duplicate");
    store
        .append(&entry(
            "solo",
            "solo hook",
            MemoryType::Reference,
            "solo body",
        ))
        .expect("append");
    let now = Utc
        .with_ymd_and_hms(2026, 8, 14, 0, 0, 0)
        .single()
        .expect("timestamp");
    let report = DreamPass::run(&store, now).expect("dream pass runs");
    // Consolidate merged the duplicate and absolutized the date.
    let index = store.read_index();
    assert!(index.len() <= INDEX_MAX_LINES);
    assert!(index.iter().any(|line| line.contains("(dup.md)")));
    let merged = std::fs::read_to_string(store.dir().join("dup.md")).expect("dup");
    let expected_yesterday = (now.with_timezone(&chrono::Local).date_naive()
        - chrono::Days::new(1))
    .format("%Y-%m-%d")
    .to_string();
    assert!(
        merged.contains(&expected_yesterday),
        "relative date absolutized to {expected_yesterday}"
    );
    assert_eq!(report.topics, 2);
    assert!(!store.lock_path().exists(), "lock released");
}

#[test]
fn test_dream_absolutizes_dates() {
    // A UTC instant whose local date may differ; the expected absolutes are
    // derived from the same local-date rule the implementation uses.
    let now = Utc
        .with_ymd_and_hms(2026, 8, 14, 0, 0, 0)
        .single()
        .expect("timestamp");
    let local_today = now.with_timezone(&chrono::Local).date_naive();
    let yesterday = (local_today - chrono::Days::new(1))
        .format("%Y-%m-%d")
        .to_string();
    let tomorrow = (local_today + chrono::Days::new(1))
        .format("%Y-%m-%d")
        .to_string();
    let text = "met yesterday, due tomorrow, done today";
    let out = absolutize_dates(text, now);
    assert!(
        out.contains(&yesterday),
        "yesterday -> {yesterday} in {out}"
    );
    assert!(out.contains(&tomorrow), "tomorrow -> {tomorrow} in {out}");
    assert!(
        out.contains(&local_today.format("%Y-%m-%d").to_string()),
        "today -> local date in {out}"
    );
    assert!(!out.contains("yesterday"));
}

#[test]
fn test_replace_case_insensitive_double_close() {
    // The near-distance double occurrence panicked before the fix: the
    // relative find position was mixed into an absolute split index.
    let out = super::replace_case_insensitive("today and today", "today", "2026-08-18");
    assert_eq!(out, "2026-08-18 and 2026-08-18");
}

#[test]
fn test_replace_case_insensitive_double_far() {
    // The far-distance double occurrence silently dropped bytes before the
    // fix — only a full-equality assertion exposes the loss.
    let text = format!("today{}today tail", "x".repeat(200));
    let expected = format!("D{}D tail", "x".repeat(200));
    let out = super::replace_case_insensitive(&text, "today", "D");
    assert_eq!(out, expected);
}

#[test]
fn test_replace_case_insensitive_triple() {
    // Three occurrences exercise the third loop iteration: every occurrence
    // replaces and the output is byte-for-byte equal to the expectation.
    let out =
        super::replace_case_insensitive("yesterday, yesterday and yesterday", "yesterday", "D");
    assert_eq!(out, "D, D and D");
}

#[test]
fn test_replace_case_insensitive_mixed_case() {
    let out = super::replace_case_insensitive("Today and TODAY and today", "today", "D");
    assert_eq!(out, "D and D and D");
}

#[test]
fn test_dream_survives_double_relative_dates() {
    // A topic body carrying the same relative date twice used to panic the
    // Consolidate phase; the dream must complete with both occurrences
    // absolutized (no half-replaced, byte-losing form).
    let store = store();
    store
        .append(&entry(
            "rel-dates",
            "double relative dates",
            MemoryType::Project,
            "met yesterday, deployed yesterday",
        ))
        .expect("append");
    let now = Utc
        .with_ymd_and_hms(2026, 8, 14, 0, 0, 0)
        .single()
        .expect("timestamp");
    let report = DreamPass::run(&store, now).expect("dream survives double dates");
    let topic = std::fs::read_to_string(store.dir().join("rel-dates.md")).expect("topic");
    let expected = (now.with_timezone(&chrono::Local).date_naive() - chrono::Days::new(1))
        .format("%Y-%m-%d")
        .to_string();
    assert_eq!(
        topic.matches(&expected).count(),
        2,
        "both occurrences absolutized in {topic}"
    );
    assert!(!topic.to_ascii_lowercase().contains("yesterday"));
    assert_eq!(report.topics, 1);
}

#[test]
fn test_consolidate_lock() {
    let store = store();
    store
        .append(&entry("a", "hook a", MemoryType::Project, "body"))
        .expect("append");
    let now = Utc::now();
    // A fresh lock blocks the second pass.
    std::fs::write(store.lock_path(), now.to_rfc3339()).expect("lock");
    let blocked = DreamPass::run(&store, now).expect_err("second pass blocked");
    assert!(matches!(blocked, MemoryError::Locked));
    // A stale lock (older than 1h) is broken and the pass proceeds.
    let stale = now - chrono::Duration::hours(2);
    std::fs::write(store.lock_path(), stale.to_rfc3339()).expect("stale lock");
    DreamPass::run(&store, now).expect("stale lock broken");
}

#[test]
fn test_consolidate_lock_exclusive_create() {
    // Acquisition is exclusive creation (O_EXCL / CREATE_NEW): among two
    // racing acquirers exactly one wins — the read-check-write TOCTOU where
    // both pass the staleness check and both proceed is impossible.
    let store = store();
    store
        .append(&entry("a", "hook a", MemoryType::Project, "body"))
        .expect("append");
    let now = Utc::now();
    // First acquire succeeds; the file exists.
    DreamPass::acquire_lock(&store, now).expect("first acquisition");
    assert!(store.lock_path().exists());
    // Second acquisition on the fresh lock is rejected without removing it.
    let second = DreamPass::acquire_lock(&store, now);
    assert!(matches!(second, Err(MemoryError::Locked)));
    assert!(store.lock_path().exists(), "loser must not steal the lock");
    std::fs::remove_file(store.lock_path()).expect("cleanup");
}

#[test]
fn test_sanitize_root() {
    // Path separators collapse to dashes; leading/trailing dashes trim.
    assert_eq!(
        sanitize_root(std::path::Path::new("/root/project/shadow")),
        "root-project-shadow"
    );
    assert_eq!(sanitize_root(std::path::Path::new("/")), "default");
    let weird = sanitize_root(std::path::Path::new("///"));
    assert_eq!(weird, "default");
}

#[test]
fn test_auto_consolidate_on_session_end() {
    // The automatic sink: a session end with corrections and preferences
    // writes topic files and index lines through the same store API the
    // restricted fork subagent uses.
    let store = store();
    let sink = |entries: Vec<MemoryEntry>| {
        for e in entries {
            store.append(&e).expect("append");
        }
    };
    sink(vec![
        entry(
            "correction-no-emoji",
            "no emoji in deliverables",
            MemoryType::Feedback,
            "user corrected emoji usage",
        ),
        entry(
            "prefers-absolute-paths",
            "docs use absolute paths",
            MemoryType::Feedback,
            "deliverables must use absolute local paths",
        ),
    ]);
    let index = store.read_index();
    assert!(
        index
            .iter()
            .any(|line| line.contains("correction-no-emoji"))
    );
    assert!(
        index
            .iter()
            .any(|line| line.contains("prefers-absolute-paths"))
    );
    // Topic files exist under the sanitized project memory directory.
    assert!(store.dir().join("correction-no-emoji.md").exists());
    assert!(
        store
            .dir()
            .to_string_lossy()
            .contains("projects/root-project-shadow/memory")
    );
}
