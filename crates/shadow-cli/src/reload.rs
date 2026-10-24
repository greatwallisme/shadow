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

/// The Lua payloads one `/reload` re-scan produced (REQ-SHADOW-043-CLI).
///
/// Tools are deliberately absent: a tool-table change would alter the
/// provider `tools` schema mid-session and break the cache prefix, so tools
/// stay as assembled at boot. Commands and hooks are the two faces a reload
/// can safely swap.
#[derive(Debug)]
pub(crate) struct RescannedLua {
    /// Fresh command bindings, in declaration order.
    pub commands: Vec<shadow_lua::LuaCommandBinding>,
    /// Fresh hook specs, in declaration order.
    pub hooks: Vec<shadow_hooks::HookSpec>,
}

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
    /// The config baselines to adopt after this round (2026-10-02 review
    /// fix): `Some` ONLY when the MANUAL face cleanly applied the config
    /// classes — the caller's baseline advances so a second `/reload`
    /// diffs against the last APPLIED state. The AUTO face never adopts
    /// (its observation must stay invisible to the diff, or the manual
    /// route the hint points to would find nothing to apply — live-smoke
    /// proven). `None` keeps the caller's baseline (broken document,
    /// nothing changed).
    pub applied_config_text: Option<String>,
    /// The local-layer twin of [`Self::applied_config_text`].
    pub applied_local_config_text: Option<String>,
    /// The re-scanned Lua command bindings + hook specs (REQ-SHADOW-043-CLI,
    /// 2026-10-24): `Some` when the MANUAL face cleanly re-read
    /// `.shadow/lua/`, so the caller replaces its boot snapshot. `None` keeps
    /// the previous bindings (auto face, disabled channel, or a broken
    /// script — a failed rescan must not silently drop the loaded commands).
    ///
    /// Before this field existed the reload re-registered the SAME boot
    /// bindings (`swap_command_table(&lua_commands)`), so a Lua script edit
    /// was detected by the watcher and then applied to nothing — the gap was
    /// half closed (detection yes, consumer no).
    pub rescanned_lua: Option<RescannedLua>,
    /// The drift text the auto face just HINTED about (2026-10-02 smoke
    /// fix): the caller latches it so the SAME drift text hints at most
    /// once — a latch separate from the diff baseline, which must keep
    /// seeing the drift until the manual route applies it.
    pub hinted_config_text: Option<String>,
    /// The patched prompt layers to adopt after this round (contract 229
    /// review fix): `Some` when the face patched the skills/agents listing
    /// over a caller snapshot — the caller writes it back into its LIVE
    /// layers so later `rebuild_prompt_for_late_toolset` consumers (`/cd`,
    /// MCP late wiring) compose the reloaded listing instead of the
    /// assembly-time stale one. `None` keeps the caller's snapshot.
    pub applied_layers: Option<crate::run::SessionPromptLayers>,
}

/// Everything the apply face needs from the live session. The route arm
/// gathers these from the loop it already holds — no new shared state.
pub(crate) struct ReloadFace<'a> {
    pub agent: &'a shadow_core::agent::AgentLoop,
    pub tool_context: &'a shadow_core::ToolContext,
    /// The session's tool registry when it is FINAL — no MCP handshake
    /// still in flight (`None` otherwise). The agents swap re-verifies
    /// definition tool names (AG-3) only then: while handshakes are pending
    /// the landing arm owns the deferred check, and a not-yet-landed name
    /// must not false-warn here (NA-2, 2026-10-05 批3c修订).
    pub final_registry: Option<&'a shadow_core::tools::ToolRegistry>,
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
    /// The drift text the auto face last HINTED about (`None` = nothing
    /// hinted yet): the same drift text never re-hints (the caller
    /// latches through [`ReloadOutcome::hinted_config_text`]). A latch
    /// ONLY — the diff baseline stays independent so the manual route can
    /// always see the drift.
    pub hinted_config_text: Option<&'a str>,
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
    /// The global commands directory (REQ-SHADOW-043-CONFIG), same hermetic
    /// seam — `None` skips the tier so hermetic tests never read the
    /// operator's real globals.
    pub global_commands_dir: Option<std::path::PathBuf>,
    /// The live MCP prompt route names (REQ-SHADOW-043-CONFIG): the swap
    /// face refuses a markdown file colliding with one, so the diff must
    /// exclude them too — otherwise every manual `/reload` would report a
    /// phantom Added for a name that can never register. The interactive
    /// caller computes them from the live dispatcher; non-interactive faces
    /// (no command face at all) pass empty.
    pub reserved_command_names: Vec<String>,
    /// The startup Lua hook specs (REQ-SHADOW-043-CLI): the hook runner
    /// rebuild rides these when no rescan ran (`rescanned_lua` wins when it
    /// did).
    pub lua_hooks: Vec<shadow_hooks::HookSpec>,
    /// The session flag state (REQ-SHADOW-043-CLI, 2026-10-24): the manual
    /// face needs it to re-evaluate the `experimental_lua` switch during a
    /// rescan — a channel the operator turned off mid-session must not be
    /// revived by a reload. `None` (headless faces with no flag latch) skips
    /// the rescan and keeps the boot bindings.
    pub flags: Option<&'a shadow_flags::FlagState>,
    /// The command fingerprint baseline (REQ-SHADOW-043-CONFIG): the diff
    /// input; the caller adopts the new baseline on a clean apply round.
    pub commands_baseline: Vec<(String, u64)>,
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

/// Runs one `/reload` apply round.
#[allow(
    clippy::too_many_lines,
    reason = "the five-class apply reads as one linear script (rescan, diff, per-class swap, prompt, warm-up, hook fire, summary); splitting it would scatter the scope discipline"
)]
pub(crate) async fn apply_session_reload(face: ReloadFace<'_>) -> ReloadOutcome {
    let mut outcome = ReloadOutcome::default();
    let cwd = face.tool_context.cwd.get();

    // ---- rescan: skills -------------------------------------------------
    // The typed rescan (2026-10-02 review fix): the class-rejection signal
    // is the raw error channel — never a display-text match — and the
    // trust-gated skip hint rides its own observability channel.
    // Contract 232: the scan root set is the session cwd PLUS the
    // additional working directories (the cwd tree first — it outranks a
    // shadowing additional root at the name-level dedup).
    let mut scan_roots = vec![cwd.clone()];
    scan_roots.extend(face.tool_context.additional_dirs.get());
    let crate::run::SkillsRescan {
        skills: discovered_skills,
        errors: skill_errors,
        untrusted_hint: skill_hint,
    } = crate::run::skills_rescan_roots(
        &scan_roots,
        face.global_skills_dir.as_ref(),
        face.project_trusted,
    );
    for error in &skill_errors {
        outcome.warnings.push(format!("skill skipped: {error}"));
    }
    if let Some(hint) = &skill_hint {
        outcome.warnings.push(hint.clone());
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
    // CUSTOMS-SCOPED diff (2026-10-02 review fix): the assembled catalogue
    // carries the built-in default spec as its head (assembly-owned,
    // `DEFAULT_SUBAGENT_NAME` reserved — discovery never yields it), so the
    // unfiltered diff would phantom-report it deleted every round and the
    // swap would evict it from the runtime. Both diff sides drop the
    // reserved name, and the swap list preserves the assembly's default
    // spec ahead of the re-scanned customs.
    let crate::run::AgentsRescan {
        specs: fresh_specs,
        errors: agents_rescan_errors,
        reserved_skips: agent_reserved_skips,
    } = crate::run::discover_agent_specs_typed(
        &cwd,
        face.global_agents_dir.clone(),
        face.project_trusted,
        face.profile,
    );
    for error in &agents_rescan_errors {
        outcome.warnings.push(format!("agent definition: {error}"));
    }
    for name in &agent_reserved_skips {
        outcome.warnings.push(format!(
            "agent `{name}` ignored (the built-in spec owns that name)"
        ));
    }
    let snapshot_specs = face
        .tool_context
        .subagent
        .as_ref()
        .map(|runner| runner.specs_snapshot())
        .unwrap_or_default();
    let default_head = snapshot_specs
        .iter()
        .find(|spec| spec.name == shadow_core::subagent::DEFAULT_SUBAGENT_NAME)
        .cloned();
    let old_agents: Vec<(String, u64)> = snapshot_specs
        .iter()
        .filter(|spec| spec.name != shadow_core::subagent::DEFAULT_SUBAGENT_NAME)
        .map(|spec| {
            (
                spec.name.clone(),
                shadow_core::subagent::fingerprint_spec(spec),
            )
        })
        .collect();
    let new_agents: Vec<(String, u64)> = fresh_specs
        .iter()
        .map(|spec| {
            (
                spec.name.clone(),
                shadow_core::subagent::fingerprint_spec(spec),
            )
        })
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
    // The auto face never applies the config classes (the security gate);
    // a changed document surfaces the manual-route hint — latched on the
    // OBSERVED TEXT (2026-10-02 smoke fix): the same drift never re-hints,
    // while the DIFF BASELINE stays untouched so the manual route the hint
    // points to still sees the drift. The manual face adopts at the end of
    // a clean apply round.
    let mut config_apply_clean = fresh_config.is_some();
    if face.auto && !config_changes.is_empty() && face.hinted_config_text != fresh_text.as_deref() {
        outcome.infos.push(
            "config changed on disk; run /reload to apply settings, permissions and hooks"
                .to_owned(),
        );
        outcome.hinted_config_text = fresh_text.clone();
    }
    // EP-4 (batch 4c2, third-party review): rules files are first-class
    // reload inputs — a DIRECT `shadow.rules` edit carries no config-key
    // diff, so the trigger re-reads the files and compares against the live
    // gate's rules layer (the model itself is the baseline; no extra
    // snapshot state). Manual face only, exactly like the config classes:
    // the auto face never applies them (the security gate), and its
    // `fresh_config` is `None` so the read never even happens.
    let rules_changed = match (&fresh_config, face.tool_context.permission.as_ref()) {
        (Some(config), Some(gate)) => {
            let trusted = config.project_trusted();
            crate::load_rules_gated(&cwd, Some(config), trusted)
                .is_ok_and(|(rules, _)| Some(rules) != gate.model_rules())
        }
        _ => false,
    };
    let permission_changed = rules_changed
        || config_changes
            .iter()
            .any(|change| change.kind == shadow_config::reload::ReloadKind::Permission);
    let hooks_changed = config_changes
        .iter()
        .any(|change| change.kind == shadow_config::reload::ReloadKind::Hook);

    // ---- apply: skills (gate entries + listing layer) -------------------
    // The rejection face (contract 228, typed since 2026-10-02): any parse
    // or unreadable failure in the error channel rejects the whole class —
    // the previous definitions stay effective (the same all-or-nothing the
    // diff primitives pin); the untrusted skip hint is observability, never
    // a rejection. The reject fires even when the computed diff is empty:
    // discovery dropped the broken file, so the diff cannot tell a broken
    // NEW skill from a broken EDIT of an existing one.
    let skill_rejected = !skill_errors.is_empty();
    let skills_changed = !skill_changes.is_empty() && !skill_rejected;
    if skill_rejected {
        outcome.warnings.push(
            "skills reload rejected; previous definitions kept (a candidate failed to load)"
                .to_owned(),
        );
    }
    outcome.applied_skills = (skills_changed).then(|| discovered_skills.clone());
    // Contract 234: the reload refreshes the activation RECORD's discovered
    // snapshot (never the recorded names — what was loaded stays loaded).
    if skills_changed && let Some(record) = face.tool_context.skill_activations.get() {
        let entries: Vec<shadow_core::tools::SkillActivationEntry> = discovered_skills
            .iter()
            .map(|skill| shadow_core::tools::SkillActivationEntry {
                name: skill.name.clone(),
                source_path: skill.source_path.clone(),
                allowed_tools: skill.allowed_tools.clone(),
                model_activatable: skill.model_invocable(),
                user_activatable: skill.user_invocable,
            })
            .collect();
        match record.lock() {
            Ok(mut state) => state.refresh_entries(entries),
            Err(poisoned) => poisoned.into_inner().refresh_entries(entries),
        }
    }

    // ---- apply: agents (customs-scoped swap) ----------------------------
    // Same rejection face as skills, typed: a loader parse error rejects
    // the whole class; reserved-name skips are persistent boot conditions,
    // not reload failures — they do not reject. The swap list preserves the
    // assembly's built-in default spec ahead of the re-scanned customs.
    let agent_rejected = !agents_rescan_errors.is_empty();
    let agents_changed = !agent_changes.is_empty() && !agent_rejected;
    if agent_rejected {
        outcome.warnings.push(
            "agents reload rejected; previous definitions kept (a candidate failed to load)"
                .to_owned(),
        );
    }
    if agents_changed && let Some(runner) = face.tool_context.subagent.as_ref() {
        let swapped: Vec<shadow_core::subagent::SubagentSpec> = default_head
            .iter()
            .cloned()
            .chain(fresh_specs.iter().cloned())
            .collect();
        runner.swap_specs(swapped);
        // NA-2 (2026-10-05 批3c修订): the startup faces verify definition
        // tool names against the final registry (AG-3); the reload face
        // re-runs the same single-source check over the swapped set — a
        // hot-edited definition naming an unregistered tool warns exactly
        // like it would at boot.
        if let Some(registry) = face.final_registry {
            for warning in crate::run::agent_tool_warnings(&fresh_specs, registry) {
                outcome.warnings.push(warning);
            }
        }
    }

    // ---- apply: permission model (manual face only) ---------------------
    if permission_changed {
        match (&fresh_config, face.tool_context.permission.as_ref()) {
            (Some(config), Some(gate)) => {
                // Contract 042 批2修订: the trust gate rides the reload too —
                // the session's trust determination (the config gate, not a
                // re-read of env) keeps untrusted `allow` entries stripped.
                let trusted = fresh_config
                    .as_ref()
                    .is_some_and(shadow_config::Config::project_trusted);
                match crate::load_rules_gated(&cwd, Some(config), trusted) {
                    Ok((rules, stripped)) => {
                        for (file, entry) in &stripped {
                            outcome.warnings.push(format!(
                                "rules file {file}: allow rule `{entry}` ignored (project is untrusted; only tightening rules load)"
                            ));
                        }
                        let model = crate::permission_model(
                            face.no_approve,
                            mode_string(face.runtime_mode),
                            rules,
                        );
                        gate.swap_model(model);
                    }
                    Err(error) => {
                        outcome.warnings.push(format!(
                            "permission reload skipped; rules files kept: {error}"
                        ));
                        // A skipped class keeps the round dirty: the baseline
                        // does not advance, so a retry re-runs this arm.
                        config_apply_clean = false;
                    }
                }
            }
            (Some(_), None) => {
                outcome
                    .warnings
                    .push("permission reload skipped: no permission gate is installed".to_owned());
                config_apply_clean = false;
            }
            _ => {}
        }
    }

    // ---- rescan: Lua modules (REQ-SHADOW-043-CLI, 2026-10-24) ----------
    // The MANUAL face re-reads `.shadow/lua/` so an edited `init.lua` actually
    // takes effect. Without this the watcher detected the edit, the allowlist
    // admitted the path, and the reload then re-registered the SAME boot
    // bindings — a signal with nothing to apply it to.
    //
    // The AUTO face never rescans: a Lua module is executable content, and the
    // security gate keeps every executable class on the operator's explicit
    // `/reload` (the same rule hooks and permissions follow). Tools are never
    // re-registered on either face — a changed tool table would move the
    // provider `tools` schema and break the cache prefix mid-session.
    let mut rescanned_lua: Option<RescannedLua> = None;
    if !face.auto
        && let Some(config) = fresh_config.as_ref()
        && let Some(flags) = face.flags
    {
        match crate::run::rescan_lua_payloads_for_reload(flags, Some(config), &cwd).await {
            Ok(load) => {
                if !load.warnings.is_empty() {
                    // A script that failed to load keeps the PREVIOUS bindings
                    // (the rescan is all-or-nothing per the loader's own
                    // per-module blast radius): surface it instead of silently
                    // reverting behaviour the operator was already running.
                    for warning in &load.warnings {
                        outcome.warnings.push(format!("lua rescan: {warning}"));
                    }
                }
                let specs = crate::run::lua_hook_specs(&load);
                for warning in &specs.1 {
                    outcome.warnings.push(format!("lua hook: {warning}"));
                }
                rescanned_lua = Some(RescannedLua {
                    commands: load.commands,
                    hooks: specs.0,
                });
            }
            Err(error) => outcome
                .warnings
                .push(format!("lua rescan failed; previous scripts kept: {error}")),
        }
    }

    // ---- apply: hooks snapshot + config_change fire gate ----------------
    // The fire gate is the ACTUAL SWAP (2026-10-02 review fix): the event
    // fires from the runner that was just installed — never from the stale
    // boot snapshot when the section was rejected, and never on the auto
    // face (which never swaps: the security gate).
    let mut hooks_swapped = false;
    if hooks_changed && let Some(config) = fresh_config.as_ref() {
        match shadow_config::hooks_from_config(Some(config)) {
            Ok(entries) => {
                let runner = crate::run::build_hook_runner(
                    &entries,
                    face.tool_context,
                    face.profile,
                    // The re-armed runner reuses the SESSION's unlocked
                    // source — a /reload never re-prompts for the
                    // vault passphrase.
                    crate::vault_cmd::session_vault_source().map(|source| {
                        std::sync::Arc::clone(&source)
                            as std::sync::Arc<dyn shadow_config::VaultSource>
                    }),
                    // REQ-SHADOW-043-CLI: the startup Lua hook specs ride
                    // the rebuild (the same queue, same order).
                    &face.lua_hooks,
                );
                face.agent.swap_hooks(runner);
                hooks_swapped = true;
            }
            Err(error) => {
                outcome.warnings.push(format!(
                    "hooks reload skipped; previous hooks kept: {error}"
                ));
                config_apply_clean = false;
            }
        }
    }

    // ---- recompose: the additional directories' instruction layer ------
    // 2026-10-03 review F-4: the added roots' watcher exists precisely so
    // an edited AGENTS.md/CLAUDE.md reaches the prompt — a skills-only
    // recompose left the slot text frozen at the `/add-dir` moment. The
    // layer re-composes over the CURRENT root set on every apply round and
    // a text change joins the rebuild condition (an empty set also clears
    // a stale layer, the slot's own truth).
    let additional_dirs = face.tool_context.additional_dirs.get();
    let (additional_layer, layer_warnings) =
        crate::add_dir::compose_additional_layer(&additional_dirs, face.project_trusted);
    for warning in &layer_warnings {
        outcome.warnings.push(warning.clone());
    }
    let additional_layer_changed = face.tool_context.additional_context.get() != additional_layer;
    face.tool_context.additional_context.set(additional_layer);

    // ---- apply: prompt rebuild (skills / agents layers moved) -----------
    if skills_changed || agents_changed || additional_layer_changed {
        match face.layers.clone() {
            Some(mut layers) => {
                if skills_changed {
                    layers.skills = crate::run::skills_listing_layer(&discovered_skills);
                }
                if agents_changed {
                    layers.agents = crate::run::agents_listing_layer(face.agent);
                }
                let rebuilt = crate::run::rebuild_prompt_for_late_toolset(face.agent, &layers);
                face.agent.toolset_changed_rebuild(rebuilt);
                outcome.prompt_changed = true;
                // Contract 229 review fix: the PATCHED layers ride the
                // outcome — the caller's live snapshot adopts them, so a
                // later /cd rebuild cannot revert the listing to the
                // assembly-time state while the gate holds the reloaded set.
                outcome.applied_layers = Some(layers);
            }
            None => outcome
                .warnings
                .push("prompt rebuild skipped: no assembly-time layer snapshot".to_owned()),
        }
    }

    // ---- cache linkage: Anthropic warm-up -------------------------------
    if outcome.prompt_changed {
        let (infos, warnings) = crate::run::warm_up_rebuilt_prefix(face.agent).await;
        outcome.infos.extend(infos);
        outcome.warnings.extend(warnings);
    }

    // ---- rescan: custom commands (REQ-SHADOW-043-CONFIG) ----------------
    // The markdown command files are a LIVE rescan class — MANUAL face only
    // (the 228 security gate: an external file edit can never silently
    // widen the session's command surface). The candidates ride the SAME
    // scan single source the wire/swap use (stock-builtin refusal +
    // last-tier-wins dedupe + length-prefixed fingerprint payload), minus
    // the live MCP prompt route names the swap would refuse — the diff
    // therefore compares what would actually REGISTER, and an unchanged
    // tree reports zero rows. The scan's warnings are NOT re-emitted here:
    // the paired swap (same gesture, same scan) owns the warning channel,
    // so the operator never sees a doubled line. Lua commands never rescan
    // in-session (a script change needs a session restart).
    let (command_changes, _command_entries) = if face.auto {
        (Vec::new(), face.commands_baseline.clone())
    } else {
        let (payloads, _scan_warnings) = crate::run::scan_command_markdown_payloads(
            face.global_commands_dir.as_deref(),
            &cwd,
            face.project_trusted,
        );
        let candidates: Vec<(String, String)> = payloads
            .into_iter()
            .filter(|command| !face.reserved_command_names.contains(&command.name))
            .map(|command| {
                let payload =
                    crate::run::command_fingerprint_payload(&command.description, &command.body);
                (command.name, payload)
            })
            .collect();
        let (entries, report) =
            shadow_config::reload::reload_commands(&face.commands_baseline, &candidates);
        (report.changes, entries)
    };

    // ---- summary (built before the fire: the hook payload carries it) ---
    let mut changes = skill_changes;
    changes.extend(agent_changes);
    changes.extend(config_changes);
    changes.extend(command_changes);
    let report = shadow_config::reload::ReloadReport { changes };

    // ---- config_change hook (the 228 producer) --------------------------
    // Fires ONLY behind the actual-swap gate above, from the NEW snapshot.
    // The payload carries the change summary through `HookContext.message`
    // (2026-10-02 review fix — the spec-decided "payload 携带变更摘要").
    // Failures surface as warnings and never block the applied reload (the
    // 184 F4 background-failure discipline).
    if hooks_swapped && let Some(runner) = face.agent.hook_runner() {
        let context = shadow_hooks::HookContext {
            cwd: cwd.clone(),
            message: Some(report.summary_text()),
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
    // ---- operator-facing summary + baseline adoption --------------------
    outcome.rescanned_lua = rescanned_lua;
    outcome.infos.insert(0, report.summary_text());
    let restarts = report.restart_keys();
    if !restarts.is_empty() {
        outcome.warnings.push(format!(
            "requires restart (not applied): {}",
            restarts.join(", ")
        ));
    }
    // HotReload-scope settings keys have no apply arm this round: say so,
    // instead of letting the summary counts read as "applied".
    if report.changes.iter().any(|change| {
        change.kind == shadow_config::reload::ReloadKind::Settings
            && change.scope == shadow_config::reload::ReloadScope::HotReload
    }) {
        outcome.warnings.push(
            "settings keys changed on disk; reported only this round (no apply face)".to_owned(),
        );
    }
    // The manual face advances the config baselines over a CLEAN apply
    // round only — a skipped class (rules-files failure, hooks rejection)
    // or a broken document keeps the baseline, so a retry re-runs the arm
    // (the same no-phantom discipline `applied_skills` carries).
    if !face.auto && config_apply_clean {
        outcome.applied_config_text = fresh_text;
        outcome.applied_local_config_text = fresh_local_text;
    }
    outcome
}

/// True when a coalesced watcher change is relevant to the extension
/// auto-apply (contract 228, scope narrowed 2026-10-02): a `SKILL.md`
/// under the PROJECT skills tree, a markdown file under the PROJECT agents
/// tree, or either config document (`shadow.toml`,
/// `.shadow.local/shadow.toml`). Everything else — a `SKILL.md` or
/// `agents/` directory anywhere else in the recursive watch, `target/`
/// churn included — never triggers a round (zero-change notice noise).
/// The config documents drive the manual-route hint ONLY: the auto face
/// never applies them (the security gate keeps the privileged classes
/// manual-only). Paths outside `cwd` (the global trees) are never observed
/// — the watch root is the project directory, a documented v1 limit.
///
/// Contract 232 批2修订 (third-party review NEW-1): for an ADDITIONAL-root
/// watcher the root's own instruction documents (`AGENTS.md` / `CLAUDE.md`
/// at depth zero) also count — the additional-root watcher exists precisely
/// so an edited AGENTS.md reaches the prompt (232 revision 2026-10-03);
/// the old predicate filtered them, freezing the additional layer at
/// `/add-dir` time. The session-root watcher keeps the narrowed shape
/// (`admit_root_docs = false`).
#[must_use]
pub(crate) fn watcher_relevant_path(
    cwd: &std::path::Path,
    path: &std::path::Path,
    admit_root_docs: bool,
) -> bool {
    let Ok(relative) = path.strip_prefix(cwd) else {
        return false;
    };
    if admit_root_docs
        && matches!(
            relative.as_os_str().to_str(),
            Some("AGENTS.md" | "CLAUDE.md")
        )
    {
        return true;
    }
    if relative == std::path::Path::new("shadow.toml")
        || relative == std::path::Path::new(".shadow.local").join("shadow.toml")
    {
        return true;
    }
    if relative.starts_with(std::path::Path::new(".shadow").join("skills")) {
        return relative.file_name().is_some_and(|name| name == "SKILL.md");
    }
    if relative.starts_with(std::path::Path::new(".shadow").join("agents")) {
        return relative.extension().is_some_and(|ext| ext == "md");
    }
    // Lua command modules (`.shadow/lua/<name>/init.lua`) and any plain
    // `<name>.lua` sibling. These are behavior definitions in the same class
    // as skills and agents: an edit was previously invisible for the whole
    // session because NEITHER the watch set NOR this predicate carried them,
    // and `/reload` rescans only the hook specs (not the command table).
    if relative.starts_with(std::path::Path::new(".shadow").join("lua")) {
        return relative.extension().is_some_and(|ext| ext == "lua");
    }
    // EP-4 (batch 4c2, third-party review): the explicit rules files are
    // reload inputs too — a direct `shadow.rules` (or a configured
    // `permissions.rules_files` entry) edit must reach the watcher, or the
    // deny/allow prefixes stay stale for the whole session. The consumer
    // compares the re-read files against the live model, so an extra signal
    // from an unrelated `.rules` path is cheap and self-correcting.
    if relative.extension().is_some_and(|ext| ext == "rules") {
        return true;
    }
    false
}

/// Spawns the extension watcher thread (contract 228): DETECT ONLY — the
/// thread classifies coalesced changes and signals the channel; the
/// consumer (the interactive idle arm / the rpc consumer task) runs the
/// restricted auto-apply. Quiet and death stay apart (the 191 review
/// discipline): a timeout re-arms, only a gone watcher ends the thread —
/// and a gone thread closes the channel, which the consumer reads as the
/// retire signal (one warning, arm disabled; never a hot select spin).
/// Minimal never calls this (contract 207: zero background faces).
/// The retire handle for one extension watcher (contract 230): `/cd`
/// re-roots the watcher, and the OLD thread must stop watching the old
/// tree — a lingering watcher would surface old-project changes as
/// phantom reload signals against the NEW session root. Setting the flag
/// retires the thread within one wait tick (≤30s); the channel-send
/// failure path still retires it immediately when the receiver drops.
#[derive(Debug, Clone, Default)]
pub(crate) struct WatcherStop(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl WatcherStop {
    /// Retires the watched thread at its next loop check.
    pub(crate) fn retire(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The directory trees one project root's reload watcher must ARM.
///
/// This is the counterpart of [`watcher_relevant_path`], and the two are
/// deliberately separate: this decides what the kernel watches, the predicate
/// decides which of those events is a reload input.
///
/// Arming the whole project root (the pre-2026-10-23 shape) made the kernel
/// watch every directory under `target/` — measured 11,268 of 11,732, i.e.
/// 11,764 inotify watches for a face that reads a handful of path classes.
/// A build storm then outran the consumer while nearly every event was
/// discarded by the predicate.
///
/// The set is therefore an ALLOW-LIST, not "everything minus". Excluding by
/// `.gitignore` falls out of that: `target/`, `.git/`, `node_modules/` and the
/// rest are simply never named here, so they never reach the kernel. The
/// allow-list itself is `.gitignore`-aware in spirit — it re-admits exactly the
/// paths the project `.gitignore` hides by directory (`.shadow/`), which the
/// operator called out as the ones that DO need watching.
///
/// Entries:
/// - the root, NON-recursive — `shadow.toml`, the default `shadow.rules` and
///   (for an additional root) `AGENTS.md`/`CLAUDE.md`. Non-recursive is the
///   whole point: recursing here is what pulled `target/` in;
/// - `.shadow/skills`, `.shadow/agents`, `.shadow/lua` — behavior definitions
///   the reload flow auto-applies. `lua` was previously in NEITHER this list
///   nor the predicate, and `/reload` rescans only hook specs, so a Lua edit
///   was invisible for the whole session while its siblings hot-applied;
/// - `.shadow.local` — the local config overlay;
/// - the parent directory of every configured `permissions.rules_files` entry,
///   so a rules file in a subdirectory is still watched (the root entry only
///   covers the default depth-zero `shadow.rules`).
///
/// `.shadow/sessions`, `.shadow/file-history`, `.shadow/memory` and the rest of
/// the runtime state are excluded even though they live under `.shadow/`:
/// shadow itself writes them constantly (50 MB of session logs, 77 MB of file
/// history on the reference checkout), so watching them would make the process
/// its own event source.
#[must_use]
pub(crate) fn reload_watch_roots(cwd: &std::path::Path) -> Vec<(std::path::PathBuf, bool)> {
    let shadow = cwd.join(".shadow");
    let mut roots = vec![
        (cwd.to_path_buf(), false),
        (shadow.join("skills"), true),
        (shadow.join("agents"), true),
        (shadow.join("lua"), true),
        (cwd.join(".shadow.local"), true),
    ];
    for parent in rules_file_parents(cwd) {
        if parent != cwd && !roots.iter().any(|(root, _)| *root == parent) {
            roots.push((parent, false));
        }
    }
    roots
}

/// The distinct parent directories of the configured rules files.
///
/// Reads `permissions.rules_files` straight out of the two config files rather
/// than through `ConfigLoader`: the watcher only needs the path list, and a
/// full layered load would pull credentials, vault references and trust
/// resolution into a background thread that must not fail the session. A config
/// that cannot be read or parsed yields no extra directories — the loader
/// reports that on its own face, and a watcher must not fail because of a
/// config the session is about to reject anyway.
fn rules_file_parents(cwd: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut names: Vec<String> = Vec::new();
    for config_path in [
        cwd.join("shadow.toml"),
        cwd.join(".shadow.local").join("shadow.toml"),
    ] {
        let Ok(text) = std::fs::read_to_string(&config_path) else {
            continue;
        };
        let Ok(value) = text.parse::<toml::Table>() else {
            continue;
        };
        let Some(entries) = value
            .get("permissions")
            .and_then(|permissions| permissions.get("rules_files"))
            .and_then(|files| files.as_array())
        else {
            continue;
        };
        names.extend(
            entries
                .iter()
                .filter_map(|entry| entry.as_str().map(str::to_owned)),
        );
    }
    if names.is_empty() {
        // The historical default; it lives at depth zero and the root entry
        // already covers it.
        return Vec::new();
    }
    let mut parents: Vec<std::path::PathBuf> = names
        .iter()
        .map(|name| {
            let path = cwd.join(name);
            path.parent()
                .map_or_else(|| cwd.to_path_buf(), std::path::Path::to_path_buf)
        })
        .filter(|parent| parent.is_dir())
        .collect();
    parents.sort();
    parents.dedup();
    parents
}

pub(crate) fn spawn_extension_reload_watcher(
    cwd: std::path::PathBuf,
) -> (tokio::sync::mpsc::UnboundedReceiver<()>, WatcherStop) {
    spawn_extension_reload_watcher_tuned(cwd, false)
}

/// [`spawn_extension_reload_watcher`] with the additional-root face
/// (contract 232 批2修订, third-party review NEW-1): `admit_root_docs`
/// widens the relevance predicate to the root's own AGENTS.md/CLAUDE.md —
/// the additional-root watcher's whole point.
pub(crate) fn spawn_extension_reload_watcher_tuned(
    cwd: std::path::PathBuf,
    admit_root_docs: bool,
) -> (tokio::sync::mpsc::UnboundedReceiver<()>, WatcherStop) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let stop = WatcherStop::default();
    let flag = std::sync::Arc::clone(&stop.0);
    let _ = std::thread::Builder::new()
        .name("shadow-watch-ext".to_owned())
        .spawn(move || {
            let roots = reload_watch_roots(&cwd);
            // Publish the watcher's queue state into the diagnostics face so
            // the NEXT incident of this class is legible from the metrics log
            // instead of requiring an attach to the live process.
            shadow_diag::register_watcher();
            let observer: shadow_config::reload::watcher::EventObserver =
                std::sync::Arc::new(|events: u64, dropped: u64| {
                    shadow_diag::record_watcher_events(events, dropped);
                });
            // The phase face (2026-10-24): the watcher reports which step it
            // is in, so a spin alert names the LOOP and not just the thread —
            // the 2026-10-23 incident's largest gap. `PhaseMark::enter` is one
            // mutex-guarded static store per phase transition: no allocation,
            // no I/O, and it keeps `shadow-config` free of a diag dependency
            // (the closure travels down, the mark lives here).
            let phase: shadow_config::reload::watcher::PhaseObserver =
                std::sync::Arc::new(|label: &'static str| {
                    shadow_diag::WATCHER_PHASE.enter(label);
                });
            let Ok(watcher) = shadow_config::reload::DebouncedWatcher::watch_with_phase_observer(
                &roots,
                std::time::Duration::from_millis(300),
                Some(observer),
                Some(phase),
            ) else {
                return;
            };
            loop {
                // The retire check rides the same wait-tick cadence as the
                // send-failure exit: one thread, one exit discipline.
                if flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                match watcher.wait_change(std::time::Duration::from_secs(30)) {
                    Ok(path) => {
                        if flag.load(std::sync::atomic::Ordering::Relaxed) {
                            return;
                        }
                        if watcher_relevant_path(&cwd, &path, admit_root_docs)
                            && tx.send(()).is_err()
                        {
                            return;
                        }
                    }
                    // A timeout re-arms the wait: the loop falls through to
                    // the next `wait_change` call.
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        });
    (rx, stop)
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

    /// A provider double that RECORDS warm-up calls (contract 228): the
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

    /// A warm-capable provider whose warm-up ALWAYS fails: the reload
    /// face must surface the failure as a warning line, never print a
    /// success line (2026-10-02 review fix).
    #[derive(Debug, Default)]
    struct FailingWarmProvider;

    impl shadow_provider::Provider for FailingWarmProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                std::sync::OnceLock::new();
            CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
        }

        fn model(&self) -> &'static str {
            "failing-warm"
        }

        fn name(&self) -> &'static str {
            "failing-warm"
        }

        fn warm_up_supported(&self) -> bool {
            true
        }

        fn warm_up<'a>(
            &'a self,
            _request: &'a shadow_provider::ChatRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<(), shadow_provider::ProviderError>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async {
                Err(shadow_provider::ProviderError::Upstream {
                    status: 500,
                    message: "warm-up refused".to_owned(),
                })
            })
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

    /// Builds one session over `cwd` through the PRODUCTION assembly face
    /// (2026-10-02 review fix): `cli_runtime_tuned` — the catalogue carries
    /// the built-in default spec as its head exactly like a live session,
    /// so the reload diff runs against the real baseline shape (a bare
    /// `SubagentRuntime::new` hid the phantom-default deletion the review
    /// caught).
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
        let runner = shadow_core::subagent::cli_runtime_tuned(
            std::sync::Arc::<dyn shadow_provider::Provider>::clone(&provider),
            Arc::clone(&registry),
            Arc::new(context.clone()),
            shadow_core::subagent::ChildBoundary::default(),
            Vec::new(),
            shadow_config::AgentSettings::default(),
        );
        context.subagent = Some(Arc::new(runner));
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
            final_registry: Some(agent.registry().as_ref()),
            layers: None,
            no_approve: false,
            baseline_skills: &[],
            config_text: Some(
                &std::fs::read_to_string(context.cwd.get().join("shadow.toml")).unwrap_or_default(),
            ),
            local_config_text: Some(
                &std::fs::read_to_string(
                    context.cwd.get().join(".shadow.local").join("shadow.toml"),
                )
                .unwrap_or_default(),
            ),
            hinted_config_text: None,
            runtime_mode: shadow_tui::render::PermissionMode::Ask,
            profile: shadow_protocol::StartupProfile::Full,
            project_trusted: true,
            global_skills_dir: None,
            global_agents_dir: None,
            global_commands_dir: None,
            reserved_command_names: Vec::new(),
            lua_hooks: Vec::new(),
            // Test faces never rescan Lua (the assertions are about the
            // non-Lua classes), so the flag latch stays absent.
            flags: None,
            commands_baseline: Vec::new(),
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
            final_registry: Some(agent.registry().as_ref()),
            layers: Some(crate::run::SessionPromptLayers::default()),
            baseline_skills: baseline,
            config_text,
            local_config_text,
            hinted_config_text: None,
            runtime_mode: shadow_tui::render::PermissionMode::Ask,
            profile: shadow_protocol::StartupProfile::Full,
            project_trusted: true,
            no_approve: false,
            global_skills_dir: None,
            global_agents_dir: None,
            global_commands_dir: None,
            reserved_command_names: Vec::new(),
            lua_hooks: Vec::new(),
            // Test faces never rescan Lua (the assertions are about the
            // non-Lua classes), so the flag latch stays absent.
            flags: None,
            commands_baseline: Vec::new(),
            auto,
        }
    }

    const SKILL_V1: &str = "---\nname: review-skill\ndescription: v1 description\n---\nbody\n";
    const SKILL_V2: &str = "---\nname: review-skill\ndescription: v2 description\n---\nbody\n";

    #[test]
    fn test_reload_command_rebuilds_skill_and_agent_layers_228() {
        test_reload_command_rebuilds_skill_and_agent_layers();
    }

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
    async fn test_reload_reports_command_changes() {
        // REQ-SHADOW-043-CONFIG: the manual face rescans the command tiers
        // and the summary carries the `commands A+M-D` detail row; the
        // auto face never scans commands (the 228 security gate keeps the
        // class manual-only, so an external file edit can never widen the
        // session's command surface).
        let (cwd, _guard) = temp_root();
        let (agent, context) = build_session(&cwd);
        let commands = tempfile::tempdir().expect("commands fixture");
        write(
            &commands.path().join("alpha.md"),
            "---\ndescription: first\n---\nalpha body\n",
        );
        let baseline = adopt_baseline(&agent, &context).await;

        let mut manual = face(&agent, &context, &baseline, None, None, false);
        manual.global_commands_dir = Some(commands.path().to_path_buf());
        let outcome = apply_session_reload(manual).await;
        let summary = &outcome.infos[0];
        assert!(
            summary.contains("commands 1+0-0"),
            "the added command rides the summary detail row: {summary}"
        );

        let mut automatic = face(&agent, &context, &baseline, None, None, true);
        automatic.global_commands_dir = Some(commands.path().to_path_buf());
        let outcome = apply_session_reload(automatic).await;
        let summary = &outcome.infos[0];
        assert!(
            !summary.contains("commands"),
            "the auto face never reports a command row: {summary}"
        );
    }

    #[tokio::test]
    async fn test_reload_command_diff_reports_no_phantoms() {
        // 批6-#2 review #1+#8: the diff candidates ride the SAME scan
        // discipline as the wire (stock-builtin refusal + last-tier-wins
        // dedupe), so an UNCHANGED tree reports zero command rows — a
        // builtin-colliding file never phantoms an Added, a two-tier
        // duplicate never phantoms a Modified — and the report face emits
        // no command scan warnings (the paired swap owns that channel).
        let (project, _guard) = temp_root();
        let commands = project.join(".shadow").join("commands");
        write(&commands.join("note.md"), "project body");
        let global = tempfile::tempdir().expect("global commands fixture");
        write(&global.path().join("status.md"), "usurper body");
        write(&global.path().join("note.md"), "global body");
        let (agent, context) = build_session(&project);
        let baseline = adopt_baseline(&agent, &context).await;

        // The boot wire over the same tree produces the refusal-aware,
        // name-unique baseline.
        let mut dispatcher = shadow_commands::CommandDispatcher::new();
        let (command_baseline, wire_warnings) = crate::run::wire_custom_commands_with_global_dir(
            &mut dispatcher,
            &project,
            true,
            &[],
            Some(global.path()),
        );
        assert!(
            wire_warnings
                .iter()
                .any(|warning| warning.contains("/status")),
            "the builtin collision is refused at the wire: {wire_warnings:?}"
        );
        assert_eq!(
            command_baseline.len(),
            1,
            "name-unique: the refused file and the shadowed duplicate never fingerprint"
        );

        let mut manual = face(&agent, &context, &baseline, None, None, false);
        manual.global_commands_dir = Some(global.path().to_path_buf());
        manual.commands_baseline = command_baseline.clone();
        let outcome = apply_session_reload(manual).await;
        let summary = &outcome.infos[0];
        assert!(
            !summary.contains("commands"),
            "an unchanged tree reports no command rows: {summary}"
        );
        assert!(
            !outcome
                .warnings
                .iter()
                .any(|warning| warning.contains("command")),
            "the report face stays silent (the swap owns the channel): {:?}",
            outcome.warnings
        );

        // The positive control: a real body edit still diffs.
        write(&commands.join("note.md"), "project body v2");
        let mut manual = face(&agent, &context, &baseline, None, None, false);
        manual.global_commands_dir = Some(global.path().to_path_buf());
        manual.commands_baseline = command_baseline;
        let outcome = apply_session_reload(manual).await;
        let summary = &outcome.infos[0];
        assert!(
            summary.contains("commands 0+1-0"),
            "a real edit still lands the row: {summary}"
        );
    }

    #[tokio::test]
    async fn test_reload_after_cd_scans_new_tree() {
        // Contract 230: the reload face reads its scan root from the SHARED
        // cwd slot — after a /cd move the rescan walks the NEW tree (the
        // old tree's skill leaves the discovery set, the new tree's skill
        // joins it).
        const SKILL_FRESH: &str =
            "---\nname: fresh-skill\ndescription: fresh description\n---\nbody\n";
        let (old_root, _guard) = temp_root();
        write(&old_root.join(".shadow/skills/stale/SKILL.md"), SKILL_V1);
        let (agent, context) = build_session(&old_root);
        let baseline = adopt_baseline(&agent, &context).await;
        let (new_root, _guard2) = temp_root();
        write(&new_root.join(".shadow/skills/fresh/SKILL.md"), SKILL_FRESH);
        agent
            .set_working_dir(new_root.clone())
            .await
            .expect("moves without hooks");
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        let summary = &outcome.infos[0];
        assert!(summary.contains("1 added"), "{summary}");
        let applied = outcome.applied_skills.as_ref().expect("the class applies");
        let names: Vec<&str> = applied.iter().map(|skill| skill.name.as_str()).collect();
        assert!(names.contains(&"fresh-skill"), "{names:?}");
        assert!(
            !names.contains(&"review-skill"),
            "the old tree leaves the discovery set: {names:?}"
        );
    }

    #[tokio::test]
    async fn test_cd_reroots_extension_watcher() {
        // Contract 230: the /cd move re-roots the extension watcher — the
        // retired OLD watcher surfaces no signal for an old-tree event,
        // while the NEW watcher signals for a new-tree event. Both trees
        // and files exist BEFORE the spawns: an event raised on a directory
        // notify has not subscribed yet would never surface (the fresh-dir
        // create races the inotify registration).
        const SKILL_FRESH: &str =
            "---\nname: fresh-skill\ndescription: fresh description\n---\nbody\n";
        const SKILL_FRESH_V2: &str =
            "---\nname: fresh-skill\ndescription: v2 fresh description\n---\nbody\n";
        let (old_root, _guard) = temp_root();
        write(&old_root.join(".shadow/skills/stale/SKILL.md"), SKILL_V1);
        let (new_root, _guard2) = temp_root();
        write(&new_root.join(".shadow/skills/fresh/SKILL.md"), SKILL_FRESH);
        let (mut old_rx, old_stop) = spawn_extension_reload_watcher(old_root.clone());
        old_stop.retire();
        let (mut new_rx, _new_stop) = spawn_extension_reload_watcher(new_root.clone());
        // The detection thread registers its inotify watch asynchronously:
        // settle past the spawn window (the same discipline the 019 wiring
        // test uses).
        std::thread::sleep(std::time::Duration::from_millis(300));
        // An old-tree event wakes the retired thread, which exits on its
        // flag check WITHOUT sending.
        write(&old_root.join(".shadow/skills/stale/SKILL.md"), SKILL_V1);
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
        assert!(
            old_rx.try_recv().is_err(),
            "the retired watcher stays silent for old-tree events"
        );
        // The new-root watcher signals for a new-tree edit.
        write(
            &new_root.join(".shadow/skills/fresh/SKILL.md"),
            SKILL_FRESH_V2,
        );
        let signal = tokio::time::timeout(std::time::Duration::from_secs(10), new_rx.recv()).await;
        assert_eq!(signal, Ok(Some(())), "the new root watches its tree");
    }

    #[tokio::test]
    async fn test_cd_after_reload_keeps_listing() {
        // Contract 230 review fix: after /reload applies the new listing and
        // the caller adopts the patched layers (write-back), a /cd rebuild
        // composes the RELOADED listing — the prompt face and the gate stay
        // one truth (the pre-fix shape reverted the prompt to the assembly
        // snapshot while the gate held the reloaded set).
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V2);
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        let applied = outcome.applied_layers.as_ref().expect("the patched layers");
        let (target, _guard2) = temp_root();
        let cd_outcome = crate::cd::apply_session_cd(&agent, target, Some(applied)).await;
        assert!(
            !cd_outcome
                .warnings
                .iter()
                .any(|line| line.contains("prompt rebuild skipped")),
            "the rebuild runs over the adopted layers: {:?}",
            cd_outcome.warnings
        );
        let prompt = agent.context_manager().system_prompt().unwrap_or_default();
        assert!(
            prompt.contains("v2 description"),
            "the rebuilt prompt keeps the reloaded listing: {prompt}"
        );
    }

    #[tokio::test]
    async fn test_reload_writeback_updates_layers_snapshot() {
        // Contract 229 review fix: the patched layers ride ReloadOutcome —
        // the caller's LIVE snapshot adopts them, so a later /cd rebuild
        // cannot revert the listing to the assembly-time state while the
        // gate holds the reloaded set (the prompt face and the activation
        // face stay one truth).
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;

        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V2);
        let stale = crate::run::SessionPromptLayers {
            skills: "STALE-ASSEMBLY-LISTING".to_owned(),
            ..crate::run::SessionPromptLayers::default()
        };
        let mut reloaded = face(&agent, &context, &baseline, None, None, false);
        reloaded.layers = Some(stale);
        let outcome = apply_session_reload(reloaded).await;
        assert!(outcome.prompt_changed, "the listing moved");
        let applied = outcome
            .applied_layers
            .expect("the patched layers ride the outcome");
        assert!(
            applied.skills.contains("v2 description"),
            "the applied snapshot is the reloaded listing: {:?}",
            applied.skills
        );
        assert!(
            !applied.skills.contains("STALE-ASSEMBLY-LISTING"),
            "the stale assembly listing never survives the patch: {:?}",
            applied.skills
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
    async fn test_reload_detects_direct_rules_file_edit() {
        // Contract 042 批4c2 (third-party review EP-4): a direct
        // `shadow.rules` edit carries NO config-key diff — the trigger
        // re-reads the files and compares against the live gate's rules
        // layer, so the new deny prefix lands without touching shadow.toml.
        // Baselines are the CURRENT texts, so the triggering round's config
        // diff is provably empty and the rules comparison is the only arm
        // that can fire.
        let (cwd, _guard) = temp_root();
        write(&cwd.join("shadow.toml"), "");
        let local_text = "[permissions]\nrules_files = [\"shadow.rules\"]\n";
        write(&cwd.join(".shadow.local").join("shadow.toml"), local_text);
        write(&cwd.join("shadow.rules"), "allow = [\"touch\"]\n");
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        // Manual round with empty baselines: the config classes fire and
        // the allow prefix lands (the calibration round above diffs against
        // the current texts, so this is the application round).
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, Some(""), false)).await;
        assert!(
            outcome.warnings.is_empty(),
            "the config+rules round applies cleanly: {:?}",
            outcome.warnings
        );
        let gate = context.permission.as_ref().expect("gate installed");
        assert_eq!(
            gate.evaluate("touch marker").decision,
            shadow_execpolicy::Decision::Allow,
            "the allow prefix from the rules file is live"
        );

        // Fully-armed baselines: the next rounds carry an EMPTY config diff.
        // (Rules trigger inactive at this point — the live model matches the
        // files — so nothing fires.)
        let outcome = apply_session_reload(face(
            &agent,
            &context,
            &baseline,
            Some(""),
            Some(local_text),
            false,
        ))
        .await;
        assert!(
            outcome.warnings.is_empty(),
            "the baseline round is clean: {:?}",
            outcome.warnings
        );

        // Direct rules edit, config untouched.
        write(&cwd.join("shadow.rules"), "deny = [\"touch\"]\n");
        let outcome = apply_session_reload(face(
            &agent,
            &context,
            &baseline,
            Some(""),
            Some(local_text),
            false,
        ))
        .await;
        assert!(
            outcome.warnings.is_empty(),
            "the rules-only edit applies cleanly: {:?}",
            outcome.warnings
        );
        assert_eq!(
            gate.evaluate("touch marker").decision,
            shadow_execpolicy::Decision::Deny,
            "the deny prefix from the edited rules file is live"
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

    #[test]
    fn test_reload_no_changes_reports_zero_228() {
        test_reload_no_changes_reports_zero();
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
        // A warm-capable provider receives the warm-up with the REBUILT
        // prompt; the info line names the completed warm-up (2026-10-02
        // review fix: the call is awaited under a cap, so the outcome —
        // and the recorded request — is observable without polling).
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let recorder = Arc::new(WarmRecordingProvider::default());
        let warm = recorder.calls_handle();
        let provider: Arc<dyn shadow_provider::Provider> = Arc::clone(&recorder) as _;
        let registry = Arc::new(shadow_core::tooling::builtin_registry());
        let mut context = shadow_core::ToolContext::new(cwd.clone(), std::env::temp_dir());
        let runner = shadow_core::subagent::cli_runtime_tuned(
            std::sync::Arc::<dyn shadow_provider::Provider>::clone(&provider),
            Arc::clone(&registry),
            Arc::new(context.clone()),
            shadow_core::subagent::ChildBoundary::default(),
            Vec::new(),
            shadow_config::AgentSettings::default(),
        );
        context.subagent = Some(Arc::new(runner));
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
                .any(|line| line.contains("warm-up completed")),
            "{:?}",
            outcome.infos
        );
        let calls = WarmRecordingProvider::recorded(&warm);
        assert_eq!(calls.len(), 1, "one warm-up: {calls:?}");
        assert!(
            calls[0].contains("v2 description"),
            "the warm-up carries the REBUILT prompt: {:?}",
            calls[0]
        );
        // The recorded REQUEST shape: the warm-up carried a system message
        // (the rebuilt prompt) — the user-closing + tool-table halves of
        // the legality contract pin at the provider layer
        // (test_warmup_request_prefix_is_legal) and against the live loop
        // below.
        let request = agent.warm_up_request();
        assert!(
            request
                .tools
                .as_ref()
                .is_some_and(|tools| !tools.is_empty()),
            "the warm-up prefix carries the full tool table"
        );
        assert_eq!(
            request.messages.last().map(|message| message.role.as_str()),
            Some("user"),
            "the warm-up messages end on a user turn (the 094 truncation contract)"
        );
    }

    #[tokio::test]
    async fn test_reload_warmup_failure_surfaces_warning() {
        // A warm-up failure surfaces as a warning line (2026-10-02 review
        // fix): the swallowed `let _` on the spawned task is retired.
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let provider: Arc<dyn shadow_provider::Provider> = Arc::new(FailingWarmProvider);
        let registry = Arc::new(shadow_core::tooling::builtin_registry());
        let mut context = shadow_core::ToolContext::new(cwd.clone(), std::env::temp_dir());
        let runner = shadow_core::subagent::cli_runtime_tuned(
            std::sync::Arc::<dyn shadow_provider::Provider>::clone(&provider),
            Arc::clone(&registry),
            Arc::new(context.clone()),
            shadow_core::subagent::ChildBoundary::default(),
            Vec::new(),
            shadow_config::AgentSettings::default(),
        );
        context.subagent = Some(Arc::new(runner));
        let context = Arc::new(context);
        let agent = shadow_core::agent::AgentLoop::new(provider, registry, Arc::clone(&context));
        let baseline = adopt_baseline(&agent, &context).await;
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V2);
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        assert!(
            outcome
                .warnings
                .iter()
                .any(|line| line.contains("warm-up failed")),
            "{:?}",
            outcome.warnings
        );
        assert!(
            !outcome.infos.iter().any(|line| line.contains("warm-up")),
            "no success line accompanies a failed warm-up: {:?}",
            outcome.infos
        );
    }

    #[test]
    fn test_watcher_relevant_path() {
        // The detection predicate (2026-10-02 review fix): ONLY the
        // project skills tree, the project agents tree and the two config
        // documents signal. A SKILL.md or an `agents/` directory anywhere
        // else in the recursive watch (vendored docs, nested trees) never
        // fires a round, and the config documents drive the hint — the
        // spec's "permission-key edit surfaces the /reload hint" scenario
        // is reachable through the real trigger face.
        let cwd = Path::new("/w");
        assert!(watcher_relevant_path(
            cwd,
            Path::new("/w/.shadow/skills/x/SKILL.md"),
            false
        ));
        assert!(!watcher_relevant_path(
            cwd,
            Path::new("/w/.shadow/skills/x/other.md"),
            false
        ));
        assert!(watcher_relevant_path(
            cwd,
            Path::new("/w/.shadow/agents/digger.md"),
            false
        ));
        assert!(!watcher_relevant_path(
            cwd,
            Path::new("/w/.shadow/agents-x/digger.md"),
            false
        ));
        assert!(watcher_relevant_path(
            cwd,
            Path::new("/w/shadow.toml"),
            false
        ));
        assert!(watcher_relevant_path(
            cwd,
            Path::new("/w/.shadow.local/shadow.toml"),
            false
        ));
        // EP-4 (batch 4c2): the rules files signal too — a direct
        // `shadow.rules` edit must reach the permission reload arm.
        assert!(watcher_relevant_path(
            cwd,
            Path::new("/w/shadow.rules"),
            false
        ));
        assert!(watcher_relevant_path(
            cwd,
            Path::new("/w/rules/strict.rules"),
            false
        ));
        assert!(!watcher_relevant_path(
            cwd,
            Path::new("/w/other.toml"),
            false
        ));
        assert!(!watcher_relevant_path(
            cwd,
            Path::new("/w/docs/agents/design.md"),
            false
        ));
        assert!(!watcher_relevant_path(
            cwd,
            Path::new("/w/node_modules/pkg/SKILL.md"),
            false
        ));
        assert!(!watcher_relevant_path(
            cwd,
            Path::new("/w/src/main.rs"),
            false
        ));
        assert!(!watcher_relevant_path(
            cwd,
            Path::new("/w/README.md"),
            false
        ));
        // Outside the watch root: never relevant.
        assert!(!watcher_relevant_path(
            cwd,
            Path::new("/elsewhere/shadow.toml"),
            false
        ));
    }

    #[tokio::test]
    async fn test_reload_watcher_death_signals_closed_channel() {
        // The death contract (2026-10-02 review fix): a detection thread
        // that cannot start (the watch root is unobservable) exits and
        // CLOSES the channel — the consumer reads the closed channel as
        // the one-time retire signal. The closed channel produces no
        // change signal and never re-fires (the select-arm hot-loop shape
        // is retired at the source).
        let (cwd, _guard) = temp_root();
        let gone = cwd.join("does-not-exist");
        let (mut rx, _stop) = spawn_extension_reload_watcher(gone);
        let received = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv()).await;
        assert_eq!(
            received.expect("the closed channel resolves promptly"),
            None,
            "a dead detection thread closes the channel (the retire signal)"
        );
    }

    #[tokio::test]
    async fn test_reload_agent_class_scoped_to_customs() {
        // THE phantom-default contract (2026-10-02 review fix): the
        // assembled catalogue's built-in default spec is never diffed and
        // never evicted — a zero-change /reload reports zero (not
        // "1 deleted"), a custom-only edit reports only the custom, and
        // the default spec stays spawnable after every swap.
        let (cwd, _guard) = temp_root();
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;

        // Zero disk change: zero summary — the default spec does not
        // phantom-report as deleted.
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        let summary = &outcome.infos[0];
        assert!(
            summary.contains("0 added, 0 modified, 0 deleted"),
            "zero-change reload stays zero: {summary}"
        );
        assert!(
            context
                .subagent
                .as_ref()
                .and_then(|runner| {
                    runner
                        .specs_snapshot()
                        .into_iter()
                        .find(|spec| spec.name == shadow_core::subagent::DEFAULT_SUBAGENT_NAME)
                })
                .is_some(),
            "the built-in default spec survives a zero-change reload"
        );

        // One custom added: exactly the custom reports, the default stays
        // the catalogue head.
        write(
            &cwd.join(".shadow/agents/digger.md"),
            "---\nname: digger\ndescription: digs through archives\n---\nbody\n",
        );
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        let summary = &outcome.infos[0];
        assert!(summary.contains("1 added"), "{summary}");
        assert!(
            !summary.contains("deleted") || summary.contains("0 deleted"),
            "no deleted count accompanies a pure addition: {summary}"
        );
        let snapshot = context
            .subagent
            .as_ref()
            .map(|runner| runner.specs_snapshot())
            .unwrap_or_default();
        assert_eq!(
            snapshot.first().map(|spec| spec.name.as_str()),
            Some(shadow_core::subagent::DEFAULT_SUBAGENT_NAME),
            "the built-in default spec stays the catalogue head after the swap"
        );
        assert!(
            snapshot
                .iter()
                .any(|spec| spec.name == "digger" && spec.system_prompt.as_deref() == Some("body")),
            "the custom spec joined the catalogue: {snapshot:?}"
        );
    }

    #[test]
    fn test_reload_config_baseline_advances_on_apply_228() {
        test_reload_config_baseline_advances_on_apply();
    }

    #[tokio::test]
    async fn test_reload_config_baseline_advances_on_apply() {
        // The config baselines advance over a clean apply round (2026-10-02
        // review fix): a second /reload over unchanged disk reports ZERO —
        // the permission model is not re-swapped (the session allowlist
        // survives) and the config_change hook does not re-fire.
        let (cwd, _guard) = temp_root();
        let fired = cwd.join("fire-log");
        write(&cwd.join("shadow.toml"), "");
        let local = cwd.join(".shadow.local").join("shadow.toml");
        write(
            &local,
            &format!(
                "[hooks.config_change]\ncommand = \"echo applied >> {}\"\n",
                fired.display()
            ),
        );
        let (agent, context) = build_session(&cwd);
        let gate = context.permission.as_ref().expect("gate installed");
        let _ = agent;
        let baseline = adopt_baseline(&agent, &context).await;

        // First apply: hooks section added → swap + one fire.
        let first =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, false)).await;
        assert!(
            first.warnings.iter().all(|line| !line.contains("rejected")),
            "first apply is clean: {:?}",
            first.warnings
        );
        let first_fires = fire_log_lines(&fired);
        assert_eq!(first_fires, 1, "exactly one fire after the applied swap");

        // Second apply over UNCHANGED disk (the arms adopt the outcome's
        // applied baselines, exactly like the route/auto arms): zero
        // everything, no re-swap, no re-fire.
        let second = apply_session_reload(face(
            &agent,
            &context,
            first
                .applied_skills
                .as_ref()
                .map_or(&baseline, Vec::as_slice),
            first.applied_config_text.as_deref().or(Some("")),
            first.applied_local_config_text.as_deref(),
            false,
        ))
        .await;
        assert!(
            second.infos[0].contains("0 added, 0 modified, 0 deleted"),
            "the second reload diffs against the APPLIED state: {}",
            second.infos[0]
        );
        assert_eq!(
            fire_log_lines(&fired),
            first_fires,
            "no config_change re-fire without a new hooks change"
        );
        assert_eq!(
            gate.evaluate("touch marker"),
            gate.evaluate("touch marker2"),
            "the gate verdicts stay stable across the no-op reload"
        );
    }

    #[test]
    fn test_reload_revert_to_baseline_reapplies_228() {
        test_reload_revert_to_baseline_reapplies();
    }

    #[tokio::test]
    async fn test_reload_revert_to_baseline_reapplies() {
        // The inverse face of baseline advancement (2026-10-02 review
        // fix): after an applied edit, reverting the disk to the pre-edit
        // text diffs against the LAST APPLIED state — the permission
        // model is rebuilt to the reverted rules, never silently stuck on
        // the applied allow.
        let (cwd, _guard) = temp_root();
        write(&cwd.join("shadow.toml"), "");
        let (agent, context) = build_session(&cwd);
        let gate = context.permission.as_ref().expect("gate installed");
        let before = gate.evaluate("touch marker");
        let baseline = adopt_baseline(&agent, &context).await;

        // Apply an allow rule from the local layer. The rules file uses a
        // NON-conventional name on purpose: removing the `rules_files` key
        // falls back to the conventional `shadow.rules`, and the revert
        // half below must observe a rules-less model (the conventional
        // file would silently re-arm the allow).
        let local = cwd.join(".shadow.local").join("shadow.toml");
        write(&local, "[permissions]\nrules_files = [\"extra.rules\"]\n");
        write(&cwd.join("extra.rules"), "allow = [\"touch\"]\n");
        let applied =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, false)).await;
        assert_ne!(
            gate.evaluate("touch marker"),
            before,
            "the allowed prefix applied"
        );

        // Revert the local layer to the pre-edit (empty) text.
        write(&local, "");
        let reverted = apply_session_reload(face(
            &agent,
            &context,
            applied
                .applied_skills
                .as_ref()
                .map_or(&baseline, Vec::as_slice),
            Some(""),
            Some("[permissions]\nrules_files = [\"shadow.rules\"]\n"),
            false,
        ))
        .await;
        assert_eq!(
            gate.evaluate("touch marker"),
            before,
            "the revert re-applies the pre-edit rules: {:?}",
            reverted.warnings
        );
    }

    #[tokio::test]
    async fn test_watcher_config_hint_fires_once_per_edit() {
        // The drift hint is latched on the OBSERVED TEXT (2026-10-02 smoke
        // fix): the same drift never re-hints, while the DIFF BASELINE
        // stays untouched — the manual route the hint points to still sees
        // the drift and applies it, which opens the latch for the next
        // edit.
        let (cwd, _guard) = temp_root();
        write(&cwd.join("shadow.toml"), "");
        let (agent, context) = build_session(&cwd);
        let gate = context.permission.as_ref().expect("gate installed");
        let before = gate.evaluate("touch marker");
        let baseline = adopt_baseline(&agent, &context).await;

        // First signal: config drifted → the hint + the gate untouched.
        write(&cwd.join("shadow.toml"), "[permissions]\nbash = \"ask\"\n");
        let first =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, true)).await;
        assert!(
            first
                .infos
                .iter()
                .any(|line| line.contains("run /reload to apply")),
            "the drift hint lands: {:?}",
            first.infos
        );
        assert_eq!(
            gate.evaluate("touch marker"),
            before,
            "the auto face never touches the permission model"
        );
        let hinted = first
            .hinted_config_text
            .clone()
            .expect("the hint latches its text");

        // Second signal, SAME drift text: no re-hint.
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let mut second_face = face(&agent, &context, &baseline, Some(""), None, true);
        second_face.hinted_config_text = Some(&hinted);
        let second = apply_session_reload(second_face).await;
        assert!(
            !second
                .infos
                .iter()
                .any(|line| line.contains("run /reload to apply")),
            "the same drift never re-hints: {:?}",
            second.infos
        );
        assert!(
            second.hinted_config_text.is_none(),
            "the latch carries no new text"
        );

        // The DIFF BASELINE was untouched: a manual face over the same
        // boot baseline still sees the drift and APPLIES it.
        let manual =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, false)).await;
        assert!(
            manual.infos[0].contains("permissions 1+0-0"),
            "the manual route still sees the drifted key: {}",
            manual.infos[0]
        );
        assert!(
            manual.applied_config_text.is_some(),
            "a clean apply adopts the applied text"
        );
    }

    #[tokio::test]
    async fn test_additional_root_agents_edit_triggers_auto_reload() {
        // Contract 232 批2修订 (third-party review NEW-1): an additional
        // root's watcher admits its own AGENTS.md / CLAUDE.md — editing the
        // document SIGNALS through the REAL watcher chain (spawn → Debounced
        // Watcher → predicate → channel), the auto round then recomposes the
        // additional layer. The old predicate filtered instruction docs so
        // the signal never fired (the /add-dir promise dead); the spec
        // scenario test bypassed the predicate and shipped green.
        let (root, _guard) = temp_root();
        write(&root.join("AGENTS.md"), "ADDITIONAL v1\n");
        let (mut rx, _stop) = spawn_extension_reload_watcher_tuned(root.clone(), true);
        std::thread::sleep(std::time::Duration::from_millis(300));
        write(&root.join("AGENTS.md"), "ADDITIONAL v2\n");
        tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
            .await
            .expect("the additional-root AGENTS.md edit signals within the debounce window")
            .expect("the detection channel stays open");
        // The session-root watcher (admit=false) keeps the narrowed shape:
        // the same edit signals nothing.
        let (root2, _guard2) = temp_root();
        write(&root2.join("AGENTS.md"), "SESSION v1\n");
        let (mut rx2, _stop2) = spawn_extension_reload_watcher(root2.clone());
        std::thread::sleep(std::time::Duration::from_millis(300));
        write(&root2.join("AGENTS.md"), "SESSION v2\n");
        let quiet = tokio::time::timeout(std::time::Duration::from_millis(1500), rx2.recv()).await;
        assert!(
            quiet.is_err() || quiet.as_ref() == Ok(&None),
            "the session-root watcher keeps the 228 narrowing (AGENTS.md alone is not a signal)"
        );
    }

    #[tokio::test]
    async fn test_watcher_signals_config_change_for_hint() {
        // The spec's "permission-key edit surfaces the /reload hint"
        // scenario through the REAL trigger face (2026-10-02 review fix):
        // the detection thread signals on a shadow.toml edit (the
        // predicate includes the two config documents), and the auto
        // round that consumes the signal surfaces the hint while the
        // permission model stays untouched (the security gate).
        let (cwd, _guard) = temp_root();
        write(&cwd.join("shadow.toml"), "");
        let (agent, context) = build_session(&cwd);
        let gate = context.permission.as_ref().expect("gate installed");
        let before = gate.evaluate("touch marker");
        let baseline = adopt_baseline(&agent, &context).await;
        let (mut rx, _stop) = spawn_extension_reload_watcher(cwd.clone());
        // The detection thread registers its inotify watch asynchronously:
        // settle past the spawn window so the edit lands on a live watch
        // (the same within-window discipline the 019 wiring test uses).
        std::thread::sleep(std::time::Duration::from_millis(300));
        write(&cwd.join("shadow.toml"), "[permissions]\nbash = \"ask\"\n");
        // The coalesced signal lands within the debounce window.
        tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
            .await
            .expect("the config edit signals within the debounce window")
            .expect("the detection channel stays open");
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, true)).await;
        assert!(
            outcome
                .infos
                .iter()
                .any(|line| line.contains("run /reload to apply")),
            "the signal-driven round surfaces the manual-route hint: {:?}",
            outcome.infos
        );
        assert_eq!(
            gate.evaluate("touch marker"),
            before,
            "the auto face never touches the permission model"
        );
    }

    #[tokio::test]
    async fn test_config_change_hook_fires_only_on_applied_swap() {
        // The fire gate is the ACTUAL SWAP (2026-10-02 review fix): the
        // auto face (which never swaps) and a rejected hooks section keep
        // the old runner silent — the event never lies "reloaded".
        let (cwd, _guard) = temp_root();
        let fired = cwd.join("fire-log");
        write(&cwd.join("shadow.toml"), "");
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;

        // AUTO face over a changed hooks section: diff sees it, no swap,
        // NO fire.
        let local = cwd.join(".shadow.local").join("shadow.toml");
        write(
            &local,
            &format!(
                "[hooks.config_change]\ncommand = \"echo applied >> {}\"\n",
                fired.display()
            ),
        );
        let auto =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, true)).await;
        assert_eq!(
            fire_log_lines(&fired),
            0,
            "the auto face never fires config_change: {:?}",
            auto.warnings
        );

        // MANUAL face over the same change: swap → exactly one fire.
        let manual =
            apply_session_reload(face(&agent, &context, &baseline, Some(""), None, false)).await;
        assert_eq!(
            fire_log_lines(&fired),
            1,
            "the manual swap fires once: {:?}",
            manual.warnings
        );

        // Broken TOML after an applied state: the section is rejected, the
        // old runner stays, NO fire.
        write(&local, "not toml at all [[");
        let applied_local_text = manual
            .applied_local_config_text
            .clone()
            .expect("the manual round adopted");
        let broken = apply_session_reload(face(
            &agent,
            &context,
            manual
                .applied_skills
                .as_ref()
                .map_or(&baseline, Vec::as_slice),
            Some(""),
            Some(applied_local_text.as_str()),
            false,
        ))
        .await;
        assert!(
            broken
                .warnings
                .iter()
                .any(|line| line.contains("config re-read failed")),
            "the broken document is reported: {:?}",
            broken.warnings
        );
        assert_eq!(
            fire_log_lines(&fired),
            1,
            "a rejected hooks section never fires"
        );
    }

    #[tokio::test]
    async fn test_reload_untrusted_hint_does_not_reject() {
        // The typed rejection channel (2026-10-02 review fix): the
        // trust-gated skip hint rides its own channel and NEVER reads as
        // a class rejection — an untrusted project's reload stays clean.
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/secret/SKILL.md"), SKILL_V1);
        let (agent, context) = build_session(&cwd);
        let mut untrusted = face(&agent, &context, &[], None, None, false);
        untrusted.project_trusted = false;
        let outcome = apply_session_reload(untrusted).await;
        assert!(
            !outcome
                .warnings
                .iter()
                .any(|line| line.contains("skills reload rejected")),
            "the trust hint is not a rejection: {:?}",
            outcome.warnings
        );
    }

    #[test]
    fn test_reload_unreadable_skill_rejects_class_228() {
        test_reload_unreadable_skill_rejects_class();
    }

    #[tokio::test]
    async fn test_reload_unreadable_skill_rejects_class() {
        // An unreadable candidate (IO failure family) rejects the class
        // through the same TYPED error channel as a parse failure — no
        // display-text matching in the judgment path.
        let (cwd, _guard) = temp_root();
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        // A DIRECTORY named SKILL.md: discovery lists the entry, the read
        // fails on every platform.
        std::fs::create_dir_all(cwd.join(".shadow/skills/gone/SKILL.md"))
            .expect("unreadable fixture creates");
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
    }

    /// Counts the config_change fire log's lines (`echo applied >> log`).
    fn fire_log_lines(log: &Path) -> usize {
        std::fs::read_to_string(log).map_or(0, |body| body.lines().count())
    }

    #[tokio::test]
    async fn test_reload_scans_additional_roots() {
        // Contract 232: the reload scan root set is the session cwd PLUS the
        // additional working directories — a late skill placed in an added
        // tree joins the applied set (the cwd tree stays scanned first).
        const SKILL_LATE: &str =
            "---\nname: late-skill\ndescription: late description\n---\nbody\n";
        let (cwd, _guard) = temp_root();
        let additional = tempfile::tempdir().expect("additional root");
        write(&cwd.join(".shadow/skills/review/SKILL.md"), SKILL_V1);
        write(
            &additional.path().join(".shadow/skills/late/SKILL.md"),
            SKILL_LATE,
        );
        let (agent, context) = build_session(&cwd);
        // The baseline adopts the CWD-ONLY scan first (the assembly shape);
        // the additional root joins the shared slot AFTER, so this reload
        // round sees the late skill as an addition.
        let baseline = adopt_baseline(&agent, &context).await;
        context
            .additional_dirs
            .insert(additional.path().to_path_buf());
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        let applied = outcome.applied_skills.as_ref().expect("the class applies");
        let names: Vec<&str> = applied.iter().map(|skill| skill.name.as_str()).collect();
        assert!(
            names.contains(&"late-skill"),
            "the additional-root skill joins: {names:?}"
        );
        assert!(
            names.contains(&"review-skill"),
            "the cwd tree stays scanned: {names:?}"
        );
    }

    #[tokio::test]
    async fn test_reload_recomposes_additional_instruction_layer() {
        // 2026-10-03 review F-4: the added roots' watcher exists precisely
        // so an edited AGENTS.md reaches the prompt — the apply round
        // re-composes the layer from the CURRENT root trees and a text
        // change joins the rebuild condition (prompt_changed), instead of
        // leaving the slot text frozen at the /add-dir moment.
        const GUIDANCE_V1: &str = "additional guidance v1\n";
        const GUIDANCE_V2: &str = "additional guidance v2\n";
        let (cwd, _guard) = temp_root();
        let additional = tempfile::tempdir().expect("additional root");
        write(&additional.path().join("AGENTS.md"), GUIDANCE_V1);
        let (agent, context) = build_session(&cwd);
        // The /add-dir shape: the join composes the layer over the roots.
        context
            .additional_dirs
            .insert(additional.path().to_path_buf());
        let (layer, warnings) =
            crate::add_dir::compose_additional_layer(&context.additional_dirs.get(), true);
        assert!(warnings.is_empty(), "{warnings:?}");
        context.additional_context.set(layer);
        let baseline = adopt_baseline(&agent, &context).await;
        // The tree edit the watcher detects.
        write(&additional.path().join("AGENTS.md"), GUIDANCE_V2);
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        let recomposed = context.additional_context.get();
        assert!(
            recomposed.contains("additional guidance v2"),
            "the edited guidance reaches the slot: {recomposed:?}"
        );
        assert!(
            !recomposed.contains("v1"),
            "the stale text is gone: {recomposed:?}"
        );
        assert!(
            outcome.prompt_changed,
            "the layer change drives the rebuild: {outcome:?}"
        );
        // An empty root set also CLEARS the layer (the slot's own truth) —
        // never a stale tail after the roots are gone.
        let (empty_layer, _warnings) = crate::add_dir::compose_additional_layer(&[], true);
        context.additional_context.set(empty_layer);
        assert!(context.additional_context.get().is_empty());
    }

    #[tokio::test]
    async fn test_reload_agents_swap_reports_tool_warnings() {
        // NA-2 (2026-10-05 批3c修订): the agents swap re-verifies definition
        // tool names against the final registry — a hot-edited definition
        // naming an unregistered tool warns exactly like it would at boot
        // (AG-3 single source).
        let (cwd, _guard) = temp_root();
        let (agent, context) = build_session(&cwd);
        let baseline = adopt_baseline(&agent, &context).await;
        write(
            &cwd.join(".shadow/agents/bad.md"),
            "---\nname: bad\ndescription: declares a ghost tool\ntools: [nosuchtool]\n---\nbody",
        );
        let outcome =
            apply_session_reload(face(&agent, &context, &baseline, None, None, false)).await;
        assert!(
            outcome
                .warnings
                .iter()
                .any(|warning| warning.contains("bad") && warning.contains("nosuchtool")),
            "the swapped definition's ghost tool is named: {:?}",
            outcome.warnings
        );
        let swapped = context
            .subagent
            .as_ref()
            .expect("the session has a subagent runner")
            .specs_snapshot();
        assert!(
            swapped.iter().any(|spec| spec.name == "bad"),
            "the swap still landed: {swapped:?}"
        );
    }

    // --- Lua rescan (REQ-SHADOW-043-CLI, 2026-10-24) ----------------------
    //
    // Before this, a `/reload` re-registered the SAME boot bindings: the
    // watcher detected a `.shadow/lua/` edit, the allowlist admitted the path,
    // and the reload then applied the change to nothing. These pin the
    // consumer.

    /// A project whose Lua channel is on, with one module registering a
    /// command whose returned text names `label`.
    fn project_with_lua_module(root: &Path, label: &str) {
        write(
            root.join("shadow.toml").as_path(),
            "[lua]\nenabled = true\n\n[flags]\nexperimental_lua = true\n",
        );
        write(
            root.join(".git").join("HEAD").as_path(),
            "ref: refs/heads/main\n",
        );
        write(
            root.join(".shadow")
                .join("lua")
                .join("probe")
                .join("init.lua")
                .as_path(),
            &format!(
                "shadow.register_command(\"probe-cmd\", function(args) return \"{label}\" end)"
            ),
        );
    }

    fn flags_with_lua() -> shadow_flags::FlagState {
        let (state, warnings) = shadow_flags::FlagState::from_overrides_report(vec![(
            "experimental_lua".to_owned(),
            true,
        )]);
        assert!(warnings.is_empty(), "the flag seeds clean: {warnings:?}");
        state
    }

    #[tokio::test]
    async fn test_reload_rescans_lua_commands() {
        let (root, _guard) = temp_root();
        project_with_lua_module(&root, "version-one");
        let config = crate::run::load_config_for_dir(root.clone(), true).expect("config loads");
        let flags = flags_with_lua();

        let first = crate::run::rescan_lua_payloads_for_reload(&flags, Some(&config), &root)
            .await
            .expect("rescan runs");
        assert_eq!(first.commands.len(), 1, "one lua command registers");
        assert_eq!(first.commands[0].name, "probe-cmd");

        write(
            root.join(".shadow")
                .join("lua")
                .join("probe")
                .join("init.lua")
                .as_path(),
            "shadow.register_command(\"probe-cmd\", function(args) return \"version-two\" end)\nshadow.register_command(\"second-cmd\", function(args) return \"extra\" end)",
        );
        let second = crate::run::rescan_lua_payloads_for_reload(&flags, Some(&config), &root)
            .await
            .expect("rescan runs");
        let names: Vec<&str> = second
            .commands
            .iter()
            .map(|binding| binding.name.as_str())
            .collect();
        assert_eq!(
            names,
            vec!["probe-cmd", "second-cmd"],
            "the rescan sees the edited module, not a cached boot snapshot"
        );
    }

    #[tokio::test]
    async fn test_reload_rescan_skips_when_lua_channel_disabled() {
        let (root, _guard) = temp_root();
        write(
            root.join("shadow.toml").as_path(),
            "[lua]\nenabled = false\n\n[flags]\nexperimental_lua = true\n",
        );
        write(
            root.join(".git").join("HEAD").as_path(),
            "ref: refs/heads/main\n",
        );
        write(
            root.join(".shadow")
                .join("lua")
                .join("probe")
                .join("init.lua")
                .as_path(),
            "shadow.register_command(\"probe-cmd\", function(args) return \"x\" end)",
        );
        let config = crate::run::load_config_for_dir(root.clone(), true).expect("config loads");
        let flags = flags_with_lua();
        let load = crate::run::rescan_lua_payloads_for_reload(&flags, Some(&config), &root)
            .await
            .expect("rescan runs");
        assert!(
            load.commands.is_empty(),
            "the disabled channel yields no bindings"
        );
    }

    #[tokio::test]
    async fn test_reload_rescan_skips_without_experimental_flag() {
        let (root, _guard) = temp_root();
        project_with_lua_module(&root, "ignored");
        let config = crate::run::load_config_for_dir(root.clone(), true).expect("config loads");
        let (flags, _warnings) = shadow_flags::FlagState::from_overrides_report(Vec::new());
        let load = crate::run::rescan_lua_payloads_for_reload(&flags, Some(&config), &root)
            .await
            .expect("rescan runs");
        assert!(
            load.commands.is_empty(),
            "a channel with the flag off yields no bindings"
        );
    }
}
