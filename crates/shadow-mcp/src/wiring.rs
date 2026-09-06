//! Production wiring (contract 161): connects declared MCP servers and
//! injects their tools into the session's tool registry through the
//! contract-012 registration face.
//!
//! One assembly point, shared by every entry point (run / interactive /
//! rpc): each configured server connects in declaration order —
//! `initialize` → `tools/list` → [`register_mcp_tools`] — and a failure
//! degrades that server only. A failed server never aborts the session: it
//! produces one warning naming the server and the error class, and the rest
//! of the registry (and the session) builds as usual.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;

use crate::client::{McpClient, McpServerConfig, TransportKind};
use crate::error::McpErrorKind;
use crate::tool::register_mcp_tools;
use shadow_core::tools::ToolRegistry;

/// A successfully wired server's report (contract 183): the single source
/// for every MCP-facing presentation surface — the `/mcp:<name>` completion
/// entry, the local info panel and the rpc `mcp.servers` increment. Tool
/// names are the post-guard survivor list (a 077 collision skip never
/// appears), in registration order.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct McpServerReport {
    /// The configured server name.
    pub name: String,
    /// The transport label: `stdio`, `http` or `sse`.
    pub transport: &'static str,
    /// Whether tool output passes through unsanitized.
    pub trusted: bool,
    /// The registered tools, registration order.
    pub tools: Vec<String>,
}

impl McpServerReport {
    /// Derives the transport label from a wiring declaration: the same
    /// `argv`-vs-`url` split (and the same SSE scheme judgment, plaintext and
    /// TLS dialects alike) the dial itself uses, so the label can never
    /// disagree with the wire.
    #[must_use]
    pub fn transport_label(server: &McpWiringServer) -> &'static str {
        if server.argv.is_some() {
            "stdio"
        } else if server
            .url
            .as_deref()
            .is_some_and(|url| url.starts_with("sse://") || url.starts_with("sse+tls://"))
        {
            "sse"
        } else {
            "http"
        }
    }

    /// The `/mcp:<name>` completion entry: label plus the fixed
    /// `MCP · <transport> · N tools` description (contract 183 decision).
    #[must_use]
    pub fn completion_entry(&self) -> (String, String) {
        (
            format!("/mcp:{}", self.name),
            format!("MCP · {} · {} tools", self.transport, self.tools.len()),
        )
    }

    /// The local info panel for one server (contract 183 decision: local
    /// rendering, no model turn). Lines, in order: header, transport +
    /// trust (both the boolean and its `trusted`/`untrusted` reading), then
    /// one line per tool.
    #[must_use]
    pub fn panel(&self) -> String {
        let mut lines = vec![
            format!("mcp server: {}", self.name),
            format!(
                "transport: {}  trusted: {} ({})",
                self.transport,
                self.trusted,
                if self.trusted { "trusted" } else { "untrusted" }
            ),
            format!("tools ({}):", self.tools.len()),
        ];
        lines.extend(self.tools.iter().map(|tool| format!("  {tool}")));
        lines.join("\n")
    }

    /// The overview line set for `/mcp` with no argument: one line per
    /// wired server, or the empty-state message.
    #[must_use]
    pub fn overview(wired: &[McpServerReport]) -> String {
        if wired.is_empty() {
            return "no MCP servers connected".to_owned();
        }
        wired
            .iter()
            .map(|report| report.completion_entry().1 + " — " + &report.name)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A per-server wiring outcome warning (contract 161 failure semantics):
/// one line per failed server, naming the server and the error class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpWiringWarning {
    /// The configured server name.
    pub server: String,
    /// The coarse error class (`transport` / `protocol` / `handshake`).
    pub kind: &'static str,
    /// The diagnostic message.
    pub message: String,
}

/// One configured server, transport-agnostic: the minimal shape the wiring
/// face needs. Built from `shadow-config`'s resolved `[mcp.servers.<name>]`
/// entries by the entry point (the conversion rides there so `shadow-mcp`
/// keeps no dependency on the config crate).
#[derive(Debug, Clone)]
pub struct McpWiringServer {
    /// The configured name; surfaces in errors, warnings and tool metadata.
    pub name: String,
    /// `stdio` server argv (`command` + `args`).
    pub argv: Option<Vec<String>>,
    /// Extra `stdio` child-process environment variables.
    pub env: Vec<(String, String)>,
    /// The remote endpoint URL, when the remote form is declared.
    pub url: Option<String>,
    /// `trusted = true` passes tool output straight through; `false` (the
    /// default) sanitizes it behind the contract-033 data boundary.
    pub trusted: bool,
    /// The handshake timeout (the resolved `connect_timeout_secs`).
    pub connect_timeout: Duration,
}

impl McpWiringServer {
    /// Builds a stdio-form server.
    #[must_use]
    pub fn stdio(
        name: impl Into<String>,
        argv: Vec<String>,
        env: Vec<(String, String)>,
        trusted: bool,
        connect_timeout: Duration,
    ) -> Self {
        Self {
            name: name.into(),
            argv: Some(argv),
            env,
            url: None,
            trusted,
            connect_timeout,
        }
    }

    /// Builds a remote-form server; `url` scheme picks the transport
    /// (`sse://` → SSE, otherwise streamable HTTP).
    #[must_use]
    pub fn remote(
        name: impl Into<String>,
        url: impl Into<String>,
        trusted: bool,
        connect_timeout: Duration,
    ) -> Self {
        Self {
            name: name.into(),
            argv: None,
            env: Vec::new(),
            url: Some(url.into()),
            trusted,
            connect_timeout,
        }
    }

    /// The transport-facing config (contract 012 shape): the declared
    /// timeout bounds both the connect handshake and later tool calls
    /// riding this connection.
    ///
    /// # Errors
    ///
    /// Returns a diagnostic when neither the stdio nor the remote form is
    /// populated.
    pub fn to_server_config(&self) -> Result<McpServerConfig, String> {
        let config = if let Some(argv) = &self.argv {
            // The declared `env` rides the stdio branch: dropping it here
            // would strand the resolved variables in the wiring face — the
            // child would spawn without its configured credentials (the
            // contract-161 review found exactly that break; this pass is
            // the single point the declaration meets the transport).
            McpServerConfig::stdio(self.name.clone(), argv.clone()).with_env(self.env.clone())
        } else {
            let url = self
                .url
                .as_deref()
                .ok_or_else(|| format!("mcp server `{}` declares no url", self.name))?;
            let kind = if url.starts_with("sse://") || url.starts_with("sse+tls://") {
                TransportKind::Sse
            } else {
                TransportKind::StreamableHttp
            };
            // An `sse://` / `sse+tls://` scheme is the shadow config dialect
            // for the SSE transport; the wire endpoint itself speaks
            // http(s), so the scheme is rewritten for the transport dial.
            // The dialect keeps the operator's port-scheme pairing: the
            // plaintext form rewrites to `http://`, the TLS form to
            // `https://` (never downgraded) — TLS for the SSE transport is
            // reachable ONLY through `sse+tls://` (081 fifth revision; an
            // explicit `https://` declares streamable HTTP, not SSE).
            let url = url
                .replacen("sse+tls://", "https://", 1)
                .replacen("sse://", "http://", 1);
            McpServerConfig::http(self.name.clone(), kind, url)
        };
        let config = if self.trusted {
            config
        } else {
            config.untrusted()
        };
        Ok(McpServerConfig {
            timeout: self.connect_timeout,
            ..config
        })
    }
}

/// Connects every configured server and injects its tools into `registry`
/// after the built-ins (registration order 内建 → 扩展 → MCP, contract 012).
/// Servers are processed in declaration order; a server that fails to
/// connect, complete the handshake, or enumerate its tools produces one
/// warning in the returned list and is skipped — never an abort. A tool the
/// registration guard skipped by name collision (contract 077) also rides a
/// warning: the handshake succeeded, so a silent skip here would read as a
/// fully-wired server.
///
/// Returns the per-server warnings (empty when every server wired). See
/// [`wire_mcp_servers_with_reports`] when the per-server reports are also
/// needed (contract 183 presentation surfaces).
pub async fn wire_mcp_servers(
    registry: &mut ToolRegistry,
    servers: &[McpWiringServer],
) -> Vec<McpWiringWarning> {
    wire_mcp_servers_with_reports(registry, servers).await.1
}

/// [`wire_mcp_servers`] plus the per-server report (contract 183): every
/// successfully wired server yields an [`McpServerReport`] (declaration
/// order, post-guard tool list) alongside the same warnings the plain wire
/// returns — the presentation surfaces and the warnings stay one wire.
pub async fn wire_mcp_servers_with_reports(
    registry: &mut ToolRegistry,
    servers: &[McpWiringServer],
) -> (Vec<McpServerReport>, Vec<McpWiringWarning>) {
    let mut reports = Vec::new();
    let mut warnings = Vec::new();
    for server in servers {
        match wire_one_server(registry, server).await {
            Ok(outcome) => {
                if !outcome.skipped.is_empty() {
                    warnings.push(McpWiringWarning {
                        server: server.name.clone(),
                        kind: "protocol",
                        message: format!(
                            "tool(s) skipped by name collision (contract 077): {}",
                            outcome.skipped.join(", ")
                        ),
                    });
                }
                reports.push(McpServerReport {
                    name: server.name.clone(),
                    transport: McpServerReport::transport_label(server),
                    trusted: server.trusted,
                    tools: outcome.registered,
                });
            }
            Err(warning) => warnings.push(warning),
        }
    }
    (reports, warnings)
}

/// One wired server's registration outcome: the surviving tool names (the
/// report's tool list) and the names the extension guard skipped (077).
struct WireOutcome {
    registered: Vec<String>,
    skipped: Vec<String>,
}

/// Connects and registers one server; `Ok` carries the registration
/// outcome, `Err` is the warning record.
async fn wire_one_server(
    registry: &mut ToolRegistry,
    server: &McpWiringServer,
) -> Result<WireOutcome, McpWiringWarning> {
    let warn = |kind, message| McpWiringWarning {
        server: server.name.clone(),
        kind,
        message,
    };
    let config = server
        .to_server_config()
        .map_err(|message| warn("transport", message))?;
    // One connection per server: the same client that performs the
    // handshake is shared by all of the server's tools, each call
    // serializing on it (contract 012 shape). A second dial would spawn a
    // duplicate stdio child and orphan the handshake connection.
    let (client, tools) =
        match tokio::time::timeout(server.connect_timeout, handshake(&config)).await {
            Ok(Ok(pair)) => pair,
            Ok(Err((error, kind))) => return Err(warn(kind, error.to_string())),
            Err(_elapsed) => {
                return Err(warn(
                    "transport",
                    format!("handshake timed out after {:?}", server.connect_timeout),
                ));
            }
        };
    // The advertised list feeds the guard in advertisement order; the
    // guard's returns split it into the registered survivors and the
    // collision skips, so the report's tool list is exactly what landed in
    // the registry — no post-hoc re-derivation from the registry.
    let tools: Vec<crate::McpToolInfo> = tools;
    let names: Vec<String> = tools.iter().map(|info| info.name.clone()).collect();
    let skipped = register_mcp_tools(
        registry,
        &server.name,
        &Arc::new(Mutex::new(client)),
        tools,
        server.trusted,
    );
    let registered = names
        .into_iter()
        .filter(|name| !skipped.contains(name))
        .collect();
    Ok(WireOutcome {
        registered,
        skipped,
    })
}

/// Dials, handshakes and enumerates one server over a single connection.
/// `Err` pairs the error with the warning class string of its coarse
/// classification (contract 012's `McpErrorKind`, single source).
async fn handshake(
    config: &McpServerConfig,
) -> Result<(McpClient, Vec<crate::McpToolInfo>), (crate::McpError, &'static str)> {
    // The classification is read from the borrowed error before the error
    // moves into the pair: class-of borrows, the tuple returns by value,
    // so no Clone bound is required on the error enum.
    fn class_of(error: &crate::McpError) -> &'static str {
        match error.kind() {
            McpErrorKind::Transport => "transport",
            McpErrorKind::Protocol => "protocol",
            McpErrorKind::Handshake => "handshake",
        }
    }
    let mut client = match McpClient::connect(config).await {
        Ok(client) => client,
        Err(error) => {
            let class = class_of(&error);
            return Err((error, class));
        }
    };
    if let Err(error) = client.initialize().await {
        let class = class_of(&error);
        return Err((error, class));
    }
    let tools = match client.list_tools().await {
        Ok(tools) => tools,
        Err(error) => {
            let class = class_of(&error);
            return Err((error, class));
        }
    };
    Ok((client, tools))
}
