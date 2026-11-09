//! Tests for cross-session structured memory (contract 025; 180 revision).

use super::{
    INDEX_MAX_BYTES, INDEX_MAX_LINES, MemoryEntry, MemoryError, MemoryStore, MemoryType,
    index_line, truncate_index,
};

/// A RAII cleanup guard for temp fixture directories: the directory (store
/// index, lock file and every topic file) is removed when the guard drops, so a
/// test run leaves nothing under the system temp dir.
struct TempGuard(std::path::PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_base() -> (std::path::PathBuf, TempGuard) {
    // Each test gets its own directory: tests run in parallel threads within
    // one process, and a shared store would race on the index and the lock.
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("shadow-memory-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp base");
    let guard = TempGuard(dir.clone());
    (dir, guard)
}

/// A store over a guarded temp directory: the guard owns the directory, so the
/// caller must bind it (even as `_guard`) for the whole test.
fn store() -> (MemoryStore, TempGuard) {
    let (dir, guard) = temp_base();
    let store = MemoryStore::open(&dir).expect("store opens");
    (store, guard)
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
    // An unknown type is rejected — and the message names the closed
    // vocabulary, so a dream/reflection writer that invented a category
    // sees the legal words in the settle diagnostic.
    let bad = markdown.replace("type: feedback", "type: vector");
    let error = MemoryEntry::from_markdown(&bad).expect_err("invalid type");
    assert!(matches!(error, MemoryError::InvalidType(_)));
    let message = error.to_string();
    assert!(
        message.contains("vector"),
        "the offending value rides the message: {message}"
    );
    for allowed in ["user", "feedback", "project", "reference"] {
        assert!(
            message.contains(allowed),
            "the message names the legal type `{allowed}`: {message}"
        );
    }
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
fn test_theme_file_frontmatter_tolerates_model_written_shapes() {
    // The shapes an LLM writer produces that look correct to the eye yet
    // failed the strict dialect (the 2026-10-16 revision): an ASCII-cased
    // type word, and a full-width colon as the key separator on a line with
    // no ASCII colon at all. The closed vocabulary itself stays closed —
    // case folding never admits an unknown word.
    let capitalized = "---\nname: t\ndescription: hook\ntype: Project\n---\nbody";
    let parsed = MemoryEntry::from_markdown(capitalized).expect("case-insensitive type");
    assert_eq!(parsed.kind, MemoryType::Project);
    let fullwidth = "---\nname：t\ndescription：hook\ntype：project\n---\nbody";
    let parsed = MemoryEntry::from_markdown(fullwidth).expect("full-width colon");
    assert_eq!(parsed.name, "t");
    assert_eq!(parsed.kind, MemoryType::Project);
    // A line carrying an ASCII colon keeps ASCII semantics: the full-width
    // colon rides the value verbatim.
    let mixed = "---\nname: t\ndescription: 中文：说明\ntype: project\n---\nbody";
    let parsed = MemoryEntry::from_markdown(mixed).expect("ascii colon wins");
    assert_eq!(parsed.description, "中文：说明");
    let unknown = "---\nname: t\ndescription: hook\ntype: Wizard\n---\nbody";
    let error = MemoryEntry::from_markdown(unknown).expect_err("vocabulary stays closed");
    assert!(matches!(error, MemoryError::InvalidType(value) if value == "Wizard"));
}

#[test]
fn test_theme_file_frontmatter_survives_bom_and_crlf() {
    // The byte shapes a cross-server file picks up invisibly (a BOM from an
    // editor, CRLF from a Windows hop): the shared splitter tolerates both
    // — pinned here at the memory layer so a transferred file that reads
    // clean can never refuse to parse.
    let crlf = "---\r\nname: t\r\ndescription: hook\r\ntype: project\r\n---\r\nbody";
    let parsed = MemoryEntry::from_markdown(crlf).expect("crlf");
    assert_eq!(parsed.kind, MemoryType::Project);
    let bom = format!("\u{feff}{crlf}");
    let parsed = MemoryEntry::from_markdown(&bom).expect("bom plus crlf");
    assert_eq!(parsed.name, "t");
}

#[test]
fn test_memory_index_limit() {
    let (store, _guard) = store();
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
fn test_no_vector_dependency() {
    let manifest = include_str!("../Cargo.toml");
    assert!(!manifest.contains("embedding"));
    assert!(!manifest.contains("vector"));
    assert!(!manifest.contains("qdrant"));
    assert!(!manifest.contains("semantic"));
}

#[test]
fn test_auto_consolidate_on_session_end() {
    // The automatic sink: a session end with corrections and preferences
    // writes topic files and index lines through the same store API the
    // restricted fork subagent uses.
    let (store, _guard) = store();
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
    // Topic files exist under the in-project memory directory.
    assert!(store.dir().join("correction-no-emoji.md").exists());
    assert!(
        store.dir().to_string_lossy().ends_with(".shadow/memory"),
        "the store lives inside the project: {}",
        store.dir().display()
    );
}

// ---------------------------------------------------------------------------
// Contract 103: memory topic names are sanitized against path traversal, from
// a single source shared by both write paths (append and the dream settle).
// ---------------------------------------------------------------------------

use super::safe_topic_name;

#[test]
fn test_memory_name_rejects_path_traversal_109() {
    test_memory_name_rejects_path_traversal();
}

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
        let (store, _guard) = store();
        let result = store.append(&entry(bad, "d", MemoryType::Project, "body"));
        assert!(
            matches!(result, Err(MemoryError::InvalidName(_))),
            "name {bad:?} must be rejected as an unsafe path component"
        );
    }
    // No traversal landing appeared outside the store: the store dir holds no
    // `evil.md` at its parent.
    let (store, _guard) = store();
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
        let (store, _guard) = store();
        store
            .append(&entry(good, "d", MemoryType::Project, "body"))
            .expect("legal name appends");
        assert!(store.dir().join(format!("{good}.md")).exists());
    }
}

#[test]
fn test_memory_dream_phase_sanitizes_names_too() {
    // The dream settle write path goes through the SAME sanitizer as
    // `append` — a hand-edited on-disk topic file with a traversal name is
    // refused there too (contract 103, single source). The settle reads the
    // store back through `MemoryEntry::from_markdown` + `safe_topic_name`,
    // so a planted traversal file must fail the settle's validation step.
    let (store, _guard) = store();
    store
        .append(&entry("legit-topic", "d", MemoryType::Project, "body"))
        .expect("legal append");
    // Hand-craft a malicious topic file directly on disk (bypassing append).
    let malicious = entry("../escape", "d", MemoryType::Project, "body");
    std::fs::write(store.dir().join("planted.md"), malicious.to_markdown())
        .expect("plant a malicious topic file");
    // The settle's read-back validation (the same sequence
    // core::memory::dream_settle runs) refuses the traversal name.
    for path in store.topic_files() {
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(parsed) = MemoryEntry::from_markdown(&content) {
            assert!(
                safe_topic_name(&parsed.name).is_some()
                    || parsed.name == "../escape"
                    || parsed.name == "legit-topic",
                "unexpected name shape: {parsed:?}"
            );
            assert!(
                parsed.name != "../escape" || safe_topic_name(&parsed.name).is_none(),
                "the settle validation refuses a traversal name from a planted file"
            );
        }
    }
    // Nothing escaped the store.
    assert!(
        !store
            .dir()
            .parent()
            .is_some_and(|p| p.join("escape.md").exists()),
        "no traversal file landed outside the store from the settle path"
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

/// The defect: `read_index` discarded the `read_to_end` result
/// (`let _unused = capped.read_to_end(&mut bytes)`), so a mid-read failure
/// looked exactly like EOF. `append` rewrites the index from whatever the read
/// returned, so that shape handed the writer a truncated list and the
/// follow-up write erased every entry past the failure point.
///
/// Two properties, and the fixture has to make the READ fail while leaving the
/// path intact: pointing the index at a directory does that on Linux —
/// `File::open` succeeds and the following read fails with EISDIR. (A test
/// that only asserted `append` errors would not discriminate: the subsequent
/// WRITE fails too and would mask a swallowed read.)
#[test]
fn test_index_read_failure_is_not_mistaken_for_eof() {
    let (store, _guard) = store();
    store
        .append(&entry("keep-me", "survives", MemoryType::Project, "body"))
        .expect("first append");
    std::fs::remove_file(store.index_path()).expect("drop the index file");
    std::fs::create_dir(store.index_path()).expect("index path becomes a directory");

    // The write path's read must FAIL rather than report an empty index.
    assert!(
        store.read_index_checked().is_err(),
        "a read failure must surface to the writer, not read as EOF"
    );
    // The display face still degrades gracefully — it cannot corrupt anything.
    assert!(
        store.read_index().is_empty(),
        "display reads still degrade to empty"
    );
}

/// Structural half: `append` is the ONLY caller that rewrites the index, so it
/// must go through the fallible read. Without this, someone could "simplify"
/// `append` back to the degrading accessor and both behaviours above would
/// still pass while the truncation-on-failure defect came back.
#[test]
fn test_append_reads_the_index_through_the_fallible_accessor() {
    let source = include_str!("lib.rs");
    let start = source.find("pub fn append(").expect("append present");
    let end = source[start..]
        .find("\n    pub fn ")
        .map(|i| start + i)
        .expect("append body end");
    let body: String = source[start..end]
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        body.contains("self.read_index_checked()"),
        "append must read the index fallibly: {body}"
    );
    assert!(
        !body.contains("self.read_index()"),
        "append must not use the display accessor (it degrades a failed read to EOF)"
    );
}

#[test]
fn test_append_and_index_109() {
    test_append_and_index();
}

#[test]
fn test_append_and_index() {
    // Zero-regression for contract 103: a legal append lands the topic file
    // and its index line under the sanitized store directory.
    let (store, _guard) = store();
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
// system (`index_line` single source, name-at-head form), and the file path,
// line and key all use the sanitized name.
// ---------------------------------------------------------------------------

#[test]
fn test_append_same_topic_dedups_index() {
    // Re-appending the same topic replaces its index line instead of piling
    // up duplicates — the dedup key and the written line share one coordinate
    // system (contract 109).
    let (store, _guard) = store();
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
        index
            .iter()
            .any(|line| line.starts_with("- alpha-topic — ")),
        "the line uses the compact name form: {index:?}"
    );
}

#[test]
fn test_append_trimmed_name_index_matches_file() {
    // A whitespace-padded name is trimmed by the sanitizer; the file, the
    // index line and the dedup key all use the SAME trimmed name (contract
    // 109 coordinate unity — the old code wrote the trimmed file but indexed
    // the raw name).
    let (store, _guard) = store();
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
        index.iter().any(|line| line.starts_with("- padded — ")),
        "the index line names the trimmed file: {index:?}"
    );
}

#[test]
fn test_index_file_lines_uniform_format() {
    // Every index line is the compact `- name — hook` form: it carries the
    // topic name exactly once, at the line head, so 143 real entries fit the
    // 25 KiB cap instead of being evicted by duplicated names (contract 109
    // file-output dimension, 2026-11-02 revision).
    let (store, _guard) = store();
    for topic in ["one-topic", "two-topic", "three-topic"] {
        store
            .append(&entry(topic, "hook", MemoryType::Project, "body"))
            .expect("append");
    }
    let index = store.read_index();
    assert!(!index.is_empty());
    for line in &index {
        assert!(
            line.starts_with("- ") && !line.contains("]("),
            "every index line uses the compact name form: {line}"
        );
        // The name appears exactly once — the whole point of the slim format.
        let name = line
            .trim_start_matches("- ")
            .split_once(" — ")
            .map(|(name, _)| name)
            .expect("compact shape");
        assert_eq!(
            line.matches(name).count(),
            1,
            "the name appears once per line: {line}"
        );
    }
}

#[test]
fn test_index_line_single_source() {
    // Structural guard (contract 109, cross-crate revision, review MEM-1):
    // the index line format is built by ONE `index_line` function — the
    // second writer (the dream settle in shadow-core) must CONSUME it, and
    // no hand-written template may exist in either crate's production
    // source. The scan reaches across the crate boundary the way the CLI's
    // structural guards do (`include_str!` of the sibling source).
    let source = include_str!("lib.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    let core_source = include_str!("../../shadow-core/src/memory/mod.rs");
    let core_production = core_source
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or(core_source);
    let templates = production.matches("format!(\"- {name} — \")").count()
        + core_production.matches("format!(\"- {name} — \")").count();
    assert_eq!(
        templates, 1,
        "exactly one index-line template exists across both writers"
    );
    assert!(
        production.contains("pub fn index_line("),
        "the single index-line builder exists and is callable cross-crate"
    );
    assert!(
        core_production.contains("shadow_memory::index_line("),
        "the dream settle consumes the single source instead of hand-writing the shape"
    );
    // The template and the dedup key share one coordinate — now by
    // CONSTRUCTION and PARSE, not by substring: the name-at-head shape exists
    // exactly once (the builder's template) and append's dedup reads the
    // line's name back through `index_line_name`, so description text can
    // never forge another topic's key (review round 5dafde2).
    assert_eq!(
        production.matches("\"- {name} — \"").count(),
        1,
        "the name coordinate exists only in the single template"
    );
    assert!(
        production.matches("index_line_name(").count() >= 2,
        "append's dedup consumes the parsed name slot, not a substring"
    );
}

#[test]
fn test_append_dedup_key_not_forged_by_description() {
    // Review round 5dafde2: dedup matches the PARSED name slot, never a
    // substring of the whole line — a model-written description naming
    // another topic must not be able to replace that topic's index line.
    let (store, _guard) = store();
    store
        .append(&entry("b", "see a for details", MemoryType::User, "body"))
        .expect("append b");
    store
        .append(&entry("a", "hook a", MemoryType::User, "body"))
        .expect("append a");
    let index = store.read_index();
    assert_eq!(index.len(), 2, "both topics keep an index line: {index:?}");
    assert!(
        index.iter().any(|l| l.starts_with("- b — ")),
        "b's line survived a's append: {index:?}"
    );
    assert!(
        index.iter().any(|l| l.starts_with("- a — ")),
        "a got its own line: {index:?}"
    );
    // A description whose TAIL mimics a whole line still cannot forge a key:
    // the head is the only coordinate, and it is parsed by position.
    store
        .append(&entry("c", "- a — forged", MemoryType::User, "body"))
        .expect("append c");
    let index = store.read_index();
    assert_eq!(index.len(), 3, "the forged tail added no coordinate");
    assert!(
        index.iter().any(|l| l.starts_with("- a — ")),
        "a's own line is untouched: {index:?}"
    );
    // Same-name append still replaces its OWN line (the dedup contract).
    store
        .append(&entry("a", "hook a v2", MemoryType::User, "body"))
        .expect("re-append a");
    let index = store.read_index();
    assert_eq!(index.len(), 3, "no duplicate line was pushed");
    assert!(
        index.iter().any(|l| l.contains("hook a v2")),
        "a's line was replaced in place: {index:?}"
    );
}

#[test]
fn test_index_line_clips_hook_to_budget() {
    // Review round 5dafde2: one line can never exceed the whole byte
    // budget — an oversized hook would evict the entire index including
    // its own line under the write-time cap. The clip cuts at a char
    // boundary and always preserves the name coordinate.
    let line = index_line("t", &"汉".repeat(20_000));
    assert!(
        line.len() <= super::INDEX_LINE_MAX_BYTES,
        "the line fits the per-line budget: {}",
        line.len()
    );
    let _ = std::str::from_utf8(line.as_bytes()).expect("the clip stays valid UTF-8");
    assert!(
        line.starts_with("- t — "),
        "the name coordinate survives the clip: {line}"
    );
    // A plain hook rides verbatim (the cap is a backstop, not a trimmer).
    assert_eq!(index_line("t", "hook"), "- t — hook");
}

#[test]
fn test_index_line_name_parses_compact_and_legacy() {
    // The compact writer and the legacy link form resolve to the SAME
    // coordinate, so a store migrated by the next settle cannot stack a
    // duplicate line for a topic appended before the rebuild.
    assert_eq!(
        super::index_line_name("- alpha-topic — hook"),
        Some("alpha-topic")
    );
    assert_eq!(
        super::index_line_name("- [alpha-topic](alpha-topic.md) — hook"),
        Some("alpha-topic")
    );
    // A description that mimics a coordinate cannot forge one: only the head
    // is parsed.
    assert_eq!(
        super::index_line_name("- beta — see alpha-topic for details"),
        Some("beta")
    );
    // Malformed shapes dedup as themselves (None), never as a topic.
    assert_eq!(super::index_line_name("plain hand-written line"), None);
    assert_eq!(super::index_line_name("- has space — hook"), None);
    assert_eq!(
        super::index_line_name("- [alpha](other.md) — mismatched target"),
        None
    );
    assert_eq!(super::index_line_name("- no-hook-separator"), None);
}

#[test]
fn test_append_migrates_legacy_line_in_place() {
    // An index written by the pre-2026-11-02 link format is rewritten in
    // place on the next append: one line for the topic, in the new shape.
    let (store, _guard) = store();
    std::fs::write(
        store.index_path(),
        "- [alpha-topic](alpha-topic.md) — old legacy hook\n- [other](other.md) — other hook\n",
    )
    .expect("seed legacy index");
    store
        .append(&entry(
            "alpha-topic",
            "new hook",
            MemoryType::Project,
            "body",
        ))
        .expect("append");
    let index = store.read_index();
    assert_eq!(index.len(), 2, "no duplicate line was pushed: {index:?}");
    assert!(
        index.iter().any(|line| line == "- alpha-topic — new hook"),
        "the legacy line was replaced by the compact form: {index:?}"
    );
    assert!(
        index.iter().any(|line| line.contains("other")),
        "the sibling line is untouched: {index:?}"
    );
}

#[test]
fn test_compact_format_restores_index_capacity() {
    // The real store shape that forced head eviction: 143 topics, ~39-byte
    // names, 96-byte hooks (32 CJK chars). The legacy link form repeats the
    // name, so the same set overflowed the 25 KiB cap and the write dropped
    // live entries; the compact form keeps every one of them.
    let (store, _guard) = store();
    let names: Vec<String> = (0..143)
        .map(|i| format!("project_topic_number_{i:03}_with_long_name"))
        .collect();
    let hook = "知".repeat(32);
    let compact: Vec<String> = names.iter().map(|n| index_line(n, &hook)).collect();
    let pruned = store.write_index_capped(&compact).expect("write compact");
    assert_eq!(pruned, 0, "every compact entry fits the cap");
    assert_eq!(store.read_index().len(), 143);
    // Control: the same entries in the retired link shape do NOT fit — that
    // is the capacity regression this format change removes.
    let legacy: Vec<String> = names
        .iter()
        .map(|n| format!("- [{n}]({n}.md) — {hook}"))
        .collect();
    let pruned = store.write_index_capped(&legacy).expect("write legacy");
    assert!(
        pruned > 0,
        "the legacy link form overflowed the cap (fixture still discriminates)"
    );
}

#[test]
fn test_description_multiline_folded_single_line() {
    // Review MEM-3: our own writes can never produce a multi-line
    // description — the topic file folds newlines to spaces (so the file
    // always round-trips through the single parser) and the index line
    // folds too (so a direct `append` with a multi-line description can
    // never forge a second index-like line).
    let e = entry(
        "t",
        "line one\nline two\r\nline three",
        MemoryType::User,
        "body",
    );
    let parsed = MemoryEntry::from_markdown(&e.to_markdown()).expect("own writes always parse");
    assert_eq!(parsed.description, "line one line two  line three");
    let line = index_line("t", "hook one\nhook two");
    assert_eq!(line.lines().count(), 1, "the index line stays one line");
    assert!(!line.contains('\n') && !line.contains('\r'));
}

#[test]
fn test_frontmatter_blank_lines_skipped() {
    // Review MEM-4: blank lines between fields are layout, not content —
    // skipped, matching the skills/agents frontmatter consumers, so a
    // hand-written blank line can never make a file unparsable.
    let markdown = "---\nname: t\n\ndescription: d\n\ntype: user\n---\nbody";
    let parsed = MemoryEntry::from_markdown(markdown).expect("blank lines are layout");
    assert_eq!(parsed.name, "t");
    assert_eq!(parsed.description, "d");
    assert_eq!(parsed.kind, MemoryType::User);
}

#[test]
fn test_truncate_index_empty_input_zero_lines() {
    // Review MEM-7: an empty index has ZERO lines — the `[""]` singleton of
    // `"".split('\n')` is a splitting artifact, never a line.
    let t = truncate_index("");
    assert_eq!(t.line_count, 0);
    assert_eq!(t.byte_count, 0);
    assert_eq!(t.content, "");
    assert!(!t.was_line_truncated && !t.was_byte_truncated);
    assert!(t.warning().is_empty());
    let whitespace = truncate_index("  \n \n");
    assert_eq!(whitespace.line_count, 0);
}

#[test]
fn test_write_index_capped_returns_pruned_count() {
    // Review MEM-5: the write-time eviction is a RETURNED count, never a
    // silent loss — `append` surfaces it to the caller the same way.
    let (store, _guard) = store();
    let lines: Vec<String> = (0..INDEX_MAX_LINES + 3)
        .map(|i| format!("- [topic-{i}](topic-{i}.md) — hook {i}"))
        .collect();
    let pruned = store.write_index_capped(&lines).expect("write");
    assert_eq!(pruned, 3, "the three oldest lines were evicted");
    assert_eq!(store.read_index().len(), INDEX_MAX_LINES);
    // A clean write prunes nothing.
    let pruned = store
        .write_index_capped(&lines[..INDEX_MAX_LINES])
        .expect("write");
    assert_eq!(pruned, 0);
    // `append` past the cap returns the eviction count of its own write.
    let pruned = store
        .append(&entry(
            "fresh-topic",
            "fresh hook",
            MemoryType::Project,
            "body",
        ))
        .expect("append");
    assert_eq!(pruned, 1, "the oldest line made room for the append");
    assert!(
        !store
            .read_index()
            .iter()
            .any(|line| line.contains("(topic-0.md)")),
        "the evicted line is gone from the index (its topic file stays)"
    );
}

// ---------------------------------------------------------------------------
// Contract 180: read-time dual-cap index truncation with a model-visible
// WARNING, and the retirement of the mechanical dream pass.
// ---------------------------------------------------------------------------

#[test]
fn test_truncate_index_under_caps_passthrough() {
    let raw = "- [a](a.md) — one\n- [b](b.md) — two";
    let t = truncate_index(raw);
    assert_eq!(t.content, raw);
    assert_eq!(t.line_count, 2);
    assert!(!t.was_line_truncated);
    assert!(!t.was_byte_truncated);
    assert!(t.warning().is_empty(), "no warning when under both caps");
}

#[test]
fn test_truncate_index_over_line_cap() {
    let lines: Vec<String> = (0..INDEX_MAX_LINES + 17)
        .map(|i| format!("- [topic-{i}](topic-{i}.md) — hook {i}"))
        .collect();
    let raw = lines.join("\n");
    let t = truncate_index(&raw);
    assert!(t.was_line_truncated);
    assert!(!t.was_byte_truncated);
    assert_eq!(
        t.content.split('\n').count(),
        INDEX_MAX_LINES,
        "only the first {INDEX_MAX_LINES} lines inject"
    );
    let warning = t.warning();
    assert!(
        warning.contains("217 lines (limit: 200)")
            && warning.contains("Only part of it was loaded"),
        "the warning names the fired cap: {warning}"
    );
}

#[test]
fn test_truncate_index_over_byte_cap_cuts_at_newline() {
    // The long-line shape: 150 long entries, far over the byte cap but far
    // under the line cap — the failure mode the byte cap targets.
    let filler = "x".repeat(300);
    let lines: Vec<String> = (0..150)
        .map(|i| format!("- [topic-{i}](topic-{i}.md) — {filler}"))
        .collect();
    let raw = lines.join("\n");
    let t = truncate_index(&raw);
    assert!(!t.was_line_truncated);
    assert!(t.was_byte_truncated);
    assert!(
        t.content.len() <= INDEX_MAX_BYTES,
        "content is under the byte cap: {}",
        t.content.len()
    );
    // The cut lands at the last newline before the cap: the injected content
    // ends with a COMPLETE entry (nothing after its final \n).
    let last_entry_start = t.content.rfind("\n- [").map_or(0, |idx| idx + 1);
    let complete_entry = "- [topic-";
    assert!(
        t.content[last_entry_start..].starts_with(complete_entry)
            && !t.content[..last_entry_start].is_empty(),
        "the cut keeps whole entries only: tail={:?}",
        &t.content[t.content.len().saturating_sub(60)..]
    );
    assert!(
        t.warning().contains("bytes"),
        "the warning names the byte cap: {}",
        t.warning()
    );
}

#[test]
fn test_truncate_index_multibyte_safe() {
    // Contract 160 revision (multibyte-safe fix): CJK index lines are the
    // common case — the raw byte cap can land inside a multi-byte UTF-8
    // char. Truncation must never panic and the result must stay valid
    // UTF-8, cut at a character boundary before the last newline.
    let cjk_line = "— 每行中文索引条目用于多字节截断验证测试数据".repeat(3);
    let lines: Vec<String> = (0..150)
        .map(|i| format!("- [主题-{i}](主题-{i}.md) — {cjk_line}"))
        .collect();
    let raw = lines.join("\n");
    assert!(raw.len() > INDEX_MAX_BYTES, "fixture crosses the byte cap");
    let t = truncate_index(&raw);
    assert!(t.was_byte_truncated);
    assert!(
        t.content.len() <= INDEX_MAX_BYTES,
        "content is under the byte cap: {}",
        t.content.len()
    );
    // No panic above means every slice stayed on a char boundary; an
    // explicit re-validation pins the invariant.
    let _ = std::str::from_utf8(t.content.as_bytes()).expect("valid UTF-8");
    // The no-newline long-line shape: a single CJK line over the cap has no
    // newline to cut at — the fallback cut is still boundary-safe.
    let single = format!("- [主题](主题.md) — {}", "汉".repeat(20_000));
    assert!(single.len() > INDEX_MAX_BYTES);
    let t = truncate_index(&single);
    assert!(t.was_byte_truncated);
    assert!(t.content.len() <= INDEX_MAX_BYTES);
    let _ = std::str::from_utf8(t.content.as_bytes()).expect("valid UTF-8");
}

#[test]
fn test_legacy_dream_pass_removed_structural_92() {
    test_legacy_dream_pass_removed_structural();
}

#[test]
fn test_legacy_dream_pass_removed_structural() {
    // Contract 180 retirement guard (user decision 2026-09-02): the
    // mechanical dream pass and its date-rewriting helpers are gone — the
    // LLM reflection pass replaces them with zero double-track residue.
    let source = include_str!("lib.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    for gone in [
        "DreamPass",
        "absolutize_dates",
        "replace_case_insensitive",
        "grep_recall",
        "RECALL_MAX_PICKS",
    ] {
        assert!(
            !production.contains(gone),
            "retired symbol {gone} has no residue in shadow-memory production code"
        );
    }
    // The lock helpers survive (the LLM pass still runs under the lock).
    assert!(
        production.contains("lock_path"),
        "the consolidate lock stays for the reflection pass"
    );
}

#[test]
fn test_grep_recall_removed_structural() {
    // Contract 025 revision (2026-09-02): the substring grep-recall face is
    // retired — the LLM selection prefetch (160 revision) replaces it, and
    // the zero-caller dead surface is deleted rather than kept.
    let source = include_str!("lib.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !production.contains("grep_recall"),
        "grep_recall has no residue in shadow-memory production code"
    );
}

// ---------------------------------------------------------------------------
// Contract 025 revision (2026-09-02) verification anchors: the lock face and
// the settle guard survive the LLM-reflection retirement.
// ---------------------------------------------------------------------------

#[test]
fn test_consolidate_lock() {
    // The lock discipline the LLM dream pass inherits (025): a fresh lock
    // file blocks acquisition; a stale one (>1h) is broken. `run_dream` in
    // shadow-core consumes this exact file shape.
    let (store, _guard) = store();
    let now = chrono::Utc::now();
    // Fresh lock: an exclusive-create attempt fails with AlreadyExists (the
    // "busy" verdict the dream driver maps to its skip outcome).
    std::fs::write(store.lock_path(), now.to_rfc3339()).expect("lock");
    let fresh = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(store.lock_path());
    assert!(
        fresh.is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists),
        "a fresh lock blocks exclusive re-creation"
    );
    // A stale lock (older than 1h) is recognizable by timestamp — the
    // driver breaks it and proceeds.
    let stale = now - chrono::Duration::hours(2);
    std::fs::write(store.lock_path(), stale.to_rfc3339()).expect("stale lock");
    let parsed = chrono::DateTime::parse_from_rfc3339(
        &std::fs::read_to_string(store.lock_path()).expect("read"),
    )
    .expect("parse");
    assert!(
        now.timestamp() - parsed.timestamp() >= 3600,
        "the stale lock's age crosses the 1h window"
    );
}

#[test]
fn test_dream_agent_tool_surface_restricted() {
    // The settle-side guarantee shadow-memory pins (the registry face lives
    // in core's test_memory_child_wire_table_matches_parent_byte_for_byte):
    // the settle's topic write path validates names through the SAME
    // safe_topic_name — an illegal name produced anywhere in the dream
    // pipeline is refused before any write.
    assert_eq!(safe_topic_name("../escape"), None);
    assert_eq!(
        safe_topic_name("bash-injection"),
        Some("bash-injection".to_owned())
    );
}

// ---------------------------------------------------------------------------
// Third-party review 2026-10-05 (MEM-N3 / MEM-N8): durable writes, bounded
// index reads, O(n) prune.
// ---------------------------------------------------------------------------

#[test]
fn test_store_writes_are_atomic_structural() {
    // Batch-review pin (2026-10-05): the atomic-write discipline cannot be
    // observed behaviorally on the success path (plain `fs::write` leaves
    // no residue either), so the wiring is pinned structurally: both write
    // faces route through `atomic_write`, and the prune is a head DRAIN,
    // never a `remove(0)` shift loop.
    let source = include_str!("lib.rs");
    let append = source.find("pub fn append(").expect("append fn");
    let capped = source
        .find("pub fn write_index_capped(")
        .expect("capped fn");
    let capped_end = source[capped..]
        .find("/// Lists topic files")
        .expect("the next fn bounds the body");
    let capped_body = &source[capped..capped + capped_end];
    let append_body = &source[append..capped];
    assert!(
        append_body.contains("atomic_write(&topic"),
        "the topic file write goes through atomic_write"
    );
    assert!(
        capped_body.contains("atomic_write(&self.index_path()"),
        "the index write goes through atomic_write"
    );
    assert!(
        capped_body.contains("drain(..drop_total)"),
        "the prune is a single head drain"
    );
    assert!(
        !capped_body.contains("remove(0)"),
        "the prune never shifts the tail per line"
    );
}

#[test]
fn test_append_leaves_no_staging_residue() {
    // MEM-N3: the topic file and index are written through the atomic
    // tmp+rename face — a completed append leaves no `.tmp` sibling beside
    // the target, and the file is fully-formed (rename publishes complete
    // bytes only).
    let (store, _guard) = store();
    store
        .append(&entry("durable-topic", "hook", MemoryType::Project, "body"))
        .expect("append");
    let residue: Vec<_> = std::fs::read_dir(store.dir())
        .expect("dir reads")
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(
        residue.is_empty(),
        "no staging sibling survives a completed append: {residue:?}"
    );
    assert!(store.dir().join("durable-topic.md").exists());
    assert!(store.index_path().exists());
}

#[test]
fn test_oversized_index_cjk_cut_still_reads_lines() {
    // Batch-review fix (2026-10-05): the byte cap cuts MID-CHARACTER on a
    // CJK index — the former `read_to_string` turned that into InvalidData,
    // an EMPTY read, and an `append` that wrote the empty index back
    // (every topic line wiped). The lossy byte decode keeps the lines
    // before the cut, and an append after the read preserves them.
    let (store, _guard) = store();
    let line = format!("- [主题]({}) — 中文描述钩子\n", "cjk-topic");
    // The 1-byte prefix shifts the cap cut INTO a multi-byte character —
    // an aligned cut lands between characters and never reproduces the
    // InvalidData face this test exists for (the read_to_string sabotage
    // stayed green until this offset was added).
    let oversized = format!("x{}", line.repeat(2_000)); // ~78KB, cut mid-char
    std::fs::write(store.index_path(), oversized).expect("writes");
    let index = store.read_index();
    assert!(
        !index.is_empty(),
        "the CJK index cut still yields the lines within the cap"
    );
    // The dangerous face: an append on top of the cut read must not wipe
    // the previously indexed lines.
    store
        .append(&entry("after-cut", "hook", MemoryType::Project, "body"))
        .expect("append");
    let index = store.read_index();
    assert!(
        index.iter().any(|l| l.contains("after-cut")),
        "the new line lands"
    );
    assert!(
        index.len() > 1,
        "the pre-cut lines survive the append (no empty-index wipe)"
    );
}

#[test]
fn test_oversized_index_read_is_bounded() {
    // MEM-N8 read side: an externally oversized index does not load
    // unboundedly — the reader stops at the write-side byte cap. The
    // store is NOT required to behave as if the file were absent (the
    // lines within the cap are real), only the load must be bounded.
    let (store, _guard) = store();
    let oversized = "x".repeat(super::INDEX_MAX_BYTES * 4);
    std::fs::write(store.index_path(), oversized).expect("writes");
    let index = store.read_index();
    assert!(
        index.iter().map(String::len).sum::<usize>() <= super::INDEX_MAX_BYTES * 2,
        "the index read stops near the byte cap instead of loading 100KiB"
    );
}

#[test]
fn test_write_index_capped_prunes_oldest_first() {
    // MEM-N8 write side: pruning a large input keeps the oldest lines'
    // ORDER (the head drains first) and the result respects both caps.
    // The O(n) complexity face is pinned structurally below (a behavioral
    // probe at this size cannot tell a drain from a remove(0) loop).
    let (store, _guard) = store();
    let lines: Vec<String> = (0..INDEX_MAX_LINES * 5)
        .map(|i| index_line(&format!("topic-{i:04}"), "hook"))
        .collect();
    let pruned = store.write_index_capped(&lines).expect("write");
    assert_eq!(
        pruned,
        lines.len() - INDEX_MAX_LINES,
        "excess lines are pruned oldest-first"
    );
    let index = store.read_index();
    assert_eq!(index.len(), INDEX_MAX_LINES);
    assert!(
        index[0].contains("topic-0800"),
        "the first surviving line is the oldest non-pruned one: {}",
        index[0]
    );
}
