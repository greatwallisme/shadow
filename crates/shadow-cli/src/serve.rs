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
//! routing), web-tool registration, MCP wiring, session limits and the
//! composed system prompt — then hands the assembled harness to
//! `shadow_server` behind its [`ServeDriver`] face. `shadow-server` holds
//! no assembly decisions of its own (the transport drives, it does not
//! assemble); a local stand-in test driver keeps the transport scenarios
//! provider-free.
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
pub async fn run(addr: SocketAddr) -> ExitCode {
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
    let driver = match assemble_driver().await {
        Ok(driver) => driver,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let state = ServeState {
        auth,
        assets: WebAssets::embedded(),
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

/// Assembles the real serve driver (contract 162): provider → registry →
/// gated context → web tools → MCP → session limits → wired harness →
/// composed prompt → rollout-backed [`ServeHarness`]. Every helper is the
/// `run` / `rpc` / interactive shared one; this function adds ordering and
/// serve-specific defaults only (no approval gate: ask denies at once).
async fn assemble_driver() -> Result<ServeRunner, String> {
    let config = crate::run::load_config().ok();
    let provider = crate::run::build_provider(None, config.as_ref())?;
    let mut registry = shadow_core::tooling::builtin_registry();
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let rules = crate::load_rules(&cwd, config.as_ref())?;
    let sandbox = crate::sandbox_gate(config.as_ref()).await?;
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    let web_search = crate::run::resolve_web_search(config.as_ref())?;
    // `no_approve = false` is fixed for serve (see module docs): a remote
    // client never rides the operator's terminal trust override.
    let context = crate::run::gated_context(
        cwd.clone(),
        false,
        mode,
        rules,
        sandbox,
        config.as_ref(),
        web_search,
    );
    shadow_core::tooling::register_web_tools(&mut registry, context.web_search.is_some());
    crate::run::wire_mcp_into_registry(&mut registry, config.as_ref()).await;
    let registry = Arc::new(registry);
    let limits = shadow_config::resolve_session_limits(
        provider.capability().context_window,
        config.as_ref(),
    )?;
    let harness = shadow_sdk::AgentHarness::new_with_limits(
        Arc::clone(&provider),
        Arc::clone(&registry),
        &Arc::new(context),
        limits,
    );
    let store = Arc::new(crate::run::session_store());
    let serve_harness = ServeHarness::new(harness, store)?;
    Ok(ServeRunner::new(Box::new(serve_harness)))
}
