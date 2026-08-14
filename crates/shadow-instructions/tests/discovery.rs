//! Integration tests: discovery, merging and precedence (contract 023).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use shadow_instructions::InstructionLoader;

/// Creates a unique temp root and returns a guard that removes it on drop.
fn temp_root() -> (PathBuf, TempRootGuard) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "shadow-instructions-int-{}-{n}",
        std::process::id()
    ));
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

/// Writes a file, creating parent directories.
fn write(root: &Path, name: &str, content: &str) {
    let path = root.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("parent creates");
    }
    std::fs::write(&path, content).expect("file writes");
}

#[test]
fn test_hierarchical_discovery() {
    let (root, _guard) = temp_root();
    write(&root, ".git/HEAD", "ref: refs/heads/main\n");
    write(&root, "AGENTS.md", "root instructions\n");
    write(&root, "sub/AGENTS.md", "sub instructions\n");
    write(&root, "sub/deep/AGENTS.md", "deep instructions\n");
    let cwd = root.join("sub").join("deep");
    let loader = InstructionLoader::new(&cwd, root.join("global"), true);
    let set = loader.discover().expect("discovers");
    // From cwd (deep) up to the git root (root): three AGENTS.md files.
    assert_eq!(set.docs().len(), 3, "docs: {:?}", set.docs());
    let paths: Vec<&Path> = set.docs().iter().map(|d| d.source_path.as_path()).collect();
    assert!(
        paths.iter().any(|p| p.ends_with("deep/AGENTS.md")),
        "{paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.ends_with("sub/AGENTS.md")),
        "{paths:?}"
    );
    assert!(
        paths
            .iter()
            .any(|p| p.ends_with("AGENTS.md") && !p.to_string_lossy().contains("sub/")),
        "{paths:?}"
    );
}

#[test]
fn test_global_and_project_merge() {
    let (root, _guard) = temp_root();
    write(&root, ".git/HEAD", "ref: refs/heads/main\n");
    write(&root, "AGENTS.md", "project instructions\n");
    let global = root.join("global");
    write(&global, "AGENTS.md", "global instructions\n");
    let loader = InstructionLoader::new(&root, &global, true);
    let set = loader.discover().expect("discovers");
    assert_eq!(set.docs().len(), 2);
    let prefix = String::from_utf8(set.prefix_inject()).expect("prefix is utf8");
    let global_pos = prefix
        .find("global instructions")
        .expect("global content injected");
    let project_pos = prefix
        .find("project instructions")
        .expect("project content injected");
    assert!(
        global_pos < project_pos,
        "global content precedes project content in the prefix"
    );
}

#[test]
fn test_instruction_precedence() {
    let (root, _guard) = temp_root();
    write(&root, ".git/HEAD", "ref: refs/heads/main\n");
    write(&root, "AGENTS.md", "---\ntopic: deploy\n---\nproject-cmd\n");
    write(
        &root,
        "sub/AGENTS.md",
        "---\ntopic: deploy\n---\nworkspace-cmd\n",
    );
    let global = root.join("global");
    write(
        &global,
        "AGENTS.md",
        "---\ntopic: deploy\n---\nglobal-cmd\n",
    );
    let cwd = root.join("sub");
    let loader = InstructionLoader::new(&cwd, &global, true);
    let set = loader.discover().expect("discovers");
    // All three declare the same topic: only the highest-precedence doc
    // (workspace, nearest to cwd) survives for that topic.
    assert_eq!(set.docs().len(), 1, "docs: {:?}", set.docs());
    let doc = &set.docs()[0];
    assert!(
        doc.content.contains("workspace-cmd"),
        "workspace beats project beats global: {}",
        doc.content
    );
    assert!(!doc.content.contains("project-cmd"));
    assert!(!doc.content.contains("global-cmd"));
}
