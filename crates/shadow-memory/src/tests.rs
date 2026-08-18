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

// ---------------------------------------------------------------------------
// Contract 103: memory topic names are sanitized against path traversal, from
// a single source shared by both write paths (append and the dream pass).
// ---------------------------------------------------------------------------

use super::safe_topic_name;

#[test]
fn test_memory_name_rejects_path_traversal() {
    // Names carrying path separators, dot segments, control chars, or that are
    // empty/whitespace must be REJECTED — never written outside the store
    // (contract 103).
    for bad in [
        "../evil",
        "./x",
        "..",
        "a/b",
        "a\\b",
        ".hidden",
        "with space",
        "tab\there",
        "",
    ] {
        let store = store();
        let result = store.append(&entry(bad, "d", MemoryType::Project, "body"));
        assert!(
            matches!(result, Err(MemoryError::InvalidName(_))),
            "name {bad:?} must be rejected as an unsafe path component"
        );
    }
    // No traversal landing appeared outside the store: the store dir holds no
    // `evil.md` at its parent.
    let store = store();
    let _ = store.append(&entry("../evil", "d", MemoryType::Project, "body"));
    assert!(
        !store
            .dir()
            .parent()
            .is_some_and(|p| p.join("evil.md").exists()),
        "no traversal file landed outside the store"
    );
}

#[test]
fn test_memory_legal_name_passthrough() {
    // Legal names are unchanged by the sanitizer (it only refuses, never
    // rewrites, contract 103).
    for good in ["memory-project", "shadow-m3-review", "a", "A_b-9"] {
        assert_eq!(safe_topic_name(good).as_deref(), Some(good));
        let store = store();
        store
            .append(&entry(good, "d", MemoryType::Project, "body"))
            .expect("legal name appends");
        assert!(store.dir().join(format!("{good}.md")).exists());
    }
}

#[test]
fn test_memory_dream_phase_sanitizes_names_too() {
    // The dream pass's consolidate write path goes through the SAME sanitizer
    // as `append` — a hand-edited on-disk topic file with a traversal name is
    // refused there too (contract 103, single source).
    let store = store();
    store
        .append(&entry("legit-topic", "d", MemoryType::Project, "body"))
        .expect("legal append");
    // Hand-craft a malicious topic file directly on disk (bypassing append).
    let malicious = entry("../escape", "d", MemoryType::Project, "body");
    std::fs::write(store.dir().join("planted.md"), malicious.to_markdown())
        .expect("plant a malicious topic file");
    let now = Utc.timestamp_opt(1_700_000_000, 0).single().expect("ts");
    let result = DreamPass::run(&store, now);
    assert!(
        matches!(result, Err(MemoryError::InvalidName(_))),
        "the dream pass refuses a traversal name from a planted file"
    );
    // Nothing escaped the store.
    assert!(
        !store
            .dir()
            .parent()
            .is_some_and(|p| p.join("escape.md").exists()),
        "no traversal file landed outside the store from the dream pass"
    );
}

#[test]
fn test_dream_pass_validate_before_write() {
    // A dream pass whose consolidated entries contain an invalid name must
    // fail BEFORE any topic file is written: the good entry's file stays
    // byte-identical (no partial write without its index line, contract
    // 118). The good file sorts before the planted malicious one, so a
    // write-while-validating implementation would rewrite it first.
    let store = store();
    let good = entry(
        "good-topic",
        "d",
        MemoryType::Project,
        "body: saw it yesterday",
    );
    store.append(&good).expect("legal append");
    let malicious = entry("../escape", "d", MemoryType::Project, "body");
    std::fs::write(store.dir().join("planted.md"), malicious.to_markdown()).expect("plant");
    let before =
        std::fs::read_to_string(store.dir().join("good-topic.md")).expect("read the good file");
    let now = Utc.timestamp_opt(1_700_000_000, 0).single().expect("ts");
    let result = DreamPass::run(&store, now);
    assert!(
        matches!(result, Err(MemoryError::InvalidName(_))),
        "an invalid consolidated name fails the pass"
    );
    let after =
        std::fs::read_to_string(store.dir().join("good-topic.md")).expect("read the good file");
    assert_eq!(
        before, after,
        "no topic file was rewritten before the failure (validate-before-write)"
    );
}

#[test]
fn test_memory_sanitize_single_source() {
    // Structural guard: the production source joins a topic path from a name
    // ONLY through `safe_topic_name` — no second `dir.join(format!("{}.md"`
    // over a raw `entry.name` may exist (contract 103, single source).
    let source = include_str!("lib.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    // Every topic-path join uses the sanitized `name` binding, not the raw
    // `entry.name`.
    assert!(
        !production.contains("dir.join(format!(\"{}.md\", entry.name))"),
        "no raw entry.name reaches a topic-path join"
    );
    assert!(
        production.contains("fn safe_topic_name"),
        "the single sanitizer exists"
    );
}

#[test]
fn test_append_and_index() {
    // Zero-regression for contract 103: a legal append lands the topic file
    // and its index line under the sanitized store directory.
    let store = store();
    store
        .append(&entry(
            "alpha-topic",
            "first hook",
            MemoryType::Project,
            "body",
        ))
        .expect("append");
    assert!(store.dir().join("alpha-topic.md").exists());
    let index = store.read_index();
    assert!(index.iter().any(|line| line.contains("alpha-topic")));
    // A second append adds a sibling line without dropping the first.
    store
        .append(&entry(
            "beta-topic",
            "second hook",
            MemoryType::Project,
            "body",
        ))
        .expect("append second");
    let index = store.read_index();
    assert!(index.iter().any(|line| line.contains("alpha-topic")));
    assert!(index.iter().any(|line| line.contains("beta-topic")));
}

// ---------------------------------------------------------------------------
// Contract 109: the index line format and the dedup key share one coordinate
// system (`index_line` single source, `(name.md)` form), and the file path,
// line and key all use the sanitized name.
// ---------------------------------------------------------------------------

#[test]
fn test_append_same_topic_dedups_index() {
    // Re-appending the same topic replaces its index line instead of piling
    // up duplicates (the old line format `(name)` never matched the dedup
    // search `(name.md)` — contract 109).
    let store = store();
    store
        .append(&entry(
            "alpha-topic",
            "first hook",
            MemoryType::Project,
            "body",
        ))
        .expect("append");
    store
        .append(&entry(
            "alpha-topic",
            "updated hook",
            MemoryType::Project,
            "body",
        ))
        .expect("append again");
    let index = store.read_index();
    assert_eq!(
        index
            .iter()
            .filter(|line| line.contains("alpha-topic"))
            .count(),
        1,
        "a re-appended topic has exactly one index line: {index:?}"
    );
    assert!(
        index.iter().any(|line| line.contains("(alpha-topic.md)")),
        "the line uses the unified (name.md) form: {index:?}"
    );
}

#[test]
fn test_append_trimmed_name_index_matches_file() {
    // A whitespace-padded name is trimmed by the sanitizer; the file, the
    // index line and the dedup key all use the SAME trimmed name (contract
    // 109 coordinate unity — the old code wrote the trimmed file but indexed
    // the raw name).
    let store = store();
    store
        .append(&entry(
            " padded ",
            "whitespace hook",
            MemoryType::Project,
            "body",
        ))
        .expect("append");
    assert!(
        store.dir().join("padded.md").exists(),
        "the file lands under the trimmed name"
    );
    assert!(
        !store.dir().join(" padded .md").exists(),
        "no file under the raw padded name"
    );
    let index = store.read_index();
    assert!(
        index.iter().any(|line| line.contains("(padded.md)")),
        "the index line references the trimmed file: {index:?}"
    );
}

#[test]
fn test_index_file_lines_uniform_format() {
    // Every index line is the unified `(name.md)` form — no bare `(name)`
    // lines from the old append format may mix in (contract 109 file-output
    // dimension).
    let store = store();
    for topic in ["one-topic", "two-topic", "three-topic"] {
        store
            .append(&entry(topic, "hook", MemoryType::Project, "body"))
            .expect("append");
    }
    let index = store.read_index();
    assert!(!index.is_empty());
    for line in &index {
        assert!(
            line.contains(".md)"),
            "every index line uses the (name.md) form: {line}"
        );
        assert!(
            !line.contains("— ") || line.starts_with("- ["),
            "line shape is a topic entry: {line}"
        );
    }
}

#[test]
fn test_index_line_single_source() {
    // Structural guard: the index line format is built by ONE `index_line`
    // function used by both write paths — a second hand-written format string
    // would let the line and the dedup key drift again (contract 109
    // reverse-implementation capture).
    let source = include_str!("lib.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        production.contains("fn index_line("),
        "the single index-line builder exists"
    );
    assert!(
        !production.contains("format!(\"- [{}]({}) — {}\"")
            && !production.contains("format!(\"- [{}]({}.md) — {}\""),
        "no second hand-written index-line format string"
    );
}
