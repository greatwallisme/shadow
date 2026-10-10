//! The blob-pool sweep face (contract 193 cleanup, 2026-10-03 revision):
//! orphan eviction past a grace window plus a soft capacity cap, both over
//! the project pool only. The legacy pool is a read-only fallback source —
//! the sweep never lists or deletes from it.

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use super::{FileHistory, is_blob_name};

/// The orphan grace window in hours (`BLOB_ORPHAN_GRACE_HOURS`): an
/// unreferenced blob younger than this is never swept — the write-before-edit
/// backup lands BEFORE the checkpoint event that references it, so a live
/// session's freshest backups are legitimately unreferenced for a while.
pub const BLOB_ORPHAN_GRACE_HOURS: u64 = 24;

/// The grace window in seconds, derived at the constant's own site (the
/// 2026-10-03 review F-14 altitude fix): consumers take this instead of
/// re-deriving the hour→second math at every call site.
pub const BLOB_ORPHAN_GRACE_SECS: u64 = BLOB_ORPHAN_GRACE_HOURS * 3600;

/// The soft capacity cap in megabytes (`BLOB_POOL_SOFT_CAP_MB`): past it the
/// sweep evicts oldest-mtime blobs (referenced ones included — a lost blob
/// degrades one rewind path to the counted `MISSING_BLOB` skip, the session
/// itself stays intact) until the pool fits again.
pub const BLOB_POOL_SOFT_CAP_MB: u64 = 1024;

/// The cap in bytes, derived beside the megabyte constant for the same
/// reason as [`BLOB_ORPHAN_GRACE_SECS`].
pub const BLOB_POOL_SOFT_CAP_BYTES: u64 = BLOB_POOL_SOFT_CAP_MB * 1024 * 1024;

/// The sweep outcome: the deleted blob names with the bytes reclaimed, plus
/// the per-file deletion failures (counted, never fatal — the session-sweep
/// fail-open symmetry). The report face is the CLI's `GcOutcome::report_line`
/// — the single human formatting site (2026-10-03 review F-9: no per-report
/// format copies).
#[derive(Debug, Default)]
pub struct SweepReport {
    /// Names of the blobs this sweep removed (or would remove, dry-run).
    pub deleted: Vec<String>,
    /// Total bytes reclaimed by `deleted`.
    pub bytes: u64,
    /// Blobs that were sweep candidates but whose deletion failed.
    pub skipped: usize,
    /// Crash-residue staging files (`.tmp-{pid}-{seq}`, `write_blob`'s
    /// sibling) removed this sweep (batch 4c2, third-party review FH-9) —
    /// counted apart from `deleted` because they are not blobs, just
    /// orphaned writer debris.
    pub residue_removed: usize,
}

/// The one-listing sweep gate (the gc face's pre-scan): whether the pool
/// holds any blob-shaped entry and the oldest blob mtime in the same walk.
#[derive(Debug, Clone, Copy, Default)]
pub struct SweepGate {
    /// At least one blob-shaped pool entry exists.
    pub has_candidates: bool,
    /// The oldest blob mtime — the FH-6 scan floor; `None` exactly when
    /// `has_candidates` is false.
    pub oldest_mtime: Option<std::time::SystemTime>,
}

/// Records one sweep outcome into `report` (2026-10-03 review F-12: the
/// delete-and-report bookkeeping has exactly this one implementation across
/// both phases). Dry-run pushes the candidate and reports it as gone;
/// commit runs `remove` and accounts the result. Returns true when the entry
/// counts as gone — deleted, or reported as would-delete.
fn record_removal(
    report: &mut SweepReport,
    name: &str,
    size: u64,
    commit: bool,
    remove: impl FnOnce() -> std::io::Result<()>,
) -> bool {
    if !commit {
        report.deleted.push(name.to_owned());
        report.bytes += size;
        return true;
    }
    if let Ok(()) = remove() {
        report.deleted.push(name.to_owned());
        report.bytes += size;
        true
    } else {
        report.skipped += 1;
        false
    }
}

impl FileHistory {
    /// One-listing answer to the gc face's two gate questions: whether the
    /// project pool holds any blob-shaped entry (the cheap gate that skips
    /// the mark build for pools with nothing to sweep, 2026-10-03 review
    /// F-11) and the oldest blob mtime — the FH-6 scan floor (2026-10-05
    /// 批3c修订): sessions written before it cannot reference any blob. A
    /// single pool walk serves both, where the gc face used to pay two.
    #[must_use]
    pub fn sweep_gate(&self) -> SweepGate {
        let mut gate = SweepGate::default();
        for entry in self.fs.list_pool(&self.root) {
            if is_blob_name(&entry.name) {
                gate.has_candidates = true;
                gate.oldest_mtime = Some(match gate.oldest_mtime {
                    Some(oldest) => oldest.min(entry.mtime),
                    None => entry.mtime,
                });
            }
        }
        gate
    }

    /// Sweeps the project pool (contract 193 cleanup): pool entries outside
    /// `referenced` whose mtime predates `now - grace` go first, then
    /// oldest-mtime eviction until the pool fits `soft_cap` bytes. With
    /// `commit` false the identical candidate set is computed and reported
    /// while nothing is deleted (the gc `--dry-run` face).
    ///
    /// A failed deletion keeps the blob's bytes in the capacity accounting
    /// (2026-10-03 review F-10): the blob is still on disk, so the cap phase
    /// sees the pool as it IS — otherwise a batch of undeletable blobs
    /// would let the sweep declare victory over a pool still past its cap.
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
        // Orphan-phase cutoff (hoisted: the crash-residue phase below rides
        // the same grace window).
        let cutoff = now.checked_sub(grace);
        let mut entries: Vec<_> = self.fs.list_pool(&self.root).into_iter().collect();
        // Crash-residue phase (batch 4c2, third-party review FH-9): a
        // `write_blob` staging file (`.tmp-{pid}-{seq}`) orphaned by a
        // killed process sat outside `is_blob_name` forever — invisible to
        // every sweep, one file per crash, growing without bound. Staging
        // files older than the grace window cannot belong to a live writer
        // (a live writer is sub-second), so they ride the SAME cutoff and
        // the SAME delete-and-report bookkeeping. A FRESH staging file
        // stays untouched AND out of the capacity accounting: it is not a
        // blob, it will be renamed within moments, and counting it would
        // over-evict live blobs (the F-10 on-disk-truth rule applies to
        // blobs, not debris).
        if let Some(cutoff) = cutoff {
            let mut residue = Vec::new();
            entries.retain(|entry| {
                if entry.name.starts_with(".tmp-") {
                    residue.push(entry.clone());
                    false
                } else {
                    true
                }
            });
            for entry in residue {
                if entry.mtime >= cutoff {
                    continue;
                }
                // Review round 2 (batch 4c2 review C1): residue does NOT ride
                // `record_removal`'s deleted/bytes ledger — those count BLOBS
                // (the `deleted`/`bytes` field docs say so, and `shadow gc`
                // prints them as "N blobs (M bytes)"); the residue's own
                // counter is `residue_removed`. The rollout-side sweep
                // already kept the two apart. Dry-run semantics preserved:
                // the removal closure only runs under `commit`.
                let gone = if commit {
                    self.fs.remove_blob(&self.root, &entry.name).is_ok()
                } else {
                    true
                };
                if gone {
                    report.residue_removed += 1;
                }
            }
        }
        // The blob universe for the remaining phases: everything that is
        // not a blob-shaped name (and not the debris already handled).
        entries.retain(|entry| is_blob_name(&entry.name));
        let mut stuck_bytes: u64 = 0;
        entries.retain_mut(|entry| {
            let orphan = cutoff.is_some_and(|cutoff| entry.mtime < cutoff)
                && !referenced.contains(&entry.name);
            if !orphan {
                return true;
            }
            let gone = record_removal(&mut report, &entry.name, entry.size, commit, || {
                self.fs.remove_blob(&self.root, &entry.name)
            });
            if !gone {
                stuck_bytes += entry.size;
            }
            false
        });
        // Capacity phase: oldest first, referenced blobs included — the cap
        // is a backstop, not a reference-preserving guarantee. `total` is
        // the on-disk truth: survivors plus every blob the orphan phase
        // could not remove.
        entries.sort_by(|a, b| a.mtime.cmp(&b.mtime).then_with(|| a.name.cmp(&b.name)));
        let mut total: u64 = entries.iter().map(|entry| entry.size).sum::<u64>() + stuck_bytes;
        for entry in &entries {
            if total <= soft_cap {
                break;
            }
            let gone = record_removal(&mut report, &entry.name, entry.size, commit, || {
                self.fs.remove_blob(&self.root, &entry.name)
            });
            if gone {
                total -= entry.size;
            }
        }
        report
    }
}
