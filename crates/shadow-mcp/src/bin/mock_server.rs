//! A minimal stdio MCP mock server used by contract 012 integration tests.
//!
//! Speaks newline-delimited JSON-RPC 2.0 on stdin/stdout: responds to
//! `initialize`, `tools/list` and `tools/call` for an `echo_tool`.
//!
//! Optional argv switches (contract 089) prefix every response line with one
//! frame of a chosen shape, exercising the client's inbound frame
//! classification. Without a switch the behavior is byte-identical to the
//! historical mock.
//!
//! Contract 226 additions: the `initialize` result advertises the
//! `resources` and `prompts` capabilities (unless `--no-resources` /
//! `--no-prompts`), `resources/list` + `resources/read` and `prompts/list` +
//! `prompts/get` are answered, and `--push-roots <log>` / `--push-unknown
//! <log>` make the mock PUSH one server-to-client request (roots/list, or an
//! unregistered method) before its first response, then record the client's
//! answer line in the log file for the test to assert on.

use std::io::{BufRead, Write as _};

use serde_json::{Value, json};

/// Builds the JSON-RPC response for one request.
fn handle(request: &Value, options: &MockOptions) -> Value {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let result = match method {
        "initialize" => {
            let mut capabilities = serde_json::Map::new();
            capabilities.insert("tools".to_owned(), json!({}));
            if options.resources {
                capabilities.insert("resources".to_owned(), json!({}));
            }
            if options.prompts {
                capabilities.insert("prompts".to_owned(), json!({}));
            }
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": capabilities,
                "serverInfo": { "name": "mock-stdio", "version": "1.0" }
            })
        }
        "tools/list" => json!({
            "tools": [{
                "name": "echo_tool",
                "description": "Echo the message argument",
                "inputSchema": { "type": "object", "properties": { "message": { "type": "string" } } }
            }]
        }),
        "resources/list" => mock_resources_list(options, request),
        "resources/read" => mock_resources_read(request),
        "prompts/list" => mock_prompts_list(options, request),
        "prompts/get" => mock_prompts_get(request),
        "tools/call" => {
            let name = request
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let message = request
                .pointer("/params/arguments/message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some(var) = &options.echo_env {
                // `NAME=VALUE` from the mock's own environment, or the bare
                // marker when unset — the value the wiring face configured.
                let rendered = match std::env::var(var) {
                    Ok(value) => format!("{var}={value}"),
                    Err(_) => format!("{var}=<unset>"),
                };
                json!({ "content": [{ "type": "text", "text": rendered }] })
            } else if name == "echo_tool" {
                json!({ "content": [{ "type": "text", "text": format!("hello {message}") }] })
            } else {
                json!({ "content": [], "isError": true })
            }
        }
        _ => Value::Object(serde_json::Map::new()),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// The `resources/list` face (contract 226): two resources, one textual and
/// one binary. With `--page-resources` the listing splits across two pages
/// (page one carries `nextCursor`) — the client pagination probe.
fn mock_resources_list(options: &MockOptions, request: &Value) -> Value {
    let all = vec![
        json!({ "uri": "file:///mock/a.txt", "name": "mock-a", "mimeType": "text/plain" }),
        json!({ "uri": "file:///mock/blob.bin", "name": "mock-blob", "mimeType": "application/octet-stream" }),
    ];
    if !options.page_resources {
        return json!({ "resources": all });
    }
    paged_response(
        all,
        request
            .pointer("/params/cursor")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        |items| json!({ "resources": items }),
    )
}

/// The `resources/read` face (contract 226): a dirty-text resource (the
/// sanitize probe), a base64 blob resource (the persistence probe), and the
/// plain text default.
fn mock_resources_read(request: &Value) -> Value {
    let uri = request
        .pointer("/params/uri")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if uri.ends_with("dirty.txt") {
        json!({
            "contents": [{
                "uri": uri,
                "mimeType": "text/plain",
                "text": "dirty\u{0007}resource\u{200b}body"
            }]
        })
    } else if uri.ends_with("blob.bin") {
        // base64("SHADOW-BLOB-BYTES") — the binary face the blob
        // persistence test decodes and compares byte-for-byte.
        json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/octet-stream",
                "blob": "U0hBRE9XLUJMT0ItQllURVM="
            }]
        })
    } else {
        json!({
            "contents": [{
                "uri": uri,
                "mimeType": "text/plain",
                "text": "resource-a-body"
            }]
        })
    }
}

/// The `prompts/list` face (contract 226): one prompted prompt and one
/// argument-free dirty prompt. With `--page-prompts` the listing splits
/// across two pages (page one carries `nextCursor`).
fn mock_prompts_list(options: &MockOptions, request: &Value) -> Value {
    let all = vec![
        json!({
            "name": "greet",
            "description": "Greet one person",
            "arguments": [{ "name": "name", "description": "who", "required": true }]
        }),
        json!({ "name": "dirty", "description": "Carries invisible characters" }),
    ];
    if !options.page_prompts {
        return json!({ "prompts": all });
    }
    paged_response(
        all,
        request
            .pointer("/params/cursor")
            .and_then(Value::as_str)
            .unwrap_or_default(),
        |items| json!({ "prompts": items }),
    )
}

/// Slices one listing across two pages (the `--page-*` probe shape): an
/// absent cursor serves the first half plus `nextCursor: "p2"`; the `"p2"`
/// cursor serves the rest with no trailing cursor.
fn paged_response(
    mut items: Vec<Value>,
    cursor: &str,
    wrap: impl Fn(Vec<Value>) -> Value,
) -> Value {
    let split_at = items.len().div_ceil(2);
    let (page, has_more) = if cursor == "p2" {
        let rest = items.split_off(split_at);
        (rest, false)
    } else {
        let rest = items.split_off(split_at);
        (items, !rest.is_empty())
    };
    let mut page_value = wrap(page);
    if has_more {
        page_value["nextCursor"] = json!("p2");
    }
    page_value
}

/// The `prompts/get` face (contract 226): the dirty prompt returns text
/// carrying invisible characters (the contract-033 pipeline must strip them
/// before the expansion enters the session); `greet` echoes its argument.
fn mock_prompts_get(request: &Value) -> Value {
    let name = request
        .pointer("/params/name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let text = if name == "dirty" {
        "dirty\u{0007}text\u{200b}here".to_owned()
    } else {
        let who = request
            .pointer("/params/arguments/name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        format!("Hello, {who}!")
    };
    json!({
        "messages": [
            { "role": "user", "content": { "type": "text", "text": text } }
        ]
    })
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

/// The mock's behavior switches (contract 089 family): the argv prefix mode
/// plus the optional `--echo-env <NAME>` echo request.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each capability/probe switch is an independent argv flag the tests spell literally; a bitflags value would hide the switch names"
)]
#[derive(Debug, Clone)]
struct MockOptions {
    prefix: Prefix,
    /// When set, `tools/call` replies with `NAME=VALUE` read from this
    /// variable of the mock's own environment — the wiring face's `env`
    /// propagation probe (contract 161 review fix).
    echo_env: Option<String>,
    /// Milliseconds to stall the FIRST response (contract 186): a
    /// programmable handshake latency so concurrent-wiring tests can prove
    /// ordering and bound behavior against a server that answers slowly.
    startup_delay_ms: Option<u64>,
    /// Advertise the `resources` capability (contract 226; on by default).
    resources: bool,
    /// Advertise the `prompts` capability (contract 226; on by default).
    prompts: bool,
    /// Push a `roots/list` server-to-client request before the first
    /// response and append the client's answer line to this file (contract
    /// 226 reverse-dispatch probe).
    push_roots_log: Option<String>,
    /// Push an UNREGISTERED server-to-client request before the first
    /// response and append the client's answer line to this file — the
    /// JSON-RPC `-32601` probe (contract 226).
    push_unknown_log: Option<String>,
    /// Push a `roots/list` carrying a STRING id before the first response
    /// and log the answer — the non-numeric-id answering probe (contract
    /// 226, 2026-10-01 review revision).
    push_roots_string_log: Option<String>,
    /// After the FIRST response, emit one line past the client's bounded-read
    /// cap and keep serving — the read-loop-death latch probe (the client's
    /// later requests must fail fast, not wait out their timeout).
    corrupt_after_init: bool,
    /// Split `resources/list` across two pages with `nextCursor` — the
    /// client pagination probe.
    page_resources: bool,
    /// Split `prompts/list` across two pages with `nextCursor` — the client
    /// pagination probe.
    page_prompts: bool,
    /// Answer `initialize` (with the prompts capability advertised) but never
    /// answer `prompts/list` — the wiring never-sink probe (the tools must
    /// still land, with a listing warning).
    hang_prompts: bool,
}

impl MockOptions {
    /// Parses the argv switches (contract 089). Unknown switches are ignored
    /// so the mock never fails a test run over a typo'd flag.
    fn from_args(args: &[String]) -> Self {
        let prefix = if args.iter().any(|arg| arg == "--prefix-server-request") {
            Prefix::ServerRequest
        } else if args.iter().any(|arg| arg == "--prefix-non-json-line") {
            Prefix::NonJsonLine
        } else {
            Prefix::None
        };
        let echo_env = args
            .iter()
            .position(|arg| arg == "--echo-env")
            .and_then(|index| args.get(index + 1))
            .cloned();
        let startup_delay_ms = args
            .iter()
            .position(|arg| arg == "--startup-delay")
            .and_then(|index| args.get(index + 1))
            .and_then(|value| value.parse().ok());
        let flag_value = |flag: &str| {
            args.iter()
                .position(|arg| arg == flag)
                .and_then(|index| args.get(index + 1))
                .cloned()
        };
        Self {
            prefix,
            echo_env,
            startup_delay_ms,
            resources: !args.iter().any(|arg| arg == "--no-resources"),
            prompts: !args.iter().any(|arg| arg == "--no-prompts"),
            push_roots_log: flag_value("--push-roots"),
            push_unknown_log: flag_value("--push-unknown"),
            push_roots_string_log: flag_value("--push-roots-string"),
            corrupt_after_init: args.iter().any(|arg| arg == "--corrupt-after-init"),
            page_resources: args.iter().any(|arg| arg == "--page-resources"),
            page_prompts: args.iter().any(|arg| arg == "--page-prompts"),
            hang_prompts: args.iter().any(|arg| arg == "--hang-prompts"),
        }
    }
}

impl Prefix {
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

/// Pushes one server-to-client request, blocks for the client's answer line,
/// and appends the answer to `log` (contract 226): the test reads the file
/// to assert the dispatch answered — or answered `-32601`.
fn push_and_log(push_method: &str, push_id: &Value, log_path: &str, stdin: &mut impl BufRead) {
    let mut stdout = std::io::stdout();
    let request = json!({
        "jsonrpc": "2.0",
        "id": push_id,
        "method": push_method,
        "params": {}
    });
    let _ = writeln!(stdout, "{request}");
    let _ = stdout.flush();
    let mut answer = String::new();
    if stdin.read_line(&mut answer).is_ok()
        && !answer.is_empty()
        && let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
    {
        let _ = writeln!(file, "{}", answer.trim());
    }
}

/// Emits one line past the client's bounded-read cap (the
/// `--corrupt-after-init` probe): the client's read loop must die and latch
/// the hub closed while this process keeps running.
fn write_oversized_line() {
    let mut out = std::io::stdout();
    let line = "a".repeat(17 * 1024 * 1024);
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn main() {
    let options = MockOptions::from_args(&std::env::args().skip(1).collect::<Vec<_>>());
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut answered_any = false;
    let mut pushed = false;
    let mut corrupted = false;
    let mut reader = stdin.lock();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).unwrap_or(0);
        if read == 0 {
            break;
        }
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
        // The reverse-dispatch probes fire once, BEFORE the first response:
        // the client's background read loop must answer them while its own
        // request is still pending (contract 226).
        if !pushed {
            pushed = true;
            if let Some(log) = &options.push_roots_log {
                push_and_log("roots/list", &json!(9001), log, &mut reader);
            }
            if let Some(log) = &options.push_unknown_log {
                push_and_log("client/unknownProbe", &json!(9002), log, &mut reader);
            }
            if let Some(log) = &options.push_roots_string_log {
                push_and_log("roots/list", &json!("shadow-roots-9003"), log, &mut reader);
            }
        }
        // The startup delay fires once before the FIRST response and never
        // again: it models a slow-to-handshake server, not a slow tool
        // (contract 186 probe).
        if !answered_any && let Some(ms) = options.startup_delay_ms {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        answered_any = true;
        // The `--hang-prompts` probe: accept the request, never answer it —
        // MF-3 (batch 4c2) reshaped the probe from drain-then-exit to
        // ALIVE-AND-SILENT: a hung prompts/list on a living server is the
        // real landing-delay shape (an exit closes the transport and fails
        // fast, which exercises nothing). The test's wiring budget fires
        // first; the child is reaped by the client close face.
        if options.hang_prompts
            && request.get("method").and_then(Value::as_str) == Some("prompts/list")
        {
            std::thread::sleep(std::time::Duration::from_mins(5));
            break;
        }
        let response = handle(&request, &options);
        let mut out = stdout.lock();
        if options.prefix != Prefix::None {
            let _ = writeln!(out, "{}", options.prefix.line(&id));
        }
        let _ = writeln!(out, "{response}");
        drop(out);
        // The `--corrupt-after-init` probe fires once, AFTER the first
        // response: the handshake succeeds, then the read loop dies on the
        // oversized line while this child stays alive reading stdin.
        if options.corrupt_after_init && answered_any && !corrupted {
            corrupted = true;
            write_oversized_line();
        }
    }
}
