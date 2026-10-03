//! The blob-pool sweep face (contract 193 cleanup, 2026-10-03 revision):
//! orphan eviction past a grace window plus a soft capacity cap, both over
//! the project pool only. The legacy pool is a read-only fallback source —
//! the sweep never lists or deletes from it.

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use super::FileHistory;

/// The orphan grace window in hours (`BLOB_ORPHAN_GRACE_HOURS`): an
/// unreferenced blob younger than this is never swept — the write-before-edit
/// backup lands BEFORE the checkpoint event that references it, so a live
/// session's freshest backups are legitimately unreferenced for a while.
pub const BLOB_ORPHAN_GRACE_HOURS: u64 = 24;

/// The soft capacity cap in megabytes (`BLOB_POOL_SOFT_CAP_MB`): past it the
/// sweep evicts oldest-mtime blobs (referenced ones included — a lost blob
/// degrades one rewind path to the counted `MISSING_BLOB` skip, the session
/// itself stays intact) until the pool fits again.
pub const BLOB_POOL_SOFT_CAP_MB: u64 = 1024;

/// The sweep outcome: the deleted blob names with the bytes reclaimed, plus
/// the per-file deletion failures (counted, never fatal — the session-sweep
/// fail-open symmetry).
#[derive(Debug, Default)]
pub struct SweepReport {
    /// Names of the blobs this sweep removed (or would remove, dry-run).
    pub deleted: Vec<String>,
    /// Total bytes reclaimed by `deleted`.
    pub bytes: u64,
    /// Blobs that were sweep candidates but whose deletion failed.
    pub skipped: usize,
}

impl SweepReport {
    /// The one-line human face the gc report consumes.
    #[must_use]
    pub fn notice_text(&self) -> String {
        format!(
            "pruned {} blobs ({bytes} bytes), {skipped} skipped",
            self.deleted.len(),
            bytes = self.bytes,
            skipped = self.skipped
        )
    }
}

/// True for a 64-char lowercase-hex file name — the only pool entries the
/// sweep may touch. Subdirectories and anything else in the pool directory
/// are untouchable user data as far as this face is concerned.
fn is_blob_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl FileHistory {
    /// Sweeps the project pool (contract 193 cleanup): pool entries outside
    /// `referenced` whose mtime predates `now - grace` go first, then
    /// oldest-mtime eviction until the pool fits `soft_cap` bytes. With
    /// `commit` false the identical candidate set is computed and reported
    /// while nothing is deleted (the gc `--dry-run` face).
    #[must_use]
    pub fn sweep(
        &self,
        referenced: &HashSet<String>,
        now: SystemTime,
        grace: Duration,
        soft_cap: u64,
        commit: bool,
    ) -> SweepReport {
        let mut report = SweepReport::default();
        let mut entries: Vec<_> = self
            .fs
            .list_pool(&self.root)
            .into_iter()
            .filter(|entry| is_blob_name(&entry.name))
            .collect();
        // Orphan phase: unreferenced and older than the grace window.
        let cutoff = now.checked_sub(grace);
        entries.retain_mut(|entry| {
            let orphan = cutoff.is_some_and(|cutoff| entry.mtime < cutoff)
                && !referenced.contains(&entry.name);
            if !orphan {
                return true;
            }
            if !commit {
                report.deleted.push(entry.name.clone());
                report.bytes += entry.size;
                return false;
            }
            match self.fs.remove_blob(&self.root, &entry.name) {
                Ok(()) => {
                    report.deleted.push(entry.name.clone());
                    report.bytes += entry.size;
                }
                Err(_) => report.skipped += 1,
            }
            false
        });
        // Capacity phase: oldest first, referenced blobs included — the cap
        // is a backstop, not a reference-preserving guarantee.
        entries.sort_by(|a, b| a.mtime.cmp(&b.mtime).then_with(|| a.name.cmp(&b.name)));
        let mut total: u64 = entries.iter().map(|entry| entry.size).sum();
        for entry in &entries {
            if total <= soft_cap {
                break;
            }
            if !commit {
                report.deleted.push(entry.name.clone());
                report.bytes += entry.size;
                total -= entry.size;
                continue;
            }
            match self.fs.remove_blob(&self.root, &entry.name) {
                Ok(()) => {
                    report.deleted.push(entry.name.clone());
                    report.bytes += entry.size;
                    total -= entry.size;
                }
                Err(_) => report.skipped += 1,
            }
        }
        report
    }
}
