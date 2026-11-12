//! Programmatic JSON-RPC 2.0 over stdio (contract 009): `shadow rpc`.
//!
//! Contract 189 mixed dispatch (2026-09-11 review fix): state methods
//! (`agent.run` / `inject` / `reset` / `compact`, plus everything else) run
//! on ONE ordered queue — a line's arrival order on stdin is its effect
//! order and its response order (pipelining `inject` then `run` behaves
//! exactly like the serial era, which the spawn-per-line rewrite had lost).
//! The two methods that must stay responsive WHILE a turn parks never queue
//! and never touch the agent mutex: `agent.cancel` goes through the
//! epoch-faithful `CancelHandle`, `agent.answer` resolves the question
//! gate's park slot directly — both are handled inline on the reader task.
//! A parked `AskUserQuestion` turn therefore neither deadlocks the reader
//! nor blocks its own answer, and a cancel can no longer land out of order
//! onto a LATER turn (the reordering defect the per-line spawn introduced).
//!
//! The wire envelope — line classification, batch framing, the method
//! vocabulary, the error codes and the pinned error text — is single-sourced
//! in [`shadow_protocol::rpc`] (contract 022 SD-1): this transport consumes
//! it instead of a hand-rolled copy, so it cannot drift from the SDK
//! reference faces again. The cancel interrupt marker is the shared
//! [`shadow_protocol::interrupt_marker`] constructor (SD-3).

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use serde_json::{Value, json};
use shadow_core::agent::AgentLoop;
use shadow_core::builtin::builtin_registry;
use shadow_protocol::QuestionOutcome;
use shadow_protocol::rpc::{self, InboundLine, RpcRequest};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::out;

/// How one line leaves the process: the writer indirection keeps the
/// notification path (the question gate's callback) and the response path on
/// the same serialized lane while tests can capture both.
type LineWriter = Arc<dyn Fn(&str) + Send + Sync>;

/// The serialized outbound lane (2026-09-11 review fix): one lock + one
/// writer behind one method, so responses and the `agent.question`
/// notification share the exact same write discipline — previously the
/// notification callback hand-rolled a second copy of this sequence.
#[derive(Clone)]
struct LineSink {
    lock: Arc<std::sync::Mutex<()>>,
    writer: LineWriter,
}

impl LineSink {
    #[must_use]
    fn new(writer: LineWriter) -> Self {
        Self {
            lock: Arc::new(std::sync::Mutex::new(())),
            writer,
        }
    }

    /// Writes one line under the lane lock.
    fn write_line(&self, line: &str) {
        let _guard = shadow_protocol::lock::lock(&self.lock);
        (self.writer)(line);
    }
}

/// The per-session shared state every dispatched line operates on
/// (contract 189): the agent behind an async mutex (a run holds it for its
/// whole turn), the cancel handle that skips the mutex, and the question
/// gate an `agent.answer` resolves without disturbing an in-flight run.
#[derive(Clone)]
struct RpcShared {
    agent: Arc<tokio::sync::Mutex<AgentLoop>>,
    recaller: Option<Arc<shadow_core::memory::MemoryRecaller>>,
    mcp_reports: Arc<Vec<shadow_mcp::McpServerReport>>,
    /// The serialized outbound lane (responses and notifications).
    out: LineSink,
    question_gate: Arc<shadow_core::toolkit::ParkQuestionGate>,
    cancel: shadow_core::agent::CancelHandle,
    /// The live fan-out (REQ-SHADOW-DEBUG): `Some` when the session emits
    /// trace rows; the run handler drains it into `agent.debug` notification
    /// frames. `None` keeps the drain arm off entirely.
    debug_bus: Option<Arc<shadow_debug::BroadcastSink>>,
}

impl RpcShared {
    /// Writes one line on the outbound lane.
    fn write_line(&self, line: &str) {
        self.out.write_line(line);
    }
}

/// Builds the question gate whose park callback emits the `agent.question`
/// notification (no `id` — a JSON-RPC notification, contract 189): params
/// carry the park's correlation id (the ToolCall call_id handed in by the
/// orchestrator's dispatch point) and the questions.
fn question_gate_for(out: LineSink) -> Arc<shadow_core::toolkit::ParkQuestionGate> {
    Arc::new(shadow_core::toolkit::ParkQuestionGate::new(Box::new(
        move |payload, call_id| {
            // The outbound-notification single source (2026-09-28 review
            // F-8: the frame shape is no longer hand-rolled here).
            let notification = rpc::notification_envelope(
                "agent.question",
                &json!({
                    "call_id": call_id,
                    "questions": payload.questions,
                }),
            );
            out.write_line(&notification);
        },
    )))
}

/// The shared state as the wire policy layer's dispatch seam (the transport
/// method table behind [`shadow_protocol::rpc::respond`]).
struct SharedDispatch<'s> {
    shared: &'s RpcShared,
}

impl shadow_protocol::rpc::RpcMethodDispatch for SharedDispatch<'_> {
    fn dispatch(
        &mut self,
        request: &RpcRequest,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
        dispatch(self.shared, request)
    }
}

/// The rpc face's task-store wiring (contract 174 revision, 2026-09-24
/// review fix): rpc owns no rollout session (contract 065 exemption), but
/// the task tools run against a SESSION-scoped store — the store keys on a
/// SYNTHESIZED session id and only the companion file is written (no
/// session JSONL). The reminder switch and the retention sweep ride the
/// shared assembly helper; the returned id is what the EOF close-arm
/// sweeps. Testable single source: the entry body must not grow a second
/// copy of this wiring.
pub(crate) async fn wire_task_identity(
    context: &shadow_core::toolkit::ToolContext,
    agent: &mut shadow_core::agent::AgentLoop,
    config: Option<&shadow_config::Config>,
    cwd: &std::path::Path,
) -> String {
    let rpc_session_id = shadow_rollout::generate_session_id();
    context.set_session_id(Some(rpc_session_id.clone()));
    crate::run::apply_task_store_assembly(agent, config, cwd).await;
    rpc_session_id
}

/// Spawns the single ordered-queue worker (contract 189 mixed dispatch):
/// state-method lines arrive on the channel and are processed strictly one
/// at a time, in arrival order — the FIFO the serial era guaranteed. The
/// queue carries the CLASSIFIED line (the reader parses each line exactly
/// once; the 2026-09-28 review retired the per-line re-parse), and the
/// response policy itself lives in [`shadow_protocol::rpc::respond`] —
/// this worker only owns the write lane.
fn spawn_dispatch_worker(
    shared: &RpcShared,
) -> (
    tokio::sync::mpsc::UnboundedSender<InboundLine>,
    tokio::task::JoinHandle<()>,
) {
    let (queue_tx, mut queue_rx) = tokio::sync::mpsc::unbounded_channel::<InboundLine>();
    let worker_shared = shared.clone();
    let worker = tokio::spawn(async move {
        while let Some(classified) = queue_rx.recv().await {
            let mut dispatch = SharedDispatch {
                shared: &worker_shared,
            };
            if let Some(response) = rpc::respond(classified, &mut dispatch).await {
                worker_shared.write_line(&response);
            }
        }
    });
    (queue_tx, worker)
}

/// Routes one classified line (contract 189 mixed dispatch): the immediate
/// arms — read from the frozen vocabulary's immediacy annotation, not a
/// hand list — run inline on the caller (reader task / test), everything
/// else queues.
async fn dispatch_line(
    shared: &RpcShared,
    queue: &tokio::sync::mpsc::UnboundedSender<InboundLine>,
    classified: InboundLine,
) {
    let immediate = matches!(
        &classified,
        InboundLine::One(request)
            if rpc::immediate_arm(&request.method) != rpc::RpcImmediateArm::None
    );
    if immediate {
        let mut dispatch = SharedDispatch { shared };
        if let Some(response) = rpc::respond(classified, &mut dispatch).await {
            shared.write_line(&response);
        }
    } else {
        let _unused = queue.send(classified);
    }
}

/// The rpc consumer's reload baselines (contract 228, 2026-10-02 review
/// fix): the skills discovery plus the two raw config documents, all three
/// advancing only with an APPLIED class or a CONSUMED drift observation —
/// a `None` config baseline would diff every existing key as Added and
/// phantom-report config drift on every watcher signal.
#[derive(Clone)]
struct ReloadBaselines {
    skills: Vec<shadow_skills::Skill>,
    config_text: Option<String>,
    local_config_text: Option<String>,
    /// The drift text the auto face last hinted about — a latch separate
    /// from the diff baseline (the same drift never re-hints; a manual
    /// apply would clear it, and the rpc face has no manual route, so the
    /// latch persists for the session).
    hinted_config_text: Option<String>,
}

/// Serves JSON-RPC 2.0 requests line-by-line from stdin until EOF.
#[allow(
    clippy::too_many_lines,
    reason = "one-shot assembly + request loop: provider, limits, memory wiring and the exit drain read as one linear script; splitting it would hide the ordering constraints (limits before prompt, drain after the loop)"
)]
pub async fn run(
    no_approve: bool,
    debug: bool,
    startup_profile: shadow_protocol::StartupProfile,
    system_prompt: Option<String>,
    system_prompt_file: Option<std::path::PathBuf>,
) -> ExitCode {
    // Contract 184 F5 (revision): the single shared precheck — config load
    // and hook section both validated before any provider construction.
    // The Err is bare at the source (77ec1b2 review F-1/F-2); this face's
    // single reporter adds the one prefix.
    let config = match crate::run::precheck_hooks() {
        Ok(config) => Some(config),
        Err(e) => return crate::run::fail(false, &e, 2),
    };
    // REQ-SHADOW-047-CLI: rpc never persists a session file (contract 193),
    // so alerts land in the log + metrics + incident faces only; stdout and
    // stderr stay protocol-clean (no echo).
    let diag_inputs = match crate::diag::DiagInputs::resolve(config.as_ref()) {
        Ok(settings) => settings,
        Err(e) => return crate::run::fail(false, &e, 2),
    };
    let _diag = crate::diag::assemble_headless(&diag_inputs, None, false, debug);
    // The session's one sink (REQ-SHADOW-DEBUG): the provider holds it from
    // construction, the loop takes it below, the config watcher shares it.
    let debug_sink = diag_inputs.sink(debug);
    let provider = match crate::run::build_provider_for_profile(
        None,
        config.as_ref(),
        (debug || diag_inputs.settings.level.emits_traces())
            .then(|| std::sync::Arc::clone(&debug_sink)),
        startup_profile,
    ) {
        Ok(provider) => provider,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let registry = if startup_profile.is_minimal() {
        shadow_core::builtin::minimal_core_registry()
    } else {
        builtin_registry()
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // Contract 042 批2修订: the project rules layer respects the trust gate —
    // untrusted `allow` entries strip (tightening-only), reported via the
    // agent-warnings face.
    let rules_trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    let (rules, stripped_allows) =
        match crate::load_rules_gated(&cwd, config.as_ref(), rules_trusted) {
            Ok((rules, stripped)) => (rules, stripped),
            Err(e) => {
                crate::err_out(format!("shadow: {e}"));
                return ExitCode::from(2);
            }
        };
    for (file, entry) in &stripped_allows {
        crate::run::report_agent_spec_warnings(&[format!(
            "rules file {file}: allow rule `{entry}` ignored (project is untrusted; only tightening rules load)"
        )]);
    }
    // Contract 164: custom agent definitions bridge into `task` spawn specs
    // before the runtime is wired (same assembly-time discovery as `run`).
    // Contract 207: under Minimal the loader is never constructed — the
    // directory sources are skipped outright, so zero definitions load.
    let rpc_project_trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    let (custom_specs, agent_warnings) = crate::run::discover_agent_specs_for_profile(
        &cwd,
        crate::run::global_agents_dir(),
        rpc_project_trusted,
        startup_profile,
    );
    crate::run::report_agent_spec_warnings(&agent_warnings);
    // Same permission gate and sandbox routing as `run` (contract 032: one
    // shared pipeline): the shared factory in `run` assembles the context
    // so this entry point cannot drift from `run`. Sandbox init failure
    // surfaces explicitly.
    // One slot for the session: threaded to the sandbox gate AND the tool
    // context (2026-10-03 review F-8).
    let additional_dirs = shadow_core::toolkit::AdditionalDirsSlot::default();
    let sandbox = match crate::sandbox_gate(
        config.as_ref(),
        additional_dirs.clone(),
        std::sync::Arc::clone(&debug_sink),
    )
    .await
    {
        Ok(sandbox) => sandbox,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    // Contract-156 resolution rides at the entry point (same failure
    // semantics as `run`): a web-search config error fails the session.
    let web_search = match crate::run::resolve_web_search(config.as_ref()) {
        Ok(target) => target,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    // The config-shaped startup gates (contract 139/193 discipline): limits
    // and `[features]` resolved at the entry through the ONE shared gate,
    // reported through the one reporter (`run::fail`) — the same failure
    // semantics as `run` (77ec1b2 review F-7/F-8).
    if let Err(e) = crate::run::resolve_startup_config_gates(config.as_ref()) {
        return crate::run::fail(false, &e, 2);
    }
    let accepts_images =
        match crate::run::resolve_accepts_images(provider.capability(), config.as_ref()) {
            Ok(flag) => flag,
            Err(e) => {
                crate::err_out(format!("shadow: {e}"));
                return ExitCode::from(2);
            }
        };
    // REQ-SHADOW-052: rpc persists no session file (contract 193) but it runs
    // tools, so it declares itself in the project lock like every writable
    // face. stderr keeps stdout protocol-clean; the guard lives to the end.
    let _project_lock = crate::project_lock::acquire_for_headless(&cwd, "rpc", config.as_ref());
    // Contract 189: the rpc question gate rides the assembly before the
    // context is wired — its parks emit the `agent.question` notification.
    let writer: LineWriter = Arc::new(|line: &str| out(line));
    let out_lane = LineSink::new(Arc::clone(&writer));
    let question_gate = question_gate_for(out_lane.clone());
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
    .with_question(Arc::clone(&question_gate) as Arc<dyn shadow_core::toolkit::QuestionGate>)
    // Contract 193 review: rpc never persists a session file, so no
    // checkpoint line could ever index the backup blobs — the engine
    // stands down for this face instead of leaking unindexed blobs.
    .without_file_history()
    // REQ-SHADOW-DEBUG: the tool layer shares the session's sink.
    .with_debug_sink(std::sync::Arc::clone(&debug_sink));
    // Contract 156/161/183/203/204/207 and contract 164: the extension stage
    // (web tools → awaited MCP aggregate → LSP → Lua) lives in ONE shared home
    // now. The MCP reports ride the `mcp.servers` rpc method (contract 183),
    // and this face has no command dispatcher, so script-registered commands
    // warn once per script.
    let crate::assembly::extensions::WiredExtensions {
        registry,
        context,
        lsp_manager,
        mcp_reports,
        lua_load,
        // The rpc loop holds no FlagState (contract 221's `/experimental` is an
        // interactive command); the wiring still installs it for the Lua gate.
        ..
    } = match crate::assembly::extensions::wire_headless(
        registry,
        context,
        &crate::assembly::extensions::ExtensionFaces {
            config: config.as_ref(),
            profile: startup_profile,
            cwd: &cwd,
            consumes_lua_commands: false,
        },
    )
    .await
    {
        Ok(wired) => wired,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let limits = match shadow_config::resolve_session_limits(
        provider.capability().context_window,
        config.as_ref(),
    ) {
        Ok(limits) => limits,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let boundary = crate::run::child_boundary_from(&limits);
    // Contract 188: the subagent gate/depth resolve with the same
    // fail-startup discipline as every other limit — a mistyped key never
    // silently falls back.
    let agents = match shadow_config::resolve_agent_settings(config.as_ref()) {
        Ok(agents) => agents,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    // Agents audit AG-3: the final registry is known here (see
    // report_agent_tool_warnings; interactive defers to its landing arm).
    crate::run::report_agent_tool_warnings(&custom_specs, &registry);
    // Contract 200: the resolved `[compaction]` collapse settings ride the
    // SAME assembly pass — the params bundle carries them into the loop
    // atomically with the face (this entry previously staged on silent
    // defaults; batch-6 #6).
    let collapse = match shadow_config::collapse_settings_from_config(config.as_ref()) {
        Ok(settings) => settings,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let (mut agent, wired_context) = shadow_core::subagent::wire_runtime_capabilities_tuned(
        shadow_core::subagent::TunedAssemblyParams {
            provider: Arc::clone(&provider),
            registry: Arc::clone(&registry),
            context: &Arc::new(context),
            boundary,
            custom_specs,
            agents,
            collapse,
        },
    );
    // The minimum-window gate rides the shared funnel (shadow-144 revision
    // 2026-09-26 review fix F1): rpc previously assembled with no floor
    // check at all — a degenerate config started a every-turn-auto-compact
    // session here while `run` rejected it.
    agent = match crate::run::apply_session_limits(agent, &limits) {
        Ok(agent) => agent,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let rpc_session_id =
        wire_task_identity(&wired_context, &mut agent, config.as_ref(), &cwd).await;
    // The startup-configured effort reaches the identity faces (REQ-SHADOW-042-CORE):
    // provider, latch and the shared cell fill together.
    if let Err(e) = crate::run::apply_startup_effort(&agent, config.as_ref()) {
        crate::err_out(format!("shadow: {e}"));
        return ExitCode::from(2);
    }
    // Contract 163: the lifecycle-hook channel rides the shared assembly;
    // the wired context feeds the agent-hook bridge (163 review fix F2).
    // REQ-SHADOW-043-CLI: the Lua hooks ride the registry (rpc consumes the
    // hook channel).
    let (lua_hook_specs, lua_hook_warnings) = crate::run::lua_hook_specs(&lua_load);
    for warning in &lua_hook_warnings {
        crate::err_out(format!("shadow: warning: lua hook: {warning}"));
    }
    if let Err(e) = crate::run::apply_hooks_for_profile(
        &mut agent,
        &wired_context,
        config.as_ref(),
        startup_profile,
        true,
        &lua_hook_specs,
    ) {
        crate::err_out(format!("shadow: {e}"));
        return ExitCode::from(2);
    }
    // Contract 189: the question gate learns each park's call_id from the
    // event bus (attached now that the loop exists, before any turn), and
    // the cancel handle carries the epoch-faithful cancel protocol past the
    // run task's mutex.
    let cancel = agent.cancel_handle();
    // REQ-SHADOW-056: resolve and freeze the operator baseline before the
    // first composition. rpc keeps stdout/stderr protocol-clean, so the
    // resolution failure goes through this face's single reporter and the
    // repair warnings ride stderr as diagnostics.
    let custom_baseline = match crate::run::resolve_custom_baseline(
        system_prompt.as_deref(),
        system_prompt_file.as_deref(),
        config.as_ref(),
    ) {
        Ok(resolved) => resolved,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    if let Some(text) = &custom_baseline.text {
        let _frozen_first = agent.tool_context().set_custom_baseline(text.clone());
    }
    for warning in &custom_baseline.warnings {
        crate::err_out(format!("shadow: warning: baseline: {warning}"));
    }
    // Contract 160 (same memory wiring as `run` / interactive): the store and
    // typed settings resolve once, the index layer rides the composed prompt,
    // and the recaller observes every successful `agent.run` turn.
    let (memory_store, memory_settings, session_layers) =
        match crate::run::apply_memory_instructions_for_profile(
            &mut agent,
            config.as_ref(),
            startup_profile,
        ) {
            Ok(triple) => triple,
            Err(e) => {
                crate::err_out(format!("shadow: {e}"));
                return ExitCode::from(2);
            }
        };
    let recaller = memory_store.zip(memory_settings).map(|(store, settings)| {
        Arc::new(shadow_core::memory::MemoryRecaller::new(
            store,
            settings,
            provider,
            &agent,
            registry,
            boundary,
            // The frozen `<project-context>` layer doubles as the extraction
            // prompt's do-not-re-extract checklist (2026-10-14).
            session_layers.project_context.clone(),
        ))
    });
    // Contract 160 (2026-11-03 revision): the port rides the loop's tool
    // context — the turn loop takes a settled selection at its next request
    // head. Without the attach `agent.inject` still starts (and bills) a
    // selector whose payload the run's close-out then drops.
    if let Some(recaller) = recaller.as_ref() {
        let installed = agent.set_recall_source(Arc::clone(recaller) as _);
        debug_assert!(installed, "rpc attaches the recall port exactly once");
    }

    agent = agent.with_debug_sink(std::sync::Arc::clone(&debug_sink));
    if debug_sink.is_armed() {
        // Contract 191 (review fix): the rpc face wires the SAME config
        // hot-reload watcher interactive does, sharing the session sink.
        crate::run::spawn_config_reload_debug_watcher(
            std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
            debug_sink,
        );
    }
    let shared = RpcShared {
        agent: Arc::new(tokio::sync::Mutex::new(agent)),
        recaller,
        mcp_reports: Arc::new(mcp_reports),
        out: out_lane,
        question_gate,
        cancel,
        // The rpc face forwards debug rows as `agent.debug` notification
        // frames on the outbound lane.
        debug_bus: diag_inputs.broadcast(debug),
    };

    // Contract 228: the rpc face arms the SAME extension watcher the
    // interactive face does (the 191 debug watcher stays separate). The    // interactive face does (the 191 debug watcher stays separate). The
    // consumer task runs the RESTRICTED auto-apply under the agent mutex —
    // an in-flight turn holds the lock, so a mid-turn signal applies after
    // the turn ends (the same idle-only discipline, enforced by ownership).
    // Reload lines ride stderr (the protocol diagnostics channel); the
    // JSON-RPC outbound lane never carries them.
    let rpc_reload_cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    // Contract 207 Minimal gate (the interactive assembly's own shape): a
    // Minimal session starts ZERO background faces, so the extension watcher
    // is never armed — no skills/agents rescan thread, no config hot-apply.
    // The `Option` carries the same retire signal interactive's select arm
    // reads: a closed channel disables the consumer after one warning.
    let (mut reload_rx, _reload_watcher_stop) = if startup_profile.is_minimal() {
        (None, None)
    } else {
        let (rx, stop) = crate::reload::spawn_extension_reload_watcher(rpc_reload_cwd.clone());
        (Some(rx), Some(stop))
    };
    let reload_context = Arc::clone(&wired_context);
    // Contract 229 review fix: the layers live in a shared slot so a
    // /reload round's patched listing (ReloadOutcome::applied_layers)
    // writes back — later rebuild consumers (/cd face in serve/rpc shapes,
    // MCP late wiring) compose the reloaded listing, never the boot-time
    // stale one.
    let reload_layers = std::sync::Arc::new(std::sync::Mutex::new(session_layers));
    let reload_shared =
        std::sync::Arc::<tokio::sync::Mutex<shadow_core::agent::AgentLoop>>::clone(&shared.agent);
    // The diff baselines start at the session's own boot state (2026-10-02
    // review fix): the skills discovery — via the DISCOVERY-ONLY face, no
    // duplicate prompt-text build — and the raw config documents as they
    // read right now, boot-equivalent. A `None` baseline would diff every
    // existing key as Added and phantom-report config drift on every
    // signal. All three advance only with an APPLIED class or a CONSUMED
    // drift observation (the rejection face keeps them stale).
    //
    // Contract 207: Minimal discovers no skills at boot, so its baseline is
    // empty — rescanning here would fingerprint a listing the assembly
    // deliberately withheld (the interactive face's `discover_skills` gate).
    let initial_skills = if startup_profile.is_minimal() {
        Vec::new()
    } else {
        crate::run::skills_rescan(
            &rpc_reload_cwd,
            crate::completion::global_skills_dir(),
            rpc_project_trusted,
        )
        .skills
    };
    // The auto face rescans under the session's OWN profile — a Minimal
    // session's reload must not resurface the skills/agents layers the
    // assembly withheld (contract 207).
    let reload_profile = startup_profile;
    let reload_baseline = Arc::new(std::sync::RwLock::new(ReloadBaselines {
        skills: initial_skills,
        config_text: std::fs::read_to_string(rpc_reload_cwd.join("shadow.toml")).ok(),
        local_config_text: std::fs::read_to_string(
            rpc_reload_cwd.join(".shadow.local").join("shadow.toml"),
        )
        .ok(),
        hinted_config_text: None,
    }));
    let reload_trusted = rpc_project_trusted;
    // A Minimal session has no arm to serve (the watcher never started), so
    // the consumer task is not spawned at all — not spawned-and-idle.
    if let Some(mut reload_rx) = reload_rx.take() {
        tokio::spawn(async move {
            while let Some(()) = reload_rx.recv().await {
                let baseline = shadow_protocol::lock::read(&reload_baseline).clone();
                let guard = reload_shared.lock().await;
                let face = crate::reload::ReloadFace {
                    agent: &guard,
                    tool_context: &reload_context,
                    // The rpc assembly awaits the MCP aggregate before the loop:
                    // the registry is final here.
                    final_registry: Some(guard.registry().as_ref()),
                    layers: Some(shadow_protocol::lock::lock(&reload_layers).clone()),
                    baseline_skills: &baseline.skills,
                    // The auto face never applies the config classes — the
                    // real texts only feed the drift hint (once per edit).
                    config_text: baseline.config_text.as_deref(),
                    local_config_text: baseline.local_config_text.as_deref(),
                    hinted_config_text: baseline.hinted_config_text.as_deref(),
                    runtime_mode: shadow_tui::render::PermissionMode::Ask,
                    // Contract 207: the auto face rescans under the session's
                    // OWN profile — a Minimal session's reload must not
                    // resurface the skills/agents layers the assembly withheld.
                    profile: reload_profile,
                    project_trusted: reload_trusted,
                    no_approve: false,
                    global_skills_dir: crate::completion::global_skills_dir(),
                    global_agents_dir: crate::run::global_agents_dir(),
                    // Commands are a manual-only class (the 228 security gate):
                    // the rpc auto face carries the empty seam.
                    global_commands_dir: None,
                    reserved_command_names: Vec::new(),
                    lua_hooks: Vec::new(),
                    // This is the auto face (never rescans Lua), so no flag
                    // latch is needed.
                    flags: None,
                    commands_baseline: Vec::new(),
                    auto: true,
                };
                let outcome = crate::reload::apply_session_reload(face).await;
                drop(guard);
                {
                    let mut baseline = shadow_protocol::lock::write(&reload_baseline);
                    if let Some(applied) = outcome.applied_skills {
                        baseline.skills = applied;
                    }
                    if let Some(text) = outcome.applied_config_text {
                        baseline.config_text = Some(text);
                    }
                    if let Some(text) = outcome.applied_local_config_text {
                        baseline.local_config_text = Some(text);
                    }
                    if let Some(text) = outcome.hinted_config_text {
                        baseline.hinted_config_text = Some(text);
                    }
                    if let Some(layers) = outcome.applied_layers {
                        *shadow_protocol::lock::lock(&reload_layers) = layers;
                    }
                }
                for line in outcome.warnings {
                    crate::err_out(format!("shadow: {line}"));
                }
                for line in outcome.infos {
                    crate::err_out(format!("shadow: {line}"));
                }
            }
            // The detection thread is gone (creation failure or channel close):
            // the auto-apply face is dead for the rest of the session — say so
            // on the diagnostics channel instead of dying silently.
            crate::err_out(
                "shadow: extension watcher unavailable; skill/agent/config auto-apply disabled",
            );
        });
    }

    // Contract 189 mixed dispatch (2026-09-11 review fix): state methods
    // ride ONE ordered queue drained by a single worker — stdin arrival
    // order IS effect order IS response order (the serial-era FIFO the
    // per-line spawn had lost), so a pipelined inject+run can no longer
    // reorder and a late cancel can no longer land on a later turn. The
    // immediate arms (`agent.cancel` / `agent.answer`) are handled inline on
    // the reader task — they never queue and never touch the agent mutex,
    // so a parked turn's controls stay responsive.
    let (queue_tx, worker) = spawn_dispatch_worker(&shared);
    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();
    loop {
        let Ok(Some(line)) = lines.next_line().await else {
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        let classified = rpc::classify(&line);
        dispatch_line(&shared, &queue_tx, classified).await;
    }
    // EOF: no answer can ever arrive again — cancel the in-flight turn so a
    // parked question unwinds (the cancel race declines it; the explicit
    // resolve clears any dead park), then join the worker before the exit
    // memory passes run.
    drop(queue_tx);
    shared.cancel.cancel();
    let _resolved = shared.question_gate.resolve(QuestionOutcome::Declined);
    let _unused = worker.await;
    // Contract 160 exit arm (rpc): stdin EOF is the session end — drain
    // in-flight extractions under the configured deadline (surfacing the
    // gate-denial diagnostics), then run the opt-in dream consolidation on
    // the blocking pool. Both ride after the response loop, so no request
    // ever waits on memory bookkeeping.
    if let Some(recaller) = &shared.recaller {
        let agent = shared.agent.lock().await;
        let denials = recaller.drain(Some(&agent)).await;
        crate::run::report_extraction_denials(&denials);
        if recaller.settings().auto_dream_on_exit {
            // The rpc mode owns no session store (contract 065 exemption):
            // the exit dream reports on stderr only — zero persistence.
            crate::run::run_exit_dream(recaller, Some(&agent), None).await;
        }
    }
    // Contract 174 revision: stdin EOF is the session end — the close-arm
    // task sweep rides the same exit (a completed list whose dwell elapsed
    // does not linger past the process).
    crate::interactive::sweep_session_tasks(&cwd, &rpc_session_id);
    // Contract 204 exit arm (review round D3): stdin EOF is the session
    // end — reap through the single teardown point.
    crate::run::reap_lsp(lsp_manager.as_ref()).await;
    ExitCode::SUCCESS
}

/// Forwards every debug row collected during a turn as `agent.debug`
/// notification frames on the outbound lane.
///
/// Called for EVERY turn outcome, not just a successful one: the rows a failing
/// turn produces (the loop's `turn outcome=<class>` row, the provider's retry
/// and backoff rows) are the ones an operator needs most, and dropping them
/// left the client with an error reply and no diagnostics.
fn drain_debug_rows(
    shared: &RpcShared,
    rx: &mut Option<tokio::sync::broadcast::Receiver<shadow_debug::DebugEvent>>,
) {
    while let Some(rx) = rx.as_mut() {
        match rx.try_recv() {
            Ok(event) => {
                let level = shared.debug_bus.as_deref().map_or(
                    shadow_debug::DebugLevel::Off,
                    shadow_debug::DebugSink::level,
                );
                shared.write_line(&rpc::notification_envelope(
                    "agent.debug",
                    &shadow_debug::frame_value(&event, level),
                ));
            }
            // Empty/closed end the drain (the rows already forwarded stay
            // forwarded). A lagged receiver KEEPS draining: `Lagged` reports
            // the overflow once, but every retained frame stays receivable —
            // breaking here abandoned the retained tail in the busy turns the
            // debug face exists for. The signal carries no frame of its own,
            // so the arm falls straight through.
            Err(
                tokio::sync::broadcast::error::TryRecvError::Empty
                | tokio::sync::broadcast::error::TryRecvError::Closed,
            ) => break,
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
        }
    }
}

/// Dispatches one decoded request against the shared state — the FULL frozen
/// vocabulary (the SDK reference face implements the Shared subset; this
/// transport implements every entry).
#[allow(
    clippy::too_many_lines,
    reason = "one match arm per frozen vocabulary method; the 189 cancel/answer arms and the 160/184/191 wiring live beside the arms they serve"
)]
async fn dispatch(shared: &RpcShared, request: &RpcRequest) -> Result<Value, String> {
    let params = &request.params;
    match request.method.as_str() {
        "ping" => Ok(json!({ "ok": true })),
        "agent.inject" => {
            let message = params.get("message").and_then(Value::as_str).unwrap_or("");
            let mut agent = shared.agent.lock().await;
            if agent.is_cancelled() {
                // Protocol (docs/protocol/protocol.md): inject after cancel is
                // rejected until reset — the SAME pinned constant the SDK
                // harness answers with, so text-matching clients see one
                // contract on both transports (SD-5).
                Err(shadow_protocol::rpc::ERR_INJECT_AFTER_CANCEL.to_owned())
            } else {
                let injected = agent.inject(message).map(|()| json!({ "ok": true }));
                // C2: a validated inject is the rpc face's operator
                // submission — it re-arms the unattended completion chain.
                if injected.is_ok()
                    && let Some(runner) = agent.tool_context().subagent()
                {
                    runner.reset_completion_chain();
                }
                // Contract 160 (2026-11-03 revision): the selector starts on
                // every VALIDATED inject — only after `agent.inject` accepted
                // the payload, so a rejected inject (empty message,
                // post-cancel) starts no selector at all (review finding 6,
                // park-timing fix). The payload is injected by the TURN LOOP
                // at its next request head, so no handle travels between the
                // inject and run requests any more.
                if injected.is_ok()
                    && let Some(recaller) = &shared.recaller
                {
                    let _started = recaller.start_recall_prefetch(&agent, message);
                    // Contract 160 (2026-09-23 revision): the prose gate
                    // arms on the injected user message — >=3 words enables
                    // the next due derivation.
                    recaller.note_user_prompt(message).await;
                }
                injected.map_err(|e| e.to_string())
            }
        }
        "agent.run" => {
            let mut agent = shared.agent.lock().await;
            if agent.is_cancelled() {
                // A pre-cancelled run must not drive the provider: return the
                // interrupt marker per the protocol, not a -32000 error.
                // Contract 160 (2026-11-03 revision): this arm never drives a
                // turn, so it closes the recall slot itself — the selector an
                // `agent.inject` started has nowhere to land here.
                if let Some(recaller) = &shared.recaller {
                    recaller.finish_recall_prefetch();
                }
                Ok(json!({
                    "ok": true,
                    "events": [interrupt_event()],
                }))
            } else {
                // Subscribe BEFORE the turn so the rows emitted during
                // dispatch are all caught by the drain.
                let mut debug_rx = shared.debug_bus.as_ref().map(|bus| bus.subscribe());
                let outcome = 'run: {
                    match agent.run_turn().await {
                        Ok(mut events) => {
                            // Contract 160: a successful turn feeds the
                            // auto-memory observer (fire-and-forget).
                            if let Some(recaller) = &shared.recaller {
                                recaller.observe(&agent, &events).await;
                            }
                            // Contract 160 (2026-11-03 revision): the payload
                            // was injected by the turn loop at a request head.
                            // The close-out lives after the outcome block, so
                            // it also covers the failed / cancelled arms.
                            // Detached delegations (2026-10-19): rpc is
                            // turn-driven, so a finished child is delivered at
                            // the turn boundary and the follow-up turn rides the
                            // SAME response — the client sees one run's whole
                            // result, never a late unsolicited turn.
                            //
                            // Drain before checking the counter (2026-10-19
                            // review fix): a child pushes its completion and THEN
                            // decrements, so the last child leaves `pending == 0`
                            // with its result still queued; guarding on the
                            // counter dropped exactly that record.
                            loop {
                                let delivery =
                                    shadow_core::subagent::deliver_delegation_completions(
                                        &mut agent,
                                        &mut events,
                                    );
                                for line in delivery.failure_lines() {
                                    crate::err_out(format!("shadow: warning: {line}"));
                                }
                                // C2 chain gate: past the unattended-hop cap the
                                // queue stays put and the chain stops here. rpc is
                                // request-driven, so the held results ride the
                                // next request's boundary.
                                if delivery.chain_refused > 0 {
                                    crate::err_out(format!(
                                        "shadow: warning: {} background delegation completion(s) held \
                                     back — {} consecutive turns were driven by completions \
                                     alone; the next request delivers them",
                                        delivery.chain_refused,
                                        shadow_core::subagent::MAX_UNATTENDED_COMPLETION_CHAIN,
                                    ));
                                    break;
                                }
                                if delivery.delivered == 0 {
                                    if agent
                                        .tool_context()
                                        .subagent()
                                        .is_none_or(|runner| runner.pending_background() == 0)
                                    {
                                        break;
                                    }
                                    let notify = agent
                                        .tool_context()
                                        .subagent()
                                        .and_then(|runner| runner.completion_notify_internal());
                                    if let Some(notify) = notify {
                                        let _ = tokio::time::timeout(
                                            std::time::Duration::from_secs(5),
                                            notify.notified(),
                                        )
                                        .await;
                                    } else {
                                        // A bare runner has no wake source: poll
                                        // at a low rate instead of spinning this
                                        // loop until the child lands.
                                        tokio::time::sleep(std::time::Duration::from_millis(50))
                                            .await;
                                    }
                                    continue;
                                }
                                match agent.run_turn().await {
                                    Ok(mut more) => events.append(&mut more),
                                    Err(shadow_core::agent::LoopError::Cancelled) => {
                                        break 'run Ok(json!({ "ok": false, "interrupted": true }));
                                    }
                                    Err(error) => break 'run Err(error.to_string()),
                                }
                            }
                            // Contract 184 F4 revision (exit reap): rpc owns no
                            // session store, so the background faces ride THIS
                            // response's event face — the last stream a client
                            // sees before the process may exit. REQ-SHADOW-041:
                            // the asyncrewake completions join the same batch;
                            // rpc has no wake face, so the reminder bodies drop
                            // here and their facts ride the events.
                            let mut reaped: Vec<shadow_protocol::Event> = agent
                                .exit_background_harvest()
                                .into_iter()
                                .enumerate()
                                .map(|(index, kind)| {
                                    // 187-F14: the envelope's turn id comes from
                                    // the loop's own counter, not from `events` —
                                    // the tail can be a child-attributed record
                                    // whose turn id is a subagent_id.
                                    agent.parent_envelope(
                                        events.last().map_or(1, |e| e.seq + 1) + index as u64,
                                        kind,
                                    )
                                })
                                .collect();
                            events.append(&mut reaped);
                            break 'run Ok(json!({ "ok": true, "events": events }));
                        }
                        Err(shadow_core::agent::LoopError::Cancelled) => {
                            break 'run Ok(json!({ "ok": false, "interrupted": true }));
                        }
                        Err(e) => break 'run Err(e.to_string()),
                    }
                };
                // Contract 160 (2026-11-03 revision): the recall close-out
                // runs on EVERY outcome. A failed or cancelled run that left
                // its selector alive would settle after the turn, and the
                // next prompt's selector cannot start while one runs — so
                // the stale selection would ride the following run.
                if let Some(recaller) = &shared.recaller {
                    recaller.finish_recall_prefetch();
                }
                // Forwarded AFTER the reap fold and BEFORE the response — the
                // notification frames ride the same serialized outbound lane,
                // so a client sees them ordered before the run's reply. This
                // runs on EVERY outcome: a failed turn's rows are the ones the
                // operator needs, and the old shape dropped them.
                drain_debug_rows(shared, &mut debug_rx);
                outcome
            }
        }
        // Contract 189: the cancel must land while an `agent.run` task still
        // holds the agent mutex — hence the handle, which applies the SAME
        // epoch-advancing protocol as `AgentLoop::cancel` without the lock.
        // The parked question declines in the same step (the tool's cancel
        // race returns Declined; this clears the slot so no dead park
        // survives the turn).
        "agent.cancel" => {
            shared.cancel.cancel();
            let _resolved = shared.question_gate.resolve(QuestionOutcome::Declined);
            Ok(json!({ "ok": true }))
        }
        // One delegation's stop (2026-10-20): narrower than `agent.cancel`,
        // so the client can abandon a single runaway child and keep the run.
        // Reading the running ids needs no mutex beyond the agent's own
        // context handle; a stop mutates the runner's flag table only.
        "agent.stop" => {
            let agent = shared.agent.lock().await;
            let runner = agent
                .tool_context()
                .subagent()
                .cloned()
                .ok_or_else(|| "this session has no subagent runner".to_owned())?;
            let Some(id) = params
                .get("subagent_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
            else {
                let running = runner.running_subagents();
                return Ok(json!({ "ok": true, "running": running }));
            };
            if runner.stop_subagent(id) {
                Ok(json!({ "ok": true, "stopped": id }))
            } else {
                // An unknown or already-finished id is answered as a failed
                // request, not a silent success: a client that believes it
                // stopped a runaway child would stop watching it.
                Err(format!("no running delegation with id `{id}`"))
            }
        }
        "agent.reset" => {
            let agent = shared.agent.lock().await;
            agent.reset();
            // A reset draws the line under the PREVIOUS conversation: a
            // selection still in flight for a pre-reset prompt must never
            // ride a post-reset request (review finding 9 — a stale selection
            // would inject recall for a prompt that no longer exists). The
            // close-out aborts it and clears any settled payload.
            if let Some(recaller) = &shared.recaller {
                recaller.finish_recall_prefetch();
            }
            Ok(json!({ "ok": true }))
        }
        // Contract 189: the answering face — resolves the parked question by
        // its correlation id WITHOUT touching the agent mutex, so the answer
        // lands while the asking turn still runs.
        "agent.answer" => {
            // Every failure rides the unified Err -> envelope path at the
            // function's single error exit (2026-09-11 review fix: no
            // hand-rolled response copies in method arms).
            let call_id = params.get("call_id").and_then(Value::as_str);
            let outcome = params
                .get("outcome")
                .cloned()
                .ok_or_else(|| "agent.answer requires an `outcome`".to_owned())
                .and_then(|value| {
                    serde_json::from_value::<QuestionOutcome>(value)
                        .map_err(|e| format!("invalid `outcome`: {e}"))
                });
            match (call_id, outcome) {
                (Some(call_id), Ok(outcome)) => shared
                    .question_gate
                    .resolve_call(call_id, outcome)
                    .map(|()| json!({ "ok": true })),
                (Some(_) | None, Err(message)) => Err(message),
                (None, Ok(_)) => Err("agent.answer requires a string `call_id`".to_owned()),
            }
        }
        // The rpc mode owns no session store (request-stream driven, the
        // documented exemption from prompt-persistence symmetry, contract
        // 065), so `/compact` here runs the compaction round without session
        // fork or event persistence — the conversation compacts in memory
        // (contract 066).
        "agent.compact" => {
            // The manual-compaction single source in core — the recipe the
            // SDK's `AgentHarness::compact` consumes too (truncating
            // compactor over the RESOLVED window, no provider round, events
            // through the emit anchor so a `post_compact` hook fires here
            // exactly as on the automatic rounds, contract 184 F3).
            let wired = shared
                .agent
                .lock()
                .await
                .manual_compaction_round()
                .await
                .map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "events": wired }))
        }
        // Contract 183: the MCP presentation increment over rpc — the same
        // reports the interactive `/mcp` panel shows, as JSON. Static
        // startup data: servers connect once at wiring, so the snapshot is
        // taken there and carried through.
        "mcp.servers" => Ok(json!({ "servers": *shared.mcp_reports })),
        other => Err(rpc::unknown_method_message(other)),
    }
}

/// The interrupt-marker event reported for a run after cancel (protocol.md):
/// the single [`shadow_protocol::interrupt_marker`] constructor both
/// transports share (SD-3) — a REAL `Event` (type discriminator + the
/// seq/ts/turn_id envelope), serialized through serde. A language-agnostic
/// client deserializing `events` as `Event` succeeds on either transport.
fn interrupt_event() -> Value {
    serde_json::to_value(shadow_protocol::interrupt_marker(1))
        .expect("the interrupt marker serializes to JSON")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use shadow_core::agent::{AgentLoop, ScriptedProvider};
    use shadow_core::builtin::builtin_registry;
    use shadow_core::toolkit::ToolContext;
    use shadow_protocol::QuestionPayload;
    use shadow_provider::Provider;

    #[tokio::test]
    async fn test_rpc_wires_task_identity() {
        // Contract 174 revision (2026-09-24 review fix): the synthesized
        // identity makes the task tools usable on this pillar — the write
        // lands in the companion store and NO session JSONL is created
        // (contract 065 exemption preserved).
        use shadow_core::toolkit::Tool;
        let dir = std::env::temp_dir().join(format!(
            "shadow-rpc-task-identity-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock reads")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("dir creates");
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("m", vec![vec![]]));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, Arc::clone(&context));
        let sid = super::wire_task_identity(&context, &mut agent, None, &dir).await;
        assert!(!sid.is_empty(), "a synthesized identity is wired");
        let out: shadow_core::toolkit::ToolOutput = shadow_core::builtin::TaskCreateTool
            .run(
                &context,
                serde_json::json!({"subject": "over rpc", "description": "d"}),
            )
            .await
            .expect("the synthesized identity answers the task tools");
        assert!(out.text.contains("#1"), "{}", out.text);
        let sessions = dir.join(".shadow").join("sessions");
        assert!(
            sessions.join(format!("{sid}.todo.json")).exists(),
            "the companion store is written"
        );
        assert!(
            !sessions
                .join(shadow_rollout::session_file_name(&sid))
                .exists(),
            "no session JSONL for the synthesized id"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    use serde_json::json;

    use super::{RpcShared, dispatch_line, question_gate_for, spawn_dispatch_worker};

    /// Answers one REQUEST line through the wire policy single source: the
    /// test face of what the production worker and immediate arms consume
    /// from `rpc::respond`. Every caller passes a non-notification line, so
    /// the response is required.
    async fn answer_line(shared: &RpcShared, line: &str) -> String {
        let mut dispatch = super::SharedDispatch { shared };
        shadow_protocol::rpc::respond_line(line, &mut dispatch)
            .await
            .expect("a request line is always answered")
    }

    /// A shared fixture with a capturing writer: every outbound line
    /// (responses AND notifications) lands in the recorded vec.
    struct Fixture {
        shared: RpcShared,
        written: Arc<std::sync::Mutex<Vec<String>>>,
    }

    fn shared_agent(provider: Arc<dyn Provider>) -> AgentLoop {
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        AgentLoop::new(provider, registry, context)
    }

    fn fixture(agent: AgentLoop) -> Fixture {
        let written: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = Arc::clone(&written);
        let writer: super::LineWriter = Arc::new(move |line: &str| {
            capture.lock().expect("written vec").push(line.to_owned());
        });
        let out_lane = super::LineSink::new(Arc::clone(&writer));
        let question_gate = question_gate_for(out_lane.clone());
        let cancel = agent.cancel_handle();
        Fixture {
            shared: RpcShared {
                agent: Arc::new(tokio::sync::Mutex::new(agent)),
                recaller: None,
                mcp_reports: Arc::new(Vec::new()),
                out: out_lane,
                question_gate,
                cancel,
                debug_bus: None,
            },
            written,
        }
    }

    fn agent() -> AgentLoop {
        shared_agent(Arc::new(ScriptedProvider::new("rpc", Vec::new())))
    }

    #[tokio::test]
    async fn test_rpc_debug_rows_survive_a_failed_turn() {
        // The drain used to live INSIDE the successful-turn arm, so a failing
        // or cancelled turn returned before it and its rows were dropped with
        // the receiver — exactly the diagnostics an operator needs when a turn
        // fails (the loop's `turn outcome=<class>` row and the provider's
        // retry/error rows). The frame must arrive even though the reply is an
        // error.
        let bus = Arc::new(shadow_debug::BroadcastSink::new(
            shadow_debug::DebugLevel::Trace,
            64,
        ));
        let sink: shadow_provider::DebugSink =
            std::sync::Arc::clone(&bus) as shadow_provider::DebugSink;
        let scripted = ScriptedProvider::failing("rpc", "upstream refused").with_debug_sink(sink);
        let mut fixture = fixture(shared_agent(Arc::new(scripted)));
        fixture.shared.debug_bus = Some(bus);
        let reply = answer_line(
            &fixture.shared.clone(),
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.run"}"#,
        )
        .await;
        assert!(reply.contains("error"), "the turn fails: {reply}");
        let written = fixture.written.lock().expect("written vec").clone();
        assert!(
            written
                .iter()
                .any(|line| line.contains(r#""method":"agent.debug""#)),
            "a failed turn still forwards its debug rows: {written:?}"
        );
    }

    #[tokio::test]
    async fn test_rpc_debug_notification_forwarded() {
        // Contract 191: a --debug rpc session forwards the provider's
        // request trace as an `agent.debug` notification frame on the
        // outbound lane, ordered BEFORE the run's reply.
        // One broadcast sink feeds the provider AND the rpc drain: the
        // production shape is a Tee, but a single fan-out is enough to prove
        // the notification path.
        let bus = Arc::new(shadow_debug::BroadcastSink::new(
            shadow_debug::DebugLevel::Trace,
            64,
        ));
        let sink: shadow_provider::DebugSink =
            std::sync::Arc::clone(&bus) as shadow_provider::DebugSink;
        let scripted = ScriptedProvider::new(
            "rpc",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
        )
        .with_debug_sink(sink);
        let mut fixture = fixture(shared_agent(Arc::new(scripted)));
        fixture.shared.debug_bus = Some(bus);
        let reply = answer_line(
            &fixture.shared.clone(),
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.run"}"#,
        )
        .await;
        let written = fixture.written.lock().expect("written vec").clone();
        let notification = written
            .iter()
            .find(|line| line.contains(r#""method":"agent.debug""#))
            .expect("an agent.debug notification frame fires");
        let value: serde_json::Value =
            serde_json::from_str(notification).expect("the frame is JSON");
        assert_eq!(value["jsonrpc"], "2.0");
        assert_eq!(
            value["params"]["channel"], "provider",
            "the provider request row forwards"
        );
        assert!(
            value["params"]["message"]
                .as_str()
                .expect("message is a string")
                .contains("model=rpc"),
            "the summary names the model: {value}"
        );
        // The direct-handle path under test returns the reply by value; on
        // the shared lane ONLY the notification frame appears here. In the
        // production dispatch worker the reply is written AFTER `handle`
        // returns, so an `agent.debug` frame always precedes its run's
        // reply on the lane.
        assert_eq!(
            written.len(),
            1,
            "the lane carries exactly the notification: {written:?}"
        );
        assert!(!reply.is_empty(), "the reply returns through the value");
    }

    #[tokio::test]
    async fn test_rpc_run_response_harvests_rewake_completion() {
        // Contract 184 F4 + REQ-SHADOW-041: the run response is rpc's
        // drain face — a completion sitting in the runner queue when the
        // turn ends rides THIS response's event list (the residual the
        // 6aec668 review left: rpc and serve had no drain face at all).
        struct TempDir(std::path::PathBuf);
        impl TempDir {
            fn new(tag: &str) -> Self {
                let path = std::env::temp_dir().join(format!(
                    "shadow-rpc-tail-{tag}-{}-{}",
                    std::process::id(),
                    chrono::Utc::now().timestamp_subsec_nanos()
                ));
                std::fs::create_dir_all(&path).expect("dir creates");
                Self(path)
            }
        }
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = TempDir::new("rewake");
        let marker = dir.0.join("rewake-marker");
        let marker_text = marker.display().to_string();
        let mut registry_hooks = shadow_hooks::HookRegistry::new();
        registry_hooks.add(shadow_hooks::Hook::new(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PostToolUse,
                shadow_hooks::HookCommand::Command(shadow_hooks::HookCommand::shell_argv(
                    &format!("echo done > {marker_text}"),
                )),
            )
            .mode(shadow_hooks::HookMode::AsyncRewake),
        ));
        let mut agent = shared_agent(Arc::new(ScriptedProvider::new(
            "rpc-rewake",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "ok".to_owned(),
            }]],
        )));
        agent.enable_hooks(shadow_hooks::HookRunner::new(Arc::new(registry_hooks)));
        let fixture = fixture(agent);
        {
            // The fire is the host face; the MARKER FILE is the completion
            // observation (the queue must stay UNTOUCHED — the harvest is
            // the face under test, and take-away polling would eat the
            // notice before the response can drain it).
            let agent = fixture.shared.agent.lock().await;
            let context = shadow_hooks::HookContext {
                cwd: dir.0.clone(),
                ..shadow_hooks::HookContext::default()
            };
            agent
                .fire_host_event(shadow_hooks::HookEvent::PostToolUse, context)
                .await
                .expect("the host face fires");
        };
        // The marker proves the child ran; the REGISTRY drain proves the
        // notice is enqueued — the runner pushes the notice before its
        // "ok" self-removal, so len()==0 is a deterministic
        // "notice landed" signal (no take-away poll, the harvest is the
        // face under test).
        let runner = {
            let agent = fixture.shared.agent.lock().await;
            agent.hook_runner_handle()
        };
        let mut drained = false;
        for _ in 0..100 {
            if marker.exists()
                && runner
                    .as_ref()
                    .is_some_and(|runner| runner.in_flight_len() == 0)
            {
                drained = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(drained, "the background dispatch completes (marker lands)");
        let reply = answer_line(
            &fixture.shared.clone(),
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.run"}"#,
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&reply).expect("the reply is json");
        let events = value["result"]["events"]
            .as_array()
            .expect("the event list");
        let rewakes: Vec<_> = events
            .iter()
            .filter(|event| event.to_string().contains("hook_rewake"))
            .collect();
        assert_eq!(
            rewakes.len(),
            1,
            "the harvest lands the completion on the response face"
        );
    }

    /// A throwaway memory store under the system temp dir, removed by the
    /// caller when the test ends (the rpc-side tests need a recaller only
    /// for wiring; the store stays empty).
    fn memory_store_fixture(tag: &str) -> (shadow_memory::MemoryStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("shadow-rpc-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp project dir");
        let store = shadow_memory::MemoryStore::open(&dir).expect("store opens");
        (store, dir)
    }

    fn ask_provider() -> Arc<dyn Provider> {
        // Turn 1: the model asks; turn 2 (post-answer): final text.
        Arc::new(ScriptedProvider::new(
            "rpc-ask",
            vec![
                vec![shadow_provider::ProviderChunk::ToolCall {
                    call_id: "call-q".to_owned(),
                    tool_name: "AskUserQuestion".to_owned(),
                    arguments: serde_json::json!({
                        "questions": [{
                            "question": "Which layout?",
                            "header": "layout",
                            "options": [
                                { "label": "sidebar", "description": "left list" },
                                { "label": "tabs", "description": "top tabs" }
                            ]
                        }]
                    }),
                }],
                vec![shadow_provider::ProviderChunk::Text {
                    text: "done".to_owned(),
                }],
            ],
        ))
    }

    /// The ask fixture: an agent whose scripted provider asks one
    /// AskUserQuestion, wired with the fixture's capturing question gate —
    /// the context's gate IS the shared state's gate.
    fn ask_fixture() -> Fixture {
        let written: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = Arc::clone(&written);
        let writer: super::LineWriter = Arc::new(move |line: &str| {
            capture.lock().expect("written vec").push(line.to_owned());
        });
        let out_lane = super::LineSink::new(Arc::clone(&writer));
        let question_gate = question_gate_for(out_lane.clone());
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(
            ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
                .with_question(
                    Arc::clone(&question_gate) as Arc<dyn shadow_core::toolkit::QuestionGate>
                ),
        );
        let agent = AgentLoop::new(ask_provider(), registry, context);
        let cancel = agent.cancel_handle();
        Fixture {
            shared: RpcShared {
                agent: Arc::new(tokio::sync::Mutex::new(agent)),
                recaller: None,
                mcp_reports: Arc::new(Vec::new()),
                out: out_lane,
                question_gate,
                cancel,
                debug_bus: None,
            },
            written,
        }
    }

    async fn wait_for_notification(fixture: &Fixture, needle: &str) -> String {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                for line in fixture.written.lock().expect("written").iter() {
                    if line.contains(needle) {
                        return line.clone();
                    }
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("notification containing `{needle}` never arrived"))
    }

    #[test]
    fn test_invalid_rpc_payload() {
        let fixture = fixture(agent());
        let response = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(answer_line(&fixture.shared, "{not json}"));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["error"]["code"], -32700);
    }

    #[test]
    fn test_rpc_ping() {
        let fixture = fixture(agent());
        let response = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(answer_line(
                &fixture.shared,
                r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            ));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["id"], 1);
        assert_eq!(value["result"]["ok"], true);
    }

    #[test]
    fn test_rpc_unknown_method() {
        let fixture = fixture(agent());
        let response = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(answer_line(
                &fixture.shared,
                r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#,
            ));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["error"]["code"], -32000);
    }

    #[tokio::test]
    async fn test_rpc_post_cancel_semantics_match_protocol() {
        // After agent.cancel: run returns the interrupt marker without
        // driving the provider, and inject is rejected until reset
        // (protocol.md / cases.jsonl `inject-after-cancel-rejected`).
        let fixture = fixture(agent());
        let cancel = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.cancel"}"#,
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&cancel).expect("cancel response is JSON");
        assert_eq!(value["result"]["ok"], true);
        let run = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#,
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&run).expect("run response is JSON");
        assert_eq!(
            value["result"]["ok"], true,
            "a pre-cancelled run is ok:true with the interrupt marker: {value}"
        );
        // SD-3: the marker is a REAL Event (the shared constructor) — type
        // discriminator + the full envelope, deserializable by any
        // language-agnostic client.
        let marker = &value["result"]["events"][0];
        assert_eq!(marker["kind"]["type"], "error");
        assert_eq!(marker["kind"]["kind"], "interrupted");
        assert_eq!(marker["turn_id"], "interrupt");
        assert!(
            marker["ts"].is_string(),
            "a real Event carries its timestamp: {value}"
        );
        let inject = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":3,"method":"agent.inject","params":{"message":"hi"}}"#,
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&inject).expect("inject response is JSON");
        assert_eq!(
            value["error"]["code"], -32000,
            "inject after cancel is rejected: {value}"
        );
        assert!(
            value["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("cannot inject after cancel")),
            "names the protocol message: {value}"
        );
        let reset = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":4,"method":"agent.reset"}"#,
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&reset).expect("reset response is JSON");
        assert_eq!(value["result"]["ok"], true);
    }

    #[test]
    fn test_rpc_cancel_during_parked_turn_189() {
        test_rpc_cancel_during_parked_turn();
    }

    #[tokio::test]
    async fn test_rpc_cancel_during_parked_turn() {
        // A parked question turn is interrupted by a CONCURRENT cancel line:
        // the cancel handler never waits on the run's agent mutex (the
        // CancelHandle), the run returns the interrupted result promptly,
        // and the dropped park declines.
        let fixture = ask_fixture();
        let run_shared = fixture.shared.clone();
        let inject = answer_line(
            &run_shared,
            r#"{"jsonrpc":"2.0","id":0,"method":"agent.inject","params":{"message":"pick"}}"#,
        )
        .await;
        assert!(
            inject.contains("\"ok\":true"),
            "inject seeds the turn: {inject}"
        );
        let run_handle = tokio::spawn(async move {
            answer_line(
                &run_shared,
                r#"{"jsonrpc":"2.0","id":1,"method":"agent.run"}"#,
            )
            .await
        });
        // Wait for the park, then cancel concurrently.
        wait_for_notification(&fixture, "agent.question").await;
        let cancel = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.cancel"}"#,
        )
        .await;
        assert!(
            cancel.contains("\"ok\":true"),
            "cancel answers while parked"
        );
        let response = tokio::time::timeout(Duration::from_secs(5), run_handle)
            .await
            .expect("run settles after cancel")
            .expect("task joins");
        assert!(
            response.contains("\"interrupted\":true"),
            "the parked turn ends interrupted: {response}"
        );
        // The cancelled park unwound as Declined: nothing stays parked.
        assert!(
            fixture
                .shared
                .question_gate
                .resolve(shadow_protocol::QuestionOutcome::Declined)
                .is_none(),
            "the cancelled turn's park is gone (resolved Declined by the cancel race)"
        );
    }

    #[tokio::test]
    async fn test_rpc_notification_no_response() {
        // A JSON-RPC 2.0 notification (no `id`) must not be answered: the
        // server processes it and writes no response line (contract 052).
        let fixture = fixture(agent());
        let response = {
            let mut dispatch = super::SharedDispatch {
                shared: &fixture.shared,
            };
            shadow_protocol::rpc::respond_line(
                r#"{"jsonrpc":"2.0","method":"ping"}"#,
                &mut dispatch,
            )
            .await
        };
        assert!(
            response.is_none(),
            "a notification produces no response: {response:?}"
        );
        assert!(
            fixture.written.lock().expect("written").is_empty(),
            "nothing was written for the notification"
        );
    }

    #[tokio::test]
    async fn test_rpc_batch_processed_per_element() {
        // A batch request (top-level array) is processed element-by-element
        // and answered with an element-level response array — not a -32700
        // parse error (contract 052).
        let fixture = fixture(agent());
        let response = answer_line(
            &fixture.shared,
            r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},{"jsonrpc":"2.0","id":2,"method":"nope"}]"#,
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&response).expect("batch response is JSON");
        assert!(
            value.is_array(),
            "a batch is answered with an array: {value}"
        );
        assert_eq!(value.as_array().expect("array").len(), 2);
        assert_eq!(value[0]["id"], 1);
        assert_eq!(value[0]["result"]["ok"], true);
        assert_eq!(value[1]["id"], 2);
        assert_eq!(value[1]["error"]["code"], -32000);
    }

    #[tokio::test]
    async fn test_rpc_park_only_after_inject_validation() {
        // Contract 160 revision (review fix): a REJECTED inject (empty
        // message) must not park a recall prefetch — no parked handle may
        // survive to be consumed by an unrelated later run.
        let agent = agent();
        let (store, dir) = memory_store_fixture("rpc-park-timing");
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("rpc-recall", Vec::new()));
        let registry = Arc::new(builtin_registry());
        let recaller = std::sync::Arc::new(shadow_core::memory::MemoryRecaller::new(
            store,
            shadow_config::MemorySettings {
                auto_extract: false,
                extract_every_n_turns: 1,
                ..shadow_config::MemorySettings::default()
            },
            provider,
            &agent,
            registry,
            shadow_core::subagent::ChildBoundary::default(),
            String::new(),
        ));
        let cancel = agent.cancel_handle();
        let fixture = Fixture {
            shared: RpcShared {
                agent: Arc::new(tokio::sync::Mutex::new(agent)),
                recaller: Some(Arc::clone(&recaller)),
                mcp_reports: Arc::new(Vec::new()),
                out: super::LineSink::new(Arc::new(|_line: &str| {})),
                question_gate: question_gate_for(super::LineSink::new(Arc::new(|_line: &str| {}))),
                cancel,
                debug_bus: None,
            },
            written: Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        // An empty message: inject rejects it; the park must not happen.
        let response = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.inject","params":{"message":""}}"#,
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&response).expect("JSON");
        assert!(
            value["error"].is_object(),
            "the empty inject is rejected: {value}"
        );
        assert!(
            !recaller.recall_settled(),
            "a rejected inject starts no selector (nothing can settle)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one linear fixture assembly + three-phase park/consume/reset script; splitting would separate the fixture from the behavior it pins"
    )]
    #[tokio::test]
    async fn test_rpc_run_paths_consume_parked_or_clear_on_reset() {
        // Contract 160 second revision (findings 2/9/12): a successful run
        // consumes the parked prefetch exactly like the batch face; reset
        // clears the parked slot.
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(
            "rpc-recall",
            vec![
                // Response slot 0: the recall SELECTOR's reply (the seeded
                // stem — the test yields after the inject so the spawned
                // selector claims this slot before the main run).
                vec![shadow_provider::ProviderChunk::Text {
                    text: "user-role".to_owned(),
                }],
                // Response slot 1: the main run's answer.
                vec![shadow_provider::ProviderChunk::Text {
                    text: "answer".to_owned(),
                }],
            ],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let agent = AgentLoop::new(Arc::clone(&provider), Arc::clone(&registry), context);
        let (store, dir) = memory_store_fixture("rpc-park-consume");
        store
            .append(&shadow_memory::MemoryEntry {
                name: "user-role".to_owned(),
                description: "who the user is".to_owned(),
                kind: shadow_memory::MemoryType::User,
                body: "data scientist".to_owned(),
            })
            .expect("append");
        let cancel = agent.cancel_handle();
        let recaller = Arc::new(shadow_core::memory::MemoryRecaller::new(
            store,
            shadow_config::MemorySettings {
                auto_extract: false,
                extract_every_n_turns: 1,
                ..shadow_config::MemorySettings::default()
            },
            Arc::clone(&provider),
            &agent,
            registry,
            shadow_core::subagent::ChildBoundary::default(),
            String::new(),
        ));
        // Contract 160 (2026-11-03 revision): the port rides the loop's
        // context, so the run's request head takes the payload — the same
        // install the real assembly performs.
        assert!(
            agent.set_recall_source(Arc::clone(&recaller) as _),
            "the recall port attaches once"
        );
        let fixture = Fixture {
            shared: RpcShared {
                agent: Arc::new(tokio::sync::Mutex::new(agent)),
                recaller: Some(Arc::clone(&recaller)),
                mcp_reports: Arc::new(Vec::new()),
                out: super::LineSink::new(Arc::new(|_line: &str| {})),
                question_gate: question_gate_for(super::LineSink::new(Arc::new(|_line: &str| {}))),
                cancel,
                debug_bus: None,
            },
            written: Arc::new(std::sync::Mutex::new(Vec::new())),
        };
        // A validated inject parks a prefetch (multi-word message, one
        // seeded topic).
        let injected = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.inject","params":{"message":"what role does the user have"}}"#,
        )
        .await;
        assert!(
            injected.contains("\"ok\":true"),
            "the validated inject parks: {injected}"
        );
        // Sleep so the spawned selector task claims response slot 0 (the
        // stem) before the run's own request — deterministic settlement.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            recaller.recall_settled(),
            "the selector settled during the inject round trip"
        );
        let response = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#,
        )
        .await;
        assert!(
            response.contains("\"ok\":true"),
            "the run succeeds: {response}"
        );
        assert!(
            response.contains("recalled memory"),
            "the settled recall payload was injected and its event rides the \
             run response (finding 2: the run path consumes): {response}"
        );
        assert!(
            !recaller.recall_settled(),
            "the turn loop took the settled payload (nothing stale survives)"
        );
        // A second inject parks again; cancel + reset MUST clear the slot
        // (finding 9).
        let _ = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":3,"method":"agent.inject","params":{"message":"what else does the user do"}}"#,
        )
        .await;
        let _ = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":4,"method":"agent.cancel"}"#,
        )
        .await;
        let _ = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":5,"method":"agent.reset"}"#,
        )
        .await;
        assert!(
            !recaller.recall_settled(),
            "agent.reset clears any settled payload and aborts the selector"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_rpc_mcp_servers_increment() {
        // Contract 183 revision: the `mcp.servers` method exposes the wiring
        // reports as JSON — name, transport, trust and the post-guard tool
        // list, each tool a {name, description} summary.
        let reports = vec![shadow_mcp::McpServerReport {
            name: "docs-rs".to_owned(),
            transport: "stdio",
            trusted: false,
            toolset_changed: false,
            tools: vec![
                shadow_mcp::McpToolSummary {
                    name: "a".to_owned(),
                    description: "does A".to_owned(),
                },
                shadow_mcp::McpToolSummary {
                    name: "b".to_owned(),
                    description: String::new(),
                },
            ],
        }];
        let mut fixture = fixture(agent());
        fixture.shared.mcp_reports = Arc::new(reports);
        let response = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(answer_line(
                &fixture.shared,
                r#"{"jsonrpc":"2.0","id":9,"method":"mcp.servers"}"#,
            ));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        let servers = value
            .pointer("/result/servers")
            .and_then(|v| v.as_array())
            .expect("servers array present");
        assert_eq!(servers.len(), 1, "{value}");
        let server = &servers[0];
        assert_eq!(server["name"], "docs-rs");
        assert_eq!(server["transport"], "stdio");
        assert_eq!(server["trusted"], false);
        assert_eq!(server["tools"].as_array().map(Vec::len), Some(2));
        assert_eq!(server["tools"][0]["name"], "a");
        assert_eq!(server["tools"][0]["description"], "does A");
    }

    #[tokio::test]
    async fn test_rpc_question_notification_and_answer() {
        // Contract 189: the park emits an `agent.question` notification
        // (no id) whose params carry the ToolCall's real call_id plus the
        // questions; `agent.answer` resolves it; the run's response then
        // carries the answered ToolResult.
        let fixture = ask_fixture();
        let inject = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":0,"method":"agent.inject","params":{"message":"pick"}}"#,
        )
        .await;
        assert!(inject.contains("\"ok\":true"));
        let run_shared = fixture.shared.clone();
        let run_handle = tokio::spawn(async move {
            answer_line(
                &run_shared,
                r#"{"jsonrpc":"2.0","id":1,"method":"agent.run"}"#,
            )
            .await
        });
        let notification = wait_for_notification(&fixture, "agent.question").await;
        let value: serde_json::Value =
            serde_json::from_str(&notification).expect("notification is JSON");
        assert!(
            value.get("id").is_none(),
            "a notification carries no id: {notification}"
        );
        assert_eq!(value["method"], "agent.question");
        assert_eq!(
            value["params"]["call_id"], "call-q",
            "the correlation id is the ToolCall's real id: {notification}"
        );
        assert_eq!(
            value["params"]["questions"][0]["header"], "layout",
            "the questions ride the params: {notification}"
        );
        // Answering resolves the park and the turn completes with the
        // answered result.
        let answer = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.answer","params":{
                "call_id": "call-q",
                "outcome": { "kind": "answered", "answers": [
                    { "question": "Which layout?", "answer": "sidebar" }
                ]}
            }}"#,
        )
        .await;
        assert!(
            answer.contains("\"ok\":true"),
            "the answer is accepted: {answer}"
        );
        let response = tokio::time::timeout(Duration::from_secs(5), run_handle)
            .await
            .expect("run completes after the answer")
            .expect("task joins");
        assert!(response.contains("\"ok\":true"), "run ok: {response}");
        assert!(
            response.contains("User has answered your questions:"),
            "the answered ToolResult rides the run response: {response}"
        );
        // The questions round-trip through the shared wire type.
        let payload: QuestionPayload =
            serde_json::from_value(json!({ "questions": value["params"]["questions"] }))
                .expect("the params questions are the shared QuestionPayload");
        assert_eq!(payload.questions[0].header, "layout");
    }

    #[tokio::test]
    async fn test_rpc_answer_declined() {
        // A declined answer resolves the park; the turn's ToolResult carries
        // the CC refusal constant.
        let fixture = ask_fixture();
        let _ = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":0,"method":"agent.inject","params":{"message":"pick"}}"#,
        )
        .await;
        let run_shared = fixture.shared.clone();
        let run_handle = tokio::spawn(async move {
            answer_line(
                &run_shared,
                r#"{"jsonrpc":"2.0","id":1,"method":"agent.run"}"#,
            )
            .await
        });
        wait_for_notification(&fixture, "agent.question").await;
        let answer = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.answer","params":{
                "call_id": "call-q",
                "outcome": { "kind": "declined" }
            }}"#,
        )
        .await;
        assert!(answer.contains("\"ok\":true"));
        let response = tokio::time::timeout(Duration::from_secs(5), run_handle)
            .await
            .expect("run settles")
            .expect("task joins");
        assert!(
            response.contains("The user doesn't want to proceed with this tool use."),
            "the refusal constant rides the ToolResult: {response}"
        );
    }

    #[tokio::test]
    async fn test_rpc_concurrent_answer_during_run() {
        // The answer line is dispatched WHILE the run holds the agent mutex
        // and parks: no per-line deadlock — the answer lands and the parked
        // turn completes (the run response carries the answered result).
        let fixture = ask_fixture();
        let _ = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":0,"method":"agent.inject","params":{"message":"pick"}}"#,
        )
        .await;
        let run_shared = fixture.shared.clone();
        let run_handle = tokio::spawn(async move {
            answer_line(
                &run_shared,
                r#"{"jsonrpc":"2.0","id":1,"method":"agent.run"}"#,
            )
            .await
        });
        wait_for_notification(&fixture, "agent.question").await;
        // The run task is parked holding the mutex; answer concurrently.
        let answer = tokio::spawn({
            let shared = fixture.shared.clone();
            async move {
                answer_line(
                    &shared,
                    r#"{"jsonrpc":"2.0","id":2,"method":"agent.answer","params":{
                        "call_id": "call-q",
                        "outcome": { "kind": "answered", "answers": [
                            { "question": "Which layout?", "answer": "tabs" }
                        ]}
                    }}"#,
                )
                .await
            }
        });
        let answer = tokio::time::timeout(Duration::from_secs(5), answer)
            .await
            .expect("the answer line is processed concurrently")
            .expect("task joins");
        assert!(answer.contains("\"ok\":true"));
        let response = tokio::time::timeout(Duration::from_secs(5), run_handle)
            .await
            .expect("the parked run completes")
            .expect("task joins");
        assert!(response.contains("User has answered your questions:"));
    }

    #[tokio::test]
    async fn test_rpc_answer_unknown_call_id_errors() {
        // An agent.answer with an unknown call_id errors and leaves the
        // in-flight park untouched.
        let fixture = ask_fixture();
        let _ = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":0,"method":"agent.inject","params":{"message":"pick"}}"#,
        )
        .await;
        let run_shared = fixture.shared.clone();
        let run_handle = tokio::spawn(async move {
            answer_line(
                &run_shared,
                r#"{"jsonrpc":"2.0","id":1,"method":"agent.run"}"#,
            )
            .await
        });
        wait_for_notification(&fixture, "agent.question").await;
        let bogus = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.answer","params":{
                "call_id": "not-a-real-call",
                "outcome": { "kind": "declined" }
            }}"#,
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&bogus).expect("JSON");
        assert_eq!(
            value["error"]["code"], -32000,
            "unknown call_id is a -32000 error: {bogus}"
        );
        // The real park survives: answering the real id still completes the
        // run (the bogus answer did not consume it).
        let answer = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":3,"method":"agent.answer","params":{
                "call_id": "call-q",
                "outcome": { "kind": "answered", "answers": [
                    { "question": "Which layout?", "answer": "sidebar" }
                ]}
            }}"#,
        )
        .await;
        assert!(
            answer.contains("\"ok\":true"),
            "the real park is intact: {answer}"
        );
        let response = tokio::time::timeout(Duration::from_secs(5), run_handle)
            .await
            .expect("run completes")
            .expect("task joins");
        assert!(response.contains("User has answered your questions:"));
    }

    #[tokio::test]
    async fn test_rpc_answer_invalid_params_rejected() {
        // Missing call_id / missing outcome each yield a parameter error.
        let fixture = fixture(agent());
        let missing_id = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.answer","params":{
                "outcome": { "kind": "declined" }
            }}"#,
        )
        .await;
        assert!(
            missing_id.contains("call_id") && missing_id.contains("-32000"),
            "missing call_id rejected: {missing_id}"
        );
        let missing_outcome = answer_line(
            &fixture.shared,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.answer","params":{
                "call_id": "call-q"
            }}"#,
        )
        .await;
        assert!(
            missing_outcome.contains("outcome") && missing_outcome.contains("-32000"),
            "missing outcome rejected: {missing_outcome}"
        );
    }
    fn one_turn_agent() -> AgentLoop {
        // One scripted text turn: a queued `agent.run` completes ok with the
        // turn's events (the pipeline-order fixtures).
        shared_agent(Arc::new(ScriptedProvider::new(
            "rpc-order",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "done".to_owned(),
            }]],
        )))
    }

    fn written_lines(fixture: &Fixture) -> Vec<serde_json::Value> {
        fixture
            .written
            .lock()
            .expect("written")
            .iter()
            .map(|line| serde_json::from_str(line).expect("outbound line is JSON"))
            .collect()
    }

    #[tokio::test]
    async fn test_rpc_pipeline_order_preserved() {
        // Pipelined state methods keep stdin arrival order as EFFECT order
        // and as RESPONSE order (2026-09-11 review fix: the ordered queue
        // restores the serial-era FIFO the per-line spawn had lost — an
        // inject+run pipeline can no longer run the turn first).
        let fixture = fixture(one_turn_agent());
        let (queue, worker) = spawn_dispatch_worker(&fixture.shared);
        dispatch_line(
            &fixture.shared,
            &queue,
            shadow_protocol::rpc::classify(
                r#"{"jsonrpc":"2.0","id":1,"method":"agent.inject","params":{"message":"hello"}}"#,
            ),
        )
        .await;
        dispatch_line(
            &fixture.shared,
            &queue,
            shadow_protocol::rpc::classify(r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#),
        )
        .await;
        drop(queue);
        let _unused = worker.await;

        let lines = written_lines(&fixture);
        let position = |id: i64| {
            lines
                .iter()
                .position(|value| value.get("id") == Some(&serde_json::json!(id)))
                .unwrap_or_else(|| panic!("response for id {id} missing: {lines:?}"))
        };
        let (inject_at, run_at) = (position(1), position(2));
        assert!(
            inject_at < run_at,
            "inject responds before the run it precedes: {lines:?}"
        );
        assert_eq!(lines[inject_at]["result"]["ok"], true, "inject accepted");
        assert_eq!(lines[run_at]["result"]["ok"], true, "the run completed");
        assert!(
            lines[run_at]["result"].get("interrupted").is_none(),
            "the run drove the provider (no misordered cancel poisoning): {:?}",
            lines[run_at]
        );
    }

    #[tokio::test]
    async fn test_rpc_cancel_then_reset_recovers() {
        // A cancel with nothing in flight parks the documented
        // cancelled-until-reset state; the ordered queue guarantees the
        // FOLLOWING reset clears it BEFORE the queued run starts — the
        // cancel/reset/run pipeline recovers, and a late cancel can never
        // land on a later turn (the reordering defect the per-line spawn
        // introduced, 2026-09-11 review fix).
        let fixture = fixture(one_turn_agent());
        let (queue, worker) = spawn_dispatch_worker(&fixture.shared);
        dispatch_line(
            &fixture.shared,
            &queue,
            shadow_protocol::rpc::classify(r#"{"jsonrpc":"2.0","id":1,"method":"agent.cancel"}"#),
        )
        .await;
        dispatch_line(
            &fixture.shared,
            &queue,
            shadow_protocol::rpc::classify(r#"{"jsonrpc":"2.0","id":2,"method":"agent.reset"}"#),
        )
        .await;
        dispatch_line(
            &fixture.shared,
            &queue,
            shadow_protocol::rpc::classify(r#"{"jsonrpc":"2.0","id":3,"method":"agent.run"}"#),
        )
        .await;
        drop(queue);
        let _unused = worker.await;

        let lines = written_lines(&fixture);
        let response = |id: i64| {
            lines
                .iter()
                .find(|value| value.get("id") == Some(&serde_json::json!(id)))
                .unwrap_or_else(|| panic!("response for id {id} missing: {lines:?}"))
                .clone()
        };
        assert_eq!(response(1)["result"]["ok"], true, "cancel accepted");
        assert_eq!(response(2)["result"]["ok"], true, "reset accepted");
        let run = response(3);
        assert_eq!(run["result"]["ok"], true, "the post-reset run completes");
        assert!(
            run["result"].get("interrupted").is_none(),
            "no stale cancel poisons the new turn: {run:?}"
        );
    }
    #[test]
    fn test_protocol_doc_marks_question_methods_rpc_only() {
        // Contract 189 revision: the shared protocol doc's method table must
        // carry the transport-face annotation — agent.question/agent.answer
        // are implemented by the shadow rpc transport; the shadow-sdk
        // in-process harness's gate injection is a later contract. An
        // embedder reading the table must not expect the SDK face to answer.
        let doc = std::fs::read_to_string("../../docs/protocol/protocol.md")
            .expect("protocol doc readable from the crate test cwd");
        assert!(
            doc.contains("agent.answer"),
            "the method table documents agent.answer"
        );
        assert!(
            doc.contains("仅 shadow rpc 传输面实现"),
            "agent.answer carries the rpc-only transport annotation: find it in `{doc}`"
        );
        assert!(
            doc.contains("混合分发"),
            "the mixed-dispatch section describes the ordered-queue model"
        );
    }

    #[tokio::test]
    async fn test_rpc_transport_implements_full_vocabulary() {
        // SD-1 single-source guard: this transport implements EVERY frozen
        // vocabulary entry — no name may answer as unknown. (The SDK
        // reference face mirrors this with the Shared-subset guard in
        // `shadow-sdk`'s `test_rpc_method_table_matches_vocabulary`.)
        for method in shadow_protocol::rpc::RPC_METHODS {
            let fixture = fixture(agent());
            let line = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{}"}}"#, method.name);
            let response = answer_line(&fixture.shared, &line).await;
            let value: serde_json::Value =
                serde_json::from_str(&response).expect("response is JSON");
            let unknown = value["error"]["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("unknown method"));
            assert!(
                !unknown,
                "{} is a frozen vocabulary entry, never unknown: {response}",
                method.name
            );
        }
    }

    /// What one profiled wiring run produced, in the terms the contract is
    /// written in: the final tool table, whether the MCP wiring was ATTEMPTED
    /// at all, and whether an LSP manager exists.
    struct WiredShape {
        names: Vec<String>,
        /// True when the declared MCP server reached the wiring face. The
        /// fixture's server cannot complete an MCP handshake, so the observable
        /// evidence of an ATTEMPT is the failure warning it produces — a closed
        /// gate produces neither a report nor a warning.
        mcp_attempted: bool,
        has_lsp: bool,
    }

    /// A profiled `wire_headless` run over a project that DECLARES every
    /// extension face: an MCP server, an `[lsp]` server, and a loadable Lua
    /// script.
    ///
    /// Contract 207's own claim is "Minimal starts no extension face", and the
    /// only way to falsify a claim about a wire table is to look at the table.
    /// A source scan would pass on a gate that sits above a call that moved.
    async fn wired_extension_names(
        profile: shadow_protocol::StartupProfile,
        tag: &str,
    ) -> WiredShape {
        let dir = std::env::temp_dir().join(format!(
            "shadow-rpc-207-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock reads")
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join(".shadow").join("lua").join("probe"))
            .expect("lua dir creates");
        std::fs::write(
            dir.join(".shadow").join("lua").join("probe").join("init.lua"),
            "shadow.register_tool(\"lua_probe_207\", \"probe\", {}, function() return \"ok\" end)\n",
        )
        .expect("lua script writes");
        // Every declared face needs its real precondition satisfied, or the
        // Full control below would be vacuous — a face that silently
        // declines to register (no credential, untrusted project) looks
        // exactly like a closed gate.
        //
        // - `web_search` enters only with a resolved target, which the entry
        //   point normally resolves from `[web.search.*]` and hands to the
        //   context; the wiring trusts that resolved value.
        // - Lua needs BOTH `[lua] enabled` and the experimental flag, and the
        //   project `.shadow/lua/` tier additionally needs a TRUSTED project.
        // - The declared MCP server must be a command that actually starts,
        //   so the wiring yields a real report rather than a spawn failure.
        let global = toml::from_str::<toml::Table>(
            "[lua]\nenabled = true\n\n[flags]\nexperimental_lua = true\n\n\
             [lsp.servers.probe]\ncommand = \"definitely-not-a-binary-207\"\n\n\
             [lsp.servers.probe.extension_to_language]\nrs = \"rust\"\n\n\
             [mcp.servers.probe]\ncommand = \"/bin/sh\"\nargs = [\"-c\", \"exec cat\"]\n",
        )
        .expect("parses the extension table");
        let config = shadow_config::ConfigLoader::new(std::sync::Arc::new(
            std::collections::BTreeMap::new(),
        ))
        .with_global(global)
        .with_project_dir(&dir)
        .with_project_trust(true)
        .load()
        .expect("config loads");
        let registry = if profile.is_minimal() {
            shadow_core::builtin::minimal_core_registry()
        } else {
            builtin_registry()
        };
        let mut context = ToolContext::new(dir.clone(), std::env::temp_dir());
        context.set_web_search(Some(shadow_core::toolkit::WebSearchTarget {
            provider: "tavily".to_owned(),
            api_key: "probe-key-207".to_owned(),
            base_url: "https://api.tavily.com/search".to_owned(),
        }));
        let wired = crate::assembly::extensions::wire_headless(
            registry,
            context,
            &crate::assembly::extensions::ExtensionFaces {
                config: Some(&config),
                profile,
                cwd: &dir,
                consumes_lua_commands: false,
            },
        )
        .await
        .expect("the extension stage wires");
        let mut names: Vec<String> = wired.registry.names();
        names.sort();
        let lsp_registered = wired.registry.get("lsp").is_some();
        let has_lsp = wired.lsp_manager.is_some();
        assert_eq!(
            lsp_registered, has_lsp,
            "the route tool and the manager face must agree"
        );
        let _ = std::fs::remove_dir_all(&dir);
        // The declared MCP server is `/bin/sh -c "exec cat"`, which starts but
        // cannot complete an MCP handshake — so an ATTEMPTED wiring always
        // leaves at least one warning, while a closed gate leaves none.
        let mcp_attempted = !wired.mcp_wiring_warnings.is_empty() || !wired.mcp_reports.is_empty();
        WiredShape {
            names,
            mcp_attempted,
            has_lsp,
        }
    }

    #[tokio::test]
    async fn test_minimal_headless_wiring_closes_every_extension_face() {
        // Contract 207 for the HEADLESS face (run / rpc / serve share this
        // stage): under Minimal the wiring is closed — no web tools, no MCP
        // reports, no LSP manager, no Lua tool. This is the behaviour the
        // `rpc` entry lacked until it consumed the profile at all.
        let wired = wired_extension_names(shadow_protocol::StartupProfile::Minimal, "min").await;
        assert_eq!(
            wired.names,
            vec![
                "bash".to_owned(),
                "edit".to_owned(),
                "glob".to_owned(),
                "grep".to_owned(),
                "read".to_owned(),
                "write".to_owned(),
            ],
            "Minimal leaves exactly the core six: {:?}",
            wired.names
        );
        assert!(!wired.mcp_attempted, "no MCP server was even attempted");
        assert!(!wired.has_lsp, "no LSP manager was constructed");
        assert!(
            !wired.names.iter().any(|name| name == "web_search"
                || name == "web_fetch"
                || name == "lua_probe_207"
                || name == "lsp"),
            "no extension face registers under Minimal: {:?}",
            wired.names
        );
    }

    #[tokio::test]
    async fn test_full_headless_wiring_keeps_every_extension_face() {
        // The control that proves the fixture really declares each face, so
        // the Minimal assertion above is not vacuous. A gate that closed on
        // both profiles would satisfy the test above and break Full.
        let wired = wired_extension_names(shadow_protocol::StartupProfile::Full, "full").await;
        for expected in ["web_search", "web_fetch", "lsp", "lua_probe_207"] {
            assert!(
                wired.names.iter().any(|name| name == expected),
                "{expected} registers under Full: {:?}",
                wired.names
            );
        }
        assert!(wired.has_lsp, "Full constructs the LSP manager");
        // The declared MCP server cannot handshake (the command does not
        // exist), so what matters is that the wiring was ATTEMPTED and
        // reported — a closed gate reports nothing at all.
        assert!(
            wired.mcp_attempted,
            "the declared MCP server reaches the wiring face under Full"
        );
    }
}
