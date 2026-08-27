//! Lazy module-level instruction injection (contract 172).
//!
//! The eager chain (contract 159) covers the git root → cwd directory chain
//! and enters the stable system prompt. Files BELOW the cwd — one crate's
//! own `CLAUDE.md` in a multi-crate repo, for example — are invisible to it.
//! This module implements the tail-append channel for them: the session
//! records a trigger when the `read` tool successfully reads a file in a
//! strict subdirectory of the cwd; at the START of the next turn each
//! trigger's directory chain (file's directory up to, but NOT including, the
//! cwd) is collected with the same selector semantics as the eager loader
//! ([`directory_docs`]: exact byte names, `AGENTS.md` over `CLAUDE.md`), and
//! every hit becomes one `<system-reminder>` user message appended at the
//! conversation tail. The system prefix and the already-sent conversation
//! bytes are never touched — this is the zero-prefix-mutation channel.
//!
//! Dedup discipline (the CC regression lesson this contract pins): the
//! injected set is a NON-EVICTING set of absolute paths. A compaction round
//! clears it (the summary does not carry injected tails, so one re-injection
//! after compaction is the price of correct state).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::MAX_DOC_BYTES;
use crate::loader::directory_docs;

/// One instruction file collected for tail injection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyDoc {
    /// The absolute on-disk path (the message names it verbatim).
    pub path: PathBuf,
    /// The file's full text, verbatim (no frontmatter parsing, no `@import`
    /// expansion — contract 172 excludes both from the lazy channel).
    pub content: String,
}

/// The `<system-reminder>` wrapper injected around one lazily collected
/// instruction file (claude-code messages.ts form).
const REMINDER_OPEN: &str = "<system-reminder>\nContents of ";
const REMINDER_MIDDLE: &str = ":\n\n";
const REMINDER_CLOSE: &str = "\n</system-reminder>";

/// Session state for the lazy instruction channel (contract 172): the
/// per-turn trigger set (consumed-and-cleared by the next turn's
/// collection) and the non-evicting injected dedup set keyed by absolute
/// path. Failures are never fatal: unreadable or over-cap files are skipped
/// and recorded in the diagnostics log.
#[derive(Debug, Default)]
pub struct LazyTracker {
    /// Read-tool hits awaiting the next turn's collection.
    triggers: Vec<PathBuf>,
    /// Absolute paths already injected this session. Deliberately a plain
    /// grow-only set: no capacity bound, no eviction (contract 172 hard
    /// semantic — an evicting dedup re-injects duplicates, the CC
    /// regression).
    injected: HashSet<PathBuf>,
    /// Skip diagnostics: unreadable or over-cap files, newest last.
    denials: Vec<String>,
}

impl LazyTracker {
    /// Records a `read` trigger for `path` (the caller has already verified
    /// the read succeeded and the path sits in a strict subdirectory of the
    /// cwd). The path is recorded verbatim; resolution to absolute form is
    /// the caller's job (the tool layer's `resolve_path` already produced an
    /// absolute path).
    pub fn trigger(&mut self, path: PathBuf) {
        self.triggers.push(path);
    }

    /// True when a read of `raw` (as the tool layer resolved it against
    /// `cwd`) should produce a trigger: `resolved` must be a strict
    /// subdirectory path of `cwd` — the cwd itself and everything above it
    /// belong to the eager chain (contract 159) and never re-enter through
    /// the lazy channel.
    #[must_use]
    pub fn should_trigger(cwd: &Path, resolved: &Path) -> bool {
        resolved.starts_with(cwd) && resolved.parent().is_some_and(|p| p != cwd)
    }

    /// Consumes the trigger set and collects the chain files worth
    /// injecting: for each trigger, the directories from the file's parent
    /// up to (excluding) `cwd` contribute at most one instruction file each
    /// (the eager selector semantics). Chain order is NEAR-CWD FIRST
    /// (outer before inner — contract 172): the levels are gathered
    /// bottom-up then walked top-down, so the file whose directory sits
    /// just below the cwd lands before the deeper one's. Files already in
    /// the injected set are skipped; newly injected ones are added
    /// (non-evicting). Errors are non-fatal skips with a denial entry
    /// naming the path.
    pub fn collect(&mut self, cwd: &Path) -> Vec<LazyDoc> {
        let triggers = std::mem::take(&mut self.triggers);
        let mut docs = Vec::new();
        for trigger in triggers {
            let Some(parent) = trigger.parent() else {
                continue;
            };
            let mut levels = Vec::new();
            let mut level = Some(parent);
            while let Some(dir) = level {
                if dir == cwd {
                    break;
                }
                levels.push(dir);
                level = dir.parent();
            }
            levels.reverse();
            for dir in levels {
                for path in directory_docs(dir) {
                    if self.injected.contains(&path) {
                        continue;
                    }
                    match read_lazy_doc(&path) {
                        Ok(doc) => {
                            self.injected.insert(path.clone());
                            docs.push(doc);
                        }
                        Err(reason) => self.denials.push(reason),
                    }
                }
            }
        }
        docs
    }

    /// Renders one collected document as the tail-append user message body
    /// (the `<system-reminder>` form, contract 172).
    #[must_use]
    pub fn reminder_message(doc: &LazyDoc) -> String {
        format!(
            "{REMINDER_OPEN}{}{REMINDER_MIDDLE}{}{REMINDER_CLOSE}",
            doc.path.display(),
            doc.content
        )
    }

    /// Clears the injected dedup set (a compaction round; the summary does
    /// not carry tail-injected content, so re-reads re-inject exactly once).
    pub fn clear_injected(&mut self) {
        self.injected.clear();
    }

    /// The recorded skip diagnostics (unreadable / over-cap files), oldest
    /// first. Read once at observability points; never cleared mid-session.
    #[must_use]
    pub fn denials(&self) -> &[String] {
        &self.denials
    }

    /// The pending trigger count (tests observe consumption discipline).
    #[must_use]
    pub fn pending_triggers(&self) -> usize {
        self.triggers.len()
    }

    /// The injected dedup set size (tests observe the non-evicting shape).
    #[must_use]
    pub fn injected_len(&self) -> usize {
        self.injected.len()
    }
}

/// Reads one lazy instruction document: full text, capped at
/// [`MAX_DOC_BYTES`] (the same value as the eager single-document cap,
/// contract 159/172). No frontmatter parsing and no `@import` expansion —
/// the lazy channel injects the file verbatim (contract 172 exclusions).
/// A pre-read metadata check bounds memory before the allocation (the 159
/// pre-read guard discipline).
fn read_lazy_doc(path: &Path) -> Result<LazyDoc, String> {
    if let Ok(meta) = std::fs::metadata(path)
        && let Ok(size) = usize::try_from(meta.len())
        && size > MAX_DOC_BYTES
    {
        return Err(format!(
            "lazy instruction skipped ({} bytes over the {}-byte cap): {}",
            size,
            MAX_DOC_BYTES,
            path.display()
        ));
    }
    let content = std::fs::read_to_string(path).map_err(|e| {
        format!(
            "lazy instruction skipped (unreadable: {e}): {}",
            path.display()
        )
    })?;
    if content.len() > MAX_DOC_BYTES {
        return Err(format!(
            "lazy instruction skipped ({} bytes over the {}-byte cap): {}",
            content.len(),
            MAX_DOC_BYTES,
            path.display()
        ));
    }
    Ok(LazyDoc {
        path: path.to_path_buf(),
        content,
    })
}
