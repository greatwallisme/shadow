//! Production wiring (contract 161): connects declared MCP servers and
//! injects their tools into the session's tool registry through the
//! contract-012 registration face.
//!
//! One assembly point, shared by every entry point (run / interactive /
//! rpc): each configured server connects — `initialize` → `tools/list` →
//! [`register_mcp_tools`] — and a failure degrades that server only. A
//! failed server never aborts the session: it produces one warning naming
//! the server and the error class, and the rest of the registry (and the
//! session) builds as usual.
//!
//! Contract 186 splits the wiring in two faces over one implementation:
//! handshakes run CONCURRENTLY (bounded by [`MCP_CONNECT_CONCURRENCY`]) so
//! two `npx`-spawned servers no longer pay their startup costs serially,
//! while registration stays in DECLARATION order — the tool-table schema
//! bytes (contract 005) and the report order (contract 183) must not drift
//! with completion order. [`handshake_all`] is awaitable on a background
//! task (the interactive entry lands its results from the event-loop arm);
//! [`register_wired`] is the synchronous registration half; the classic
//! [`wire_mcp_servers_with_reports`] remains the two chained together for
//! the run / rpc / serve entries whose one-shot execution needs the full
//! table before the first request.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, Semaphore};

use crate::client::{McpClient, McpServerConfig, TransportKind};
use crate::error::McpErrorKind;
use crate::tool::register_mcp_tools;
use shadow_core::toolkit::ToolRegistry;

/// The concurrency bound for server handshakes (contract 186): handshakes
/// are spawn-bound work (an `npx` child costs 2-3s of node startup), and an
/// unbounded fan-out measured 97% peak system CPU on an 8-core host with 10
/// servers where a bound of 4 held 66% — the bound protects heavy
/// configurations without changing the typical 2-5 server case (which never
/// saturates it). A fixed constant by decision; no configuration key.
pub const MCP_CONNECT_CONCURRENCY: usize = 4;

/// A successfully wired server's report (contract 183): the single source
/// for every MCP-facing presentation surface — the `/mcp` panel snapshot and
/// the rpc `mcp.servers` increment. Tools are the post-guard survivor list
/// (a 077 collision skip never appears), in registration order, each carried
/// as a [`McpToolSummary`] so the description survives the report boundary.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct McpServerReport {
    /// The configured server name.
    pub name: String,
    /// The transport label: `stdio`, `http` or `sse`.
    pub transport: &'static str,
    /// Whether the server is trusted — trusted tool output skips the
    /// MCP-local sanitize pass and the attribution prefix (review finding
    /// MC-5 wording fix); it is NOT a pass-through: every MCP tool result
    /// still crosses the orchestrator's contract-033 chokepoint and
    /// arrives boundary-wrapped in the model context.
    pub trusted: bool,
    /// The registered tools with their descriptions, registration order.
    pub tools: Vec<McpToolSummary>,
    /// The post-handshake verdict of a catalog-hit landing (review
    /// finding MC-2): true when the fresh advertisement's landing set —
    /// the tools that would clear the T0 gates, compared by name AND
    /// definition bytes — disagreed with the reserved handles this
    /// session T0-registered from; the stale reserved slots were dropped
    /// and the table rebuilt from the fresh advertisement (a
    /// user-visible prefix correction). `false` for every other shape
    /// (catalog miss, full agreement, failure).
    pub toolset_changed: bool,
}

/// One wired tool's presentation summary (contract 183 revision): the name
/// plus the human-readable description from the server's `tools/list`, so a
/// panel row can show what the tool does without touching the wire face.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct McpToolSummary {
    /// Tool name.
    pub name: String,
    /// Human-readable description.
    pub description: String,
}

impl From<&crate::McpToolInfo> for McpToolSummary {
    /// The single projection from the advertised `tools/list` face to the
    /// presentation shape, so no consumer re-derives it.
    fn from(info: &crate::McpToolInfo) -> Self {
        Self {
            name: info.name.clone(),
            description: info.description.clone(),
        }
    }
}

/// The warning class of REGISTRATION diagnostics (review fix): the
/// contract-077 collision skips and the contract-164 lower-tier takeovers
/// deliberately sit OUTSIDE [`McpErrorKind`]'s three failure classes — a
/// degraded registration is not a transport/protocol/handshake failure,
/// so [`McpWiringWarning::event_kind`] maps it to `None` and the
/// diagnostic never enters the session error stream. Its operator faces
/// are the stderr warning line and the interactive timeline notice.
pub const REGISTRATION_WARNING_LABEL: &str = "registration";

/// Whether a remote-form declaration URL uses the SSE dialect (`sse://` /
/// `sse+tls://`). The single source both the report's transport label and
/// the dial's `TransportKind` selection consume (review finding MC-14):
/// two hand-written prefix lists could drift apart the day a third
/// dialect appears, splitting the label from the wire.
#[must_use]
pub fn is_sse_dialect(url: &str) -> bool {
    url.starts_with("sse://") || url.starts_with("sse+tls://")
}

impl McpServerReport {
    /// Derives the transport label from a wiring declaration: the same
    /// `argv`-vs-`url` split (and the same SSE scheme judgment via
    /// [`is_sse_dialect`], plaintext and TLS dialects alike) the dial
    /// itself uses, so the label can never disagree with the wire.
    #[must_use]
    pub fn transport_label(server: &McpWiringServer) -> &'static str {
        if server.argv.is_some() {
            "stdio"
        } else if server.url.as_deref().is_some_and(is_sse_dialect) {
            "sse"
        } else {
            "http"
        }
    }

    // Contract 183 revision: the v1 presentation faces (`completion_entry`,
    // `panel`, `overview`) are retired — the `/mcp` panel is the only
    // server surface and it renders from the shadow-tui snapshot, so the
    // report is pure data again.
}

impl McpWiringWarning {
    /// Maps the warning to a session `error` event (contract 012 事件流,
    /// review finding MC-4): the emission point every entry's wiring
    /// landing consumes. The class rides [`McpErrorKind::from_label`] —
    /// only the three failure classes map; the registration diagnostics
    /// ([`REGISTRATION_WARNING_LABEL`]: contract-077 skips, contract-164
    /// takeovers) and the `"prompts"` label (a graceful prompts/list
    /// degradation, mcp MF-5 批4c1) have no transport failure behind them
    /// and map to `None`, never a session error event.
    #[must_use]
    pub fn event_kind(&self) -> Option<shadow_protocol::EventKind> {
        let kind = crate::error::McpErrorKind::from_label(self.kind)?;
        Some(shadow_protocol::EventKind::Error {
            kind: kind.event_name().to_owned(),
            message: format!("mcp {}: {}", self.server, self.message),
        })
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
    /// Per-server request headers (remote form; REQ-SHADOW-040-MCP),
    /// already RESOLVED by the entry point — references never cross this
    /// boundary.
    pub headers: Vec<(String, String)>,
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
            headers: Vec::new(),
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
            headers: Vec::new(),
            url: Some(url.into()),
            trusted,
            connect_timeout,
        }
    }

    /// Attaches the per-server request headers (remote form; the stdio
    /// constructor defaults them to empty).
    #[must_use]
    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.headers = headers;
        self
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
            let kind = if is_sse_dialect(url) {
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
            McpServerConfig::http(self.name.clone(), kind, url).with_headers(self.headers.clone())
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
/// registration guard skipped — by name collision (contract 077) or for an
/// out-of-shape name (contract 012 revision) — also rides a warning naming
/// the REAL reason: the handshake succeeded, so a silent or misattributed
/// skip here would read as a fully-wired server.
///
/// Returns the per-server warnings (empty when every server wired). See
/// [`wire_mcp_servers_with_reports`] when the per-server reports are also
/// needed (contract 183 presentation surfaces).
pub async fn wire_mcp_servers(
    registry: &ToolRegistry,
    servers: &[McpWiringServer],
) -> Vec<McpWiringWarning> {
    wire_mcp_servers_with_reports(registry, servers).await.1
}

/// [`wire_mcp_servers`] plus the per-server report (contract 183): every
/// successfully wired server yields an [`McpServerReport`] (declaration
/// order, post-guard tool list) alongside the same warnings the plain wire
/// returns — the presentation surfaces and the warnings stay one wire.
/// Handshakes run concurrently under [`MCP_CONNECT_CONCURRENCY`]; the
/// registry face is the same one the interactive entry lands through
/// (contract 186 — `&ToolRegistry`, internal mutability).
pub async fn wire_mcp_servers_with_reports(
    registry: &ToolRegistry,
    servers: &[McpWiringServer],
) -> (Vec<McpServerReport>, Vec<McpWiringWarning>) {
    let outcomes = handshake_all(servers).await;
    register_wired(registry, servers, outcomes, &[])
}

/// One server's completed handshake (contract 186): the connected client
/// paired with its advertised tools on success, or the warning record the
/// registration half replays. Detached from the registry so a background
/// task can run every handshake while the event loop owns registration.
/// Contract 226: the success payload also carries the server's prompt
/// templates (empty when the server advertises no `prompts` capability or
/// the enumeration failed — a prompt-listing miss degrades that face only,
/// never the server's tool wiring).
#[derive(Debug)]
pub struct HandshakeOutcome {
    /// The handshake result: the shared client, the advertised tool list
    /// and the prompt templates, or the failure warning.
    pub result: Result<WiredServer, McpWiringWarning>,
    /// The soft prompt-listing warning (2026-10-01 review fix): set when the
    /// server advertises `prompts` but the enumeration failed — the tools
    /// stay wired, the slash-command face degrades to zero with a signal.
    pub prompt_listing_warning: Option<McpWiringWarning>,
}

/// One wired server's connected state (contract 226 shape): the shared
/// client plus both advertised capability faces.
#[derive(Debug)]
pub struct WiredServer {
    /// The shared client all of this server's tools (and the resource
    /// tools) serialize on.
    pub client: Arc<Mutex<McpClient>>,
    /// The advertised tools (`tools/list`).
    pub tools: Vec<crate::McpToolInfo>,
    /// The advertised prompt templates (`prompts/list`), capability-gated.
    pub prompts: Vec<crate::McpPromptInfo>,
}

/// Handshakes every declared server CONCURRENTLY, bounded by
/// [`MCP_CONNECT_CONCURRENCY`] (contract 186), returning the outcomes in
/// DECLARATION order — the interactive entry registers from the event-loop
/// arm in this same order, so the tool-table bytes and the report list are
/// identical to the serial face. One server's failure degrades that server
/// only (its outcome carries the warning).
///
/// The queue wait and the handshake share ONE `connect_timeout` deadline
/// (contract 186 revision, review finding MC-3): the single
/// `tokio::time::timeout` wraps permit acquisition AND the handshake
/// together, started when the server enters the queue — a tail server is
/// guaranteed a verdict within 1× the budget, not the 2× the previous
/// two-independent-timeouts shape allowed. A pure handshake timeout still
/// surfaces the inner, more precise message first whenever the handshake
/// began early enough (its own deadline fires before the shared one).
pub async fn handshake_all(servers: &[McpWiringServer]) -> Vec<HandshakeOutcome> {
    let semaphore = Arc::new(Semaphore::new(MCP_CONNECT_CONCURRENCY));
    let mut futures = Vec::with_capacity(servers.len());
    for server in servers {
        let permit = Arc::clone(&semaphore);
        futures.push(async move {
            // ONE deadline for the whole verdict (queue wait + handshake):
            // the shared timeout starts at queue entry, so a server queued
            // behind the limit-4 window can never spend a queue wait AND a
            // full handshake budget (the 2× shape MC-3 called out).
            let queued_at = std::time::Instant::now();
            let verdict = async {
                match permit.acquire_owned().await {
                    Ok(_permit) => handshake_one(server).await,
                    // The semaphore is only closed by process teardown; a
                    // defensive warning keeps the arm total without a panic.
                    Err(_closed) => Err(McpWiringWarning {
                        server: server.name.clone(),
                        kind: McpErrorKind::Transport.label(),
                        message: "handshake concurrency semaphore closed".to_owned(),
                    }),
                }
            };
            match tokio::time::timeout(server.connect_timeout, verdict).await {
                // The inner verdict landed within the shared budget. The
                // prompt enumeration rides the SAME wall clock (batch 4c2,
                // third-party review MF-3): it gets whatever remains of the
                // 186 budget after queue + handshake, so a server whose
                // prompts/list hangs can delay its own LANDING by zero —
                // the tools land within the contract's 1× bound and the
                // hung listing degrades softly (zero prompts + warning),
                // never sinking the wiring and never stretching the
                // landing past the budget the way the previous
                // independent-timeouts shape allowed.
                Ok(Ok(wired)) => {
                    let used = queued_at.elapsed();
                    let prompts_budget = server.connect_timeout.saturating_sub(used);
                    let (prompts, prompt_listing_warning) = match tokio::time::timeout(
                        prompts_budget,
                        enumerate_prompts(&wired.client, server),
                    )
                    .await
                    {
                        Ok(inner) => inner,
                        Err(_elapsed) => (
                            Vec::new(),
                            Some(McpWiringWarning {
                                server: server.name.clone(),
                                kind: "prompts",
                                message: format!(
                                    "prompts/list failed; slash commands degrade to zero \
                                         (the tools stay wired): no answer within the remaining \
                                         connection budget ({prompts_budget:?} of {:?} after \
                                         queue + handshake)",
                                    server.connect_timeout
                                ),
                            }),
                        ),
                    };
                    Ok((WiredServer { prompts, ..wired }, prompt_listing_warning))
                }
                Ok(Err(warning)) => Err((warning, None)),
                // The shared budget expired: the wait itself is the failure
                // (the contract-186 queue-bounded face).
                Err(_elapsed) => Err((
                    McpWiringWarning {
                        server: server.name.clone(),
                        kind: McpErrorKind::Transport.label(),
                        message: format!(
                            "queued behind the concurrency limit; connection budget of {:?} \
                             timed out before a verdict (queue wait and handshake share one \
                             deadline)",
                            server.connect_timeout
                        ),
                    },
                    None,
                )),
            }
        });
    }
    let resolved = futures::future::join_all(futures).await;
    resolved
        .into_iter()
        .map(|verdict| {
            let (result, prompt_listing_warning) = match verdict {
                Ok((wired, listing_warning)) => (Ok(wired), listing_warning),
                Err((warning, listing_warning)) => (Err(warning), listing_warning),
            };
            HandshakeOutcome {
                result,
                prompt_listing_warning,
            }
        })
        .collect()
}

/// Dials, handshakes and enumerates one server over a single connection.
async fn handshake_one(server: &McpWiringServer) -> Result<WiredServer, McpWiringWarning> {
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
    Ok(WiredServer {
        client: Arc::new(Mutex::new(client)),
        tools,
        prompts: Vec::new(),
    })
}

/// Enumerates one server's prompt templates (contract 226, 2026-10-01
/// review revision): OUTSIDE the shared handshake deadline, under its own
/// budget (the client's per-request timeout), so a slow `prompts/list` can
/// never sink the server's tool wiring — the 186 queue-bounded deadline
/// keeps covering queue wait + handshake only. A failure degrades that face
/// to zero prompts and surfaces as the soft wiring warning.
async fn enumerate_prompts(
    client: &Arc<Mutex<McpClient>>,
    server: &McpWiringServer,
) -> (Vec<crate::McpPromptInfo>, Option<McpWiringWarning>) {
    let mut client = client.lock().await;
    if !client.capabilities().prompts {
        return (Vec::new(), None);
    }
    match client.list_prompts().await {
        Ok(prompts) => (prompts, None),
        // mcp MF-5 (批4c1), intent pinned: `kind: "prompts"` is a deliberate
        // third label beside the `McpErrorKind` pair — `event_kind()` maps
        // it to `None`, so a graceful prompts/list degradation stays OFF the
        // session event stream; the stderr line is its only observable face.
        Err(error) => (
            Vec::new(),
            Some(McpWiringWarning {
                server: server.name.clone(),
                kind: "prompts",
                message: format!(
                    "prompts/list failed; slash commands degrade to zero (the tools stay wired): {error}"
                ),
            }),
        ),
    }
}

/// The post-handshake verification verdict (review finding MC-2, review
/// fix): does the fresh advertisement's LANDING set — name AND definition
/// bytes — agree with this server's reserved handles? Both sides run
/// through the same gates the T0 reserved face applied, because a
/// never-landable name (invalid shape, built-in or same-tier collision)
/// is absent from the reserved set on EVERY start: comparing it raw would
/// misjudge a perfectly stable server as changed and tear its slots down
/// on every session (the rebuild must fire for real upgrades, never for
/// permanent refusals). Definitions compare too: a server that redefined
/// a tool under an unchanged name must not leave this session on the
/// cached bytes the catalog was seeded from.
fn reserved_landing_holds(
    registry: &ToolRegistry,
    reserved_handles: &[ReservedHandle],
    tools: &[crate::McpToolInfo],
) -> bool {
    let reserved_face: std::collections::BTreeMap<&str, &crate::McpToolInfo> = reserved_handles
        .iter()
        .map(|handle| (handle.name.as_str(), &handle.info))
        .collect();
    // First-wins on duplicates, mirroring the T0 registration order (the
    // guard registered the FIRST occurrence).
    let mut fresh_face: std::collections::BTreeMap<&str, &crate::McpToolInfo> =
        std::collections::BTreeMap::new();
    for info in tools {
        let name = info.name.as_str();
        if !shadow_core::toolkit::is_valid_extension_tool_name(name) {
            continue;
        }
        // A name this server already owns over a reserved slot landed at
        // T0 by definition; anything else must land through the placement
        // verdict the write face would produce (free slot, or a strictly
        // lower tier to take over).
        if !reserved_face.contains_key(name)
            && !registry.extension_would_land(name, shadow_core::toolkit::ExtensionTier::Mcp)
        {
            continue;
        }
        fresh_face.entry(name).or_insert(info);
    }
    reserved_face == fresh_face
}

/// Registers the handshake outcomes in declaration order (contract 186):
/// the synchronous half of the wiring, callable from the event-loop arm
/// with the registry the session already shares. A failed outcome becomes
/// its warning; a successful one lands its tools through the contract-077
/// guard and yields its report.
pub fn register_wired(
    registry: &ToolRegistry,
    servers: &[McpWiringServer],
    outcomes: Vec<HandshakeOutcome>,
    reserved: &[(String, Vec<ReservedHandle>)],
) -> (Vec<McpServerReport>, Vec<McpWiringWarning>) {
    let (reports, warnings, _face) =
        register_wired_with_capabilities(registry, servers, outcomes, reserved, None);
    (reports, warnings)
}

/// [`register_wired`] plus the contract-226 capability face: the connected
/// client map and the prompt commands. The resource tools land through the
/// same call.
#[allow(
    clippy::too_many_lines,
    reason = "the registration loop reads as one declaration-order script (catalog, reserved arm, guard, warnings, capability face); splitting it would hide the arm order the 186 contract pins"
)]
pub fn register_wired_with_capabilities(
    registry: &ToolRegistry,
    servers: &[McpWiringServer],
    outcomes: Vec<HandshakeOutcome>,
    reserved: &[(String, Vec<ReservedHandle>)],
    t0_hub: Option<&crate::resource_tool::McpResourcesHub>,
) -> (
    Vec<McpServerReport>,
    Vec<McpWiringWarning>,
    McpCapabilityFace,
) {
    let mut reports = Vec::new();
    let mut warnings = Vec::new();
    let mut clients: std::collections::BTreeMap<String, Arc<Mutex<McpClient>>> =
        std::collections::BTreeMap::new();
    let mut prompt_commands: Vec<McpPromptCommand> = Vec::new();
    for (server, outcome) in servers.iter().zip(outcomes) {
        let wired = match outcome.result {
            Ok(wired) => wired,
            Err(warning) => {
                warnings.push(warning);
                continue;
            }
        };
        // The soft prompt-listing warning (2026-10-01 review fix): a failed
        // prompts/list is observable, not silent — the tools stay wired.
        if let Some(warning) = outcome.prompt_listing_warning {
            warnings.push(warning);
        }
        let WiredServer {
            client,
            tools,
            prompts,
        } = wired;
        // The catalog write (contract 186 revision): this handshake's
        // advertised surface becomes the NEXT session's T0 table.
        // Best-effort and AFTER the fingerprint: a fresh catalog entry is
        // the happy path, an existing entry with the same fingerprint is
        // byte-identical, a stale one (server upgraded under the same
        // declaration) is refreshed here.
        crate::catalog::store(server, &tools);
        // The reserved face (contract 186 revision): a T0 catalog hit
        // already has these tools in the registry over reserved slots —
        // the landing CONNECTED them before this loop, so re-registering
        // here would trip the 077 guard against THIS server's own tools
        // and fake a collision warning. The report carries the reserved
        // names instead of re-deriving from the registry. The
        // post-handshake verification below decides whether that face
        // still matches reality.
        let mut toolset_changed = false;
        if let Some((_, reserved_handles)) = reserved.iter().find(|(name, _)| *name == server.name)
        {
            if reserved_landing_holds(registry, reserved_handles, &tools) {
                clients.insert(server.name.clone(), Arc::clone(&client));
                collect_prompt_commands(&mut prompt_commands, &server.name, &prompts);
                reports.push(McpServerReport {
                    name: server.name.clone(),
                    transport: McpServerReport::transport_label(server),
                    trusted: server.trusted,
                    tools: reserved_handles.iter().map(|h| (&h.info).into()).collect(),
                    toolset_changed: false,
                });
                continue;
            }
            for handle in reserved_handles {
                registry.unregister_extension(&handle.name);
            }
            toolset_changed = true;
        }
        // The advertised list feeds the guard in advertisement order; the
        // guard's returns split it into the registered survivors, the
        // collision skips, and the lower-tier takeovers, so the report's
        // tool list is exactly what landed in the registry — no post-hoc
        // re-derivation.
        let summaries: Vec<McpToolSummary> = tools.iter().map(Into::into).collect();
        let report = register_mcp_tools(registry, &server.name, &client, tools, server.trusted);
        if let Some(message) = skip_warning_message(&report) {
            warnings.push(McpWiringWarning {
                server: server.name.clone(),
                kind: REGISTRATION_WARNING_LABEL,
                message,
            });
        }
        if !report.replaced.is_empty() {
            // A takeover is operator-visible (review fix V-3; the tier rule
            // is contract 164): the script tool displaced by this server is
            // named with the tier it lost to — never a silent shadowing.
            let names: Vec<String> = report
                .replaced
                .iter()
                .map(|(name, incumbent)| format!("{name} (replaced {incumbent})"))
                .collect();
            warnings.push(McpWiringWarning {
                server: server.name.clone(),
                kind: REGISTRATION_WARNING_LABEL,
                message: format!(
                    "tool(s) took over a lower-tier extension tool's name: {}",
                    names.join(", ")
                ),
            });
        }
        clients.insert(server.name.clone(), Arc::clone(&client));
        collect_prompt_commands(&mut prompt_commands, &server.name, &prompts);
        reports.push(McpServerReport {
            name: server.name.clone(),
            transport: McpServerReport::transport_label(server),
            trusted: server.trusted,
            toolset_changed,
            tools: summaries
                .into_iter()
                .filter(|summary| !report.skipped.iter().any(|(name, _)| name == &summary.name))
                .collect(),
        });
    }
    // The capability face (contract 226): without a T0 hub the resource
    // tools land here, once per session, when any server is connected — the
    // tier guard (contract 077 arbitration) decides placement, and a
    // refusal (a server tool already owns the name) is OBSERVABLE
    // (2026-10-01 review fix): it lands as a wiring warning instead of
    // vanishing. With a T0 hub the tools predate
    // this landing and the fill alone updates them (the prefix never moves
    // mid-session); a refusal there cannot happen (the T0 registry is the
    // fresh builtin table).
    let hub = if let Some(t0_hub) = t0_hub {
        t0_hub.fill(clients);
        t0_hub.clone()
    } else {
        let hub = crate::resource_tool::McpResourcesHub::new(clients);
        if !hub.is_empty() {
            let refused = crate::resource_tool::register_mcp_resource_tools(registry, &hub);
            if !refused.is_empty() {
                warnings.push(McpWiringWarning {
                    server: String::new(),
                    kind: REGISTRATION_WARNING_LABEL,
                    message: format!(
                        "resource tool(s) refused by name collision: {}",
                        refused.join(", ")
                    ),
                });
            }
        }
        hub
    };
    (
        reports,
        warnings,
        McpCapabilityFace {
            hub,
            prompts: prompt_commands,
        },
    )
}

/// Projects one server's prompt templates onto slash-command registrations
/// (contract 226): the CC `buildMcpPromptCommandName` shape, declaration
/// order preserved.
fn collect_prompt_commands(
    out: &mut Vec<McpPromptCommand>,
    server: &str,
    prompts: &[crate::McpPromptInfo],
) {
    for prompt in prompts {
        out.push(McpPromptCommand {
            server: server.to_owned(),
            prompt: prompt.name.clone(),
            description: prompt.description.clone().unwrap_or_default(),
            arg_names: prompt.arguments.iter().map(|a| a.name.clone()).collect(),
            required_names: prompt
                .arguments
                .iter()
                .filter(|a| a.required)
                .map(|a| a.name.clone())
                .collect(),
        });
    }
}

/// Builds the registration-skip warning message (review round fix): the
/// warning names the REAL reason per tool — a shape rejection is not a name
/// collision (contract 077), and folding both into one wording told the
/// operator something false; the name-shape rule itself is contract 012.
/// `None` when nothing was skipped.
fn skip_warning_message(report: &crate::tool::McpRegistrationReport) -> Option<String> {
    if report.skipped.is_empty() {
        return None;
    }
    let mut message = String::new();
    for (reason, wording) in [
        (
            crate::tool::McpToolSkipReason::NameCollision,
            "tool(s) skipped by name collision",
        ),
        (
            crate::tool::McpToolSkipReason::InvalidName,
            "tool(s) rejected: name violates [A-Za-z0-9_-]{1,64}",
        ),
    ] {
        let names: Vec<&str> = report
            .skipped
            .iter()
            .filter(|(_, r)| *r == reason)
            .map(|(name, _)| name.as_str())
            .collect();
        if names.is_empty() {
            continue;
        }
        if !message.is_empty() {
            message.push_str("; ");
        }
        message.push_str(wording);
        message.push_str(": ");
        message.push_str(&names.join(", "));
    }
    Some(message)
}

/// The contract-226 capability face of one wiring round: the connected
/// client map (behind the resource tools) and the prompt commands the entry
/// point registers into its dispatcher.
#[derive(Debug, Clone, Default)]
pub struct McpCapabilityFace {
    /// The connected servers' clients, shared with the resource tools.
    pub hub: crate::resource_tool::McpResourcesHub,
    /// One entry per advertised prompt, declaration order.
    pub prompts: Vec<McpPromptCommand>,
}

/// A server prompt registered as a slash command (contract 226): the
/// dispatcher entry's data — the execution face (prompts/get) stays with
/// the host that holds the connected clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpPromptCommand {
    /// The configured server name.
    pub server: String,
    /// The prompt's name.
    pub prompt: String,
    /// Human-readable description (empty when the server provides none).
    pub description: String,
    /// Declared argument names, in declaration order.
    pub arg_names: Vec<String>,
    /// The declared argument names marked `required` (2026-10-01 review
    /// fix): a submission missing one is refused locally, never shipped to
    /// the server with an empty substitution.
    pub required_names: Vec<String>,
}

/// Registers one server's tools from its CACHED catalog at T0 (contract
/// 186 revision): every advertised tool enters the registry over a
/// RESERVED slot — the definition bytes are identical to the eventual
/// connected form, so the session prompt and the wire table are complete
/// from the first request and never change. Returns the landing handles
/// (advertisement order); a collision skip (077) takes the tool out of
/// both the registry and the handle list, exactly like the connected face,
/// while a takeover of a lower-tier extension tool lands AND is reported
/// through the `warn_replaced_extension` diagnostic (contract 164 fourth
/// revision / review fix V-3).
#[must_use]
pub fn register_from_catalog(
    registry: &ToolRegistry,
    server: &McpWiringServer,
    entry: &crate::catalog::CatalogEntry,
) -> Vec<ReservedHandle> {
    let mut handles = Vec::new();
    for info in &entry.tools {
        // Name-shape gate (contract 012 revision, review fix PR-2/D2③): an
        // invalid name is rejected with a warn diagnostic before any
        // registration face sees it — same skip semantics as a collision.
        // The predicate and the diagnostic wording are the MCP crate's
        // single source (review round fix): the two faces cannot drift.
        if !shadow_core::toolkit::is_valid_extension_tool_name(&info.name) {
            crate::tool::warn_invalid_tool_name(&server.name, &info.name);
            continue;
        }
        let name = info.name.clone();
        let reserved =
            crate::tool::McpTool::reserved(server.name.clone(), info.clone(), server.trusted);
        // The guard decides placement (077 + 164 fourth revision): a
        // refusal leaves both faces out; a takeover lands the reserved slot
        // AND is reported — a script tool displaced at T0 is never silent
        // (review fix V-3).
        let landed = match registry.register_extension_replacing(
            Arc::new(reserved) as Arc<dyn shadow_core::toolkit::Tool>,
            shadow_core::toolkit::ExtensionTier::Mcp,
        ) {
            shadow_core::toolkit::ExtensionRegisterOutcome::Registered => true,
            shadow_core::toolkit::ExtensionRegisterOutcome::Replaced(incumbent) => {
                crate::tool::warn_replaced_extension(&server.name, &name, incumbent);
                true
            }
            _ => false,
        };
        if landed {
            handles.push(ReservedHandle {
                server: server.name.clone(),
                name,
                info: info.clone(),
                trusted: server.trusted,
            });
        }
    }
    handles
}

/// One reserved tool's landing handle: everything needed to construct the
/// identical connected `McpTool` and install it once the handshake lands.
#[derive(Debug)]
pub struct ReservedHandle {
    server: String,
    name: String,
    info: crate::McpToolInfo,
    trusted: bool,
}

impl ReservedHandle {
    /// Installs the connected form over the reserved registry entry (same
    /// name, same definition bytes — the wire face is untouched). The
    /// name is already owned by THIS server's reserved entry (077 ran at
    /// T0), so the direct insert cannot displace anyone else.
    pub fn connect(&self, registry: &ToolRegistry, client: &Arc<Mutex<McpClient>>) {
        let tool = crate::tool::McpTool::new(
            self.server.clone(),
            Arc::clone(client),
            self.info.clone(),
            self.trusted,
        );
        registry.register(Arc::new(tool) as Arc<dyn shadow_core::toolkit::Tool>);
    }

    /// The tool name this handle lands.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Dials, handshakes and enumerates one server over a single connection.
/// `Err` pairs the error with the warning class string of its coarse
/// classification (contract 012's `McpErrorKind`, single source — the
/// label is [`McpErrorKind::label`], never a hand-written string).
async fn handshake(
    config: &McpServerConfig,
) -> Result<(McpClient, Vec<crate::McpToolInfo>), (crate::McpError, &'static str)> {
    // The classification is read from the borrowed error before the error
    // moves into the pair: class-of borrows, the tuple returns by value,
    // so no Clone bound is required on the error enum.
    fn class_of(error: &crate::McpError) -> &'static str {
        error.kind().label()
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
