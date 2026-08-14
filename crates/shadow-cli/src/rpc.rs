//! Programmatic JSON-RPC 2.0 over stdio (contract 009): `shadow rpc`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use serde_json::{Value, json};
use shadow_core::agent::AgentLoop;
use shadow_core::tooling::builtin_registry;
use shadow_core::tools::ToolContext;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::out;

/// Serves JSON-RPC 2.0 requests line-by-line from stdin until EOF.
pub async fn run() -> ExitCode {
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
    let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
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
            agent
                .inject(message)
                .map(|()| json!({ "ok": true }))
                .map_err(|e| e.to_string())
        }
        "agent.run" => match agent.run_turn().await {
            Ok(events) => Ok(json!({ "ok": true, "events": events })),
            Err(e) => Err(e.to_string()),
        },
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
}
