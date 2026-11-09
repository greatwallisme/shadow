//! Unit tests for the hooks system (contract 013).

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::event::{
    EventPayload, FailurePolicy, HookCallable, HookCallableOutcome, HookCommand, HookContext,
    HookEvent, HookMode, HttpHook, TimeoutPolicy,
};
use crate::registry::{Hook, HookRegistry, HookSpec};
use crate::runner::{
    EnvSource, HookDecision, HookRunner, HookStatus, RewakeRecord,
    announcement_diagnosis_needed_parsed,
};

// Review round 2 (R9): the former test twin is retired — tests call the
// real `parse_announcement` (pub(crate) above) so the parse contract has
// exactly one copy.
use crate::runner::parse_announcement as parse_announcement_for_test;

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

#[test]
fn test_pre_tool_use_blocked_79() {
    test_pre_tool_use_blocked();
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
    context.payload = EventPayload::tool(Some("read".to_owned()));
    let summary = runner
        .run(HookEvent::PreToolUse, &context, Some("read"))
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Block);
    assert_eq!(summary.executions.len(), 1);
    assert!(matches!(
        summary.executions[0].status,
        HookStatus::Blocked { .. }
    ));
}

#[tokio::test]
async fn test_hook_run_emits_one_debug_row() {
    // REQ-SHADOW-DEBUG: a synchronous hook run reports one row carrying the
    // event, the label and its duration — a successful hook's cost otherwise
    // lives only in the bounded in-memory trail.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PreToolUse,
            HookCommand::Command(shell_argv("true")),
        )
        .matching("read"),
    ));
    let sink = Arc::new(shadow_debug::CollectingSink::new(
        shadow_debug::DebugLevel::Trace,
    ));
    let runner = runner_with_env(registry, BTreeMap::new())
        .with_debug_sink(std::sync::Arc::clone(&sink) as shadow_debug::SinkHandle);
    let mut context = ctx();
    context.payload = EventPayload::tool(Some("read".to_owned()));
    runner
        .run(HookEvent::PreToolUse, &context, Some("read"))
        .await
        .expect("runs");
    let rows = sink.rows();
    assert_eq!(rows.len(), 1, "one row per synchronous run: {rows:?}");
    assert_eq!(rows[0].channel(), shadow_debug::DebugChannel::Hooks);
    assert!(rows[0].message().contains("hook pre_tool_use"), "{rows:?}");
    assert!(rows[0].message().contains("status=ran"), "{rows:?}");
}

#[tokio::test]
async fn test_config_change_exit_two_is_plain_failure() {
    // The exit-2 veto is RETIRED (2026-09-23 audit fix): `config_change` has
    // no dispatch face in v1 — contract 184 F2 rejects its config section —
    // so the veto lever was test-only. An exit-2 run is a plain failed hook,
    // never a Block decision.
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
    assert_eq!(
        summary.decision,
        HookDecision::Continue,
        "no veto lever exists for config_change"
    );
    assert!(
        matches!(&summary.executions[0].status, HookStatus::Failed { message } if message.contains("status 2")),
        "exit 2 classifies as a plain failure: {:?}",
        summary.executions[0].status
    );
}

#[tokio::test]
async fn test_rewrite_announcement_with_input_rewrites() {
    // A `rewrite` decision WITH an `input` payload replaces the tool input.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(shell_argv(
            "echo '{\"decision\":\"rewrite\",\"input\":{\"path\":\"rewritten\"}}'",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Rewrite(serde_json::json!({ "path": "rewritten" })),
        "a rewrite with input replaces the tool input"
    );
}

#[tokio::test]
async fn test_rewrite_without_input_is_not_a_rewrite() {
    // `{"decision":"rewrite"}` without `input` used to fall back to the
    // ORIGINAL input — recording a rewrite that changed nothing,
    // indistinguishable from a hook demanding the original (2026-09-23
    // audit fix). It is now simply not a rewrite.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(shell_argv("echo '{\"decision\":\"rewrite\"}'")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Continue,
        "a rewrite without input is not a rewrite"
    );
    assert!(
        matches!(&summary.executions[0].status, HookStatus::Ran { .. }),
        "the hook itself still ran cleanly"
    );
}

#[test]
fn test_stdout_noise_diagnosis_predicate() {
    // Decision face + non-empty stdout that fails the strict parse —
    // including a block announcement buried after leading noise. The exit
    // code does NOT gate the diagnosis: a parseable `blocked` vetoes
    // regardless of it, so the predicate takes no exit argument at all.
    assert!(announcement_diagnosis_needed_parsed(
        HookEvent::PreToolUse,
        "checking…",
        parse_announcement_for_test("checking…").as_ref(),
    ));
    assert!(announcement_diagnosis_needed_parsed(
        HookEvent::PreToolUse,
        "checking…\n{\"decision\":\"blocked\"}",
        parse_announcement_for_test("checking…\n{\"decision\":\"blocked\"}").as_ref(),
    ));
    // Empty stdout is nothing to diagnose.
    assert!(!announcement_diagnosis_needed_parsed(
        HookEvent::PreToolUse,
        "   \n",
        parse_announcement_for_test("   \n").as_ref(),
    ));
    // A parseable announcement is fine — including the trailing newline the
    // real `echo` shape carries (the parser trims).
    assert!(!announcement_diagnosis_needed_parsed(
        HookEvent::PreToolUse,
        "{\"decision\":\"blocked\"}\n",
        parse_announcement_for_test("{\"decision\":\"blocked\"}\n").as_ref(),
    ));
    // Non-decision faces' stdout has its own consumer (the `prompt` form) or
    // none — diagnosing them would be noise.
    assert!(!announcement_diagnosis_needed_parsed(
        HookEvent::UserPromptSubmit,
        "checking…",
        parse_announcement_for_test("checking…").as_ref(),
    ));
}

#[tokio::test]
async fn test_pre_tool_use_stdout_noise_stays_ran_and_diagnosed() {
    // Leading stdout output before the JSON silently disables the decision
    // (the strict parse drops it; 2026-09-23 audit fix): the run classifies
    // by exit code, the block in the noise is LOST, and the diagnosis fires.
    // This pins the reality so the documented pure-stdout rule has a
    // behavioral anchor.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(shell_argv(
            "echo checking; echo '{\"decision\":\"blocked\"}'",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Continue,
        "the noisy block is lost — stdout must be the pure announcement"
    );
    assert!(matches!(
        &summary.executions[0].status,
        HookStatus::Ran { .. }
    ));
}

#[tokio::test]
async fn test_pre_tool_use_stdout_noise_on_failure_stays_plain_failure() {
    // The same noise-buried block on a FAILING run: the parseable `blocked`
    // would have vetoed regardless of the exit code, so the classification
    // is a plain failure with the veto LOST — and the diagnosis fires here
    // too (the failure message reports the exit status, never the
    // decision-contract violation; 2026-09-23 review fix).
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(shell_argv(
            "echo checking; echo '{\"decision\":\"blocked\"}'; exit 1",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Continue,
        "the noisy block is lost on the failure path too"
    );
    assert!(
        matches!(&summary.executions[0].status, HookStatus::Failed { .. }),
        "the run classifies as a plain failure: {:?}",
        summary.executions[0].status
    );
}

#[test]
fn test_kill_tree_conversion_is_fail_closed() {
    // Structural guard, second shape. It used to assert that runner.rs
    // itself carried `let Ok(pgid) = i32::try_from(pgid) else` — that pinned
    // the fail-closed reading on ONE of four hand-written copies and said
    // nothing about the other three, which stayed fail-open. The conversion
    // and the kill now live in `shadow_protocol::process`; this crate's
    // obligation is to hold no copy of its own and to call the single source.
    //
    // The boundary is the LAST `#[cfg(test)]` (a trailing inline test
    // module), NOT the first — a test seam embedded in the production region
    // would truncate the scan and silently disarm the assertions (the same
    // discipline as sandbox's family guard, contract 128 R9 F3).
    let source = include_str!("runner.rs");
    let non_test = source
        .rfind("#[cfg(test)]")
        .map_or(source, |pos| &source[..pos]);
    // Scan code only: the doc comment above `kill_process_tree` names the old
    // sentinel while explaining why it must not come back.
    let code: String = non_test
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code.contains("unwrap_or(-1)"),
        "no `-1` sentinel may reappear (it targets PID 1)"
    );
    assert!(
        !code.contains("libc::kill(-"),
        "runner.rs must not spell the group kill itself; call \
         shadow_protocol::process::kill_process_group_tree (the fail-closed \
         conversion lives there, once, for all four spawners)"
    );
    assert!(
        code.contains("shadow_protocol::process::kill_process_group_tree("),
        "the tree kill must go through the single source"
    );
}

#[test]
fn test_rewake_store_caps_at_limit() {
    // The shared rewake store is bounded (2026-09-23 audit fix): past
    // `REWAKE_RECORD_CAP` the oldest records drop, so a long session cannot
    // grow it without bound and snapshots stay cheap.
    let store = std::sync::Mutex::new(Vec::new());
    let pushed = crate::runner::REWAKE_RECORD_CAP + 24;
    for i in 0..pushed {
        crate::runner::push_rewake_record(
            &store,
            RewakeRecord {
                event: HookEvent::PostToolUse,
                matcher: None,
                outcome: format!("ok {i}"),
            },
        );
    }
    let records = store.lock().expect("store lock");
    assert_eq!(records.len(), crate::runner::REWAKE_RECORD_CAP);
    assert_eq!(
        records.first().map(|record| record.outcome.as_str()),
        Some("ok 24"),
        "the oldest records dropped first"
    );
    assert_eq!(
        records.last().map(|record| record.outcome.as_str()),
        Some(format!("ok {}", pushed - 1).as_str()),
        "the newest record survived"
    );
}

/// A poisoned mutex must not silently swallow the update. The old
/// `if let Ok(mut items) = store.lock()` discarded the push entirely, so one
/// unrelated panic left the bounded trail frozen while every later push looked
/// like it had landed. Recovery is the workspace default, and the state is a
/// plain `Vec` of single pushes, so a post-panic write is usable.
#[test]
fn test_push_bounded_recovers_from_a_poisoned_lock() {
    let store: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = store.lock().expect("first acquisition is unpoisoned");
        panic!("holder panics while holding the store lock");
    }));
    assert!(poisoned.is_err(), "the holder must actually have panicked");
    assert!(store.is_poisoned(), "the lock is poisoned");

    crate::runner::push_bounded(&store, 4, "after-poison".to_owned());
    let items = store
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(
        items.as_slice(),
        ["after-poison"],
        "the push must land, not vanish because the lock was poisoned"
    );
}

#[tokio::test]
async fn test_continue_on_block_soft_fail() {
    let mut registry = HookRegistry::new();
    // A pre_tool_use hook that would block, but sets continueOnBlock →
    // soft-fail. (pre_tool_use is the only announcement-blockable event per
    // the 013/079 decision matrix, so the softening is exercised there.)
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PreToolUse,
            HookCommand::Prompt(shell_argv("echo '{\"decision\":\"blocked\"}'")),
        )
        .matching("read")
        .continue_on_block(),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let mut context = ctx();
    context.payload = EventPayload::tool(Some("read".to_owned()));
    let summary = runner
        .run(HookEvent::PreToolUse, &context, Some("read"))
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Continue,
        "continueOnBlock soft-fails the block"
    );
    assert!(matches!(
        summary.executions[0].status,
        HookStatus::Blocked { .. }
    ));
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

/// A RAII cleanup guard for a temp fixture path (file or directory): removed
/// when the guard drops, so a test run leaves nothing under the system temp
/// dir even when an assertion fails mid-test.
struct TempPathGuard(std::path::PathBuf);

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

#[tokio::test]
async fn test_async_hook_non_blocking() {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let marker = std::env::temp_dir().join(format!("shadow-hook-async-{}-{n}", std::process::id()));
    let _marker_guard = TempPathGuard(marker.clone());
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
}

#[tokio::test]
async fn test_async_hook_on_vetoable_event_fails_loudly() {
    // An async hook on a `can_block` event (pre_tool_use, stop, …) can never
    // produce a Block: the fire-and-forget record is `SpawnedAsync`, which
    // `apply_decision` cannot veto with. Configuration alone ("mode = async"
    // reads as a performance choice) must not silently strip the veto — the
    // run reports a Failed execution naming the fix, and the failure rides
    // the `hook_failed` observation face like every other failed hook.
    for event in [HookEvent::PreToolUse, HookEvent::Stop] {
        let mut registry = HookRegistry::new();
        registry.add(Hook::new(
            HookSpec::new(event, HookCommand::Command(shell_argv("true")))
                .mode(HookMode::Async)
                .allowed_env_vars(vec!["PATH".to_owned()]),
        ));
        let runner = HookRunner::new(Arc::new(registry));
        let summary = runner.run(event, &ctx(), Some("bash")).await.expect("runs");
        match &summary.executions[0].status {
            HookStatus::Failed { message } => {
                assert!(
                    message.contains("cannot veto") && message.contains(event.as_str()),
                    "the failure names the event and the fix: {message}"
                );
            }
            other => panic!("an async veto-capable hook must fail loudly, got {other:?}"),
        }
        // The veto loss must not surface as a silent decision change.
        assert_eq!(summary.decision, HookDecision::Continue);
    }
}

#[tokio::test]
async fn test_async_hook_on_nonvetoable_event_stays_spawned_async() {
    // A non-vetoable event (session_start records announcements only) keeps
    // the plain SpawnedAsync face: the loud-failure arm is gated on
    // `can_block`, not on the mode alone.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv("true")),
        )
        .mode(HookMode::Async)
        .allowed_env_vars(vec!["PATH".to_owned()]),
    ));
    let runner = HookRunner::new(Arc::new(registry));
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.executions[0].status, HookStatus::SpawnedAsync);
}

#[tokio::test]
async fn test_in_flight_registry_stays_bounded() {
    // Contract 013 批2修订 (third-party review NF-2): the in-flight
    // registry never grows without bound — a completed "ok" dispatch
    // LEAVES the registry on completion (it carries no reaper signal) and
    // the push side drops the oldest past [`IN_FLIGHT_CAP`]. A long-lived
    // serve session cannot accumulate one entry per dispatch anymore.
    let path = std::env::temp_dir().join(format!(
        "shadow-hook-bounded-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _bounded_guard = TempPathGuard(path.clone());
    let _ = std::fs::remove_file(&path);
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv(&format!("touch {}", path.display()))),
        )
        .mode(HookMode::Async)
        .allowed_env_vars(vec!["PATH".to_owned()]),
    ));
    let runner = HookRunner::new(Arc::new(registry));
    for _ in 0..8 {
        let _ = runner
            .run(HookEvent::SessionStart, &ctx(), None)
            .await
            .expect("runs");
    }
    // The background tasks complete quickly (touch): poll the count
    // instead of a fixed sleep (批2 review F6 — wall-clock sleeps flake on
    // a loaded runner).
    let mut len = runner.in_flight_len();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while len != 0 && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
        len = runner.in_flight_len();
    }
    assert_eq!(
        len, 0,
        "completed ok dispatches leave the registry: {len} entries"
    );
    // A FAILED dispatch STAYS for the exit reaper.
    let mut registry2 = HookRegistry::new();
    registry2.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv("exit 7")),
        )
        .mode(HookMode::Async)
        .allowed_env_vars(vec!["PATH".to_owned()]),
    ));
    let runner2 = HookRunner::new(Arc::new(registry2));
    let _ = runner2
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    // The failed dispatch must APPEAR in the registry (poll until it does
    // — the task stamps its failure on completion).
    let mut len2 = runner2.in_flight_len();
    let deadline2 = std::time::Instant::now() + Duration::from_secs(5);
    while len2 != 1 && std::time::Instant::now() < deadline2 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        len2 = runner2.in_flight_len();
    }
    assert_eq!(
        len2, 1,
        "a failed dispatch stays for the exit reaper: {len2} entries"
    );
}

#[test]
fn test_allowed_env_vars_whitelist_79() {
    test_allowed_env_vars_whitelist();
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

#[test]
fn test_hook_home_seeded_after_clear_79() {
    test_hook_home_seeded_after_clear();
}

#[test]
fn test_hook_home_seeded_after_clear() {
    // The operational seed carries the platform home variable so
    // git/npm/cargo/ssh find their configuration after `env_clear`
    // (contract 079). The hook below only echoes $HOME; the whitelist
    // carries nothing, so a non-empty $HOME can only have arrived via the
    // seed. Skipped when the host itself has no HOME (CI hermetic envs).
    let Some(home) = std::env::var("HOME").ok().filter(|value| !value.is_empty()) else {
        // Host has no HOME (CI hermetic envs); the seed test is not applicable.
        return;
    };
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::SessionStart,
        HookCommand::Command(shell_argv("printf '%s\\n' \"$HOME\"")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = tokio::runtime::Runtime::new()
        .expect("runtime builds")
        .block_on(runner.run(HookEvent::SessionStart, &ctx(), None))
        .expect("runs");
    let stdout = status_stdout(&summary.executions[0].status);
    assert!(
        stdout.trim_end() == home,
        "the child HOME equals the host HOME via the seed: {stdout:?} vs {home:?}"
    );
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
    context.payload = EventPayload::tool(Some("read".to_owned()));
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
async fn test_blocked_announcement_survives_signal_death() {
    // Batch 4c2 (third-party review NF-5): a `blocked` announcement from a
    // process that then died to a signal (a timeout kill racing the
    // announcement) still vetoes. The old `exit_code.is_some()` gate sat on
    // the WHOLE announcement path and swallowed the veto into a plain
    // failure — the fail-OPEN direction for a safety lever. A veto may only
    // harden, so honoring it is fail-closed; the `continue` arm keeps its
    // own zero-exit gate (F10: it never whitewashes a signal death).
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(shell_argv(
            "printf '%s' '{\"decision\":\"blocked\",\"reason\":\"no\"}'; kill -9 $$",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Block,
        "the veto from a signal-killed process still lands: {:?}",
        summary.decision
    );
}

#[tokio::test]
async fn test_continue_announcement_never_whitewashes_signal_death() {
    // The F10 gate stays on the `continue` arm: a signal death is a
    // failure even when the process announced `continue` first — a
    // continue may only soften a zero exit, never a kill.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(shell_argv(
            "printf '%s' '{\"decision\":\"continue\"}'; kill -9 $$",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_ne!(
        summary.decision,
        HookDecision::Block,
        "a continue announcement holds no veto: {:?}",
        summary.decision
    );
    assert!(
        summary
            .executions
            .iter()
            .all(|execution| { matches!(execution.status, HookStatus::Failed { .. }) }),
        "the signal death classifies as a failure: {:?}",
        summary.executions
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

#[test]
fn test_stop_blocked_announcement_yields_block_decision_229() {
    test_stop_blocked_announcement_yields_block_decision();
}

#[tokio::test]
async fn test_stop_blocked_announcement_yields_block_decision() {
    // Contract 229 (claude-code parity, 2026-10-02 user decision): `stop`
    // may block — a `blocked` announcement produces `HookDecision::Block`
    // and the announcement's `reason` rides in the status for the
    // continuation loop to re-inject. The old always-continue semantics
    // (079) are retired by the 229 revision of the decision matrix.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::Stop,
        HookCommand::Command(shell_argv(
            "echo '{\"decision\":\"blocked\",\"reason\":\"run the tests\"}'",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::Stop, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Block,
        "stop blocks on a blocked announcement (contract 229)"
    );
    assert_eq!(
        summary.executions[0].status,
        HookStatus::Blocked {
            reason: Some("run the tests".to_owned()),
        },
        "the announcement reason rides the status"
    );
    // The matrix is the single source: `stop`/`subagent_stop` gained the
    // block lever (no rewrite); `stop_failure` stays non-vetoable.
    for event in [HookEvent::Stop, HookEvent::SubagentStop] {
        let decisions = crate::event::allowed_decisions(event);
        assert!(decisions.can_block && !decisions.can_rewrite);
    }
    assert!(
        !crate::event::allowed_decisions(HookEvent::StopFailure).can_block,
        "a failed stop has nothing to continue from"
    );
}

#[test]
fn test_hook_event_vocabulary_is_twenty_three_232() {
    test_hook_event_vocabulary_is_twenty_three();
}

#[test]
fn test_hook_event_vocabulary_is_twenty_three_230() {
    test_hook_event_vocabulary_is_twenty_three();
}

#[tokio::test]
async fn test_hook_event_vocabulary_is_twenty_three() {
    // Contract 232: the vocabulary grows 22 → 23 — dir_added joins (the
    // /add-dir apply face is its single producer; see the core
    // dispatch-table guard). Contract 230 grew 21 → 22.
    let all = HookEvent::all();
    assert_eq!(all.len(), 23);
    let names: Vec<&str> = all.iter().map(|event| event.as_str()).collect();
    for name in [
        "post_tool_batch",
        "notification",
        "task_created",
        "task_completed",
        "file_changed",
        "cwd_changed",
        "dir_added",
    ] {
        assert!(names.contains(&name), "missing {name}");
    }
}

#[test]
fn test_partition_is_twenty_one_reachable_two_external_zero_unreachable_232() {
    test_partition_is_twenty_one_reachable_two_external_zero_unreachable();
}

#[test]
fn test_partition_is_twenty_one_reachable_two_external_zero_unreachable_230() {
    test_partition_is_twenty_one_reachable_two_external_zero_unreachable();
}

#[tokio::test]
async fn test_partition_is_twenty_one_reachable_two_external_zero_unreachable() {
    // Contract 232: three-way partition 21+2+0 — dir_added joins the
    // reachable set (its producer lives in the core apply face, the 230
    // cwd_changed shape); the host-produced pair is unchanged and the
    // unreachable set stays empty.
    let all = HookEvent::all();
    let reachable = crate::event::reachable_events();
    let external = crate::event::externally_produced_events();
    assert_eq!(reachable.len(), 21);
    assert_eq!(external, [HookEvent::ConfigChange, HookEvent::SessionEnd]);
    for event in all {
        let in_reachable = reachable.contains(&event);
        let in_external = external.contains(&event);
        assert!(
            in_reachable ^ in_external,
            "{event:?} must sit in exactly one partition"
        );
    }
}

#[tokio::test]
async fn test_allowed_decisions_dir_added_has_no_levers() {
    // Contract 232: dir_added is a pure notification face — the default
    // zero-lever arm (the 230 cwd_changed shape): a blocked announcement is
    // recorded as Ran, never a veto.
    let decisions = crate::event::allowed_decisions(HookEvent::DirAdded);
    assert!(!decisions.can_block && !decisions.can_rewrite && !decisions.can_feedback);
}

#[tokio::test]
async fn test_allowed_decisions_stop_and_subagent_stop_can_block() {
    // Contract 229: the two continuation-capable faces gain can_block.
    for event in [HookEvent::Stop, HookEvent::SubagentStop] {
        let decisions = crate::event::allowed_decisions(event);
        assert!(decisions.can_block, "{event:?} must be blockable");
        assert!(!decisions.can_rewrite);
        assert!(!decisions.can_feedback);
    }
}

#[tokio::test]
async fn test_allowed_decisions_post_tool_use_can_feedback() {
    // Contract 229: post_tool_use gains the feedback lever only.
    let decisions = crate::event::allowed_decisions(HookEvent::PostToolUse);
    assert!(decisions.can_feedback);
    assert!(!decisions.can_block && !decisions.can_rewrite);
    // Every other event stays feedback-free.
    for event in HookEvent::all() {
        if event == HookEvent::PostToolUse {
            continue;
        }
        assert!(
            !crate::event::allowed_decisions(event).can_feedback,
            "{event:?} must not carry the feedback lever"
        );
    }
}

#[tokio::test]
async fn test_post_tool_use_block_reason_becomes_feedback_decision() {
    // Contract 229: a post_tool_use blocked announcement with a reason is
    // an attachment (claude-code additionalContext parity), not a veto.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PostToolUse,
        HookCommand::Command(shell_argv(
            "echo '{\"decision\":\"blocked\",\"reason\":\"check the diff\"}'",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Feedback("check the diff".to_owned()),
        "block+reason on a feedback face is Feedback"
    );
}

#[tokio::test]
async fn test_post_tool_use_without_feedback_lever_records_ran() {
    // Contract 079 (kept by 229): an event without the lever records the
    // blocked announcement as a plain run — post_compact has no decision
    // leverage at all.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PostCompact,
        HookCommand::Command(shell_argv("echo '{\"decision\":\"blocked\"}'")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostCompact, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Continue);
    assert!(matches!(
        summary.executions[0].status,
        HookStatus::Ran { .. }
    ));
}

#[tokio::test]
async fn test_allowed_decisions_cwd_changed_has_no_levers() {
    // Contract 230: cwd_changed records announcements only — the claude-code
    // output face (watchPaths) has no consumer here and no veto exists.
    let decisions = crate::event::allowed_decisions(HookEvent::CwdChanged);
    assert!(!decisions.can_block);
    assert!(!decisions.can_rewrite);
    assert!(!decisions.can_feedback);
}

#[tokio::test]
async fn test_cwd_changed_block_announcement_records_ran() {
    // Contract 230: a blocked announcement on the lever-free cwd_changed
    // face keeps the 079 semantics — Continue decision, plain Ran record.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::CwdChanged,
        HookCommand::Command(shell_argv("echo '{\"decision\":\"blocked\"}'")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::CwdChanged, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Continue);
    assert!(matches!(
        summary.executions[0].status,
        HookStatus::Ran { .. }
    ));
}

#[tokio::test]
async fn test_http_hook_decision_can_block() {
    // An http hook whose 2xx BODY is a JSON announcement must reach the same
    // parser as a command hook's stdout — the status line no longer prefixes
    // it away (contract 079).
    let (port, server) = http_server_serving(
        "HTTP/1.1 200 OK\r\nContent-Length: 22\r\nConnection: close\r\n\r\n{\"decision\":\"blocked\"}",
    );
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PreToolUse,
            HookCommand::Http(HttpHook {
                url: format!("http://127.0.0.1:{port}/hook"),
                method: "POST".to_owned(),
                headers: Vec::new(),
                body: None,
            }),
        )
        .matching("read"),
    ));
    let runner = HookRunner::new(Arc::new(registry));
    let mut context = ctx();
    context.payload = EventPayload::tool(Some("read".to_owned()));
    let summary = runner
        .run(HookEvent::PreToolUse, &context, Some("read"))
        .await
        .expect("runs");
    server.join().expect("server finishes");
    assert_eq!(
        summary.decision,
        HookDecision::Block,
        "the http announcement blocks like a command hook: {:?}",
        summary.executions[0].status
    );
    assert!(matches!(
        summary.executions[0].status,
        HookStatus::Blocked { .. }
    ));
}

#[tokio::test]
async fn test_http_hook_non_2xx_failed_with_status() {
    // A 500 response is a Failed hook whose message carries the status.
    let (port, server) = http_server_serving(
        "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    );
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Http(HttpHook {
            url: format!("http://127.0.0.1:{port}/hook"),
            method: "POST".to_owned(),
            headers: Vec::new(),
            body: None,
        }),
    )));
    let runner = HookRunner::new(Arc::new(registry));
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    server.join().expect("server finishes");
    let failed_message = match &summary.executions[0].status {
        HookStatus::Failed { message } => message.as_str(),
        _ => "",
    };
    assert!(
        failed_message.contains("500"),
        "non-2xx is a failure carrying the status: {:?}",
        summary.executions[0].status
    );
}

/// Spawns a one-shot HTTP server returning a canned raw response.
fn http_server_serving(response: &'static str) -> (u16, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds ephemeral port");
    let port = listener.local_addr().expect("addr").port();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming().take(1) {
            let Ok(mut stream) = stream else {
                continue;
            };
            let mut buf = [0_u8; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (port, handle)
}

#[test]
fn test_asyncrewake_records_rewake_signal_88() {
    test_asyncrewake_records_rewake_signal();
}

/// Waits until `probe` turns true or the completion window elapses.
async fn wait_for_notice(
    runner: &HookRunner,
    ready: impl Fn(&[crate::runner::HookRewakeNotice]) -> bool,
) -> Vec<crate::runner::HookRewakeNotice> {
    for _ in 0..50 {
        let notices = runner.take_rewake_notices();
        if ready(&notices) {
            return notices;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    runner.take_rewake_notices()
}

/// REQ-SHADOW-041 blocking arm 1: exit code 2 is the blocking spelling.
#[tokio::test]
async fn test_rewake_notice_blocking_exit_two() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("echo guard >&2; exit 2")),
        )
        .mode(HookMode::AsyncRewake),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    let notices = wait_for_notice(&runner, |notices| !notices.is_empty()).await;
    assert_eq!(notices.len(), 1, "one notice drained: {notices:?}");
    assert!(notices[0].blocking, "exit 2 blocks: {notices:?}");
    assert!(
        notices[0].outcome.starts_with("failed:"),
        "the v1 outcome shape is preserved: {}",
        notices[0].outcome
    );
    assert_eq!(notices[0].event, HookEvent::PostToolUse);
    assert!(
        notices[0].label.contains("post_tool_use"),
        "{}",
        notices[0].label
    );
}

/// REQ-SHADOW-041 blocking arm 2: a stdout announcement with
/// `decision=blocked` blocks even at exit 0 (the same strict 013 parser).
#[tokio::test]
async fn test_rewake_notice_blocking_blocked_announcement() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PreToolUse,
            HookCommand::Command(shell_argv(
                "echo '{\"decision\":\"blocked\",\"reason\":\"wakeup\"}'",
            )),
        )
        .mode(HookMode::AsyncRewake),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    let notices = wait_for_notice(&runner, |notices| !notices.is_empty()).await;
    assert_eq!(notices.len(), 1, "one notice drained: {notices:?}");
    assert!(
        notices[0].blocking,
        "a blocked announcement blocks: {notices:?}"
    );
    assert_eq!(
        notices[0].outcome, "ok",
        "exit 0 stays outcome ok: {notices:?}"
    );
}

/// REQ-SHADOW-041: a silent completion still enqueues a notice — every
/// completion is observable — but never claims the wake.
#[tokio::test]
async fn test_rewake_notice_nonblocking_enqueued() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("echo done")),
        )
        .mode(HookMode::AsyncRewake),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    let notices = wait_for_notice(&runner, |notices| !notices.is_empty()).await;
    assert_eq!(notices.len(), 1, "one notice drained: {notices:?}");
    assert!(!notices[0].blocking, "a plain ok never blocks: {notices:?}");
    assert_eq!(notices[0].outcome, "ok");
    let tail = notices[0].output_tail.as_deref().unwrap_or_default();
    assert!(
        tail.contains("done"),
        "the tail carries the output: {tail:?}"
    );
}

/// REQ-SHADOW-041: the queue is bounded (drop-oldest, FIFO survivors) and
/// the drain is take-away — a second drain comes back empty.
#[tokio::test]
async fn test_rewake_notices_bounded_drop_oldest() {
    let mut registry = HookRegistry::new();
    // 260 distinct completions against one cap: exactly 256 distinct
    // survivors, drain take-away (the four dropped are whichever arrived
    // first — the scheduler owns arrival order).
    // Each completion stamps its own marker directory entry: readiness is
    // DERIVED (260 markers exist), never a wall-clock guess — a fixed
    // grace window lost this race under lifecycle's serialized-cargo load.
    let done_dir = std::env::temp_dir().join(format!(
        "rewake-bounded-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&done_dir).expect("marker dir creates");
    for index in 0..260 {
        registry.add(Hook::new(
            HookSpec::new(
                HookEvent::PostToolUse,
                HookCommand::Command(shell_argv(&format!(
                    "echo m{index} && mkdir {}",
                    done_dir.join(index.to_string()).display()
                ))),
            )
            .mode(HookMode::AsyncRewake),
        ));
    }
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    // Readiness: every one of the 260 completions stamped its marker —
    // the notice queue is final the moment the count reaches 260.
    for _ in 0..600 {
        if std::fs::read_dir(&done_dir).map_or(0, std::iter::Iterator::count) == 260 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let stamped = std::fs::read_dir(&done_dir).map_or(0, std::iter::Iterator::count);
    assert_eq!(stamped, 260, "every completion landed");
    // The marker is stamped by the CHILD; the record + notice pushes ride
    // the task continuation polled AFTER the child exit. Yield so every
    // finished child's continuation has run — the continuation holds no
    // further await, so these yields are a barrier, not a timing bet.
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
    assert_eq!(summary.rewakes.len(), 256, "the record store saturated");
    let _ = std::fs::remove_dir_all(&done_dir);
    let notices = runner.take_rewake_notices();
    assert_eq!(
        notices.len(),
        256,
        "the queue holds exactly the cap: {}",
        notices.len()
    );
    // The survivors are 256 DISTINCT completions — whichever four ARRIVED
    // first were the ones dropped (arrival order is the scheduler's, not
    // the spawn order's; the cap degrades the oldest by arrival). The
    // insertion-order drop-oldest face is pinned deterministically by
    // `test_push_rewake_notice_drops_oldest_in_insertion_order` — a
    // positional m4/m259 assertion here was a scheduling bet that lost its
    // race under load.
    let mut markers: Vec<usize> = notices
        .iter()
        .filter_map(|notice| {
            notice.output_tail.as_deref().and_then(|tail| {
                tail.trim()
                    .strip_prefix('m')
                    .and_then(|rest| rest.parse::<usize>().ok())
            })
        })
        .collect();
    markers.sort_unstable();
    markers.dedup();
    assert_eq!(markers.len(), 256, "256 distinct survivors: {markers:?}");
    assert!(
        runner.take_rewake_notices().is_empty(),
        "the drain is take-away"
    );
}

/// REQ-SHADOW-041: the drop-oldest discipline is by INSERTION order — the
/// first arrivals past the cap are the ones dropped, the FIFO survivors
/// hold. Deterministic here because the pushes are sequenced; the 260-hook
/// integration test above cannot pin arrival order (the scheduler owns
/// completion order).
#[test]
fn test_push_rewake_notice_drops_oldest_in_insertion_order() {
    let store = std::sync::Mutex::new(Vec::new());
    for index in 0..(crate::runner::REWAKE_NOTICE_CAP + 4) {
        crate::runner::push_rewake_notice(
            &store,
            crate::runner::HookRewakeNotice {
                label: format!("m{index}"),
                event: HookEvent::PostToolUse,
                outcome: "ok".to_owned(),
                blocking: false,
                output_tail: None,
            },
        );
    }
    let notices = store
        .lock()
        .map(|notices| notices.clone())
        .unwrap_or_default();
    assert_eq!(notices.len(), crate::runner::REWAKE_NOTICE_CAP);
    assert_eq!(notices[0].label, "m4", "the four oldest arrivals dropped");
    assert_eq!(
        notices[crate::runner::REWAKE_NOTICE_CAP - 1].label,
        format!("m{}", crate::runner::REWAKE_NOTICE_CAP + 3),
        "the newest survives"
    );
}

/// REQ-SHADOW-041: the tail is byte-capped on a char boundary and passes
/// the protocol value-level wash — both through the real completion path
/// and through the tail builder directly.
#[tokio::test]
async fn test_rewake_notice_output_tail_capped_redacted() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("echo 'api_key=sk-tailsecret'")),
        )
        .mode(HookMode::AsyncRewake),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    let notices = wait_for_notice(&runner, |notices| !notices.is_empty()).await;
    let tail = notices[0].output_tail.as_deref().unwrap_or_default();
    assert!(
        !tail.contains("sk-tailsecret"),
        "the tail is washed: {tail:?}"
    );
    assert!(
        tail.contains("api_key"),
        "the key name survives the wash: {tail:?}"
    );

    // Cap face: a 3-byte-char multibyte string proves the char-boundary cut.
    let big = "日".repeat(crate::runner::REWAKE_OUTPUT_TAIL_CAP_BYTES / 3 + 10);
    let capped = crate::runner::rewake_output_tail(&big, "").expect("non-empty tail");
    assert!(capped.len() <= crate::runner::REWAKE_OUTPUT_TAIL_CAP_BYTES);
    assert!(
        capped.chars().all(|ch| ch == '日'),
        "no split code point: {capped:?}"
    );
    assert!(
        crate::runner::rewake_output_tail("", "").is_none(),
        "no output means no tail"
    );

    // Wash-before-cap: a value straddling the cut boundary is washed WHOLE
    // first — a cap-first order would sever the key from its value and the
    // tail would carry the secret raw with no key prefix left to match.
    let straddling = format!(
        "api_key=sk-{}",
        "x".repeat(crate::runner::REWAKE_OUTPUT_TAIL_CAP_BYTES * 2,)
    );
    let tail = crate::runner::rewake_output_tail(&straddling, "").expect("non-empty tail");
    assert!(
        !tail.contains("xxxx"),
        "the straddling value never reaches the tail raw: {tail:?}"
    );
    assert!(tail.contains("api_key"), "{tail:?}");
}

#[tokio::test]
async fn test_asyncrewake_records_rewake_signal() {
    // asyncrewake: the record surfaces after background completion — the run
    // itself returns without waiting (contract 085), so the test reads the
    // summary snapshot after a completion window. Assertion semantics from
    // 079 (one record, "ok" outcome, right event) are unchanged.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("echo done")),
        )
        .mode(HookMode::AsyncRewake),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Continue);
    assert_eq!(
        summary.executions[0].status,
        HookStatus::SpawnedAsync,
        "the execution itself is still recorded as background"
    );
    // Completion window: the record lands after the background hook finishes.
    for _ in 0..50 {
        if summary.rewakes.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let rewakes = summary.rewakes.snapshot();
    assert_eq!(rewakes.len(), 1, "one rewake signal surfaced");
    assert_eq!(rewakes[0].outcome, "ok");
    assert_eq!(rewakes[0].event, HookEvent::PostToolUse);
}

#[test]
fn test_plain_async_no_rewake_85() {
    test_plain_async_no_rewake();
}

#[tokio::test]
async fn test_plain_async_no_rewake() {
    // Plain async stays fire-and-forget: no rewake record is produced.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("echo done")),
        )
        .mode(HookMode::Async),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        summary.rewakes.is_empty(),
        "plain async produces no rewake: {:?}",
        summary.rewakes.snapshot()
    );
}

#[tokio::test]
async fn test_asyncrewake_dispatch_nonblocking() {
    // Family state 1 (contract 085): dispatching an asyncrewake hook never
    // blocks the host run — a hook sleeping far longer than the run budget
    // must not serialize the run into a synchronous wait. A guard reads the
    // dispatch_async doc comment: no absolute "never blocks" style claim may
    // contradict the read-time-snapshot code.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("/bin/sleep 1")),
        )
        .mode(HookMode::AsyncRewake)
        .timeout(Duration::from_secs(5)),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let started = std::time::Instant::now();
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "run returns without waiting for the 1s background hook: {:?} ms",
        started.elapsed().as_millis()
    );
    assert_eq!(
        summary.executions[0].status,
        HookStatus::SpawnedAsync,
        "dispatch records SpawnedAsync immediately"
    );

    // Guard: the dispatch_async doc comment describes the read-time-snapshot
    // semantics and carries no absolute contradiction of the code.
    let source = include_str!("runner.rs");
    let before_fn = source.split("fn dispatch_async").next().unwrap_or(source);
    let doc: Vec<&str> = before_fn
        .lines()
        .rev()
        .take_while(|line| line.trim_start().starts_with("///"))
        .collect();
    let doc = doc.iter().rev().copied().collect::<Vec<_>>().join("\n");
    assert!(
        !doc.contains("never blocks the flow"),
        "dispatch_async doc must not claim an absolute non-blocking that the code contradicts"
    );
}

#[tokio::test]
async fn test_asyncrewake_record_arrives_after_completion() {
    // Family state 2 (contract 085): the record is appended by the spawned
    // task on completion — after the host's run returned, a later read of the
    // shared summary observes it (read-time snapshot). Plain-async control
    // group in the same family: no record ever arrives.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("/bin/sleep 0.1; echo done")),
        )
        .mode(HookMode::AsyncRewake)
        .timeout(Duration::from_secs(5)),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        summary.rewakes.is_empty(),
        "at run-return time the 100ms hook has not completed yet"
    );
    // Wait past the background completion, then read the snapshot again.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let rewakes = summary.rewakes.snapshot();
    assert_eq!(rewakes.len(), 1, "record arrives after completion");
    assert_eq!(rewakes[0].event, HookEvent::PostToolUse);
    assert_eq!(rewakes[0].outcome, "ok");
    assert!(rewakes[0].matcher.is_none(), "no matcher configured");
}

#[test]
fn test_asyncrewake_failure_and_timeout_outcomes_88dup4() {
    test_asyncrewake_failure_and_timeout_outcomes();
}

#[test]
fn test_asyncrewake_failure_and_timeout_outcomes_88dup3() {
    test_asyncrewake_failure_and_timeout_outcomes();
}

#[test]
fn test_asyncrewake_failure_and_timeout_outcomes_88dup2() {
    test_asyncrewake_failure_and_timeout_outcomes();
}

#[test]
fn test_asyncrewake_failure_and_timeout_outcomes_88() {
    test_asyncrewake_failure_and_timeout_outcomes();
}

#[tokio::test]
async fn test_asyncrewake_failure_and_timeout_outcomes() {
    // Four-state family (contracts 085 + 088): background signal death,
    // non-zero exit, clean exit and timeout each land in their outcome
    // family — `failed:` with the signal-death wording, `failed:` with the
    // exit-status wording, exact `ok`, and `timeout after` — and none of
    // them escalate into the decision (async hooks do not block, contract
    // 013). The signal-death state is the 088 alignment: a `None` exit code
    // used to be misrecorded as `ok`.
    let mut registry = HookRegistry::new();
    // Signal death: `kill -9 $$` inside the hook's own shell kills the hook
    // process itself (no exit code). The wrapping shell must NOT be a second
    // `sh -c` layer — a shell whose CHILD dies to a signal exits 128+sig and
    // the state collapses into the non-zero-exit family. On Windows a signal
    // death cannot be reliably produced; the slot falls back to a plain
    // non-zero exit so the `failed:` family stays covered there.
    let signal_death = if cfg!(unix) { "kill -9 $$" } else { "exit 1" };
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv(signal_death)),
        )
        .mode(HookMode::AsyncRewake),
    ));
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("sh -c 'exit 3'")),
        )
        .mode(HookMode::AsyncRewake),
    ));
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("exit 0")),
        )
        .mode(HookMode::AsyncRewake),
    ));
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv("/bin/sleep 1")),
        )
        .mode(HookMode::AsyncRewake)
        .timeout(Duration::from_millis(100)),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    // Completion window for all four background hooks to settle.
    for _ in 0..100 {
        if summary.rewakes.len() == 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let rewakes = summary.rewakes.snapshot();
    assert_eq!(rewakes.len(), 4, "all four records surface: {rewakes:?}");
    // State 1: signal death (no exit code) is a failure carrying the
    // signal-death wording — never `ok`.
    assert!(
        rewakes
            .iter()
            .any(|record| record.outcome.starts_with("failed:")
                && record.outcome.contains("died to a signal")),
        "signal death keeps the `failed:` + signal-death family: {rewakes:?}"
    );
    assert!(
        rewakes
            .iter()
            .filter(|record| record.outcome == "ok")
            .count()
            == 1,
        "exactly the clean-exit hook records `ok`: {rewakes:?}"
    );
    // State 2: non-zero exit is a failure naming the status.
    assert!(
        rewakes
            .iter()
            .any(|record| record.outcome.starts_with("failed:")
                && record.outcome.contains("exited with status")),
        "non-zero exit keeps the `failed:` + status family: {rewakes:?}"
    );
    // State 4: timeout keeps its family.
    assert!(
        rewakes
            .iter()
            .any(|record| record.outcome.starts_with("timeout after")),
        "timeout outcome keeps the `timeout after` family: {rewakes:?}"
    );
    assert_eq!(
        summary.decision,
        HookDecision::Continue,
        "background outcomes never escalate into the decision"
    );
}

#[test]
fn test_async_classification_single_source() {
    // Structural guard (contract 088): the AsyncTask run path must not
    // reintroduce the `Some(0) | None` pattern (a signal death classified as
    // success), and the sync/async classification must share one truth —
    // both paths consume `exit_failure_message`.
    let source = include_str!("runner.rs");
    // Same LAST-`#[cfg(test)]` boundary discipline as the kill-tree guard
    // above: a first-boundary split would truncate the scan on any test
    // seam embedded in the production region.
    let non_test = source
        .rfind("#[cfg(test)]")
        .map_or(source, |pos| &source[..pos]);
    assert!(
        !non_test.contains("Some(0) | None"),
        "AsyncTask::run must classify a missing exit code (signal death) as a failure, not Ok — the `Some(0) | None` pattern is forbidden"
    );
    assert!(
        non_test.contains("fn exit_failure_message"),
        "the shared classification truth `exit_failure_message` must exist"
    );
    // Both the sync interpret path and the async run path consume the shared
    // classification (no third re-implementation).
    let interpret_consumes = non_test
        .split("fn interpret")
        .nth(1)
        .and_then(|rest| rest.split("\nfn ").next())
        .unwrap_or("")
        .contains("exit_failure_message");
    assert!(
        interpret_consumes,
        "sync `interpret` consumes the shared classification"
    );
    let async_consumes = non_test
        .split("impl AsyncTask")
        .nth(1)
        .and_then(|rest| rest.split("\nimpl ").next())
        .unwrap_or("")
        .contains("exit_failure_message");
    assert!(
        async_consumes,
        "AsyncTask::run consumes the shared classification (no second copy)"
    );
}

/// Writes a cross-platform bare-name hook executable into `dir`.
fn write_dummy_hook(dir: &std::path::Path) {
    #[cfg(unix)]
    {
        let script = dir.join("dummy-hook");
        std::fs::write(&script, "#!/bin/sh\necho seeded\n").expect("script writes");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    #[cfg(windows)]
    {
        std::fs::write(dir.join("dummy-hook.bat"), "@echo seeded\r\n").expect("bat writes");
    }
}

#[test]
fn test_hook_bare_name_resolves_via_seeded_path_79() {
    test_hook_bare_name_resolves_via_seeded_path();
}

#[test]
fn test_hook_bare_name_resolves_via_seeded_path() {
    // After env_clear, PATH is seeded so a bare program name resolves even
    // when the whitelist does not include PATH (contract 079). The seed
    // reads the CURRENT process environment (the operational minimum is
    // whatever the host carries), so the test prepends the script directory
    // to the live PATH under a lock — the same discipline as the platform
    // module's HOME-swap tests.
    static PATH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _path_guard = PATH_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let dir = std::env::temp_dir().join(format!("shadow-hook-path-{}", std::process::id()));
    let _dir_guard = TempPathGuard(dir.clone());
    std::fs::create_dir_all(&dir).expect("dir creates");
    write_dummy_hook(&dir);
    let program = if cfg!(windows) {
        "dummy-hook.bat".to_owned()
    } else {
        "dummy-hook".to_owned()
    };
    let path_sep = if cfg!(windows) { ";" } else { ":" };
    let original = std::env::var("PATH").unwrap_or_default();
    let patched = format!("{}{path_sep}{}", dir.display(), original);
    // SAFETY: single-threaded relative to PATH for the duration of this
    // test (PATH_LOCK serializes the sibling PATH-mutating tests).
    unsafe { std::env::set_var("PATH", &patched) };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut registry = HookRegistry::new();
        registry.add(Hook::new(HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(vec![program.clone()]),
        )));
        let runner = runner_with_env(registry, BTreeMap::new());
        tokio::runtime::Runtime::new()
            .expect("runtime builds")
            .block_on(runner.run(HookEvent::SessionStart, &ctx(), None))
    }));
    // SAFETY: see above.
    unsafe { std::env::set_var("PATH", &original) };
    let summary = result.expect("probe unwinds cleanly").expect("runs");
    let ran_stdout = match &summary.executions[0].status {
        HookStatus::Ran { stdout, .. } => stdout.as_str(),
        _ => "",
    };
    assert!(
        ran_stdout.contains("seeded"),
        "the bare name resolved via the seeded PATH: {:?}",
        summary.executions[0].status
    );
}

/// The grandchild probe token for [`test_hook_timeout_kills_process_group`].
///
/// `pgrep -f` is a SUBSTRING match, so a bare `sleep 300` observes every other
/// process on the machine that happens to carry that string — including a
/// concurrently running copy of a sibling test, and a developer's own shell.
/// The M1.4 alias split already paid for this lesson in shadow-sandbox (see
/// `test_sandbox_unbounded_output_capped_with_magic`): each instance gets its
/// own token, and the token is neither a prefix nor a suffix of any existing
/// magic string.
const PROCESS_GROUP_PROBE_TOKEN: &str = "hooks-pgroup-tk";

#[cfg(unix)]
#[tokio::test]
async fn test_hook_timeout_kills_process_group() {
    // `sh -c "sleep N &"` survives its parent shell; the timeout must kill the
    // whole process group so no grandchild outlives the hook (contract 079,
    // aligned with the shadow-lua process module).
    //
    // `#[cfg(unix)]` because the two things this test is built from are
    // unix-only: `sh -c` (Windows runs `cmd /C`) and `pgrep`. Ungated, the test
    // failed to COMPILE-or-run on Windows for reasons that have nothing to do
    // with the invariant — the platform kill path is exercised by the
    // job-object arm of the same guard and has its own suite there.
    let script =
        format!("sh -c 'while :; do sleep 1; done #{PROCESS_GROUP_PROBE_TOKEN}' & sleep 4000");
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv(&script)),
        )
        .timeout(Duration::from_millis(500)),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.executions[0].status, HookStatus::TimedOut);
    // The probe observes the BACKGROUNDED shell — a grandchild of the hook's
    // own `sh -c`, whose argv carries the token inside the `-c` string. That is
    // the whole point: the direct child is reaped by `kill_on_drop` alone, so
    // only a surviving GRANDCHILD can prove the process-GROUP kill.
    //
    // A single fixed-delay snapshot raced the teardown under load (it flapped
    // red on a machine whose scheduler was busy). The observation is therefore
    // a bounded poll: the kill is still required, the deadline is just generous
    // enough that the assertion measures survival rather than timing.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let output = std::process::Command::new("pgrep")
            .arg("-af")
            .arg(PROCESS_GROUP_PROBE_TOKEN)
            .output()
            .expect("pgrep runs");
        let alive = String::from_utf8_lossy(&output.stdout).into_owned();
        // `pgrep -af` prints the command line too, so a leftover is identified
        // in the failure message instead of arriving as a bare pid.
        let alive = alive
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" | ");
        if alive.is_empty() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "a grandchild carrying `{PROCESS_GROUP_PROBE_TOKEN}` outlived the timeout: {alive}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn test_signal_death_with_continue_announcement_is_failure() {
    // Contract 184 F10: a hook that prints a `continue` announcement and then
    // dies to a signal is a FAILURE — the announcement softens a zero exit,
    // never a missing one.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(shell_argv("echo '{\"decision\":\"continue\"}'; kill -9 $$")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let mut context = ctx();
    context.payload = EventPayload::tool(Some("read".to_owned()));
    let summary = runner
        .run(HookEvent::PreToolUse, &context, Some("read"))
        .await
        .expect("runs");
    assert!(
        matches!(&summary.executions[0].status, HookStatus::Failed { .. }),
        "signal death with a continue announcement is a failure: {:?}",
        summary.executions[0].status
    );
}

#[tokio::test]
async fn test_block_alias_accepted_as_blocked() {
    // Contract 013 review fix: `block` is claude-code's announcement
    // spelling — an alias of `blocked`, same judgment on every face. The
    // pre-fix shape classified a CC-shaped stop hook as a plain Ran (exit
    // 0) with zero diagnostics, so the continuation never fired.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::Stop,
        HookCommand::Command(shell_argv(
            "echo '{\"decision\":\"block\",\"reason\":\"run tests\"}'",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::Stop, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(
        summary.decision,
        HookDecision::Block,
        "the CC spelling blocks like `blocked`"
    );
    let blocked = summary
        .executions
        .iter()
        .any(|execution| matches!(execution.status, HookStatus::Blocked { .. }));
    assert!(blocked, "the status carries the blocked classification");

    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PostToolUse,
        HookCommand::Command(shell_argv(
            "echo '{\"decision\":\"block\",\"reason\":\"check the diff\"}'",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        matches!(&summary.decision, HookDecision::Feedback(reason) if reason == "check the diff"),
        "the CC spelling attaches feedback on the feedback face: {:?}",
        summary.decision
    );
}

#[tokio::test]
async fn test_multiple_feedback_hooks_accumulate() {
    // Contract 079 review fix: multiple post_tool_use hooks' feedbacks
    // ACCUMULATE — the pre-fix single-value overwrite silently dropped
    // every earlier hook's reason (CC additionalContext attaches all).
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PostToolUse,
        HookCommand::Command(shell_argv(
            "echo '{\"decision\":\"blocked\",\"reason\":\"check the diff\"}'",
        )),
    )));
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PostToolUse,
        HookCommand::Command(shell_argv(
            "echo '{\"decision\":\"blocked\",\"reason\":\"run the tests\"}'",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        matches!(
            &summary.decision,
            HookDecision::Feedback(reason)
                if reason.contains("check the diff") && reason.contains("run the tests")
        ),
        "both reasons ride the aggregated decision: {:?}",
        summary.decision
    );
}

#[tokio::test]
async fn test_continue_on_block_keeps_feedback() {
    // Contract 079 review fix (arm order): the feedback arm outranks the
    // soft-fail arm — on a can_feedback face the attachment is not a veto,
    // so a continueOnBlock config must not swallow it.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PostToolUse,
            HookCommand::Command(shell_argv(
                "echo '{\"decision\":\"blocked\",\"reason\":\"check the diff\"}'",
            )),
        )
        .continue_on_block(),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::PostToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert!(
        matches!(
            &summary.decision,
            HookDecision::Feedback(reason) if reason == "check the diff"
        ),
        "the attachment survives continueOnBlock: {:?}",
        summary.decision
    );
}

#[tokio::test]
async fn test_block_decision_sticky_across_hooks() {
    // Contract 079 review fix: Block is sticky — the first hook's block
    // survives a later hook that decides nothing (the overwrite shape could
    // soften a veto depending on arm order).
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::Stop,
        HookCommand::Command(shell_argv(
            "echo '{\"decision\":\"blocked\",\"reason\":\"run tests\"}'",
        )),
    )));
    registry.add(Hook::new(HookSpec::new(
        HookEvent::Stop,
        HookCommand::Command(shell_argv("echo plain")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let summary = runner
        .run(HookEvent::Stop, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Block);
}

#[test]
fn test_post_tool_use_unparseable_stdout_diagnosed() {
    // Contract 184 review fix: the diagnosis predicate covers the feedback
    // lever — a post_tool_use hook's noisy stdout can bury an attachment
    // exactly like a veto attempt gets buried on the block faces.
    assert!(crate::runner::announcement_diagnosis_needed_parsed(
        HookEvent::PostToolUse,
        "human readable noise\n{\"decision\":\"blocked\"}",
        parse_announcement_for_test("human readable noise\n{\"decision\":\"blocked\"}").as_ref(),
    ));
    assert!(crate::runner::announcement_diagnosis_needed_parsed(
        HookEvent::Stop,
        "noise only",
        parse_announcement_for_test("noise only").as_ref(),
    ));
    assert!(
        !crate::runner::announcement_diagnosis_needed_parsed(
            HookEvent::PostCompact,
            "noise only",
            parse_announcement_for_test("noise only").as_ref(),
        ),
        "a zero-leverage face has nothing to diagnose"
    );
    assert!(
        !crate::runner::announcement_diagnosis_needed_parsed(
            HookEvent::Stop,
            "{\"decision\":\"blocked\"}",
            parse_announcement_for_test("{\"decision\":\"blocked\"}").as_ref(),
        ),
        "a parseable announcement needs no diagnosis"
    );
}

#[test]
fn test_unknown_decision_value_diagnosed() {
    // Contract 184 review fix: an announcement whose decision value sits
    // outside the vocabulary surfaces for diagnosis instead of silently
    // falling through to the exit-code classification.
    assert!(crate::runner::announcement_decision_unknown_parsed(
        HookEvent::Stop,
        parse_announcement_for_test("{\"decision\":\"deny\",\"reason\":\"x\"}").as_ref(),
    ));
    assert!(
        !crate::runner::announcement_decision_unknown_parsed(
            HookEvent::Stop,
            parse_announcement_for_test("{\"decision\":\"blocked\"}").as_ref(),
        ),
        "the shadow spelling is in the vocabulary"
    );
    assert!(
        !crate::runner::announcement_decision_unknown_parsed(
            HookEvent::Stop,
            parse_announcement_for_test("{\"decision\":\"block\"}").as_ref(),
        ),
        "the CC alias is in the vocabulary"
    );
    assert!(
        !crate::runner::announcement_decision_unknown_parsed(
            HookEvent::PostCompact,
            parse_announcement_for_test("{\"decision\":\"deny\"}").as_ref(),
        ),
        "a zero-leverage face ignores decisions entirely"
    );
    assert!(
        !crate::runner::announcement_decision_unknown_parsed(
            HookEvent::Stop,
            parse_announcement_for_test("not json at all").as_ref(),
        ),
        "an unparseable stdout belongs to the noisy-stdout diagnosis"
    );
}

#[tokio::test]
async fn test_async_cwd_changed_carries_payload() {
    // Contract 230 review fix: the background envelope must carry the
    // old/new payload. The pre-fix shape rebuilt the context in the spawned
    // task and wrote `None` for both, so an async-mode cwd_changed hook saw
    // null keys and no env while the sync face carried real values. The
    // envelope now moves the dispatch context wholesale, so the payload
    // cannot be dropped on the background path.
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let marker =
        std::env::temp_dir().join(format!("shadow-hook-async-cwd-{}-{n}", std::process::id()));
    let _marker_guard = TempPathGuard(marker.clone());
    let _ = std::fs::remove_file(&marker);

    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::CwdChanged,
            HookCommand::Command(shell_argv(&format!("cat > {}", marker.display()))),
        )
        .mode(HookMode::Async),
    ));
    let runner = runner_with_env(registry, BTreeMap::new());
    let mut context = ctx();
    context.payload = EventPayload::CwdChanged {
        from: std::path::PathBuf::from("/from"),
        to: std::path::PathBuf::from("/to"),
    };
    let _summary = runner
        .run(HookEvent::CwdChanged, &context, None)
        .await
        .expect("dispatches");
    // Wait for the DOCUMENT, not the file: `cat > marker` opens (creates)
    // the file before the stdin write lands, so under load the existence
    // poll used to read an empty document and fail the parse.
    let mut recorded = String::new();
    for _ in 0..500 {
        if let Ok(text) = std::fs::read_to_string(&marker)
            && !text.trim().is_empty()
        {
            recorded = text;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let payload: serde_json::Value = serde_json::from_str(recorded.trim()).expect("one document");
    assert_eq!(payload["old_cwd"], "/from", "old_cwd rides: {payload}");
    assert_eq!(payload["new_cwd"], "/to", "new_cwd rides: {payload}");
}

// ---- REQ-SHADOW-040-HOOKS: vault references in hook env / HTTP headers ----

/// A map-backed `vault://` resolver for hermetic tests.
#[derive(Debug)]
struct MapResolver(BTreeMap<String, String>);

impl crate::VaultResolver for MapResolver {
    fn resolve(&self, reference: &shadow_vault::VaultReference) -> Result<String, String> {
        self.0
            .get(&reference.to_string())
            .cloned()
            .ok_or_else(|| format!("no entry {reference}"))
    }
}

#[tokio::test]
async fn test_hook_env_vault_reference_resolved() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv("test -n \"$HOOK_TOKEN\" && echo token-present")),
        )
        .with_env_vars(vec![(
            "HOOK_TOKEN".to_owned(),
            "vault://user/hook-token".to_owned(),
        )]),
    ));
    let runner = runner_with_env(registry, BTreeMap::new()).with_vault(Arc::new(MapResolver(
        BTreeMap::from([("vault://user/hook-token".to_owned(), "tok-1".to_owned())]),
    )));
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Continue);
    assert!(matches!(
        summary.executions[0].status,
        HookStatus::Ran {
            exit_code: Some(0),
            ..
        }
    ));
}

#[test]
fn test_http_hook_header_vault_reference_resolved() {
    // The dispatch loop resolves each header value through the SAME single
    // source before the request leaves; this mirrors that loop over a
    // reference-valued header and a plain one.
    let vault = Arc::new(MapResolver(BTreeMap::from([(
        "vault://user/tok".to_owned(),
        "tok-2".to_owned(),
    )])));
    let mut headers = vec![
        ("Authorization".to_owned(), "vault://user/tok".to_owned()),
        ("X-Plain".to_owned(), "raw-value".to_owned()),
    ];
    let resolver: Arc<dyn crate::VaultResolver> = vault;
    for (_, value) in &mut headers {
        *value = crate::runner::resolve_secret_value(value, Some(&resolver))
            .expect("header values resolve");
    }
    assert_eq!(
        headers[0].1, "tok-2",
        "the reference header carries the resolved value"
    );
    assert_eq!(
        headers[1].1, "raw-value",
        "a plain header is byte-identical"
    );
}

#[tokio::test]
async fn test_hook_unknown_vault_reference_follows_failure_policy() {
    // continue policy: the resolution failure rides the normal failed-hook
    // path — the execution records Failed (naming the REFERENCE, never a
    // value) and the operation continues.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv("echo hi")),
        )
        .with_env_vars(vec![(
            "HOOK_TOKEN".to_owned(),
            "vault://user/missing".to_owned(),
        )]),
    ));
    let runner = runner_with_env(registry, BTreeMap::new())
        .with_vault(Arc::new(MapResolver(BTreeMap::new())));
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Continue);
    assert!(matches!(
        summary.executions[0].status,
        HookStatus::Failed { .. }
    ));
    let message = match &summary.executions[0].status {
        HookStatus::Failed { message } => message.clone(),
        other => panic!("expected Failed, got {other:?}"),
    };
    assert!(message.contains("vault://user/missing"), "{message}");
    assert!(
        !message.contains("tok-"),
        "no resolved value may surface: {message}"
    );

    // block policy: the same resolution failure vetoes the operation.
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv("echo hi")),
        )
        .failure(FailurePolicy::FailedAbort)
        .with_env_vars(vec![(
            "HOOK_TOKEN".to_owned(),
            "vault://user/missing".to_owned(),
        )]),
    ));
    let runner = runner_with_env(registry, BTreeMap::new())
        .with_vault(Arc::new(MapResolver(BTreeMap::new())));
    let summary = runner
        .run(HookEvent::SessionStart, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Block);
}

#[test]
fn test_hook_non_reference_value_unchanged() {
    // No resolver installed: a plain value is byte-identical; only
    // reference intent consults (and can fail on) the resolver.
    assert_eq!(
        crate::runner::resolve_secret_value("plain-value", None).expect("passes through"),
        "plain-value"
    );
    assert_eq!(
        crate::runner::resolve_secret_value("TOKEN=abc", None).expect("passes through"),
        "TOKEN=abc"
    );
    // Reference intent without a resolver: classified, reference named.
    let err = crate::runner::resolve_secret_value("vault://user/k", None)
        .expect_err("reference intent needs a resolver");
    assert!(err.contains("vault://user/k"), "{err}");
}
// REQ-SHADOW-042-HOOKS scenario pins: the session identity export face. The
// hook command echoes the variable under test; the `Ran` stdout carries the
// value, so each scenario asserts the exact export (and the absence arms
// assert the empty stdout — the key was never set, not set empty).

#[tokio::test]
async fn test_hook_env_session_id_exported() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::SessionStart,
        HookCommand::Command(shell_argv("echo $SHADOW_SESSION_ID")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let context = HookContext {
        cwd: std::env::temp_dir(),
        session_id: Some("sess-42".to_owned()),
        ..Default::default()
    };
    let summary = runner
        .run(HookEvent::SessionStart, &context, None)
        .await
        .expect("dispatches");
    let HookStatus::Ran { stdout, .. } = &summary.executions[0].status else {
        panic!("expected a ran execution");
    };
    assert_eq!(stdout.trim(), "sess-42", "the id rides SHADOW_SESSION_ID");
}

#[tokio::test]
async fn test_hook_env_effort_conditional() {
    for (effort, expected) in [(Some("high".to_owned()), "high"), (None, "")] {
        let mut registry = HookRegistry::new();
        registry.add(Hook::new(HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv("echo $SHADOW_EFFORT")),
        )));
        let runner = runner_with_env(registry, BTreeMap::new());
        let context = HookContext {
            cwd: std::env::temp_dir(),
            effort,
            ..Default::default()
        };
        let summary = runner
            .run(HookEvent::SessionStart, &context, None)
            .await
            .expect("dispatches");
        let HookStatus::Ran { stdout, .. } = &summary.executions[0].status else {
            panic!("expected a ran execution");
        };
        assert_eq!(stdout.trim(), expected, "effort exports only when present");
    }
}

#[tokio::test]
async fn test_hook_env_subagent_marker() {
    for (subagent, expected) in [(true, "1"), (false, "")] {
        let mut registry = HookRegistry::new();
        registry.add(Hook::new(HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv("echo $SHADOW_SUBAGENT")),
        )));
        let runner = runner_with_env(registry, BTreeMap::new());
        let context = HookContext {
            cwd: std::env::temp_dir(),
            subagent,
            ..Default::default()
        };
        let summary = runner
            .run(HookEvent::SessionStart, &context, None)
            .await
            .expect("dispatches");
        let HookStatus::Ran { stdout, .. } = &summary.executions[0].status else {
            panic!("expected a ran execution");
        };
        assert_eq!(
            stdout.trim(),
            expected,
            "the subagent marker exports by presence"
        );
    }
}

#[tokio::test]
async fn test_hook_env_file_exported_when_session_env_enabled() {
    let dir = std::env::temp_dir().join("shadow-042-envfile-test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("session env dir created");
    let mut registry = HookRegistry::new();
    // Two SessionStart hooks: each gets its OWN file slot (the index pairs
    // the event) — no shared inode race.
    for cmd in ["echo $SHADOW_ENV_FILE", "echo ${SHADOW_ENV_FILE##*/}"] {
        registry.add(Hook::new(HookSpec::new(
            HookEvent::SessionStart,
            HookCommand::Command(shell_argv(cmd)),
        )));
    }
    let runner = runner_with_env(registry, BTreeMap::new());
    let context = HookContext {
        cwd: std::env::temp_dir(),
        session_env_dir: Some(dir.clone()),
        ..Default::default()
    };
    let summary = runner
        .run(HookEvent::SessionStart, &context, None)
        .await
        .expect("dispatches");
    let HookStatus::Ran { stdout, .. } = &summary.executions[0].status else {
        panic!("expected a ran execution");
    };
    let exported = std::path::PathBuf::from(stdout.trim());
    assert_eq!(
        exported,
        dir.join("session_start-hook-0.sh"),
        "hook 0 points at its own slot"
    );
    let HookStatus::Ran { stdout, .. } = &summary.executions[1].status else {
        panic!("expected a ran execution");
    };
    assert_eq!(
        stdout.trim(),
        "session_start-hook-1.sh",
        "hook 1 pairs index 1"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn test_hook_env_file_absent_by_default() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::SessionStart,
        HookCommand::Command(shell_argv("echo x${SHADOW_ENV_FILE}x")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let context = HookContext {
        cwd: std::env::temp_dir(),
        ..Default::default()
    };
    let summary = runner
        .run(HookEvent::SessionStart, &context, None)
        .await
        .expect("dispatches");
    let HookStatus::Ran { stdout, .. } = &summary.executions[0].status else {
        panic!("expected a ran execution");
    };
    assert_eq!(stdout.trim(), "xx", "no key when the chain is off");
}

#[tokio::test]
async fn test_hook_env_payload_mirrors_untouched() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::CwdChanged,
        HookCommand::Command(shell_argv(
            "echo \"$SHADOW_EVENT|$SHADOW_OLD_CWD|$SHADOW_NEW_CWD\"",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let context = HookContext {
        cwd: std::env::temp_dir(),
        payload: EventPayload::CwdChanged {
            from: std::path::PathBuf::from("/from"),
            to: std::path::PathBuf::from("/to"),
        },
        session_id: Some("sess-7".to_owned()),
        ..Default::default()
    };
    let summary = runner
        .run(HookEvent::CwdChanged, &context, None)
        .await
        .expect("dispatches");
    let HookStatus::Ran { stdout, .. } = &summary.executions[0].status else {
        panic!("expected a ran execution");
    };
    assert_eq!(
        stdout.trim(),
        "cwd_changed|/from|/to",
        "the 013 payload mirrors stay byte-identical alongside the identity face"
    );
}

/// Both payload projections must see the SAME shape (contract 230/232
/// review fix): the tool face carries name, input AND command together —
/// `pre_tool_use` hands a hook all three (a command guard reads
/// `tool_input.command`, a rewrite guard reads `tool_name`), so an
/// `EventPayload` that made those mutually exclusive would silently drop
/// two thirds of what the flat fields delivered.
#[tokio::test]
async fn test_structured_payload_tool_face_carries_all_three() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::PreToolUse,
        HookCommand::Command(shell_argv(
            "echo \"$SHADOW_TOOL_NAME|$SHADOW_INPUT|$SHADOW_COMMAND\"",
        )),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let context = HookContext {
        cwd: std::env::temp_dir(),
        payload: EventPayload::Tool {
            name: Some("bash".to_owned()),
            input: Some(serde_json::json!({"command": "rm -rf /"})),
            command: Some("rm -rf /".to_owned()),
        },
        ..Default::default()
    };
    let summary = runner
        .run(HookEvent::PreToolUse, &context, Some("bash"))
        .await
        .expect("dispatches");
    let HookStatus::Ran { stdout, .. } = &summary.executions[0].status else {
        panic!("expected a ran execution");
    };
    assert_eq!(
        stdout.trim(),
        "bash|{\"command\":\"rm -rf /\"}|rm -rf /",
        "name, input and command ride the same payload"
    );
}

/// The approval-park notification carries ONE text that must reach BOTH the
/// message and the command face: a permission hook and a notification hook
/// read the same operation text (contract 229's fire site sets both flat
/// fields to it). An enum with a single `Message` variant here would break
/// the permission-reader half.
#[tokio::test]
async fn test_structured_payload_notification_reaches_both_faces() {
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(HookSpec::new(
        HookEvent::Notification,
        HookCommand::Command(shell_argv("echo \"$SHADOW_PROMPT|$SHADOW_COMMAND\"")),
    )));
    let runner = runner_with_env(registry, BTreeMap::new());
    let context = HookContext {
        cwd: std::env::temp_dir(),
        payload: EventPayload::Notification {
            text: "npm install lodash".to_owned(),
        },
        ..Default::default()
    };
    let summary = runner
        .run(HookEvent::Notification, &context, None)
        .await
        .expect("dispatches");
    let HookStatus::Ran { stdout, .. } = &summary.executions[0].status else {
        panic!("expected a ran execution");
    };
    assert_eq!(
        stdout.trim(),
        "npm install lodash|npm install lodash",
        "the ask text reaches both the prompt and the command mirror"
    );
}

#[test]
fn test_payload_has_one_home_and_both_projections_read_it() {
    // Structural guard (contract 230/232 review fix): the event-specific
    // values live ONLY in `EventPayload`, and BOTH hook-facing projections
    // (the stdin JSON document and the `SHADOW_*` env mirror) read them
    // through its accessors. The flat-field shape this replaced had eight
    // optional siblings on `HookContext`, and each projection read them
    // directly — so a payload added on one channel could be missing from
    // the other, and an async dispatch needed a second copy in its envelope.
    let event_src = include_str!("event.rs");
    let runner_src = include_str!("runner.rs");
    // `HookContext` names no event payload of its own — the six identity/
    // plumbing fields plus `payload` are the whole struct.
    let struct_body = event_src
        .split("pub struct HookContext {")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .unwrap_or("");
    assert!(
        !struct_body.is_empty(),
        "HookContext must still be defined in event.rs"
    );
    for forbidden in [
        "pub tool_name:",
        "pub tool_input:",
        "pub message:",
        "pub command:",
        "pub old_cwd:",
        "pub new_cwd:",
        "pub added_dir:",
        "pub dirs:",
    ] {
        assert!(
            !struct_body.contains(forbidden),
            "HookContext must not regain the parallel payload field `{forbidden}` — \
             the values belong to EventPayload alone"
        );
    }
    // Both projections go through the payload accessors: each `SHADOW_*`
    // export site reads the matching accessor, and the stdin document
    // projects every payload key the same way. The pairs are spelled out
    // because the env names are NOT mechanical (`tool_input` exports as
    // `SHADOW_INPUT`, `message` as `SHADOW_PROMPT`) — pinning the mapping
    // here is the point: renaming either half is a wire change.
    for (accessor, env_name) in [
        ("tool_name", "SHADOW_TOOL_NAME"),
        ("tool_input", "SHADOW_INPUT"),
        ("message", "SHADOW_PROMPT"),
        ("command", "SHADOW_COMMAND"),
        ("old_cwd", "SHADOW_OLD_CWD"),
        ("new_cwd", "SHADOW_NEW_CWD"),
        ("added_dir", "SHADOW_ADDED_DIR"),
    ] {
        let accessor_call = format!("payload.{accessor}()");
        // The export site is an `if let Some(x) = payload.<accessor>()` guard
        // followed by the `command.env("SHADOW_<NAME>", x)` call, so the
        // window must cover the guard line too.
        let lines: Vec<&str> = runner_src.lines().collect();
        let env_line = lines
            .iter()
            .position(|line| line.contains(env_name))
            .unwrap_or_else(|| panic!("no `{env_name}` export site exists"));
        let window = lines[env_line.saturating_sub(3)..=env_line].join("\n");
        assert!(
            window.contains(&accessor_call),
            "the env mirror must export `{env_name}` from `{accessor_call}`, not from a \
             parallel field: {window}"
        );
        assert!(
            runner_src.contains(&format!("\"{accessor}\": payload.{accessor}()")),
            "the stdin document must project `{accessor}` through `{accessor_call}`"
        );
    }
    // The async envelope carries the context wholesale instead of a second
    // copy of every payload field.
    let async_task = runner_src
        .split("struct AsyncTask {")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .unwrap_or("");
    assert!(
        async_task.contains("context: HookContext"),
        "AsyncTask holds the dispatch context, not parallel payload fields"
    );
    assert!(
        !async_task.contains("old_cwd"),
        "AsyncTask must not re-flatten the payload (the 230 omission site)"
    );
}

// --- REQ-SHADOW-043-HOOKS: the `Lua` fifth command variant ---

/// A counting callable the tests inject: it records how many times it ran
/// and answers with a canned outcome or failure.
struct MockCallable {
    outcome: Result<HookCallableOutcome, String>,
    calls: std::sync::atomic::AtomicUsize,
}

impl MockCallable {
    fn blocked() -> Self {
        Self {
            outcome: Ok(HookCallableOutcome {
                exit_code: 2,
                stdout: r#"{"decision":"blocked","reason":"guarded by lua"}"#.to_owned(),
            }),
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn plain() -> Self {
        Self {
            outcome: Ok(HookCallableOutcome {
                exit_code: 0,
                stdout: "ran in lua".to_owned(),
            }),
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn failing() -> Self {
        Self {
            outcome: Err("script exploded".to_owned()),
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

impl HookCallable for MockCallable {
    fn call(&self, context_json: &str) -> Result<HookCallableOutcome, String> {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        assert!(
            context_json.contains("\"event\""),
            "the callable receives the same context document: {context_json}"
        );
        self.outcome.clone()
    }
}

fn lua_runner(callable: MockCallable, mode: HookMode) -> (HookRunner, Arc<MockCallable>) {
    let callable = Arc::new(callable);
    let mut registry = HookRegistry::new();
    registry.add(Hook::new(
        HookSpec::new(
            HookEvent::PreToolUse,
            HookCommand::Lua(Arc::clone(&callable) as Arc<dyn HookCallable>),
        )
        .mode(mode),
    ));
    (HookRunner::new(Arc::new(registry)), callable)
}

#[tokio::test]
async fn test_lua_hook_command_runs_callable_with_decision_parity() {
    // REQ-SHADOW-043-HOOKS: exit code 2 + the blocked announcement block by
    // the SAME rules a command hook follows (one decision parser, no second
    // interpretation path for the in-process kind).
    let (runner, _callable) = lua_runner(MockCallable::blocked(), HookMode::Sync);
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Block);
    assert!(matches!(
        summary.executions[0].status,
        HookStatus::Blocked { .. }
    ));
    match &summary.executions[0].status {
        HookStatus::Blocked { reason } => {
            assert_eq!(
                reason.as_deref(),
                Some("guarded by lua"),
                "the announcement reason rides the block"
            );
        }
        other => panic!("expected a blocked record: {other:?}"),
    }
}

#[tokio::test]
async fn test_lua_hook_execution_kind_label() {
    // The kind label is the lowercase `lua` vocabulary member — the audit
    // projection and diagnostics read this string.
    let (runner, _callable) = lua_runner(MockCallable::plain(), HookMode::Sync);
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.executions[0].kind, "lua");
    assert!(matches!(
        summary.executions[0].status,
        HookStatus::Ran { .. }
    ));
}

#[tokio::test]
async fn test_lua_hook_non_sync_mode_fails_loudly() {
    // A background dispatch has no completion face for a VM call: the
    // non-sync forms fail loudly and the callable is never invoked.
    let (runner, callable) = lua_runner(MockCallable::plain(), HookMode::Async);
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    assert_eq!(summary.decision, HookDecision::Continue);
    match &summary.executions[0].status {
        HookStatus::Failed { message } => {
            assert!(
                message.contains("sync mode only"),
                "the failure names the constraint: {message}"
            );
        }
        other => panic!("expected a loud failure record: {other:?}"),
    }
    assert_eq!(
        callable.calls.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "the callable never runs on a background dispatch"
    );
}

#[tokio::test]
async fn test_lua_hook_callable_failure_record() {
    // A callable failure projects as the classified failure record and the
    // failure policy rides unchanged (FailedContinue keeps the decision).
    let (runner, _callable) = lua_runner(MockCallable::failing(), HookMode::Sync);
    let summary = runner
        .run(HookEvent::PreToolUse, &ctx(), None)
        .await
        .expect("runs");
    match &summary.executions[0].status {
        HookStatus::Failed { message } => {
            assert!(
                message.contains("script exploded"),
                "the failure carries the callable's message: {message}"
            );
        }
        other => panic!("expected a failure record: {other:?}"),
    }
    assert_eq!(summary.decision, HookDecision::Continue);
}
