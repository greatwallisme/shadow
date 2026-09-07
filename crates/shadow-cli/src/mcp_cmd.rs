//! The `shadow mcp` command (contract 186 revision): configure, catalog
//! and inspect MCP servers without starting a session.
//!
//! `add` is the pre-wiring face: it verifies the handshake and persists
//! the tool catalog BEFORE the declaration lands in the config layer, so
//! the very next `shadow` startup reads the full advertised table at T0
//! (the KV-cache prefix is complete from turn one — the catalog cache's
//! whole point). `refresh` re-runs that face for declared servers; `list`
//! and `remove` are the catalog-housekeeping faces.

use std::fmt::Write as _;
use std::process::ExitCode;

use shadow_mcp::McpWiringServer;

/// Runs one `shadow mcp` action.
#[must_use]
pub fn run(action: crate::McpAction) -> ExitCode {
    let runtime = tokio::runtime::Runtime::new().expect("tokio runtime for the mcp command");
    runtime.block_on(async {
        match action {
            crate::McpAction::Add {
                name,
                command,
                url,
                env_vars,
                trusted,
                connect_timeout_secs,
                global,
            } => {
                add(
                    name,
                    command,
                    url,
                    env_vars,
                    trusted,
                    connect_timeout_secs,
                    global,
                )
                .await
            }
            crate::McpAction::Refresh { name } => refresh(name.as_deref()).await,
            crate::McpAction::List => list(),
            crate::McpAction::Remove { name } => remove(&name),
        }
    })
}

/// Builds the wiring server from the add arguments (exactly one of
/// `--command` / `--url`).
#[allow(
    clippy::too_many_arguments,
    reason = "the clap action struct fans out into named parameters; each is one declaration field"
)]
async fn add(
    name: String,
    command: Option<Vec<String>>,
    url: Option<String>,
    env_vars: Vec<String>,
    trusted: bool,
    connect_timeout_secs: u64,
    global: bool,
) -> ExitCode {
    let env: Vec<(String, String)> = env_vars
        .iter()
        .filter_map(|pair| {
            pair.split_once('=')
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
        })
        .collect();
    let server = match (command, url) {
        (Some(argv), None) => McpWiringServer::stdio(
            name.clone(),
            argv,
            env,
            trusted,
            std::time::Duration::from_secs(connect_timeout_secs),
        ),
        (None, Some(url)) => McpWiringServer::remote(
            name.clone(),
            url,
            trusted,
            std::time::Duration::from_secs(connect_timeout_secs),
        ),
        (Some(_), Some(_)) => {
            crate::err_out("shadow mcp add: --command and --url are mutually exclusive");
            return ExitCode::from(2);
        }
        (None, None) => {
            crate::err_out("shadow mcp add: one of --command or --url is required");
            return ExitCode::from(2);
        }
    };
    // Handshake + catalog BEFORE the declaration lands: a server that
    // cannot be reached is reported here, not at every future startup.
    let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&server)).await;
    let Some(outcome) = outcomes.into_iter().next() else {
        crate::err_out("shadow mcp add: no handshake ran");
        return ExitCode::from(1);
    };
    let Ok((_client, tools)) = outcome.result else {
        return ExitCode::from(1);
    };
    shadow_mcp::catalog::store(&server, &tools);
    // The declaration lands in the chosen config layer.
    match write_declaration(&name, &server, global) {
        Ok(()) => {
            crate::out(format!(
                "mcp {name}: handshaken, {} tool(s) cataloged, declaration written ({})",
                tools.len(),
                if global { "global" } else { "project" }
            ));
            ExitCode::SUCCESS
        }
        Err(e) => {
            crate::err_out(format!("shadow mcp add: {e}"));
            // The catalog entry is harmless (fingerprint-addressed); the
            // declaration is the failure.
            ExitCode::from(1)
        }
    }
}

/// Writes the `[mcp.servers.<name>]` declaration into the chosen layer's
/// shadow.toml, appending when the file exists.
fn write_declaration(name: &str, server: &McpWiringServer, global: bool) -> Result<(), String> {
    let path = if global {
        shadow_config::platform_global_config_path()
            .ok_or_else(|| "global home directory unavailable".to_owned())?
    } else {
        std::env::current_dir()
            .map_err(|e| format!("cwd unavailable: {e}"))?
            .join("shadow.toml")
    };
    let mut section = format!("\n[mcp.servers.{name}]\n");
    if let Some(argv) = &server.argv {
        let _ = writeln!(section, "command = {:?}", argv[0]);
        if argv.len() > 1 {
            let args: Vec<String> = argv[1..].iter().map(|a| format!("{a:?}")).collect();
            let _ = writeln!(section, "args = [{}]", args.join(", "));
        }
        if !server.env.is_empty() {
            let envs: Vec<String> = server
                .env
                .iter()
                .map(|(k, v)| format!("{k}={v:?}"))
                .collect();
            let _ = writeln!(section, "env = [{}]", envs.join(", "));
        }
    }
    if let Some(url) = &server.url {
        let _ = writeln!(section, "url = {url:?}");
    }
    if server.trusted {
        section.push_str("trusted = true\n");
    }
    let _ = writeln!(
        section,
        "connect_timeout_secs = {}",
        server.connect_timeout.as_secs()
    );
    let mut existing = std::fs::read_to_string(&path).unwrap_or_default();
    if existing.contains(&format!("[mcp.servers.{name}]")) {
        return Err(format!(
            "server `{name}` is already declared in {}; edit it there or `shadow mcp remove {name}` first",
            path.display()
        ));
    }
    if !existing.ends_with('\n') && !existing.is_empty() {
        existing.push('\n');
    }
    existing.push_str(&section);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(&path, existing).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Re-handshakes declared servers and refreshes their catalog entries.
async fn refresh(name: Option<&str>) -> ExitCode {
    let config = match crate::run::precheck_hooks() {
        Ok(config) => config,
        Err(e) => {
            crate::err_out(format!("shadow mcp refresh: {e}"));
            return ExitCode::from(2);
        }
    };
    let Some(servers) = crate::run::declared_mcp_servers(Some(&config)) else {
        crate::err_out("shadow mcp refresh: no MCP servers declared");
        return ExitCode::from(1);
    };
    let servers: Vec<McpWiringServer> = match name {
        Some(name) => servers
            .into_iter()
            .filter(|server| server.name == name)
            .collect(),
        None => servers,
    };
    if servers.is_empty() {
        crate::err_out("shadow mcp refresh: no such declared server");
        return ExitCode::from(1);
    }
    let outcomes = shadow_mcp::handshake_all(&servers).await;
    let mut failures = 0usize;
    for (server, outcome) in servers.iter().zip(outcomes) {
        match outcome.result {
            Ok((_client, tools)) => {
                shadow_mcp::catalog::store(server, &tools);
                crate::out(format!(
                    "mcp {}: refreshed, {} tool(s) cataloged",
                    server.name,
                    tools.len()
                ));
            }
            Err(warning) => {
                failures += 1;
                // A failed refresh drops the stale catalog: the next
                // session degrades to the late-landing face instead of
                // advertising tools the server no longer has.
                shadow_mcp::catalog::remove(&server.name);
                crate::err_out(format!(
                    "mcp {}: refresh failed ({}): {}",
                    warning.server, warning.kind, warning.message
                ));
            }
        }
    }
    if failures > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Lists the persisted catalog entries.
fn list() -> ExitCode {
    let names = shadow_mcp::catalog::list();
    if names.is_empty() {
        crate::out("no cataloged MCP servers");
        return ExitCode::SUCCESS;
    }
    for name in names {
        let tools = shadow_mcp::catalog::load_by_name(&name).map_or(0, |entry| entry.tools.len());
        crate::out(format!("mcp {name}: {tools} tool(s) cataloged"));
    }
    ExitCode::SUCCESS
}

/// Removes a server's catalog entry (the declaration itself lives in the
/// config file the operator edits).
fn remove(name: &str) -> ExitCode {
    shadow_mcp::catalog::remove(name);
    crate::out(format!("mcp {name}: catalog entry removed"));
    ExitCode::SUCCESS
}
