//! The single atomic file-write face (contract 043 discipline, shared).
//!
//! Serialize → write a process-unique `.tmp` staging sibling → fsync →
//! rename → cleanup the staging file on failure. Every durable small-file
//! writer in the workspace routes through here; before the 2026-09-25
//! consolidation five inline copies (session sidecar facts, history pages,
//! the task companion store, the reload baseline, the MCP catalog entry)
//! had drifted in fsync and residue-cleanup behavior.

use std::io::Write;
use std::path::{Path, PathBuf};

/// Writes `contents` to `path` atomically: a process-unique `.tmp` staging
/// sibling is written and fsync'd, then renamed over `path` — a crash
/// leaves either the old complete file or the new complete file, never a
/// torn one. A failed write removes its staging file (no residue beside
/// the target). The parent directory must already exist: callers own their
/// directory-creation discipline (the shared sessions root carries its own
/// 0700 face, [`crate::ensure_sessions_dir`]).
///
/// # Errors
///
/// Returns the underlying I/O error from the create, the write, the sync
/// or the rename.
pub fn write_file(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let tmp = staging_path(path);
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    };
    match write() {
        Ok(()) => Ok(()),
        Err(error) => {
            // A failed write may leave the staging sibling behind; clear it
            // so the target's directory never accumulates residue.
            let _ = std::fs::remove_file(&tmp);
            Err(error)
        }
    }
}

/// The writer-unique staging sibling of `path`: pid plus a per-call atomic
/// sequence, so two concurrent writers never truncate each other's staging
/// file — within this process (review RO-7: the pid alone let two store
/// instances writing the same target share one staging path) and across
/// processes (distinct pid). A rename can only publish a fully written file.
fn staging_path(path: &Path) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    path.with_extension(format!("tmp.{}-{call}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_write_file_roundtrip_and_overwrite() {
        let dir = std::env::temp_dir().join(format!(
            "shadow-atomic-write-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock reads")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("dir creates");
        let path = dir.join("target.json");
        write_file(&path, b"first").expect("writes");
        assert_eq!(std::fs::read(&path).expect("reads"), b"first");
        write_file(&path, b"second").expect("overwrites");
        assert_eq!(std::fs::read(&path).expect("reads"), b"second");
        // No staging residue beside the target after either write.
        let residue: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir reads")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(residue.is_empty(), "no staging residue: {residue:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_write_file_failure_reports_err_and_leaves_no_residue() {
        let dir = std::env::temp_dir().join(format!(
            "shadow-atomic-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock reads")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("dir creates");
        // Failure injection without predicting the staging name (review
        // RO-7 — the name now carries a per-call sequence): the target path
        // is a DIRECTORY, so the final rename fails. The write reports the
        // error, its staging sibling is cleaned, and the target itself is
        // untouched.
        let path = dir.join("target.json");
        std::fs::create_dir(&path).expect("target dir");
        assert!(
            write_file(&path, b"replacement").is_err(),
            "a rename onto a directory fails the write"
        );
        // No staging residue beside the target after the failed write.
        let residue: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir reads")
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(residue.is_empty(), "no staging residue: {residue:?}");
        assert!(path.is_dir(), "the target is untouched by the failed write");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
