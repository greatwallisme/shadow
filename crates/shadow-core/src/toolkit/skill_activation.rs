//! The skill activation RECORD (contract 234 — supersedes 217's boundary).
//!
//! A discovered skill is "activated" when the model reads its `SKILL.md`
//! source path (normalized byte equality, content-free — never a
//! body-semantics match) or when the operator submits the skill's slash
//! form. Activation is **observation only**: it records WHICH skills were
//! loaded and HOW, and it never narrows, denies or reorders anything.
//!
//! Contract 217 used this same event as a tool whitelist boundary. That
//! enforcement was removed: `allowed-tools` is a declarative frontmatter
//! field again (parsed, listed, audited) and nothing gates a tool call on
//! it. The reasons, measured rather than assumed:
//!
//! - The whitelist was enforced at execution time but NOT advertised: the
//!   wire tool table and the system prompt's capability prose kept telling
//!   the model to use tools the gate then refused, costing whole refused
//!   batches.
//! - The activation had no release face (no production caller of the old
//!   `clear`), so one `/skill` narrowed the rest of the session — including
//!   turns doing unrelated work.
//! - A single slot meant the last read won, and a skill WITHOUT
//!   `allowed-tools` (the common case) widened the surface back to
//!   everything. Reading a skill could therefore lift a constraint the
//!   operator never agreed to lift.
//!
//! Because there is no longer a constraint to merge, the single-slot
//! question ("union or intersection across concurrent skills?") disappears:
//! ANY number of skills may be active at once, and the record keeps them as
//! a name set. That is what makes concurrent skills work — not a new
//! mechanism, but the absence of the old one.
//!
//! The record is session memory: it lives in the
//! [`ToolContext`](super::ToolContext), a resumed session (a rebuilt
//! context) starts empty, and a subagent's context (built fresh by
//! `child_context_for`, which never clones this field) neither inherits the
//! record nor writes to it.
//!
//! What still gates a skill, and is NOT part of this record:
//! - `disable-model-invocation` closes the model-read face (the listing
//!   filter is the load-bearing authority; this record simply does not
//!   report a read-face activation for such a skill).
//! - `user-invocable` closes the slash face.

use std::path::{Path, PathBuf};

/// One discovered skill, reduced to the fields the activation record reads.
/// The CLI bridges `shadow_skills::Skill` into this record at assembly
/// time — core stays decoupled from the skills crate, the same bridge
/// direction the prompt layer's `SkillListingEntry` uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillActivationEntry {
    /// The skill's frontmatter name.
    pub name: String,
    /// The on-disk `SKILL.md` path the model's read face matches against.
    pub source_path: PathBuf,
    /// The `allowed-tools` frontmatter value, verbatim frontmatter order.
    /// **Declarative only** (contract 234): it rides the activation record
    /// and the timeline notice so the operator can see what a skill
    /// declares, and NOTHING consults it when admitting a tool call.
    pub allowed_tools: Vec<String>,
    /// `disable-model-invocation` is absent/false: the model's read face
    /// may record an activation. The slash face can record either way (a
    /// model-locked skill is slash-only).
    pub model_activatable: bool,
    /// `user-invocable` (default true): the slash face may record an
    /// activation.
    pub user_activatable: bool,
}

/// The skill a call just newly recorded — returned only on a FIRST
/// activation of that skill in the session, so a re-read never repeats the
/// event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedActivation {
    /// The activated skill's frontmatter name.
    pub name: String,
    /// The declared `allowed-tools`, carried for the timeline only (never
    /// enforced — contract 234).
    pub allowed_tools: Vec<String>,
}

/// The session's skill activation record: the discovered snapshot (fixed
/// at assembly time — mid-session disk changes reach the next session, the
/// 171 snapshot discipline) plus the names activated so far, in first-seen
/// order. A SET, not a slot: concurrent skills are the supported shape.
#[derive(Debug, Clone, Default)]
pub struct SkillActivationState {
    entries: Vec<SkillActivationEntry>,
    activated: Vec<String>,
}

impl SkillActivationState {
    /// Builds the record over a discovered-skills snapshot.
    #[must_use]
    pub fn new(entries: Vec<SkillActivationEntry>) -> Self {
        Self {
            entries,
            activated: Vec::new(),
        }
    }

    /// Replaces the discovered snapshot mid-session (contract 228): the
    /// reload face hands the re-scanned entries here. The activated NAMES
    /// are deliberately preserved — the record is a session log, and a
    /// skill that was loaded stays loaded even if its file was edited or
    /// removed afterwards.
    pub fn refresh_entries(&mut self, entries: Vec<SkillActivationEntry>) {
        self.entries = entries;
    }

    /// The model-read face: `requested` is the read tool's raw `path`
    /// argument, resolved against `cwd` and normalized the same way as
    /// every entry's source path. Returns the record `Some` only on this
    /// skill's first activation in the session — a re-read is a no-op, not
    /// a repeat event.
    pub fn record_by_model_read(
        &mut self,
        requested: &str,
        cwd: &Path,
    ) -> Option<RecordedActivation> {
        let wanted = normalize_path(Path::new(requested), cwd);
        // The name comes out of the immutable scan first: `record` takes
        // `&mut self`, so the borrow must not cross it.
        let name = self
            .entries
            .iter()
            .find(|entry| {
                entry.model_activatable
                    && same_path(&normalize_path(&entry.source_path, cwd), &wanted)
            })
            .map(|entry| entry.name.clone())?;
        self.record(&name)
    }

    /// The operator slash face: resolves `name` against the discovered
    /// snapshot (`user-invocable` only — a skill that opted out of the menu
    /// is equally unreachable here). Same first-activation semantics as the
    /// read face.
    pub fn record_by_slash(&mut self, name: &str) -> Option<RecordedActivation> {
        let known = self
            .entries
            .iter()
            .any(|entry| entry.user_activatable && entry.name == name);
        if !known {
            return None;
        }
        self.record(name)
    }

    /// Records `name` unless it is already active; the mirrored
    /// `allowed_tools` comes from the snapshot entry when one exists.
    fn record(&mut self, name: &str) -> Option<RecordedActivation> {
        if self.activated.iter().any(|active| active == name) {
            return None;
        }
        let allowed_tools = self
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .map(|entry| entry.allowed_tools.clone())
            .unwrap_or_default();
        self.activated.push(name.to_owned());
        Some(RecordedActivation {
            name: name.to_owned(),
            allowed_tools,
        })
    }

    /// The skills activated in this session, in first-seen order.
    ///
    /// Promoted out of `#[cfg(test)]` on 2026-10-27 together with its first
    /// production reader — the `/status` panel's skill section. The earlier
    /// doc said a reader would ship "together with its caller"; this IS that
    /// caller, so the accessor is no longer a dead mechanism.
    #[must_use]
    pub fn activated(&self) -> &[String] {
        &self.activated
    }

    /// The discovered skills that are NOT yet activated, in snapshot order.
    ///
    /// The `/status` panel shows both sides: an operator needs to see what
    /// is loaded AND what is available, or an empty activation list reads as
    /// "this session has no skills".
    #[must_use]
    pub fn available(&self) -> Vec<&str> {
        self.entries
            .iter()
            .map(|entry| entry.name.as_str())
            .filter(|name| !self.activated.iter().any(|active| active == name))
            .collect()
    }

    /// Whether `name` was activated in this session.
    ///
    /// `#[cfg(test)]` for the same reason as [`Self::activated`] was: no
    /// production face asks a yes/no question about one skill yet.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_activated(&self, name: &str) -> bool {
        self.activated.iter().any(|active| active == name)
    }
}

/// Lexical path normalization for activation matching (contract 217
/// "normalized byte equality"): relative input resolves against `cwd`,
/// then the path is cleaned WITHOUT touching the filesystem — `.` dropped,
/// `..` popped lexically — and both sides compare as byte strings. No
/// canonicalization: symlink identity is not the semantics, and a failed
/// canonicalize at a missing path would turn a content-free match into an
/// I/O-dependent one.
#[must_use]
pub fn normalize_path(path: &Path, cwd: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    // 2026-10-06 批4a NEW-7: the lexical-clean loop is single-sourced on
    // shadow-protocol::pathing::lexically_normalize (the hand-rolled twin
    // shared its semantics — dot dropped, parent popped, never past root —
    // but drifted the moment someone edited either copy).
    shadow_protocol::pathing::lexically_normalize(&absolute)
}

/// The activation comparison for two lexically normalized paths: byte
/// equality on unix; case-folded on windows, where the filesystem itself
/// resolves `C:\Users` and `c:\users` to the same file — a casing-variant
/// read of a skill's source path must still record the activation
/// (contract 217 multi-platform). Non-UTF-8 paths compare lossily, the same
/// degradation the tools' path handling already accepts.
#[cfg(windows)]
#[must_use]
pub fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().to_string_lossy().to_lowercase() == b.as_os_str().to_string_lossy().to_lowercase()
}

/// The [`same_path`] unix face: byte equality, no case folding (unix
/// filesystems are case-sensitive, so distinct case is a distinct file).
#[cfg(not(windows))]
#[must_use]
pub fn same_path(a: &Path, b: &Path) -> bool {
    a == b
}

/// The shared, mutex-guarded handle a `ToolContext` carries. `None` on
/// contexts without a skills face (headless embedders, subagent children,
/// plain tests). Locks are short and never held across an await; a poisoned
/// guard is recovered (the state is a plain log, not an invariant bearer).
pub type SharedSkillActivations = std::sync::Arc<std::sync::Mutex<SkillActivationState>>;

/// The snapshot a `/status` face renders: what is loaded this session versus
/// what could still be activated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillActivationSummary {
    /// Activated skills, first-seen order.
    pub activated: Vec<String>,
    /// Discovered skills not yet activated, snapshot order.
    pub available: Vec<String>,
}

impl SkillActivationSummary {
    /// Reads a shared record under its short lock. A poisoned guard recovers
    /// the state (it is a plain log, not an invariant bearer); a context
    /// without a skills face yields the empty summary.
    #[must_use]
    pub fn read(record: Option<&SharedSkillActivations>) -> Self {
        let Some(record) = record else {
            return Self::default();
        };
        let state = shadow_protocol::lock::lock(record);
        Self {
            activated: state.activated().to_vec(),
            available: state.available().into_iter().map(str::to_owned).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, path: &str, tools: &[&str]) -> SkillActivationEntry {
        SkillActivationEntry {
            name: name.to_owned(),
            source_path: PathBuf::from(path),
            allowed_tools: tools.iter().map(|t| (*t).to_owned()).collect(),
            model_activatable: true,
            user_activatable: true,
        }
    }

    fn state(entries: Vec<SkillActivationEntry>) -> SkillActivationState {
        SkillActivationState::new(entries)
    }

    const CWD: &str = "/work";

    #[test]
    fn test_no_activation_records_nothing() {
        let gate = state(vec![entry(
            "a",
            "/work/.shadow/skills/a/SKILL.md",
            &["read"],
        )]);
        assert!(gate.activated().is_empty(), "a fresh record is empty");
        assert!(!gate.is_activated("a"));
    }

    #[test]
    fn test_the_read_face_records_the_skill_name() {
        let mut gate = state(vec![entry(
            "a",
            "/work/.shadow/skills/a/SKILL.md",
            &["read"],
        )]);
        let recorded = gate
            .record_by_model_read(".shadow/skills/a/SKILL.md", Path::new(CWD))
            .expect("the read records the activation");
        assert_eq!(recorded.name, "a");
        assert_eq!(
            recorded.allowed_tools,
            vec!["read".to_owned()],
            "the declared list rides the record"
        );
        assert!(gate.is_activated("a"));
    }

    #[test]
    fn test_multiple_skills_activate_concurrently() {
        // Contract 234: the removal's point. Two skills loaded in one
        // session are BOTH active — there is no slot to overwrite and no
        // whitelist to merge.
        let mut gate = state(vec![
            entry("a", "/work/s/a/SKILL.md", &["read"]),
            entry("b", "/work/s/b/SKILL.md", &["grep"]),
        ]);
        assert!(
            gate.record_by_model_read("s/a/SKILL.md", Path::new(CWD))
                .is_some(),
            "a records"
        );
        assert!(
            gate.record_by_model_read("s/b/SKILL.md", Path::new(CWD))
                .is_some(),
            "b records alongside a — not instead of it"
        );
        assert_eq!(gate.activated(), &["a".to_owned(), "b".to_owned()]);
        assert!(gate.is_activated("a"), "the first skill stays active");
        assert!(gate.is_activated("b"));
    }

    #[test]
    fn test_reread_is_not_a_repeat_event() {
        let mut gate = state(vec![entry("a", "/work/s/a/SKILL.md", &["read"])]);
        gate.record_by_model_read("s/a/SKILL.md", Path::new(CWD))
            .expect("first read records");
        assert!(
            gate.record_by_model_read("s/a/SKILL.md", Path::new(CWD))
                .is_none(),
            "a re-read reports no transition"
        );
        assert_eq!(gate.activated(), &["a".to_owned()], "one entry, not two");
    }

    #[test]
    fn test_relative_and_dotdot_normalization_meet() {
        let mut gate = state(vec![entry(
            "a",
            "/work/proj/.shadow/skills/a/SKILL.md",
            &[],
        )]);
        // The model may name the path with interior `..` or a `./` prefix:
        // normalized byte equality still matches.
        let recorded = gate
            .record_by_model_read("proj/../proj/./.shadow/skills/a/SKILL.md", Path::new(CWD))
            .expect("normalized forms match");
        assert_eq!(recorded.name, "a");
    }

    #[test]
    fn test_model_locked_skill_not_recorded_by_read() {
        let mut locked = entry("locked", "/work/s/locked/SKILL.md", &[]);
        locked.model_activatable = false;
        let mut gate = state(vec![locked]);
        assert!(
            gate.record_by_model_read("s/locked/SKILL.md", Path::new(CWD))
                .is_none(),
            "disable-model-invocation closes the read face"
        );
        assert!(
            gate.record_by_slash("locked").is_some(),
            "the slash face is the locked skill's only entry"
        );
    }

    #[test]
    fn test_slash_face_respects_user_invocable_opt_out() {
        let mut hidden = entry("hidden", "/work/s/hidden/SKILL.md", &[]);
        hidden.user_activatable = false;
        let mut gate = state(vec![hidden]);
        assert!(
            gate.record_by_slash("hidden").is_none(),
            "a user-invocable: false skill is unreachable via slash"
        );
        assert!(
            gate.record_by_model_read("s/hidden/SKILL.md", Path::new(CWD))
                .is_some(),
            "the model face is unaffected by the user-invocable opt-out"
        );
    }

    #[test]
    fn test_unknown_slash_name_is_no_activation() {
        let mut gate = state(vec![entry("a", "/work/s/a/SKILL.md", &[])]);
        assert!(gate.record_by_slash("nope").is_none());
        assert!(gate.activated().is_empty());
    }

    #[test]
    fn test_refresh_entries_preserves_activated_names() {
        // Contract 228: a mid-session reload re-scans the snapshot; the
        // session log itself (what was loaded) is not rewritten.
        let mut gate = state(vec![entry("a", "/work/s/a/SKILL.md", &[])]);
        gate.record_by_model_read("s/a/SKILL.md", Path::new(CWD))
            .expect("records");
        gate.refresh_entries(vec![entry("b", "/work/s/b/SKILL.md", &[])]);
        assert_eq!(gate.activated(), &["a".to_owned()]);
        assert!(
            gate.record_by_slash("b").is_some(),
            "the refreshed snapshot governs the next activation"
        );
    }

    // Each platform pins its own matching semantic (review fix): the
    // case-variant read activates exactly where the filesystem would treat
    // it as the same file.
    #[cfg(windows)]
    #[test]
    fn test_case_variant_read_activates_on_windows() {
        let mut gate = state(vec![entry("a", "C:/work/s/a/SKILL.md", &[])]);
        assert!(
            gate.record_by_model_read("C:/WORK/S/A/skill.md", Path::new("C:/work"))
                .is_some(),
            "windows matching case-folds: the same file under other case activates"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn test_case_variant_read_is_a_miss_on_unix() {
        // The registered path is lower-case; the read names the upper-case
        // variant. On a case-sensitive filesystem those are different
        // files, so the record must stay empty.
        let mut gate = state(vec![entry("a", "/work/s/a/SKILL.md", &[])]);
        assert!(
            gate.record_by_model_read("/work/S/A/SKILL.md", Path::new("/work"))
                .is_none(),
            "unix matching stays byte exact: another case is another file"
        );
    }
}
