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
    if let Some(key) = resolve_provider_key(config, &provider_name)? {
        cfg.api_key = Some(key);
    }
    Ok(Arc::new(DeepSeekProvider::new(cfg)))
}

/// Resolves a provider key through config → env → auth file → keyring.
///
/// Returns `None` when no source holds a key (the provider then fails at
/// request time), and `Err` when a configured source is misconfigured so the
/// problem surfaces at startup instead of as a confusing per-request auth
/// error.
fn resolve_provider_key(
    config: Option<&shadow_config::Config>,
    provider_name: &str,
) -> Result<Option<shadow_provider::credential::Secret>, String> {
    if let Some(key) = config.and_then(|c| c.api_key(provider_name)) {
        return Ok(Some(shadow_provider::credential::Secret::new(key)));
    }
    match config.map(|c| c.credential_source(provider_name)) {
        Some(CredentialSource::File(path)) => {
            let secret = shadow_provider::credential::AuthFileStore::new(path.clone())
                .get("api-key")
                .map_err(|e| format!("auth file {path} unreadable: {e}"))?;
            Ok(secret)
        }
        Some(CredentialSource::Keyring(_name)) => match resolve_from_env() {
            Some(key) => Ok(Some(key)),
            None => Err(
                "credential source `keyring` requires a build with the `keyring` feature; \
                 set an env var or `auth_file` instead"
                    .to_owned(),
            ),
        },
        Some(
            CredentialSource::None | CredentialSource::Inline(_) | CredentialSource::EnvVar(_),
        )
        | None => Ok(resolve_from_env()),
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

/// Seeds the agent conversation from a resumed session's user prompts and
/// returns the highest turn number already in the session, so the resumed turn
/// continues with a unique id (`run_turn` increments before formatting).
fn seed_from_session(agent: &mut AgentLoop, session_id: &str) -> Result<usize, String> {
    let store = session_store();
    let loaded = store.resume(session_id).map_err(|e| e.to_string())?;
    let mut last_turn = 0usize;
    for event in &loaded.events {
        if let EventKind::UserPrompt { text } = &event.kind
            && let Err(e) = agent.inject(text)
        {
            crate::err_out(format!(
                "shadow: warning: skipping stored prompt that fails to inject: {e}"
            ));
        }
        last_turn = last_turn.max(turn_number(&event.turn_id));
    }
    Ok(last_turn)
}

/// Parses the numeric suffix of a `turn-<n>` id.
fn turn_number(turn_id: &str) -> usize {
    turn_id
        .strip_prefix("turn-")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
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
/// Builds the tool context with the shared permission gate and sandbox
/// boundary attached (contract 032: every entry point gates state-changing
/// tools the same way, with the `--no-approve` override applied at model
/// construction and tool execution routed through the configured sandbox).
/// This is the one CLI assembly factory — `run` and `rpc` both route
/// through it so the two entry points cannot drift.
pub(crate) fn gated_context(
    cwd: std::path::PathBuf,
    no_approve: bool,
    sandbox: Option<Arc<dyn shadow_core::tools::SandboxGate>>,
) -> ToolContext {
    let mut context = ToolContext::new(cwd, std::env::temp_dir());
    context.permission = Some(Arc::new(shadow_core::PolicyGate::new(
        crate::permission_model(no_approve),
    )));
    context.sandbox = sandbox;
    context
}

/// Resolves the sandbox gate for a run: `Ok(None)` = no sandbox configured,
/// `Ok(Some)` = initialized gate, `Err` = init failure that must exit
/// explicitly (contract 032: never silently degrade to an unsafe mode).
async fn sandbox_or_exit(
    config: Option<&shadow_config::Config>,
) -> Result<Option<Arc<dyn shadow_core::tools::SandboxGate>>, ExitCode> {
    match crate::sandbox_gate(config).await {
        Ok(sandbox) => Ok(sandbox),
        Err(e) => {
            err_out(format!("shadow: {e}"));
            Err(ExitCode::from(2))
        }
    }
}

/// Resolves the session id for a run: resume an existing session or create
/// a fresh one. Persistence is best-effort — a read-only cwd downgrades to
/// running without persistence instead of failing the turn.
fn resolve_session(
    store: &shadow_rollout::SessionStore,
    agent: &mut AgentLoop,
    provider_model: &str,
    resume: Option<&String>,
    persisted: &mut bool,
) -> Option<String> {
    match resume {
        Some(id) => match seed_from_session(agent, id) {
            Ok(last_turn) => {
                agent.set_turn_counter(last_turn);
                Some(id.clone())
            }
            Err(e) => {
                err_out(format!("shadow: resume failed: {e}"));
                None
            }
        },
        None => match store.create(provider_model) {
            Ok(id) => Some(id),
            Err(e) => {
                *persisted = false;
                err_out(format!(
                    "shadow: warning: session create failed (running without persistence): {e}"
                ));
                None
            }
        },
    }
}

pub async fn run(
    prompt: String,
    json: bool,
    fixture: Option<String>,
    resume: Option<String>,
    no_approve: bool,
) -> ExitCode {
    let config = shadow_config::ConfigLoader::system()
        .with_project_dir(std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")))
        .load()
        .ok();
    let provider = match build_provider(fixture.as_deref(), config.as_ref()) {
        Ok(provider) => provider,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let registry = Arc::new(builtin_registry());
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let sandbox = match sandbox_or_exit(config.as_ref()).await {
        Ok(sandbox) => sandbox,
        Err(code) => return code,
    };
    let context = Arc::new(gated_context(cwd, no_approve, sandbox));
    let mut agent = AgentLoop::new(Arc::clone(&provider), registry, context);
    let store = session_store();
    let mut persisted = true;
    let session_id = resolve_session(
        &store,
        &mut agent,
        provider.model(),
        resume.as_ref(),
        &mut persisted,
    );
    // A failed --resume exits after the diagnostic; a failed create only
    // downgrades persistence (the turn still runs).
    if resume.is_some() && session_id.is_none() {
        return ExitCode::from(1);
    }
    if let Err(e) = agent.inject(&prompt) {
        err_out(format!("shadow: {e}"));
        return ExitCode::from(2);
    }
    // Record the prompt in the session so a later --resume can restore it and
    // the audit projection includes the user's input.
    if let Some(sid) = &session_id
        && let Err(e) = store.append(sid, &agent.user_prompt_event(&prompt))
    {
        persisted = false;
        err_out(format!("shadow: warning: failed to persist prompt: {e}"));
    }
    let events = match agent.run_turn().await {
        Ok(events) => events,
        Err(e) => {
            if json {
                let report = serde_json::json!({
                    "ok": false,
                    "session_id": session_id,
                    "error": e.to_string(),
                });
                out(serde_json::to_string(&report).expect("report serializes"));
                return ExitCode::from(1);
            }
            err_out(format!("shadow: {e}"));
            return ExitCode::from(1);
        }
    };
    // Persist the produced events to the session (append-only, one pass so a
    // long session is not re-scanned once per event).
    if let Some(sid) = &session_id
        && let Err(e) = store.append_batch(sid, &events)
    {
        persisted = false;
        err_out(format!("shadow: warning: failed to persist events: {e}"));
    }
    if json {
        let text = assistant_text(&events);
        let report = serde_json::json!({
            "ok": true,
            "session_id": session_id,
            "persisted": persisted,
            "text": text,
            "events": events
        });
        out(serde_json::to_string(&report).expect("report serializes"));
    } else {
        let text = assistant_text(&events);
        if !text.is_empty() {
            out(text);
        }
        let session_label = match session_id.as_deref() {
            Some(id) => format!("session {id}"),
            None => "no session".to_owned(),
        };
        err_out(format!(
            "shadow: turn completed ({session_label}, {} events)",
            events.len()
        ));
    }
    ExitCode::SUCCESS
}
