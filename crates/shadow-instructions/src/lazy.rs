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
//! ([`directory_docs`]: exact byte names, `AGENTS.md` over `CLAUDE.md`]), and
//! every hit becomes one `<system-reminder>` user message appended at the
//! conversation tail. The system prefix and the already-sent conversation
//! bytes are never touched — this is the zero-prefix-mutation channel.
//!
//! Path discipline (review fix F2): triggers are CANONICALIZED absolute
//! paths before entering the trigger set, and every chain level is
//! re-anchored against the canonical cwd at collection — a `..`-laden read
//! path can never walk the chain above the cwd into eager territory or
//! outside the project, and the dedup set's keys cannot drift between
//! lexical spellings of one file.
//!
//! Bounded collection (review fix F6): the per-turn aggregate is capped at
//! [`MAX_CHAIN_BYTES`] (the eager chain's own cap) and only regular files
//! are read (a FIFO named `AGENTS.md` must not hang the turn — the 052
//! lesson); skips are surfaced, never silent.
//!
//! Dedup discipline (the CC regression lesson this contract pins): the
//! injected set is a NON-EVICTING set of absolute paths. A compaction round
//! clears it (the summary does not carry injected tails, so one re-injection
//! after compaction is the price of correct state). A resumed session
//! re-seeds it from the persisted injection events (review fix F3).
//!
//! Break-the-chain rule (contract 172 revision): a directory the model
//! wrote this session (`write`/`edit` tool face) stops contributing —
//! external content must not re-enter through the high-trust reminder
//! frame after the model itself was talked into writing it. The reminder
//! header path is a flattened display face (control/invisible characters
//! dropped, angle brackets neutralized), so a hostile directory name
//! cannot forge header lines. Trust is structural: an unarmed
//! ([`Default`]) tracker collects nothing — production arms via
//! [`LazyTracker::trusted`] after the 008/042 gate.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::MAX_CHAIN_BYTES;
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
/// instruction file (claude-code messages.ts form). Exported so downstream
/// consumers (compaction keep-region selection, contract 173) can recognize
/// the exact injected shape instead of re-deriving it lexically.
pub const REMINDER_OPEN: &str = "<system-reminder>\nContents of ";
const REMINDER_MIDDLE: &str = ":\n\n";
/// The closing half of the [`REMINDER_OPEN`] wrapper; exported with it for
/// the same shape-exact recognition (contract 173 review fix).
pub const REMINDER_CLOSE: &str = "\n</system-reminder>";

/// Session state for the lazy instruction channel (contract 172): the
/// per-turn trigger set (consumed-and-cleared by the next turn's
/// collection), the non-evicting injected dedup set keyed by absolute
/// path, and the model-written directories whose instruction files never
/// inject. Failures are never fatal: unreadable or over-cap files are
/// skipped and recorded in the diagnostics log.
///
/// Trust is carried BY the tracker (contract 023 revision): the 172
/// absolute rule — an untrusted project never reads or injects through
/// this channel — lives structurally in [`LazyTracker::collect`], not only
/// at the CLI arming site. [`Default`] is untrusted and collects nothing;
/// production arms via [`LazyTracker::trusted`].
#[derive(Debug, Default)]
pub struct LazyTracker {
    /// Armed only after the caller verified project trust (the 008/042
    /// gate); `false` (the derived default) makes `collect` structurally
    /// empty.
    trusted: bool,
    /// Read-tool hits awaiting the next turn's collection.
    triggers: Vec<PathBuf>,
    /// Absolute paths already injected this session. Deliberately a plain
    /// grow-only set: no capacity bound, no eviction (contract 172 hard
    /// semantic — an evicting dedup re-injects duplicates, the CC
    /// regression).
    injected: HashSet<PathBuf>,
    /// Canonical directories the model wrote this session (contract 172
    /// revision, the break-the-chain rule): an instruction file whose
    /// CONTAINING directory is one of them never injects. External content
    /// must not re-enter the conversation through the high-trust reminder
    /// frame after the model itself was talked into writing it; files the
    /// OPERATOR writes are unaffected (only tool writes are recorded). The
    /// set persists across compaction — a summary dropping reminders does
    /// not un-write files.
    written: HashSet<PathBuf>,
    /// Instruction files whose skip denial already surfaced this session:
    /// the model-written suppression re-arms on every later read in that
    /// directory, and re-emitting the identical skip turn after turn is
    /// noise, not observability. Never cleared — like `written`, the rule
    /// it reports stays true for the session's whole life.
    denied: HashSet<PathBuf>,
    /// Skip diagnostics as (reason-kind, path) pairs, newest last (batch
    /// 4c2, NI-6): the structured form — the event face splits path and
    /// reason instead of carrying the whole human-readable sentence in the
    /// `path` field.
    denials: Vec<(String, String)>,
}

impl LazyTracker {
    /// The production constructor: the caller has verified project trust
    /// (the 008/042 gate) before arming the channel.
    #[must_use]
    pub fn trusted() -> Self {
        Self {
            trusted: true,
            ..Default::default()
        }
    }

    /// Records one CANONICALIZED file path the model wrote this session
    /// (the `write`/`edit` tool face): its containing directory stops
    /// contributing lazy injections for the rest of the session.
    pub fn note_written(&mut self, canonical_path: &Path) {
        if let Some(parent) = canonical_path.parent() {
            self.written.insert(parent.to_path_buf());
        }
    }

    /// Records a `read` trigger for `path` (the caller has already verified
    /// the read succeeded and the path sits in a strict subdirectory of the
    /// cwd). The path must be the CANONICALIZED absolute form (review fix
    /// F2): the caller canonicalizes before this call, so the trigger set
    /// and the dedup keys can never carry `..` segments or lexical-variant
    /// spellings of one file.
    pub fn trigger(&mut self, path: PathBuf) {
        self.triggers.push(path);
    }

    /// True when a read of `raw` (as the tool layer resolved it against
    /// `cwd`) should produce a trigger: `resolved` must be a strict
    /// subdirectory path of `cwd` — the cwd itself and everything above it
    /// belong to the eager chain (contract 159) and never re-enter through
    /// the lazy channel. Both paths must already be canonical: `..`
    /// segments and symlink targets are resolved by the caller before this
    /// judgment (a lexical `starts_with` over un-normalized paths is the
    /// escape hatch review F2 closed).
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
    /// naming the path. The turn's collection is bounded by the eager
    /// chain's aggregate cap ([`MAX_CHAIN_BYTES`], contract 159/172): once
    /// the collected content reaches it, the remaining chain levels are
    /// skipped with a denial naming the cap — the per-turn tail growth is
    /// structurally bounded no matter how deep the chains run.
    pub fn collect(&mut self, cwd: &Path) -> Vec<LazyDoc> {
        // The 172 absolute rule, carried structurally (contract 023
        // revision): a tracker not armed as trusted collects nothing — the
        // CLI trust gate is no longer the only line of defense.
        if !self.trusted {
            return Vec::new();
        }
        let triggers = std::mem::take(&mut self.triggers);
        let mut docs = Vec::new();
        let mut total = 0usize;
        for trigger in triggers {
            // Defense-in-depth vs lexical escape (review F2): triggers are
            // canonicalized at RECORD time, but a stale or resumed-session
            // trigger could carry `..` segments whose OS-resolved chain
            // would walk ABOVE the cwd. Re-anchor every level against the
            // canonical cwd before collecting: a level that is not a
            // strict descendant of the cwd contributes nothing.
            let Some(parent) = trigger.parent() else {
                continue;
            };
            let mut levels = Vec::new();
            let mut level = Some(parent);
            while let Some(dir) = level {
                if dir == cwd {
                    break;
                }
                // A `..` segment resolves ABOVE the cwd: the level (and
                // every level above it in this chain) is outside the lazy
                // channel's territory — the eager chain (contract 159)
                // owns the cwd and above.
                if !dir.starts_with(cwd) {
                    break;
                }
                levels.push(dir);
                level = dir.parent();
            }
            levels.reverse();
            for dir in levels {
                for path in directory_docs(dir) {
                    // Break-the-chain rule (contract 172 revision): an
                    // instruction file whose CONTAINING directory the model
                    // wrote this session never injects, and the skip
                    // surfaces as a denial (a skip the operator never sees
                    // is a skip the contract did not pin). The judgment is
                    // per FILE, not per chain level: `directory_docs` also
                    // returns `dir/.shadow/AGENTS.md`, whose containing
                    // directory is `dir/.shadow` — so a model write to the
                    // instruction file itself (or anything beside it in
                    // `.shadow`) suppresses it even though the chain level
                    // `dir` was never written, while a write in `dir` does
                    // not silence the operator's `dir/.shadow` file.
                    let model_written = path
                        .parent()
                        .is_some_and(|parent| self.written.contains(parent));
                    if model_written {
                        // The denial surfaces ONCE per session: the
                        // suppression re-triggers on every later read in the
                        // directory, and a repeated identical skip would
                        // flood the event stream (`denied` never clears —
                        // the rule it reports persists).
                        if !self.injected.contains(&path) && self.denied.insert(path.clone()) {
                            self.denials.push((
                                "model-written directory".to_owned(),
                                path.display().to_string(),
                            ));
                        }
                        continue;
                    }
                    if self.injected.contains(&path) {
                        continue;
                    }
                    if total >= MAX_CHAIN_BYTES {
                        // Same once-per-session discipline as the
                        // model-written arm (NI-4, 2026-10-05 批3c修订):
                        // every re-trigger of the same skip would flood the
                        // event stream otherwise.
                        if self.denied.insert(path.clone()) {
                            self.denials.push((
                                "chain aggregate over cap".to_owned(),
                                path.display().to_string(),
                            ));
                        }
                        continue;
                    }
                    match read_lazy_doc(&path) {
                        Ok(doc) => {
                            total += doc.content.len();
                            self.injected.insert(path.clone());
                            docs.push(doc);
                        }
                        Err(reason) => {
                            if self.denied.insert(path.clone()) {
                                // read_lazy_doc's reason already names the
                                // path inside the sentence; the structured
                                // pair carries the KIND and the path.
                                self.denials.push((reason, path.display().to_string()));
                            }
                        }
                    }
                }
            }
        }
        docs
    }

    /// Renders one collected document as the tail-append user message body
    /// (the `<system-reminder>` form, contract 172). The header path is the
    /// DISPLAY face: control characters (a newline inside a directory name
    /// could forge header lines), invisible/bidi characters, and angle
    /// brackets (tag forgery) are flattened first — the same render-face
    /// shape the memory channel pinned (contract 160 revision). The dedup
    /// set and the event payload keep the raw path.
    #[must_use]
    pub fn reminder_message(doc: &LazyDoc) -> String {
        format!(
            "{REMINDER_OPEN}{}{REMINDER_MIDDLE}{}{REMINDER_CLOSE}",
            display_safe_path(&doc.path),
            // 2026-09-25 review revision AG-10/D6: the body used to inject
            // verbatim (only the header path was cleaned) — a file whose
            // text forged a `</system-reminder>` close could break out of
            // the reminder frame. The trusted-content cleaner strips
            // invisible characters and replaces control characters; since
            // the 2026-10-05 批3b修订 (contract 158) it escapes the
            // authoritative tag family instead of neutralizing every
            // bracket — the forged-close vector stays closed (the
            // `</system-reminder>` spelling is in the escape family),
            // ordinary code fragments ride verbatim, and the channel stays
            // wrap-exempt (contract 033, 2026-09-25 revision, trusted
            // classification).
            shadow_sanitize::sanitize_trusted_content(&doc.content)
        )
    }

    /// Clears the injected dedup set (a compaction round; the summary does
    /// not carry tail-injected content, so re-reads re-inject exactly once).
    pub fn clear_injected(&mut self) {
        self.injected.clear();
    }

    /// Re-seeds the injected dedup set after a session resume (contract
    /// 172 review fix F3): the persisted `LazyInstructionInjected` events
    /// after the last compaction record every path the live session had
    /// injected; without re-seeding, a resumed session's first read of an
    /// already-injected directory would inject a duplicate reminder.
    pub fn seed_injected<'a>(&mut self, paths: impl IntoIterator<Item = &'a Path>) {
        self.injected
            .extend(paths.into_iter().map(Path::to_path_buf));
    }

    /// Takes the recorded skip diagnostics (unreadable / over-cap /
    /// non-regular files), oldest first, clearing the log: the caller
    /// surfaces them as `LazyInstructionSkipped` events at the turn's
    /// injection point (contract 172 observability — a skip the operator
    /// never sees is a skip the contract did not pin).
    pub fn take_denials(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.denials)
    }

    /// The recorded skip diagnostics (unreadable / over-cap files), oldest
    /// first. Read-only observability; prefer [`Self::take_denials`] at the
    /// production emission point.
    #[must_use]
    pub fn denials(&self) -> &[(String, String)] {
        &self.denials
    }

    /// The injected dedup set size (tests observe the non-evicting shape).
    #[must_use]
    pub fn injected_len(&self) -> usize {
        self.injected.len()
    }
}

/// Flattens a path for the reminder header display face (contract 172
/// revision): control characters are dropped (a newline in a directory name
/// could forge header lines), invisible/bidi characters are stripped, and
/// angle brackets are neutralized so the header can never assemble a
/// tag-looking sequence — the same render-face shape the memory channel
/// pinned (contract 160 revision). Dedup and event payloads stay raw.
#[must_use]
fn display_safe_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let flat: String = raw.chars().filter(|c| !c.is_control()).collect();
    // 2026-09-26 review fix (AG-10 single-source completion): the strip tail
    // is the shared trusted-content composition, not a local spelling — the
    // control-char filter above stays path-specific. The 2026-10-05 批3b
    // 修订 narrowed the shared cleaner to escape-family (contract 158), so
    // this display face KEEPS full neutralization on top (the header is a
    // path render face, not instruction content — a hostile directory name
    // must not assemble any tag shape; escape products carry no angle
    // brackets, the order is safe).
    shadow_sanitize::sanitize_trusted_content_neutralized(&flat)
}

/// Reads one lazy instruction document: full text, capped at
/// [`MAX_DOC_BYTES`] (the same value as the eager single-document cap,
/// contract 159/172). No frontmatter parsing and no `@import` expansion —
/// the lazy channel injects the file verbatim (contract 172 exclusions).
/// A pre-read metadata check bounds memory before the allocation (the 159
/// pre-read guard discipline) and rejects non-regular files: a FIFO or
/// device named `AGENTS.md` would block the collection read forever (the
/// 052 special-file lesson pinned at the collection face).
fn read_lazy_doc(path: &Path) -> Result<LazyDoc, String> {
    if let Ok(meta) = std::fs::metadata(path) {
        if !meta.is_file() {
            return Err(format!(
                "lazy instruction skipped (not a regular file): {}",
                path.display()
            ));
        }
        if let Ok(size) = usize::try_from(meta.len())
            && size > MAX_DOC_BYTES
        {
            return Err(format!(
                "lazy instruction skipped ({} bytes over the {}-byte cap): {}",
                size,
                MAX_DOC_BYTES,
                path.display()
            ));
        }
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
