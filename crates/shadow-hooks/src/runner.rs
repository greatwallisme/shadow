//! Hook execution: ordering, decision semantics, timeouts, env whitelisting
//! and failure policies (contract 013).

use std::fmt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use thiserror::Error;
use tokio::process::Command;

use crate::event::{FailurePolicy, HookCommand, HookContext, HookEvent, HookMode, TimeoutPolicy};
use crate::http;
use crate::registry::{Hook, HookRegistry};

/// Errors produced while dispatching a hook.
#[derive(Debug, Error)]
pub enum HookError {
    /// No agent runner is installed but an `agent` hook fired.
    #[error("agent hook requires a subagent runner (none installed)")]
    NoAgentRunner,
    /// A subagent runner rejected the spawn.
    #[error("agent spawn failed: {0}")]
    AgentSpawn(String),
    /// A hook command could not be spawned.
    #[error("failed to spawn hook: {0}")]
    CommandSpawn(String),
    /// An `http` hook request failed.
    #[error("http hook {url} failed: {message}")]
    Http { url: String, message: String },
}

/// A source of environment variables for the hook env whitelist.
pub trait EnvSource: fmt::Debug + Send + Sync {
    /// Reads one environment variable by name.
    fn get(&self, name: &str) -> Option<String>;
}

/// The process environment (whitelist source).
#[derive(Debug)]
pub struct SystemEnv;

impl EnvSource for SystemEnv {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// Spawns a named subagent for `agent` hooks.
pub trait AgentHookRunner: fmt::Debug + Send + Sync {
    /// Spawns the agent and returns a subagent id.
    fn spawn(&self, name: &str, prompt: &str) -> Result<String, String>;
}

/// The decision a hook run produces for the operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookDecision {
    /// The operation proceeds.
    Continue,
    /// The operation is blocked / vetoed.
    Block,
    /// A `pre_tool_use` hook rewrote the tool input.
    Rewrite(serde_json::Value),
}

/// How one hook execution ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookStatus {
    /// The hook ran to completion.
    Ran {
        exit_code: Option<i32>,
        stdout: String,
    },
    /// The hook asked to block the operation.
    Blocked,
    /// The hook exceeded its timeout.
    TimedOut,
    /// The hook failed (spawn / non-zero exit / transport).
    Failed { message: String },
    /// The hook was dispatched to the background.
    SpawnedAsync,
}

/// One executed hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookExecution {
    /// The event this hook reacted to.
    pub event: HookEvent,
    /// The command kind.
    pub kind: &'static str,
    /// The hook matcher, if any.
    pub matcher: Option<String>,
    /// How the hook ended.
    pub status: HookStatus,
}

/// The result of running every hook for one event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookRunSummary {
    /// Per-hook executions in registration order.
    pub executions: Vec<HookExecution>,
    /// The aggregated decision.
    pub decision: HookDecision,
}

impl HookRunSummary {
    /// True when any hook execution ended in an error (timeout or failure).
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.executions.iter().any(|execution| {
            matches!(
                execution.status,
                HookStatus::TimedOut | HookStatus::Failed { .. }
            )
        })
    }

    /// The error messages carried by failed executions, for the event stream.
    #[must_use]
    pub fn error_messages(&self) -> Vec<&str> {
        self.executions
            .iter()
            .filter_map(|execution| match &execution.status {
                HookStatus::TimedOut => Some("hook timed out"),
                HookStatus::Failed { message } => Some(message.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// The parsed decision a hook announces on stdout.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
struct HookAnnouncement {
    decision: Option<String>,
    #[serde(default)]
    input: Option<serde_json::Value>,
}

/// Runs registered hooks for events (contract 013).
#[derive(Debug)]
pub struct HookRunner {
    registry: Arc<HookRegistry>,
    env: Arc<dyn EnvSource>,
    agent_runner: Option<Arc<dyn AgentHookRunner>>,
}

impl HookRunner {
    /// Creates a runner over a shared registry and the process environment.
    #[must_use]
    pub fn new(registry: Arc<HookRegistry>) -> Self {
        Self {
            registry,
            env: Arc::new(SystemEnv),
            agent_runner: None,
        }
    }

    /// Installs an injectable environment source (hermetic tests).
    #[must_use]
    pub fn with_env(mut self, env: Arc<dyn EnvSource>) -> Self {
        self.env = env;
        self
    }

    /// Installs a subagent spawner for `agent` hooks.
    #[must_use]
    pub fn with_agent_runner(mut self, runner: Arc<dyn AgentHookRunner>) -> Self {
        self.agent_runner = Some(runner);
        self
    }

    /// Runs every hook registered for `event`. `matcher` narrows tool- and
    /// command-scoped events.
    ///
    /// # Errors
    ///
    /// Returns an error when an `agent` hook cannot be dispatched.
    pub async fn run(
        &self,
        event: HookEvent,
        context: &HookContext,
        matcher: Option<&str>,
    ) -> Result<HookRunSummary, HookError> {
        let hooks = self.registry.hooks_for(event, matcher);
        let mut summary = HookRunSummary {
            executions: Vec::with_capacity(hooks.len()),
            decision: HookDecision::Continue,
        };
        for hook in hooks {
            let execution = match hook.spec.mode {
                HookMode::Async | HookMode::AsyncRewake => {
                    self.dispatch_async(hook, event, context);
                    HookExecution {
                        event,
                        kind: hook.spec.command.kind(),
                        matcher: hook.spec.matcher.clone(),
                        status: HookStatus::SpawnedAsync,
                    }
                }
                HookMode::Sync => match self.run_sync(hook, event, context).await {
                    Ok(execution) => {
                        apply_decision(hook, &execution.status, &mut summary.decision, context);
                        execution
                    }
                    Err(error) => {
                        if hook.spec.failure == FailurePolicy::FailedAbort {
                            summary.decision = HookDecision::Block;
                        }
                        HookExecution {
                            event,
                            kind: hook.spec.command.kind(),
                            matcher: hook.spec.matcher.clone(),
                            status: HookStatus::Failed {
                                message: error.to_string(),
                            },
                        }
                    }
                },
            };
            summary.executions.push(execution);
            if summary.decision == HookDecision::Block {
                break;
            }
        }
        Ok(summary)
    }

    /// Runs one hook synchronously with its timeout.
    async fn run_sync(
        &self,
        hook: &Hook,
        event: HookEvent,
        context: &HookContext,
    ) -> Result<HookExecution, HookError> {
        let spec = &hook.spec;
        let result = tokio::time::timeout(
            spec.timeout,
            run_command_kind(
                &spec.command,
                event,
                context,
                self.env.as_ref(),
                &spec.allowed_env_vars,
                self.agent_runner.as_deref(),
            ),
        )
        .await;
        let status = match result {
            Ok(Ok((code, stdout))) => interpret(event, code, stdout),
            Ok(Err(error)) => HookStatus::Failed {
                message: error.to_string(),
            },
            Err(_) => HookStatus::TimedOut,
        };
        Ok(HookExecution {
            event,
            kind: spec.command.kind(),
            matcher: spec.matcher.clone(),
            status,
        })
    }

    /// Dispatches an async hook to the background. The hook result never
    /// blocks the flow; `asyncRewake` only differs in that the caller receives
    /// a rewake signal, which the runner records.
    fn dispatch_async(&self, hook: &Hook, event: HookEvent, context: &HookContext) {
        hook.mark_run();
        let task = AsyncTask {
            hook_event: event,
            tool_name: context.tool_name.clone(),
            tool_input: context.tool_input.clone(),
            message: context.message.clone(),
            command: context.command.clone(),
            cwd: context.cwd.clone(),
            allowed_env_vars: hook.spec.allowed_env_vars.clone(),
            timeout: hook.spec.timeout,
            command_kind: hook.spec.command.clone(),
        };
        let env = Arc::clone(&self.env);
        let _task = tokio::spawn(async move {
            let _ = task.run(env.as_ref()).await;
        });
    }
}

/// Runs one command kind to completion, returning its exit code and output.
async fn run_command_kind(
    command: &HookCommand,
    event: HookEvent,
    context: &HookContext,
    env: &dyn EnvSource,
    allowed_env_vars: &[String],
    agent_runner: Option<&dyn AgentHookRunner>,
) -> Result<(Option<i32>, String), HookError> {
    match command {
        HookCommand::Command(argv) | HookCommand::Prompt(argv) => {
            run_process(argv, event, context, env, allowed_env_vars).await
        }
        HookCommand::Http(request) => {
            let response = http::request(
                &request.url,
                &request.method,
                &request.headers,
                request.body.as_deref(),
                std::time::Duration::from_secs(30),
            )
            .await
            .map_err(|message| HookError::Http {
                url: request.url.clone(),
                message,
            })?;
            Ok((None, format!("{} {}", response.status, response.body)))
        }
        HookCommand::Agent { name, prompt } => {
            let runner = agent_runner.ok_or(HookError::NoAgentRunner)?;
            runner
                .spawn(name, prompt)
                .map(|_| (Some(0), String::new()))
                .map_err(HookError::AgentSpawn)
        }
    }
}

/// Interprets a hook's exit code and stdout into a status, honouring the veto
/// exit code 2 for `config_change` and the stdout decision contract.
fn interpret(event: HookEvent, exit_code: Option<i32>, stdout: String) -> HookStatus {
    if exit_code == Some(2) && event == HookEvent::ConfigChange {
        return HookStatus::Blocked;
    }
    if let Some(announcement) = parse_announcement(&stdout) {
        match announcement.decision.as_deref() {
            Some("blocked") => return HookStatus::Blocked,
            Some("continue") => return HookStatus::Ran { exit_code, stdout },
            _ => {}
        }
    }
    match exit_code {
        Some(0) | None => HookStatus::Ran { exit_code, stdout },
        Some(code) => HookStatus::Failed {
            message: format!("hook exited with status {code}"),
        },
    }
}

/// Parses a hook's stdout JSON announcement, if any.
#[must_use]
fn parse_announcement(stdout: &str) -> Option<HookAnnouncement> {
    let trimmed = stdout.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str::<HookAnnouncement>(trimmed).ok()
}

/// Turns a hook status into the aggregated decision, honoring `continue_on_block`.
fn apply_decision(
    hook: &Hook,
    status: &HookStatus,
    decision: &mut HookDecision,
    context: &HookContext,
) {
    match status {
        HookStatus::Blocked if hook.spec.continue_on_block => {
            // Soft-fail: the operation continues.
        }
        HookStatus::Blocked => *decision = HookDecision::Block,
        HookStatus::TimedOut if hook.spec.on_timeout == TimeoutPolicy::Block => {
            *decision = HookDecision::Block;
        }
        HookStatus::Failed { .. } if hook.spec.failure == FailurePolicy::FailedAbort => {
            *decision = HookDecision::Block;
        }
        HookStatus::Ran { stdout, .. } if hook.spec.event == HookEvent::PreToolUse => {
            if let Some(input) = parse_rewrite(stdout, context) {
                *decision = HookDecision::Rewrite(input);
            }
        }
        _ => {}
    }
}

/// Parses a `pre_tool_use` rewrite announcement into the rewritten input.
#[must_use]
fn parse_rewrite(stdout: &str, context: &HookContext) -> Option<serde_json::Value> {
    let announcement = parse_announcement(stdout)?;
    if announcement.decision.as_deref() != Some("rewrite") {
        return None;
    }
    announcement.input.or_else(|| context.tool_input.clone())
}

/// Runs a command hook with the env whitelist applied.
async fn run_process(
    argv: &[String],
    event: HookEvent,
    context: &HookContext,
    env: &dyn EnvSource,
    allowed_env_vars: &[String],
) -> Result<(Option<i32>, String), HookError> {
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .current_dir(&context.cwd);
    // Inject the shadow-provided context variables (never secrets).
    command.env("SHADOW_EVENT", event.as_str());
    if let Some(tool) = &context.tool_name {
        command.env("SHADOW_TOOL_NAME", tool);
    }
    if let Some(input) = &context.tool_input {
        command.env("SHADOW_INPUT", input.to_string());
    }
    if let Some(message) = &context.message {
        command.env("SHADOW_PROMPT", message);
    }
    if let Some(cmd) = &context.command {
        command.env("SHADOW_COMMAND", cmd);
    }
    // The env whitelist: only the listed variables from the parent process.
    for name in allowed_env_vars {
        if let Some(value) = env.get(name) {
            command.env(name, value);
        }
    }
    let output = command
        .output()
        .await
        .map_err(|e| HookError::CommandSpawn(format!("{}: {e}", argv[0])))?;
    let mut stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !stderr.is_empty() {
        stdout.push('\n');
        stdout.push_str(&stderr);
    }
    Ok((output.status.code(), stdout))
}

/// A detached background hook task (async / asyncRewake).
#[derive(Debug)]
struct AsyncTask {
    hook_event: HookEvent,
    tool_name: Option<String>,
    tool_input: Option<serde_json::Value>,
    message: Option<String>,
    command: Option<String>,
    cwd: PathBuf,
    allowed_env_vars: Vec<String>,
    timeout: std::time::Duration,
    command_kind: HookCommand,
}

impl AsyncTask {
    /// Runs the hook body once in the background.
    async fn run(&self, env: &dyn EnvSource) -> Result<(), HookError> {
        let context = HookContext {
            tool_name: self.tool_name.clone(),
            tool_input: self.tool_input.clone(),
            message: self.message.clone(),
            command: self.command.clone(),
            cwd: self.cwd.clone(),
        };
        let _ = tokio::time::timeout(
            self.timeout,
            run_command_kind(
                &self.command_kind,
                self.hook_event,
                &context,
                env,
                &self.allowed_env_vars,
                None,
            ),
        )
        .await;
        Ok(())
    }
}
