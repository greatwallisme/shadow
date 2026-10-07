//! The `shadow mcp` command (contract 186 revision): configure, catalog
//! and inspect MCP servers without starting a session.
//!
//! `add` is the pre-wiring face: it verifies the handshake and persists
//! the tool catalog BEFORE the declaration lands in the config layer, so
//! the very next `shadow` startup reads the full advertised table at T0
//! (the KV-cache prefix is complete from turn one — the catalog cache's
//! whole point). `refresh` re-runs that face for declared servers; `list`
//! and `remove` are the catalog-housekeeping faces.
//!
//! The command family runs inside the process runtime (dispatch is
//! already async): a nested `Runtime::new()` here would panic on the
//! runtime worker thread.

use std::process::ExitCode;

use shadow_mcp::McpWiringServer;

/// Runs one `shadow mcp` action.
pub async fn run(action: crate::McpAction) -> ExitCode {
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
}

/// Builds the wiring server from the add arguments (exactly one of
/// `-- <argv>` / `--url`).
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
    let mut env: Vec<(String, String)> = Vec::new();
    for pair in env_vars {
        match pair.split_once('=') {
            Some((key, value)) => env.push((key.to_owned(), value.to_owned())),
            // cli NEW-4 (2026-10-05 批3c修订): a `--env KEY` without `=`
            // is named on stderr instead of being silently dropped — the
            // remaining well-formed entries still land.
            None => crate::err_out(format!(
                "shadow mcp add: `--env {pair}` carries no `=`; entry dropped"
            )),
        }
    }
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
            crate::err_out(
                "shadow mcp add: --url and the `-- <argv>` command form are mutually exclusive",
            );
            return ExitCode::from(2);
        }
        (None, None) => {
            crate::err_out("shadow mcp add: one of `-- <argv>` or --url is required");
            return ExitCode::from(2);
        }
    };
    // The duplicate-declaration check runs BEFORE the handshake: a name
    // already declared must fail cheaply (exit 2), never after a live
    // handshake left an orphan catalog entry behind.
    if let Err(e) = check_duplicate(&name, global) {
        crate::err_out(format!("shadow mcp add: {e}"));
        return ExitCode::from(2);
    }
    // Handshake + catalog BEFORE the declaration lands: a server that
    // cannot be reached is reported here, not at every future startup.
    let outcomes = shadow_mcp::handshake_all(std::slice::from_ref(&server)).await;
    let Some(outcome) = outcomes.into_iter().next() else {
        crate::err_out("shadow mcp add: no handshake ran");
        return ExitCode::from(1);
    };
    // A failed handshake names its failure class and message on stderr —
    // a silent nonzero exit would leave the operator guessing.
    let tools = match outcome.result {
        Ok(wired) => wired.tools,
        Err(warning) => {
            crate::err_out(format!(
                "shadow mcp add {}: handshake failed ({}): {}",
                warning.server, warning.kind, warning.message
            ));
            return ExitCode::from(1);
        }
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

/// Whether `[mcp.servers.<name>]` is already declared in the target
/// layer's shadow.toml. The check parses the file: an UNPARSABLE target
/// file is also a refusal (appending to a broken file would compound the
/// damage), reported with the parse error.
fn check_duplicate(name: &str, global: bool) -> Result<(), String> {
    let path = declaration_path(global)?;
    let existing = read_target_config(&path)?;
    if declares_server(&existing, name) {
        return Err(format!(
            "server `{name}` is already declared in {}; edit it there or `shadow mcp remove {name}` first",
            path.display()
        ));
    }
    Ok(())
}

/// Whether a parsed shadow.toml declares `[mcp.servers.<name>]`: dotted
/// section headers nest, so the containment check descends the two
/// intermediate tables instead of one flat dotted key.
fn declares_server(config: &toml::Table, name: &str) -> bool {
    config
        .get("mcp")
        .and_then(toml::Value::as_table)
        .and_then(|mcp| mcp.get("servers"))
        .and_then(toml::Value::as_table)
        .is_some_and(|servers| servers.contains_key(name))
}

/// The shadow.toml path the declaration lands in for this invocation.
fn declaration_path(global: bool) -> Result<std::path::PathBuf, String> {
    if global {
        shadow_config::platform_global_config_path()
            .ok_or_else(|| "global home directory unavailable".to_owned())
    } else {
        Ok(std::env::current_dir()
            .map_err(|e| format!("cwd unavailable: {e}"))?
            .join("shadow.toml"))
    }
}

/// Reads the target config file for the duplicate check. A missing file
/// is an empty table (nothing declared yet); an UNPARSABLE file is an
/// error — the add face never appends to a broken config.
fn read_target_config(path: &std::path::Path) -> Result<toml::Table, String> {
    let text = read_target_text(path)?;
    toml::from_str(&text).map_err(|e| format!("{} is not valid TOML: {e}", path.display()))
}

/// The raw text of the chosen layer's shadow.toml (empty when absent), read
/// ONCE for the parse AND the append (batch 4c2, NEW-8): the write path
/// used to read the file a second time for the text after parsing it.
fn read_target_text(path: &std::path::Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

/// Writes the `[mcp.servers.<name>]` declaration into the chosen layer's
/// shadow.toml, appending when the file exists.
///
/// The section is produced by the toml serializer (never hand-built
/// strings): an env value containing quotes or a name that needs quoting
/// round-trips as valid TOML, so the very next config load cannot fail on
/// what `mcp add` wrote.
fn write_declaration(name: &str, server: &McpWiringServer, global: bool) -> Result<(), String> {
    let path = declaration_path(global)?;
    let existing_text = read_target_text(&path)?;
    let existing: toml::Table = toml::from_str(&existing_text)
        .map_err(|e| format!("{} is not valid TOML: {e}", path.display()))?;
    if declares_server(&existing, name) {
        return Err(format!(
            "server `{name}` is already declared in {}; edit it there or `shadow mcp remove {name}` first",
            path.display()
        ));
    }

    // The declaration is built as a standalone toml document, then its
    // rendered section text is appended to the human-managed file (the
    // file's existing layout and comments are preserved).
    let mut declaration = toml::Table::new();
    let mut section = toml::Table::new();
    if let Some(argv) = &server.argv {
        section.insert("command".to_owned(), toml::Value::String(argv[0].clone()));
        if argv.len() > 1 {
            section.insert(
                "args".to_owned(),
                toml::Value::Array(
                    argv[1..]
                        .iter()
                        .map(|arg| toml::Value::String(arg.clone()))
                        .collect(),
                ),
            );
        }
        if !server.env.is_empty() {
            section.insert(
                "env".to_owned(),
                toml::Value::Array(
                    server
                        .env
                        .iter()
                        .map(|(key, value)| toml::Value::String(format!("{key}={value}")))
                        .collect(),
                ),
            );
        }
    }
    if let Some(url) = &server.url {
        section.insert("url".to_owned(), toml::Value::String(url.clone()));
    }
    if server.trusted {
        section.insert("trusted".to_owned(), toml::Value::Boolean(true));
    }
    section.insert(
        "connect_timeout_secs".to_owned(),
        toml::Value::Integer(i64::try_from(server.connect_timeout.as_secs()).unwrap_or(i64::MAX)),
    );
    let mut servers = toml::Table::new();
    servers.insert(name.to_owned(), toml::Value::Table(section));
    declaration.insert("mcp".to_owned(), {
        let mut mcp = toml::Table::new();
        mcp.insert("servers".to_owned(), toml::Value::Table(servers));
        toml::Value::Table(mcp)
    });

    // Render and trim to the `[mcp.servers.<name>]` section body: the
    // document header line stays out of the appended fragment.
    let rendered = toml::to_string(&declaration)
        .map_err(|e| format!("declaration serialization failed: {e}"))?;
    let section_text = rendered
        .strip_prefix("[mcp.servers]\n")
        .unwrap_or(&rendered);
    if !section_text.starts_with("[mcp.servers.") {
        return Err("declaration serialization produced no section".to_owned());
    }

    // The text already read above is the append base (NEW-8: no second read).
    let mut updated = existing_text;
    if !updated.ends_with('\n') && !updated.is_empty() {
        updated.push('\n');
    }
    updated.push('\n');
    updated.push_str(section_text);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    std::fs::write(&path, updated).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Re-handshakes declared servers and refreshes their catalog entries.
///
/// Per-server isolation (contract 186 revision): one server's handshake
/// failure removes that server's entry and reports the failure, but never
/// withholds the refresh of the remaining healthy servers. A whole-config
/// load failure is the only case that stops the face entirely.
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
            Ok(wired) => {
                shadow_mcp::catalog::store(server, &wired.tools);
                crate::out(format!(
                    "mcp {}: refreshed, {} tool(s) cataloged",
                    server.name,
                    wired.tools.len()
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
    let summaries = shadow_mcp::catalog::list();
    if summaries.is_empty() {
        crate::out("no cataloged MCP servers");
        return ExitCode::SUCCESS;
    }
    for summary in summaries {
        crate::out(format!(
            "mcp {}: {} tool(s) cataloged",
            summary.server, summary.tools
        ));
    }
    ExitCode::SUCCESS
}

/// Removes a server's catalog entry AND its declaration (cli NEW-3,
/// 2026-10-05 批3c修订, user decision = strip the declaration): the
/// project-layer `shadow.toml` section is stripped with text surgery
/// (the file's layout and comments survive, symmetric with `add`'s
/// append), so the documented `remove`-then-`add` loop actually closes.
/// A declaration living in the GLOBAL layer is kept and named — remove
/// never writes outside the project layer.
fn remove(name: &str) -> ExitCode {
    shadow_mcp::catalog::remove(name);
    match strip_project_declaration(name) {
        Ok(true) => {
            crate::out(format!(
                "mcp {name}: catalog entry removed, declaration stripped from ./shadow.toml"
            ));
        }
        Ok(false) => {
            let in_global = declaration_path(true).ok().is_some_and(|path| {
                read_target_config(&path).is_ok_and(|config| declares_server(&config, name))
            });
            if in_global {
                crate::out(format!(
                    "mcp {name}: catalog entry removed; the declaration lives in the GLOBAL \
                     layer — edit it there"
                ));
            } else {
                crate::out(format!("mcp {name}: catalog entry removed"));
            }
        }
        Err(error) => {
            crate::err_out(format!(
                "mcp {name}: catalog entry removed; declaration strip FAILED: {error}"
            ));
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

/// Strips one `[mcp.servers.<name>]` section (header through the next
/// section header or EOF) from ./shadow.toml. `Ok(true)` when a section
/// was removed; the rest of the file passes through verbatim.
///
/// # Errors
///
/// Returns the write error when the file cannot be rewritten.
fn strip_project_declaration(name: &str) -> Result<bool, String> {
    let path = declaration_path(false)?;
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let header_exact = format!("[mcp.servers.{name}]");
    let header_double = format!("[mcp.servers.\"{name}\"]");
    let header_single = format!("[mcp.servers.'{name}']");
    let mut out = String::with_capacity(text.len());
    let mut removed = false;
    let mut in_target = false;
    // split_inclusive keeps every line's ORIGINAL ending (a CRLF file stays
    // CRLF, a missing final newline stays missing) — the surgery removes
    // whole lines and touches nothing else (S10).
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == header_exact || trimmed == header_double || trimmed == header_single {
            in_target = true;
            removed = true;
            continue;
        }
        if in_target {
            // A SECTION HEADER ends the strip range: `[` opening and `]`
            // closing on the same line. A bare `[`-leading line inside a
            // multi-line array VALUE does not close the section.
            let is_header =
                trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() >= 2;
            if is_header {
                in_target = false;
                out.push_str(line);
            }
            continue;
        }
        out.push_str(line);
    }
    if removed {
        std::fs::write(&path, out)
            .map_err(|e| format!("cannot rewrite {}: {e}", path.display()))?;
    }
    Ok(removed)
}

/// The remove face for integration tests (the project-layer strip the
/// `remove` action performs).
///
/// # Panics
///
/// Panics when the process cwd is unavailable (the project layer cannot be
/// located).
#[must_use]
pub fn remove_for_test(name: &str) -> ExitCode {
    remove(name)
}

/// The declaration-writing face for integration tests: the project-layer
/// write the `add` action performs after its handshake (the tests drive
/// the real serializer — never a parallel hand-built copy).
///
/// # Errors
///
/// Surfaces the same classified write failures the add face reports.
pub fn write_declaration_for_test(server: &McpWiringServer) -> Result<(), String> {
    write_declaration(&server.name, server, false)
}

/// The duplicate-declaration face for integration tests: the same check
/// the `add` action runs BEFORE its handshake (project layer).
///
/// # Errors
///
/// Surfaces the same duplicate/parsable-file refusals the add face
/// reports.
pub fn check_duplicate_for_test(name: &str) -> Result<(), String> {
    check_duplicate(name, false)
}
