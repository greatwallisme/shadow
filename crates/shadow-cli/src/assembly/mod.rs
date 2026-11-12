//! The session assembly layer (opt-cli §2.1, batch B17).
//!
//! `build_agent` was a 385-line script inside `interactive.rs`: provider,
//! registry, gates, limits and the persistence seed, with its ordering
//! constraints surviving only as comments. It lives here now, and the TUI entry
//! calls it — so the interactive face's assembly has one home instead of
//! sitting in the middle of the render module.
//!
//! THE BODY IS MOVED VERBATIM. Not one statement was reordered, and that is
//! load-bearing rather than cosmetic: the tool registry is an `IndexMap` and
//! the provider's `tools` array is emitted in insertion order (contract 006
//! §7.1, pinned by shadow-core's `schema order follows registration order`),
//! so reordering two registrations would move the cache prefix and burn the
//! steady-state hit rate. `test_flag_flip_preserves_request_bytes` and
//! `pty_e2e` guard the wire bytes; this module doc records why they matter
//! here.
//!
//! The EXTENSION stage (web tools / MCP / LSP / Lua) has ONE home for all four
//! entries: [`extensions::wire_interactive`] and [`extensions::wire_headless`].
//! They are two functions rather than one because the sequences genuinely
//! DIFFER — the interactive face wires LSP before starting the background MCP
//! handshake while the other three await the MCP aggregate first — and folding
//! them together would move three entries' wire bytes. Each body is a
//! transcription of the sequence that entry already had.
//!
//! What stays local to each entry is everything that differs in CONTENT rather
//! than in position: the approval/question gates, `without_file_history`, the
//! additional-dir seed, the persistence faces and each entry's error reporter.

use shadow_core::agent::AgentLoop;
use std::path::PathBuf;
use std::sync::Arc;

use crate::err_out;

pub(crate) mod extensions;

#[derive(Debug, Default)]
pub(crate) struct StartupFace {
    /// The startup face's resolved resume target (`--continue`, `--resume
    /// <id|title>`) — a startup face lives here, not in a tuple slot beside
    /// the face struct (the TuiAssembly grouping rule; 77ec1b2 review F-11).
    pub(crate) resume_id: Option<String>,
    pub(crate) picker_prefill: Option<String>,
    pub(crate) unclean_notice: Option<String>,
    /// REQ-SHADOW-052: another shadow process is active in this project.
    /// The lock itself is acquired in `interactive::run` (the mode comes
    /// from the same config read); the notice rides the startup face so it
    /// reaches the timeline instead of stderr, which the alternate screen
    /// would erase.
    pub(crate) lock_notice: Option<String>,
    /// The session the unclean notice names (2026-10-03 review F-8): the
    /// notice is computed BEFORE the startup sweep runs, and the sweep may
    /// delete the stale candidate — the id lets the notice be reconciled
    /// against reality once the sweep has landed.
    pub(crate) unclean_candidate: Option<String>,
}

/// The interactive session assembly result: everything `build_agent`
/// resolved once for the TUI face, grouped so contracts add a field instead
/// of another tuple slot.
pub(crate) struct TuiAssembly {
    pub(crate) agent: AgentLoop,
    pub(crate) restored: Vec<shadow_protocol::Event>,
    pub(crate) mode: String,
    pub(crate) recaller: Option<std::sync::Arc<shadow_core::memory::MemoryRecaller>>,
    pub(crate) tool_context: std::sync::Arc<shadow_core::ToolContext>,
    pub(crate) stripped_warnings: Vec<String>,
    pub(crate) effort: Option<shadow_provider::EffortLevel>,
    pub(crate) mcp_background: crate::run::McpBackgroundWiring,
    /// Contract 204: the LSP manager when `[lsp]` declared servers — the
    /// session-exit reaping face (every live server shuts down in the one
    /// exit funnel).
    pub(crate) lsp_manager: Option<std::sync::Arc<shadow_lsp::LspRouter>>,
    /// Carried through for the contract-182 display fold: the mode string
    /// already encodes the flag (ask + flag => never), but `display_mode`
    /// consumes the boolean face.
    pub(crate) no_approve: bool,
    /// Contract 192: true when this run CREATED the session (no resume
    /// flag) — only a fresh session earns the post-first-turn auto title.
    pub(crate) fresh_session: bool,
    /// Contract 192: the startup faces (picker pre-open filter + unclean
    /// notice) resolved by `run` before the assembly.
    pub(crate) startup: StartupFace,
    /// Contract 205: the session's effective startup profile — the folded
    /// launch profile for a fresh session, the session HEADER's profile when
    /// resuming. The TUI marker and the command-surface filter read this.
    pub(crate) startup_profile: shadow_protocol::StartupProfile,
    /// REQ-SHADOW-043-CLI: the startup Lua command bindings — the
    /// dispatcher registers them at session start and the `/reload` swap
    /// face re-registers the SAME bindings (the arcs clone).
    pub(crate) lua_commands: Vec<shadow_lua::LuaCommandBinding>,
    /// REQ-SHADOW-043-CLI: the resolved startup Lua hook specs — the
    /// `/reload` hook-runner rebuild rides the SAME specs.
    pub(crate) lua_hooks: Vec<shadow_hooks::HookSpec>,
    /// Contract 221: the session's runtime feature flags (`None` under the
    /// Minimal profile, contract 207) — carried to the loop for the
    /// `/experimental` arm.
    pub(crate) flags: Option<std::sync::Arc<shadow_flags::FlagState>>,
    /// The project-trust gate as resolved by build_agent's ONE config read:
    /// the skill discovery face consumes this instead of re-reading the
    /// config (a second `load_config()` was duplicate I/O, a TOCTOU window
    /// and a masked startup failure — shadow-cli review CLI-9).
    pub(crate) project_trusted: bool,
    /// REQ-SHADOW-056: the baseline repairs the normalizer made (missing
    /// `{{TOOLS}}`, doubled markers, unknown placeholders). They ride the
    /// assembly because the interactive face's notice surface is the TUI
    /// timeline — stderr is gone once the alternate screen is up.
    pub(crate) baseline_warnings: Vec<String>,
}

/// Builds the shared agent loop (same assembly as `run` / `rpc`, contract
/// 048), applying the `--no-approve` override and seeding a resumed session
/// into the agent's conversation — resume is not just a render-side replay, the
/// continuation turn must have memory (contract 052). A fresh session is
/// created so interactive turns persist like `run`. The resumed session's
/// events ride along so the caller renders from the same single read
/// (contract 070). The stripped-security-key warnings ride back too: the
/// alternate screen swallows the pre-session stderr print, so the TUI is
/// the surface that must name a silently ignored key (contract 042).
#[allow(
    clippy::too_many_lines,
    reason = "one session assembly: config, provider, registry wiring, limits and persistence seed read as one linear script (same shape as `run`); splitting it would hide the ordering constraints"
)]
#[expect(
    clippy::too_many_arguments,
    reason = "one session assembly: each parameter is a distinct operator or session input (contract 192/205) and a params struct would only rename the list; the config rides in prechecked since the caller owns the 184-F5 ordering (6f5c037 review F-3)"
)]
pub(crate) async fn build_agent(
    mut startup: StartupFace,
    config: Option<shadow_config::Config>,
    no_approve: bool,
    startup_profile: shadow_protocol::StartupProfile,
    session_id: &mut Option<String>,
    approval_gate: Option<Arc<dyn shadow_core::toolkit::ApprovalGate>>,
    question_gate: Option<Arc<shadow_core::toolkit::ParkQuestionGate>>,
    debug_sink: Option<shadow_provider::DebugSink>,
    system_prompt: Option<String>,
    system_prompt_file: Option<std::path::PathBuf>,
) -> Result<TuiAssembly, String> {
    // The startup face owns the resume target (77ec1b2 review F-11): take
    // it out so the face that rides into the assembly carries only the
    // render-side state.
    let resume = startup.resume_id.take();
    // The config arrives PRECHECKED (contract 184 F5): the caller resolved
    // it before the selection faces, so a broken config surfaced as the
    // config error it is and never reaches this assembly (6f5c037 review
    // F-3). The internal `precheck_hooks` arm is retired — a second load
    // here was the duplicate-I/O shape the entry-owned ordering replaces.
    let stripped_warnings = config
        .as_ref()
        .map(crate::run::stripped_key_warnings)
        .unwrap_or_default();
    let provider = crate::run::build_provider_for_profile(
        None,
        config.as_ref(),
        debug_sink.as_ref().map(std::sync::Arc::clone),
        startup_profile,
    )?;
    let model = provider.model().to_owned();
    // Contract 205/207: the SESSION HEADER's profile is the resume-time
    // single source — every assembly gate below consumes the folded value,
    // the same fold `run` makes before its assembly faces (the full seed
    // stays after the assembly: the lazy-dedup arming order, 205 review
    // F1). A fresh session folds to the launch profile, so the Full path
    // is byte-identical.
    let mut effective_profile = crate::run::effective_startup_profile(
        &crate::run::session_store(),
        resume.as_deref(),
        startup_profile,
    );
    let registry = if effective_profile.is_minimal() {
        shadow_core::builtin::minimal_core_registry()
    } else {
        shadow_core::builtin::builtin_registry()
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // Contract 042 批2修订: the project rules layer respects the trust gate —
    // untrusted `allow` entries strip (tightening-only), reported via the
    // agent-warnings face.
    let project_trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    let (rules, stripped_allows) = crate::load_rules_gated(&cwd, config.as_ref(), project_trusted)?;
    for (file, entry) in &stripped_allows {
        crate::run::report_agent_spec_warnings(&[format!(
            "rules file {file}: allow rule `{entry}` ignored (project is untrusted; only tightening rules load)"
        )]);
    }
    // Contract 164: custom agent definitions bridge into `task` spawn specs
    // before the runtime is wired (same assembly-time discovery as `run`).
    let (custom_specs, agent_warnings) = crate::run::discover_agent_specs_for_profile(
        &cwd,
        crate::run::global_agents_dir(),
        config
            .as_ref()
            .is_some_and(shadow_config::Config::project_trusted),
        effective_profile,
    );
    crate::run::report_agent_spec_warnings(&agent_warnings);
    // One slot for the session: threaded to the sandbox gate AND the tool
    // context (2026-10-03 review F-8 — the compiler forces the sharing).
    let additional_dirs = shadow_core::toolkit::AdditionalDirsSlot::default();
    let sandbox = crate::sandbox_gate(
        config.as_ref(),
        additional_dirs.clone(),
        debug_sink
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(shadow_debug::NullSink)),
    )
    .await?;
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    // Contract-156 resolution rides at the entry point (same failure
    // semantics as `run` / rpc): a web-search config error fails the
    // session build instead of silently degrading to no-web.
    let web_search = crate::run::resolve_web_search(config.as_ref())?;
    // The config-shaped startup gates (contract 139/193 discipline): limits
    // and `[features]` resolved at the entry through the ONE shared gate —
    // a mistyped value is the classified startup error and `gated_context`'s
    // re-arm stays unreachable (the same line run / rpc / serve consume;
    // 77ec1b2 review F-8, comment re-aligned 6f5c037 review F-9).
    crate::run::resolve_startup_config_gates(config.as_ref())?;
    let accepts_images =
        crate::run::resolve_accepts_images(provider.capability(), config.as_ref())?;
    let context = crate::run::gated_context(
        cwd.clone(),
        no_approve,
        mode,
        rules,
        sandbox,
        additional_dirs,
        config.as_ref(),
        web_search,
        accepts_images,
    )
    // REQ-SHADOW-DEBUG: the tool layer shares the session's sink (the inert
    // one when the session emits nothing, so no site needs a branch).
    .with_debug_sink(
        debug_sink
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(shadow_debug::NullSink)),
    );
    // Contract 156/186/203/204/207 and contract 164: the whole extension
    // stage (web tools → LSP route table → LSP context faces → background
    // MCP handshake → Lua) lives in ONE shared home. This face gets its own
    // wire order and consumes both Lua channels (commands wire into the
    // dispatcher, hooks bridge into the runner), so nothing is unconsumed.
    let extensions::InteractiveExtensions {
        wired,
        background: mcp_background,
    } = extensions::wire_interactive(
        registry,
        context,
        &extensions::ExtensionFaces {
            config: config.as_ref(),
            profile: effective_profile,
            cwd: &cwd,
            consumes_lua_commands: true,
        },
    )
    .await?;
    let registry = wired.registry;
    let context = wired.context;
    let lsp_manager = wired.lsp_manager;
    let flags = wired.flags;
    let lua_load = wired.lua_load;
    let mut mcp_background = mcp_background;
    // The dialog approval gate (contract 153): interactive sessions get the
    // ask-suspension path; run/rpc/serve keep the headless default (deny).
    let context = match approval_gate {
        Some(gate) => context.with_approval(gate),
        None => context,
    };
    // The question gate (contract 189): the same injection-point shape —
    // interactive sessions park AskUserQuestion on the dialog gate.
    let context = match question_gate.as_ref() {
        Some(gate) => {
            context.with_question(Arc::clone(gate) as Arc<dyn shadow_core::toolkit::QuestionGate>)
        }
        None => context,
    };
    let limits = shadow_config::resolve_session_limits(
        provider.capability().context_window,
        config.as_ref(),
    )?;
    // Contract 188: the subagent gate/depth resolve with the same
    // fail-startup discipline as every other limit — a mistyped key never
    // silently falls back. `?` like the sibling resolution above (review
    // fix 188-F9: the hand-rolled arm printed the message a second time
    // through the caller's own error face).
    let agents = shadow_config::resolve_agent_settings(config.as_ref())?;
    let boundary = crate::run::child_boundary_from(&limits);
    let context = Arc::new(context);
    // Agents audit AG-3, the interactive face: with no MCP wiring pending
    // this registry IS the final one — verify now. With servers pending,
    // the handshake tools are NOT in the registry yet and a startup-time
    // check would false-positive every declared MCP tool, so the check
    // defers to the wiring landing arm (contract 186 split face) via the
    // specs the handle carries.
    if mcp_background.servers.is_empty() {
        crate::run::report_agent_tool_warnings(&custom_specs, &registry);
    } else {
        mcp_background.agent_specs.clone_from(&custom_specs);
    }
    // Contract 200: the resolved `[compaction]` collapse settings ride the
    // SAME assembly pass (invalid keys fail the session build loudly) — the
    // params bundle carries them into the loop atomically with the face.
    let collapse = shadow_config::collapse_settings_from_config(config.as_ref())?;
    let (mut agent, wired_context) = shadow_core::subagent::wire_runtime_capabilities_tuned(
        shadow_core::subagent::TunedAssemblyParams {
            provider: Arc::clone(&provider),
            registry: Arc::clone(&registry),
            context: &context,
            boundary,
            custom_specs,
            agents,
            collapse,
        },
    );
    // The session's one debug sink (REQ-SHADOW-DEBUG): the provider already
    // holds it; the loop takes it here so every core surface (memory arms,
    // turn loop, tool dispatch) emits into the same file and fan-out.
    if let Some(sink) = debug_sink {
        agent = agent.with_debug_sink(sink);
    }
    // The minimum-window gate rides the shared funnel (shadow-144 revision
    // 2026-09-26 review fix F1): below the floor the auto-compaction
    // threshold lands at zero — startup fails loud, never a silently
    // degenerate session.
    agent = crate::run::apply_session_limits(agent, &limits).map_err(|e| e.to_string())?;
    // The startup-configured effort reaches the identity faces (REQ-SHADOW-042-CORE):
    // provider, latch and the shared cell fill together, so Bash and hook
    // children export the level the session actually runs.
    crate::run::apply_startup_effort(&agent, config.as_ref())?;
    // Contract 163: the lifecycle-hook channel rides the shared assembly;
    // the wired context feeds the agent-hook bridge (163 review fix F2).
    // REQ-SHADOW-043-CLI: the Lua hook bindings resolve into registry specs
    // here (unknown event names warn loudly and never enter the registry);
    // the commands ride the assembly out to the dispatcher face.
    let (lua_hook_specs, lua_hook_warnings) = crate::run::lua_hook_specs(&lua_load);
    for warning in &lua_hook_warnings {
        crate::err_out(format!("shadow: warning: lua hook: {warning}"));
    }
    crate::run::apply_hooks_for_profile(
        &mut agent,
        &wired_context,
        config.as_ref(),
        effective_profile,
        true,
        &lua_hook_specs,
    )?;
    // Contract 160: resolve the memory store and typed settings once (invalid
    // `[memory]` keys fail the session build — the classified startup error,
    // never a silent default), render the index layer into the composed
    // prompt, and build the turn-end recaller over the SAME store with the
    // SAME resolution. Contract 207: under Minimal the whole pipeline is
    // the `(None, _)` disabled semantics — no store, no resolver, no
    // recaller, zero extraction / dream / recall events.
    // REQ-SHADOW-056: freeze the operator baseline into the session's shared
    // slot before the first composition, so this session's prompt, every
    // rebuild and every task child run one identity. The repairs are carried
    // out on the assembly (the TUI is the notice surface: stderr is invisible
    // once the alternate screen is up).
    let custom_baseline = match crate::run::resolve_custom_baseline(
        system_prompt.as_deref(),
        system_prompt_file.as_deref(),
        config.as_ref(),
    ) {
        Ok(resolved) => resolved,
        Err(e) => return Err(e),
    };
    if let Some(text) = &custom_baseline.text {
        let _frozen_first = agent.tool_context().set_custom_baseline(text.clone());
    }
    let baseline_warnings = custom_baseline.warnings;
    let (memory_store, memory_settings, prompt_layers) =
        crate::run::apply_memory_instructions_for_profile(
            &mut agent,
            config.as_ref(),
            effective_profile,
        )?;
    // The frozen `<project-context>` layer also rides the extraction prompt
    // as the do-not-re-extract checklist (2026-10-14) — cloned BEFORE the
    // layers snapshot moves into the wiring arm below.
    let instructions_context = prompt_layers.project_context.clone();
    // Contract 186: the wiring arm's prompt rebuild composes over THIS
    // snapshot (the exact strings the freeze just used) — only the tool
    // listing moves when the background MCP lands.
    mcp_background.layers = Some(prompt_layers);
    let recaller = memory_store.zip(memory_settings).map(|(store, settings)| {
        // Contract 224 (review F-3): the Arc wrap is the SHARED face — the
        // per-turn injection closure clones this handle to arm the 160
        // prose gate at the consumption point (same pattern serve/rpc
        // already hold).
        std::sync::Arc::new(
            shadow_core::memory::MemoryRecaller::new(
                store,
                settings,
                provider,
                &agent,
                registry,
                boundary,
                instructions_context,
            )
            // Contract 160 (2026-09-23 revision): the interactive face runs
            // both automatic arms by default — run / rpc / serve need
            // auto_extract_noninteractive.
            .with_interactive(true),
        )
    });
    // Contract 160 (2026-11-03 revision): the recall port rides the loop's
    // tool context, which is what makes the turn loop take a settled
    // selection at its next request head. Memory off (or Minimal) leaves it
    // uninstalled — zero reads, zero injections, no per-request branch.
    if let Some(recaller) = recaller.as_ref() {
        let installed = agent.set_recall_source(std::sync::Arc::clone(recaller) as _);
        debug_assert!(
            installed,
            "assembly installs the recall port before the loop shares its context"
        );
    }
    // The resume seed runs AFTER the prompt assembly armed the
    // lazy-instruction tracker (205 review F1): seed_lazy_injected_from_events
    // re-enters injected paths into the dedup set, which only exists once the
    // assembly above armed it. The session header remains the profile's
    // resume-time single source — the marker folds to the seeded header
    // (the same value the assembly gates above already consumed).
    let mut restored_events: Vec<shadow_protocol::Event> = Vec::new();
    if let Some(id) = resume.as_deref() {
        let loaded = crate::run::seed_from_session(&mut agent, id)?;
        agent.set_turn_counter(loaded.last_turn);
        // Seed the compaction counter from the same loaded stream: a
        // continued session must never reuse a `compact-N` id a previous run
        // recorded (contract 117).
        agent.set_compact_counter(shadow_core::compaction::last_compact_index(&loaded.events));
        effective_profile = loaded.startup_profile;
        restored_events = loaded.events;
        *session_id = Some(id.to_owned());
        // Contract 110: the resumed session's file state and summary path
        // feed the auto-compaction round.
        let summary_path = crate::run::session_summary_path_for(id);
        agent.set_compaction_inputs(
            shadow_core::compaction::file_state_from_events(&restored_events),
            summary_path.exists().then_some(summary_path),
        );
        // Contract 174 revision: the identity cell follows the resolution
        // (the shared assembly cloned this Arc — one cell, every view sees
        // the current id).
        context.set_session_id(session_id.clone());
    }
    // Contract 174 revision (2026-09-24): the reminder switch and the
    // 30-day retention sweep ride the shared assembly helper. The
    // session-identity cell is set per-branch AFTER the id resolves.
    crate::run::apply_task_store_assembly(&mut agent, config.as_ref(), &cwd).await;
    let project_trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    if resume.is_some() {
        Ok(TuiAssembly {
            agent,
            restored: restored_events,
            mode: mode.to_owned(),
            recaller,
            tool_context: context,
            stripped_warnings,
            effort: crate::run::resolve_effort(config.as_ref())?,
            mcp_background,
            lsp_manager,
            no_approve,
            fresh_session: false,
            startup,
            startup_profile: effective_profile,
            flags,
            project_trusted,
            lua_commands: lua_load.commands.clone(),
            lua_hooks: lua_hook_specs.clone(),
            baseline_warnings,
        })
    } else {
        let store = crate::run::session_store();
        match store.create(&model, startup_profile) {
            Ok(ref id) => {
                *session_id = Some(id.clone());
                // Contract 174 revision: identity cell follows the fresh
                // session creation.
                context.set_session_id(Some(id.clone()));
            }
            Err(e) => {
                err_out(format!(
                    "shadow: warning: session create failed (running without persistence): {e}"
                ));
            }
        }
        Ok(TuiAssembly {
            agent,
            restored: Vec::new(),
            mode: mode.to_owned(),
            recaller,
            tool_context: context,
            stripped_warnings,
            effort: crate::run::resolve_effort(config.as_ref())?,
            mcp_background,
            lsp_manager,
            no_approve,
            // The fresh-session face (contract 192): this branch IS the
            // fresh-session path — build_agent's resume arm is above.
            fresh_session: true,
            startup,
            startup_profile,
            flags,
            project_trusted,
            lua_commands: lua_load.commands.clone(),
            lua_hooks: lua_hook_specs.clone(),
            baseline_warnings,
        })
    }
}
