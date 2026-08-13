//! One-shot headless mode (contract 009): `shadow run "<prompt>" [--json]`.

use std::process::ExitCode;
use std::sync::Arc;

use serde::Deserialize;
use shadow_config::CredentialSource;
use shadow_core::agent::{AgentLoop, ScriptedProvider};
use shadow_core::tooling::builtin_registry;
use shadow_core::tools::ToolContext;
use shadow_protocol::{Event, EventKind};
use shadow_provider::credential::SecretStore;
use shadow_provider::deepseek::{DeepSeekConfig, DeepSeekProvider};
use shadow_provider::{Provider, ProviderChunk};

use crate::{err_out, out};

/// A chunk recorded in a transcript fixture.
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum FixtureChunk {
    Text {
        text: String,
    },
    ToolCall {
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
}

impl From<FixtureChunk> for ProviderChunk {
    fn from(chunk: FixtureChunk) -> Self {
        match chunk {
            FixtureChunk::Text { text } => ProviderChunk::Text { text },
            FixtureChunk::ToolCall {
                call_id,
                tool_name,
                arguments,
            } => ProviderChunk::ToolCall {
                call_id,
                tool_name,
                arguments,
            },
        }
    }
}

/// Loads a transcript fixture: a JSON array of turns, each an array of chunks.
fn load_fixture(path: &str) -> Result<Vec<Vec<ProviderChunk>>, String> {
    let data = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let turns: Vec<Vec<FixtureChunk>> = serde_json::from_str(&data).map_err(|e| e.to_string())?;
    Ok(turns
        .into_iter()
        .map(|turn| turn.into_iter().map(Into::into).collect())
        .collect())
}

/// Builds the provider: a scripted fixture, or a config-driven DeepSeek client.
pub(crate) fn build_provider(
    fixture: Option<&str>,
    config: Option<&shadow_config::Config>,
) -> Result<Arc<dyn Provider>, String> {
    if let Some(path) = fixture {
        let turns = load_fixture(path)?;
        return Ok(Arc::new(ScriptedProvider::new("fixture", turns)));
    }
    let provider_name = config
        .and_then(shadow_config::Config::default_provider)
        .unwrap_or("deepseek")
        .to_owned();
    if provider_name != "deepseek" {
        return Err(format!(
            "provider `{provider_name}` is not supported in this build (only `deepseek`)"
        ));
    }
    let model = config
        .and_then(|c| c.provider_model(&provider_name))
        .unwrap_or("deepseek-v4-flash")
        .to_owned();
    let mut cfg = DeepSeekConfig::new(model);
    if let Some(key) = resolve_provider_key(config, &provider_name) {
        cfg.api_key = Some(key);
    }
    Ok(Arc::new(DeepSeekProvider::new(cfg)))
}

/// Resolves a provider key through config → env → auth file → keyring.
fn resolve_provider_key(
    config: Option<&shadow_config::Config>,
    provider_name: &str,
) -> Option<shadow_provider::credential::Secret> {
    if let Some(key) = config.and_then(|c| c.api_key(provider_name)) {
        return Some(shadow_provider::credential::Secret::new(key));
    }
    match config.map(|c| c.credential_source(provider_name)) {
        Some(CredentialSource::File(path)) => shadow_provider::credential::AuthFileStore::new(path)
            .get("api-key")
            .ok()
            .flatten(),
        Some(CredentialSource::Keyring(_name)) => {
            // OS keyring storage requires the `keyring` feature; without it the
            // resolver falls through to the environment so a configured env var
            // still works.
            resolve_from_env()
        }
        Some(
            CredentialSource::None | CredentialSource::Inline(_) | CredentialSource::EnvVar(_),
        )
        | None => resolve_from_env(),
    }
}

/// Falls back to the documented env → auth-file chain.
fn resolve_from_env() -> Option<shadow_provider::credential::Secret> {
    let resolver = shadow_provider::credential::CredentialResolver::new("DEEPSEEK_API_KEY", None);
    resolver.resolve().ok()
}

/// The `<project>/.shadow` session store.
fn session_store() -> shadow_rollout::SessionStore {
    let root = std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join(".shadow");
    shadow_rollout::SessionStore::new(root)
}

/// Seeds the agent conversation from a resumed session's user prompts.
fn seed_from_session(agent: &mut AgentLoop, session_id: &str) -> Result<String, String> {
    let store = session_store();
    let loaded = store.resume(session_id).map_err(|e| e.to_string())?;
    for event in &loaded.events {
        if let EventKind::UserPrompt { text } = &event.kind {
            let _ = agent.inject(text);
        }
    }
    Ok(session_id.to_owned())
}

/// Assembles the assistant text from the event stream.
fn assistant_text(events: &[Event]) -> String {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::TextDelta { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// Runs one prompt.
pub async fn run(
    prompt: String,
    json: bool,
    fixture: Option<String>,
    resume: Option<String>,
) -> ExitCode {
    let config = shadow_config::ConfigLoader::system().load().ok();
    let provider = match build_provider(fixture.as_deref(), config.as_ref()) {
        Ok(provider) => provider,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let registry = Arc::new(builtin_registry());
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let context = Arc::new(ToolContext::new(cwd, std::env::temp_dir()));
    let mut agent = AgentLoop::new(Arc::clone(&provider), registry, context);
    let store = session_store();
    let session_id = match &resume {
        Some(id) => match seed_from_session(&mut agent, id) {
            Ok(id) => id,
            Err(e) => {
                err_out(format!("shadow: resume failed: {e}"));
                return ExitCode::from(1);
            }
        },
        None => match store.create(provider.model()) {
            Ok(id) => id,
            Err(e) => {
                err_out(format!("shadow: session create failed: {e}"));
                return ExitCode::from(2);
            }
        },
    };
    if let Err(e) = agent.inject(&prompt) {
        err_out(format!("shadow: {e}"));
        return ExitCode::from(2);
    }
    let events = match agent.run_turn().await {
        Ok(events) => events,
        Err(e) => {
            if json {
                let report = serde_json::json!({ "ok": false, "session_id": session_id, "error": e.to_string() });
                out(serde_json::to_string(&report).expect("report serializes"));
                return ExitCode::from(1);
            }
            err_out(format!("shadow: {e}"));
            return ExitCode::from(1);
        }
    };
    // Persist the produced events to the session (append-only).
    for event in &events {
        let _ = store.append(&session_id, event);
    }
    if json {
        let text = assistant_text(&events);
        let report = serde_json::json!({
            "ok": true,
            "session_id": session_id,
            "text": text,
            "events": events
        });
        out(serde_json::to_string(&report).expect("report serializes"));
    } else {
        let text = assistant_text(&events);
        if !text.is_empty() {
            out(text);
        }
        err_out(format!(
            "shadow: turn completed (session {session_id}, {} events)",
            events.len()
        ));
    }
    ExitCode::SUCCESS
}
