//! MCP client: connects to a server and drives the MCP tool protocol.

use std::time::Duration;

use serde_json::Value;

use crate::error::McpError;
use crate::protocol::{
    METHOD_INITIALIZE, METHOD_PROMPTS_GET, METHOD_PROMPTS_LIST, METHOD_RESOURCES_LIST,
    METHOD_RESOURCES_READ, METHOD_TOOLS_CALL, METHOD_TOOLS_LIST, McpPromptInfo, McpPromptMessage,
    McpResourceContent, McpResourceInfo, McpToolInfo, NOTIFICATION_INITIALIZED, RpcNotification,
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
    /// Per-server authentication/header pairs attached to every outbound
    /// `http` / `sse` request (REQ-SHADOW-040-MCP); stdio ignores them.
    pub headers: Vec<(String, String)>,
    /// Whether the server is trusted (untrusted content is sanitized).
    pub trusted: bool,
    /// Per-request timeout.
    pub timeout: Duration,
}

/// Expands `${VAR}` / `${VAR:-default}` forms across every transport-facing
/// config value (REQ-SHADOW-042-MCP): stdio `command` elements and `env`
/// values, the remote `url`, and every header value. Through the protocol
/// crate's single expander (REQ-SHADOW-042 grouping clause — this crate keeps
/// no private copy). A referenced variable that is unset without a default
/// fails the whole config with every missing name collected — never a silent
/// empty-string substitution. Resolved values are NOT rescanned, so an env
/// value can never smuggle a second lookup. `vault://` references do not ride
/// this face: they resolve upstream of the wiring boundary (contract 040
/// discipline — reference values never enter this crate), so a `${...}` form
/// inside a reference text is simply not present here by construction.
fn expand_config_variables(config: &McpServerConfig) -> Result<McpServerConfig, McpError> {
    let lookup = |name: &str| std::env::var(name).ok();
    expand_config_variables_with_lookup(config, &lookup)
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
            headers: Vec::new(),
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
            headers: Vec::new(),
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

    /// Attaches the per-server request headers (remote form; the stdio
    /// constructor defaults them to empty).
    #[must_use]
    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.headers = headers;
        self
    }

    /// Marks the server as untrusted (content sanitized before model context).
    #[must_use]
    pub fn untrusted(mut self) -> Self {
        self.trusted = false;
        self
    }
}

/// The server's advertised capabilities, captured from the `initialize`
/// result (contract 226). A capability the server did not advertise gates
/// the matching client method: calls are refused locally instead of being
/// sent to a server that must reject them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerCapabilities {
    /// The server advertises `resources` (`resources/list` / `resources/read`).
    pub resources: bool,
    /// The server advertises `prompts` (`prompts/list` / `prompts/get`).
    pub prompts: bool,
}

impl ServerCapabilities {
    fn from_initialize_result(result: &Value) -> Self {
        let capabilities = result.get("capabilities");
        Self {
            resources: capabilities
                .and_then(|c| c.get("resources"))
                .is_some_and(serde_json::Value::is_object),
            prompts: capabilities
                .and_then(|c| c.get("prompts"))
                .is_some_and(serde_json::Value::is_object),
        }
    }
}

/// The MCP listing pagination cap (2026-10-01 review fix): a server must
/// not keep a client paging forever — a listing that refuses to stop is a
/// named protocol failure, not an unbounded loop.
const MAX_LIST_PAGES: usize = 100;

/// A connected MCP client over one transport.
#[derive(Debug)]
pub struct McpClient {
    server: String,
    transport: Box<dyn JsonRpcTransport>,
    timeout: Duration,
    /// Capabilities advertised by the server's `initialize` result (empty
    /// until the handshake completes).
    capabilities: ServerCapabilities,
}

impl McpClient {
    /// Connects to the server described by `config`.
    ///
    /// # Errors
    ///
    /// Returns a transport error when the server cannot be reached, or when
    /// the configured values reference environment variables that are unset
    /// and carry no `:-default` (REQ-SHADOW-042-MCP: collected and reported,
    /// never a silent empty-string substitution).
    pub async fn connect(config: &McpServerConfig) -> Result<Self, McpError> {
        let config = expand_config_variables(config)?;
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
                Box::new(HttpTransport::new(
                    &name,
                    url,
                    config.timeout,
                    config.headers.clone(),
                ))
            }
            TransportKind::Sse => {
                let url = config.url.clone().ok_or_else(|| McpError::Transport {
                    server: name.clone(),
                    message: "SSE config requires a url".to_owned(),
                })?;
                Box::new(
                    SseTransport::connect(&name, &url, config.timeout, config.headers.clone())
                        .await?,
                )
            }
        };
        Ok(Self {
            server: name,
            transport,
            timeout: config.timeout,
            capabilities: ServerCapabilities::default(),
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
        let result = self.request(METHOD_INITIALIZE, initialize_params()).await?;
        self.capabilities = ServerCapabilities::from_initialize_result(&result);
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
        self.list_all(METHOD_TOOLS_LIST, "tools").await
    }

    /// Pages one MCP listing to exhaustion (2026-10-01 review fix): each
    /// round feeds the result's `nextCursor` back as the `cursor` param
    /// until the server stops paging, decoding every page's named array
    /// into one total list. A server that pages past [`MAX_LIST_PAGES`]
    /// fails with a named protocol error instead of paging forever.
    async fn list_all<T: serde::de::DeserializeOwned>(
        &mut self,
        method: &str,
        field: &str,
    ) -> Result<Vec<T>, McpError> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        for _page in 0..MAX_LIST_PAGES {
            let params = match &cursor {
                Some(cursor) => serde_json::json!({ "cursor": cursor }),
                None => Value::Object(serde_json::Map::new()),
            };
            let value = self.request(method, params).await?;
            items.extend(parse_list(&value, field, &self.server)?);
            cursor = value
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                return Ok(items);
            }
        }
        Err(McpError::Protocol {
            server: self.server.clone(),
            code: 0,
            message: format!("`{method}` paginated past {MAX_LIST_PAGES} pages"),
        })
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

    /// The server's advertised capabilities (contract 226): empty until
    /// `initialize` completes.
    #[must_use]
    pub fn capabilities(&self) -> ServerCapabilities {
        self.capabilities
    }

    /// Lists the server's resources (contract 226). Refused locally when the
    /// server did not advertise the `resources` capability.
    ///
    /// # Errors
    ///
    /// Returns a capability error, or a protocol / transport error.
    pub async fn list_resources(&mut self) -> Result<Vec<McpResourceInfo>, McpError> {
        if !self.capabilities.resources {
            return Err(McpError::Protocol {
                server: self.server.clone(),
                code: 0,
                message: "server does not support resources".to_owned(),
            });
        }
        self.list_all(METHOD_RESOURCES_LIST, "resources").await
    }

    /// Reads one resource (contract 226). Refused locally when the server
    /// did not advertise the `resources` capability.
    ///
    /// # Errors
    ///
    /// Returns a capability error, or a protocol / transport error.
    pub async fn read_resource(&mut self, uri: &str) -> Result<Vec<McpResourceContent>, McpError> {
        if !self.capabilities.resources {
            return Err(McpError::Protocol {
                server: self.server.clone(),
                code: 0,
                message: "server does not support resources".to_owned(),
            });
        }
        let params = serde_json::json!({ "uri": uri });
        let value = self.request(METHOD_RESOURCES_READ, params).await?;
        parse_list(&value, "contents", &self.server)
    }

    /// Lists the server's prompt templates (contract 226). Refused locally
    /// when the server did not advertise the `prompts` capability.
    ///
    /// # Errors
    ///
    /// Returns a capability error, or a protocol / transport error.
    pub async fn list_prompts(&mut self) -> Result<Vec<McpPromptInfo>, McpError> {
        if !self.capabilities.prompts {
            return Err(McpError::Protocol {
                server: self.server.clone(),
                code: 0,
                message: "server does not support prompts".to_owned(),
            });
        }
        self.list_all(METHOD_PROMPTS_LIST, "prompts").await
    }

    /// Renders one prompt template (contract 226). Refused locally when the
    /// server did not advertise the `prompts` capability. Only text content
    /// is modeled: a non-text content block is an error, never silently
    /// dropped.
    ///
    /// # Errors
    ///
    /// Returns a capability error, or a protocol / transport error.
    pub async fn get_prompt(
        &mut self,
        name: &str,
        arguments: Value,
    ) -> Result<Vec<McpPromptMessage>, McpError> {
        if !self.capabilities.prompts {
            return Err(McpError::Protocol {
                server: self.server.clone(),
                code: 0,
                message: "server does not support prompts".to_owned(),
            });
        }
        let params = serde_json::json!({ "name": name, "arguments": arguments });
        let value = self.request(METHOD_PROMPTS_GET, params).await?;
        let messages = value
            .get("messages")
            .cloned()
            .ok_or_else(|| McpError::Protocol {
                server: self.server.clone(),
                code: 0,
                message: "prompts/get result carried no `messages` array".to_owned(),
            })?;
        let wire: Vec<PromptMessageWire> =
            serde_json::from_value(messages).map_err(|e| McpError::Protocol {
                server: self.server.clone(),
                code: 0,
                message: format!("malformed prompts/get result: {e}"),
            })?;
        let mut parsed = Vec::with_capacity(wire.len());
        for message in wire {
            match message.into_domain() {
                Ok(text_message) => parsed.push(text_message),
                Err(detail) => {
                    return Err(McpError::Protocol {
                        server: self.server.clone(),
                        code: 0,
                        message: detail,
                    });
                }
            }
        }
        Ok(parsed)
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

/// Extracts one named array field from a result envelope and decodes it.
fn parse_list<T: serde::de::DeserializeOwned>(
    value: &Value,
    field: &str,
    server: &str,
) -> Result<Vec<T>, McpError> {
    let items = value
        .get(field)
        .cloned()
        .ok_or_else(|| McpError::Protocol {
            server: server.to_owned(),
            code: 0,
            message: format!("result carried no `{field}` array"),
        })?;
    serde_json::from_value(items).map_err(|e| McpError::Protocol {
        server: server.to_owned(),
        code: 0,
        message: format!("malformed `{field}` result: {e}"),
    })
}

/// The wire shape of a `prompts/get` message: `{role, content: {type, text}}`.
#[derive(Debug, serde::Deserialize)]
struct PromptMessageWire {
    role: String,
    content: PromptContentWire,
}

#[derive(Debug, serde::Deserialize)]
struct PromptContentWire {
    #[serde(rename = "type")]
    content_type: String,
    #[serde(default)]
    text: Option<String>,
}

impl PromptMessageWire {
    /// Projects the wire shape onto the domain message. A non-text content
    /// block is a named refusal, never a silent drop (contract 226).
    fn into_domain(self) -> Result<McpPromptMessage, String> {
        if self.content.content_type != "text" {
            return Err(format!(
                "prompts/get message carried non-text content (type: {}), unsupported",
                self.content.content_type
            ));
        }
        Ok(McpPromptMessage {
            role: self.role,
            text: self.content.text.unwrap_or_default(),
        })
    }
}

/// The expansion core behind [`McpClient::connect`]: identical semantics with
/// the env lookup injected, so tests pin every scenario without mutating the
/// real process environment (REQ-SHADOW-042-MCP scenario binding).
fn expand_config_variables_with_lookup(
    config: &McpServerConfig,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<McpServerConfig, McpError> {
    let mut missing = Vec::new();
    let mut command = config.command.clone();
    for part in &mut command {
        *part = shadow_protocol::env_expand::expand_env_vars(part, lookup, &mut missing);
    }
    let mut env = Vec::with_capacity(config.env.len());
    for (key, value) in &config.env {
        env.push((
            key.clone(),
            shadow_protocol::env_expand::expand_env_vars(value, lookup, &mut missing),
        ));
    }
    let mut headers = Vec::with_capacity(config.headers.len());
    for (key, value) in &config.headers {
        headers.push((
            key.clone(),
            shadow_protocol::env_expand::expand_env_vars(value, lookup, &mut missing),
        ));
    }
    let url = config
        .url
        .as_ref()
        .map(|value| shadow_protocol::env_expand::expand_env_vars(value, lookup, &mut missing));
    if !missing.is_empty() {
        missing.sort();
        missing.dedup();
        return Err(McpError::Transport {
            server: config.name.clone(),
            message: format!(
                "configuration references unset environment variables (no default): {}",
                missing.join(", ")
            ),
        });
    }
    Ok(McpServerConfig {
        command,
        env,
        url,
        headers,
        ..config.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::{McpError, McpServerConfig, TransportKind, expand_config_variables_with_lookup};
    use std::collections::HashMap;
    use std::time::Duration;

    fn map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn lookup(haystack: HashMap<String, String>) -> impl Fn(&str) -> Option<String> {
        move |name: &str| haystack.get(name).cloned()
    }

    fn stdio_config(env: Vec<(String, String)>) -> McpServerConfig {
        McpServerConfig {
            name: "probe".to_owned(),
            kind: TransportKind::Stdio,
            command: vec!["srv".to_owned(), "${PROBE_HOME}/bin/srv".to_owned()],
            env,
            url: None,
            headers: Vec::new(),
            trusted: false,
            timeout: Duration::from_secs(5),
        }
    }

    #[test]
    fn test_mcp_config_env_expands_variables() {
        let look = lookup(map(&[
            ("PROBE_HOME", "/opt/probe"),
            ("PROBE_TOKEN", "tok-1"),
        ]));
        let config = stdio_config(vec![("API_KEY".to_owned(), "${PROBE_TOKEN}".to_owned())]);
        let out = expand_config_variables_with_lookup(&config, &look).expect("expands");
        assert_eq!(out.command[1], "/opt/probe/bin/srv");
        assert_eq!(out.env[0].1, "tok-1");
    }

    #[test]
    fn test_mcp_config_expand_default_syntax() {
        let look = lookup(map(&[]));
        // A bare config (no command substitution form) keeps this test
        // scoped to the default-value arm: the only `${...}` form is the
        // one under test.
        let mut config = stdio_config(vec![(
            "RUST_LOG".to_owned(),
            "${MISSING_VAR:-fallback}".to_owned(),
        )]);
        config.command.clear();
        let out = expand_config_variables_with_lookup(&config, &look).expect("default rides");
        assert_eq!(out.env[0].1, "fallback");
    }

    #[test]
    fn test_mcp_config_missing_variable_reported() {
        let look = lookup(map(&[]));
        let config = stdio_config(vec![
            ("A".to_owned(), "${ABSENT_VAR_A}".to_owned()),
            ("B".to_owned(), "${ABSENT_VAR_B}".to_owned()),
        ]);
        let error = expand_config_variables_with_lookup(&config, &look).expect_err("missing");
        let McpError::Transport { message, .. } = error else {
            panic!("expected a transport-class config error");
        };
        assert!(message.contains("ABSENT_VAR_A"), "{message}");
        assert!(message.contains("ABSENT_VAR_B"), "{message}");
    }

    #[test]
    fn test_mcp_config_url_headers_expand() {
        let look = lookup(map(&[("PROBE_HOST", "h.example"), ("PROBE_TOKEN", "t")]));
        let config = McpServerConfig {
            name: "remote".to_owned(),
            kind: TransportKind::StreamableHttp,
            command: Vec::new(),
            env: Vec::new(),
            url: Some("https://${PROBE_HOST}/mcp".to_owned()),
            headers: vec![(
                "Authorization".to_owned(),
                "Bearer ${PROBE_TOKEN}".to_owned(),
            )],
            trusted: false,
            timeout: Duration::from_secs(5),
        };
        let out = expand_config_variables_with_lookup(&config, &look).expect("expands");
        assert_eq!(out.url.as_deref(), Some("https://h.example/mcp"));
        assert_eq!(out.headers[0].1, "Bearer t");
    }

    #[test]
    fn test_mcp_plain_config_rides_through_untouched() {
        let look = lookup(map(&[]));
        let mut config = stdio_config(vec![("PLAIN".to_owned(), "literal-value".to_owned())]);
        config.command.clear();
        let out = expand_config_variables_with_lookup(&config, &look).expect("rides");
        assert_eq!(out.env[0].1, "literal-value");
    }
}
