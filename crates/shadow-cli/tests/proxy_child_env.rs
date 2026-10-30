//! Contract 234 structural guards: the proxy decision is shadow-internal.
//!
//! The user decision (2026-10-18) was explicit: a configured proxy affects
//! shadow's own egress only — bash, MCP stdio servers, LSP servers and hook
//! commands keep the environment they had before. These guards fail if a
//! future change starts seeding proxy variables into a child process.

use std::path::Path;

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
}

fn read(relative: &str) -> String {
    let path = workspace_root().join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|error| {
        String::from_utf8_lossy(format!("UNREADABLE {}: {error}", path.display()).as_bytes())
            .into_owned()
    })
}

/// The production half of a source file (everything before the first
/// `#[cfg(test)]`), so test fixtures never satisfy or violate a guard.
fn production(relative: &str) -> String {
    let source = read(relative);
    source
        .split("#[cfg(test)]")
        .next()
        .unwrap_or(&source)
        .to_owned()
}

/// The proxy environment variable names a child face must never export.
const PROXY_ENV_NAMES: [&str; 8] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

#[test]
fn test_hook_env_whitelist_carries_no_proxy_names() {
    // Hooks build their child env from `env_clear` + an operational seed
    // list + an operator-configured whitelist. None of those may name a
    // proxy variable: a hook command inheriting the corporate proxy is the
    // child-process leak the contract forbids.
    let source = production("crates/shadow-hooks/src/runner.rs");
    for name in PROXY_ENV_NAMES {
        assert!(
            !source.contains(&format!("\"{name}\"")),
            "hook runner must not seed or whitelist `{name}`"
        );
    }
    assert!(
        source.contains("seed_operational_env_tokio"),
        "the operational seed rides the shared child_env single source"
    );
    assert!(
        !source.contains("OPERATIONAL_ENV_SEEDS"),
        "the seed list no longer lives as a local copy in the runner — it is single-sourced to shadow-protocol's child_env"
    );
}

#[test]
fn test_child_spawn_faces_do_not_read_the_proxy_plan() {
    // The bash, MCP stdio, LSP spawn and hook runner faces must not consult
    // the proxy plan at all: reading it there would create the injection
    // path this contract rules out.
    for relative in [
        "crates/shadow-hooks/src/runner.rs",
        "crates/shadow-lsp/src/connection.rs",
    ] {
        let source = production(relative);
        assert!(
            !source.contains("proxy::active_plan")
                && !source.contains("proxy::active_endpoint")
                && !source.contains("install_plan"),
            "{relative} must not consume the proxy plan for a child process"
        );
    }
    // `shadow-mcp`'s SSE transport DOES consume the plan (it is an outbound
    // HTTP face); only the stdio spawn path is off limits. Pin that split so
    // the guard above cannot be satisfied by removing the legitimate use.
    let transport = production("crates/shadow-mcp/src/transport.rs");
    assert!(
        transport.contains("shadow_protocol::proxy::active_endpoint"),
        "the MCP SSE dial keeps consuming the plan (the outbound face)"
    );
    let stdio_spawn = transport
        .split("impl StdioTransport")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n\n").next())
        .expect("the stdio transport impl exists");
    assert!(
        !stdio_spawn.contains("proxy::"),
        "the stdio spawn path must not touch the proxy plan"
    );
}

#[test]
fn test_bash_tool_does_not_export_proxy_vars() {
    let source = production("crates/shadow-core/src/builtin/mod.rs");
    for name in PROXY_ENV_NAMES {
        assert!(
            !source.contains(&format!("command_builder.env(\"{name}\"")),
            "the bash tool must not export `{name}` into a child"
        );
    }
}

#[test]
fn test_vault_source_installs_before_proxy_resolution() {
    // Contract 234: `proxy.url` may be a whole-string `vault://` reference,
    // and `proxy_plan_from_config` reads the resolver off the config it is
    // given. Resolving the proxy first made every vault-backed proxy URL fail
    // at startup with "no vault source installed". Pin the order.
    let source = production("crates/shadow-cli/src/run.rs");
    let start = source
        .find("pub(crate) fn precheck_hooks")
        .expect("the shared precheck exists");
    let body = &source[start..];
    let end = body.find("\n}\n").expect("the precheck closes");
    let body = &body[..end];
    let vault = body
        .find("install_vault_source")
        .expect("the precheck installs the vault source");
    let proxy = body
        .find("proxy_plan_from_config")
        .expect("the precheck resolves the proxy");
    assert!(
        vault < proxy,
        "the vault source must install before the proxy is resolved \
         (otherwise a `vault://` proxy URL is unresolvable)"
    );
    assert!(
        body.contains("let config = crate::vault_cmd::install_vault_source"),
        "the precheck must keep feeding the returned config to the proxy face"
    );
}
