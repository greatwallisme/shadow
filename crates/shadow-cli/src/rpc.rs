//! Programmatic JSON-RPC 2.0 over stdio (contract 009): `shadow rpc`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use serde_json::{Value, json};
use shadow_core::agent::AgentLoop;
use shadow_core::tooling::builtin_registry;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::out;

/// Serves JSON-RPC 2.0 requests line-by-line from stdin until EOF.
pub async fn run(no_approve: bool) -> ExitCode {
    let config = shadow_config::ConfigLoader::system()
        .with_project_dir(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
        .load()
        .ok();
    let provider = match crate::run::build_provider(None, config.as_ref()) {
        Ok(provider) => provider,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let registry = Arc::new(builtin_registry());
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // Same permission gate and sandbox routing as `run` (contract 032: one
    // shared pipeline): the shared factory in `run` assembles the context
    // so this entry point cannot drift from `run`. Sandbox init failure
    // surfaces explicitly.
    let sandbox = match crate::sandbox_gate(config.as_ref()).await {
        Ok(sandbox) => sandbox,
        Err(e) => {
            crate::err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    let context = Arc::new(crate::run::gated_context(cwd, no_approve, mode, sandbox));
    let mut agent = AgentLoop::new(provider, registry, context);

    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let response = handle(&mut agent, &line).await;
        out(response);
    }
    ExitCode::SUCCESS
}

/// Handles one request line, always producing a well-formed JSON-RPC response.
async fn handle(agent: &mut AgentLoop, line: &str) -> String {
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
            if agent.is_cancelled() {
                // Protocol (docs/protocol/protocol.md): inject after cancel is
                // rejected until reset — the same semantics the SDK harness
                // implements, so both transports of the shared wire contract
                // behave identically.
                Err("cannot inject after cancel; call reset first".to_owned())
            } else {
                agent
                    .inject(message)
                    .map(|()| json!({ "ok": true }))
                    .map_err(|e| e.to_string())
            }
        }
        "agent.run" => {
            if agent.is_cancelled() {
                // A pre-cancelled run must not drive the provider: return the
                // interrupt marker per the protocol, not a -32000 error.
                Ok(json!({
                    "ok": true,
                    "events": [interrupt_event()],
                }))
            } else {
                match agent.run_turn().await {
                    Ok(events) => Ok(json!({ "ok": true, "events": events })),
                    Err(shadow_core::agent::LoopError::Cancelled) => {
                        Ok(json!({ "ok": false, "interrupted": true }))
                    }
                    Err(e) => Err(e.to_string()),
                }
            }
        }
        "agent.cancel" => {
            agent.cancel();
            Ok(json!({ "ok": true }))
        }
        "agent.reset" => {
            agent.reset();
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

/// The interrupt-marker event reported for a run after cancel (protocol.md).
fn interrupt_event() -> Value {
    json!({
        "turn_id": "interrupt",
        "kind": "error",
        "error": { "kind": "interrupted", "message": "turn cancelled by user" },
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::handle;
    use shadow_core::agent::{AgentLoop, ScriptedProvider};
    use shadow_core::tooling::builtin_registry;
    use shadow_core::tools::ToolContext;
    use shadow_provider::Provider;

    fn agent() -> AgentLoop {
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("rpc", Vec::new()));
        AgentLoop::new(provider, registry, context)
    }

    #[test]
    fn test_invalid_rpc_payload() {
        // Malformed JSON yields an error response, not a crash.
        let mut agent = agent();
        let response = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(handle(&mut agent, "{not json"));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["error"]["code"], -32700);
    }

    #[test]
    fn test_rpc_ping() {
        let mut agent = agent();
        let response = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(handle(
                &mut agent,
                r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            ));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["id"], 1);
        assert_eq!(value["result"]["ok"], true);
    }

    #[test]
    fn test_rpc_unknown_method() {
        let mut agent = agent();
        let response = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds")
            .block_on(handle(
                &mut agent,
                r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#,
            ));
        let value: serde_json::Value = serde_json::from_str(&response).expect("response is JSON");
        assert_eq!(value["error"]["code"], -32000);
    }

    #[tokio::test]
    async fn test_rpc_post_cancel_semantics_match_protocol() {
        // After agent.cancel: run returns the interrupt marker without
        // driving the provider, and inject is rejected until reset
        // (protocol.md / cases.jsonl `inject-after-cancel-rejected`).
        let mut agent = agent();
        let cancel = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":1,"method":"agent.cancel"}"#,
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&cancel).expect("cancel response is JSON");
        assert_eq!(value["result"]["ok"], true);
        let run = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":2,"method":"agent.run"}"#,
        )
        .await;
        let value: serde_json::Value = serde_json::from_str(&run).expect("run response is JSON");
        assert_eq!(
            value["result"]["ok"], true,
            "a pre-cancelled run is ok:true with the interrupt marker: {value}"
        );
        assert_eq!(value["result"]["events"][0]["error"]["kind"], "interrupted");
        let inject = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":3,"method":"agent.inject","params":{"message":"hi"}}"#,
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&inject).expect("inject response is JSON");
        assert_eq!(
            value["error"]["code"], -32000,
            "inject after cancel is rejected: {value}"
        );
        assert!(
            value["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("cannot inject after cancel")),
            "names the protocol message: {value}"
        );
        let reset = handle(
            &mut agent,
            r#"{"jsonrpc":"2.0","id":4,"method":"agent.reset"}"#,
        )
        .await;
        let value: serde_json::Value =
            serde_json::from_str(&reset).expect("reset response is JSON");
        assert_eq!(value["result"]["ok"], true);
    }
}
