//! Unit tests for the instruction-file layer (contract 023).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::InstructionLoader;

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
