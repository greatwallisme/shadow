//! Remote control server (contract 029): `shadow serve --addr`.
//!
//! Starts the WS + Web UI server. The serve token comes from the
//! `SHADOW_SERVE_TOKEN` environment variable when set; otherwise a fresh
//! token is generated at startup and printed once so the operator can open
//! the Web UI with it.
//!
//! Contract 162: the server drives REAL turns. The assembly here reuses the
//! same single-source helpers `run` / `rpc` / interactive share — provider
//! resolution, builtin registry, gated context (permission gate + sandbox
//! routing), web-tool registration, MCP wiring, session limits, the composed
//! system prompt with its FULL layer set (AGENTS.md chain, `[project]`
//! instructions, memory, skills — the same `apply_memory_instructions` call
//! the other entries make) and the turn-end memory recaller — then hands the
//! assembled harness to `shadow_server` behind its `ServeDriver` face.
//! `shadow-server` holds no assembly decisions of its own (the transport
//! drives, it does not assemble); the driver-level test fixtures assemble
//! the real harness over a scripted provider.
//!
//! The serve permission model is fixed at `no_approve = false`: a remote
//! client is not the operator's terminal, so the `--no-approve` override
//! never reaches serve (the dispatch layer already rejects the flag) and
//! ask-gated calls deny through the headless arm (contract 153), never
//! silently pass.

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use shadow_server::ServeState;
use shadow_server::auth::{TokenAuth, TokenSource};
use shadow_server::driver::{ServeHarness, ServeRunner};
use shadow_webui::WebAssets;

use crate::err_out;
use crate::out;

/// Environment variable carrying a pre-configured serve token.
const TOKEN_ENV: &str = "SHADOW_SERVE_TOKEN";

/// Runs the remote server until interrupted.
pub async fn run(addr: SocketAddr, startup_profile: shadow_protocol::StartupProfile) -> ExitCode {
    let auth = match std::env::var(TOKEN_ENV) {
        Ok(configured) => match TokenAuth::from_config(configured) {
            Ok(auth) => auth,
            Err(e) => {
                err_out(format!("shadow: {TOKEN_ENV}: {e}"));
                return ExitCode::from(2);
            }
        },
        Err(_) => TokenAuth::generate(),
    };
    // Contract 162: assemble the real execution driver through the SAME
    // single-source helpers the other entries use. A provider-resolution or
    // limits error fails the startup with the same diagnostics shape — a
    // serve process that cannot drive turns must not start.
    let (driver, questions) = match assemble_driver(startup_profile).await {
        Ok(assembled) => assembled,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let state = ServeState {
        auth,
        assets: WebAssets::embedded(),
        // Contract 189: the parked-question gate the session's ToolContext
        // carries — a `question_answer` frame resolves the live park.
        questions,
        // Contract 205: the profile every session this process creates
        // records — the WebUI meta face renders it.
        startup_profile,
        event_seq: Arc::new(AtomicU64::new(0)),
        driver: Arc::new(driver),
    };
    // The token is the only credential for the WS surface: surface it once
    // at startup (generated tokens are never printed again).
    out(format!("shadow: serving on http://{addr}"));
    match state.auth.source() {
        TokenSource::Configured => out(format!("shadow: token from {TOKEN_ENV}")),
        TokenSource::Generated => out(format!(
            "shadow: token {} (generated; pass it as ?token=...)",
            state.auth.display_token()
        )),
    }
    match shadow_server::serve(addr, state).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            ExitCode::from(2)
        }
    }
}

/// Assembles the real serve driver (contract 162, review-fixed): provider →
/// registry → gated context → web tools → MCP → session limits → WIRED LOOP
/// → prompt layers (AGENTS.md chain / `[project] instructions` / memory /
/// skills, the same `apply_memory_instructions` call the CLI entries make)
/// → rollout-backed [`ServeHarness`] + the turn-end memory recaller. Every
/// helper is the `run` / `rpc` / interactive shared one; this function adds
/// ordering and serve-specific defaults only (no approval gate: ask denies
/// at once). The layer assembly runs on the bare loop BEFORE the SDK harness
/// adopts it — the composed-prompt discipline (158) and the memory/single
/// resolution (160) are shared verbatim, so a serve session sees the same
/// system prompt a `shadow run` session would.
#[allow(
    clippy::too_many_lines,
    reason = "one-shot assembly: the profile gates read as one linear script beside the faces they guard (contract 207); splitting them would hide the ordering constraints the run/interactive assemblies share"
)]
async fn assemble_driver(
    startup_profile: shadow_protocol::StartupProfile,
) -> Result<(ServeRunner, Arc<shadow_core::tools::ParkQuestionGate>), String> {
    // Contract 184 F5 (revision): the single shared precheck — config load
    // and hook section both validated before any provider construction.
    let config = match crate::run::precheck_hooks() {
        Ok(config) => Some(config),
        Err(e) => {
            crate::err_out(&e);
            return Err(e);
        }
    };
    let provider =
        crate::run::build_provider_for_profile(None, config.as_ref(), None, startup_profile)?;
    let mut registry = if startup_profile.is_minimal() {
        shadow_core::tooling::minimal_core_registry()
    } else {
        shadow_core::tooling::builtin_registry()
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let rules = crate::load_rules(&cwd, config.as_ref())?;
    // Contract 164: custom agent definitions bridge into `task` spawn specs
    // before the runtime is wired (same assembly-time discovery as the other
    // entries; `cwd` is cloned into the context below, so it stays live).
    let (custom_specs, agent_warnings) = crate::run::discover_agent_specs_for_profile(
        &cwd,
        crate::run::global_agents_dir(),
        config
            .as_ref()
            .is_some_and(shadow_config::Config::project_trusted),
        startup_profile,
    );
    crate::run::report_agent_spec_warnings(&agent_warnings);
    let sandbox = crate::sandbox_gate(config.as_ref()).await?;
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    let web_search = crate::run::resolve_web_search(config.as_ref())?;
    // `[tools] exec_timeout_secs` (2026-09-01 CC parity): resolved at the
    // entry (same failure semantics as `run` — a mistyped value fails the
    // serve assembly, 139 discipline).
    shadow_config::resolve_tool_limits(config.as_ref())?;
    // `no_approve = false` is fixed for serve (see module docs): a remote
    // client never rides the operator's terminal trust override.
    let accepts_images =
        crate::run::resolve_accepts_images(provider.capability(), config.as_ref())?;
    // Contract 189: the serve question gate — parks on a question wait for
    // the client's `question_answer` frame (the WS session resolves the
    // park; no notification frame needed, the ToolCall frame already told
    // the client what to ask).
    let questions: Arc<shadow_core::tools::ParkQuestionGate> = Arc::new(
        shadow_core::tools::ParkQuestionGate::new(Box::new(|_payload, _call_id| {
            // Serve adds zero downstream frames (contract 189): the WebUI
            // renders from the streamed ToolCall frame.
        })),
    );
    let context = crate::run::gated_context(
        cwd.clone(),
        false,
        mode,
        rules,
        sandbox,
        config.as_ref(),
        web_search,
        accepts_images,
    )
    .with_question(Arc::clone(&questions) as Arc<dyn shadow_core::tools::QuestionGate>);
    // Contract-156 registration rides the resolved context; contract 206
    // keeps both web tools outside the Minimal core six — the registration
    // face stays Full-only.
    if !startup_profile.is_minimal() {
        shadow_core::tooling::register_web_tools(&mut registry, context.web_search.is_some());
    }
    // Contract 183: reports are the serve-side `mcp.servers` increment
    // source; the failed list rides for parity with interactive/rpc.
    // Contract 207: Minimal skips the wiring entirely — zero connections,
    // zero MCP tools, zero prompt recomposition.
    if !startup_profile.is_minimal() {
        let (_mcp_reports, _mcp_failed) =
            crate::run::wire_mcp_into_registry(&registry, config.as_ref()).await;
    }
    // Contract 204 lifecycle note (review round D3): the serve manager's
    // lifetime is the PROCESS lifetime — sessions do not reap it (the route
    // table and registry outlive any one session by design, and serve has
    // no natural exit funnel); process shutdown relies on kill_on_drop. A
    // zero-`[lsp]` deployment never constructs one. Contract 207: Minimal
    // attaches neither face — no route entry, no edit-sync hook, no
    // diagnostics source, no server process can ever spawn.
    let lsp_manager = if startup_profile.is_minimal() {
        None
    } else {
        crate::run::wire_lsp_into_registry(&registry, config.as_ref())
    };
    let context = if startup_profile.is_minimal() {
        context
    } else {
        crate::run::attach_lsp_faces(context, lsp_manager.as_ref())
    };
    // Contract 164: user Lua tool scripts register last (the double-gated
    // experimental channel), same failure semantics as `run` / rpc.
    // Contract 207: Minimal treats the experimental channel as off — the
    // flag state is an input of that channel alone, so under Minimal it is
    // neither computed nor validated (the same off face as the wiring).
    if !startup_profile.is_minimal() {
        let flags = crate::run::flag_state_from(config.as_ref())?;
        crate::run::wire_lua_into_registry(&mut registry, &flags, config.as_ref(), &cwd).await?;
    }
    let registry = Arc::new(registry);
    // Limits resolve BEFORE wiring: the boundary set travels into the
    // subagent runtime at construction, so children inherit what the parent
    // runs with (shadow-148) — same order as `run` / interactive.
    let limits = shadow_config::resolve_session_limits(
        provider.capability().context_window,
        config.as_ref(),
    )?;
    // Contract 188: the subagent gate/depth resolve with the same
    // fail-startup discipline as every other limit — a mistyped key never
    // silently falls back.
    let agents = shadow_config::resolve_agent_settings(config.as_ref())?;
    let boundary = crate::run::child_boundary_from(&limits);
    // The bare wired loop (the SAME core assembly point `run` /
    // interactive drive): layers are applied to it directly below, then the
    // SDK harness adopts it (`from_assembled` runs no prompt assembly of its
    // own, so the embedder's layers survive verbatim — F1 review fix).
    // Agents audit AG-3: the final registry is known here (see
    // report_agent_tool_warnings; interactive defers to its landing arm).
    crate::run::report_agent_tool_warnings(&custom_specs, &registry);
    let (mut agent, wired_context) = shadow_core::subagent::wire_runtime_capabilities_tuned(
        Arc::clone(&provider),
        Arc::clone(&registry),
        &Arc::new(context),
        boundary,
        custom_specs,
        agents,
    );
    agent = crate::run::apply_session_limits(agent, &limits);
    // Contract 163: the lifecycle-hook channel rides the shared assembly;
    // the wired context feeds the agent-hook bridge (163 review fix F2).
    // Contract 207: under Minimal the assembled registry is hard-disabled —
    // zero-execution equivalent face, every `HookEvent` dispatch a no-op.
    crate::run::apply_hooks_for_profile(
        &mut agent,
        &wired_context,
        config.as_ref(),
        startup_profile,
    )?;
    // The ONE memory-aware assembly (contract 160, the same call the CLI
    // entries make): renders the AGENTS.md chain, `[project] instructions`,
    // the memory index layer and the skills listing into the composed system
    // prompt, and resolves the store + typed settings the recaller builds
    // over. Invalid `[memory]` config fails the serve startup with the same
    // classified diagnostics — never a silent empty-layer session.
    // Contract 207: under Minimal the whole pipeline is the `(None, _)`
    // disabled semantics — no store, no resolver, no recaller, zero
    // extraction / dream / recall events.
    let (memory_store, memory_settings, _) = crate::run::apply_memory_instructions_for_profile(
        &mut agent,
        config.as_ref(),
        startup_profile,
    )?;
    // The turn-end recaller (contract 160): serve sessions observe completed
    // turns exactly like `shadow run` does. The exit-drain arm (`drain` /
    // dream) is a long-lived-server non-goal: the process has no exit
    // boundary to drain at — recorded in spec 162's excluded scope.
    let recaller = memory_store.zip(memory_settings).map(|(store, settings)| {
        Arc::new(shadow_core::memory::MemoryRecaller::new(
            store,
            settings,
            Arc::clone(&provider),
            &agent,
            Arc::clone(&registry),
            boundary,
        ))
    });
    let harness = shadow_sdk::AgentHarness::from_assembled(agent);
    // Contract 189: the gate learns each park's call_id from the event bus
    // (the ToolCall id the client's answer frame carries).
    let store = Arc::new(crate::run::session_store());
    // Contract 165: the serve audit trail rides the same assembly. The
    // single-source switch read lives in run.rs's shared helper
    // (`resolve_serve_audit_enabled`): the trail itself is written INSIDE
    // the audited project (`<project_root>/.shadow/audit/`, user decision
    // 2026-09-01), so there is no base directory to resolve. A mistyped
    // switch value is a classified startup failure (contract 139
    // discipline — the default-on compliance face never silently downgrades);
    // `Ok(false)` disables the trail with zero audit writes (audit is an
    // observability face, never a dependency). The project root is the
    // cwd already resolved for the assembly (review fix: one cwd per
    // session, passed structurally instead of re-resolved in the driver).
    let audit_enabled = crate::run::resolve_serve_audit_enabled(config.as_ref())?;
    let serve_harness = ServeHarness::new(
        harness,
        Arc::clone(&store),
        recaller.clone(),
        audit_enabled,
        &cwd,
        startup_profile,
    )?;
    // The turn-end dream arm's gate inputs and lifecycle sink ride the one
    // serve session through the shared wiring point (97afaf5 review F6:
    // neither setter was reached on this face, so the arm stayed
    // permanently inert — "no sessions dir wired" — and the spawned arms'
    // events never persisted). Live-feed forwarding stays `None`: the Web
    // UI's live face is the transport stream, persistence is this sink.
    // The exit-drain arm remains the spec-162 excluded non-goal — this is
    // per-session wiring, not an exit boundary.
    if let Some(recaller) = recaller.as_ref() {
        crate::wire_memory_session(
            recaller,
            &store,
            Some(serve_harness.session_id().to_owned()),
            None,
        );
    }
    Ok((ServeRunner::new(Box::new(serve_harness)), questions))
}
