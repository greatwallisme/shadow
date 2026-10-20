//! Reload change reporting and scope classification (contract 019).

/// What kind of extension a reload change touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReloadKind {
    /// An Agent Skill.
    Skill,
    /// A custom agent definition.
    Agent,
    /// A `shadow.toml` settings key.
    Settings,
    /// A `shadow.toml` permission key.
    Permission,
    /// A `shadow.toml` hooks section (contract 228 wiring round).
    Hook,
    /// A custom slash-command entry (contract 228 wiring round).
    Command,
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
    /// request must rebuild its cache prefix. Skills (injected into the system
    /// prompt) and plugins (their tools / commands enter the toolset) count,
    /// as do agent definitions and settings keys.
    #[must_use]
    pub fn prefix_rebuild(&self) -> bool {
        self.changes.iter().any(|change| {
            matches!(
                change.kind,
                ReloadKind::Skill | ReloadKind::Agent | ReloadKind::Settings
            )
        })
    }

    /// The changed entry names, for cache-break attribution.
    #[must_use]
    pub fn attributed(&self) -> Vec<&str> {
        self.changes
            .iter()
            .map(|change| change.name.as_str())
            .collect()
    }

    /// The `/reload` change summary: added / modified / deleted counts,
    /// extended with the per-class detail when any non-extension class
    /// carries changes (contract 228: settings / permissions / hooks /
    /// commands are config-side classes the operator reads differently
    /// from skill / agent diffs). The headline format is unchanged —
    /// existing pins read the leading counts.
    #[must_use]
    pub fn summary_text(&self) -> String {
        let count = |op| self.changes.iter().filter(|c| c.op == op).count();
        let mut out = format!(
            "reload: {} added, {} modified, {} deleted",
            count(ChangeOp::Added),
            count(ChangeOp::Modified),
            count(ChangeOp::Deleted)
        );
        let detail = |kind, label: &str| {
            let (added, modified, deleted) = (
                self.count(kind, ChangeOp::Added),
                self.count(kind, ChangeOp::Modified),
                self.count(kind, ChangeOp::Deleted),
            );
            (added + modified + deleted > 0)
                .then(|| format!("{label} {added}+{modified}-{deleted}"))
        };
        let parts: Vec<String> = [
            detail(ReloadKind::Skill, "skills"),
            detail(ReloadKind::Agent, "agents"),
            detail(ReloadKind::Settings, "settings"),
            detail(ReloadKind::Permission, "permissions"),
            detail(ReloadKind::Hook, "hooks"),
            detail(ReloadKind::Command, "commands"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !parts.is_empty() {
            out.push_str(" (");
            out.push_str(&parts.join(", "));
            out.push(')');
        }
        out
    }

    /// The changed entries whose scope is [`ReloadScope::Restart`] (contract
    /// 228: the reload face reports these as requires-restart and applies
    /// nothing — the provider and the sandbox instance stay as assembled).
    #[must_use]
    pub fn restart_keys(&self) -> Vec<String> {
        self.changes
            .iter()
            .filter(|change| change.scope == ReloadScope::Restart)
            .map(|change| change.name.clone())
            .collect()
    }
}

/// Diffs two fingerprinted entry sets into a sequence of `(name, op)` pairs.
///
/// An entry is identified by name; the fingerprint is a content hash. Entries
/// present in both with equal fingerprints are unchanged and omitted.
#[must_use]
pub fn diff_named(old: &[(String, u64)], new: &[(String, u64)]) -> Vec<(String, ChangeOp)> {
    let mut ops = Vec::new();
    for (name, old_fingerprint) in old {
        match new.iter().find(|(n, _)| n == name) {
            Some((_, new_fingerprint)) if new_fingerprint == old_fingerprint => {}
            Some(_) => ops.push((name.clone(), ChangeOp::Modified)),
            None => ops.push((name.clone(), ChangeOp::Deleted)),
        }
    }
    for (name, _) in new {
        if !old.iter().any(|(n, _)| n == name) {
            ops.push((name.clone(), ChangeOp::Added));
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
        .map(|(name, op)| ReloadChange {
            kind,
            op,
            scope: classify_scope(kind, &name),
            name,
        })
        .collect()
}

/// Classifies a change's reload scope (contract 019 作用域三分).
///
/// Permission keys apply to the next permission decision immediately. Settings
/// keys split by name: security keys (`provider.*.api_key` etc.) and sandbox
/// init require a restart; everything else (and every extension kind) hot
/// reloads.
#[must_use]
pub fn classify_scope(kind: ReloadKind, key: &str) -> ReloadScope {
    match kind {
        // Permission keys apply to the next permission decision immediately.
        ReloadKind::Permission => ReloadScope::Immediate,
        ReloadKind::Settings if requires_restart(key) => ReloadScope::Restart,
        _ => ReloadScope::HotReload,
    }
}

/// True when a settings key can only take effect after a restart: provider
/// credentials (the protocol single-source predicate
/// `shadow_protocol::is_provider_credential_key` — the credential-class
/// match execpolicy's security-key whitelist consumes too) and sandbox
/// initialization (contract 019/052).
fn requires_restart(key: &str) -> bool {
    let key = key.trim();
    shadow_protocol::is_provider_credential_key(key)
        || key == "sandbox"
        || key.starts_with("sandbox.")
        // Contract 234: the proxy decision is installed once at assembly into
        // the process-wide plan and baked into every HTTP client; swapping it
        // mid-session would leave the in-flight connection pool on the old
        // route. A restart is the honest scope.
        || key == "proxy"
        || key.starts_with("proxy.")
}

/// The entry content fingerprint: the `shadow_protocol::fnv1a` single source
/// (contract 041) under this crate's entry-fingerprint name. The hash lives
/// in exactly one workspace implementation, so persisted fingerprints cannot
/// drift between copies.
#[must_use]
pub fn fingerprint(bytes: &[u8]) -> u64 {
    shadow_protocol::fnv1a(bytes)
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
        new_entries.push((skill.name.clone(), fingerprint_skill(&skill)));
    }
    let changes = compute_changes(ReloadKind::Skill, old, &new_entries);
    Ok((new_entries, ReloadReport { changes }))
}

/// The change-detected surface of one discovered skill (contract 228
/// single source): everything the model-facing listing row renders (name,
/// description, when_to_use, version, load path) plus the membership input
/// (`paths`) and the body the model reads on load — an edit to any of them
/// changes what the model sees next session, so none may pass undetected.
/// The in-session reload face fingerprints the DISCOVERED structs directly
/// through this (no file re-read), the same bytes [`reload_skills`] hashes.
#[must_use]
pub fn fingerprint_skill(skill: &shadow_skills::Skill) -> u64 {
    fingerprint(
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
            skill.name,
            skill.description,
            skill.when_to_use.as_deref().unwrap_or(""),
            skill.version.as_deref().unwrap_or(""),
            skill.source_path.display(),
            skill.paths.join(","),
            skill.allowed_tools.join(","),
            skill.user_invocable,
            skill.disable_model_invocation,
            skill.body
        )
        .as_bytes(),
    )
}

/// Validates and reloads custom agent definitions from candidate files
/// (contract 228). Mirrors [`reload_skills`]: any candidate that fails to
/// parse fails the whole reload, so the previous definition set stays
/// effective. The fingerprint covers every field the spawn path consumes
/// (identity prompt, tool gates, permission mode, turn cap) plus the
/// on-disk path — an edit to any of them changes the next spawn.
///
/// # Errors
///
/// Returns an error when any candidate fails to parse.
pub fn reload_agents(
    old: &[(String, u64)],
    candidates: &[(std::path::PathBuf, String)],
) -> Result<(Vec<(String, u64)>, ReloadReport), String> {
    let mut new_entries = Vec::new();
    for (path, content) in candidates {
        let agent = shadow_agents::parse_agent(path, content).map_err(|e| e.to_string())?;
        let fingerprint = fingerprint(
            format!(
                "{}|{}|{}|{}|{}|{}|{}|{}|{}",
                agent.name,
                agent.description,
                agent.tools.join(","),
                agent.disallowed_tools.join(","),
                agent.permission_mode,
                agent
                    .max_turns
                    .map(|turns| turns.to_string())
                    .unwrap_or_default(),
                agent.initial_prompt.as_deref().unwrap_or(""),
                agent.mcp_servers.join(","),
                agent.prompt_body
            )
            .as_bytes(),
        );
        new_entries.push((agent.name, fingerprint));
    }
    let changes = compute_changes(ReloadKind::Agent, old, &new_entries);
    Ok((new_entries, ReloadReport { changes }))
}

/// Diffs the custom-command directory state into a Command-class report
/// (REQ-SHADOW-043-CONFIG): the Command kind is a LIVE rescan scope — an
/// added, removed or edited command file reports through the same change
/// rows the skills and agents classes use. Candidates arrive as
/// `(name, fingerprint-input)` pairs; the CLI builds the fingerprint input
/// as `description|body` so an edit to either half is detected. Never
/// fails: the file scan already happened at the caller, and an unreadable
/// file never became a candidate.
#[must_use]
pub fn reload_commands(
    old: &[(String, u64)],
    candidates: &[(String, String)],
) -> (Vec<(String, u64)>, ReloadReport) {
    let new_entries: Vec<(String, u64)> = candidates
        .iter()
        .map(|(name, content)| (name.clone(), fingerprint(content.as_bytes())))
        .collect();
    let changes = compute_changes(ReloadKind::Command, old, &new_entries);
    (new_entries, ReloadReport { changes })
}

/// Classifies a dotted `shadow.toml` key into its reload kind (contract
/// 228): keys under `permissions.` are permission keys (the Immediate
/// scope); everything else is a settings key whose scope `classify_scope`
/// resolves (security keys → Restart, the rest → hot reload).
#[must_use]
pub fn classify_config_key(key: &str) -> ReloadKind {
    if key.starts_with("permissions.") {
        ReloadKind::Permission
    } else if key.starts_with("hooks.") {
        ReloadKind::Hook
    } else {
        ReloadKind::Settings
    }
}

/// Diffs two `shadow.toml` documents into classified changes (contract
/// 228): every added / removed / changed dotted key becomes one
/// [`ReloadChange`] whose kind is [`classify_config_key`] and whose scope
/// is the classify_scope single source. Comparison runs on RAW values (the
/// same discipline as [`settings_diff_summary`] — redaction is a render
/// face, never a comparison face). The two documents need not parse: an
/// unparseable side flattens to the empty map, so a torn file reads as
/// "everything removed" — the caller rejects the reload on the parse error
/// before applying anything.
#[must_use]
pub fn config_changes(old_text: &str, new_text: &str) -> Vec<ReloadChange> {
    let old = super::diff::flatten(old_text);
    let new = super::diff::flatten(new_text);
    let mut changes = Vec::new();
    let mut push = |path: &[String], op: ChangeOp| {
        let key = path.join(".");
        let kind = classify_config_key(&key);
        let scope = classify_scope(kind, &key);
        changes.push(ReloadChange {
            kind,
            op,
            name: key,
            scope,
        });
    };
    for (key, value) in &new {
        match old.get(key) {
            None => push(key, ChangeOp::Added),
            Some(previous) if previous != value => push(key, ChangeOp::Modified),
            Some(_) => {}
        }
    }
    for key in old.keys() {
        if !new.contains_key(key) {
            push(key, ChangeOp::Deleted);
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::{ReloadKind, ReloadScope, classify_scope, requires_restart};

    #[test]
    fn test_all_credential_classes_require_restart() {
        // Every real provider credential class requires a restart (contract
        // 052): none may be treated as hot-reloadable. `base_url` rides the
        // class since EP-1.
        for suffix in ["api_key", "api_key_env", "auth_file", "keyring", "base_url"] {
            let key = format!("provider.deepseek.{suffix}");
            assert_eq!(
                classify_scope(ReloadKind::Settings, &key),
                ReloadScope::Restart,
                "{key} requires a restart"
            );
        }
    }

    #[test]
    fn test_proxy_change_requires_restart() {
        // Contract 234: the proxy plan is baked into the assembled clients.
        for key in ["proxy", "proxy.url", "proxy.no_proxy"] {
            assert_eq!(
                classify_scope(ReloadKind::Settings, key),
                ReloadScope::Restart,
                "{key} requires a restart"
            );
        }
    }

    #[test]
    fn test_api_key_env_change_requires_restart() {
        // api_key_env / auth_file / keyring / base_url changes are Restart,
        // never HotReload (contract 052; base_url rides the credential
        // class since EP-1 — an endpoint override steers the credentialed
        // request itself).
        for key in [
            "provider.deepseek.api_key_env",
            "provider.deepseek.auth_file",
            "provider.deepseek.keyring",
            "provider.deepseek.base_url",
        ] {
            assert_eq!(
                classify_scope(ReloadKind::Settings, key),
                ReloadScope::Restart,
                "{key} requires a restart"
            );
        }
    }

    #[test]
    fn test_no_phantom_api_key_file_leaf() {
        // `.api_key_file` is not a real credential class; it must not be
        // classified as restart-requiring (contract 052).
        assert!(
            !requires_restart("provider.deepseek.api_key_file"),
            "no phantom .api_key_file leaf"
        );
    }
}
