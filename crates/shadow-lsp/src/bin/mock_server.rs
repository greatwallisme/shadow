//! `shadow-lsp-mock`: a JSON-script-driven mock LSP server for integration
//! tests (contract 202/203/204 测试基建). Usage: `shadow-lsp-mock <script.json>`.
//!
//! Script face (all keys optional unless noted):
//!
//! ```json
//! {
//!   "log": "/tmp/methods.log",              // every received method, one per line
//!   "initialize_result": {"capabilities": {}},
//!   "echo_initialize_params": true,          // initialize result = {"params": <received>}
//!   "silent": false,                         // never respond to anything (timeout tests)
//!   "exit_after_initialized": 1,             // exit with this code on `initialized`
//!   "exit_delay_ms": 300,                    // sleep before exiting on `exit`, then log `graceful_exit`
//!   "exit_after_response": "textDocument/definition",  // exit(0) right after this rule's reply
//!   "respond_shutdown": true,                // false = hang on `shutdown` (force-kill tests)
//!   "request_rules": [                       // matched in order; first applicable wins
//!     {"method": "textDocument/definition", "times_error": {"code": -32801, "count": 2}},
//!     {"method": "textDocument/hover", "result": {"contents": "doc"}, "delay_ms": 100},
//!     {"method": "*", "echo": true}          // echo: result = {"method":..,"params":..}
//!   ],
//!   "push": [                                // server-pushed notifications
//!     {"after": "initialized", "delay_ms": 30,
//!      "notification": {"method": "textDocument/publishDiagnostics", "params": {}}}
//!   ],
//!   "client_requests": [                     // server→client requests (203 configuration)
//!     {"after": "initialized",
//!      "request": {"method": "workspace/configuration", "params": {"items": []}},
//!      "response_log": "/tmp/resp.json"}
//!   ]
//! }
//! ```
//!
//! `after` (review rounds E5/E7) fires the entry when the NAMED moment
//! arrives: `"initialized"` gates the handshake completion; any client→server
//! method in [`TRIGGERABLE_METHODS`] gates on that method's receipt
//! (`"textDocument/didSave"` = deterministic push-after-edit). An `after`
//! outside that vocabulary can never fire — the mock refuses the script at
//! startup instead of failing the test with a misleading timeout.

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Deserialize;
use serde_json::Value;
use shadow_lsp::{FrameDecoder, encode_frame};

/// The id base for server-to-client requests (client ids count from 1, so a
/// high base cannot collide).
const CLIENT_REQUEST_ID_BASE: u64 = 900_000;

/// The handshake-completion trigger (`after` special value).
const TRIGGER_INITIALIZED: &str = "initialized";

/// The trigger vocabulary (review round E7): every client→server method the
/// shadow client can actually send, so an `after` value outside this set is
/// a script bug that could never fire — refused at startup, not silently.
/// Built from the protocol constants (the single method-name source).
const TRIGGERABLE_METHODS: &[&str] = &[
    shadow_lsp::protocol::NOTIFICATION_INITIALIZED,
    // NOTIFICATION_EXIT is deliberately absent (review round #17): the
    // `exit` dispatch arm kills the connection before any trigger could
    // fire, so an `after: "exit"` script can never trigger — it must be
    // refused at startup (the E7 forbidden silent-failure shape), not
    // accepted into the vocabulary.
    shadow_lsp::protocol::NOTIFICATION_DID_OPEN,
    shadow_lsp::protocol::NOTIFICATION_DID_CHANGE,
    shadow_lsp::protocol::NOTIFICATION_DID_SAVE,
    shadow_lsp::protocol::NOTIFICATION_DID_CLOSE,
    shadow_lsp::protocol::NOTIFICATION_DID_CHANGE_CONFIGURATION,
    shadow_lsp::protocol::METHOD_DEFINITION,
    shadow_lsp::protocol::METHOD_REFERENCES,
    shadow_lsp::protocol::METHOD_HOVER,
    shadow_lsp::protocol::METHOD_DOCUMENT_SYMBOL,
    shadow_lsp::protocol::METHOD_WORKSPACE_SYMBOL,
    shadow_lsp::protocol::METHOD_IMPLEMENTATION,
    shadow_lsp::protocol::METHOD_PREPARE_CALL_HIERARCHY,
    shadow_lsp::protocol::METHOD_INCOMING_CALLS,
    shadow_lsp::protocol::METHOD_OUTGOING_CALLS,
];

#[derive(Debug, Deserialize)]
struct Script {
    #[serde(default)]
    log: Option<String>,
    #[serde(default)]
    initialize_result: Option<Value>,
    #[serde(default)]
    echo_initialize_params: bool,
    #[serde(default)]
    silent: bool,
    #[serde(default)]
    exit_after_initialized: Option<i32>,
    #[serde(default)]
    exit_delay_ms: Option<u64>,
    #[serde(default)]
    exit_after_response: Option<String>,
    #[serde(default)]
    exit_after_notification: Option<ExitAfterNotification>,
    #[serde(default = "default_respond_shutdown")]
    respond_shutdown: bool,
    #[serde(default)]
    request_rules: Vec<Rule>,
    #[serde(default)]
    push: Vec<Push>,
    #[serde(default)]
    client_requests: Vec<ClientRequest>,
}

const fn default_respond_shutdown() -> bool {
    true
}

#[derive(Debug, Deserialize)]
struct Rule {
    method: String,
    #[serde(default)]
    echo: bool,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    times_error: Option<TimesError>,
    #[serde(default)]
    delay_ms: u64,
}

#[derive(Debug, Deserialize)]
struct TimesError {
    code: i64,
    count: usize,
    #[serde(default)]
    message: Option<String>,
}

/// Crash trigger: exit with `code` right after a named NOTIFICATION arrives
/// (e.g. `textDocument/didOpen`), so the client's write already landed and
/// the death reads as a genuine mid-session crash.
#[derive(Debug, Deserialize)]
struct ExitAfterNotification {
    method: String,
    code: i32,
}

#[derive(Debug, Deserialize)]
struct Push {
    after: String,
    #[serde(default)]
    delay_ms: u64,
    notification: Value,
}

#[derive(Debug, Deserialize)]
struct ClientRequest {
    after: String,
    request: Value,
    response_log: String,
}

/// Locks a std mutex, recovering from poisoning.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The mock's mutable session state: rule error budgets, the response-log
/// registry for server→client requests, and the method log file.
struct MockState {
    rule_budgets: Vec<usize>,
    client_request_logs: HashMap<u64, String>,
    log: Option<std::fs::File>,
}

type SharedStdout = Arc<Mutex<std::io::Stdout>>;

fn write_frame(stdout: &SharedStdout, value: &Value) {
    let Ok(body) = serde_json::to_vec(value) else {
        return;
    };
    let frame = encode_frame(&body);
    let mut out = lock(stdout);
    let _ = out.write_all(&frame);
    let _ = out.flush();
}

/// Reports a startup failure on stderr and exits with `code` (the mock's own
/// stderr is drained-and-discarded by the client under test, so this only
/// shows when the mock is run by hand).
fn fail(code: i32, message: &str) -> ! {
    let _ = std::io::stderr().write_all(message.as_bytes());
    let _ = std::io::stderr().write_all(b"\n");
    std::process::exit(code);
}

/// Refuses a script whose `after` trigger can never fire (review round E7
/// fail-fast): the mock is a test facility, so a typo there must surface at
/// startup instead of as a misleading receive-timeout in the test.
fn validate_triggers(script: &Script) {
    let triggerable =
        |after: &str| after == TRIGGER_INITIALIZED || TRIGGERABLE_METHODS.contains(&after);
    for push in &script.push {
        if !triggerable(&push.after) {
            fail(
                65,
                &format!(
                    "script `push.after` is never triggerable: `{}` (vocabulary: `initialized` \
                     or one of the client-sent LSP methods)",
                    push.after
                ),
            );
        }
    }
    for request in &script.client_requests {
        if !triggerable(&request.after) {
            fail(
                65,
                &format!(
                    "script `client_requests.after` is never triggerable: `{}` (vocabulary: \
                     `initialized` or one of the client-sent LSP methods)",
                    request.after
                ),
            );
        }
    }
}

fn result_reply(id: &Value, result: &Value) -> Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_reply(id: &Value, code: i64, message: &str) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message}
    })
}

fn main() {
    let mut args = std::env::args();
    let program = args.next().unwrap_or_else(|| "shadow-lsp-mock".to_owned());
    let Some(script_path) = args.next() else {
        fail(64, &format!("usage: {program} <script.json>"));
    };
    let script_text = match std::fs::read_to_string(&script_path) {
        Ok(text) => text,
        Err(error) => fail(66, &format!("cannot read script {script_path}: {error}")),
    };
    let script: Script = match serde_json::from_str(&script_text) {
        Ok(script) => script,
        Err(error) => fail(65, &format!("cannot parse script {script_path}: {error}")),
    };
    run(&script);
}

fn run(script: &Script) {
    validate_triggers(script);
    let stdout: SharedStdout = Arc::new(Mutex::new(std::io::stdout()));
    // Append: a restarted server logs into the SAME file as its previous
    // incarnation (the crash-restart tests count across instances).
    let log = script.log.as_ref().and_then(|path| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .ok()
    });
    let mut state = MockState {
        rule_budgets: script
            .request_rules
            .iter()
            .map(|rule| rule.times_error.as_ref().map_or(0, |times| times.count))
            .collect(),
        client_request_logs: HashMap::new(),
        log,
    };

    let mut decoder = FrameDecoder::new();
    let mut chunk = [0_u8; 8192];
    let mut stdin = std::io::stdin();
    loop {
        let Ok(read) = stdin.read(&mut chunk) else {
            std::process::exit(1);
        };
        if read == 0 {
            std::process::exit(0);
        }
        decoder.feed(&chunk[..read]);
        loop {
            let frame = match decoder.next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(_) => std::process::exit(1),
            };
            let Ok(message) = serde_json::from_slice::<Value>(&frame) else {
                continue;
            };
            let method = message.get("method").and_then(Value::as_str);
            let id = message.get("id").filter(|id| !id.is_null()).cloned();
            match (method, id) {
                (None, Some(id)) => {
                    // A response to one of OUR server→client requests.
                    if let Some(numeric) = id.as_u64()
                        && let Some(path) = state.client_request_logs.remove(&numeric)
                    {
                        let _ = std::fs::write(path, &frame);
                    }
                }
                (Some(method), id) => {
                    if let Some(log) = state.log.as_mut() {
                        let _ = log.write_all(method.as_bytes());
                        let _ = log.write_all(b"\n");
                        let _ = log.flush();
                    }
                    if dispatch_method(script, &stdout, method, id, &message, &mut state) {
                        return;
                    }
                }
                (None, None) => {}
            }
        }
    }
}

/// Handles one method-carrying message. Returns `true` when the mock should
/// exit (the `exit` notification path; `exit_after_initialized` exits
/// directly with its own code).
fn dispatch_method(
    script: &Script,
    stdout: &SharedStdout,
    method: &str,
    id: Option<Value>,
    message: &Value,
    state: &mut MockState,
) -> bool {
    if method == "exit" {
        // Optional bookkeeping window: a server sleeping here must only
        // die if the client kills it — the sentinel line proves a
        // natural exit landed (the stop-grace contract).
        if let Some(delay) = script.exit_delay_ms {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            if let Some(log) = state.log.as_mut() {
                let _ = log.write_all(b"graceful_exit\n");
                let _ = log.flush();
            }
        }
        return true;
    }
    // Method-gated triggers fire on EVERY matching arrival (review rounds
    // E5/E7): `initialized` gates the handshake moment, any client→server
    // method gates on its own receipt — a deterministic push-after-edit
    // replaces the wall-clock delay scripts.
    fire_triggers(script, stdout, method, &mut state.client_request_logs);
    if method == "initialized"
        && let Some(code) = script.exit_after_initialized
    {
        std::process::exit(code);
    }
    let Some(id) = id else {
        // A plain notification (didOpen/didChange/...): logged only — and
        // the scripted crash trigger fires right after it lands.
        if let Some(trigger) = &script.exit_after_notification
            && trigger.method == method
        {
            std::process::exit(trigger.code);
        }
        return false;
    };
    if script.silent {
        return false;
    }
    if method == "initialize" {
        let result = if script.echo_initialize_params {
            serde_json::json!({"params": message.get("params").cloned().unwrap_or(Value::Null)})
        } else {
            script
                .initialize_result
                .clone()
                .unwrap_or_else(|| serde_json::json!({"capabilities": {}}))
        };
        write_frame(stdout, &result_reply(&id, &result));
        return false;
    }
    if method == "shutdown" {
        if script.respond_shutdown {
            write_frame(stdout, &result_reply(&id, &Value::Null));
        }
        return false;
    }
    respond_by_rules(
        script,
        stdout,
        method,
        id,
        message.get("params").unwrap_or(&Value::Null),
        &mut state.rule_budgets,
    );
    false
}

/// Fires `push` notifications and server→client `client_requests` whose
/// `after` names `method` (the handshake-completion trigger is the
/// `"initialized"` special value; everything else is the client→server
/// method's own receipt — review rounds E5/E7).
fn fire_triggers(
    script: &Script,
    stdout: &SharedStdout,
    method: &str,
    client_request_logs: &mut HashMap<u64, String>,
) {
    for push in &script.push {
        if push.after != method {
            continue;
        }
        let notification = push.notification.clone();
        let delay = push.delay_ms;
        let stdout = Arc::clone(stdout);
        std::thread::spawn(move || {
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            write_frame(&stdout, &notification);
        });
    }
    for (index, client_request) in script.client_requests.iter().enumerate() {
        if client_request.after != method {
            continue;
        }
        let id = CLIENT_REQUEST_ID_BASE + index as u64;
        let mut request = client_request.request.clone();
        request["jsonrpc"] = Value::String("2.0".to_owned());
        request["id"] = Value::from(id);
        client_request_logs.insert(id, client_request.response_log.clone());
        write_frame(stdout, &request);
    }
}

/// Resolves a request against the rule table (first applicable rule wins;
/// an exhausted `times_error` budget falls through to the next rule). The
/// default with no matching rule is an echo reply.
fn respond_by_rules(
    script: &Script,
    stdout: &SharedStdout,
    method: &str,
    id: Value,
    params: &Value,
    rule_budgets: &mut [usize],
) {
    for (index, rule) in script.request_rules.iter().enumerate() {
        if rule.method != "*" && rule.method != method {
            continue;
        }
        if let Some(times) = rule.times_error.as_ref() {
            let Some(budget) = rule_budgets.get_mut(index) else {
                continue;
            };
            if *budget == 0 {
                // Budget exhausted: the documented semantics fall through
                // to the NEXT rule (the exhausted rule's own result would
                // serve a Null masquerading as success — review round E3).
                continue;
            }
            *budget -= 1;
            let message = times.message.as_deref().unwrap_or("content modified");
            write_frame(stdout, &error_reply(&id, times.code, message));
            return;
        }
        // The echo carries the REAL received params (review round E6: the
        // former fixed `Null` contradicted the head-comment's echo promise
        // and zeroed the process-level parameter assertions).
        let result = if rule.echo {
            serde_json::json!({"method": method, "params": params})
        } else {
            rule.result.clone().unwrap_or(Value::Null)
        };
        if rule.delay_ms > 0 {
            let stdout = Arc::clone(stdout);
            let delay = rule.delay_ms;
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(delay));
                write_frame(&stdout, &result_reply(&id, &result));
            });
        } else {
            write_frame(stdout, &result_reply(&id, &result));
            if script.exit_after_response.as_deref() == Some(method) {
                // Answer-then-exit: the reply frame is in the pipe when the
                // process vanishes (the client must still deliver it).
                std::process::exit(0);
            }
        }
        return;
    }
    // Default: echo the method and params so tests can assert the request
    // mapping end to end.
    write_frame(
        stdout,
        &result_reply(
            &id,
            &serde_json::json!({"method": method, "params": params}),
        ),
    );
}
