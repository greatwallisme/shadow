//! The file half of `/rewind` (contract 193): walk the target
//! checkpoint's entries and restore each path, with the witnessed-birth
//! deletion rule and per-path skip accounting. Nothing here is silent —
//! every path lands in exactly one of the three report buckets.

use std::collections::HashSet;
use std::io;
use std::path::Path;

use shadow_protocol::FileCheckpointEntry;

use super::FileHistory;

/// One skip, with its reason — the honesty face of the "no silently
/// swallowed paths" rule (contract 193 Forbidden).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipReason {
    /// The stored path that was skipped.
    pub path: String,
    /// Why: one of the `SKIP_*` labels.
    pub reason: &'static str,
}

/// Skip reason labels (single-sourced for the notice face).
pub mod skip_labels {
    /// The path currently exists as a symlink / hardlink / non-regular
    /// file (CC v2.1.216 safety skip).
    pub const NON_REGULAR: &str = "non-regular";
    /// The checkpoint references a blob that is no longer on disk.
    pub const MISSING_BLOB: &str = "missing-blob";
    /// The path's current content already equals the target content (or
    /// the absent-marker deletion had nothing to delete).
    pub const UNCHANGED: &str = "unchanged";
    /// A restore-side IO failure on this path (fail-open, counted).
    pub const IO: &str = "io";
    /// The path is marked absent and no later snapshot ever saw it exist:
    /// the deletion rule refuses to act on an unwitnessed birth.
    pub const NOT_WITNESSED: &str = "not-witnessed";
}

/// The outcome of one restore pass: every path in exactly one bucket.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreReport {
    /// Paths whose content (and mode) was copied back from a blob.
    pub restored: Vec<String>,
    /// Paths deleted under the witnessed-birth rule.
    pub deleted: Vec<String>,
    /// Paths skipped, each with its reason.
    pub skipped: Vec<SkipReason>,
}

impl RestoreReport {
    /// The single-line notice body (contract 193): all three counts ride
    /// it, never a subset.
    #[must_use]
    pub fn notice_text(&self) -> String {
        format!(
            "restored {} · deleted {} · skipped {}",
            self.restored.len(),
            self.deleted.len(),
            self.skipped.len()
        )
    }
}

impl FileHistory {
    /// Executes the file restore for `target` (the target checkpoint's
    /// entries; `hash: None` is the absent marker). `witnessed` holds the
    /// stored paths any LATER snapshot saw exist — deletions only apply
    /// to that set (the witnessed-birth rule; deletion safety is built on
    /// observations, never on an "I enumerated everything" claim).
    ///
    /// Per-path failures are counted into `skipped`, never fatal: one bad
    /// path cannot abort the remaining restores.
    pub fn restore(
        &self,
        target: &[FileCheckpointEntry],
        witnessed: &HashSet<String>,
    ) -> RestoreReport {
        let mut report = RestoreReport::default();
        for entry in target {
            let abs = self.resolve_path(&entry.path);
            match &entry.hash {
                Some(hash) => {
                    self.restore_existing(&abs, &entry.path, hash, entry.mode, &mut report);
                }
                None => self.restore_absent(&abs, &entry.path, witnessed, &mut report),
            }
        }
        report
    }

    /// `hash: Some` — copy the blob back when the current content differs.
    fn restore_existing(
        &self,
        abs: &Path,
        stored: &str,
        hash: &str,
        mode: Option<u32>,
        report: &mut RestoreReport,
    ) {
        let skipped = |reason: &'static str, report: &mut RestoreReport| {
            report.skipped.push(SkipReason {
                path: stored.to_owned(),
                reason,
            });
        };
        match self.fs.stat(abs) {
            // Exists but symlink / hardlink / directory: never rewrite
            // through an alias (CC v2.1.216 skip rule).
            Ok(_) if !self.fs.is_trackable_file(abs) => skipped(skip_labels::NON_REGULAR, report),
            Ok(_) => {
                let same = self
                    .fs
                    .read(abs)
                    .ok()
                    .is_some_and(|bytes| super::content_hash(&bytes) == hash);
                if same {
                    skipped(skip_labels::UNCHANGED, report);
                } else {
                    self.restore_copy(stored, abs, hash, mode, report);
                }
            }
            // Currently absent: the blob brings the file back.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.restore_copy(stored, abs, hash, mode, report);
            }
            Err(_) => skipped(skip_labels::IO, report),
        }
    }

    /// Copies `{root}/{hash}` to `abs`, creating parents and restoring the
    /// mode; every failure lands in `skipped` with its reason. A mode
    /// restore failure is best-effort: the content is back, so the path
    /// still counts restored.
    fn restore_copy(
        &self,
        stored: &str,
        abs: &Path,
        hash: &str,
        mode: Option<u32>,
        report: &mut RestoreReport,
    ) {
        let skipped = |reason: &'static str, report: &mut RestoreReport| {
            report.skipped.push(SkipReason {
                path: stored.to_owned(),
                reason,
            });
        };
        // Contract 193 批2修订 (third-party review FH-1): the read-side hash
        // shape gate. `hash` rides a session JSONL (a local-trust file, but
        // tamper/corruption happens) and joins a pool path — an absolute or
        // `..`-bearing value would turn `dir.join(hash)` into a path
        // traversal: read any file, write it anywhere. Only pool-named
        // hashes reach the blob lookup; anything else skips as MISSING_BLOB
        // (the established "value gone" face).
        if !crate::filehistory::is_blob_name(hash) {
            skipped(skip_labels::MISSING_BLOB, report);
            return;
        }
        let dir = self.source_dir(hash);
        if !self.fs.blob_exists(&dir, hash) {
            skipped(skip_labels::MISSING_BLOB, report);
            return;
        }
        if let Some(parent) = abs.parent()
            && self.fs.create_dir_all(parent).is_err()
        {
            skipped(skip_labels::IO, report);
            return;
        }
        if self.fs.copy_blob(&dir, hash, abs).is_err() {
            skipped(skip_labels::IO, report);
            return;
        }
        if let Some(mode) = mode {
            let _unused = self.fs.set_mode(abs, mode);
        }
        report.restored.push(stored.to_owned());
    }

    /// `hash: None` — delete only what later snapshots witnessed born.
    fn restore_absent(
        &self,
        abs: &Path,
        stored: &str,
        witnessed: &HashSet<String>,
        report: &mut RestoreReport,
    ) {
        let mut skipped = |reason: &'static str| {
            report.skipped.push(SkipReason {
                path: stored.to_owned(),
                reason,
            });
        };
        if !witnessed.contains(stored) {
            skipped(skip_labels::NOT_WITNESSED);
            return;
        }
        match self.fs.stat(abs) {
            // Already absent: nothing to delete.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                skipped(skip_labels::UNCHANGED);
            }
            Err(_) => skipped(skip_labels::IO),
            Ok(_) if !self.fs.is_trackable_file(abs) => {
                // The path turned into a symlink / hardlink / directory
                // since it was witnessed (FH-8, 2026-10-05 批3c修订): the
                // present arm's non-regular discipline applies to deletes
                // too — never unlink what the snapshot did not record.
                skipped(skip_labels::NON_REGULAR);
            }
            Ok(_) => match self.fs.remove_file(abs) {
                Ok(()) => report.deleted.push(stored.to_owned()),
                Err(_) => skipped(skip_labels::IO),
            },
        }
    }
}
