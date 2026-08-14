//! Unit tests for the hooks system (contract 013).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::event::{
    FailurePolicy, HookCommand, HookContext, HookEvent, HookMode, HttpHook, TimeoutPolicy,
};
use crate::registry::{Hook, HookRegistry, HookSpec};
use crate::runner::{EnvSource, HookDecision, HookRunner, HookStatus};

/// A map-backed environment source for hermetic tests.
#[derive(Debug)]
struct TestEnv(BTreeMap<String, String>);

impl EnvSource for TestEnv {
    fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

/// Builds a shell argv for a command, cross-platform.
fn shell_argv(command: &str) -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        vec!["cmd".to_owned(), "/C".to_owned(), command.to_owned()]
    }
    #[cfg(not(target_os = "windows"))]
    {
        vec!["/bin/sh".to_owned(), "-c".to_owned(), command.to_owned()]
    }
}

/// A hook context rooted at the system temp directory.
fn ctx() -> HookContext {
    HookContext {
        cwd: std::env::temp_dir(),
        ..Default::default()
    }
}

/// Builds a runner over a registry with an injected env.
fn runner_with_env(registry: HookRegistry, env: BTreeMap<String, String>) -> HookRunner {
    HookRunner::new(Arc::new(registry)).with_env(Arc::new(TestEnv(env)))
}

#[tokio::test]
async fn test_pre_tool_use_blocked() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PreToolUse,
            HookCommand::Command(shell_argv("echo '{\"decision\":\"blocked\"}'")),
        )
        .matching("read"),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let mut context = ctx();
    context.tool_name = Some("read".to_owned());
    let summary = runner
        .run(HookEvent::PreToolUse, &context, Some("read"))
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Block);
    assert_eq!(summary.executions.len(), 1);
    assert_eq!(summary.executions[0].status, HookStatus::Blocked);
}

#[tokio::test]
async fn test_config_change_veto() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::ConfigChange,
        HookCommand::Command(shell_argv("exit 2")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::ConfigChange, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Block);
}

#[tokio::test]
async fn test_continue_on_block_soft_fail() {
    let mut registry = HookRegistry::new();
    // A prompt hook that would block, but sets continueOnBlock → soft-fail.
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::UserPromptSubmit,
            HookCommand::Prompt(shell_argv("echo '{\"decision\":\"blocked\"}'")),
        )
        .continue_on_block(),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::UserPromptSubmit, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Continue,
        "continueOnBlock soft-fails the block"
    );
    assert_eq!(summary.executions[0].status, HookStatus::Blocked);
}

#[tokio::test]
async fn test_failed_abort_stops() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::UserPromptSubmit,
            HookCommand::Command(shell_argv("exit 1")),
        )
        .failure(FailurePolicy::FailedAbort),
    ));
    registry.add(Hook::new(HookSpec::new(
        HookEvent::UserPromptSubmit,
        HookCommand::Command(shell_argv("echo second")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::UserPromptSubmit, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Block);
    assert_eq!(
        summary.executions.len(),
        1,
        "later hooks do not run after FailedAbort"
    );
}

#[tokio::test]
async fn test_failed_continue_proceeds() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::UserPromptSubmit,
            HookCommand::Command(shell_argv("exit 1")),
        )
        .failure(FailurePolicy::FailedContinue),
    ));
    registry.add(Hook::new(HookSpec::new(
        HookEvent::UserPromptSubmit,
        HookCommand::Command(shell_argv("echo second")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::UserPromptSubmit, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Continue);
    assert_eq!(summary.executions.len(), 2);
    assert!(summary.has_errors(), "the failure is recorded");
}

#[tokio::test]
async fn test_async_hook_non_blocking() {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let marker = std::env::temp_dir().join(format!("shadow-hook-async-{}-{n}", std::process::id()));
    let _ = std::fs::remove_file(&marker);

    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv(&format!(
                "sleep 0.1; touch {}",
                marker.display()
            ))),
        )
        .mode(HookMode::Async)
        .allowed_env_vars(vec!["PATH".to_owned()]),
    ));
    let runner = HookRunner::new(Arc::new(registry));
    let start = Instant::now();
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "an async hook does not block the main flow"
    );
    assert_eq!(summary.executions[0].status, HookStatus::SpawnedAsync);
    // The background task completes on its own.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(marker.exists(), "the background hook completed");
    let _ = std::fs::remove_file(&marker);
}

#[tokio::test]
async fn test_allowed_env_vars_whitelist() {
    let env = BTreeMap::from([
        ("SHADOW_WHITELISTED".to_owned(), "visible".to_owned()),
        ("DEEPSEEK_API_KEY".to_owned(), "sk-leak".to_owned()),
    ]);
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::UserPromptSubmit,
            HookCommand::Command(shell_argv(
                "printf '%s|%s\\n' \"$SHADOW_WHITELISTED\" \"${DEEPSEEK_API_KEY-unset}\"",
            )),
        )
        .allowed_env_vars(vec!["SHADOW_WHITELISTED".to_owned()]),
    ));
    let runner = runner_with_env(registry, env);
    let summary = runner
        .run(HookEvent::UserPromptSubmit, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        matches!(&summary.executions[0].status, HookStatus::Ran { .. }),
        "hook ran: {:?}",
        summary.executions[0].status
    );
    let stdout = status_stdout(&summary.executions[0].status);
    assert!(
        stdout.contains("visible"),
        "whitelisted var is visible: {stdout}"
    );
    assert!(
        stdout.contains("unset"),
        "the secret var is not leaked to the hook: {stdout}"
    );
    assert!(!stdout.contains("sk-leak"));
}

/// The stdout carried by a `Ran` status, empty otherwise.
fn status_stdout(status: &HookStatus) -> &str {
    match status {
        HookStatus::Ran { stdout, .. } => stdout,
        _ => "",
    }
}

#[tokio::test]
async fn test_hook_timeout_policy() {
    // Pass policy: a timed-out hook records an error and the operation continues.
    let mut pass_registry = HookRegistry::new();
    pass_registry.add(Hook::new(
        HookSpec::new(
            HookEvent::UserPromptSubmit,
            HookCommand::Command(shell_argv("/bin/sleep 1")),
        )
        .timeout(Duration::from_millis(50)),
    ));
    let runner = runner_with_env(pass_registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::UserPromptSubmit, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Continue);
    assert_eq!(summary.executions[0].status, HookStatus::TimedOut);
    assert!(summary.has_errors());
    assert!(summary.error_messages().contains(&"hook timed out"));

    // Block policy: a timed-out hook blocks the operation but still records
    // the error for the event stream.
    let mut block_registry = HookRegistry::new();
    block_registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv("/bin/sleep 1")),
        )
        .timeout(Duration::from_millis(50))
        .on_timeout(TimeoutPolicy::Block),
    ));
    let runner = runner_with_env(block_registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Block);
    assert_eq!(summary.executions[0].status, HookStatus::TimedOut);
}

#[tokio::test]
async fn test_disable_all_hooks_gate() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::SessionStart,
        HookCommand::Command(shell_argv("echo hi")),
    )));
    registry.disable_all(true);
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        summary.executions.is_empty(),
        "disable_all_hooks blocks every hook"
    );
}

#[tokio::test]
async fn test_managed_only_gate() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::SessionStart,
        HookCommand::Command(shell_argv("echo user")),
    )));
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv("echo managed")),
        )
        .managed(),
    ));
    registry.allow_managed_only(true);
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.executions.len(), 1);
    assert!(
        summary.executions[0].status
            == HookStatus::Ran {
                exit_code: Some(0),
                stdout: "managed\n".to_owned()
            }
    );
}

#[tokio::test]
async fn test_once_hook_removed() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionEnd,
            HookCommand::Command(shell_argv("echo once")),
        )
        .once(),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let first = runner
        .run(HookEvent::SessionEnd, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(first.executions.len(), 1);
    // A `once` hook is exhausted after its single Sync run and no longer fires.
    let second = runner
        .run(HookEvent::SessionEnd, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        second.executions.is_empty(),
        "once hook removed after one run"
    );
}

#[tokio::test]
async fn test_stderr_does_not_corrupt_announcement() {
    let mut registry = HookRegistry::new();
    // The hook prints a warning to stderr and the block decision to stdout.
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PreToolUse,
            HookCommand::Command(shell_argv(
                "echo 'warning: something' >&2; echo '{\"decision\":\"blocked\"}'",
            )),
        )
        .matching("read"),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let mut context = ctx();
    context.tool_name = Some("read".to_owned());
    let summary = runner
        .run(HookEvent::PreToolUse, &context, Some("read"))
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Block,
        "stderr must not corrupt the stdout announcement"
    );
}

#[tokio::test]
async fn test_hook_context_on_stdin() {
    let mut registry = HookRegistry::new();
    // `cat` echoes whatever the runner wrote to the hook's stdin.
    registry.add(Hook::new(HookSpec::new(
        HookEvent::SessionStart,
        HookCommand::Command(shell_argv("cat")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    let stdout = match &summary.executions[0].status {
        HookStatus::Ran { stdout, .. } => Some(stdout.as_str()),
        _ => None,
    }
    .expect("hook ran with unexpected status");
    let received: serde_json::Value =
        serde_json::from_str(stdout).expect("stdin carried the context JSON");
    assert_eq!(received["event"], "session_start");
    assert_eq!(
        received["cwd"],
        serde_json::Value::String(std::env::temp_dir().to_string_lossy().into_owned())
    );
}

#[tokio::test]
async fn test_async_agent_hook_uses_runner() {
    // An agent hook dispatched to the background must still reach the installed
    // agent runner (the pre-fix path passed `None` and silently never spawned).
    #[derive(Debug)]
    struct RecordingRunner(Arc<std::sync::Mutex<Vec<String>>>);
    impl crate::runner::AgentHookRunner for RecordingRunner {
        fn spawn(&self, name: &str, prompt: &str) -> Result<String, String> {
            self.0
                .lock()
                .expect("log lock")
                .push(format!("{name}:{prompt}"));
            Ok("sub-1".to_owned())
        }
    }
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Agent {
                name: "helper".to_owned(),
                prompt: "do the thing".to_owned(),
            },
        )
        .mode(HookMode::Async),
    ));
    let runner = HookRunner::new(Arc::new(registry))
        .with_env(Arc::new(TestEnv(BTreeMap::new())))
        .with_agent_runner(Arc::new(RecordingRunner(Arc::clone(&log))));
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("dispatches");
    assert_eq!(summary.executions[0].status, HookStatus::SpawnedAsync);
    // The background task runs asynchronously; poll briefly for the spawn.
    for _ in 0..50 {
        if !log.lock().expect("log lock").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        log.lock().expect("log lock").as_slice(),
        &["helper:do the thing".to_owned()],
        "async agent hook reached the runner"
    );
}

#[test]
fn test_http_hook_kind_label() {
    let command = HookCommand::Http(HttpHook {
        url: "http://example.test/".to_owned(),
        method: "GET".to_owned(),
        headers: Vec::new(),
        body: None,
    });
    assert_eq!(command.kind(), "http");
    assert_eq!(
        HookCommand::Command(vec!["echo".to_owned()]).kind(),
        "command"
    );
    assert_eq!(
        HookCommand::Prompt(vec!["echo".to_owned()]).kind(),
        "prompt"
    );
    assert_eq!(
        HookCommand::Agent {
            name: "a".to_owned(),
            prompt: "p".to_owned()
        }
        .kind(),
        "agent"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_signal_killed_hook_is_failure_not_success() {
    // A hook that dies to a signal (exit code None) must surface as a failure
    // so `FailedAbort` semantics can actually fire, not as a successful run.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PreToolUse,
            HookCommand::Command(shell_argv("kill -9 $$")),
        )
        .failure(FailurePolicy::FailedAbort),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("dispatches");
    assert!(
        summary.has_errors(),
        "signal-killed hook is an error: {:?}",
        summary.executions
    );
    assert_eq!(
        summary.decision,
        HookDecision::Block,
        "FailedAbort blocks on a crashed hook"
    );
}

#[tokio::test]
async fn test_empty_command_array_errors_not_panics() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(Vec::new()),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("dispatches without panicking");
    assert!(
        summary.has_errors(),
        "empty argv is a failed hook: {:?}",
        summary.executions
    );
}

#[tokio::test]
async fn test_hook_matcher_narrows_even_without_caller_candidate() {
    // A tool-scoped hook (matching("read")) must NOT run when the caller
    // supplies no candidate (e.g. a non-tool event dispatch): the hook's own
    // matcher narrows instead of silently widening to match-everything.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PreToolUse,
            HookCommand::Command(shell_argv("echo guard")),
        )
        .matching("read"),
    ));
    let narrowed = registry.hooks_for(HookEvent::PreToolUse, None);
    assert!(
        narrowed.is_empty(),
        "matcher-scoped hook skips a candidate-less dispatch"
    );
    let matched = registry.hooks_for(HookEvent::PreToolUse, Some("read"));
    assert_eq!(matched.len(), 1, "matching candidate still runs");
    // An unscoped hook still runs for every dispatch.
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(shell_argv("echo any")),
    )));
    assert_eq!(
        registry.hooks_for(HookEvent::PreToolUse, None).len(),
        1,
        "only the unscoped hook runs without a candidate"
    );
}
