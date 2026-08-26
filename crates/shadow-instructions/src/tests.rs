//! Unit tests for the instruction-file layer (contracts 023 / 159).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{InstructionError, InstructionLoader, MAX_DOC_BYTES};

/// Creates a unique temp root with a `.git` marker (so discovery stops there)
/// and returns a guard that removes it on drop.
fn temp_root() -> (PathBuf, TempRootGuard) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "shadow-instructions-unit-{}-{n}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("dir creates");
    std::fs::create_dir_all(dir.join(".git")).expect("git marker creates");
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

/// Writes a file, creating parent directories.
fn write(root: &Path, name: &str, content: &str) {
    let path = root.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent creates");
    }
    std::fs::write(&path, content).expect("file writes");
}

#[test]
fn test_at_import_transitive() {
    let (root, _guard) = temp_root();
    write(&root, "parts/b.md", "b-content\n");
    write(&root, "parts/a.md", "@import b.md\nfrom-a\n");
    write(&root, "AGENTS.md", "@import parts/a.md\ntop\n");
    let loader = InstructionLoader::new(&root, root.join("global"), true);
    let set = loader.discover().expect("loads");
    let doc = set
        .docs()
        .iter()
        .find(|d| d.source_path.ends_with("AGENTS.md"))
        .expect("main instruction found");
    assert!(
        doc.content.contains("b-content"),
        "transitive import expanded"
    );
    assert!(doc.content.contains("from-a"));
    assert!(doc.content.contains("top"));
    assert!(!doc.content.contains("@import"), "import lines replaced");
}

#[test]
fn test_missing_import_errors() {
    let (root, _guard) = temp_root();
    write(&root, "AGENTS.md", "@import missing.md\n");
    let loader = InstructionLoader::new(&root, root.join("global"), true);
    let error = loader.discover().expect_err("missing import errors");
    assert!(
        matches!(&error, crate::InstructionError::MissingImport { path } if path.ends_with("missing.md")),
        "clear missing-import error: {error}"
    );
}

#[test]
fn test_stable_prefix_injection() {
    let (root, _guard) = temp_root();
    write(&root, "AGENTS.md", "stable instructions\n");
    let loader = InstructionLoader::new(&root, root.join("global"), true);
    let set = loader.discover().expect("loads");
    let first = set.prefix_inject();
    let second = set.prefix_inject();
    assert_eq!(
        first, second,
        "the injected prefix is byte-stable across calls"
    );
    assert_eq!(set.fingerprint(), set.fingerprint());
}

#[test]
fn test_change_triggers_cache_rebuild() {
    let (root, _guard) = temp_root();
    write(&root, "AGENTS.md", "v1 instructions\n");
    let loader = InstructionLoader::new(&root, root.join("global"), true);
    let before = loader.discover().expect("loads v1");

    write(&root, "AGENTS.md", "v2 instructions\n");
    let after = loader.discover().expect("loads v2");

    assert_ne!(
        before.prefix_inject(),
        after.prefix_inject(),
        "a content change rebuilds the prefix"
    );
    assert_ne!(before.fingerprint(), after.fingerprint());
    // The change is attributable to the modified file.
    let changed = after.changed_vs(&before);
    assert_eq!(changed.len(), 1, "one file changed: {changed:?}");
    assert!(changed[0].ends_with("AGENTS.md"));
}

#[test]
fn test_untrusted_project_not_loaded() {
    let (root, _guard) = temp_root();
    // A project instruction that would fail to read (missing import) must
    // never be touched while the project is untrusted.
    write(&root, "AGENTS.md", "@import missing.md\n");
    let loader = InstructionLoader::new(&root, root.join("global"), false);
    let set = loader
        .discover()
        .expect("untrusted discovery never reads project files");
    assert!(
        set.docs().is_empty(),
        "no project instructions are injected while untrusted"
    );
}

#[test]
fn test_crlf_frontmatter_parsed() {
    let (root, _guard) = temp_root();
    write(
        &root,
        "AGENTS.md",
        "---\r\ntopic: deploy\r\npaths: [src]\r\n---\r\nbody\r\n",
    );
    let loader = InstructionLoader::new(&root, root.join("global"), true);
    let set = loader.discover().expect("loads");
    let doc = set
        .docs()
        .iter()
        .find(|d| d.source_path.ends_with("AGENTS.md"))
        .expect("instruction found");
    assert!(
        !doc.content.contains("topic: deploy"),
        "CRLF frontmatter parsed out, not injected: {}",
        doc.content
    );
    assert!(doc.content.contains("body"), "body kept");
}

#[test]
fn test_import_inside_code_block_not_expanded() {
    let (root, _guard) = temp_root();
    // A fenced code block and an indented example document `@import missing.md`;
    // neither may be treated as a real import (which would fail on the file).
    write(
        &root,
        "AGENTS.md",
        "```\n@import missing.md\n```\n    @import missing.md\nreal\n",
    );
    let loader = InstructionLoader::new(&root, root.join("global"), true);
    let set = loader
        .discover()
        .expect("code-block imports are documentation, not directives");
    let doc = set
        .docs()
        .iter()
        .find(|d| d.source_path.ends_with("AGENTS.md"))
        .expect("instruction found");
    assert!(
        doc.content.contains("@import missing.md"),
        "examples preserved verbatim: {}",
        doc.content
    );
    assert!(doc.content.contains("real"), "real content kept");
}

#[test]
fn test_import_escape_rejected() {
    let (root, _guard) = temp_root();
    // A sibling directory outside the git root must not be importable via `..`
    // (path traversal).
    let outside = root
        .parent()
        .expect("parent exists")
        .join("shadow-outside-secret");
    std::fs::create_dir_all(&outside).expect("outside dir creates");
    std::fs::write(outside.join("secret.md"), "secret\n").expect("secret writes");
    write(
        &root,
        "AGENTS.md",
        "@import ../shadow-outside-secret/secret.md\n",
    );
    let loader = InstructionLoader::new(&root, root.join("global"), true);
    let error = loader.discover().expect_err("escape rejected");
    assert!(
        matches!(&error, crate::InstructionError::ImportEscape { .. }),
        "import escape rejected: {error}"
    );
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn test_fingerprint_stable_across_checkout_locations() {
    let (root_a, _guard_a) = temp_root();
    let (root_b, _guard_b) = temp_root();
    write(&root_a, "AGENTS.md", "same content\n");
    write(&root_b, "AGENTS.md", "same content\n");
    let set_a = InstructionLoader::new(&root_a, root_a.join("global"), true)
        .discover()
        .expect("loads a");
    let set_b = InstructionLoader::new(&root_b, root_b.join("global"), true)
        .discover()
        .expect("loads b");
    assert_eq!(
        set_a.fingerprint(),
        set_b.fingerprint(),
        "same logical content hashes identically regardless of checkout path"
    );
}

#[test]
fn test_frontmatter_close_at_eof() {
    let (root, _guard) = temp_root();
    // Closing `---` at EOF without a trailing newline must still parse (same
    // rule as shadow-skills).
    write(&root, "AGENTS.md", "---\ntopic: build\n---");
    let set = InstructionLoader::new(&root, root.join("global"), true)
        .discover()
        .expect("EOF-closed frontmatter parses");
    let doc = set
        .docs()
        .iter()
        .find(|d| d.source_path.ends_with("AGENTS.md"))
        .expect("instruction found");
    assert_eq!(doc.topic.as_deref(), Some("build"), "topic parsed");
}

// --- contract 159: same-directory mutual exclusion + size cap ---

#[test]
fn test_agents_md_supersedes_sibling_claude_md() {
    let (root, _guard) = temp_root();
    write(&root, "AGENTS.md", "agents content\n");
    write(&root, "CLAUDE.md", "claude sibling content\n");
    // The `.shadow/AGENTS.md` variant lives in its own subdirectory: it is
    // NOT a sibling of either root file and loads alongside the winner.
    write(&root, ".shadow/AGENTS.md", "shadow subdir content\n");
    let loader = InstructionLoader::new(&root, root.join("global"), true);
    let set = loader.discover().expect("loads");
    assert_eq!(
        set.docs().len(),
        2,
        "AGENTS.md + .shadow/AGENTS.md only: {:?}",
        set.docs()
    );
    let prefix = String::from_utf8(set.prefix_inject()).expect("prefix is utf8");
    assert!(prefix.contains("agents content"), "{prefix}");
    assert!(
        !prefix.contains("claude sibling"),
        "the CLAUDE.md sibling must not produce a second block: {prefix}"
    );
    assert!(
        prefix.contains("shadow subdir content"),
        ".shadow/AGENTS.md stays independent of the sibling rule: {prefix}"
    );
}

#[test]
fn test_oversized_instruction_doc_rejected() {
    let (root, _guard) = temp_root();
    // One byte over the cap: discovery returns the classified error naming
    // the offending file.
    let oversized = "x".repeat(MAX_DOC_BYTES + 1);
    write(&root, "AGENTS.md", &oversized);
    let loader = InstructionLoader::new(&root, root.join("global"), true);
    let error = loader.discover().expect_err("over-cap document rejected");
    assert!(
        matches!(&error, InstructionError::Oversized { path, .. } if path.ends_with("AGENTS.md")),
        "classified oversized error naming the file: {error}"
    );
    if let InstructionError::Oversized { size, limit, .. } = &error {
        assert_eq!(*limit, MAX_DOC_BYTES);
        assert!(*size > MAX_DOC_BYTES, "reported size: {size}");
    }
    assert!(
        error.to_string().contains("AGENTS.md"),
        "error message names the path: {error}"
    );

    // An `@import`-inlined expansion counts toward the same cap — the MAIN
    // document is the one named (it is what enters the prompt).
    let (import_root, _import_guard) = temp_root();
    write(&import_root, "parts/heavy.md", &"y".repeat(MAX_DOC_BYTES));
    write(&import_root, "AGENTS.md", "@import parts/heavy.md\ntail\n");
    let error = InstructionLoader::new(&import_root, import_root.join("global"), true)
        .discover()
        .expect_err("expanded overshoot rejected");
    assert!(
        matches!(&error, InstructionError::Oversized { path, .. } if path.ends_with("AGENTS.md")),
        "expanded document named: {error}"
    );

    // The cap applies to the EXPANDED text and is inclusive: expansion
    // normalizes a missing trailing newline (+1 byte), so an on-disk body
    // one byte under the cap lands exactly at it and is accepted.
    let (ok_root, _ok_guard) = temp_root();
    write(&ok_root, "AGENTS.md", &"z".repeat(MAX_DOC_BYTES - 1));
    let set = InstructionLoader::new(&ok_root, ok_root.join("global"), true)
        .discover()
        .expect("cap-sized document accepted");
    assert_eq!(set.docs().len(), 1);
    let doc = &set.docs()[0];
    assert_eq!(
        doc.content.len(),
        MAX_DOC_BYTES,
        "expanded body sits exactly at the cap"
    );
}
