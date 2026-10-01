//! The session hot-reload apply face (contract 228): re-scans the five
//! hot-reload classes, diffs them against the session's assembled baseline
//! through the shadow-config single sources and swaps the live faces —
//! the skills layer + activation gate, the agent spec catalogue, the
//! permission model, the hooks snapshot and the composed system prompt.
//!
//! Scope discipline (the 019 作用域三分 as wired semantics): Restart-scope
//! keys are REPORTED, never applied — the provider and the sandbox stay as
//! assembled. The security gate is absolute: nothing here runs from the
//! file watcher except the non-privileged classes (skills / agents); the
//! permission model, settings, hooks and commands only move through the
//! operator's explicit `/reload`.

use shadow_protocol::fnv1a;

/// The reload outcome: operator-facing lines split by severity, the change
/// summary headline and whether the system prompt moved (the warm-up gate).
#[derive(Debug, Default)]
pub(crate) struct ReloadOutcome {
    /// Informational lines (the summary first).
    pub infos: Vec<String>,
    /// Warning lines (rejections, requires-restart, hook failures).
    pub warnings: Vec<String>,
    /// True when the composed system prompt was rebuilt.
    pub prompt_changed: bool,
    /// The skills baseline to adopt after this round (contract 228): `Some`
    /// when the class APPLIED (the caller's baseline must advance, or the
    /// next reload re-reports phantom changes), `None` when nothing changed
    /// or the class was REJECTED (an invalid candidate keeps the previous
    /// definitions — the caller keeps its baseline).
    pub applied_skills: Option<Vec<shadow_skills::Skill>>,
}

/// Everything the apply face needs from the live session. The route arm
/// gathers these from the loop it already holds — no new shared state.
pub(crate) struct ReloadFace<'a> {
    pub agent: &'a shadow_core::agent::AgentLoop,
    pub tool_context: &'a shadow_core::ToolContext,
    /// The assembly-time prompt layer snapshot (the late-toolset rebuild's
    /// input); `None` degrades the prompt rebuild to a warning.
    pub layers: Option<crate::run::SessionPromptLayers>,
    /// The boot-discovered skills (the diff baseline).
    pub baseline_skills: &'a [shadow_skills::Skill],
    /// The raw `shadow.toml` text as read at boot (`None` when no project
    /// file existed) — the config-class diff baseline.
    pub config_text: Option<&'a str>,
    /// The raw `.shadow.local/shadow.toml` text as read at boot — the
    /// security-keyed classes (hooks commands, permission rules) live in
    /// the trusted local layer, so the diff baseline must cover both files
    /// or a local-layer edit reads as invisible.
    pub local_config_text: Option<&'a str>,
    /// The boot `--no-approve` fold, feeding the permission-model rebuild.
    pub no_approve: bool,
    /// The runtime display mode, mapped back to the approval-mode string
    /// the rebuild consumes (the shift+tab cycle may have moved it).
    pub runtime_mode: shadow_tui::render::PermissionMode,
    /// The session's effective startup profile.
    pub profile: shadow_protocol::StartupProfile,
    /// The project-trust gate as resolved at boot.
    pub project_trusted: bool,
    /// The global skills directory the rescan reads (`None` skips the
    /// tier — production passes the platform default; hermetic tests pass
    /// `None` so fixtures never read the operator's real globals, the
    /// 082b5d2 review discipline).
    pub global_skills_dir: Option<std::path::PathBuf>,
    /// The global agents directory, same seam as `global_skills_dir`.
    pub global_agents_dir: Option<std::path::PathBuf>,
    /// The restricted watcher face (contract 228): `true` applies the
    /// NON-PRIVILEGED classes only — the config-class diff is not computed
    /// and the permission / settings / hooks / hooks-fire arms never run
    /// (the security gate: an external file edit can never widen the
    /// session). `false` is the manual `/reload` full face.
    pub auto: bool,
}

/// The display-mode → approval-mode string the permission-model rebuild
/// consumes (the reverse of `display_mode`'s fold; the deny the `never`
/// fold produces IS the never mode, per the equivalence documented on
/// `permission_model`).
fn mode_string(mode: shadow_tui::render::PermissionMode) -> &'static str {
    match mode {
        shadow_tui::render::PermissionMode::Ask => "ask",
        shadow_tui::render::PermissionMode::Allow => "allow",
        shadow_tui::render::PermissionMode::Never => "never",
    }
}

/// Fingerprints one spawnable spec (contract 228): every field the spawn
/// path consumes — an edit to any of them must register as a change. The
/// same `fnv1a` single source the persisted fingerprints use.
#[must_use]
fn fingerprint_spec(spec: &shadow_core::subagent::SubagentSpec) -> u64 {
    fnv1a(
        format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            spec.name,
            spec.description,
            spec.allowed_tools.join(","),
            spec.disallowed_tools.join(","),
            spec.permission_mode,
            spec.max_turns
                .map(|turns| turns.to_string())
                .unwrap_or_default(),
            spec.required_mcp_servers.join(","),
            spec.system_prompt.as_deref().unwrap_or("")
        )
        .as_bytes(),
    )
}

/// Runs one `/reload` apply round.
#[allow(
    clippy::too_many_lines,
    reason = "the five-class apply reads as one linear script (rescan, diff, per-class swap, prompt, warm-up, hook fire, summary); splitting it would scatter the scope discipline"
)]
pub(crate) async fn apply_session_reload(face: ReloadFace<'_>) -> ReloadOutcome {
    let mut outcome = ReloadOutcome::default();
    let cwd = face.tool_context.cwd.clone();

    // ---- rescan: skills -------------------------------------------------
    let (skills_layer, skill_warnings, discovered_skills) =
        crate::run::skills_layer_with_diagnostics(
            &cwd,
            face.global_skills_dir.clone(),
            face.project_trusted,
        );
    for warning in &skill_warnings {
        outcome.warnings.push(warning.clone());
    }
    let old_skills: Vec<(String, u64)> = face
        .baseline_skills
        .iter()
        .map(|skill| {
            (
                skill.name.clone(),
                shadow_config::reload::fingerprint_skill(skill),
            )
        })
        .collect();
    let new_skills: Vec<(String, u64)> = discovered_skills
        .iter()
        .map(|skill| {
            (
                skill.name.clone(),
                shadow_config::reload::fingerprint_skill(skill),
            )
        })
        .collect();
    let skill_changes = shadow_config::reload::compute_changes(
        shadow_config::reload::ReloadKind::Skill,
        &old_skills,
        &new_skills,
    );

    // ---- rescan: agents -------------------------------------------------
    let (fresh_specs, agent_warnings) = crate::run::discover_agent_specs_for_profile(
        &cwd,
        face.global_agents_dir.clone(),
        face.project_trusted,
        face.profile,
    );
    for warning in &agent_warnings {
        outcome.warnings.push(warning.clone());
    }
    let old_agents: Vec<(String, u64)> = face
        .tool_context
        .subagent
        .as_ref()
        .map(|runner| {
            runner
                .specs_snapshot()
                .iter()
                .map(|spec| (spec.name.clone(), fingerprint_spec(spec)))
                .collect()
        })
        .unwrap_or_default();
    let new_agents: Vec<(String, u64)> = fresh_specs
        .iter()
        .map(|spec| (spec.name.clone(), fingerprint_spec(spec)))
        .collect();
    let agent_changes = shadow_config::reload::compute_changes(
        shadow_config::reload::ReloadKind::Agent,
        &old_agents,
        &new_agents,
    );

    // ---- re-read: config (the manual face applies it; the auto face only
    // hints) --------------------------------------------------------------
    let fresh_text = std::fs::read_to_string(cwd.join("shadow.toml")).ok();
    let fresh_local_text =
        std::fs::read_to_string(cwd.join(".shadow.local").join("shadow.toml")).ok();
    let fresh_config = if face.auto {
        None
    } else {
        match crate::run::load_config_for_dir(cwd.clone(), face.project_trusted) {
            Ok(config) => Some(config),
            Err(error) => {
                // A broken document keeps every config-side class at its old
                // value; the skills / agents rescan above is unaffected.
                outcome.warnings.push(format!(
                    "config re-read failed; settings, permissions and hooks kept: {error}"
                ));
                None
            }
        }
    };
    let mut config_changes = match (face.config_text, fresh_text.as_deref()) {
        (Some(old), Some(new)) => shadow_config::reload::config_changes(old, new),
        (None, Some(_)) => {
            shadow_config::reload::config_changes("", &fresh_text.clone().unwrap_or_default())
        }
        _ => Vec::new(),
    };
    // The local layer rides the same diff: keys are namespaced by nothing,
    // so a local-layer hooks edit classifies exactly like a project one.
    config_changes.extend(
        match (face.local_config_text, fresh_local_text.as_deref()) {
            (Some(old), Some(new)) => shadow_config::reload::config_changes(old, new),
            (None, Some(new)) => shadow_config::reload::config_changes("", new),
            _ => Vec::new(),
        },
    );
    if face.auto && !config_changes.is_empty() {
        // The auto face never applies the config classes (the security
        // gate); a changed document surfaces the manual-route hint instead.
        outcome.infos.push(
            "config changed on disk; run /reload to apply settings, permissions and hooks"
                .to_owned(),
        );
    }
    let permission_changed = config_changes
        .iter()
        .any(|change| change.kind == shadow_config::reload::ReloadKind::Permission);
    let hooks_changed = config_changes
        .iter()
        .any(|change| change.kind == shadow_config::reload::ReloadKind::Hook);

    // ---- apply: skills (gate entries + listing layer) -------------------
    // The rejection face (contract 228): a discovery skip means a candidate
    // failed to parse — the whole class is REJECTED and the previous
    // definitions stay effective (the same all-or-nothing the diff
    // primitives pin). The untrusted hint names the same "skipped" token
    // but never carries the "skill skipped:" error prefix, so it does not
    // false-reject.
    let skill_rejected = skill_warnings
        .iter()
        .any(|warning| warning.contains("skill skipped:"));
    let skills_changed = !skill_changes.is_empty() && !skill_rejected;
    if skill_rejected {
        // The reject fires on ANY skipped candidate even when the computed
        // diff is empty: discovery dropped the broken file, so the diff
        // cannot tell a broken NEW skill from a broken EDIT of an existing
        // one — the only safe reading is "the class is frozen".
        outcome.warnings.push(
            "skills reload rejected; previous definitions kept (a candidate failed to parse)"
                .to_owned(),
        );
    }
    outcome.applied_skills = (skills_changed).then(|| discovered_skills.clone());
    if skills_changed && let Some(gate) = face.tool_context.skill_gate.get() {
        let entries: Vec<shadow_core::tools::SkillGateEntry> = discovered_skills
            .iter()
            .map(|skill| shadow_core::tools::SkillGateEntry {
                name: skill.name.clone(),
                source_path: skill.source_path.clone(),
                allowed_tools: skill.allowed_tools.clone(),
                model_activatable: skill.model_invocable(),
                user_activatable: skill.user_invocable,
            })
            .collect();
        if let Ok(mut state) = gate.lock() {
            state.refresh_entries(entries);
        }
    }

    // ---- apply: agents (spec catalogue swap) ----------------------------
    // Same rejection face as skills: a loader parse error rejects the whole
    // class. Reserved-name skips are persistent boot conditions, not reload
    // failures — they do not reject.
    let agent_rejected = agent_warnings
        .iter()
        .any(|warning| !warning.contains("ignored (the built-in spec owns that name)"));
    let agents_changed = !agent_changes.is_empty() && !agent_rejected;
    if agent_rejected {
        outcome.warnings.push(
            "agents reload rejected; previous definitions kept (a candidate failed to parse)"
                .to_owned(),
        );
    }
    if agents_changed && let Some(runner) = face.tool_context.subagent.as_ref() {
        runner.swap_specs(fresh_specs.clone());
    }

    // ---- apply: permission model (manual face only) ---------------------
    if permission_changed {
        match (&fresh_config, face.tool_context.permission.as_ref()) {
            (Some(config), Some(gate)) => match crate::load_rules(&cwd, Some(config)) {
                Ok(rules) => {
                    let model = crate::permission_model(
                        face.no_approve,
                        mode_string(face.runtime_mode),
                        rules,
                    );
                    gate.swap_model(model);
                }
                Err(error) => outcome.warnings.push(format!(
                    "permission reload skipped; rules files kept: {error}"
                )),
            },
            (Some(_), None) => {
                outcome
                    .warnings
                    .push("permission reload skipped: no permission gate is installed".to_owned());
            }
            _ => {}
        }
    }

    // ---- apply: hooks snapshot + config_change fire ---------------------
    let hooks_fire = hooks_changed;
    if hooks_changed && let Some(config) = fresh_config.as_ref() {
        let entries = shadow_config::hooks_from_config(Some(config));
        match entries {
            Ok(entries) => {
                let runner =
                    crate::run::build_hook_runner(&entries, face.tool_context, face.profile);
                face.agent.swap_hooks(runner);
            }
            Err(error) => outcome.warnings.push(format!(
                "hooks reload skipped; previous hooks kept: {error}"
            )),
        }
    }

    // ---- apply: prompt rebuild (skills / agents layers moved) -----------
    if skills_changed || agents_changed {
        match face.layers.clone() {
            Some(mut layers) => {
                if skills_changed {
                    layers.skills = skills_layer;
                }
                if agents_changed {
                    layers.agents = crate::run::agents_listing_layer(face.agent);
                }
                let rebuilt = crate::run::rebuild_prompt_for_late_toolset(face.agent, &layers);
                face.agent.toolset_changed_rebuild(rebuilt);
                outcome.prompt_changed = true;
            }
            None => outcome
                .warnings
                .push("prompt rebuild skipped: no assembly-time layer snapshot".to_owned()),
        }
    }

    // ---- cache linkage: Anthropic background warm-up --------------------
    if outcome.prompt_changed {
        let provider = face.agent.provider_handle();
        if provider.warm_up_supported() {
            let prompt = face
                .agent
                .context_manager()
                .system_prompt()
                .unwrap_or_default();
            let request = shadow_provider::ChatRequest {
                model: face.agent.model().to_owned(),
                messages: vec![shadow_provider::ChatMessage::text("system", prompt)],
                tools: None,
                max_tokens: None,
                stream: false,
                skip_cache_write: false,
            };
            tokio::spawn(async move {
                let _ = provider.warm_up(&request).await;
            });
            outcome
                .infos
                .push("cache prefix rebuilt; background warm-up started".to_owned());
        } else {
            outcome.infos.push("cache prefix rebuilt".to_owned());
        }
    }

    // ---- config_change hook (the 228 producer) --------------------------
    // Payload note: the runner builds the hook's stdin JSON from the
    // `HookContext` fields only — no free-text summary channel exists, so
    // the hook observes the reload through its own config reads. The
    // operator-facing summary is the reload face's own output lines.
    if hooks_fire {
        // The swapped runner already carries the new snapshot; the
        // config_change entries (if any) fire against it. A missing runner
        // means the reload rejected the hooks section — nothing to fire.
        // Failures surface as warnings and never block the applied reload
        // (the 184 F4 background-failure discipline).
        if let Some(runner) = face.agent.hook_runner() {
            let context = shadow_hooks::HookContext {
                cwd: cwd.clone(),
                ..shadow_hooks::HookContext::default()
            };
            let run = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                runner.run(shadow_hooks::HookEvent::ConfigChange, &context, None),
            )
            .await;
            match run {
                Ok(Ok(summary_run)) if summary_run.has_errors() => {
                    for message in summary_run.error_messages() {
                        outcome
                            .warnings
                            .push(format!("config_change hook failed: {message}"));
                    }
                }
                Ok(Err(error)) => outcome
                    .warnings
                    .push(format!("config_change hook failed: {error}")),
                Ok(_) => {}
                Err(_) => outcome
                    .warnings
                    .push("config_change hook timed out; reload applied".to_owned()),
            }
        }
    }
    // ---- summary ---------------------------------------------------------
    let mut changes = skill_changes;
    changes.extend(agent_changes);
    changes.extend(config_changes);
    let report = shadow_config::reload::ReloadReport { changes };
    outcome.infos.insert(0, report.summary_text());
    let restarts = report.restart_keys();
    if !restarts.is_empty() {
        outcome.warnings.push(format!(
            "requires restart (not applied): {}",
            restarts.join(", ")
        ));
    }
    outcome
}

/// True when a coalesced watcher change is relevant to the extension
/// auto-apply (contract 228): a `SKILL.md` under any skills tree, or a
/// markdown file under an `agents` tree. Everything else — `shadow.toml`
/// included — never triggers the restricted auto face (the security gate
/// keeps the privileged classes manual-only).
#[must_use]
pub(crate) fn watcher_relevant_path(path: &std::path::Path) -> bool {
    path.file_name().is_some_and(|name| name == "SKILL.md")
        || path.extension().is_some_and(|ext| ext == "md")
            && path
                .components()
                .any(|component| component.as_os_str() == "agents")
}

/// Spawns the extension watcher thread (contract 228): DETECT ONLY — the
/// thread classifies coalesced changes and signals the channel; the
/// consumer (the interactive idle arm / the rpc consumer task) runs the
/// restricted auto-apply. Quiet and death stay apart (the 191 review
/// discipline): a timeout re-arms, only a gone watcher ends the thread.
/// Minimal never calls this (contract 207: zero background faces).
pub(crate) fn spawn_extension_reload_watcher(
    cwd: std::path::PathBuf,
) -> tokio::sync::mpsc::UnboundedReceiver<()> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        let Ok(watcher) = shadow_config::reload::DebouncedWatcher::watch(
            &cwd,
            std::time::Duration::from_millis(300),
        ) else {
            return;
        };
        loop {
            match watcher.wait_change(std::time::Duration::from_secs(30)) {
                Ok(path) => {
                    if watcher_relevant_path(&path) && tx.send(()).is_err() {
                        return;
                    }
                }
                // A timeout re-arms the wait: the loop falls through to the
                // next `wait_change` call.
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    /// Creates a unique temp root and returns a guard that removes it on drop.
    fn temp_root() -> (PathBuf, TempRootGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shadow-cli-reload-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        (dir.clone(), TempRootGuard { path: dir })
    }

    /// Removes a temp root on drop.
    struct TempRootGuard {
        path: PathBuf,
    }

    impl Drop for TempRootGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent creates");
        }
        std::fs::write(path, content).expect("file writes");
    }

    /// A provider stub that RECORDS warm-up calls (contract 228): the
    /// reload face's warm-up gate and request shape pin against it. The
    /// record store is shared through [`Self::calls_handle`] so the test
    /// reads what the spawned warm-up task wrote.
    #[derive(Debug, Default)]
    struct WarmRecordingProvider {
        calls: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl WarmRecordingProvider {
        /// The shared record store handle.
        fn calls_handle(&self) -> Arc<std::sync::Mutex<Vec<String>>> {
            Arc::clone(&self.calls)
        }

        /// The recorded warm-up system prompts, oldest first.
        fn recorded(handle: &Arc<std::sync::Mutex<Vec<String>>>) -> Vec<String> {
            handle.lock().map(|guard| guard.clone()).unwrap_or_default()
        }
    }

    impl shadow_provider::Provider for WarmRecordingProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                std::sync::OnceLock::new();
            CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
        }

        fn model(&self) -> &'static str {
            "warm-test"
        }

        fn name(&self) -> &'static str {
            "warm-test"
        }

        fn warm_up_supported(&self) -> bool {
            true
        }

        fn warm_up<'a>(
            &'a self,
            request: &'a shadow_provider::ChatRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<(), shadow_provider::ProviderError>>
                    + Send
                    + 'a,
            >,
        > {
            let system = request
                .messages
                .first()
                .and_then(|message| message.content.clone())
                .unwrap_or_default();
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(system);
            }
            Box::pin(async { Ok(()) })
        }

        fn stream_chat(
            &self,
            _request: shadow_provider::ChatRequest,
        ) -> futures::future::BoxFuture<
            '_,
            Result<shadow_provider::Streaming, shadow_provider::ProviderError>,
        > {
            Box::pin(async {
                Err(shadow_provider::ProviderError::Upstream {
                    status: 503,
                    message: "not driven".to_owned(),
                })
            })
        }
    }

    /// Builds one session over `cwd`: ask-mode permission gate, an attached
    /// (initially empty) skill gate, a live subagent runner and the loop.
    fn build_session(cwd: &Path) -> (shadow_core::agent::AgentLoop, Arc<shadow_core::ToolContext>) {
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(
            shadow_core::agent::ScriptedProvider::new("test-model", Vec::new()),
        );
        let registry = Arc::new(shadow_core::tooling::builtin_registry());
        let mut context = shadow_core::ToolContext::new(cwd.to_path_buf(), std::env::temp_dir());
        context.permission = Some(Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::new(
                shadow_execpolicy::ApprovalPolicy::Ask,
                shadow_execpolicy::rules::RuleFile::default(),
            ),
        )));
        let runtime = Arc::new(shadow_core::subagent::SubagentRuntime::new(
            std::sync::Arc::<dyn shadow_provider::Provider>::clone(&provider),
            Arc::clone(&registry),
            Arc::new(context.clone()),
        ));
        context.subagent = Some(Arc::new(shadow_core::subagent::TaskRunner::new(runtime)));
        let context = Arc::new(context);
        let agent = shadow_core::agent::AgentLoop::new(provider, registry, Arc::clone(&context));
        (agent, context)
    }

    /// Runs one round-0 apply: adopts whatever is on disk as the baseline
    /// (globals are passed `None`, so fixtures never read the operator's
    /// real global skills — the 082b5d2 review discipline).
    async fn adopt_baseline(
        agent: &shadow_core::agent::AgentLoop,
        context: &shadow_core::ToolContext,
    ) -> Vec<shadow_skills::Skill> {
        // The config baselines are the CURRENT texts: `None` means "no file
        // existed at boot", which would read every key as Added and arm the
        // config classes on this calibration round.
        let face = ReloadFace {
            agent,
            tool_context: context,
            layers: None,
            baseline_skills: &[],
            config_text: Some(
                &std::fs::read_to_string(context.cwd.join("shadow.toml")).unwrap_or_default(),
            ),
            local_config_text: Some(
                &std::fs::read_to_string(context.cwd.join(".shadow.local").join("shadow.toml"))
                    .unwrap_or_default(),
            ),
            no_approve: false,
            runtime_mode: shadow_tui::render::PermissionMode::Ask,
            profile: shadow_protocol::StartupProfile::Full,
            project_trusted: true,
            global_skills_dir: None,
            global_agents_dir: None,
            auto: false,
        };
        let outcome = apply_session_reload(face).await;
        outcome.applied_skills.unwrap_or_default()
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the test helper mirrors the face construction one-to-one"
    )]
    fn face<'a>(
        agent: &'a shadow_core::agent::AgentLoop,
        context: &'a shadow_core::ToolContext,
        baseline: &'a [shadow_skills::Skill],
        config_text: Option<&'a str>,
        local_config_text: Option<&'a str>,
        auto: bool,
    ) -> ReloadFace<'a> {
        ReloadFace {
            agent,
            tool_context: context,
            layers: Some(crate::run::SessionPromptLayers::default()),
            baseline_skills: baseline,
            config_text,
            local_config_text,
            no_approve: false,
            runtime_mode: shadow_tui::render::PermissionMode::Ask,
            profile: shadow_protocol::StartupProfile::Full,
            project_trusted: true,
            global_skills_dir: None,
            global_agents_dir: None,
            auto,
        }
    }

    const SKILL_V1: &str = "---\nname: review-skill\ndescription: v1 description\n---\nbody\n";
    const SKILL_V2: &str = "---\nname: review-skill\ndescription: v2 description\n---\nbody\n";

    #[tokio::test]
    async fn test_reload_command_rebuilds_skill_and_agent_layers() {
        // Contract 228 critical: the manual face re-scans skills AND
        // agents, applies both and rebuilds the prompt over the new
        // listing layers.
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;

        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V2);
        write(
            &cwd.join(".shadow/agents/digger.md"),
            "---\nname: digger\ndescription: digs through archives\n---\nbody\n",
        );
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        let summary = &outcome.infos[0];
        assert!(summary.contains("1 modified"), "{summary}");
        assert!(summary.contains("1 added"), "{summary}");
        assert!(outcome.prompt_changed, "the layers moved");
        let prompt = agent.context_manager().system_prompt().unwrap_or_default();
        assert!(
            prompt.contains("v2 description"),
            "the rebuilt prompt carries the new skill listing: {prompt}"
        );
        assert!(
            prompt.contains("digs through archives"),
            "the rebuilt prompt carries the new agent listing: {prompt}"
        );
    }

    #[tokio::test]
    async fn test_reload_rebuilds_permission_model() {
        // The manual face rebuilds the permission model over the re-read
        // rules files — the next evaluate applies the new rules.
        let (cwd, _guard) = temp_root();
        write(&cwd.join("shadow.toml"), "");
        let (agent, context) = build_session(&cwd);
        let gate = context.permission.as_ref().expect("gate installed");
        // `touch` is not on the safe heuristic list: an unknown command asks.
        let before = gate.evaluate("touch marker");
        let _ = agent;

        // rules_files is security-keyed too: the local layer carries it.
        write(
            &cwd.join(".shadow.local").join("shadow.toml"),
            "[permissions]\nrules_files = [\"shadow.rules\"]\n",
        );
        write(&cwd.join("shadow.rules"), "allow = [\"touch\"]\n");
        let baseline = adopt_baseline(&agent, &context).await;
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, Some(""), false)).await;
        assert!(
            outcome.warnings.is_empty(),
            "no rejections expected: {:?}",
            outcome.warnings
        );
        let after = gate.evaluate("touch marker");
        assert_ne!(
            before, after,
            "the rebuilt model changes the verdict for the allowed prefix"
        );
    }

    #[tokio::test]
    async fn test_reload_updates_hooks_snapshot() {
        // The manual face swaps the hook runner; the next dispatched event
        // runs the NEW command (the marker file proves which one ran).
        let (cwd, _guard) = temp_root();
        let marker_a = cwd.join("marker-a");
        let marker_b = cwd.join("marker-b");
        // Hooks commands are security-keyed: the trusted local layer is the
        // real-operator home for them (the project layer strips them).
        let local = cwd.join(".shadow.local").join("shadow.toml");
        write(
            &local,
            &format!(
                "[hooks.stop_failure]\ncommand = \"touch {}\"\n",
                marker_a.display()
            ),
        );
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        assert!(
            agent.hook_runner().is_none(),
            "the baseline round applies no hooks (the face never arms at boot)"
        );

        write(
            &local,
            &format!(
                "[hooks.stop_failure]\ncommand = \"touch {}\"\n",
                marker_b.display()
            ),
        );
        let old_text = format!(
            "[hooks.stop_failure]\ncommand = \"touch {}\"\n",
            marker_a.display()
        );
        let outcome = apply_session_reload(face(
            &agent,
            &context,
            &baseline,
            None,
            Some(old_text.as_str()),
            false,
        ))
        .await;
        let runner = agent.hook_runner().expect("the reload swapped a runner in");
        let context_hook = shadow_hooks::HookContext {
            cwd: cwd.clone(),
            ..shadow_hooks::HookContext::default()
        };
        let _ = runner
            .run(shadow_hooks::HookEvent::StopFailure, &context_hook, None)
            .await;
        assert!(
            marker_b.exists(),
            "the dispatched event ran the NEW command"
        );
        assert!(!marker_a.exists(), "the old command is gone");
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    }

    #[tokio::test]
    async fn test_reload_no_changes_reports_zero() {
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        assert_eq!(
            outcome.infos[0], "reload: 0 added, 0 modified, 0 deleted",
            "the zero summary: {}",
            outcome.infos[0]
        );
        assert!(!outcome.prompt_changed, "nothing moved");
        assert!(outcome.applied_skills.is_none(), "no new baseline");
    }

    #[tokio::test]
    async fn test_reload_rejects_invalid_definition() {
        // A candidate that fails to parse rejects the whole class: the old
        // definition stays in the gate and the baseline is kept.
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;

        write(
            &cwd.join(".shadow/skills/broken/SKILL.md"),
            "---\nname: broken\n---\n",
        );
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        assert!(
            outcome
                .warnings
                .iter()
                .any(|line| line.contains("skills reload rejected")),
            "{:?}",
            outcome.warnings
        );
        assert!(outcome.applied_skills.is_none(), "the class was rejected");
        // The old definition stays effective: the rejection kept the
        // entries, so the caller's baseline was NOT advanced — the next
        // round still diffs against the previously applied set (the caller
        // adopts only `applied_skills`).
        assert!(
            outcome
                .warnings
                .iter()
                .any(|line| line.contains("previous definitions kept")),
            "the rejection names what stayed: {:?}",
            outcome.warnings
        );
    }

    #[tokio::test]
    async fn test_reload_broken_config_keeps_old_config() {
        // A broken shadow.toml keeps every config-side class at its old
        // value — the gate built over the boot rules still answers Allow —
        // while the skills rescan proceeds unaffected.
        let (cwd, _guard) = temp_root();
        write(
            &cwd.join("shadow.toml"),
            "[permissions]\nrules_files = [\"shadow.rules\"]\n",
        );
        write(&cwd.join("shadow.rules"), "allow = [\"touch\"]\n");
        // The session BOOTED over the rules (the assembly built the gate
        // from the same loader face) — that gate is the "old value" a broken
        // reload must keep.
        let mut context = shadow_core::ToolContext::new(cwd.clone(), std::env::temp_dir());
        let mut rules = shadow_execpolicy::rules::RuleFile::default();
        rules.allow.push("touch".to_owned());
        context.permission = Some(Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::new(shadow_execpolicy::ApprovalPolicy::Ask, rules),
        )));
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(
            shadow_core::agent::ScriptedProvider::new("test-model", Vec::new()),
        );
        let registry = Arc::new(shadow_core::tooling::builtin_registry());
        let runtime = Arc::new(shadow_core::subagent::SubagentRuntime::new(
            std::sync::Arc::<dyn shadow_provider::Provider>::clone(&provider),
            Arc::clone(&registry),
            Arc::new(context.clone()),
        ));
        context.subagent = Some(Arc::new(shadow_core::subagent::TaskRunner::new(runtime)));
        let context = Arc::new(context);
        let agent = shadow_core::agent::AgentLoop::new(provider, registry, Arc::clone(&context));
        let baseline = adopt_baseline(&agent, &context).await;
        let gate = context.permission.as_ref().expect("gate");
        let kept_verdict = gate.evaluate("touch marker");
        assert_eq!(
            kept_verdict.decision,
            shadow_execpolicy::Decision::Allow,
            "boot built the gate over the rules (the baseline to keep)"
        );

        write(&cwd.join("shadow.toml"), "not toml at all [[");
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let old_text = "[permissions]\nrules_files = [\"shadow.rules\"]\n";
        let outcome = apply_session_reload(face(
            &agent,
            &context,
            &baseline,
            Some(old_text),
            None,
            false,
        ))
        .await;
        assert!(
            outcome
                .warnings
                .iter()
                .any(|line| line.contains("config re-read failed")),
            "{:?}",
            outcome.warnings
        );
        assert_eq!(
            gate.evaluate("touch marker"),
            kept_verdict,
            "the broken reload kept the old gate"
        );
        assert!(
            outcome.infos.iter().any(|line| line.contains("1 added")),
            "the skills class still applied: {:?}",
            outcome.infos
        );
    }

    #[tokio::test]
    async fn test_reload_reports_restart_scope_keys() {
        // Provider credentials classify Restart: the reload reports them as
        // requires-restart and applies nothing.
        let (cwd, _guard) = temp_root();
        let old_text = "[provider.deepseek]\napi_key = \"sk-a\"\n";
        write(&cwd.join("shadow.toml"), old_text);
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        write(
            &cwd.join("shadow.toml"),
            "[provider.deepseek]\napi_key = \"sk-b\"\n",
        );
        let outcome = apply_session_reload(face(
            &agent,
            &context,
            &baseline,
            Some(old_text),
            None,
            false,
        ))
        .await;
        assert!(
            outcome
                .warnings
                .iter()
                .any(|line| line.contains("requires restart")
                    && line.contains("provider.deepseek.api_key")),
            "{:?}",
            outcome.warnings
        );
    }

    #[tokio::test]
    async fn test_config_change_hook_fires_on_reload() {
        // The 228 producer: a reload that changes the hooks section fires
        // the config_change hook from the NEW snapshot.
        let (cwd, _guard) = temp_root();
        let fired = cwd.join("config-change-fired");
        write(&cwd.join("shadow.toml"), "");
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        write(
            &cwd.join(".shadow.local").join("shadow.toml"),
            &format!(
                "[hooks.config_change]\ncommand = \"touch {}\"\n",
                fired.display()
            ),
        );
        let _ =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, false)).await;
        assert!(
            fired.exists(),
            "the config_change hook fired from the swapped snapshot"
        );
    }

    #[tokio::test]
    async fn test_config_change_hook_failure_non_blocking() {
        // A failing config_change hook never blocks the applied reload
        // (the 184 F4 discipline): the failure lands as a warning line.
        let (cwd, _guard) = temp_root();
        write(&cwd.join("shadow.toml"), "");
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        write(
            &cwd.join(".shadow.local").join("shadow.toml"),
            "[hooks.config_change]\ncommand = \"exit 3\"\n",
        );
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, false)).await;
        assert!(
            outcome
                .warnings
                .iter()
                .any(|line| line.contains("config_change hook failed")),
            "{:?}",
            outcome.warnings
        );
        assert!(
            outcome.applied_skills.is_some(),
            "the reload itself applied"
        );
    }

    #[tokio::test]
    async fn test_watcher_auto_applies_skill_change() {
        // The restricted auto face: skills APPLY (prompt + gate), and the
        // round stays hermetic to the privileged classes.
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V2);
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, true)).await;
        assert!(outcome.prompt_changed, "the auto face rebuilds the prompt");
        let prompt = agent.context_manager().system_prompt().unwrap_or_default();
        assert!(prompt.contains("v2 description"), "{prompt}");
        assert!(
            outcome.applied_skills.is_some(),
            "the caller adopts the applied baseline"
        );
    }

    #[tokio::test]
    async fn test_watcher_auto_applies_agent_change() {
        let (cwd, _guard) = temp_root();
        write(
            &cwd.join(".shadow/agents/digger.md"),
            "---\nname: digger\ndescription: v1 digs\n---\nbody\n",
        );
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        write(
            &cwd.join(".shadow/agents/digger.md"),
            "---\nname: digger\ndescription: v2 digs deeper\n---\nbody v2\n",
        );
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, true)).await;
        let spec = context
            .subagent
            .as_ref()
            .and_then(|runner| {
                runner
                    .specs_snapshot()
                    .into_iter()
                    .find(|spec| spec.name == "digger")
            })
            .expect("the swapped catalogue carries the agent");
        assert_eq!(spec.system_prompt.as_deref(), Some("body v2"));
        let _ = outcome;
    }

    #[tokio::test]
    async fn test_watcher_never_auto_applies_privilege_keys() {
        // THE security gate: the auto face reads a changed shadow.toml and
        // surfaces the manual-route hint, but the permission model stays
        // exactly as assembled.
        let (cwd, _guard) = temp_root();
        write(&cwd.join("shadow.toml"), "");
        let (agent, context) = build_session(&cwd);
        let gate = context.permission.as_ref().expect("gate");
        let before = gate.evaluate("touch marker");
        let baseline = adopt_baseline(&agent, &context).await;
        write(
            &cwd.join(".shadow.local").join("shadow.toml"),
            "[permissions]\nrules_files = [\"shadow.rules\"]\n",
        );
        write(&cwd.join("shadow.rules"), "allow = [\"touch\"]\n");
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, true)).await;
        assert_eq!(
            gate.evaluate("touch marker"),
            before,
            "the auto face never touches the permission model"
        );
        assert!(
            outcome
                .infos
                .iter()
                .any(|line| line.contains("run /reload to apply")),
            "the hint names the manual route: {:?}",
            outcome.infos
        );
    }

    #[tokio::test]
    async fn test_reload_triggers_anthropic_warmup() {
        // A warm-capable provider receives the background warm-up with the
        // REBUILT prompt; the info line names the warm-up.
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let stub = Arc::new(WarmRecordingProvider::default());
        let warm = stub.calls_handle();
        let provider: Arc<dyn shadow_provider::Provider> = Arc::clone(&stub) as _;
        let registry = Arc::new(shadow_core::tooling::builtin_registry());
        let mut context = shadow_core::ToolContext::new(cwd.clone(), std::env::temp_dir());
        let runtime = Arc::new(shadow_core::subagent::SubagentRuntime::new(
            std::sync::Arc::<dyn shadow_provider::Provider>::clone(&provider),
            Arc::clone(&registry),
            Arc::new(context.clone()),
        ));
        context.subagent = Some(Arc::new(shadow_core::subagent::TaskRunner::new(runtime)));
        let context = Arc::new(context);
        let agent = shadow_core::agent::AgentLoop::new(provider, registry, Arc::clone(&context));
        let baseline = adopt_baseline(&agent, &context).await;
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V2);
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        assert!(
            outcome
                .infos
                .iter()
                .any(|line| line.contains("background warm-up started")),
            "{:?}",
            outcome.infos
        );
        // The spawned warm-up task is async — yield until the record lands.
        for _ in 0..100 {
            if !WarmRecordingProvider::recorded(&warm).is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let calls = WarmRecordingProvider::recorded(&warm);
        assert_eq!(calls.len(), 1, "one warm-up: {calls:?}");
        assert!(
            calls[0].contains("v2 description"),
            "the warm-up carries the REBUILT prompt: {:?}",
            calls[0]
        );
    }

    #[test]
    fn test_watcher_relevant_path() {
        // The detection predicate: skills trees and agents trees only —
        // shadow.toml and ordinary source files never signal the auto face.
        assert!(watcher_relevant_path(Path::new(
            "/w/.shadow/skills/x/SKILL.md"
        )));
        assert!(watcher_relevant_path(Path::new(
            "/w/.shadow/agents/digger.md"
        )));
        assert!(!watcher_relevant_path(Path::new("/w/shadow.toml")));
        assert!(!watcher_relevant_path(Path::new("/w/src/main.rs")));
        assert!(!watcher_relevant_path(Path::new("/w/README.md")));
    }
}
