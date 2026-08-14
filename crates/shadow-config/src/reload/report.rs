//! Reload change reporting and scope classification (contract 019).

/// What kind of extension a reload change touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadKind {
    /// An Agent Skill.
    Skill,
    /// A custom agent definition.
    Agent,
    /// A plugin.
    Plugin,
    /// A `shadow.toml` settings key.
    Settings,
    /// A `shadow.toml` permission key.
    Permission,
}

/// How a reload changed an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeOp {
    /// A new entry appeared.
    Added,
    /// An existing entry's content changed.
    Modified,
    /// An entry was removed.
    Deleted,
}

/// Which reload scope a change falls into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadScope {
    /// Takes effect without restart (skills / agents / hooks / commands).
    HotReload,
    /// Applies to the next operation immediately (permission keys).
    Immediate,
    /// Requires a restart (security / provider keys, sandbox init).
    Restart,
}

/// One detected change during a reload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReloadChange {
    /// The extension kind.
    pub kind: ReloadKind,
    /// How it changed.
    pub op: ChangeOp,
    /// The entry name (skill / agent / plugin name, or config key).
    pub name: String,
    /// The reload scope.
    pub scope: ReloadScope,
}

/// The aggregated outcome of a reload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReloadReport {
    /// Every detected change, in detection order.
    pub changes: Vec<ReloadChange>,
}

impl ReloadReport {
    /// The number of changes with a kind and op.
    #[must_use]
    pub fn count(&self, kind: ReloadKind, op: ChangeOp) -> usize {
        self.changes
            .iter()
            .filter(|change| change.kind == kind && change.op == op)
            .count()
    }

    /// True when the reload affects the system prompt / toolset, so the next
    /// request must rebuild its cache prefix.
    #[must_use]
    pub fn prefix_rebuild(&self) -> bool {
        self.changes
            .iter()
            .any(|change| matches!(change.kind, ReloadKind::Agent | ReloadKind::Settings))
    }

    /// The changed entry names, for cache-break attribution.
    #[must_use]
    pub fn attributed(&self) -> Vec<&str> {
        self.changes
            .iter()
            .map(|change| change.name.as_str())
            .collect()
    }

    /// The `/reload` change summary: added / modified / deleted counts.
    #[must_use]
    pub fn summary_text(&self) -> String {
        let count = |op| self.changes.iter().filter(|c| c.op == op).count();
        format!(
            "reload: {} added, {} modified, {} deleted",
            count(ChangeOp::Added),
            count(ChangeOp::Modified),
            count(ChangeOp::Deleted)
        )
    }
}

/// Diffs two fingerprinted entry sets into a sequence of change operations.
///
/// An entry is identified by name; the fingerprint is a content hash. Entries
/// present in both with equal fingerprints are unchanged.
#[must_use]
pub fn diff_named(old: &[(String, u64)], new: &[(String, u64)]) -> Vec<ChangeOp> {
    let mut ops = Vec::new();
    for (name, old_fingerprint) in old {
        match new.iter().find(|(n, _)| n == name) {
            Some((_, new_fingerprint)) if new_fingerprint == old_fingerprint => {}
            Some(_) => ops.push(ChangeOp::Modified),
            None => ops.push(ChangeOp::Deleted),
        }
    }
    for (name, _) in new {
        if !old.iter().any(|(n, _)| n == name) {
            ops.push(ChangeOp::Added);
        }
    }
    ops
}

/// Builds the reload changes for one entry kind.
#[must_use]
pub fn compute_changes(
    kind: ReloadKind,
    old: &[(String, u64)],
    new: &[(String, u64)],
) -> Vec<ReloadChange> {
    diff_named(old, new)
        .into_iter()
        .zip(entry_names(old, new))
        .map(|(op, name)| ReloadChange {
            kind,
            op,
            name,
            scope: classify_scope(kind),
        })
        .collect()
}

/// Classifies a change's reload scope.
#[must_use]
pub fn classify_scope(kind: ReloadKind) -> ReloadScope {
    match kind {
        // Permission keys apply to the next permission decision immediately.
        ReloadKind::Permission => ReloadScope::Immediate,
        // Security / provider keys require a restart; the caller marks those
        // paths separately.
        _ => ReloadScope::HotReload,
    }
}

/// The names of the entries a change list refers to, in diff order (old then
/// newly added).
fn entry_names(old: &[(String, u64)], new: &[(String, u64)]) -> Vec<String> {
    let mut names = old.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
    for (name, _) in new {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
}

/// The FNV-1a 64-bit hash used as an entry content fingerprint.
#[must_use]
pub fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Validates and reloads skills from candidate SKILL.md files.
///
/// # Errors
///
/// Returns an error when any candidate fails to parse; the previous skill set
/// is then left unchanged (an invalid reload is rejected).
pub fn reload_skills(
    old: &[(String, u64)],
    candidates: &[(std::path::PathBuf, String)],
) -> Result<(Vec<(String, u64)>, ReloadReport), String> {
    let mut new_entries = Vec::new();
    for (path, content) in candidates {
        let skill = shadow_skills::parse_skill(path, content).map_err(|e| e.to_string())?;
        new_entries.push((skill.name, fingerprint(skill.body.as_bytes())));
    }
    let changes = compute_changes(ReloadKind::Skill, old, &new_entries);
    Ok((new_entries, ReloadReport { changes }))
}
