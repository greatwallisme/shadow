//! The skill activation boundary (contract 217).
//!
//! A discovered skill's `allowed-tools` frontmatter becomes a real
//! constraint only while that skill is ACTIVATED. Activation has exactly
//! two entry faces: the model reading the skill's `SKILL.md` source path
//! (normalized byte equality, content-free — never a body-semantics
//! match), or the operator submitting the skill's slash form (the only
//! face a `disable-model-invocation` skill has). One slot: reading another
//! skill's source switches the activation and retires the previous
//! whitelist. The state is session memory — it lives in the
//! [`ToolContext`](super::ToolContext), so a resumed session (a rebuilt
//! context) starts unactivated, and a subagent's context (built fresh by
//! `child_context_for`, which never clones this field) neither inherits
//! the whitelist nor can activate one.
//!
//! Enforcement is single-point in the orchestrator: every admitted call
//! consults [`SkillGateState::allows`] at the same place unknown tools are
//! refused — no tool checks the whitelist itself.

use std::path::{Path, PathBuf};

/// One discovered skill, reduced to the fields the activation boundary
/// reads. The CLI bridges `shadow_skills::Skill` into this record at
/// assembly time — core stays decoupled from the skills crate, the same
/// bridge direction the prompt layer's `SkillListingEntry` uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillGateEntry {
    /// The skill's frontmatter name (the slash token).
    pub name: String,
    /// The on-disk `SKILL.md` path the model's read face matches against.
    pub source_path: PathBuf,
    /// The `allowed-tools` whitelist, verbatim frontmatter order.
    pub allowed_tools: Vec<String>,
    /// `disable-model-invocation` is absent/false: the model's read face
    /// may activate this skill. The slash face can activate it either way
    /// (a model-locked skill is slash-only, never unreadable-then-active).
    pub model_activatable: bool,
    /// `user-invocable` (default true): the slash face may activate.
    pub user_activatable: bool,
}

/// The active skill slot: the name plus the whitelist now in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSkill {
    /// The activated skill's frontmatter name.
    pub name: String,
    /// The whitelist in force, verbatim frontmatter order.
    pub allowed_tools: Vec<String>,
}

impl ActiveSkill {
    /// True when `tool` may run under this activation: an empty (or
    /// missing) whitelist narrows nothing; otherwise the runtime registry
    /// tool name must equal an entry EXACTLY. A pattern-shaped entry
    /// (`Bash(git:*)`) is not a tool name — it never matches anything and
    /// therefore disables itself; pattern expansion is not v1 semantics
    /// (spec 217 decision).
    #[must_use]
    pub fn allows(&self, tool: &str) -> bool {
        self.allowed_tools.is_empty() || self.allowed_tools.iter().any(|entry| entry == tool)
    }
}

/// The session's skill activation state: the discovered snapshot (fixed at
/// assembly time — mid-session disk changes reach the next session, the
/// 171 snapshot discipline) plus the single activation slot.
#[derive(Debug, Clone, Default)]
pub struct SkillGateState {
    entries: Vec<SkillGateEntry>,
    active: Option<ActiveSkill>,
}

impl SkillGateState {
    /// Builds the state over a discovered-skills snapshot.
    #[must_use]
    pub fn new(entries: Vec<SkillGateEntry>) -> Self {
        Self {
            entries,
            active: None,
        }
    }

    /// Replaces the discovered snapshot mid-session (contract 228): the
    /// reload face hands the re-scanned entries here. The ACTIVE slot is
    /// deliberately preserved — an in-flight activation and its whitelist
    /// are not interrupted by a reload (the running-work discipline); the
    /// new entries govern the next activation.
    pub fn refresh_entries(&mut self, entries: Vec<SkillGateEntry>) {
        self.entries = entries;
    }

    /// The model-read activation face: `requested` is the read tool's raw
    /// `path` argument, resolved against `cwd` and normalized the same way
    /// as every entry's source path. Returns the NEWLY engaged slot —
    /// `Some` only on a transition (first activation or a switch to a
    /// different skill), `None` when nothing matched, the matched skill is
    /// model-locked, or the very same skill is already active (no
    /// transition, no repeat event).
    pub fn activate_by_model_read(&mut self, requested: &str, cwd: &Path) -> Option<ActiveSkill> {
        let wanted = normalize_path(Path::new(requested), cwd);
        let entry = self.entries.iter().find(|entry| {
            entry.model_activatable && same_path(&normalize_path(&entry.source_path, cwd), &wanted)
        })?;
        self.engage(ActiveSkill {
            name: entry.name.clone(),
            allowed_tools: entry.allowed_tools.clone(),
        })
    }

    /// The operator slash face: resolves `name` against the discovered
    /// snapshot (`user-invocable` only — a skill that opted out of the
    /// menu is equally unreachable here, mirroring the completion
    /// sources). Same transition semantics as the read face; this is the
    /// ONLY entry a `disable-model-invocation` skill has.
    pub fn activate_by_slash(&mut self, name: &str) -> Option<ActiveSkill> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.user_activatable && entry.name == name)?;
        self.engage(ActiveSkill {
            name: entry.name.clone(),
            allowed_tools: entry.allowed_tools.clone(),
        })
    }

    /// Single-slot engage: overwrite whatever was active, but report a
    /// transition only when the slot actually changed (a re-read or a
    /// re-submit of the already-active skill is a no-op, not a fresh
    /// activation event). The single clone below is the irreducible
    /// state-vs-caller copy — the caller needs the slot OUT of the mutex
    /// guard (the turn loop must not hold it across its emission await),
    /// so both sides need their own value.
    fn engage(&mut self, slot: ActiveSkill) -> Option<ActiveSkill> {
        if self.active.as_ref() == Some(&slot) {
            return None;
        }
        let caller = slot.clone();
        self.active = Some(slot);
        Some(caller)
    }

    /// Clears the activation (resume surfaces start here; also the escape
    /// hatch if a host wants to reset mid-session).
    pub fn clear(&mut self) {
        self.active = None;
    }

    /// The active slot, when one is engaged.
    #[must_use]
    pub fn active(&self) -> Option<&ActiveSkill> {
        self.active.as_ref()
    }

    /// The enforcement query: true when nothing is activated (no
    /// narrowing without an activation — an unactivated `allowed-tools`
    /// declaration never silently constrains) or the active whitelist
    /// admits the tool.
    #[must_use]
    pub fn allows(&self, tool: &str) -> bool {
        self.active.as_ref().is_none_or(|slot| slot.allows(tool))
    }
}

/// Lexical path normalization for activation matching (contract 217
/// "normalized byte equality"): relative input resolves against `cwd`,
/// then the path is cleaned WITHOUT touching the filesystem — `.` dropped,
/// `..` popped lexically — and both sides compare as byte strings. No
/// canonicalization: symlink identity is not the spec's semantics, and a
/// failed canonicalize at a missing path would turn a content-free match
/// into an I/O-dependent one.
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
/// read of a skill's source path must still activate instead of silently
/// failing the whitelist open (contract 217 multi-platform). Non-UTF-8
/// paths compare lossily, the same degradation the tools' path handling
/// already accepts.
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
/// guard is recovered (the state is a plain slot, not an invariant bearer).
pub type SharedSkillGate = std::sync::Arc<std::sync::Mutex<SkillGateState>>;

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, path: &str, tools: &[&str]) -> SkillGateEntry {
        SkillGateEntry {
            name: name.to_owned(),
            source_path: PathBuf::from(path),
            allowed_tools: tools.iter().map(|t| (*t).to_owned()).collect(),
            model_activatable: true,
            user_activatable: true,
        }
    }

    fn state(entries: Vec<SkillGateEntry>) -> SkillGateState {
        SkillGateState::new(entries)
    }

    const CWD: &str = "/work";

    #[test]
    fn test_no_active_gate_allows_everything() {
        // An unactivated `allowed-tools` declaration never constrains:
        // the boundary engages only on activation (spec 217 — no silent
        // narrowing, and equally no silent effect).
        let mut gate = state(vec![entry(
            "a",
            "/work/.shadow/skills/a/SKILL.md",
            &["read"],
        )]);
        assert!(gate.allows("bash"), "unactivated gate is a no-op");
        assert!(
            gate.activate_by_model_read(".shadow/skills/a/SKILL.md", Path::new(CWD))
                .is_some(),
            "the read engages the slot"
        );
        assert!(!gate.allows("bash"), "the whitelist now narrows");
        assert!(gate.allows("read"), "a whitelisted tool passes");
    }

    #[test]
    fn test_empty_whitelist_is_unconstrained() {
        let mut gate = state(vec![entry("a", "/work/s/a/SKILL.md", &[])]);
        gate.activate_by_model_read("s/a/SKILL.md", Path::new(CWD))
            .expect("activates");
        assert!(gate.allows("bash"), "empty whitelist narrows nothing");
        assert!(gate.allows("read"), "empty whitelist narrows nothing");
    }

    #[test]
    fn test_pattern_entry_never_matches() {
        // `Bash(git:*)` is not a tool name: it matches nothing (its own
        // intended target included), so that entry disables itself while
        // the well-formed entries still work.
        let mut gate = state(vec![entry(
            "a",
            "/work/s/a/SKILL.md",
            &["Bash(git:*)", "read"],
        )]);
        gate.activate_by_model_read("s/a/SKILL.md", Path::new(CWD))
            .expect("activates");
        assert!(!gate.allows("bash"), "the pattern entry is not `bash`");
        assert!(!gate.allows("git status"), "no prefix/pattern semantics");
        assert!(gate.allows("read"), "the literal entry still matches");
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
        let activated = gate
            .activate_by_model_read("proj/../proj/./.shadow/skills/a/SKILL.md", Path::new(CWD))
            .expect("normalized forms match");
        assert_eq!(activated.name, "a");
    }

    #[test]
    fn test_second_read_switches_slot() {
        let mut gate = state(vec![
            entry("a", "/work/s/a/SKILL.md", &["read"]),
            entry("b", "/work/s/b/SKILL.md", &["grep"]),
        ]);
        gate.activate_by_model_read("s/a/SKILL.md", Path::new(CWD))
            .expect("a activates");
        assert!(!gate.allows("grep"), "a's whitelist is in force");
        let switched = gate
            .activate_by_model_read("s/b/SKILL.md", Path::new(CWD))
            .expect("b switches");
        assert_eq!(switched.name, "b");
        assert!(!gate.allows("read"), "a's whitelist retired");
        assert!(gate.allows("grep"), "b's whitelist in force");
    }

    #[test]
    fn test_reread_of_active_skill_is_not_a_transition() {
        let mut gate = state(vec![entry("a", "/work/s/a/SKILL.md", &["read"])]);
        gate.activate_by_model_read("s/a/SKILL.md", Path::new(CWD))
            .expect("first read transitions");
        assert!(
            gate.activate_by_model_read("s/a/SKILL.md", Path::new(CWD))
                .is_none(),
            "re-reading the active skill reports no transition (no repeat event)"
        );
        assert!(gate.active().is_some(), "the slot stays engaged");
    }

    #[test]
    fn test_model_locked_skill_not_activatable_by_read() {
        let mut locked = entry("locked", "/work/s/locked/SKILL.md", &[]);
        locked.model_activatable = false;
        let mut gate = state(vec![locked]);
        assert!(
            gate.activate_by_model_read("s/locked/SKILL.md", Path::new(CWD))
                .is_none(),
            "disable-model-invocation closes the read face"
        );
        assert!(
            gate.activate_by_slash("locked").is_some(),
            "the slash face is the locked skill's only entry"
        );
    }

    #[test]
    fn test_slash_face_respects_user_invocable_opt_out() {
        let mut hidden = entry("hidden", "/work/s/hidden/SKILL.md", &[]);
        hidden.user_activatable = false;
        let mut gate = state(vec![hidden]);
        assert!(
            gate.activate_by_slash("hidden").is_none(),
            "a user-invocable: false skill is unreachable via slash"
        );
        assert!(
            gate.activate_by_model_read("s/hidden/SKILL.md", Path::new(CWD))
                .is_some(),
            "the model face is unaffected by the user-invocable opt-out"
        );
    }

    #[test]
    fn test_unknown_slash_name_is_no_activation() {
        let mut gate = state(vec![entry("a", "/work/s/a/SKILL.md", &[])]);
        assert!(gate.activate_by_slash("nope").is_none());
        assert!(gate.active().is_none());
    }

    #[test]
    fn test_clear_resets_the_slot() {
        let mut gate = state(vec![entry("a", "/work/s/a/SKILL.md", &["read"])]);
        gate.activate_by_model_read("s/a/SKILL.md", Path::new(CWD))
            .expect("activates");
        gate.clear();
        assert!(gate.active().is_none());
        assert!(gate.allows("bash"), "cleared gate narrows nothing");
    }

    // Each platform pins its own matching semantic (review fix): the
    // case-variant read activates exactly where the filesystem would treat
    // it as the same file.
    #[cfg(windows)]
    #[test]
    fn test_case_variant_read_activates_on_windows() {
        let mut gate = state(vec![entry("a", "C:/work/s/a/SKILL.md", &[])]);
        assert!(
            gate.activate_by_model_read("C:/WORK/S/A/skill.md", Path::new("C:/work"))
                .is_some(),
            "windows matching case-folds: the same file under other case activates"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn test_case_variant_read_is_a_miss_on_unix() {
        let mut gate = state(vec![entry("a", "/work/s/a/SKILL.md", &[])]);
        assert!(
            gate.activate_by_model_read("/work/S/A/SKILL.md", Path::new("/work"))
                .is_none(),
            "unix matching stays byte exact: another case is another file"
        );
    }
}
