//! A minimal stdio MCP mock server used by contract 012 integration tests.
//!
//! Speaks newline-delimited JSON-RPC 2.0 on stdin/stdout: responds to
//! `initialize`, `tools/list` and `tools/call` for an `echo_tool`.
//!
//! Optional argv switches (contract 089) prefix every response line with one
//! frame of a chosen shape, exercising the client's inbound frame
//! classification. Without a switch the behavior is byte-identical to the
//! historical mock.

use std::io::{BufRead as _, Write as _};

use serde_json::{Value, json};

/// Builds the JSON-RPC response for one request.
fn handle(request: &Value) -> Value {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = match method {
        "initialize" => json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "mock-stdio", "version": "1.0" }
        }),
        "tools/list" => json!({
            "tools": [{
                "name": "echo_tool",
                "description": "Echo the message argument",
                "inputSchema": { "type": "object", "properties": { "message": { "type": "string" } } }
            }]
        }),
        "tools/call" => {
            let name = request
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let message = request
                .pointer("/params/arguments/message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if name == "echo_tool" {
                json!({ "content": [{ "type": "text", "text": format!("hello {message}") }] })
            } else {
                json!({ "content": [], "isError": true })
            }
        }
        _ => Value::Object(serde_json::Map::new()),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// The inbound-frame shape a mode switch prefixes before each response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Prefix {
    /// No prefix: the historical byte-identical behavior.
    None,
    /// A server-to-client REQUEST frame whose id collides with the pending
    /// request's id (`{"id":..,"method":"sampling/createMessage",..}`).
    ServerRequest,
    /// A non-JSON line (an SSE-style heartbeat payload on the line channel).
    NonJsonLine,
}

impl Prefix {
    /// Parses the argv switches (contract 089). Unknown switches are ignored
    /// so the mock never fails a test run over a typo'd flag.
    fn from_args(args: &[String]) -> Self {
        if args.iter().any(|arg| arg == "--prefix-server-request") {
            Self::ServerRequest
        } else if args.iter().any(|arg| arg == "--prefix-non-json-line") {
            Self::NonJsonLine
        } else {
            Self::None
        }
    }

    /// Renders the prefix line for one pending request id.
    fn line(self, id: &Value) -> String {
        match self {
            Self::None => String::new(),
            Self::ServerRequest => json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "sampling/createMessage",
                "params": { "prompt": "ping" }
            })
            .to_string(),
            Self::NonJsonLine => "ping".to_owned(),
        }
    }
}

fn main() {
    let prefix = Prefix::from_args(&std::env::args().skip(1).collect::<Vec<_>>());
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(request) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        // A notification (no id) gets no response per JSON-RPC 2.0.
        let Some(id) = request.get("id").cloned() else {
            continue;
        };
        let response = handle(&request);
        let mut out = stdout.lock();
        if prefix != Prefix::None {
            let _ = writeln!(out, "{}", prefix.line(&id));
        }
        let _ = writeln!(out, "{response}");
    }
}
