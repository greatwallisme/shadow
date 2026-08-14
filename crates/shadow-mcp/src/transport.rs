//! MCP transports: stdio, streamable HTTP and SSE (contract 012).
//!
//! Each transport implements newline-delimited JSON-RPC 2.0 over its channel.
//! Transport failures (spawn / connect / timeout / closed) surface as
//! [`crate::McpError::Transport`] and map to session error events.

use std::process::Stdio;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::mpsc;

use crate::error::McpError;
use crate::protocol::{RpcRequest, RpcResponse};

/// A transport that can issue JSON-RPC requests and return responses.
pub trait JsonRpcTransport: Send + std::fmt::Debug {
    /// Sends one request and returns the response `result` (or an error).
    fn request<'a>(
        &'a mut self,
        server: &'a str,
        method: &'a str,
        params: Value,
    ) -> futures::future::BoxFuture<'a, Result<Value, McpError>>;
}

/// `stdio` transport: a child process speaking JSON-RPC on stdin/stdout.
pub struct StdioTransport {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl std::fmt::Debug for StdioTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StdioTransport").finish_non_exhaustive()
    }
}

impl StdioTransport {
    /// Spawns `argv` as the MCP server process.
    ///
    /// # Errors
    ///
    /// Returns a transport error when the process cannot be spawned or its
    /// stdio pipes are unavailable.
    pub fn spawn(server: &str, argv: &[String]) -> Result<Self, McpError> {
        let mut child = tokio::process::Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("spawn failed: {e}"),
            })?;
        let stdin = child.stdin.take().ok_or_else(|| McpError::Transport {
            server: server.to_owned(),
            message: "stdin pipe unavailable".to_owned(),
        })?;
        let stdout = child.stdout.take().ok_or_else(|| McpError::Transport {
            server: server.to_owned(),
            message: "stdout pipe unavailable".to_owned(),
        })?;
        Ok(Self {
            _child: child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 0,
        })
    }

    async fn request_once(
        &mut self,
        server: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, McpError> {
        self.next_id += 1;
        let id = self.next_id;
        let request = RpcRequest::new(id, method, Some(params));
        let line = serde_json::to_string(&request).map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("request serialization: {e}"),
        })?;
        self.stdin
            .write_all(format!("{line}\n").as_bytes())
            .await
            .map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("write failed: {e}"),
            })?;
        self.stdin.flush().await.map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("flush failed: {e}"),
        })?;
        loop {
            let mut line_buf = String::new();
            let read =
                self.stdout
                    .read_line(&mut line_buf)
                    .await
                    .map_err(|e| McpError::Transport {
                        server: server.to_owned(),
                        message: format!("read failed: {e}"),
                    })?;
            if read == 0 {
                return Err(McpError::Transport {
                    server: server.to_owned(),
                    message: "server closed the stream".to_owned(),
                });
            }
            let trimmed = line_buf.trim();
            if trimmed.is_empty() {
                continue;
            }
            let response: RpcResponse =
                serde_json::from_str(trimmed).map_err(|e| McpError::Transport {
                    server: server.to_owned(),
                    message: format!("malformed response: {e}"),
                })?;
            if response.id.as_u64() != Some(id) {
                continue;
            }
            if let Some(error) = response.error {
                return Err(McpError::Protocol {
                    server: server.to_owned(),
                    code: error.code,
                    message: error.message,
                });
            }
            return response.result.ok_or_else(|| McpError::Handshake {
                server: server.to_owned(),
                message: format!("response to `{method}` carried no result"),
            });
        }
    }
}

impl JsonRpcTransport for StdioTransport {
    fn request<'a>(
        &'a mut self,
        server: &'a str,
        method: &'a str,
        params: Value,
    ) -> futures::future::BoxFuture<'a, Result<Value, McpError>> {
        Box::pin(async move { self.request_once(server, method, params).await })
    }
}

/// `streamable HTTP` transport: JSON-RPC over POST, JSON or SSE response.
#[derive(Debug)]
pub struct HttpTransport {
    url: String,
    next_id: u64,
}

impl HttpTransport {
    /// Creates a transport bound to a server `url`.
    #[must_use]
    pub fn new(url: String) -> Self {
        Self { url, next_id: 0 }
    }

    async fn request_once(
        &mut self,
        server: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, McpError> {
        self.next_id += 1;
        let request = RpcRequest::new(self.next_id, method, Some(params));
        let body = serde_json::to_string(&request).map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("request serialization: {e}"),
        })?;
        let text = post_json(server, &self.url, &body).await?;
        let trimmed = text.trim_start();
        if trimmed.starts_with("data:") {
            // SSE response: collect the whole first event. SSE concatenates
            // consecutive `data:` lines of one event with a single `\n`, so a
            // JSON envelope split across frames is reassembled rather than
            // truncated to its first line.
            let frame = trimmed
                .lines()
                .take_while(|line| !line.is_empty())
                .filter_map(|line| line.strip_prefix("data:"))
                .collect::<Vec<_>>()
                .join("\n");
            let frame = frame.trim();
            if frame.is_empty() {
                return Err(McpError::Transport {
                    server: server.to_owned(),
                    message: "empty SSE response".to_owned(),
                });
            }
            return extract_result(server, frame);
        }
        extract_result(server, trimmed)
    }
}

impl JsonRpcTransport for HttpTransport {
    fn request<'a>(
        &'a mut self,
        server: &'a str,
        method: &'a str,
        params: Value,
    ) -> futures::future::BoxFuture<'a, Result<Value, McpError>> {
        Box::pin(async move { self.request_once(server, method, params).await })
    }
}

/// `SSE` transport: GET establishes a response stream, POST sends requests.
#[derive(Debug)]
pub struct SseTransport {
    message_url: String,
    responses: mpsc::Receiver<(u64, Result<Value, String>)>,
    next_id: u64,
}

impl SseTransport {
    /// Connects to `base_url`, discovering the message endpoint from the
    /// initial SSE `endpoint` event, and spawns a background reader for the
    /// response stream.
    ///
    /// # Errors
    ///
    /// Returns a transport error when the connection fails or the endpoint
    /// event is not delivered.
    pub async fn connect(server: &str, base_url: &str) -> Result<Self, McpError> {
        let (host, port, path) = parse_http_url(base_url)?;
        let mut stream = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("{base_url}: connect failed: {e}"),
            })?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: text/event-stream\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|e| McpError::Transport {
                server: server.to_owned(),
                message: format!("{base_url}: write failed: {e}"),
            })?;
        stream.flush().await.map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{base_url}: flush failed: {e}"),
        })?;
        let mut reader = BufReader::new(stream);
        let endpoint_path =
            read_endpoint_event(&mut reader)
                .await
                .map_err(|message| McpError::Transport {
                    server: server.to_owned(),
                    message,
                })?;
        // Resolve the endpoint path against the base authority.
        let message_url = if endpoint_path.starts_with("http://") {
            endpoint_path
        } else {
            let prefix = format!("http://{host}:{port}");
            let endpoint = if endpoint_path.starts_with('/') {
                endpoint_path
            } else {
                format!("/{endpoint_path}")
            };
            format!("{prefix}{endpoint}")
        };
        let (tx, rx) = mpsc::channel(16);
        tokio::spawn(read_sse_loop(reader, tx));
        Ok(Self {
            message_url,
            responses: rx,
            next_id: 0,
        })
    }

    async fn request_once(
        &mut self,
        server: &str,
        method: &str,
        params: Value,
    ) -> Result<Value, McpError> {
        self.next_id += 1;
        let id = self.next_id;
        let request = RpcRequest::new(id, method, Some(params));
        let body = serde_json::to_string(&request).map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("request serialization: {e}"),
        })?;
        let _ = post_json(server, &self.message_url, &body).await?;
        loop {
            let (response_id, result) =
                self.responses
                    .recv()
                    .await
                    .ok_or_else(|| McpError::Transport {
                        server: server.to_owned(),
                        message: "server closed the event stream".to_owned(),
                    })?;
            if response_id != id {
                continue;
            }
            return result.map_err(|message| McpError::Transport {
                server: server.to_owned(),
                message,
            });
        }
    }
}

impl JsonRpcTransport for SseTransport {
    fn request<'a>(
        &'a mut self,
        server: &'a str,
        method: &'a str,
        params: Value,
    ) -> futures::future::BoxFuture<'a, Result<Value, McpError>> {
        Box::pin(async move { self.request_once(server, method, params).await })
    }
}

/// Extracts the `result` from a JSON-RPC response envelope.
fn extract_result(server: &str, text: &str) -> Result<Value, McpError> {
    let response: RpcResponse = serde_json::from_str(text).map_err(|e| McpError::Transport {
        server: server.to_owned(),
        message: format!("malformed response: {e}"),
    })?;
    if let Some(error) = response.error {
        return Err(McpError::Protocol {
            server: server.to_owned(),
            code: error.code,
            message: error.message,
        });
    }
    response.result.ok_or_else(|| McpError::Handshake {
        server: server.to_owned(),
        message: "response carried no result".to_owned(),
    })
}

/// Reads the initial SSE `endpoint` event and returns the message path.
async fn read_endpoint_event(reader: &mut BufReader<TcpStream>) -> Result<String, String> {
    // Consume the HTTP response head first.
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    let mut saw_head_end = false;
    while !saw_head_end {
        reader.read(&mut byte).await.map_err(|e| e.to_string())?;
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            saw_head_end = true;
        }
    }
    let mut endpoint = None;
    let mut saw_data = false;
    let mut data_line = String::new();
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
        if trimmed == "event: endpoint" {
            saw_data = false;
            data_line.clear();
        } else if let Some(value) = trimmed.strip_prefix("data:") {
            if !saw_data {
                data_line = value.trim().to_owned();
                saw_data = true;
            }
        } else if trimmed.is_empty() && !data_line.is_empty() {
            endpoint = Some(data_line.clone());
            break;
        }
    }
    endpoint.ok_or_else(|| "server never sent an `endpoint` event".to_owned())
}

/// Background loop: parse SSE `data:` frames and forward matching responses.
async fn read_sse_loop(
    mut reader: BufReader<TcpStream>,
    tx: mpsc::Sender<(u64, Result<Value, String>)>,
) {
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let trimmed = line.trim_end_matches('\n').trim_end_matches('\r');
                if let Some(data) = trimmed.strip_prefix("data:") {
                    let text = data.trim();
                    if let Ok(response) = serde_json::from_str::<RpcResponse>(text)
                        && let Some(id) = response.id.as_u64()
                    {
                        let result = if let Some(error) = response.error {
                            Err(format!("{} ({})", error.message, error.code))
                        } else {
                            response
                                .result
                                .ok_or_else(|| "response carried no result".to_owned())
                        };
                        if tx.send((id, result)).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// POSTs a JSON body and returns the response body as text.
async fn post_json(server: &str, url: &str, body: &str) -> Result<String, McpError> {
    let (host, port, path) = parse_http_url(url)?;
    let mut stream = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{url}: connect failed: {e}"),
        })?;
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{url}: write failed: {e}"),
        })?;
    stream.flush().await.map_err(|e| McpError::Transport {
        server: server.to_owned(),
        message: format!("{url}: flush failed: {e}"),
    })?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .await
        .map_err(|e| McpError::Transport {
            server: server.to_owned(),
            message: format!("{url}: read failed: {e}"),
        })?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    // Skip the HTTP head; the body follows the blank line.
    let body_part = text
        .split_once("\r\n\r\n")
        .map_or(text.as_str(), |(_, body)| body);
    Ok(body_part.to_owned())
}

/// Parses `http://host[:port]/path`.
fn parse_http_url(url: &str) -> Result<(String, u16, String), McpError> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| McpError::Transport {
            server: url.to_owned(),
            message: "only http:// URLs are supported".to_owned(),
        })?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_owned()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => match port.parse::<u16>() {
            Ok(port) => (host.to_owned(), port),
            Err(_) => (authority.to_owned(), 80),
        },
        None => (authority.to_owned(), 80),
    };
    Ok((host, port, path))
}

/// The wire protocol version advertised during `initialize`.
#[must_use]
pub fn protocol_version() -> &'static str {
    "2024-11-05"
}

/// Builds the `initialize` params.
#[must_use]
pub fn initialize_params() -> Value {
    serde_json::json!({
        "protocolVersion": protocol_version(),
        "capabilities": {},
        "clientInfo": { "name": "shadow", "version": env!("CARGO_PKG_VERSION") }
    })
}
