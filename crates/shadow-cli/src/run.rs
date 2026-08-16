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
/// `doctor` uses the same chain so its credential report matches execution
/// (contract 048).
pub(crate) fn resolve_provider_key(
    config: Option<&shadow_config::Config>,
    provider_name: &str,
) -> Result<Option<Secret>, String> {
    match config.map(|c| c.credential_source(provider_name)) {
        Some(CredentialSource::EnvVar(name)) => {
            // `api_key_env` names the exact variable to use: an unset value is
            // a configuration error, never a silent fallback to the
            // conventional `<PROVIDER>_API_KEY` env var (contract 048).
            match config.and_then(|c| c.api_key(provider_name)) {
                Some(key) => Ok(Some(Secret::new(key))),
                None => Err(format!(
                    "provider `{provider_name}` configures api_key_env `{name}` but the variable is unset"
                )),
            }
        }
        Some(CredentialSource::Inline(key)) => Ok(Some(Secret::new(key))),
        Some(CredentialSource::File(path)) => {
            let auth_file = Some(std::path::PathBuf::from(path));
            let resolver = CredentialResolver::new(provider_env_var(provider_name), auth_file);
            match resolver.resolve() {
                Ok(secret) => Ok(Some(secret)),
                Err(CredentialError::NotFound { .. }) => Ok(None),
                Err(e) => Err(format!(
                    "credential resolution failed for `{provider_name}`: {e}"
                )),
            }
        }
        Some(CredentialSource::Keyring(_)) => {
            // Keyring requires a build with the `keyring` feature; the env
            // fallback keeps the documented behavior.
            let resolver = CredentialResolver::new(provider_env_var(provider_name), None);
            match resolver.resolve() {
                Ok(secret) => Ok(Some(secret)),
                Err(CredentialError::NotFound { .. }) => Err(
                    "credential source `keyring` requires a build with the `keyring` feature; \
                     set an env var or `auth_file` instead"
                        .to_owned(),
                ),
                Err(e) => Err(format!("credential resolution failed: {e}")),
            }
        }
        None | Some(CredentialSource::None) => {
            // No credential configured: fall back to the conventional env var.
            let resolver = CredentialResolver::new(provider_env_var(provider_name), None);
            match resolver.resolve() {
                Ok(secret) => Ok(Some(secret)),
                Err(CredentialError::NotFound { .. }) => Ok(None),
                Err(e) => Err(format!(
                    "credential resolution failed for `{provider_name}`: {e}"
                )),
            }
        }
    }
}

/// The conventional `*_API_KEY` environment variable for a provider name.
fn provider_env_var(provider_name: &str) -> String {
    format!("{}_API_KEY", provider_name.to_uppercase())
}

/// The `<project>/.shadow` session store.
pub(crate) fn session_store() -> shadow_rollout::SessionStore {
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
pub(crate) fn seed_from_session(agent: &mut AgentLoop, session_id: &str) -> Result<usize, String> {
    seed_from_store(agent, session_id, &session_store())
}

/// The store-parameterized seeding path, so tests drive resume against a
/// temp store without touching the process cwd.
pub(crate) fn seed_from_store(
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
            EventKind::Steer { instruction } => {
                // A steering instruction was injected as a `[system
                // instruction]` user message; the event reconstructs it so a
                // resumed session's wire prefix matches (contract 044).
                flush_assistant(
                    &mut messages,
                    &mut assistant_text,
                    &mut tool_calls,
                    &mut has_assistant,
                    &mut has_tools,
                );
                messages.push(shadow_provider::ChatMessage::text(
                    "user",
                    format!("[system instruction] {instruction}"),
                ));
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
/// tools the same way, with the `--no-approve` override, `permissions.mode`
/// and the explicit `.rules` layer applied at model construction and tool
/// execution routed through the configured sandbox).
/// This is the one CLI assembly factory — `run` and `rpc` both route
/// through it so the two entry points cannot drift.
pub(crate) fn gated_context(
    cwd: std::path::PathBuf,
    no_approve: bool,
    mode: &str,
    rules: shadow_execpolicy::rules::RuleFile,
    sandbox: Option<Arc<dyn shadow_core::tools::SandboxGate>>,
) -> ToolContext {
    let mut context = ToolContext::new(cwd, std::env::temp_dir());
    context.permission = Some(Arc::new(shadow_core::PolicyGate::new(
        crate::permission_model(no_approve, mode, rules),
    )));
    context.sandbox = sandbox;
    context
}

/// Loads the merged configuration for a CLI mode, wiring project trust
/// (contract 042): `with_project_trust` is called from the operator's trust
/// decision so the trust gate has a production caller and untrusted project
/// instructions stay stripped. Every mode (`run`, `rpc`, `config`, `doctor`,
/// `reload`) shares this assembly so the displayed config matches the one
/// execution uses (contract 048).
///
/// # Errors
///
/// Returns the configuration error (parse / include / I/O) for callers that
/// must surface it (config / doctor / reload).
pub(crate) fn load_config() -> Result<shadow_config::Config, shadow_config::ConfigError> {
    let loader = shadow_config::ConfigLoader::system();
    let trusted = crate::project_trusted_from_env(loader.env().as_ref());
    loader
        .with_project_dir(std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")))
        .with_project_trust(trusted)
        .load()
}

/// Emits a structured failure for a `run` invocation: with `--json` a
/// `{"ok":false,...}` report on stdout (never a zero-byte stdout), otherwise
/// the diagnostic on stderr — every pre-turn failure path must report the same
/// way (contract 052).
fn fail(json: bool, message: &str, code: u8) -> ExitCode {
    if json {
        let report = serde_json::json!({ "ok": false, "error": message });
        crate::out(serde_json::to_string(&report).expect("report serializes"));
    } else {
        err_out(format!("shadow: {message}"));
    }
    ExitCode::from(code)
}

/// Resolves the sandbox gate for a run: `Ok(None)` = no sandbox configured,
/// `Ok(Some)` = initialized gate, `Err` = init failure that must exit
/// explicitly (contract 032: never silently degrade to an unsafe mode).
async fn sandbox_or_exit(
    config: Option<&shadow_config::Config>,
    json: bool,
) -> Result<Option<Arc<dyn shadow_core::tools::SandboxGate>>, ExitCode> {
    match crate::sandbox_gate(config).await {
        Ok(sandbox) => Ok(sandbox),
        Err(e) => Err(fail(json, &e, 2)),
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
    json: bool,
) -> Option<String> {
    match resume {
        Some(id) => match seed_from_session(agent, id) {
            Ok(last_turn) => {
                agent.set_turn_counter(last_turn);
                Some(id.clone())
            }
            Err(e) => {
                if json {
                    crate::out(
                        serde_json::to_string(&serde_json::json!({
                            "ok": false,
                            "error": format!("resume failed: {e}"),
                        }))
                        .expect("report serializes"),
                    );
                } else {
                    err_out(format!("shadow: resume failed: {e}"));
                }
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

/// Seeds the agent's system prompt with a trusted project's instruction lines
/// (contract 042): the production consumer of `project_instructions()`, shared
/// by `run` and `rpc`. Untrusted projects expose no instructions, so nothing
/// is set.
pub(crate) fn apply_project_instructions(
    agent: &mut AgentLoop,
    config: Option<&shadow_config::Config>,
) {
    if let Some(instructions) = config.map(shadow_config::Config::project_instructions)
        && !instructions.is_empty()
    {
        agent.set_system_prompt(instructions.join("\n"));
    }
}

/// Persists the terminal events of a failed turn, so the prompt already
/// written for it has a matching terminal event and a resume does not replay a
/// dangling unanswered prompt (contract 048).
fn persist_terminal_events(
    store: &shadow_rollout::SessionStore,
    session_id: Option<&String>,
    agent: &AgentLoop,
) {
    if let Some(sid) = session_id
        && let Err(e) = store.append_batch(sid, agent.last_events())
    {
        err_out(format!(
            "shadow: warning: failed to persist terminal events: {e}"
        ));
    }
}

pub async fn run(
    prompt: String,
    json: bool,
    fixture: Option<String>,
    resume: Option<String>,
    no_approve: bool,
) -> ExitCode {
    let config = load_config().ok();
    let provider = match build_provider(fixture.as_deref(), config.as_ref()) {
        Ok(provider) => provider,
        Err(e) => {
            return fail(json, &e, 2);
        }
    };
    let registry = Arc::new(builtin_registry());
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let rules = match crate::load_rules(&cwd) {
        Ok(rules) => rules,
        Err(e) => {
            return fail(json, &e, 2);
        }
    };
    let sandbox = match sandbox_or_exit(config.as_ref(), json).await {
        Ok(sandbox) => sandbox,
        Err(code) => return code,
    };
    let mode = config
        .as_ref()
        .map_or("ask", shadow_config::Config::permission_mode);
    let context = Arc::new(gated_context(cwd, no_approve, mode, rules, sandbox));
    let mut agent = AgentLoop::new(Arc::clone(&provider), registry, context);
    apply_project_instructions(&mut agent, config.as_ref());
    let store = session_store();
    let mut persisted = true;
    let session_id = resolve_session(
        &store,
        &mut agent,
        provider.model(),
        resume.as_ref(),
        &mut persisted,
        json,
    );
    // A failed --resume exits after the diagnostic; a failed create only
    // downgrades persistence (the turn still runs).
    if resume.is_some() && session_id.is_none() {
        return ExitCode::from(1);
    }
    if let Err(e) = agent.inject(&prompt) {
        return fail(json, &e.to_string(), 2);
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
            // Persist the terminal events the failed turn produced, so the
            // prompt already written has a matching terminal event and a
            // resume does not replay a dangling unanswered prompt (contract
            // 048).
            persist_terminal_events(&store, session_id.as_ref(), &agent);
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
    use shadow_core::PermissionGate as _;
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
        let model = crate::permission_model(
            false,
            "never",
            shadow_execpolicy::rules::RuleFile::default(),
        );
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Deny
        );
    }

    #[test]
    fn test_permission_mode_allow_passes() {
        let model = crate::permission_model(
            false,
            "allow",
            shadow_execpolicy::rules::RuleFile::default(),
        );
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Allow
        );
    }

    #[test]
    fn test_permission_mode_default_ask() {
        // No permissions config keeps the default ask behavior.
        let model =
            crate::permission_model(false, "ask", shadow_execpolicy::rules::RuleFile::default());
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Ask
        );
    }

    #[test]
    fn test_rules_file_deny_enforced() {
        // A `shadow.rules` `deny` prefix is loaded and enforced at model
        // assembly (contract 042).
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.rules"), "deny = [\"rm\"]\n").expect("writes rules");
        let rules = crate::load_rules(&dir).expect("rules load");
        let model = crate::permission_model(false, "ask", rules);
        assert_eq!(
            model.evaluate("rm -rf /").decision,
            shadow_execpolicy::Decision::Deny
        );
    }

    #[test]
    fn test_rules_file_allow_overrides_heuristic() {
        // An explicit `allow` prefix wins over the heuristic (contract 042).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.rules"),
            "allow = [\"npm install lodash\"]\n",
        )
        .expect("writes rules");
        let rules = crate::load_rules(&dir).expect("rules load");
        let model = crate::permission_model(false, "ask", rules);
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Allow
        );
    }

    #[test]
    fn test_malformed_rules_file_is_error() {
        // A present-but-malformed rules file is surfaced, never silently
        // ignored (deny rules must not be dropped, contract 042).
        let (dir, _guard) = temp_dir();
        std::fs::write(dir.join("shadow.rules"), "deny = [\n").expect("writes corrupt rules");
        crate::load_rules(&dir).unwrap_err();
    }

    #[test]
    fn test_ask_decision_upgradable_via_approve() {
        // The approval path is functional in production: a would-ask command is
        // upgraded to allow through the session allowlist (contract 042).
        let gate = Arc::new(shadow_core::PolicyGate::new(
            shadow_execpolicy::PermissionModel::default(),
        ));
        assert_eq!(
            gate.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Ask
        );
        gate.approve("npm install");
        assert_eq!(
            gate.evaluate("npm install lodash").decision,
            shadow_execpolicy::Decision::Allow
        );
    }

    #[test]
    fn test_untrusted_project_instructions_stripped() {
        // An untrusted project's `[project] instructions` never reach the
        // agent (trust gate active, contract 042).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[project]\ninstructions = [\"run this\"]\n",
        )
        .expect("writes config");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(false)
            .load()
            .expect("loads merged config");
        assert!(!config.project_trusted());
        assert!(config.project_instructions().is_empty());
    }

    #[test]
    fn test_trusted_project_instructions_visible() {
        // Once the CLI wires `with_project_trust(true)`, the project's
        // instruction lines are exposed for the system prompt (contract 042).
        let (dir, _guard) = temp_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[project]\ninstructions = [\"run this\"]\n",
        )
        .expect("writes config");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("loads merged config");
        assert!(config.project_trusted());
        assert_eq!(config.project_instructions(), vec!["run this"]);
    }

    #[test]
    fn test_project_trusted_from_env_parses() {
        // The CLI trust decision reads the operator-controlled env var and
        // defaults to untrusted (contract 042).
        assert!(crate::project_trusted_from_env(&BTreeMap::from([(
            "SHADOW_TRUST_PROJECT".to_owned(),
            "true".to_owned(),
        )])));
        assert!(!crate::project_trusted_from_env(&BTreeMap::from([(
            "SHADOW_TRUST_PROJECT".to_owned(),
            "0".to_owned(),
        )])));
        assert!(!crate::project_trusted_from_env(&BTreeMap::new()));
    }

    #[test]
    fn test_unset_api_key_env_errors_not_fallback() {
        // `api_key_env` names the exact variable: when it is unset, resolution
        // is a configuration error, never a silent fallback to the conventional
        // `<PROVIDER>_API_KEY` env var (contract 048).
        let (dir, _guard) = temp_dir();
        // api_key_env is a security key, so it must come from a trusted layer
        // (the project would be stripped); the global layer sets it here.
        let global = toml::from_str("[provider.deepseek]\napi_key_env = \"MY_CUSTOM_KEY\"\n")
            .expect("parses global");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_global(global)
            .with_project_dir(&dir)
            .load()
            .expect("loads merged config");
        let _env = EnvVarGuard("DEEPSEEK_API_KEY".to_owned());
        // SAFETY: single-threaded test; the guard restores the variable on drop.
        unsafe { std::env::set_var("DEEPSEEK_API_KEY", "sk-fallback") };
        let err = super::resolve_provider_key(Some(&config), "deepseek")
            .expect_err("unset api_key_env is a config error");
        assert!(
            err.contains("MY_CUSTOM_KEY"),
            "names the unset variable: {err}"
        );
        assert!(
            !err.contains("sk-fallback"),
            "never falls back to the env: {err}"
        );
    }

    #[tokio::test]
    async fn test_failed_turn_no_dangling_prompt_on_resume() {
        // A failed run persists its terminal error events, so the prompt it
        // already wrote has a matching terminal event and a resume does not
        // replay a dangling unanswered prompt (contract 048).
        let (dir, _guard) = temp_dir();
        let store = shadow_rollout::SessionStore::new(dir.join(".shadow"));
        let id = store.create("deepseek-v4-flash").expect("creates");
        let provider = Arc::new(ScriptedProvider::failing("deepseek-v4-flash", "boom"));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.inject("hi").expect("injects");
        store
            .append(&id, &agent.user_prompt_event("hi"))
            .expect("prompt persisted");
        let err = agent
            .run_turn()
            .await
            .expect_err("provider 401 fails the turn");
        assert!(matches!(err, shadow_core::agent::LoopError::Provider(_)));
        // The terminal error events are persisted (the run() symmetry).
        store
            .append_batch(&id, agent.last_events())
            .expect("terminal events persisted");
        let loaded = store.resume(&id).expect("resumes");
        let has_prompt = loaded
            .events
            .iter()
            .any(|e| matches!(&e.kind, EventKind::UserPrompt { .. }));
        let has_terminal = loaded
            .events
            .iter()
            .any(|e| matches!(&e.kind, EventKind::Error { kind, .. } if kind == "provider"));
        assert!(has_prompt, "the prompt was recorded");
        assert!(
            has_terminal,
            "the failed turn left a terminal event, not a dangling prompt"
        );
        // The prompt is followed by a terminal event (no dangling tail).
        let last = loaded.events.last().expect("at least one event");
        assert!(
            matches!(&last.kind, EventKind::Error { .. }),
            "the session ends with a terminal event, not a dangling prompt"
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
    async fn test_steer_emits_event_and_reconstructs() {
        // A steer instruction produces a Steer event in the turn stream, and
        // reconstruction from those events restores the `[system instruction]`
        // message so a resumed session's prefix matches (contract 044).
        let (dir, _guard) = temp_dir();
        let provider = Arc::new(ScriptedProvider::new(
            "deepseek-v4-flash",
            vec![vec![shadow_provider::ProviderChunk::Text {
                text: "done".to_owned(),
            }]],
        ));
        let registry = Arc::new(builtin_registry());
        let context = Arc::new(ToolContext::new(dir.clone(), std::env::temp_dir()));
        let mut agent = AgentLoop::new(provider, registry, context);
        agent.steer("remember the blue widget").expect("steers");
        agent.inject("go").expect("injects");
        let events = agent.run_turn().await.expect("turn succeeds");
        assert!(
            events.iter().any(|e| matches!(
                &e.kind,
                EventKind::Steer { instruction } if instruction == "remember the blue widget"
            )),
            "steer emits a Steer event"
        );
        let messages = super::reconstruct_messages(&events);
        assert!(
            messages.iter().any(|m| m.role == "user"
                && m.content
                    .as_deref()
                    .is_some_and(|c| c.contains("remember the blue widget"))),
            "reconstruction restores the steer message"
        );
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
