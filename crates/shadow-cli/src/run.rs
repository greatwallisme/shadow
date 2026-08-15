//! One-shot headless mode (contract 009): `shadow run "<prompt>" [--json]`.

use std::process::ExitCode;
use std::sync::Arc;

use serde::Deserialize;
use shadow_config::CredentialSource;
use shadow_core::agent::{AgentLoop, ScriptedProvider};
use shadow_core::tooling::builtin_registry;
use shadow_core::tools::ToolContext;
use shadow_protocol::{Event, EventKind};
use shadow_provider::anthropic::{AnthropicConfig, AnthropicProvider};
use shadow_provider::credential::{CredentialError, CredentialResolver, Secret};
use shadow_provider::deepseek::{DeepSeekConfig, DeepSeekProvider};
use shadow_provider::openai::{OpenAIProvider, OpenAIProviderConfig};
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

/// Builds the provider: a scripted fixture, or a config-driven adapter
/// dispatched by `provider.default` (contract 037). All three adapters
/// resolve their credential through the single [`CredentialResolver`] chain.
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
    match provider_name.as_str() {
        "deepseek" => {
            let mut cfg = DeepSeekConfig::new(
                config
                    .and_then(|c| c.provider_model("deepseek"))
                    .unwrap_or("deepseek-v4-flash")
                    .to_owned(),
            );
            if let Some(key) = resolve_provider_key(config, "deepseek")? {
                cfg.api_key = Some(key);
            }
            Ok(Arc::new(DeepSeekProvider::new(cfg)))
        }
        "openai" => {
            let mut cfg = OpenAIProviderConfig::new(
                config
                    .and_then(|c| c.provider_model("openai"))
                    .unwrap_or("gpt-4o-mini")
                    .to_owned(),
            );
            if let Some(key) = resolve_provider_key(config, "openai")? {
                cfg.api_key = Some(key);
            }
            Ok(Arc::new(OpenAIProvider::new(cfg)))
        }
        "anthropic" => {
            let mut cfg = AnthropicConfig::new(
                config
                    .and_then(|c| c.provider_model("anthropic"))
                    .unwrap_or("claude-sonnet-5")
                    .to_owned(),
            );
            if let Some(key) = resolve_provider_key(config, "anthropic")? {
                cfg.api_key = Some(key);
            }
            Ok(Arc::new(AnthropicProvider::new(cfg)))
        }
        other => Err(format!("unknown provider `{other}`")),
    }
}

/// Resolves a provider key: config inline/env first, then the documented
/// env → auth file → keyring chain delegated to [`CredentialResolver`].
///
/// Returns `None` when no source holds a key (the provider then fails at
/// request time), and `Err` when a configured source is misconfigured so the
/// problem surfaces at startup instead of as a confusing per-request auth
/// error. The CLI never reimplements the resolution precedence (contract 036).
fn resolve_provider_key(
    config: Option<&shadow_config::Config>,
    provider_name: &str,
) -> Result<Option<Secret>, String> {
    // Inline / env-declared keys are resolved at config load (contract 008).
    if let Some(key) = config.and_then(|c| c.api_key(provider_name)) {
        return Ok(Some(Secret::new(key)));
    }
    let source = config.map(|c| c.credential_source(provider_name));
    let auth_file = match source {
        Some(CredentialSource::File(path)) => Some(std::path::PathBuf::from(path)),
        Some(CredentialSource::Keyring(_)) => {
            // Keyring requires a build with the `keyring` feature; the env
            // fallback keeps the documented behavior.
            let resolver = CredentialResolver::new(provider_env_var(provider_name), None);
            return match resolver.resolve() {
                Ok(secret) => Ok(Some(secret)),
                Err(CredentialError::NotFound { .. }) => Err(
                    "credential source `keyring` requires a build with the `keyring` feature; \
                     set an env var or `auth_file` instead"
                        .to_owned(),
                ),
                Err(e) => Err(format!("credential resolution failed: {e}")),
            };
        }
        _ => None,
    };
    let resolver = CredentialResolver::new(provider_env_var(provider_name), auth_file);
    match resolver.resolve() {
        Ok(secret) => Ok(Some(secret)),
        Err(CredentialError::NotFound { .. }) => Ok(None),
        Err(e) => Err(format!(
            "credential resolution failed for `{provider_name}`: {e}"
        )),
    }
}

/// The conventional `*_API_KEY` environment variable for a provider name.
fn provider_env_var(provider_name: &str) -> String {
    format!("{}_API_KEY", provider_name.to_uppercase())
}

/// The `<project>/.shadow` session store.
fn session_store() -> shadow_rollout::SessionStore {
    let root = std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join(".shadow");
    shadow_rollout::SessionStore::new(root)
}

/// Seeds the agent conversation from a resumed session's full message history
/// (user prompts, assistant text, tool calls and tool results, in JSONL order)
/// so the continuation turn's wire prefix matches the original byte-for-byte
/// and the prompt cache can hit (contract 036). Returns the highest turn
/// number already in the session, so the resumed turn continues with a unique
/// id (`run_turn` increments before formatting).
fn seed_from_session(agent: &mut AgentLoop, session_id: &str) -> Result<usize, String> {
    seed_from_store(agent, session_id, &session_store())
}

/// The store-parameterized seeding path, so tests drive resume against a
/// temp store without touching the process cwd.
fn seed_from_store(
    agent: &mut AgentLoop,
    session_id: &str,
    store: &shadow_rollout::SessionStore,
) -> Result<usize, String> {
    let loaded = store.resume(session_id).map_err(|e| e.to_string())?;
    agent.restore_messages(reconstruct_messages(&loaded.events));
    let last_turn = loaded
        .events
        .iter()
        .map(|event| turn_number(&event.turn_id))
        .max()
        .unwrap_or(0);
    Ok(last_turn)
}

/// Reconstructs the conversation's [`shadow_provider::ChatMessage`] sequence
/// from a session's events, in JSONL order (contract 036).
///
/// Within one turn every phase except the final one carries tool calls, so a
/// run of text deltas followed by tool calls belongs to the same assistant
/// message (the announcement text plus the invocations); a tool result closes
/// that segment and produces the `tool` message. A trailing run of text
/// deltas is the pure-text final phase. The reconstruction therefore
/// reproduces the exact wire messages the original run pushed.
fn reconstruct_messages(events: &[Event]) -> Vec<shadow_provider::ChatMessage> {
    let mut messages = Vec::new();
    let mut assistant_text = String::new();
    let mut tool_calls: Vec<shadow_provider::ToolCall> = Vec::new();
    let mut has_assistant = false;
    let mut has_tools = false;
    for event in events {
        match &event.kind {
            EventKind::UserPrompt { text } => {
                flush_assistant(
                    &mut messages,
                    &mut assistant_text,
                    &mut tool_calls,
                    &mut has_assistant,
                    &mut has_tools,
                );
                messages.push(shadow_provider::ChatMessage::text("user", text));
            }
            EventKind::TextDelta { text, .. } => {
                if !text.is_empty() {
                    assistant_text.push_str(text);
                    has_assistant = true;
                }
            }
            EventKind::ToolCall {
                call_id,
                tool_name,
                arguments,
            } => {
                tool_calls.push(shadow_provider::ToolCall {
                    id: call_id.clone(),
                    r#type: "function".to_owned(),
                    function: shadow_provider::ToolCallFunction {
                        name: tool_name.clone(),
                        arguments: arguments.to_string(),
                    },
                });
                has_tools = true;
            }
            EventKind::ToolResult {
                call_id, reference, ..
            } => {
                flush_assistant(
                    &mut messages,
                    &mut assistant_text,
                    &mut tool_calls,
                    &mut has_assistant,
                    &mut has_tools,
                );
                let text = match reference {
                    shadow_protocol::ToolResultRef::Inline(t) => t.clone(),
                    shadow_protocol::ToolResultRef::Spilled { path } => {
                        format!("[result spilled to {path}]")
                    }
                };
                messages.push(shadow_provider::ChatMessage::tool_result(
                    call_id.clone(),
                    text,
                ));
            }
            _ => {}
        }
    }
    flush_assistant(
        &mut messages,
        &mut assistant_text,
        &mut tool_calls,
        &mut has_assistant,
        &mut has_tools,
    );
    messages
}

/// Emits one pending assistant segment: either an `assistant_tool_calls`
/// message (announcement text plus invocations) or a plain assistant text
/// message, matching how the loop pushed them.
fn flush_assistant(
    messages: &mut Vec<shadow_provider::ChatMessage>,
    assistant_text: &mut String,
    tool_calls: &mut Vec<shadow_provider::ToolCall>,
    has_assistant: &mut bool,
    has_tools: &mut bool,
) {
    if !*has_assistant && !*has_tools {
        return;
    }
    let text = (*has_assistant).then(|| std::mem::take(assistant_text));
    let calls = std::mem::take(tool_calls);
    if *has_tools {
        messages.push(shadow_provider::ChatMessage::assistant_tool_calls(
            text, calls,
        ));
    } else if let Some(text) = text {
        messages.push(shadow_provider::ChatMessage::text("assistant", text));
    }
    *has_assistant = false;
    *has_tools = false;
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
/// tools the same way, with the `--no-approve` override and `permissions.mode`
/// applied at model construction and tool execution routed through the
/// configured sandbox).
/// This is the one CLI assembly factory — `run` and `rpc` both route
/// through it so the two entry points cannot drift.
pub(crate) fn gated_context(
    cwd: std::path::PathBuf,
    no_approve: bool,
    mode: &str,
    sandbox: Option<Arc<dyn shadow_core::tools::SandboxGate>>,
) -> ToolContext {
    let mut context = ToolContext::new(cwd, std::env::temp_dir());
    context.permission = Some(Arc::new(shadow_core::PolicyGate::new(
        crate::permission_model(no_approve, mode),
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
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    let context = Arc::new(gated_context(cwd, no_approve, mode, sandbox));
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use chrono::Utc;
    use shadow_core::agent::{AgentLoop, ScriptedProvider};
    use shadow_core::tooling::builtin_registry;
    use shadow_core::tools::ToolContext;
    use shadow_protocol::{Event, EventKind, ToolResultRef};

    /// A guarded temp working directory removed on drop (contract 040).
    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new() -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("shadow-cli-run-tests-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&path).expect("dir creates");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn temp_dir() -> (PathBuf, TempDirGuard) {
        let guard = TempDirGuard::new();
        (guard.path.clone(), guard)
    }

    /// Loads a config from `dir`'s `shadow.toml` with an empty environment, so
    /// the test is isolated from the real process env and global config.
    fn loader(dir: &Path) -> shadow_config::Config {
        shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(dir)
            .load()
            .expect("config loads")
    }

    fn event(seq: u64, turn_id: &str, kind: EventKind) -> Event {
        Event {
            seq,
            ts: Utc::now(),
            turn_id: turn_id.to_owned(),
            kind,
        }
    }

    /// Restores a process env var on drop (panic-safe test env hygiene).
    struct EnvVarGuard(String);

    impl Drop for EnvVarGuard {
        fn drop(&mut self) {
            // SAFETY: tests are single-threaded here; the guarded variable is
            // restored on drop (panic-safe test env hygiene). Edition-2024
            // marks process-env mutation unsafe.
            unsafe {
                std::env::remove_var(&self.0);
            }
        }
    }

    #[test]
    fn test_permission_mode_never_blocks_would_ask() {
        // `[permissions] mode = "never"` intercepts would-ask commands as
        // denials, equivalent to `--no-approve` (contract 035).
        let model = crate::permission_model(false, "never");
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Deny
        );
    }

    #[test]
    fn test_permission_mode_allow_passes() {
        let model = crate::permission_model(false, "allow");
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Allow
        );
    }

    #[test]
    fn test_permission_mode_default_ask() {
        // No permissions config keeps the default ask behavior.
        let model = crate::permission_model(false, "ask");
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Ask
        );
    }

    #[test]
    fn test_cli_credential_chain_delegates_resolver() {
        // The CLI credential path delegates to CredentialResolver: with both an
        // env key and an auth file present, the env key wins and the precedence
        // is defined only by the resolver (contract 036).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            format!(
                "[provider.deepseek]\nauth_file = \"{}\"\n",
                dir.join("auth.toml").display()
            ),
        )
        .expect("writes config");
        std::fs::write(dir.join("auth.toml"), "api_key = \"from-file\"\n").expect("writes auth");
        let config = loader(&dir);
        let _env = EnvVarGuard("DEEPSEEK_API_KEY".to_owned());
        // SAFETY: single-threaded test; the guard restores the variable on drop.
        unsafe { std::env::set_var("DEEPSEEK_API_KEY", "from-env") };
        let key = super::resolve_provider_key(Some(&config), "deepseek").expect("resolves");
        assert_eq!(key.expect("key present").expose(), "from-env");
    }

    #[test]
    fn test_build_provider_default_deepseek() {
        let provider = super::build_provider(None, None).expect("builds");
        assert_eq!(provider.model(), "deepseek-v4-flash");
    }

    #[test]
    fn test_build_provider_openai() {
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[provider]\ndefault = \"openai\"\n\n[provider.openai]\nmodel = \"gpt-4o-mini\"\n",
        )
        .expect("writes config");
        let config = loader(&dir);
        let provider = super::build_provider(None, Some(&config)).expect("builds openai");
        assert_eq!(provider.model(), "gpt-4o-mini");
    }

    #[test]
    fn test_build_provider_anthropic() {
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[provider]\ndefault = \"anthropic\"\n\n[provider.anthropic]\nmodel = \"claude-sonnet-5\"\n",
        )
        .expect("writes config");
        let config = loader(&dir);
        let provider = super::build_provider(None, Some(&config)).expect("builds anthropic");
        assert_eq!(provider.model(), "claude-sonnet-5");
    }

    #[test]
    fn test_build_provider_unknown_errors() {
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.toml"), "[provider]\ndefault = \"groq\"\n")
            .expect("writes config");
        let config = loader(&dir);
        let err = super::build_provider(None, Some(&config)).expect_err("unknown provider errors");
        assert!(err.contains("groq"), "names the unknown provider: {err}");
    }

    #[tokio::test]
    async fn test_resume_restores_full_message_history() {
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store.create("deepseek-v4-flash").expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::UserPrompt {
                        text: "hello".to_owned(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    2,
                    "turn-1",
                    EventKind::TextDelta {
                        index: 0,
                        text: "hi there".to_owned(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    3,
                    "turn-1",
                    EventKind::ToolCall {
                        call_id: "c1".to_owned(),
                        tool_name: "read".to_owned(),
                        arguments: serde_json::json!({ "path": "a.txt" }),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    4,
                    "turn-1",
                    EventKind::ToolResult {
                        call_id: "c1".to_owned(),
                        ok: true,
                        budget_kind: Some("inline".to_owned()),
                        reference: ToolResultRef::Inline("file content".to_owned()),
                    },
                ),
            )
            .expect("appends");

        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "done".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        let last = super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        assert_eq!(last, 1, "highest turn restored");

        let messages = agent.messages();
        assert_eq!(
            messages.len(),
            3,
            "user + combined assistant (text + tool-call) + tool restored"
        );
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[0].content.as_deref(), Some("hello"));
        // The announcement text and the tool calls belong to ONE assistant
        // message, exactly as the original loop pushed them.
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].content.as_deref(), Some("hi there"));
        assert!(
            messages[1].tool_calls.is_some(),
            "tool-call message restored alongside its text"
        );
        assert_eq!(messages[2].role, "tool");
        assert_eq!(messages[2].tool_call_id.as_deref(), Some("c1"));
        assert_eq!(messages[2].content.as_deref(), Some("file content"));
    }

    #[tokio::test]
    async fn test_resume_no_duplicate_user_prompt() {
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store.create("deepseek-v4-flash").expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::UserPrompt {
                        text: "hello".to_owned(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    2,
                    "turn-1",
                    EventKind::TextDelta {
                        index: 0,
                        text: "hi".to_owned(),
                    },
                ),
            )
            .expect("appends");

        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "done".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");
        let prompts = agent.messages().iter().filter(|m| m.role == "user").count();
        assert_eq!(
            prompts, 1,
            "a single UserPrompt restores exactly one message"
        );
    }

    #[tokio::test]
    async fn test_resume_preserves_wire_prefix() {
        // The resumed messages serialize byte-identically to the sequence the
        // original loop pushed, so the continuation's wire prefix matches
        // (contract 036).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store.create("deepseek-v4-flash").expect("creates");
        store
            .append(
                &id,
                &event(
                    1,
                    "turn-1",
                    EventKind::UserPrompt {
                        text: "hello".to_owned(),
                    },
                ),
            )
            .expect("appends");
        store
            .append(
                &id,
                &event(
                    2,
                    "turn-1",
                    EventKind::TextDelta {
                        index: 0,
                        text: "hi there".to_owned(),
                    },
                ),
            )
            .expect("appends");

        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "done".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        super::seed_from_store(&mut agent, &id, &store).expect("seeds");

        let expected = vec![
            shadow_provider::ChatMessage::text("user", "hello"),
            shadow_provider::ChatMessage::text("assistant", "hi there"),
        ];
        assert_eq!(agent.messages(), expected.as_slice());
    }
}
