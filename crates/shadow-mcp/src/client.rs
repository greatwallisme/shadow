//! MCP client: connects to a server and drives the MCP tool protocol.

use std::time::Duration;

use serde_json::Value;

use crate::error::McpError;
use crate::protocol::{
    METHOD_INITIALIZE, METHOD_TOOLS_CALL, METHOD_TOOLS_LIST, McpToolInfo, NOTIFICATION_INITIALIZED,
    RpcNotification,
};
use crate::transport::{
    HttpTransport, JsonRpcTransport, SseTransport, StdioTransport, fill_server, initialize_params,
};

/// Which transport a server speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    /// A child process over stdin/stdout.
    Stdio,
    /// JSON-RPC over POST (streamable HTTP).
    StreamableHttp,
    /// SSE response stream with POST requests.
    Sse,
}

/// Configuration for one MCP server.
#[derive(Debug, Clone)]
pub struct McpServerConfig {
    /// Server name used in errors and tool names.
    pub name: String,
    /// The transport kind.
    pub kind: TransportKind,
    /// `stdio` server argv.
    pub command: Vec<String>,
    /// Extra `stdio` child-process environment variables (contract 161);
    /// inherited variables keep their values, configured names override.
    pub env: Vec<(String, String)>,
    /// `http` / `sse` base URL.
    pub url: Option<String>,
    /// Whether the server is trusted (untrusted content is sanitized).
    pub trusted: bool,
    /// Per-request timeout.
    pub timeout: Duration,
}

impl McpServerConfig {
    /// A trusted stdio server.
    #[must_use]
    pub fn stdio(name: impl Into<String>, command: Vec<String>) -> Self {
        Self {
            name: name.into(),
            kind: TransportKind::Stdio,
            command,
            env: Vec::new(),
            url: None,
            trusted: true,
            timeout: Duration::from_secs(30),
        }
    }

    /// A trusted HTTP / SSE server.
    #[must_use]
    pub fn http(name: impl Into<String>, kind: TransportKind, url: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind,
            command: Vec::new(),
            env: Vec::new(),
            url: Some(url.into()),
            trusted: true,
            timeout: Duration::from_secs(30),
        }
    }

    /// Sets the extra stdio child-process environment variables (contract
    /// 161): the stdio constructor defaults them to empty, so the wiring
    /// face attaches the resolved declaration's variables through this
    /// builder.
    #[must_use]
    pub fn with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.env = env;
        self
    }

    /// Marks the server as untrusted (content sanitized before model context).
    #[must_use]
    pub fn untrusted(mut self) -> Self {
        self.trusted = false;
        self
    }
}

/// A connected MCP client over one transport.
#[derive(Debug)]
pub struct McpClient {
    server: String,
    transport: Box<dyn JsonRpcTransport>,
    timeout: Duration,
}

impl McpClient {
    /// Connects to the server described by `config`.
    ///
    /// # Errors
    ///
    /// Returns a transport error when the server cannot be reached.
    pub async fn connect(config: &McpServerConfig) -> Result<Self, McpError> {
        let name = config.name.clone();
        let transport: Box<dyn JsonRpcTransport> = match config.kind {
            TransportKind::Stdio => Box::new(StdioTransport::spawn_with_env(
                &name,
                &config.command,
                &config.env,
            )?),
            TransportKind::StreamableHttp => {
                let url = config.url.clone().ok_or_else(|| McpError::Transport {
                    server: name.clone(),
                    message: "streamable HTTP config requires a url".to_owned(),
                })?;
                Box::new(HttpTransport::new(url, config.timeout))
            }
            TransportKind::Sse => {
                let url = config.url.clone().ok_or_else(|| McpError::Transport {
                    server: name.clone(),
                    message: "SSE config requires a url".to_owned(),
                })?;
                Box::new(SseTransport::connect(&name, &url, config.timeout).await?)
            }
        };
        Ok(Self {
            server: name,
            transport,
            timeout: config.timeout,
        })
    }

    /// Performs the MCP `initialize` handshake: the `initialize` request,
    /// then the mandatory `notifications/initialized` notification before
    /// any other request (MCP lifecycle; strict servers reject `tools/list`
    /// without it). Notification write failures surface as transport errors.
    ///
    /// # Errors
    ///
    /// Returns a handshake or transport error.
    pub async fn initialize(&mut self) -> Result<(), McpError> {
        self.request(METHOD_INITIALIZE, initialize_params()).await?;
        let notification = RpcNotification::new(
            NOTIFICATION_INITIALIZED,
            Some(Value::Object(serde_json::Map::default())),
        );
        self.transport
            .notify(&self.server, &notification)
            .await
            // Error fidelity (contract 089, review finding MC-13): the
            // notification error passes through with only the server field
            // rewritten — never rewrapped through `to_string()` into a
            // Transport variant, and no textual prefix surgery. The
            // transport's own message already names the failure
            // ("notification write failed" / the HTTP POST error).
            .map_err(|error| fill_server(error, &self.server))?;
        Ok(())
    }

    /// Lists the server's tools.
    ///
    /// # Errors
    ///
    /// Returns a protocol or transport error.
    pub async fn list_tools(&mut self) -> Result<Vec<McpToolInfo>, McpError> {
        let value = self
            .request(METHOD_TOOLS_LIST, Value::Object(serde_json::Map::new()))
            .await?;
        let tools_value = value
            .get("tools")
            .cloned()
            .ok_or_else(|| McpError::Protocol {
                server: self.server.clone(),
                code: 0,
                message: "tools/list result carried no `tools` array".to_owned(),
            })?;
        let tools: Vec<McpToolInfo> =
            serde_json::from_value(tools_value).map_err(|e| McpError::Protocol {
                server: self.server.clone(),
                code: 0,
                message: format!("malformed tools/list result: {e}"),
            })?;
        Ok(tools)
    }

    /// Calls one tool and returns its concatenated text content.
    ///
    /// # Errors
    ///
    /// Returns a protocol or transport error.
    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<String, McpError> {
        let params = serde_json::json!({ "name": name, "arguments": arguments });
        let value = self.request(METHOD_TOOLS_CALL, params).await?;
        // Per the MCP spec, `isError: true` in the result signals a failed
        // tool execution; the content is surfaced in the error so the model
        // still sees what the server reported, but it is never a success.
        if value.get("isError").and_then(Value::as_bool) == Some(true) {
            let message = extract_text_content(&self.server, &value)?;
            return Err(McpError::Protocol {
                server: self.server.clone(),
                code: 0,
                message: format!("tool `{name}` reported an error: {message}"),
            });
        }
        extract_text_content(&self.server, &value)
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value, McpError> {
        tokio::time::timeout(
            self.timeout,
            self.transport.request(&self.server, method, params),
        )
        .await
        .map_err(|_elapsed| McpError::Transport {
            server: self.server.clone(),
            message: format!("`{method}` timed out after {:?}", self.timeout),
        })?
    }
}

/// Concatenates the `text` content items of an MCP `tools/call` result.
fn extract_text_content(server: &str, value: &Value) -> Result<String, McpError> {
    let content = value
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| McpError::Protocol {
            server: server.to_owned(),
            code: 0,
            message: "tools/call result carried no `content` array".to_owned(),
        })?;
    let mut text = String::new();
    for item in content {
        if let Some(Value::String(piece)) = item.get("text") {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(piece);
        }
    }
    Ok(text)
}
