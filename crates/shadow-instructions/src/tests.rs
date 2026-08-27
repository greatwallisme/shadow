//! Unit tests for the instruction-file layer (contracts 023 / 159).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{InstructionError, InstructionLoader, MAX_CHAIN_BYTES, MAX_DOC_BYTES};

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

// --- contract 159 review fixes: containment, selector parity, budgets ---

#[test]
#[cfg(unix)]
fn test_symlinked_doc_escape_rejected() {
    // Windows arm is intentionally absent: symlink creation there needs
    // developer mode or admin rights, so the escape fixture cannot run
    // portably; the containment check itself is platform-independent code.
    let (root, _guard) = temp_root();
    let (outside, _outside_guard) = temp_root();
    write(&outside, "secret.md", "outside secret body\n");
    std::os::unix::fs::symlink(outside.join("secret.md"), root.join("AGENTS.md"))
        .expect("escape link creates");
    let error = InstructionLoader::new(&root, root.join("global"), true)
        .discover()
        .expect_err("out-of-root linked document rejected");
    assert!(
        matches!(&error, InstructionError::DocEscape { .. }),
        "classified escape error: {error}"
    );
    assert!(
        error.to_string().contains("secret.md"),
        "error names the resolved target: {error}"
    );

    // Positive control: a chain-named link resolving INSIDE the project
    // root loads normally — only out-of-root resolution is the attack.
    let (inside, _inside_guard) = temp_root();
    write(&inside, "shared.md", "inner linked guidance\n");
    std::fs::create_dir_all(inside.join(".shadow")).expect(".shadow dir creates");
    std::os::unix::fs::symlink(
        inside.join("shared.md"),
        inside.join(".shadow").join("AGENTS.md"),
    )
    .expect("in-root link creates");
    let set = InstructionLoader::new(&inside, inside.join("global"), true)
        .discover()
        .expect("in-root linked document loads");
    let prefix = String::from_utf8(set.prefix_inject()).expect("prefix is utf8");
    assert!(prefix.contains("inner linked guidance"), "{prefix}");
}

#[test]
fn test_lowercase_sibling_never_matches_selector() {
    // The selector matches on-disk byte names, so a lowercase `agents.md`
    // never answers to an `AGENTS.md` probe — and therefore never triggers
    // sibling exclusion either. On case-sensitive CI this pins the shape;
    // on APFS/NTFS it is the parity guarantee itself (a bare exists()
    // probe would load the impostor AND suppress CLAUDE.md there).
    let (root, _guard) = temp_root();
    write(&root, "agents.md", "lowercase impostor body\n");
    write(&root, "CLAUDE.md", "claude real guidance\n");
    let set = InstructionLoader::new(&root, root.join("global"), true)
        .discover()
        .expect("discovers");
    assert_eq!(
        set.docs().len(),
        1,
        "only the real file loads: {:?}",
        set.docs()
    );
    let prefix = String::from_utf8(set.prefix_inject()).expect("prefix is utf8");
    assert!(prefix.contains("claude real guidance"), "{prefix}");
    assert!(
        !prefix.contains("lowercase impostor"),
        "the impostor must not enter the prefix: {prefix}"
    );
}

#[test]
fn test_without_global_discovery_skips_only_global() {
    // No home directory determinable: the loader runs with no global store
    // at all. A lookalike global directory on disk stays unread while the
    // project chain contributes normally.
    let (root, _guard) = temp_root();
    write(&root, ".git/HEAD", "ref: refs/heads/main\n");
    write(&root, "AGENTS.md", "chain guidance present\n");
    // A populated global directory exists on disk; `without_global` must
    // never probe it (with `new` this exact path WOULD be read as globals).
    write(&root, "global/AGENTS.md", "operator global body\n");
    let set = InstructionLoader::without_global(&root, true)
        .discover()
        .expect("discovers");
    assert_eq!(set.docs().len(), 1, "chain doc only: {:?}", set.docs());
    let prefix = String::from_utf8(set.prefix_inject()).expect("prefix is utf8");
    assert!(prefix.contains("chain guidance present"), "{prefix}");
    assert!(
        !prefix.contains("operator global body"),
        "nothing global enters without a global dir: {prefix}"
    );
}

#[test]
fn test_raw_oversize_rejected_before_read() {
    // Frontmatter-heavy pathological input: raw bytes over the cap while
    // the expanded body would sit far under it. The pre-read metadata guard
    // rejects on RAW size (size field equals the on-disk length), proving
    // rejection happened before any read/expansion.
    let (root, _guard) = temp_root();
    let raw = format!(
        "---\ntopic: t\npad: {}\n---\ntiny body\n",
        "p".repeat(MAX_DOC_BYTES)
    );
    assert!(raw.len() > MAX_DOC_BYTES);
    write(&root, "AGENTS.md", &raw);
    let error = InstructionLoader::new(&root, root.join("global"), true)
        .discover()
        .expect_err("raw oversize rejected before reading");
    assert!(
        matches!(&error, InstructionError::Oversized { path, size, limit }
            if path.ends_with("AGENTS.md")
                && *size == raw.len()
                && *limit == MAX_DOC_BYTES),
        "raw-size classified error expected: {error}"
    );
}

#[test]
fn test_chain_aggregate_cap_rejected() {
    // Six chain documents each far under the per-document cap but summing
    // past the 1MiB aggregate: discovery rejects with ChainOversized naming
    // total and limit.
    let build_tree = |count: usize| {
        let (root, guard) = temp_root();
        write(&root, ".git/HEAD", "ref: refs/heads/main\n");
        let mut dir = root.clone();
        for level in 0..count {
            write(&dir, "AGENTS.md", &"a".repeat(180 * 1024));
            dir = dir.join(format!("l{level}"));
            std::fs::create_dir_all(&dir).expect("level dir creates");
        }
        (root, dir, guard)
    };
    let (over_root, over_cwd, _over_guard) = build_tree(6);
    let error = InstructionLoader::new(&over_cwd, over_root.join("global"), true)
        .discover()
        .expect_err("aggregate overshoot rejected");
    assert!(
        matches!(&error, InstructionError::ChainOversized { total, limit }
            if *total > MAX_CHAIN_BYTES && *limit == MAX_CHAIN_BYTES),
        "classified chain error expected: {error}"
    );
    assert!(error.to_string().contains("aggregate cap"), "{error}");

    // Closed-boundary control: five documents stay under the cap and pass.
    let (ok_root, ok_cwd, _ok_guard) = build_tree(5);
    let set = InstructionLoader::new(&ok_cwd, ok_root.join("global"), true)
        .discover()
        .expect("under-cap chain accepted");
    assert_eq!(set.docs().len(), 5);
}

// --- contract 172: lazy module-level instruction channel ---

#[test]
fn test_directory_chain_collected_per_level() {
    // Two levels below the cwd each carry an instruction file; the read hit
    // sits at the deeper level. Collection walks from the file's parent UP
    // to (excluding) the cwd, so the near-cwd file's message lands FIRST
    // (outer before inner — contract 172 chain order).
    let (root, _guard) = temp_root();
    write(&root, "crates/demo/AGENTS.md", "crate-level guidance\n");
    write(&root, "crates/demo/src/AGENTS.md", "src-level guidance\n");
    let cwd = root.clone();
    let mut tracker = crate::LazyTracker::default();
    tracker.trigger(cwd.join("crates/demo/src/lib.rs"));
    let docs = tracker.collect(&cwd);
    assert_eq!(docs.len(), 2, "both levels contribute: {docs:?}");
    assert!(
        docs[0].path.ends_with("crates/demo/AGENTS.md"),
        "near-cwd level first: {:?}",
        docs[0].path
    );
    assert!(
        docs[1].path.ends_with("crates/demo/src/AGENTS.md"),
        "deeper level second: {:?}",
        docs[1].path
    );
    assert_eq!(docs[0].content, "crate-level guidance\n");
    assert_eq!(docs[1].content, "src-level guidance\n");
}

#[test]
fn test_lazy_same_dir_agents_md_preferred() {
    // Same-directory mutual exclusion rides the SAME selector as the eager
    // chain (159): AGENTS.md wins, the CLAUDE.md sibling never injects.
    let (root, _guard) = temp_root();
    write(&root, "mod/AGENTS.md", "agents body\n");
    write(&root, "mod/CLAUDE.md", "claude sibling body\n");
    let cwd = root.clone();
    let mut tracker = crate::LazyTracker::default();
    tracker.trigger(cwd.join("mod/lib.rs"));
    let docs = tracker.collect(&cwd);
    assert_eq!(docs.len(), 1, "only the winner injects: {docs:?}");
    assert!(docs[0].path.ends_with("mod/AGENTS.md"));
    assert_eq!(docs[0].content, "agents body\n");
}

#[test]
fn test_oversized_file_skipped_with_warning() {
    // A real over-cap file on disk (256KiB + 1): skipped without failing
    // collection, the denial names the path, and the sibling file at the
    // same level still injects.
    let (root, _guard) = temp_root();
    write(&root, "big/AGENTS.md", &"x".repeat(MAX_DOC_BYTES + 1));
    write(&root, "big/.shadow/AGENTS.md", "small sibling\n");
    let cwd = root.clone();
    let mut tracker = crate::LazyTracker::default();
    tracker.trigger(cwd.join("big/lib.rs"));
    let docs = tracker.collect(&cwd);
    assert_eq!(docs.len(), 1, "only the sibling injects: {docs:?}");
    assert!(docs[0].path.ends_with(".shadow/AGENTS.md"));
    let denials = tracker.denials();
    assert_eq!(denials.len(), 1, "one skip recorded: {denials:?}");
    assert!(
        denials[0].contains("big"),
        "denial names the path: {}",
        denials[0]
    );
    assert!(
        denials[0].contains("cap"),
        "denial names the reason: {}",
        denials[0]
    );
}

#[test]
fn test_unreadable_file_skipped_not_fatal() {
    // A chain file that VANISHES between the read trigger and collection
    // (the contract's real-filesystem shape: tempdir unlink, no mock
    // interception). The vanished file injects nothing and collection never
    // fails; the surviving levels of the chain inject as usual.
    let (root, _guard) = temp_root();
    write(&root, "chain/mid/AGENTS.md", "will vanish\n");
    write(&root, "chain/mid/deep/AGENTS.md", "deep survives\n");
    let cwd = root.clone();
    let mut tracker = crate::LazyTracker::default();
    tracker.trigger(cwd.join("chain/mid/deep/lib.rs"));
    std::fs::remove_file(root.join("chain/mid/AGENTS.md")).expect("unlink between arms");
    let docs = tracker.collect(&cwd);
    assert_eq!(
        docs.len(),
        1,
        "only the surviving deep file injects: {docs:?}"
    );
    assert!(
        docs[0].path.ends_with("chain/mid/deep/AGENTS.md"),
        "the deep file injects normally"
    );
    // The channel stays healthy after the skip: a later trigger over the
    // same tree (with the vanished file replaced) collects normally.
    write(&root, "chain/mid/AGENTS.md", "restored\n");
    tracker.trigger(cwd.join("chain/mid/deep/other.rs"));
    let docs = tracker.collect(&cwd);
    assert_eq!(docs.len(), 1, "the restored file injects: {docs:?}");
    assert!(docs[0].path.ends_with("chain/mid/AGENTS.md"));
}

#[test]
fn test_should_trigger_strict_subdirectory_only() {
    // The trigger gate: strict subdirectories of the cwd arm the channel;
    // the cwd itself and outside paths never do (the cwd level belongs to
    // the eager chain, contract 159).
    let (root, _guard) = temp_root();
    let cwd = root.clone();
    assert!(crate::LazyTracker::should_trigger(
        &cwd,
        &cwd.join("sub/file.rs")
    ));
    assert!(!crate::LazyTracker::should_trigger(
        &cwd,
        &cwd.join("file.rs")
    ));
    assert!(!crate::LazyTracker::should_trigger(
        &cwd,
        std::path::Path::new("/elsewhere/file.rs")
    ));
}

#[test]
fn test_reminder_message_form() {
    // The injected body is the CC form verbatim: reminder open, absolute
    // path, blank-line separator, full text, reminder close.
    let doc = crate::LazyDoc {
        path: std::path::PathBuf::from("/abs/mod/AGENTS.md"),
        content: "body".to_owned(),
    };
    let message = crate::LazyTracker::reminder_message(&doc);
    assert_eq!(
        message,
        "<system-reminder>\nContents of /abs/mod/AGENTS.md:\n\nbody\n</system-reminder>"
    );
}
