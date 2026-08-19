//! Remote control server (contract 029): `shadow serve --addr`.
//!
//! Starts the WS + Web UI server. The serve token comes from the
//! `SHADOW_SERVE_TOKEN` environment variable when set; otherwise a fresh
//! token is generated at startup and printed once so the operator can open
//! the Web UI with it.

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use shadow_server::ServeState;
use shadow_server::auth::{TokenAuth, TokenSource};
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
    let state = ServeState {
        auth,
        assets: WebAssets::embedded(),
        event_seq: Arc::new(AtomicU64::new(0)),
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
