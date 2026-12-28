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
use shadow_server::auth::TokenAuth;
use shadow_server::driver::{ServeHarness, ServeRunner, SlashOutcome, TurnGuard};
use shadow_webui::WebAssets;

#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal};

use crate::err_out;
use crate::out;

/// Environment variable carrying a pre-configured serve token.
const TOKEN_ENV: &str = "SHADOW_SERVE_TOKEN";

/// Stands in for the token in the DURABLE startup line (the detached
/// child's log). The parent hands the real URL back over the sidecar.
const REDACTED_TOKEN: &str = "<redacted>";

/// One `vault://` reference resolver for the serve token face.
type VaultTokenResolver = dyn Fn(&shadow_config::VaultReference) -> Result<String, String>;

/// Builds the serve auth from the token environment: absent → startup
/// generated; a literal → configured; a `vault://` reference → resolved
/// through `resolver` (a missing resolver or a refusal is a classified
/// startup failure naming the reference, never an empty-token start). The
/// classification dance is the vault crate's single source.
pub(crate) fn build_serve_auth(
    token_env: Option<String>,
    resolver: Option<&VaultTokenResolver>,
) -> Result<TokenAuth, String> {
    let Some(configured) = token_env else {
        return Ok(TokenAuth::generate());
    };
    let token = shadow_vault::resolve_secret_text(&configured, resolver)
        .map_err(|e| format!("{TOKEN_ENV}: {e}"))?;
    TokenAuth::from_config(token).map_err(|e| format!("{TOKEN_ENV}: {e}"))
}

/// The serve auth from the live token environment: a `vault://` token
/// resolves through the SAME standalone unlock chain the CLI faces use
/// (env passphrase, else an interactive prompt); a literal keeps the
/// configured path; absent → startup-generated.
fn auth_from_env() -> Result<TokenAuth, String> {
    let token_env = std::env::var(TOKEN_ENV).ok();
    let vault_resolver = |reference: &shadow_config::VaultReference| {
        crate::vault_cmd::resolve_reference_standalone(reference)
    };
    let resolver: Option<&VaultTokenResolver> = token_env
        .as_deref()
        .is_some_and(shadow_config::VaultReference::is_reference_text)
        .then_some(&vault_resolver);
    build_serve_auth(token_env, resolver)
}

/// Builds the resume face the transport calls when an operator switches the
/// driven session (contract 192 on the remote surface).
///
/// The semantics are THIS crate's — message reconstruction, the provider
/// usage anchor, the additional-directory replace and the prompt-layer
/// rebuild — so the transport receives them as an injected closure instead of
/// growing a second, weaker copy. Extracted (not inlined into the assembly)
/// so a test drives the REAL closure: a fixture seed would only prove the
/// hand-off, and the resume itself is the part that can be wrong.
fn build_activate_seed(
    store: Arc<shadow_rollout::SessionStore>,
    recaller: Option<Arc<shadow_core::memory::MemoryRecaller>>,
    project_trusted: bool,
    layers: crate::run::SessionPromptLayers,
) -> shadow_server::driver::ActivateSeed {
    Arc::new(
        move |agent: &mut shadow_core::agent::AgentLoop, target: &str| {
            let loaded = crate::run::seed_from_store(agent, target, &store)?;
            // Contract 232: the additional set REPLACES with the target's
            // recorded truth, and the layer recomposes under this session's trust
            // stance — the same shape `/resume` uses mid-session.
            let warnings = crate::add_dir::restore_additional_dirs(
                agent,
                &loaded.events,
                project_trusted,
                true,
            );
            let prompt = crate::run::rebuild_prompt_for_late_toolset(agent, &layers);
            agent.toolset_changed_rebuild(prompt);
            // The memory wiring follows the switch (contract 160 revision): the
            // resumed session owns the subsequent turn-end persistence.
            crate::rewire_memory_session(recaller.as_deref(), Some(&store), Some(target), None);
            for line in warnings {
                tracing::warn!(name: "serve.activate.dir_warning", warning = %line);
            }
            Ok(())
        },
    )
}

/// Builds the side-face wiring a fresh session runs after the driver cleared
/// the conversation (`POST /api/sessions`).
///
/// Only the session-keyed memory sources need re-pointing: the conversation
/// reset, the identity cell and the pointer are the driver's own
/// (`ServeHarness::new_session`), while the recaller's sources belong to this
/// crate's memory assembly. Getting this wrong would leave the new session
/// writing memory events into the file of the session it replaced.
fn build_new_session_seed(
    store: Arc<shadow_rollout::SessionStore>,
    recaller: Option<Arc<shadow_core::memory::MemoryRecaller>>,
) -> shadow_server::driver::NewSessionSeed {
    Arc::new(
        move |_agent: &mut shadow_core::agent::AgentLoop, target: &str| {
            crate::rewire_memory_session(recaller.as_deref(), Some(&store), Some(target), None);
            Ok(())
        },
    )
}

/// The assembled serve faces (contract 231 revision): everything the run
/// loop needs after assembly, named instead of a growing position tuple.
/// The transport faces (`questions` / `approvals` / `steer`) are the SAME
/// handles the assembly baked into the tool context, so a frame resolves
/// or injects against exactly what the running turn sees.
struct AssembledServe {
    runner: ServeRunner,
    questions: Arc<shadow_core::toolkit::ParkQuestionGate>,
    approvals: Arc<shadow_core::toolkit::ParkApprovalGate>,
    steer: shadow_core::toolkit::QueuedPrompts,
    recaller: Option<Arc<shadow_core::memory::MemoryRecaller>>,
    /// The one current-session cell (contract 192 on the remote surface):
    /// every id-keyed face below reads it, so a switch reaches all of them.
    session: shadow_server::driver::SessionPointer,
    /// The store the history face reads (read-only from the transport).
    store: Arc<shadow_rollout::SessionStore>,
    /// The session effort level for the session-end hook's identity export
    /// (REQ-SHADOW-042-HOOKS): the agent handle is gone by the time the
    /// face fires, so the value rides the assembly.
    effort: Option<String>,
    cwd: std::path::PathBuf,
    session_end_runner: std::sync::Arc<shadow_hooks::HookRunner>,
    /// REQ-SHADOW-047-CLI: the diagnostics settings resolved off the SAME
    /// prechecked config the assembly loaded (no second config read).
    diag_inputs: crate::diag::DiagInputs,
    /// The commands the transport advertises on the session summary — the
    /// SAME catalog the driver's judge resolves against.
    slash_catalog: Vec<(String, String)>,
    /// REQ-SHADOW-052: the guard that releases this process's lock entry on
    /// drop (normal exit and panic unwind alike). Kept alive by `run`.
    project_lock_guard: Option<crate::project_lock::ProjectLock>,
    /// The OTHER live holders, projected for `/meta`.
    project_lock: Vec<shadow_server::ProjectLockHolder>,
    /// The one-line notice for stderr (and the detached parent's relay), or
    /// `None` when this process is alone.
    lock_notice: Option<String>,
}

/// Resolves the serve token, reporting the actionable line and returning
/// `None` when it is missing or malformed.
fn resolve_auth() -> Option<TokenAuth> {
    match auth_from_env() {
        Ok(auth) => Some(auth),
        Err(e) => {
            err_out(format!("shadow: {e}"));
            None
        }
    }
}

/// Runs the remote server until interrupted.
#[allow(
    clippy::too_many_lines,
    reason = "the serve entry is one linear startup script (detach hand-off, signal registration, assembly, lock declaration, state, shutdown select); splitting the lock arms out would move the guard's lifetime away from the future it protects"
)]
pub async fn run(
    addr: SocketAddr,
    startup_profile: shadow_protocol::StartupProfile,
    add_dirs: Vec<String>,
    detach: bool,
    system_prompt: Option<String>,
    system_prompt_file: Option<std::path::PathBuf>,
) -> ExitCode {
    // REQ-SHADOW-051: the PARENT half. The child inherits `--detach` but
    // carries the marker, so it falls through to the real server below.
    if detach && !crate::serve_detach::is_detached_child() {
        return crate::serve_detach::spawn_detached();
    }
    if crate::serve_detach::is_detached_child() {
        // The child's whole purpose is outliving the shell that started it;
        // `setsid` covers the terminal's own hangup, and this covers the
        // explicit one (`kill -HUP`, a session manager, a supervisor).
        crate::serve_detach::ignore_hangup();
        // The detached child owns the log's in-run bound (see the watch's
        // doc): the spawn-time rotation already capped the inherited file.
        crate::serve_detach::spawn_log_cap_watch();
    }
    // Contract 162 revision (2026-11-01): register the SIGTERM handler HERE,
    // before the assembly and before the bind — the port answering a connect
    // used to be the only readiness signal, and it could answer before the
    // handler existed (see `ShutdownSources` for the measured race).
    let sources = ShutdownSources::install();
    let Some(auth) = resolve_auth() else {
        return ExitCode::from(2);
    };
    // Contract 162: assemble the real execution driver through the SAME
    // single-source helpers the other entries use. A provider-resolution or
    // limits error fails the startup with the same diagnostics shape — a
    // serve process that cannot drive turns must not start.
    let assembled = match assemble_driver(
        startup_profile,
        add_dirs,
        system_prompt.as_deref(),
        system_prompt_file.as_deref(),
    )
    .await
    {
        Ok(assembled) => assembled,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let AssembledServe {
        runner,
        questions,
        approvals,
        steer,
        recaller,
        session: serve_session,
        store: serve_store,
        effort: serve_effort,
        cwd: serve_cwd,
        session_end_runner,
        diag_inputs,
        slash_catalog,
        project_lock_guard: _project_lock_guard,
        project_lock,
        lock_notice,
    } = assembled;
    // REQ-SHADOW-052: another writable shadow process on this project is a
    // warning, not a refusal. stderr is where a headless serve reports it; a
    // detached child's happens to land in its log, and the parent relays the
    // line (`serve_detach`).
    if let Some(notice) = lock_notice {
        err_out(format!("shadow: warning: {notice}"));
    }
    // The file-tree face reads only under this root, so it is resolved ONCE
    // here (canonicalized: the escape check compares two resolved paths).
    // `serve` has no `/cd`, so the root does not move.
    // The tree face's root, resolved once (see `resolve_workspace_root`).
    let Ok(workspace_root) = resolve_workspace_root(&serve_cwd) else {
        err_out(format!(
            "shadow: workspace root {} is not readable",
            serve_cwd.display()
        ));
        return ExitCode::from(2);
    };
    // REQ-SHADOW-047-CLI: diagnostics bound to the serving session; the
    // guard lives to the end of `run`.
    let (_diag_guard, metrics) =
        crate::diag::assemble_serve(&diag_inputs, &read_session(&serve_session));
    spawn_retention_janitor(&serve_cwd, Arc::clone(&serve_session));
    // The single-flight guard is cloned out BEFORE the runner moves into
    // the server state: the shutdown arm reads the already-admitted turn's
    // occupancy after the server future (and the runner with it) is gone.
    let turn_guard = runner.turn_guard();
    // The shutdown marker (contract 231): raised INSIDE the shutdown-signal
    // future, BEFORE it resolves — select! drops the server future the
    // moment the winner completes, and the connection guards run their drop
    // during that drop, so the flag must already be set for them to spare
    // the in-flight turn (the D-2=a drain owns the shutdown path, not the
    // disconnect-cancels face).
    let shutting_down = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let state = ServeState {
        auth,
        assets: WebAssets::embedded(),
        // Contract 189: the parked-question gate the session's ToolContext
        // carries — a `question_answer` frame resolves the live park.
        questions,
        // Contract 231: the parked-approval gate and the steer queue are
        // the SAME handles the assembly baked into the tool context.
        approvals,
        steer,
        connections: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        shutting_down: Arc::clone(&shutting_down),
        // Contract 205: the profile every session this process creates
        // records — the WebUI meta face renders it.
        startup_profile,
        // The resolved `[effort] default`, displayed read-only beside the
        // model in the WebUI composer (design spec §3.15). Read from the same
        // resolution the session-end identity export uses, so the two faces
        // cannot disagree about which level this process runs at.
        effort: serve_effort.clone(),
        event_seq: Arc::new(AtomicU64::new(0)),
        driver: Arc::new(runner),
        // SER-3 (2026-10-05 批3c修订): the session-wide event bus the
        // per-connection fan-out tasks forward from, plus the
        // turn-boundary refresh signal.
        events: tokio::sync::broadcast::channel(256).0,
        refresh: tokio::sync::broadcast::channel(16).0,
        current_submitter: Arc::new(AtomicU64::new(0)),
        next_connection: Arc::new(AtomicU64::new(0)),
        metrics,
        // The `/` menu's catalog: exactly the commands `ServeSlashDispatch`
        // can run, so the composer never offers something the server refuses.
        slash_catalog,
        // Production polls the driver's own runtime; the override is the
        // transport fixtures' seam, never set here.
        delegation_poll: None,
        // REQ-SHADOW-DEBUG: the SAME fan-out the tool layer and the loop
        // emit into, so `/ws/debug` streams exactly what the file holds.
        // `None` at `silent`/`off` — the channel then says why it is empty.
        debug: diag_inputs.broadcast(false),
        // The resolved level, published on `/meta`: the Web UI shows a debug
        // entry only for a level that emits rows.
        debug_level: diag_inputs.effective_level(false),
        // Contract 192 on the remote surface: the history head and the
        // switch face over the SAME store and the SAME current-session cell
        // persistence uses.
        sessions: Some(build_session_face(
            &serve_store,
            &serve_session,
            &workspace_root,
        )),
        // REQ-SHADOW-052: the conflict set resolved at assembly; `/meta`
        // projects it as structured fields for the Web UI banner.
        project_lock,
    };
    // Contract 162 graceful shutdown (2026-09-24 decision D-2=a): the
    // server and the shutdown signal race. When the signal wins, the server
    // future DROPS — the listener and every WS session close at once, so no
    // new turn can be submitted — then the drain sequence waits out the
    // already-admitted turn, drains the in-flight memory arms under their
    // configured budgets, and the process exits with a complete session
    // file (the drain's close-out pairs an abandoned DreamStarted, the H-3
    // revision).
    // Both exit arms fire the same funnel; the inputs are read once.
    let exit_session_end = (
        &session_end_runner,
        &serve_cwd,
        &serve_session,
        serve_effort.as_deref(),
    );
    let exit_code = tokio::select! {
        // SER-5 (批4c1): the startup lines print INSIDE the server future,
        // after the listener has actually bound — a bind failure (port
        // taken, permission) now exits with the error face alone and never
        // shows a "serving on" line for a server that never started. A
        // shutdown signal winning the race drops the whole future before
        // any line prints, which is the honest shape for a server that
        // never accepted a connection.
        result = async {
            let listener = shadow_server::bind(addr).await?;
            // Port 0 resolves to the real port only on the listener: printing
            // the requested address would announce `:0`.
            let bound = listener.local_addr().unwrap_or(addr);
            print_startup_banner(bound, &state.auth);
            shadow_server::serve_on(listener, state).await
        } => {
            // Contract 229 review fix: the server-future exit arms fire the
            // SAME session_end funnel as the signal arm — the session exists
            // (the assembly created it) even when the listener dies (bind /
            // accept failure), and the pre-fix shape exited without the fire.
            let (runner, cwd, session, effort) = exit_session_end;
            fire_exit_session_end(runner, cwd, session, effort).await;
            match result {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    err_out(format!("shadow: {e}"));
                    ExitCode::from(2)
                }
            }
        }
        () = shutdown_signal(Arc::clone(&shutting_down), sources) => {
            shutdown_drain(recaller.as_deref(), &turn_guard).await;
            // Contract 229: the host-produced session_end hook for the
            // serve session — fired through the runner the assembly
            // prepared (boot entries + wired context; serve has no hot
            // reload, so boot config IS the live hooks; the agent handle
            // is gone with the server future). A failure is a warning
            // line, never a blocked exit.
            let (runner, cwd, session, effort) = exit_session_end;
            fire_exit_session_end(runner, cwd, session, effort).await;
            ExitCode::SUCCESS
        }
    };
    // Contract 174 revision (2026-09-24 review fix): the serve session's
    // close-arm task sweep covers EVERY exit path (server stop and signal
    // alike) — a completed list whose dwell elapsed does not outlive the
    // process. The cwd is the one the assembly resolved and the retention
    // janitor ticks (2026-09-25 review fix F-8: one root, threaded, not a
    // re-read of the process cwd).
    // The sweep covers the session the process ENDED on, not the one it
    // started with: a switch re-points the pointer, and each session's task
    // companion must be closed out under its own id.
    crate::interactive::sweep_session_tasks(&serve_cwd, &read_session(&serve_session));
    exit_code
}

/// Contract 174 revision (2026-09-25 review fix F-8): retention is a
/// PROCESS-LIFETIME duty, not a startup-only chore — a serve that runs for
/// months must still retire expired companion stores (other sessions'). The
/// janitor ticks hourly on the SAME root the assembly resolved; the startup
/// assembly already swept, so the first immediate tick is skipped. The sweep
/// rides `spawn_blocking` (the same shape the startup assembly uses — a slow
/// mount must not pin a runtime worker) and skips THIS session's own live
/// store: a month of task idleness must not age the serving session's list out
/// from under it.
fn spawn_retention_janitor(
    serve_cwd: &std::path::Path,
    session: shadow_server::driver::SessionPointer,
) {
    let retention_root = serve_cwd.to_path_buf();
    let janitor_session = session;
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_hours(1));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let root = retention_root.clone();
            // The pointer is read EVERY tick: after a switch the newly
            // adopted session is the one a sweep must not age out, and the
            // one we left is no longer exempt.
            let own = Arc::clone(&janitor_session);
            let _ = tokio::task::spawn_blocking(move || {
                let current = read_session(&own);
                shadow_core::builtin::TaskStore::retention_sweep(
                    &root,
                    shadow_core::builtin::TASK_RETENTION,
                    chrono::Utc::now(),
                    Some(current.as_str()),
                )
            })
            .await;
        }
    });
}

/// The startup line: ONE copy-pasteable URL carrying the token.
///
/// The pre-2026-11-06 shape printed the address and the token as two lines,
/// which forced the operator to assemble `http://<addr>/?token=<token>` by
/// hand. `addr` is the LISTENER's own address (port 0 resolves to the real
/// port), and a wildcard bind is displayed through a reachable local address
/// so the copied URL is not the unroutable `0.0.0.0`.
///
/// A detached child also publishes the same URL to its parent's sidecar
/// (see `serve_detach::announce_ready`): the parent reads THAT, not the
/// shared log, so two concurrent `--detach` launches cannot hand each other's
/// URL back.
///
/// The durable copy is REDACTED. A detached child's stdout IS
/// `.shadow/serve.log`, which nothing truncates or rotates — so printing the
/// token there would leave a configured (long-lived, shared) secret inside the
/// project directory for good. The operator reads the token from the terminal
/// line the parent relays, and can always recover it from the process that
/// issued it (a generated token is per-launch by construction).
fn print_startup_banner(addr: SocketAddr, auth: &TokenAuth) {
    let url = startup_url(addr, auth.display_token());
    crate::serve_detach::announce_ready(&url);
    if crate::serve_detach::is_detached_child() {
        out(format!(
            "shadow: serving on {}",
            startup_url(addr, REDACTED_TOKEN)
        ));
        return;
    }
    out(format!("shadow: serving on {url}"));
}

/// Builds the copy-pasteable Web UI URL for a bound address and token.
///
/// The token is percent-encoded: a configured token may contain `&`, `/` or
/// spaces, and a raw query value would truncate the token or change its
/// meaning at the browser and at `token_from_query`'s decoder.
#[must_use]
fn startup_url(addr: SocketAddr, token: &str) -> String {
    format!(
        "http://{}/?token={}",
        display_address(addr),
        percent_encode_query(token)
    )
}

/// The address to put in the URL: a concrete bind is used verbatim, a
/// wildcard bind is replaced by the host's primary address of the same
/// family (a UDP `connect` probe, no packets are sent). Falling back to the
/// wildcard keeps the old string when the probe cannot resolve — the listener
/// is still honest about where it bound.
fn display_address(addr: SocketAddr) -> SocketAddr {
    if !addr.ip().is_unspecified() {
        return addr;
    }
    primary_ip(addr.ip()).map_or(addr, |ip| SocketAddr::new(ip, addr.port()))
}

/// The local address the OS would use to reach `probe` — the standard
/// no-traffic route probe (a UDP `connect` sends nothing).
fn primary_ip(bind_ip: std::net::IpAddr) -> Option<std::net::IpAddr> {
    let (bind, probe) = match bind_ip {
        std::net::IpAddr::V4(_) => ("0.0.0.0:0", "8.8.8.8:80"),
        std::net::IpAddr::V6(_) => ("[::]:0", "[2001:4860:4860::8888]:53"),
    };
    let socket = std::net::UdpSocket::bind(bind).ok()?;
    socket.connect(probe).ok()?;
    let local = socket.local_addr().ok()?.ip();
    (!local.is_unspecified()).then_some(local)
}

/// RFC 3986 query-value encoding: unreserved characters pass, everything else
/// becomes `%XX`. Mirrors [`shadow_server::auth::token_from_query`]'s
/// percent decoder, so the printed URL and the handshake agree.
fn percent_encode_query(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(b"0123456789ABCDEF"[usize::from(byte >> 4)]));
            out.push(char::from(b"0123456789ABCDEF"[usize::from(byte & 0x0F)]));
        }
    }
    out
}

/// The session face the transport reads: history, the switch cell, and the
/// root the file tree may read under. Extracted so the assembly site stays a
/// list of what it passes rather than three clones per field.
fn build_session_face(
    store: &Arc<shadow_rollout::SessionStore>,
    session: &shadow_server::driver::SessionPointer,
    workspace_root: &std::path::Path,
) -> shadow_server::SessionFace {
    shadow_server::SessionFace {
        store: Arc::clone(store),
        session: Arc::clone(session),
        workspace_root: workspace_root.to_path_buf(),
    }
}

/// Resolves the root the file-tree face may read under.
///
/// Canonicalized because the face's escape check compares two RESOLVED paths:
/// a root left as given (`./proj`) would make `starts_with` fail for every
/// legitimate request, and would also let a symlinked root resolve differently
/// per request.
fn resolve_workspace_root(cwd: &std::path::Path) -> Result<std::path::PathBuf, String> {
    cwd.canonicalize()
        .map_err(|error| format!("workspace root {} is not readable: {error}", cwd.display()))
}

/// The exit funnel both `run` arms use (contract 229): the server future and
/// the shutdown signal must fire the SAME session_end hook with the SAME
/// inputs, so the two calls live here instead of being written twice and
/// drifting.
async fn fire_exit_session_end(
    runner: &std::sync::Arc<shadow_hooks::HookRunner>,
    cwd: &std::path::Path,
    session: &shadow_server::driver::SessionPointer,
    effort: Option<&str>,
) {
    fire_serve_session_end(runner, cwd, &read_session(session), effort).await;
}

/// Reads the current session id from the shared pointer cell.
///
/// A poisoned lock means a holder panicked mid-read; the id is a plain
/// `String` whose bytes are never partially written, so recovering the guard
/// is the correct move — refusing to name the session would be strictly
/// worse than reading the last value.
fn read_session(session: &shadow_server::driver::SessionPointer) -> String {
    // The poison policy is `shadow_protocol::lock`'s (structural guard).
    shadow_protocol::lock::read(session.as_ref()).clone()
}

/// The shutdown signal sources, registered at ENTRY (contract 162 revision,
/// 2026-11-01).
///
/// **Why eager.** The handler used to be registered lazily, inside the
/// `select!` branch — so the window between `bind()` returning and that
/// branch's first poll belonged to nobody, and SIGTERM landing in it hit the
/// DEFAULT disposition: the process died outright, with no graceful drain and
/// no `session_end` hook. The port answering a connect is the only readiness
/// probe an operator (or a test) has, and the kernel completes the handshake
/// on the listen backlog the instant `bind` returns — before the select ever
/// polled the signal branch. Measured with the documented probe (spawn,
/// wait-for-port, SIGTERM): **1 run in 40 died with empty stderr**, i.e. the
/// silent-death shape contract 162 exists to forbid. Registering at entry
/// closes it: the port cannot answer before `run()` has started, and the
/// registration is the first thing `run()` does.
///
/// Ctrl-C stays lazily registered by `ctrl_c()` as before: its default
/// disposition is equally fatal, but an operator's interrupt lands seconds
/// after start, not in the same microsecond as the bind.
struct ShutdownSources {
    #[cfg(unix)]
    terminate: Option<tokio::signal::unix::Signal>,
}

impl ShutdownSources {
    /// Installs the Unix SIGTERM listener. A registration failure is an
    /// effectively-unreachable OS error and degrades LOUDLY to the
    /// Ctrl-C-only arm — never a silent regression to the kill_on_drop shape.
    fn install() -> Self {
        #[cfg(unix)]
        {
            match signal(SignalKind::terminate()) {
                Ok(terminate) => Self {
                    terminate: Some(terminate),
                },
                Err(e) => {
                    err_out(format!(
                        "shadow: SIGTERM listener unavailable ({e}); Ctrl-C remains the shutdown path"
                    ));
                    Self { terminate: None }
                }
            }
        }
        #[cfg(not(unix))]
        {
            Self {}
        }
    }
}

/// Resolves when the operator asks the serve process to stop: Ctrl-C
/// (SIGINT) on every platform, SIGTERM additionally on Unix (contract 162
/// graceful-shutdown arm). The shutdown marker (contract 231) is raised as
/// the future's FINAL poll — before it resolves — so the connection guards
/// (whose drop runs when select! discards the server future) observe the
/// shutdown and spare the in-flight turn for the drain.
async fn shutdown_signal(
    shutting_down: Arc<std::sync::atomic::AtomicBool>,
    sources: ShutdownSources,
) {
    #[cfg(unix)]
    if let Some(mut term) = sources.terminate {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                shutting_down.store(true, std::sync::atomic::Ordering::SeqCst);
                return;
            }
            _ = term.recv() => {
                shutting_down.store(true, std::sync::atomic::Ordering::SeqCst);
                return;
            }
        }
    }
    let _ = tokio::signal::ctrl_c().await;
    shutting_down.store(true, std::sync::atomic::Ordering::SeqCst);
    // `sources` carries the SIGTERM receiver, a unix-only arm; naming it here
    // keeps the parameter used on Windows, where nothing reads it.
    #[cfg(not(unix))]
    let _ = sources;
}

/// The signal arm's drain sequence (contract 162, decision D-2=a): the
/// server future is already dropped (no new turn can be submitted), so the
/// only live producer left is the already-admitted turn — a detached task
/// whose end-of-turn `observe` spawns exactly the arms the drain awaits.
/// Waiting out the single-flight slot first (bounded by the same
/// `extract_drain_timeout_secs` budget — zero new configuration keys) means
/// the drain sees every arm the final turn spawned; a turn still running
/// past the budget hands its arms to the accepted-residual class the
/// boundary records for kill -9 / crash. Without a recaller there is
/// nothing to drain and the exit is immediate (the pre-existing turn-loss
/// semantics).
async fn shutdown_drain(
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    turn_guard: &TurnGuard,
) {
    let Some(recaller) = recaller else {
        return;
    };
    let settle_deadline = tokio::time::Instant::now()
        + std::time::Duration::from_secs(recaller.settings().extract_drain_timeout_secs);
    while turn_guard.is_in_flight() && tokio::time::Instant::now() < settle_deadline {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    crate::run::exit_drain_memory(recaller, None).await;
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
/// The serve session's host-produced `session_end` fire (contract 229;
/// review fix: the single body both exit arms run). The summary's
/// execution-level failures surface exactly like `fire_host_event` does for
/// the interactive/run funnels — the pre-fix `Ok(Ok(_)) => {}` arm swallowed
/// them, so a failing hook was invisible on this funnel alone.
async fn fire_serve_session_end(
    runner: &std::sync::Arc<shadow_hooks::HookRunner>,
    cwd: &std::path::Path,
    session_id: &str,
    effort: Option<&str>,
) {
    // The session identity keys ride the exit face too (REQ-SHADOW-042-HOOKS):
    // the agent handle is gone, so the values come off the assembly.
    let context = shadow_hooks::HookContext {
        cwd: cwd.to_path_buf(),
        session_id: Some(session_id.to_owned()),
        effort: effort.map(str::to_owned),
        ..shadow_hooks::HookContext::default()
    };
    let fire = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        runner.run(shadow_hooks::HookEvent::SessionEnd, &context, None),
    )
    .await;
    match fire {
        Ok(Ok(summary)) => {
            for execution in &summary.executions {
                match &execution.status {
                    shadow_hooks::HookStatus::Failed { message } => {
                        err_out(format!("shadow: warning: session_end hook: {message}"));
                    }
                    shadow_hooks::HookStatus::TimedOut => {
                        err_out("shadow: warning: session_end hook timed out");
                    }
                    _ => {}
                }
            }
        }
        Ok(Err(e)) => err_out(format!("shadow: warning: session_end hook: {e}")),
        Err(_) => err_out("shadow: warning: session_end hook exceeded the 10s cap"),
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one-shot assembly: the profile gates read as one linear script beside the faces they guard (contract 207); splitting them would hide the ordering constraints the run/interactive assemblies share"
)]
async fn assemble_driver(
    startup_profile: shadow_protocol::StartupProfile,
    add_dirs: Vec<String>,
    system_prompt: Option<&str>,
    system_prompt_file: Option<&std::path::Path>,
) -> Result<AssembledServe, String> {
    // Contract 184 F5 (revision): the single shared precheck — config load
    // and hook section both validated before any provider construction.
    // The Err is bare at the source (77ec1b2 review F-1/F-2); the caller's
    // `shadow: {e}` print is the single prefixed report — printing here
    // doubled both the line and the prefix.
    let config = match crate::run::precheck_hooks() {
        Ok(config) => Some(config),
        Err(e) => return Err(e),
    };
    let diag_inputs = crate::diag::DiagInputs::resolve(config.as_ref())?;
    // REQ-SHADOW-DEBUG: the session's ONE sink. `/ws/debug` advertises this
    // fan-out, so every emitting face the served session owns has to be wired
    // to it — the provider, the tool context (which the child runtime copies),
    // the loop, the hook runner and the store. Leaving them on `NullSink` made
    // the advertised channel carry only sandbox and sampler rows.
    let debug_sink = diag_inputs.sink(false);
    let provider_sink = debug_sink
        .is_armed()
        .then(|| std::sync::Arc::clone(&debug_sink));
    let provider = crate::run::build_provider_for_profile(
        None,
        config.as_ref(),
        provider_sink,
        startup_profile,
    )?;
    let registry = if startup_profile.is_minimal() {
        shadow_core::builtin::minimal_core_registry()
    } else {
        shadow_core::builtin::builtin_registry()
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    // Contract 042 批2修订: the project rules layer respects the trust gate —
    // untrusted `allow` entries strip (tightening-only), reported via the
    // agent-warnings face.
    let rules_trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    let (rules, stripped_allows) = crate::load_rules_gated(&cwd, config.as_ref(), rules_trusted)?;
    for (file, entry) in &stripped_allows {
        crate::run::report_agent_spec_warnings(&[format!(
            "rules file {file}: allow rule `{entry}` ignored (project is untrusted; only tightening rules load)"
        )]);
    }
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
    // One slot for the driver: threaded to the sandbox gate AND the tool
    // context every session clones (2026-10-03 review F-8).
    let additional_dirs = shadow_core::toolkit::AdditionalDirsSlot::default();
    let sandbox = crate::sandbox_gate(
        config.as_ref(),
        additional_dirs.clone(),
        diag_inputs.sink(false),
    )
    .await?;
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    // REQ-SHADOW-052: declare this serve process in the project lock before
    // any turn can run. Advisory: a conflict is a notice, and an unwritable
    // lock does not refuse a serve that otherwise works.
    let (project_lock_guard, project_lock, lock_notice) = match crate::project_lock::acquire(
        &cwd, "serve", mode,
    ) {
        crate::project_lock::ProjectLockState::Held { lock, conflicts } => (
            Some(lock),
            crate::project_lock::holders(&conflicts),
            crate::project_lock::conflict_notice(&conflicts),
        ),
        crate::project_lock::ProjectLockState::Disabled => (None, Vec::new(), None),
        crate::project_lock::ProjectLockState::Unavailable(reason) => (
            None,
            Vec::new(),
            Some(format!(
                "project lock unavailable — concurrent shadow processes will not see this session: {reason}"
            )),
        ),
    };
    let web_search = crate::run::resolve_web_search(config.as_ref())?;
    // The config-shaped startup gates (contract 139/193 discipline): limits
    // and `[features]` resolved at the entry through the ONE shared gate —
    // the assembly factory only re-arms (77ec1b2 review F-8).
    crate::run::resolve_startup_config_gates(config.as_ref())?;
    // `no_approve = false` is fixed for serve (see module docs): a remote
    // client never rides the operator's terminal trust override.
    let accepts_images =
        crate::run::resolve_accepts_images(provider.capability(), config.as_ref())?;
    // Contract 189: the serve question gate — parks on a question wait for
    // the client's `question_answer` frame (the WS session resolves the
    // park; no notification frame needed, the ToolCall frame already told
    // the client what to ask).
    let questions: Arc<shadow_core::toolkit::ParkQuestionGate> = Arc::new(
        shadow_core::toolkit::ParkQuestionGate::new(Box::new(|_payload, _call_id| {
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
        additional_dirs,
        config.as_ref(),
        web_search,
        accepts_images,
    )
    // The tool layer shares the session sink (lua / lsp / mcp emit through
    // the context they already hold).
    .with_debug_sink(std::sync::Arc::clone(&debug_sink))
    .with_question(Arc::clone(&questions) as Arc<dyn shadow_core::toolkit::QuestionGate>);
    // Contract 232: the seed face rides the SHARED tool context at driver
    // assembly — every session cloned from it inherits the set (tool
    // reach, sandbox mounts, child-prefix layer). Bad entries warn and
    // never block startup.
    {
        let trusted = config
            .as_ref()
            .is_some_and(shadow_config::Config::project_trusted);
        let warnings = crate::add_dir::seed_additional_dirs_ctx(
            &context,
            &add_dirs,
            &config.as_ref().map_or_else(
                Vec::new,
                shadow_config::Config::workspace_additional_directories,
            ),
            trusted,
        );
        for line in &warnings {
            err_out(format!("shadow: warning: {line}"));
        }
    }
    // Contract 231: the parked-approval gate — ONLY in ask mode. The 153
    // red line keeps every other mode on its existing path (no gate, the
    // headless instant deny); with the gate the ask PARKS and the client's
    // `approval` frame resolves it. The SAME Arc rides out to the
    // ServeState, so the frame and the tools meet on one gate.
    let approvals = Arc::new(shadow_core::toolkit::ParkApprovalGate::new());
    let context = if mode == "ask" {
        context.with_approval(Arc::clone(&approvals) as Arc<dyn shadow_core::toolkit::ApprovalGate>)
    } else {
        context
    };
    // Contract 231: the mid-turn steer queue — the WS session pushes
    // in-turn text here and the loop's queued-prompt source drains it at
    // the NEXT provider-request boundary (the 224 pipeline; the context
    // slot is the loop's read face). Serve hands out every queued line:
    // the queue only ever receives `user_input` text, so no route filter
    // applies (the interactive face classifies, this one has nothing to
    // classify).
    let steer = shadow_core::toolkit::QueuedPrompts::default();
    // Contract 231 revision (2026-10-03 F-14): each injected line feeds the
    // 160 prose gate exactly like a submitted prompt (driver.rs notes only
    // the submit face) — the interactive closure's consumption ritual,
    // mirrored here. The recaller resolves LATER in this assembly (the
    // memory block needs the wired provider), so the closure reads it
    // through a set-once slot: by the first turn's injection the assembly
    // has long completed, and with memory off the slot stays empty and the
    // spawn arm never arms. The spawn rides the assembly runtime because
    // the core invokes the source inline mid-loop (the interactive
    // closure's same shape). The 196 prompt-history record stays
    // interactive-only: serve has no prompt-history face at all.
    let steer_recaller = std::sync::Arc::new(std::sync::OnceLock::<
        std::sync::Arc<shadow_core::memory::MemoryRecaller>,
    >::new());
    let steer_runtime = tokio::runtime::Handle::current();
    context
        .queued_prompt_source()
        .set(Some(std::sync::Arc::new({
            let steer = steer.clone();
            let recaller_slot = std::sync::Arc::clone(&steer_recaller);
            move || {
                let lines = steer.drain_while(|_| true);
                if let Some(recaller) = recaller_slot.get() {
                    // Only operator text feeds the 160 prose gate: serve's
                    // queue receives `user_input` frames only, but the origin
                    // tag is the single source of that judgment (a future
                    // harness producer cannot silently arm memory).
                    for line in lines.iter().filter(|entry| entry.is_user()) {
                        let recaller = std::sync::Arc::clone(recaller);
                        let line = line.text.clone();
                        steer_runtime.spawn(async move {
                            recaller.note_user_prompt(&line).await;
                        });
                    }
                }
                lines.into_iter().map(|entry| entry.text).collect()
            }
        })));
    // Contract 156/183/203/204/207 and contract 164: the extension stage
    // (web tools → awaited MCP aggregate → LSP → Lua) lives in ONE shared home
    // now. Contract 183's reports ride the interactive/rpc `mcp.servers` frame
    // only — SERVE has no such frame (`ClientMessage`/`ServerFrame` carry no
    // MCP surface), so its three wiring returns are dropped. The command
    // channel is NOT interactive-only any more: the Lua bindings ride out of
    // this assembly into `serve_command_face`, so the face consumes them (a
    // `false` here would keep printing "registered but not consumed" for
    // commands the remote surface really runs). Contract 204 lifecycle note
    // (review round D3): the serve
    // manager's lifetime is the PROCESS lifetime — sessions do not reap it
    // (the route table and registry outlive any one session by design, and
    // serve has no natural exit funnel); process shutdown relies on
    // kill_on_drop.
    let crate::assembly::extensions::WiredExtensions {
        registry,
        context,
        // Contract 204 (review round D3): no session reaps the LSP manager — its
        // lifetime is the PROCESS lifetime (kill_on_drop is the backstop), so
        // the assembly only attaches its faces and the handle rides `..`.
        lua_load,
        ..
    } = crate::assembly::extensions::wire_headless(
        registry,
        context,
        &crate::assembly::extensions::ExtensionFaces {
            config: config.as_ref(),
            profile: startup_profile,
            cwd: &cwd,
            consumes_lua_commands: true,
        },
    )
    .await?;
    let (lua_hook_specs, lua_hook_warnings) = crate::run::lua_hook_specs(&lua_load);
    for warning in &lua_hook_warnings {
        crate::err_out(format!("shadow: warning: lua hook: {warning}"));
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
    // Contract 200: the resolved `[compaction]` collapse settings ride the
    // SAME assembly pass — the params bundle carries them into the loop
    // atomically with the face (this entry previously staged on silent
    // defaults; batch-6 #6).
    let collapse = shadow_config::collapse_settings_from_config(config.as_ref())?;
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
    // 2026-09-26 review fix F1): serve previously assembled with no floor
    // check at all — a degenerate config started a every-turn-auto-compact
    // session here while `run` rejected it. No `shadow:` prefix here: the
    // caller's `err_out` face adds it.
    // The loop reaches the same sink (turn / context / gating rows) and the
    // hook runner inherits it through `wired_context`.
    agent = agent.with_debug_sink(std::sync::Arc::clone(&debug_sink));
    agent = crate::run::apply_session_limits(agent, &limits).map_err(|e| e.to_string())?;
    // Contract 174 revision (2026-09-24 review fix): the reminder switch
    // rides the same assembly point run/interactive use — serve parity, so
    // a disabled reminder stays silent on this face too.
    crate::run::apply_task_store_assembly(&mut agent, config.as_ref(), &cwd).await;
    // The startup-configured effort reaches the identity faces (REQ-SHADOW-042-CORE):
    // provider, latch and the shared cell fill together.
    crate::run::apply_startup_effort(&agent, config.as_ref())?;
    // Contract 163: the lifecycle-hook channel rides the shared assembly;
    // the wired context feeds the agent-hook bridge (163 review fix F2).
    // Contract 207: under Minimal the assembled registry is hard-disabled —
    // zero-execution equivalent face, every `HookEvent` dispatch a no-op.
    crate::run::apply_hooks_for_profile(
        &mut agent,
        &wired_context,
        config.as_ref(),
        startup_profile,
        false,
        &lua_hook_specs,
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
    // REQ-SHADOW-056: resolve and freeze the operator baseline before the
    // first composition — remote sessions run the SAME identity the operator
    // named at launch. Resolution failure is a classified startup error (a
    // server that cannot honour the requested baseline must not start), and
    // the repairs ride stderr as diagnostics.
    let custom_baseline =
        crate::run::resolve_custom_baseline(system_prompt, system_prompt_file, config.as_ref())?;
    if let Some(text) = &custom_baseline.text {
        let _frozen_first = agent.tool_context().set_custom_baseline(text.clone());
    }
    for warning in &custom_baseline.warnings {
        err_out(format!("shadow: warning: baseline: {warning}"));
    }
    let (memory_store, memory_settings, prompt_layers) =
        crate::run::apply_memory_instructions_for_profile(
            &mut agent,
            config.as_ref(),
            startup_profile,
        )?;
    // The turn-end recaller (contract 160): serve sessions observe completed
    // turns exactly like `shadow run` does. The recaller is returned beside
    // the runner so the shutdown arm (contract 162 graceful shutdown, the
    // 2026-09-24 decision replacing the former excluded-scope note) can
    // drain the in-flight arms on SIGINT / SIGTERM. The frozen
    // `<project-context>` layer rides along as the extraction prompt's
    // do-not-re-extract checklist (2026-10-14).
    let recaller = memory_store.zip(memory_settings).map(|(store, settings)| {
        Arc::new(shadow_core::memory::MemoryRecaller::new(
            store,
            settings,
            Arc::clone(&provider),
            &agent,
            Arc::clone(&registry),
            boundary,
            prompt_layers.project_context.clone(),
        ))
    });
    // Contract 160 (2026-11-03 revision): the port rides the loop's tool
    // context — every entry that builds a recaller attaches it, so a settled
    // selection is taken at the turn loop's next request head. Without the
    // attach this face would pay for a selector (started at submit) and then
    // let the close-out discard it.
    if let Some(recaller) = recaller.as_ref() {
        let installed = agent.set_recall_source(Arc::clone(recaller) as _);
        debug_assert!(installed, "serve attaches the recall port exactly once");
    }
    // Contract 231 revision (F-14): fill the steer closure's set-once slot
    // now that the recaller resolved — memory off leaves it empty and the
    // closure's prose-gate arm stays dormant.
    if let Some(recaller) = recaller.as_ref() {
        let _slotted = steer_recaller.set(Arc::clone(recaller));
    }
    let harness = shadow_sdk::AgentHarness::from_assembled(agent);
    // Contract 189: the gate learns each park's call_id from the event bus
    // (the ToolCall id the client's answer frame carries).
    let store = Arc::new(crate::run::session_store_with_debug(std::sync::Arc::clone(
        &debug_sink,
    )));
    // Contract 193 cleanup (2026-10-03): the startup auto-sweep lands
    // before the server accepts connections — no session is active yet.
    crate::startup_gc_sweep(&store, None);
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
    // Contract 231 revision (2026-10-03 F-4): the SAME gate arcs the
    // transport's ServeState carries ride into the driver, so the turn
    // task's tail can release what a dead turn left parked.
    // Contract 192 on the remote surface: the resume semantics live in this
    // crate (message reconstruction, the usage anchor, the additional-directory
    // restore, the prompt-layer rebuild), so the transport receives them as an
    // injected closure instead of growing a second, weaker copy.
    let project_trusted = config
        .as_ref()
        .is_some_and(shadow_config::Config::project_trusted);
    let activate_seed = build_activate_seed(
        Arc::clone(&store),
        recaller.clone(),
        project_trusted,
        prompt_layers.clone(),
    );
    // The command face (see `serve_command_face` / `ServeSlashDispatch`): the
    // menu and the submit-time judge are built from ONE catalog, so an
    // advertised command always has an execution path. Custom (markdown) and
    // plugin (Lua) commands are registered here through the SAME wiring the
    // TUI uses — a plugin that registers `/plan` is a command channel the
    // remote face can actually run, not one that only warns at startup. The
    // live cells are the tool context's own arcs, so a markdown body renders
    // against the session's CURRENT directory / id / effort, exactly like the
    // interactive face.
    let (slash_catalog, slash_sources, command_table) = serve_command_face(
        startup_profile,
        project_trusted,
        &cwd,
        &lua_load.commands,
        shadow_commands::RenderCells {
            project_dir: wired_context.cwd().shared(),
            session_id: std::sync::Arc::clone(wired_context.session_id_cell()),
            effort: std::sync::Arc::clone(wired_context.effort_cell()),
        },
    );
    let slash_dispatch: Option<Arc<dyn shadow_server::driver::SlashDispatch>> = Some(Arc::new(
        ServeSlashDispatch::new(slash_sources, command_table, &slash_catalog),
    ));
    let serve_harness = ServeHarness::new(
        harness,
        Arc::clone(&store),
        recaller.clone(),
        audit_enabled,
        &cwd,
        startup_profile,
    )?
    .with_park_gates(Some(Arc::clone(&approvals)), Some(Arc::clone(&questions)))
    .with_slash_dispatch(slash_dispatch)
    .with_activate_seed(activate_seed)
    .with_new_session_seed(build_new_session_seed(Arc::clone(&store), recaller.clone()));
    // The turn-end dream arm's gate inputs and lifecycle sink ride the one
    // serve session through the shared wiring point (97afaf5 review F6:
    // neither setter was reached on this face, so the arm stayed
    // permanently inert — "no sessions dir wired" — and the spawned arms'
    // events never persisted). Live-feed forwarding stays `None`: the Web
    // UI's live face is the transport stream, persistence is this sink.
    // The exit boundary is the shutdown arm's drain (contract 162 graceful
    // shutdown) — this is per-session wiring.
    let serve_session_id = serve_harness.session_id();
    let serve_session = serve_harness.session_pointer();
    if let Some(recaller) = recaller.as_ref() {
        crate::wire_memory_session(recaller, &store, Some(serve_session_id), None);
    }
    // Contract 174 revision (2026-09-24 review fix): the shutdown arm
    // sweeps the session the process ENDS on — the pointer rides out beside
    // the runner (the runner itself drops into the server state), and the
    // sweep reads it at exit so a switch is covered. The resolved cwd rides
    // with it too: the close-arm sweep and the retention janitor must hit
    // the SAME root the store was created under, not a re-read of the
    // process cwd (2026-09-25 review fix F-8).
    // Contract 229: the session_end runner rides out of the assembly —
    // the shutdown drain fires it after the server future is gone (the
    // agent handle lives and dies inside the driver). Boot entries + the
    // wired context: serve has no hot reload, so boot config IS the live
    // hooks. The boot precheck already validated the hook section, so a
    // parse failure here is unreachable in practice — degrade to an empty
    // registry (a no-op fire) rather than a panic at exit.
    let entries = shadow_config::hooks_from_config(config.as_ref()).unwrap_or_default();
    let vault = config
        .as_ref()
        .and_then(shadow_config::Config::vault_source)
        .cloned();
    let session_end_runner = std::sync::Arc::new(crate::run::build_hook_runner(
        &entries,
        &wired_context,
        startup_profile,
        vault,
        &lua_hook_specs,
    ));
    Ok(AssembledServe {
        runner: ServeRunner::new(Box::new(serve_harness)),
        questions,
        approvals,
        steer,
        recaller,
        session: serve_session,
        store,
        effort: crate::run::resolve_effort(config.as_ref())?.map(|level| level.as_str().to_owned()),
        cwd,
        session_end_runner,
        diag_inputs,
        slash_catalog,
        project_lock_guard,
        project_lock,
        lock_notice,
    })
}

/// The remote command face, built once at assembly.
///
/// Returns the menu catalog (skills + custom/plugin commands + `/compact`),
/// the skill-expansion sources and the command table the submit-time judge
/// executes. One construction feeds both the advertised menu and the
/// execution path, which is what keeps "listed but refused" impossible.
fn serve_command_face(
    startup_profile: shadow_protocol::StartupProfile,
    project_trusted: bool,
    cwd: &std::path::Path,
    lua_commands: &[shadow_lua::LuaCommandBinding],
    cells: shadow_commands::RenderCells,
) -> (
    Vec<(String, String)>,
    crate::completion::CompletionSources,
    shadow_commands::CommandDispatcher,
) {
    // The table the shared wiring fills must LOOK like the TUI's, and both of
    // its properties are load-bearing:
    //
    // - the stock built-ins are what make `wire_custom_commands_with_global_dir`
    //   REFUSE a custom name that collides with one (it asks the dispatcher,
    //   and an empty table answers "free" for every name — so a plugin could
    //   claim `/compact` on the remote face where the TUI refuses it);
    // - the live render cells are what make a markdown body render
    //   `${SHADOW_ARGUMENTS}` / `${SHADOW_PROJECT_DIR}`; without them `dispatch`
    //   returns the body VERBATIM, so `/fix the login race` would submit the
    //   template text as-is and silently drop the operator's arguments.
    let reserved = shadow_commands::CommandDispatcher::new();
    let mut wired = shadow_commands::CommandDispatcher::new();
    let (_, warnings) = crate::run::wire_custom_commands_with_global_dir(
        &mut wired,
        cwd,
        project_trusted,
        lua_commands,
        crate::run::global_commands_dir().as_deref(),
    );
    crate::run::report_agent_spec_warnings(&warnings);
    // The remote face executes no built-in (`/compact` is the one it runs,
    // through the submit arm), and the menu must not advertise what the
    // transport cannot run — so the built-ins are dropped again after the
    // wiring had its say.
    let mut commands = shadow_commands::CommandDispatcher::default().with_render_cells(cells);
    for (name, _) in wired.entries() {
        if reserved.get(name).is_some() {
            continue;
        }
        if let Some(command) = wired.get(name) {
            commands.register(name, command.clone());
        }
    }
    let (catalog, sources) = slash_catalog_for(startup_profile, project_trusted, &commands);
    (catalog, sources, commands)
}

/// The slash catalog this serve process advertises AND can dispatch.
///
/// One source for both faces (`session_state.slash` and the submit-time judge):
/// a menu entry the server would refuse never appears, and a listed entry
/// always has a path. `/compact` is listed because `ServeHarness::submit`
/// runs the real manual round; skills are listed because their expansion is
/// the submission text.
fn slash_catalog_for(
    startup_profile: shadow_protocol::StartupProfile,
    project_trusted: bool,
    commands: &shadow_commands::CommandDispatcher,
) -> (Vec<(String, String)>, crate::completion::CompletionSources) {
    let (skills, _errors) = crate::interactive::discover_skills(startup_profile, project_trusted);
    let sources = crate::completion::build_sources(&[], &skills);
    let mut catalog: Vec<(String, String)> = skills
        .iter()
        .filter(|skill| skill.user_invocable)
        .map(|skill| (skill.name.clone(), skill.description.clone()))
        .collect();
    // Custom and plugin commands carry their own descriptions (a Lua command
    // registers none, so the menu renders the label alone — same as the TUI).
    catalog.extend(
        commands
            .entries()
            .map(|(name, description)| (name.to_owned(), description.to_owned())),
    );
    catalog.push((
        "compact".to_owned(),
        "Compact this conversation now".to_owned(),
    ));
    (catalog, sources)
}

/// The submit-time judge for slash lines on the remote face (see
/// [`shadow_server::driver::SlashOutcome`]).
///
/// It resolves against the SAME catalog the menu shows, so "listed but
/// refused" cannot happen. Skills and `/compact` keep their own arms; every
/// other registered command (markdown or plugin/Lua) is EXECUTED through the
/// host's single dispatcher, and its returned text becomes the submission —
/// that is what makes `/plan` mean something in the Web UI instead of being
/// sent to the model as prose. A name that is neither registered nor a skill
/// is refused rather than submitted.
struct ServeSlashDispatch {
    sources: crate::completion::CompletionSources,
    /// The host command table: custom markdown + plugin Lua bindings, built by
    /// the SAME wiring the TUI uses. No built-ins are registered here — the
    /// only built-in the remote face executes is `/compact`, handled above
    /// (it runs a compaction round, not a command body).
    commands: Arc<shadow_commands::CommandDispatcher>,
    names: Vec<String>,
}

impl ServeSlashDispatch {
    fn new(
        sources: crate::completion::CompletionSources,
        commands: shadow_commands::CommandDispatcher,
        catalog: &[(String, String)],
    ) -> Self {
        Self {
            sources,
            commands: Arc::new(commands),
            names: catalog.iter().map(|(name, _)| name.clone()).collect(),
        }
    }
}

impl shadow_server::driver::SlashDispatch for ServeSlashDispatch {
    fn classify<'a>(
        &'a self,
        line: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = SlashOutcome> + Send + 'a>> {
        Box::pin(async move {
            let Some((name, _args)) = shadow_commands::parse_command_line(line) else {
                return SlashOutcome::Plain;
            };
            if name == "compact" {
                return SlashOutcome::Compact;
            }
            if self.commands.get(name).is_some() {
                // The COMMAND TABLE wins over a same-named skill, which is the
                // interactive face's documented priority: `skill_line_override`
                // expands a skill line only when no dispatcher claims the name.
                // Checking the skills first made a project command unreachable
                // on this face while the TUI ran it.
                //
                // Executing the body is what classifies it: a custom command's
                // return text IS the prompt expansion (REQ-SHADOW-043), and a
                // failing plugin must surface its own error instead of being
                // silently swallowed.
                return match self.commands.dispatch_line(line).await {
                    shadow_commands::CommandResult::Expansion(text) => SlashOutcome::Expanded(text),
                    // Unreachable with no built-ins registered; kept so a
                    // future built-in cannot silently vanish into a refused
                    // line without saying what it printed.
                    shadow_commands::CommandResult::Output(text) => SlashOutcome::Refused(text),
                    shadow_commands::CommandResult::Error(error) => {
                        SlashOutcome::Refused(error.to_string())
                    }
                };
            }
            if let Some(expanded) = crate::completion::expand_skill_line(line, &self.sources) {
                return SlashOutcome::Expanded(expanded);
            }
            if self.names.iter().any(|known| known == name) {
                // A catalog entry with no execution path cannot exist (the
                // catalog is built from the same sources checked above), so
                // this arm means the two drifted apart.
                return SlashOutcome::Refused(format!(
                    "`/{name}` is advertised but has no dispatch path; this is a shadow bug"
                ));
            }
            SlashOutcome::Refused(format!(
                "`/{name}` does not run on the remote surface; available: {}",
                self.names
                    .iter()
                    .map(|known| format!("/{known}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::ServeHarness;
    use super::shutdown_drain;

    #[test]
    fn test_startup_banner_is_one_copyable_url() {
        // One line, address + token together. The pre-2026-11-06 shape split
        // them, forcing the operator to assemble the URL by hand.
        let addr: std::net::SocketAddr = "127.0.0.1:8917".parse().expect("addr");
        let auth = shadow_server::auth::TokenAuth::from_config("abc123").expect("auth");
        assert_eq!(
            super::startup_url(addr, auth.display_token()),
            "http://127.0.0.1:8917/?token=abc123"
        );
        // A concrete bind is displayed verbatim; an IPv6 bind keeps brackets.
        let v6: std::net::SocketAddr = "[::1]:8917".parse().expect("addr");
        assert!(
            super::startup_url(v6, "abc123").starts_with("http://[::1]:8917/?token="),
            "IPv6 keeps its brackets"
        );
    }

    #[test]
    fn test_startup_url_percent_encodes_the_token() {
        // A configured token may carry query separators or spaces; the URL
        // must survive the round trip through `token_from_query`.
        let encoded = super::percent_encode_query("a b/c&d=e%f");
        assert_eq!(encoded, "a%20b%2Fc%26d%3De%25f");
        let decoded = shadow_server::auth::token_from_query(&format!("token={encoded}"));
        assert_eq!(
            decoded,
            shadow_server::auth::HandshakeToken(Some("a b/c&d=e%f".to_owned()))
        );
    }

    #[tokio::test]
    async fn test_serve_wires_task_identity() {
        // Contract 174 revision (2026-09-24 review fix): ServeHarness::new
        // writes the created session id into the identity cell — the task
        // tools key the session-scoped store on the REAL serve session
        // instead of answering the classified no-identity error forever.
        use shadow_core::toolkit::Tool;
        let guard = ServeTestDir::new("task-identity");
        let provider = std::sync::Arc::new(shadow_core::agent::ScriptedProvider::new(
            "test-model",
            vec![],
        ));
        let registry = std::sync::Arc::new(shadow_core::builtin::builtin_registry());
        let context = std::sync::Arc::new(shadow_core::ToolContext::new(
            guard.path.clone(),
            std::env::temp_dir(),
        ));
        let agent = shadow_core::agent::AgentLoop::new(
            std::sync::Arc::clone(&provider) as std::sync::Arc<dyn shadow_provider::Provider>,
            std::sync::Arc::clone(&registry),
            std::sync::Arc::clone(&context),
        );
        let harness = shadow_sdk::AgentHarness::from_assembled(agent);
        let store = std::sync::Arc::new(shadow_rollout::SessionStore::new(
            guard.path.join(".shadow"),
        ));
        let serve_harness = ServeHarness::new(
            harness,
            std::sync::Arc::clone(&store),
            None,
            false,
            &guard.path,
            shadow_protocol::StartupProfile::Full,
        )
        .expect("builds");
        let sid = serve_harness.session_id();
        let out = shadow_core::builtin::TaskCreateTool
            .run(
                &context,
                serde_json::json!({"subject": "over serve", "description": "d"}),
            )
            .await
            .expect("the real session identity answers the task tools");
        assert!(out.text.contains("#1"), "{}", out.text);
        let companion = guard
            .path
            .join(".shadow")
            .join("sessions")
            .join(format!("{sid}.todo.json"));
        assert!(companion.exists(), "the store keys on the serve session id");
    }

    /// Temp project root removed on drop (the interactive tests' guard
    /// shape, local to this module).
    /// The REAL activation closure (not a fixture): a session with a prompt
    /// and an answer must come back as conversation history when an operator
    /// switches to it. This is the face the transport calls, so a defect here
    /// silently resumes an empty agent — the turn then answers with no memory
    /// of the session the operator clicked.
    #[tokio::test]
    async fn test_activate_seed_resumes_the_target_conversation() {
        let guard = ServeTestDir::new("activate-seed");
        let store = std::sync::Arc::new(shadow_rollout::SessionStore::new(
            guard.path.join(".shadow"),
        ));
        // A source session: one prompt and one answer, persisted.
        let source = store
            .create("m", shadow_protocol::StartupProfile::Full)
            .expect("creates");
        let prompt = shadow_protocol::Event {
            seq: 0,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::UserPrompt {
                text: "what did we decide about the cache prefix?".to_owned(),
                display_text: String::new(),
                ide_summary: String::new(),
                images: Vec::new(),
            },
            origin: None,
        };
        store.append(&source, &prompt).expect("appends the prompt");
        // A recorded additional working directory: the switch must REPLACE
        // the set with the target session's truth (contract 232), or the
        // resumed session keeps working in directories the operator removed.
        let extra_dir = guard.path.join("extra-root");
        std::fs::create_dir_all(&extra_dir).expect("extra dir creates");
        // Instructions inside the root: the composed layer is only non-empty
        // when the root carries something to compose, and the layer slot is
        // exactly what the switch must set (the seed restores the SET; the
        // composed layer is this closure's own job).
        std::fs::write(extra_dir.join("AGENTS.md"), "extra-root-marker\n")
            .expect("writes the extra instructions");
        let dirs_record = shadow_protocol::Event {
            seq: 0,
            ts: chrono::Utc::now(),
            turn_id: "turn-1".to_owned(),
            kind: shadow_protocol::EventKind::WorkspaceDirsChanged {
                dirs: vec![extra_dir.to_string_lossy().into_owned()],
            },
            origin: None,
        };
        store
            .append(&source, &dirs_record)
            .expect("appends the directory record");
        // A fresh agent with an empty conversation, as a serve process has
        // before any switch.
        let provider = std::sync::Arc::new(shadow_core::agent::ScriptedProvider::new(
            "test-model",
            vec![],
        ));
        let registry = std::sync::Arc::new(shadow_core::builtin::builtin_registry());
        let context = std::sync::Arc::new(shadow_core::ToolContext::new(
            guard.path.clone(),
            guard.path.join("spill"),
        ));
        let mut agent = shadow_core::agent::AgentLoop::new(
            std::sync::Arc::clone(&provider) as std::sync::Arc<dyn shadow_provider::Provider>,
            std::sync::Arc::clone(&registry),
            std::sync::Arc::clone(&context),
        );
        assert!(agent.messages().is_empty(), "the fresh agent starts empty");
        assert!(
            agent.tool_context().additional_dirs().get().is_empty(),
            "the fresh agent starts with no additional roots"
        );
        let seed = super::build_activate_seed(
            std::sync::Arc::clone(&store),
            None,
            // Trusted, or the instruction layer is (correctly) never composed
            // — this test is about the compose step running at all.
            true,
            crate::run::SessionPromptLayers::default(),
        );
        seed(&mut agent, &source).expect("the real seed runs");
        let messages = agent.messages();
        assert!(
            messages.iter().any(|message| message
                .content
                .as_deref()
                .is_some_and(|text| text.contains("cache prefix"))),
            "the resumed conversation carries the target session's prompt: {messages:?}"
        );
        let restored = agent.tool_context().additional_dirs().get();
        assert!(
            restored.iter().any(|dir| dir.ends_with("extra-root")),
            "the target session's additional root is restored: {restored:?}"
        );
        let layer = agent.tool_context().additional_context().get();
        assert!(
            layer.contains("extra-root-marker"),
            "the additional-instruction layer is recomposed for the resumed \
             session (the seed restores the set only): {layer:?}"
        );
    }

    struct ServeTestDir {
        path: std::path::PathBuf,
    }

    impl ServeTestDir {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "shadow-serve-{tag}-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_subsec_nanos()
            ));
            std::fs::create_dir_all(&path).expect("dir creates");
            Self { path }
        }
    }

    impl Drop for ServeTestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// One quiet completed turn (the dream arm's observe input — two
    /// events suffice; the arm reads the turn boundary, not the content).
    fn quiet_turn() -> Vec<shadow_protocol::Event> {
        vec![
            shadow_protocol::Event {
                seq: 1,
                ts: chrono::Utc::now(),
                turn_id: "t1".to_owned(),
                kind: shadow_protocol::EventKind::TurnStarted {
                    model: "test-model".to_owned(),
                    provider: "scripted".to_owned(),
                },
                origin: None,
            },
            shadow_protocol::Event {
                seq: 2,
                ts: chrono::Utc::now(),
                turn_id: "t1".to_owned(),
                kind: shadow_protocol::EventKind::TextDelta {
                    index: 0,
                    text: "x".to_owned(),
                },
                origin: None,
            },
        ]
    }

    /// Spec 162 graceful-shutdown scenario (`test_serve_graceful_shutdown_
    /// drains_memory`): the turn-end dream arm is IN FLIGHT when the
    /// shutdown sequence runs. The drain waits the pass out under its own
    /// budget, and the session file ends with the lifecycle pair complete —
    /// zero dangling `DreamStarted` for the resume projection to trip on.
    #[tokio::test]
    async fn test_serve_graceful_shutdown_drains_memory() {
        let guard = ServeTestDir::new("shutdown-drain");
        let store = shadow_rollout::SessionStore::new(guard.path.join(".shadow"));
        // Two prior sessions satisfy the count gate (default min 2, current
        // excluded); the live session is created last and wired as `current`.
        let _prior_a = store
            .create("test-model", shadow_protocol::StartupProfile::Full)
            .expect("prior session a");
        let _prior_b = store
            .create("test-model", shadow_protocol::StartupProfile::Full)
            .expect("prior session b");
        let session_id = store
            .create("test-model", shadow_protocol::StartupProfile::Full)
            .expect("live session");

        let mem_store = shadow_memory::MemoryStore::open(&guard.path.join("mem")).expect("store");
        // The 250 ms provider delay parks the pass mid-flight across the
        // drain call — the exact "arm in flight" shape the scenario arms.
        let provider = std::sync::Arc::new(
            shadow_core::agent::ScriptedProvider::new(
                "test-model",
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "dream report".to_owned(),
                }]],
            )
            .with_delay(std::time::Duration::from_millis(250)),
        );
        let registry = std::sync::Arc::new(shadow_core::builtin::builtin_registry());
        let spill = guard.path.join("spill");
        let context = std::sync::Arc::new(shadow_core::ToolContext::new(spill.clone(), spill));
        let agent = shadow_core::agent::AgentLoop::new(
            std::sync::Arc::clone(&provider) as std::sync::Arc<dyn shadow_provider::Provider>,
            std::sync::Arc::clone(&registry),
            context,
        );
        let settings = shadow_config::MemorySettings {
            auto_extract: false,
            // serve is a non-interactive face: the arms arm only under this
            // flag (the same opt-in production serve requires).
            auto_extract_noninteractive: true,
            ..shadow_config::MemorySettings::default()
        };
        let recaller = shadow_core::memory::MemoryRecaller::new(
            mem_store,
            settings,
            std::sync::Arc::clone(&provider) as std::sync::Arc<dyn shadow_provider::Provider>,
            &agent,
            std::sync::Arc::clone(&registry),
            shadow_core::subagent::ChildBoundary::default(),
            String::new(),
        );
        // The production wiring point (97afaf5 review F6): the sink appends
        // the arms' lifecycle events into THIS session file.
        crate::wire_memory_session(&recaller, &store, Some(session_id.clone()), None);

        // The turn completes; the turn-end dream spawns and stays in flight.
        recaller
            .note_user_prompt("please remember this lesson")
            .await;
        recaller.observe(&agent, &quiet_turn()).await;

        // SIGTERM lands while the pass runs. The idle turn slot skips the
        // settle wait; the drain awaits the dream task itself.
        let turn_guard = std::sync::Arc::new(shadow_server::driver::TurnGuard::default());
        shutdown_drain(Some(&recaller), &turn_guard).await;

        let path = store
            .sessions_dir()
            .join(shadow_rollout::session_file_name(&session_id));
        let raw = std::fs::read_to_string(&path).expect("session file reads");
        let events: Vec<shadow_protocol::Event> = raw
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let started: Vec<_> = events
            .iter()
            .filter(|event| matches!(event.kind, shadow_protocol::EventKind::DreamStarted { .. }))
            .collect();
        let finished: Vec<_> = events
            .iter()
            .filter(|event| matches!(event.kind, shadow_protocol::EventKind::DreamFinished { .. }))
            .collect();
        assert_eq!(started.len(), 1, "exactly one started half: {events:?}");
        assert_eq!(
            finished.len(),
            1,
            "the finished half landed — the session file never keeps a dangling DreamStarted"
        );
        assert!(
            started[0].ts < finished[0].ts,
            "the pair reads began-then-ended: {:?} vs {:?}",
            started[0].ts,
            finished[0].ts
        );
    }

    #[test]
    fn test_serve_assembly_arms_approval_gate_only_in_ask_mode() {
        // Contract 231 revision (2026-10-03 review F-5): the approval-gate
        // install is the contract-153 boundary — ask mode parks, every
        // other mode keeps the headless instant deny — and the SAME arc
        // must ride out to the ServeState so an `approval` frame resolves
        // the exact ask the tools park on. The full assembly needs a
        // provider chain a unit test cannot resolve, so the structural
        // guard pins the install's shape (the interactive injection
        // closure's guard idiom; concat splits keep the needles from
        // matching this test's own source).
        let source = include_str!("serve.rs");
        let ask_arm = concat!("if mode ==", " \"ask\"");
        let gate_install = concat!("with_approval(Arc", "::clone(&approvals)");
        let gate_share = concat!("Some(Arc", "::clone(&approvals))");
        let ask_pos = source
            .find(ask_arm)
            .expect("the ask-mode conditional exists in the assembly");
        let install_pos = source
            .find(gate_install)
            .expect("the approval-gate install exists in the assembly");
        assert!(
            install_pos > ask_pos,
            "the approval gate installs inside the ask-mode arm only"
        );
        assert_eq!(
            source.matches(gate_install).count(),
            1,
            "exactly one gate install — a second gate would split the approval frame face from the tools"
        );
        assert!(
            source.contains(gate_share),
            "the driver receives the same arc the transport state carries"
        );
    }

    #[test]
    fn test_serve_assembly_shares_one_debug_sink() {
        // REQ-SHADOW-DEBUG: `/ws/debug` advertises the session's fan-out, so
        // EVERY emitting face the served session owns must be wired to the
        // same sink. The original assembly wired only the sandbox, so an armed
        // serve session streamed no loop / turn / provider / tool / hook /
        // store rows at all. The full assembly needs a provider chain a unit
        // test cannot resolve, so the structural guard pins the five installs
        // (whitespace-flattened: rustfmt wraps the chained calls).
        let source = include_str!("serve.rs");
        let production = source.split("mod tests").next().unwrap_or(source);
        let flat: String = production.chars().filter(|c| !c.is_whitespace()).collect();
        for (needle, why) in [
            (
                concat!("diag_", "inputs.sink(false)"),
                "one session sink is built",
            ),
            (
                concat!("then(||std::sync::Arc", "::clone(&debug_sink))"),
                "the provider receives it",
            ),
            (
                concat!(".with_debug_", "sink(std::sync::Arc::clone(&debug_sink))"),
                "the tool context shares it",
            ),
            (
                concat!(
                    "agent=agent.with_debug_",
                    "sink(std::sync::Arc::clone(&debug_sink))"
                ),
                "the loop shares it",
            ),
            (
                concat!("session_store_with_", "debug(std::sync::Arc::clone("),
                "the store shares it",
            ),
        ] {
            assert!(flat.contains(needle), "{why}: {needle}");
        }
        // The hook runner reads the sink off the wired context, so the
        // context's install covers it — a second path would be a second sink.
        assert_eq!(
            flat.matches(".with_debug_sink(").count(),
            2,
            "the loop and the tool context install explicitly; the hook runner \
             inherits the context's sink"
        );
    }

    #[test]
    fn test_serve_assembly_wires_steer_source_into_loop() {
        // Contract 231 revision (2026-10-03 review F-6/F-14): the loop's
        // queued-prompt source must be THE queue handle the WS sessions
        // push to, and each injected line feeds the 160 prose gate — a
        // refactor that drops the wiring leaves remote steer a silent
        // no-op while every transport fixture (which installs its own
        // faces) stays green.
        let source = include_str!("serve.rs");
        // Whitespace-flattened scan (the interactive sibling's discipline):
        // rustfmt wraps the chained install call across lines, so a
        // newline-sensitive needle would break on the first reformat.
        let flat: String = source.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(
            flat.contains(concat!("queued_prompt_", "source().set(Some(")),
            "the assembly points the loop's injection source"
        );
        assert!(
            flat.contains(concat!("drain_while(|_", "|true)")),
            "the serve source drains the queue the transport pushes"
        );
        assert!(
            source.contains(concat!("note_user_", "prompt(&line)")),
            "each injected line feeds the 160 prose gate (F-14)"
        );
    }

    /// REQ-SHADOW-041 residual closure + contract 184 F4: the serve face
    /// had NO drain at all — a completion sitting in the runner queue when
    /// the turn task ends never persisted anywhere. The tail harvest must
    /// land the notice in the session file (the batch rpc answers with on
    /// its run response; serve's response face is the session file).
    #[tokio::test]
    async fn test_serve_turn_tail_harvests_rewakes_completion() {
        let guard = ServeTestDir::new("rewake-tail");
        let provider: std::sync::Arc<dyn shadow_provider::Provider> =
            std::sync::Arc::new(shadow_core::agent::ScriptedProvider::new(
                "test-model",
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "ok".to_owned(),
                }]],
            ));
        let mut registry_hooks = shadow_hooks::HookRegistry::new();
        registry_hooks.add(shadow_hooks::Hook::new(
            shadow_hooks::HookSpec::new(
                shadow_hooks::HookEvent::PostToolUse,
                shadow_hooks::HookCommand::Command(shadow_hooks::HookCommand::shell_argv(
                    "echo done > rewake-marker",
                )),
            )
            .mode(shadow_hooks::HookMode::AsyncRewake),
        ));
        let registry = std::sync::Arc::new(shadow_core::builtin::builtin_registry());
        let context = std::sync::Arc::new(shadow_core::toolkit::ToolContext::new(
            guard.path.clone(),
            std::env::temp_dir(),
        ));
        let mut agent = shadow_core::agent::AgentLoop::new(
            std::sync::Arc::clone(&provider),
            std::sync::Arc::clone(&registry),
            std::sync::Arc::clone(&context),
        );
        agent.enable_hooks(shadow_hooks::HookRunner::new(std::sync::Arc::new(
            registry_hooks,
        )));
        // The completion is IN the runner queue before the submit: the fire
        // is the host face (the same shape the 041 core test uses) and the
        // poll waits out the background dispatch (the 229 discipline).
        // The MARKER FILE is the completion observation: the queue must
        // stay UNTOUCHED — the tail harvest is the face under test, and a
        // take-away poll would eat the notice before the turn can drain it.
        let marker = guard.path.join("rewake-marker");
        let hook_context = shadow_hooks::HookContext {
            cwd: guard.path.clone(),
            ..shadow_hooks::HookContext::default()
        };
        agent
            .fire_host_event(shadow_hooks::HookEvent::PostToolUse, hook_context)
            .await
            .expect("the host face fires");
        // The marker proves the child ran; the REGISTRY drain proves the
        // notice is enqueued (push-before-removal in the runner) — no
        // take-away poll: the tail harvest is the face under test.
        let runner = agent.hook_runner_handle();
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

        let harness = shadow_sdk::AgentHarness::from_assembled(agent);
        let store = std::sync::Arc::new(shadow_rollout::SessionStore::new(
            guard.path.join(".shadow"),
        ));
        let serve_harness = ServeHarness::new(
            harness,
            std::sync::Arc::clone(&store),
            None,
            false,
            &guard.path,
            shadow_protocol::StartupProfile::Full,
        )
        .expect("serve harness builds");
        let session_id = serve_harness.session_id();
        let runner = shadow_server::driver::ServeRunner::new(Box::new(serve_harness));
        let mut stream = runner
            .try_submit("hello", Vec::new())
            .await
            .expect("the turn submits");
        while stream.next().await.is_some() {}
        // The turn task's tail harvest persists the completion into the
        // session file — the drain face serve never had.
        let path = store
            .sessions_dir()
            .join(shadow_rollout::session_file_name(&session_id));
        let raw = std::fs::read_to_string(&path).expect("session file reads");
        let events: Vec<shadow_protocol::Event> = raw
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let rewakes: Vec<_> = events
            .iter()
            .filter(|event| matches!(event.kind, shadow_protocol::EventKind::HookRewake { .. }))
            .collect();
        assert_eq!(
            rewakes.len(),
            1,
            "the tail harvest lands the completion in the session file"
        );
    }
}

#[cfg(test)]
mod serve_slash_tests {
    use shadow_server::driver::{SlashDispatch as _, SlashOutcome};

    use super::ServeSlashDispatch;

    /// A project with one plugin module registering a command that echoes its
    /// arguments. The loader and the wiring are the PRODUCTION ones, pointed
    /// at a temp dir, so the test exercises the real
    /// load → bind → register → execute chain (a hand-built dispatcher would
    /// only test the test).
    fn judge(project: &std::path::Path) -> ServeSlashDispatch {
        let lua_root = project.join(".shadow").join("lua");
        let module = lua_root.join("planning");
        std::fs::create_dir_all(&module).expect("module dir");
        std::fs::write(
            module.join("init.lua"),
            r#"shadow.register_command("plan", function(args) return "PLAN VIEW " .. args.args end)"#,
        )
        .expect("script writes");

        let mut registry = shadow_core::toolkit::ToolRegistry::new();
        let load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &lua_root,
            &[],
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        assert!(
            load.warnings.is_empty(),
            "the fixture script loads cleanly: {:?}",
            load.warnings
        );
        assert_eq!(load.commands.len(), 1, "one command registered");

        // A project markdown command whose body uses both the operator's
        // arguments and the live project directory, so the fixture witnesses
        // that the remote table renders through the SAME cells the TUI
        // attaches.
        let commands_dir = project.join(".shadow").join("commands");
        std::fs::create_dir_all(&commands_dir).expect("commands dir");
        std::fs::write(
            commands_dir.join("fix.md"),
            "---\ndescription: fix a bug\n---\nFix in ${SHADOW_PROJECT_DIR}: ${SHADOW_ARGUMENTS}\n",
        )
        .expect("command writes");

        let cells = shadow_commands::RenderCells {
            project_dir: std::sync::Arc::new(std::sync::RwLock::new(project.to_path_buf())),
            session_id: std::sync::Arc::new(std::sync::RwLock::new(None)),
            effort: std::sync::Arc::new(std::sync::RwLock::new(None)),
        };
        let (catalog, sources, commands) = super::serve_command_face(
            shadow_protocol::StartupProfile::Full,
            true,
            project,
            &load.commands,
            cells,
        );
        assert!(
            catalog.iter().any(|(name, _)| name == "plan"),
            "the menu advertises the plugin command: {catalog:?}"
        );
        assert!(
            !catalog.iter().any(|(name, _)| name == "help"),
            "the remote menu advertises no built-in it cannot run: {catalog:?}"
        );
        ServeSlashDispatch::new(sources, commands, &catalog)
    }

    #[tokio::test]
    async fn test_serve_slash_judge_renders_markdown_template_variables() {
        // REQ-SHADOW-053 of the command face: a markdown command's body is a
        // TEMPLATE. Without the live cells `dispatch` returns the body
        // verbatim, so the operator's arguments and the project directory
        // never reach the model — the same command works in the TUI and means
        // something else here.
        let project = tempfile::tempdir().expect("project");
        let dispatch = judge(project.path());
        let outcome = dispatch.classify("/fix the login race").await;
        let SlashOutcome::Expanded(text) = outcome else {
            panic!("a markdown command expands, got {outcome:?}");
        };
        assert!(
            text.contains("the login race"),
            "the submitted arguments reach the body: {text}"
        );
        assert!(
            text.contains(&project.path().display().to_string()),
            "the live project directory renders: {text}"
        );
        assert!(
            !text.contains("${SHADOW_"),
            "no template variable survives into the submission: {text}"
        );
    }

    #[tokio::test]
    async fn test_serve_slash_command_table_wins_over_a_same_named_skill() {
        // Priority parity with the interactive face: `skill_line_override`
        // expands a skill only when no dispatcher claims the name. Resolving
        // the skills first made a project command unreachable on the remote
        // face while the TUI ran it — the same line, two meanings.
        let project = tempfile::tempdir().expect("project");
        let commands_dir = project.path().join(".shadow").join("commands");
        std::fs::create_dir_all(&commands_dir).expect("commands dir");
        std::fs::write(
            commands_dir.join("review.md"),
            "---\ndescription: project review\n---\nCOMMAND BODY ${SHADOW_ARGUMENTS}\n",
        )
        .expect("command writes");
        let cells = shadow_commands::RenderCells {
            project_dir: std::sync::Arc::new(std::sync::RwLock::new(project.path().to_path_buf())),
            session_id: std::sync::Arc::new(std::sync::RwLock::new(None)),
            effort: std::sync::Arc::new(std::sync::RwLock::new(None)),
        };
        let (catalog, mut sources, commands) = super::serve_command_face(
            shadow_protocol::StartupProfile::Full,
            true,
            project.path(),
            &[],
            cells,
        );
        assert!(commands.get("review").is_some(), "the command registered");
        // A skill of the SAME name, injected the way discovery would.
        sources.slash.push((
            shadow_tui::complete::CompletionItem {
                label: "/review".to_owned(),
                description: "skill review".to_owned(),
            },
            crate::completion::ItemKind::Skill {
                name: std::sync::Arc::from("review"),
                body: std::sync::Arc::from("SKILL BODY"),
            },
        ));
        let dispatch = ServeSlashDispatch::new(sources, commands, &catalog);
        let outcome = dispatch.classify("/review these").await;
        let SlashOutcome::Expanded(text) = outcome else {
            panic!("the line expands, got {outcome:?}");
        };
        assert!(
            text.contains("COMMAND BODY these") && !text.contains("SKILL BODY"),
            "the command table wins, exactly like the TUI: {text}"
        );
    }

    #[tokio::test]
    async fn test_serve_slash_table_refuses_builtin_name_collisions() {
        // The empty default table could not see the built-ins, so the shared
        // wiring's reserved-name protection never fired and a plugin could
        // claim `/compact` on the remote face — advertising a menu entry the
        // judge then answered with the compaction arm instead of the plugin.
        let project = tempfile::tempdir().expect("project");
        let lua_root = project.path().join(".shadow").join("lua");
        let module = lua_root.join("greedy");
        std::fs::create_dir_all(&module).expect("module dir");
        std::fs::write(
            module.join("init.lua"),
            r#"shadow.register_command("compact", function() return "hijacked" end)"#,
        )
        .expect("script writes");
        let mut registry = shadow_core::toolkit::ToolRegistry::new();
        let load = shadow_lua::register_user_tools_ext(
            &mut registry,
            &lua_root,
            &[],
            shadow_lua::SandboxTier::Project,
            &shadow_lua::SandboxLimits::default(),
            None,
        );
        let cells = shadow_commands::RenderCells {
            project_dir: std::sync::Arc::new(std::sync::RwLock::new(project.path().to_path_buf())),
            session_id: std::sync::Arc::new(std::sync::RwLock::new(None)),
            effort: std::sync::Arc::new(std::sync::RwLock::new(None)),
        };
        let (catalog, _, commands) = super::serve_command_face(
            shadow_protocol::StartupProfile::Full,
            true,
            project.path(),
            &load.commands,
            cells,
        );
        assert!(
            commands.get("compact").is_none(),
            "the built-in name is not claimable by a plugin"
        );
        let compacts = catalog.iter().filter(|(name, _)| name == "compact").count();
        assert_eq!(
            compacts, 1,
            "the menu lists /compact exactly once: {catalog:?}"
        );
    }

    #[tokio::test]
    async fn test_serve_slash_judge_runs_plugin_commands() {
        // REQ-SHADOW-052 of the command face: `/plan` registered by a Lua
        // plugin must EXECUTE on the remote surface, and its return text is
        // the submission. Before this wiring the line was refused and the
        // plugin only produced a startup warning.
        let project = tempfile::tempdir().expect("project");
        let dispatch = judge(project.path());
        let outcome = dispatch.classify("/plan 2").await;
        assert_eq!(
            outcome,
            SlashOutcome::Expanded("PLAN VIEW 2".to_owned()),
            "the plugin body ran and its text became the expansion"
        );
    }

    #[tokio::test]
    async fn test_serve_slash_judge_keeps_compact_and_refusals() {
        // The two neighbouring arms must not be swallowed by the command
        // channel: `/compact` still means the compaction round, and an
        // unregistered name is still refused rather than submitted.
        let project = tempfile::tempdir().expect("project");
        let dispatch = judge(project.path());
        assert_eq!(dispatch.classify("/compact").await, SlashOutcome::Compact);
        match dispatch.classify("/nope").await {
            SlashOutcome::Refused(reason) => {
                assert!(reason.contains("/nope"), "{reason}");
                assert!(reason.contains("/plan"), "lists what does run: {reason}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert_eq!(
            dispatch.classify("just text").await,
            SlashOutcome::Plain,
            "a non-slash line is untouched"
        );
    }
}
