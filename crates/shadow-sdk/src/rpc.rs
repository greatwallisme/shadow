//! JSON-RPC 2.0 protocol handler over stdio (contract 022 Track B).
//!
//! The wire contract is shared with `shadow rpc` (contract 009) and documented
//! in `docs/protocol/protocol.md`. Events stream back inside the `agent.run`
//! result as the typed `shadow_protocol::Event` sequence.

use serde_json::{Value, json};

use crate::harness::{AgentHarness, SdkError};

/// Handles one JSON-RPC request line, always producing a well-formed response.
///
/// # Errors
///
/// The function never errors: malformed input yields a `-32700` parse error
/// response and unknown methods yield a `-32000` error, so the process stays
/// alive for the next request.
pub async fn handle_rpc(harness: &mut AgentHarness, line: &str) -> String {
    let parsed: Result<Value, serde_json::Error> = serde_json::from_str(line);
    let (id, method, params) = match parsed {
        Ok(value) => (
            value.get("id").cloned(),
            value
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            value.get("params").cloned().unwrap_or(Value::Null),
        ),
        Err(_) => (None, String::new(), Value::Null),
    };

    if method.is_empty() {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32700, "message": "parse error" }
        })
        .to_string();
    }

    let outcome: Result<Value, String> = match method.as_str() {
        "ping" => Ok(json!({ "ok": true })),
        "agent.inject" => {
            let message = params.get("message").and_then(Value::as_str).unwrap_or("");
            harness
                .inject(message)
                .map(|()| json!({ "ok": true }))
                .map_err(|e| e.to_string())
        }
        "agent.run" => match harness.start().await {
            Ok(events) => Ok(json!({ "ok": true, "events": events })),
            Err(SdkError::Interrupted) => Ok(json!({ "ok": false, "interrupted": true })),
            Err(e) => Err(e.to_string()),
        },
        "agent.cancel" => {
            harness.cancel();
            Ok(json!({ "ok": true }))
        }
        "agent.reset" => {
            harness.reset();
            Ok(json!({ "ok": true }))
        }
        other => Err(format!("unknown method: {other}")),
    };

    match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
        Err(message) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32000, "message": message }
        })
        .to_string(),
    }
}
