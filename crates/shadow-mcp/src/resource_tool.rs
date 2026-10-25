//! MCP resources exposed as model-facing tools (contract 226): the CC-shape
//! pair `ListMcpResourcesTool` (all wired servers, optional `server` filter)
//! and `ReadMcpResourceTool` (one server + URI). Both are read-only faces
//! over the shared client map; their output carries untrusted external
//! content (`external_output`), so the orchestrator's contract-033 choke
//! point sanitizes and boundary-wraps every result.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use futures::future::BoxFuture;
use shadow_core::toolkit::{
    ExtensionTier, InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
    ToolRegistry,
};

use crate::client::McpClient;

/// CC `ListMcpResourcesTool` description, verbatim (contract 226).
const LIST_DESCRIPTION: &str = "Lists available resources from configured MCP servers. Each resource object includes a 'server' field indicating which server it's from.";

/// CC `ReadMcpResourceTool` description, verbatim (contract 226).
const READ_DESCRIPTION: &str =
    "Reads a specific resource from an MCP server, identified by server name and resource URI.";

/// The connected-client map shared by both resource tools (contract 226):
/// one entry per successfully wired server, keyed by the configured name so
/// the `server` argument resolves exactly like an error message names it.
/// The map is behind an `Arc<RwLock<..>>` because the TUI registers the two
/// tools at T0 (the tool-table prefix must be complete from the first
/// request, contract 186) and the wiring landing FILLS the map afterwards —
/// the registered tools see the fill through the shared instance.
#[derive(Clone, Debug, Default)]
pub struct McpResourcesHub {
    clients: Arc<std::sync::RwLock<BTreeMap<String, Arc<tokio::sync::Mutex<McpClient>>>>>,
}

impl McpResourcesHub {
    /// Builds the hub from one wiring round's connected clients.
    #[must_use]
    pub fn new(clients: BTreeMap<String, Arc<tokio::sync::Mutex<McpClient>>>) -> Self {
        let hub = Self::default();
        hub.fill(clients);
        hub
    }

    /// Replaces the connected-client set (the wiring landing face): the
    /// T0-registered tools observe the new set through the shared instance.
    pub fn fill(&self, clients: BTreeMap<String, Arc<tokio::sync::Mutex<McpClient>>>) {
        if let Ok(mut slot) = self.clients.write() {
            *slot = clients;
        }
    }

    /// Whether any server is connected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.clients
            .read()
            .map_or(true, |clients| clients.is_empty())
    }

    /// The connected server names, sorted.
    #[must_use]
    pub fn server_names(&self) -> Vec<String> {
        self.clients
            .read()
            .map(|clients| clients.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// The connected client for one server, when the name is wired.
    #[must_use]
    pub fn client(&self, server: &str) -> Option<Arc<tokio::sync::Mutex<McpClient>>> {
        shadow_protocol::lock::read(&self.clients)
            .get(server)
            .cloned()
    }
}

/// A read-only MCP-resource tool. `read` selects between the list and the
/// read face; the shared constructor keeps the two definitions aligned.
#[derive(Debug)]
pub struct McpResourceTool {
    hub: McpResourcesHub,
    definition: ToolDefinition,
}

impl McpResourceTool {
    /// Builds `ListMcpResourcesTool`.
    #[must_use]
    pub fn list(hub: McpResourcesHub) -> Self {
        Self {
            hub,
            definition: ToolDefinition {
                name: "ListMcpResourcesTool".to_owned(),
                description: LIST_DESCRIPTION.to_owned(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "server": {
                            "type": "string",
                            "description": "Optional server name to filter resources by"
                        }
                    }
                }),
                // Read-only: parallel-safe (the CC face is `isReadOnly`).
                is_concurrency_safe: true,
                interrupt_behavior: InterruptBehavior::Cancel,
                external_output: true,
                outer_timeout_arg: None,
                parks_on_operator: false,
                self_bounded: false,
                main_agent_only: false,
            },
        }
    }

    /// Builds `ReadMcpResourceTool`.
    #[must_use]
    pub fn read(hub: McpResourcesHub) -> Self {
        Self {
            hub,
            definition: ToolDefinition {
                name: "ReadMcpResourceTool".to_owned(),
                description: READ_DESCRIPTION.to_owned(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "server": {
                            "type": "string",
                            "description": "The MCP server name"
                        },
                        "uri": {
                            "type": "string",
                            "description": "The resource URI to read"
                        }
                    },
                    "required": ["server", "uri"]
                }),
                is_concurrency_safe: true,
                interrupt_behavior: InterruptBehavior::Cancel,
                external_output: true,
                outer_timeout_arg: None,
                parks_on_operator: false,
                self_bounded: false,
                main_agent_only: false,
            },
        }
    }

    fn arg_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
        args.get(key).and_then(serde_json::Value::as_str)
    }

    fn unknown_server_error(&self, server: &str) -> ToolError {
        ToolError::Execution {
            tool: self.definition.name.clone(),
            message: format!(
                "server {server:?} not found. Available servers: {}",
                self.hub.server_names().join(", ")
            ),
        }
    }

    async fn list_resources(&self, filter: Option<&str>) -> Result<ToolOutput, ToolError> {
        let servers: Vec<String> = match filter {
            Some(server) => {
                if self.hub.client(server).is_none() {
                    return Err(self.unknown_server_error(server));
                }
                vec![server.to_owned()]
            }
            None => self.hub.server_names(),
        };
        let mut lines = Vec::new();
        let mut failures = Vec::new();
        for server in servers {
            let Some(client) = self.hub.client(&server) else {
                continue;
            };
            let mut client = client.lock().await;
            // A server without the resources capability contributes nothing
            // (CC fetchResourcesForClient parity); one server's failure
            // never sinks the whole listing.
            if !client.capabilities().resources {
                continue;
            }
            match client.list_resources().await {
                Ok(resources) => {
                    for resource in resources {
                        let mut line = format!("[{}] {} — {}", server, resource.uri, resource.name);
                        if let Some(mime) = &resource.mime_type {
                            let _ = write!(line, " ({mime})");
                        }
                        if let Some(description) = &resource.description {
                            let _ = write!(line, ": {description}");
                        }
                        lines.push(line);
                    }
                }
                Err(error) => failures.push(format!("[{server}] listing failed: {error}")),
            }
        }
        if lines.is_empty() && failures.is_empty() {
            return Ok(ToolOutput::ok("No MCP resources available."));
        }
        lines.extend(failures);
        Ok(ToolOutput::ok(lines.join("\n")))
    }

    async fn read_resource(&self, server: &str, uri: &str) -> Result<ToolOutput, ToolError> {
        let Some(client) = self.hub.client(server) else {
            return Err(self.unknown_server_error(server));
        };
        let mut client = client.lock().await;
        if !client.capabilities().resources {
            return Err(ToolError::Execution {
                tool: self.definition.name.clone(),
                message: format!("server {server:?} does not support resources"),
            });
        }
        let contents = client
            .read_resource(uri)
            .await
            .map_err(|e| ToolError::Execution {
                tool: self.definition.name.clone(),
                message: format!("{server}: {e}"),
            })?;
        let mut parts = Vec::new();
        for content in contents {
            if let Some(text) = content.text {
                parts.push(text);
                continue;
            }
            if let Some(blob) = &content.blob {
                // CC persistBinaryContent parity: the base64 blob is decoded
                // to a file (mime-derived extension) and replaced by its
                // path — raw base64 never enters the model context.
                match persist_blob(blob, content.mime_type.as_deref()).await {
                    Ok(path) => parts.push(format!(
                        "{}: binary content saved to {}",
                        content.uri,
                        path.display()
                    )),
                    Err(e) => parts.push(format!(
                        "{}: binary content could not be saved: {e}",
                        content.uri
                    )),
                }
                continue;
            }
            parts.push(format!("{}: empty content", content.uri));
        }
        if parts.is_empty() {
            return Ok(ToolOutput::ok(format!(
                "{server}: resource {uri:?} has no contents"
            )));
        }
        Ok(ToolOutput::ok(parts.join("\n")))
    }
}

impl Tool for McpResourceTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    fn run<'a>(
        &'a self,
        _ctx: &'a ToolContext,
        args: serde_json::Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            match self.definition.name.as_str() {
                "ListMcpResourcesTool" => self.list_resources(Self::arg_str(&args, "server")).await,
                "ReadMcpResourceTool" => {
                    let Some(server) = Self::arg_str(&args, "server") else {
                        return Err(ToolError::InvalidArguments {
                            tool: self.definition.name.clone(),
                            detail: "missing required `server` argument".to_owned(),
                        });
                    };
                    let Some(uri) = Self::arg_str(&args, "uri") else {
                        return Err(ToolError::InvalidArguments {
                            tool: self.definition.name.clone(),
                            detail: "missing required `uri` argument".to_owned(),
                        });
                    };
                    self.read_resource(server, uri).await
                }
                other => Err(ToolError::Execution {
                    tool: other.to_owned(),
                    message: "unknown resource tool face".to_owned(),
                }),
            }
        })
    }
}

/// A conservative MIME → file-extension table for persisted blobs; unknown
/// MIME types land on `.bin` rather than guessing an extension.
fn extension_for_mime(mime: Option<&str>) -> &'static str {
    match mime.unwrap_or_default().split(';').next().unwrap_or("") {
        "text/plain" => "txt",
        "text/html" => "html",
        "text/css" => "css",
        "text/csv" => "csv",
        "application/json" => "json",
        "application/xml" | "text/xml" => "xml",
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        "image/webp" => "webp",
        _ => "bin",
    }
}

/// Process-unique ordinal for persisted blob temp files (paired with a
/// nanosecond tail so parallel sessions never collide).
static BLOB_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The blob persistence cap (2026-10-01 review fix): a blob past this many
/// decoded bytes is refused by name instead of decoded and written. The
/// decoded files are deliberately NOT swept at session end (CC parity) —
/// they are plain temp-dir entries reaped by the platform's tmp
/// maintenance.
const MAX_PERSIST_BLOB_BYTES: usize = 64 * 1024 * 1024;

/// Decodes a base64 blob and persists it to a temp file (CC
/// `persistBinaryContent` parity): process-unique name, mime-derived
/// extension, raw bytes verbatim. Returns the file path. The decode+write
/// runs on the blocking pool (2026-10-01 review fix) — a multi-megabyte
/// blob must not stall the async worker.
async fn persist_blob(blob: &str, mime: Option<&str>) -> Result<std::path::PathBuf, String> {
    // Cheap encoded-length pre-check: base64 expands 4:3, so an encoded
    // payload past the cap's expansion cannot decode under it.
    if blob.len() > MAX_PERSIST_BLOB_BYTES / 3 * 4 + 4 {
        return Err(format!(
            "binary content too large to persist: {} encoded bytes exceeds the {MAX_PERSIST_BLOB_BYTES}-byte cap",
            blob.len()
        ));
    }
    let mime = mime.map(str::to_owned);
    let blob = blob.to_owned();
    tokio::task::spawn_blocking(move || {
        let bytes = BASE64
            .decode(blob.as_bytes())
            .map_err(|e| format!("invalid base64 payload: {e}"))?;
        if bytes.len() > MAX_PERSIST_BLOB_BYTES {
            return Err(format!(
                "binary content too large to persist: {} decoded bytes exceeds the {MAX_PERSIST_BLOB_BYTES}-byte cap",
                bytes.len()
            ));
        }
        let id = BLOB_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "shadow-mcp-resource-{id}-{nanos}.{}",
            extension_for_mime(mime.as_deref())
        ));
        std::fs::write(&path, bytes).map_err(|e| format!("write failed: {e}"))?;
        Ok(path)
    })
    .await
    .map_err(|e| format!("blob persistence task failed: {e}"))?
}

/// Test-visible alias for [`persist_blob`] (the 2026-10-01 review fix's
/// cap probe): the integration test drives the oversize refusal without a
/// server that would have to ship a 64MB+ base64 payload.
#[doc(hidden)]
pub async fn persist_blob_for_test(
    blob: &str,
    mime: Option<&str>,
) -> Result<std::path::PathBuf, String> {
    persist_blob(blob, mime).await
}

/// Registers both resource tools through the tier-arbitrated extension guard
/// (contract 226): the wiring face calls this once per session when at least
/// one server is connected. Returns the names the guard refused (a built-in
/// or an equal-tier tool owns the name) — the caller surfaces them as a
/// wiring warning (2026-10-01 review fix: never a silent displacement).
pub fn register_mcp_resource_tools(registry: &ToolRegistry, hub: &McpResourcesHub) -> Vec<String> {
    let mut refused = Vec::new();
    for tool in [
        McpResourceTool::list(hub.clone()),
        McpResourceTool::read(hub.clone()),
    ] {
        let name = tool.definition().name.clone();
        if let Err(refusal) =
            refused_name(registry.register_extension_replacing(Arc::new(tool), ExtensionTier::Mcp))
        {
            refused.push(format!("{name} ({refusal})"));
        }
    }
    refused
}

/// The refused faces of the tier guard (contract 077 / 164): everything
/// else — a free slot or an equal-tier takeover — lands.
fn refused_name(outcome: shadow_core::toolkit::ExtensionRegisterOutcome) -> Result<(), String> {
    match outcome {
        shadow_core::toolkit::ExtensionRegisterOutcome::Registered
        | shadow_core::toolkit::ExtensionRegisterOutcome::Replaced(_) => Ok(()),
        shadow_core::toolkit::ExtensionRegisterOutcome::RefusedByBuiltIn(incumbent) => {
            Err(format!("built-in `{incumbent}` owns the name"))
        }
        shadow_core::toolkit::ExtensionRegisterOutcome::RefusedByTier(tier) => {
            Err(format!("{tier} extension owns the name"))
        }
    }
}
