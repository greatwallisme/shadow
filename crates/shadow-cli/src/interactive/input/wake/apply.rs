//! The wake handlers (opt-cli §2.4, batch B18).
//!
//! Three arms did real work on wake and moved here whole: the contract-228
//! auto-reload apply, the contract-186 MCP wiring landing, and the
//! contract-223 rewake/delegation drain chain. The bodies are the original
//! bodies VERBATIM — only the enclosing indent and the two `continue`
//! statements differ (a handler returns [`Wake::Reenter`] instead, and the
//! caller's loop head does the same thing `continue` did).
//!
//! The remaining seven arms are dispositions, not work: they are dispatched by
//! [`land`] without leaving this module's caller.

use super::super::super::{
    DrawDecision, IdePillHandles, IdleWake, RouteOutcome, TurnDrive, WakeKind,
    delegation_completion_body, delegation_wake_admits, drive_turn, idle_approval_wake,
    log_rewake_events, rebuild_completion_sources, record_drained_submission,
    register_mcp_prompt_commands, render_policy, rewake_bodies_from, submit_route,
    swap_command_table, sync_question_dialog, toolset_changed_notices,
};
use super::{KeyCtx, Wake};

/// Applies one wake's non-key effects.
pub(in crate::interactive) async fn land(
    ctx: &mut KeyCtx<'_>,
    idle: IdleWake,
) -> std::io::Result<Wake> {
    match idle {
        // The head-of-loop draw renders every state these arms applied
        // in the select itself. `BranchTick` belongs here for the same
        // reason: the loop head's `refresh_stats` is what re-reads the
        // repository HEAD (contract 230 revision). `IdeChanged` likewise:
        // `sync_frame` re-reads the selection cache at the loop head
        // (REQ-SHADOW-049-STATUS), so the arm only has to re-enter.
        IdleWake::Debounce
        | IdleWake::BandTick
        | IdleWake::BranchTick
        | IdleWake::IdeChanged
        | IdleWake::Memory
        | IdleWake::DiagAlert => Ok(Wake::Reenter),
        IdleWake::Approval => {
            // Queue revision (2026-10-23) — the D2 fix. The decision itself
            // lives in `idle_approval_wake` so it is reachable from a test:
            // the defect was invisible precisely because the arm was inline
            // in a 16k-line loop.
            idle_approval_wake(ctx.approval_gate, ctx.model);
            Ok(Wake::Reenter)
        }
        IdleWake::Question => {
            // The question twin, same revision: render the front question
            // instead of dropping the signal. A dead parker's entry is pruned
            // by the gate, so this cannot resurrect a stale dialog.
            sync_question_dialog(ctx.question_gate, ctx.model);
            Ok(Wake::Reenter)
        }
        IdleWake::AutoReload => auto_reload(ctx).await,
        IdleWake::McpWiring(joined) => Ok(mcp_wiring(ctx, joined)),
        IdleWake::Rewake => rewake(ctx).await,
        IdleWake::Event(recv) => match recv {
            Ok(Some(event)) => {
                *ctx.last_key_at = std::time::Instant::now();
                Ok(Wake::Event(event))
            }
            // The reader thread ended: exit the loop.
            Ok(None) => Ok(Wake::Exit),
            // Timeout: disarm the exit confirmation and keep waiting.
            Err(_) => {
                ctx.router.exit_pending = false;
                Ok(Wake::Reenter)
            }
        },
    }
}

/// Contract 228: the watcher detected a skills / agents change.
///
/// The RESTRICTED auto-apply runs inline (idle only, the same `&mut agent`
/// discipline as the wiring arm): the non-privileged classes only — the
/// security gate keeps permission / settings / hooks / commands manual-only,
/// so an external file edit can never silently widen the session. Every line
/// lands as a timeline notice; a requires-restart key change surfaces the
/// `/reload` hint.
async fn auto_reload(ctx: &mut KeyCtx<'_>) -> std::io::Result<Wake> {
    // Reborrows, not a destructuring `let`: every bag field is already a
    // reference, so a pattern binding would hand each name one `&mut` too
    // many and the moved bodies would stop compiling. One reborrow per field
    // keeps the original types (what those bodies were written against).
    let agent = &mut *ctx.agent;
    let model = &mut *ctx.model;
    let tool_context = ctx.tool_context;
    let mcp_background = &mut *ctx.mcp_background;
    let skills = &mut *ctx.skills;
    let config_text = &mut *ctx.config_text;
    let local_config_text = &mut *ctx.local_config_text;
    let hinted_config_text = &mut *ctx.hinted_config_text;
    let lua_hooks = &ctx.lua_hooks;
    let runtime_mode = &*ctx.runtime_mode;
    let no_approve = ctx.no_approve;
    let project_trusted = ctx.project_trusted;
    // Contract 228: the watcher detected a skills / agents
    // change. The RESTRICTED auto-apply runs inline (idle only,
    // the same `&mut agent` discipline as the wiring arm): the
    // non-privileged classes only — the security gate keeps
    // permission / settings / hooks / commands manual-only, so
    // an external file edit can never silently widen the
    // session. Every line lands as a timeline notice; a
    // requires-restart key change surfaces the /reload hint.
    let face = crate::reload::ReloadFace {
        agent,
        tool_context,
        final_registry: mcp_background
            .outcomes
            .is_none()
            .then(|| agent.registry().as_ref()),
        layers: mcp_background.layers.clone(),
        baseline_skills: &*skills,
        config_text: config_text.as_deref(),
        local_config_text: local_config_text.as_deref(),
        hinted_config_text: hinted_config_text.as_deref(),
        no_approve,
        runtime_mode: *runtime_mode,
        profile: model.startup_profile,
        project_trusted,
        global_skills_dir: crate::completion::global_skills_dir(),
        global_agents_dir: crate::run::global_agents_dir(),
        // Commands are a manual-only class (the 228 security
        // gate): the auto face carries the empty seam.
        global_commands_dir: None,
        reserved_command_names: Vec::new(),
        lua_hooks: (*lua_hooks).clone(),
        // The auto face never rescans Lua (an executable class
        // stays on the operator's explicit /reload), so it needs
        // no flag latch.
        flags: None,
        commands_baseline: Vec::new(),
        auto: true,
    };
    let outcome = crate::reload::apply_session_reload(face).await;
    for line in outcome.warnings {
        model.warn_notice(line);
    }
    for line in outcome.infos {
        model.info_notice(line);
    }
    // Contract 229 review fix: the patched layers adopt into the
    // live snapshot — the auto face's skills/agents swap must be
    // visible to later /cd and MCP-late-wiring rebuilds.
    if let Some(layers) = outcome.applied_layers {
        mcp_background.layers = Some(layers);
    }
    // The baseline advances ONLY with an applied class
    // (contract 228): a rejected round keeps the previous
    // definitions, so the next detection must still diff
    // against them. The auto face also CONSUMES config drift
    // observations (hint-once-per-edit, 2026-10-02 review fix).
    if let Some(applied) = outcome.applied_skills {
        *skills = applied;
    }
    if let Some(text) = outcome.applied_config_text {
        *config_text = Some(text);
    }
    if let Some(text) = outcome.applied_local_config_text {
        *local_config_text = Some(text);
    }
    if let Some(text) = outcome.hinted_config_text {
        *hinted_config_text = Some(text);
    }
    // Applied in the wake arm; the head-of-loop draw renders
    // the new state (the same re-entry the Memory arm takes).
    Ok(Wake::Reenter)
}

/// Contract 186: the background handshakes are ready.
///
/// The registration, the prompt rebuild and the timeline notices all happen
/// HERE, inside the loop (the registry write and the `&mut agent` both belong
/// to the loop side). The outcome arrived through the select's arm future;
/// the handle slot is already cleared so it can never be polled again.
fn mcp_wiring(ctx: &mut KeyCtx<'_>, joined: Option<Vec<shadow_mcp::HandshakeOutcome>>) -> Wake {
    let agent = &mut *ctx.agent;
    let model = &mut *ctx.model;
    let store = ctx.store;
    let session_id = &mut *ctx.session_id;
    let dispatcher = &mut *ctx.dispatcher;
    let command_profile = ctx.command_profile;
    let sources = &mut *ctx.sources;
    let skills = &mut *ctx.skills;
    let mcp_background = &mut *ctx.mcp_background;
    let mcp_reports = &mut *ctx.mcp_reports;
    let mcp_failed = &mut *ctx.mcp_failed;
    let mcp_face = &mut *ctx.mcp_face;
    // Contract 186: the background handshakes are ready. The
    // registration, the prompt rebuild and the timeline notices
    // all happen HERE, inside the loop (the registry write and
    // the `&mut agent` both belong to the loop side). The
    // outcome arrived through the arm future above; the handle
    // slot is already cleared so it can never be polled again.
    let outcomes = joined.unwrap_or_default();
    let (reports, failed, wiring_warnings, face) = crate::run::land_mcp_wiring_with_face(
        agent.registry(),
        &mcp_background.servers,
        outcomes,
        &mcp_background.reserved,
        crate::run::McpWarningsFace::Timeline,
        mcp_background.t0_hub.as_ref(),
    );
    *mcp_reports = reports;
    *mcp_failed = failed;
    // Contract 226: each advertised prompt registers as a slash
    // command (the CC `mcp__<server>__<prompt>` spelling), and
    // the completion sources rebuild so the menu lists them —
    // the menu snapshot predates the landing, and a prompt
    // invisible to completion is unreachable in practice.
    *mcp_face = face;
    let skipped_prompts = register_mcp_prompt_commands(dispatcher, &mcp_face.prompts);
    for name in &skipped_prompts {
        // First registration wins (2026-10-01 review fix): a
        // colliding name is a notice, never a silent overwrite.
        model.warn_notice(format!(
            "mcp prompt command `{name}` collides with an existing command; skipped"
        ));
    }
    if !mcp_face.prompts.is_empty() {
        *sources = rebuild_completion_sources(dispatcher, command_profile, skills);
    }
    // Wiring warnings land on the timeline (contract 186
    // revision): a raw stderr write inside the alternate screen
    // corrupts the ratatui grid offset, so the 077 collision
    // skips and per-server failure details ride the notice
    // channel like every other in-session diagnostic.
    for warning in &wiring_warnings {
        model.warn_notice(format!(
            "mcp {}: {} ({})",
            warning.server, warning.kind, warning.message
        ));
    }
    // Agents audit AG-3, the deferred face: the registry is
    // final NOW (the handshake tools just landed) — the
    // definition tool-name verification runs here and rides the
    // same timeline face as the wiring warnings above (never a
    // raw stderr write inside the alternate screen).
    // S6 (2026-10-06 收口评审): the audit reads the LIVE spec
    // set — boot's `mcp_background.agent_specs` goes stale the
    // moment a reload swaps definitions, and the deferred NA-2
    // check would then audit a snapshot that missed the swap.
    let live_specs = agent.tool_context().subagent().map_or_else(
        || mcp_background.agent_specs.clone(),
        |runner| runner.specs_snapshot(),
    );
    for warning in crate::run::agent_tool_warnings(&live_specs, agent.registry()) {
        model.warn_notice(warning);
    }
    // Catalog-cache hits were on the wire since T0 (reserved
    // slots now connected) — no notice, the prefix never moved.
    // Catalog-MISS servers are genuinely new to the table.
    let reserved_names: std::collections::HashSet<String> =
        mcp_background.reserved_names().into_iter().collect();
    for report in mcp_reports
        .iter()
        .filter(|r| !reserved_names.contains(&r.name))
    {
        model.warn_notice(format!(
            "mcp {} ready ({} tools)",
            report.name,
            report.tools.len()
        ));
    }
    for name in mcp_failed.iter() {
        model.warn_notice(format!("mcp {name} failed"));
    }
    // Contract 012 事件流 (review finding MC-4): the same
    // failures ride the session stream through the same mapping
    // face the run entry uses (one single source, never a second
    // mapping) — visible to audit and a later resume.
    if let (Some(store), Some(sid)) = (store.as_ref(), session_id.as_ref()) {
        crate::run::append_wiring_error_events(store, sid, &wiring_warnings);
    }
    // Only a GENUINE registration (a catalog-miss server whose
    // tools just landed) — or a verification correction (a
    // catalog-hit server whose toolset changed, MC-2) — moves
    // the wire table: an all-hit landing with agreement
    // re-connected reserved slots in place — the prefix bytes
    // are unchanged, so the schema memo stays valid and the
    // rebuild is skipped (contract 186 zero-rebuild face).
    let toolset_changed_reports: Vec<&shadow_mcp::McpServerReport> = mcp_reports
        .iter()
        .filter(|report| report.toolset_changed)
        .collect();
    let landed_new_tools = mcp_reports
        .iter()
        .any(|report| !reserved_names.contains(&report.name))
        || !toolset_changed_reports.is_empty();
    if landed_new_tools {
        // The assembly snapshot must exist by now (build_agent
        // fills it before the loop starts); a missing snapshot
        // degrades to a notice instead of panicking the
        // session (contract 186 revision).
        if let Some(layers) = mcp_background.layers.clone() {
            let rebuilt = crate::run::rebuild_prompt_for_late_toolset(agent, &layers);
            agent.toolset_changed_rebuild(rebuilt);
            // Post-handshake verification corrections (contract
            // 186 revision, review finding MC-2): a catalog hit
            // whose fresh tools/list disagreed with the cached
            // table dropped its stale reserved slots and
            // re-registered — the operator is told the toolset
            // moved, never silently corrected. The notice fires
            // ONLY where the rebuild actually happened (review
            // fix): the defensive deferred arm above already
            // says "rebuild skipped", and pairing it with
            // "table rebuilt" would contradict itself while the
            // stale table stayed.
            for notice in toolset_changed_notices(mcp_reports.iter()) {
                model.warn_notice(notice);
            }
        } else {
            model.warn_notice(
                "mcp wiring landed before prompt assembly; rebuild skipped".to_owned(),
            );
        }
    }
    // This deferred arm does not rebuild the completion menu
    // (contract 183 revision): the wiring landed BEFORE the
    // prompt face existed, so there is nothing new to list —
    // the JoinHandle landing arm owns the post-landing rebuild
    // (contract 226: the menu carries the mcp prompt commands).
    Wake::Reenter
}

/// Contract 223 + REQ-SHADOW-041: the idle rewake drain.
///
/// Two wake sources share one submission path (2026-10-19):
/// - a background HOOK completed; its blocking notices become turns;
/// - a detached `task` child finished; its product becomes a turn so the model
///   reads it without waiting for the operator's next keystroke.
///
/// The persistence and rendering faces differ; the history/route/queue
/// sequence does not, so the drain pools both into one body list.
#[allow(
    clippy::too_many_lines,
    reason = "the rewake drain chain: body drain, cap gate, route, then the 223 queue hand-back — one sequence whose contract comments explain each step"
)]
async fn rewake(ctx: &mut KeyCtx<'_>) -> std::io::Result<Wake> {
    let agent = &mut *ctx.agent;
    let model = &mut *ctx.model;
    let terminal = &mut *ctx.terminal;
    let renderer = ctx.renderer;
    let store = ctx.store;
    let session_id = &mut *ctx.session_id;
    let runtime_effort = &mut *ctx.runtime_effort;
    let runtime_mode = &mut *ctx.runtime_mode;
    let prompt = &mut *ctx.prompt;
    let router = &mut *ctx.router;
    let exec_counter = &mut *ctx.exec_counter;
    let rx = &mut *ctx.rx;
    let shutdown_rx = ctx.shutdown_rx.clone();
    let tool_context = ctx.tool_context;
    let recaller = ctx.recaller;
    let recaller_shared = ctx.recaller_shared.clone();
    let memory_arms = ctx.memory_arms;
    let memory_tx = ctx.memory_tx.clone();
    let dream = &mut *ctx.dream;
    let dispatcher = &mut *ctx.dispatcher;
    let flags = ctx.flags;
    let command_profile = ctx.command_profile;
    let sources = &mut *ctx.sources;
    let mcp_background = &mut *ctx.mcp_background;
    let mcp_reports = &mut *ctx.mcp_reports;
    let mcp_failed = &mut *ctx.mcp_failed;
    let mcp_face = &mut *ctx.mcp_face;
    let resume_all = &mut *ctx.resume_all;
    let rename_target = &mut *ctx.rename_target;
    let rewind_checkpoints = &mut *ctx.rewind_checkpoints;
    let skills = &mut *ctx.skills;
    let config_text = &mut *ctx.config_text;
    let local_config_text = &mut *ctx.local_config_text;
    let hinted_config_text = &mut *ctx.hinted_config_text;
    let lua_commands = &mut *ctx.lua_commands;
    let lua_hooks = &mut *ctx.lua_hooks;
    let commands_baseline = &mut *ctx.commands_baseline;
    let no_approve = ctx.no_approve;
    let project_trusted = ctx.project_trusted;
    let approval_gate = ctx.approval_gate;
    let question_gate = ctx.question_gate;
    let notify_rx = &mut *ctx.notify_rx;
    let question_rx = &mut *ctx.question_rx;
    let cancel = ctx.cancel;
    let debug = ctx.debug;
    let title_pending = &mut *ctx.title_pending;
    let rewake_chain = ctx.rewake_chain;
    let diag = &ctx.diag;
    let diag_alert_rx = &mut *ctx.diag_alert_rx;
    let reload_signal_rx = &mut *ctx.reload_signal_rx;
    let reload_watcher_stop = &mut *ctx.reload_watcher_stop;
    let additional_signal_tx = ctx.additional_signal_tx.clone();
    let additional_watcher_stops = &mut *ctx.additional_watcher_stops;
    let branch = ctx.branch;
    let ide_client = &mut *ctx.ide_client;
    let ide_cache = ctx.ide_cache;
    let history = ctx.history;
    let history_nav = &mut *ctx.history_nav;
    let history_entries_session = &mut *ctx.history_entries_session;
    // Two wake sources share one submission path (2026-10-19):
    // - Rewake (REQ-SHADOW-041): a background HOOK completed; its
    //   blocking notices become turns.
    // - A detached `task` child finished; its product becomes a
    //   turn so the model reads it without waiting for the
    //   operator's next keystroke.
    // The persistence and rendering faces differ; the
    // history/route/queue sequence does not, so the drain below
    // pools both into one body list.
    // REQ-SHADOW-041: the drain face persists EVERY completion as
    // a `hook_rewake` event and renders it; the first blocking
    // body takes the user submission path VERBATIM (history +
    // submit_route + the 223 chain), the rest queue behind it.
    // The chain cap is the drain helper's count — past it the
    // completion stays event-only with the named diagnostic.
    let notices = agent.take_rewake_notices();
    if !notices.is_empty() {
        log_rewake_events(
            agent,
            model,
            store.as_ref(),
            session_id.as_deref(),
            &notices,
        );
    }
    let mut warn = |line: String| model.warn_notice(line);
    let mut bodies = rewake_bodies_from(&notices, rewake_chain.as_ref(), &mut warn);
    // Delegation completions share the chain cap (2026-10-20
    // review, finding 15): every background-driven turn must
    // count, or a model re-dispatching a detached child each
    // follow-up turn self-sustains an unattended chain the hook
    // guard never saw. Unlike the ephemeral hook notices the
    // completions live in the runner's persistent queue, so at
    // the cap the lossless move is to NOT drain: the results wait
    // for the submit arm below, which delivers them the moment
    // the operator speaks (that arm also resets the counter).
    if let Some(runner) = agent.tool_context().subagent() {
        let queued = runner.queued_completions();
        if delegation_wake_admits(queued, rewake_chain.as_ref(), &mut warn) {
            let completions = runner.take_completions();
            // Per-body parity with the hook half: the admitted
            // batch counts in full, so the cap stops the NEXT
            // unattended wake. A completion landing between the
            // peek and the take rides this wake — bounded by one
            // batch, exact on the counter.
            let taken = u32::try_from(completions.len()).unwrap_or(u32::MAX);
            rewake_chain.fetch_add(taken, std::sync::atomic::Ordering::Relaxed);
            bodies.extend(completions.iter().map(delegation_completion_body));
        }
    }
    if bodies.is_empty() {
        // A spurious wake (the drains are authoritative).
        return Ok(Wake::Reenter);
    }
    for extra in bodies.iter().skip(1) {
        // Every body on this arm is a HARNESS fact (a hook
        // rewake notice or a delegation completion): it queues
        // as harness origin, so the preview, the interrupt
        // restore and prompt history all skip it.
        if !model.queued.push_harness(extra.clone()) {
            model.warn_notice(
                "background completion dropped: the queued-input queue is full".to_owned(),
            );
        }
    }
    let Some(first) = bodies.into_iter().next() else {
        return Ok(Wake::Reenter);
    };
    // The submission sequence, single-source with the submit
    // arm above: route, then the 223 chain — a driven turn
    // hands its queued head back through the same route. The
    // 196 history record is deliberately ABSENT here: a
    // blocking rewake/completion body is a harness fact
    // (REQ-SHADOW-041's "来源标注 harness"), and recording it
    // as an accepted submission put multi-KB reminder blocks
    // into history.jsonl, from where Up recalled them into the
    // input bar as if the operator had typed them (the
    // 2026-10-22 user report).
    let mut pending = Some(shadow_core::toolkit::QueuedPrompt {
        text: first,
        origin: shadow_core::toolkit::QueuedOrigin::Harness,
    });
    'rewake: while let Some(entry) = pending.take() {
        let line = entry.text.clone();
        // A queued OPERATOR line can also reach this chain (the
        // queue's next head after a handled command). It IS an
        // accepted submission — record it like the idle Enter
        // arm; a harness body records nothing (above).
        record_drained_submission(
            history.as_ref(),
            session_id.as_deref(),
            &entry,
            history_nav,
            history_entries_session,
        );
        // The queue shrank: one Input frame repaints the preview
        // count before the next turn occupies the loop (176) —
        // the same parity the 223 chain applies to its own pops.
        if render_policy(WakeKind::Input) == DrawDecision::DrawNow {
            terminal.draw(|frame| renderer.draw(frame, model))?;
        }
        let outcome = submit_route(
            &line,
            agent,
            model,
            terminal,
            renderer,
            store.as_ref(),
            session_id,
            runtime_effort,
            prompt,
            router,
            exec_counter,
            rx,
            shutdown_rx.clone(),
            tool_context,
            recaller,
            dream,
            memory_tx.as_ref(),
            dispatcher,
            flags,
            command_profile,
            sources,
            mcp_background,
            mcp_reports,
            mcp_failed,
            mcp_face,
            resume_all,
            rename_target,
            rewind_checkpoints,
            skills,
            config_text,
            local_config_text,
            hinted_config_text,
            no_approve,
            project_trusted,
            &*lua_hooks,
            commands_baseline,
            runtime_mode,
            reload_signal_rx,
            reload_watcher_stop,
            additional_signal_tx.as_ref(),
            additional_watcher_stops,
            !model.startup_profile.is_minimal(),
            branch,
            ide_client,
            ide_cache,
        )
        .await;
        match outcome {
            RouteOutcome::Exit => {
                // The 2026-10-15 review: an Exit outcome is a
                // stop face too — the running pass is asked to
                // settle before the funnel runs. Best-effort:
                // the marker ends it at its next round boundary;
                // a pass still mid-round at teardown is dropped,
                // its lock released through the Drop guard.
                if let Some(bg) = dream.as_ref() {
                    bg.stop.store(true, std::sync::atomic::Ordering::Relaxed);
                }
                return Ok(Wake::Exit);
            }
            RouteOutcome::Reloaded(rescanned) => {
                {
                    // REQ-SHADOW-043-CLI (2026-10-24): a manual /reload re-scanned
                    // `.shadow/lua/`, so an edited script finally reaches the command
                    // table and the hook runner. `None` keeps the boot bindings (auto
                    // face, disabled channel, or a broken script already warned).
                    if let Some(fresh) = rescanned {
                        {
                            *lua_commands = fresh.commands;
                            *lua_hooks = fresh.hooks;
                        }
                    }
                    *commands_baseline = swap_command_table(
                        dispatcher,
                        &agent.tool_context().cwd().get(),
                        project_trusted,
                        lua_commands,
                        skills,
                        command_profile,
                        model,
                        sources,
                        crate::run::global_commands_dir().as_deref(),
                    );
                }
            }
            RouteOutcome::Handled => match model.queued.pop_first() {
                Some(next) => pending = Some(next),
                None => break 'rewake,
            },
            RouteOutcome::Turn(effective) => {
                match drive_turn(
                    &effective,
                    "",
                    "",
                    entry.origin,
                    agent,
                    model,
                    terminal,
                    renderer,
                    store.as_ref(),
                    session_id.as_deref(),
                    branch,
                    approval_gate,
                    notify_rx,
                    question_gate,
                    question_rx,
                    tool_context,
                    recaller_shared.clone(),
                    memory_arms,
                    history.as_ref(),
                    rx,
                    shutdown_rx.clone(),
                    cancel,
                    router,
                    prompt,
                    history_nav,
                    debug,
                    title_pending,
                    rewake_chain,
                    diag.as_ref(),
                    diag_alert_rx,
                    IdePillHandles {
                        cache: ctx.ide_cache,
                        dismissed: ctx.ide_pill_dismissed,
                    },
                )
                .await
                {
                    TurnDrive::Exit => return Ok(Wake::Exit),
                    TurnDrive::Handled => break 'rewake,
                    TurnDrive::Queued(next) => pending = Some(next),
                }
            }
            RouteOutcome::TurnWithDisplay {
                model_text,
                display_text,
                ide_summary,
            } => {
                match drive_turn(
                    &model_text,
                    &display_text,
                    &ide_summary,
                    entry.origin,
                    agent,
                    model,
                    terminal,
                    renderer,
                    store.as_ref(),
                    session_id.as_deref(),
                    branch,
                    approval_gate,
                    notify_rx,
                    question_gate,
                    question_rx,
                    tool_context,
                    recaller_shared.clone(),
                    memory_arms,
                    history.as_ref(),
                    rx,
                    shutdown_rx.clone(),
                    cancel,
                    router,
                    prompt,
                    history_nav,
                    debug,
                    title_pending,
                    rewake_chain,
                    diag.as_ref(),
                    diag_alert_rx,
                    IdePillHandles {
                        cache: ctx.ide_cache,
                        dismissed: ctx.ide_pill_dismissed,
                    },
                )
                .await
                {
                    TurnDrive::Exit => return Ok(Wake::Exit),
                    TurnDrive::Handled => break 'rewake,
                    TurnDrive::Queued(next) => pending = Some(next),
                }
            }
        }
    }
    Ok(Wake::Reenter)
}
