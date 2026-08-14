//! Tests for slash command dispatch (contract 014).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use shadow_lua::{LuaSandbox, SandboxLimits, SandboxTier};

use crate::{Command, CommandDispatcher, CommandError, CommandResult, lua_command};

/// Creates a unique temp root and returns a guard that removes it on drop.
fn temp_root() -> (PathBuf, TempRootGuard) {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("shadow-commands-unit-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir creates");
    (dir.clone(), TempRootGuard { path: dir })
}

/// Removes a temp root on drop.
struct TempRootGuard {
    path: PathBuf,
}

impl Drop for TempRootGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn test_builtin_command_dispatch() {
    let dispatcher = CommandDispatcher::new();
    let result = dispatcher.dispatch_line("/status");
    let output = result.output().expect("status succeeds");
    assert!(output.contains("status"), "session stats output: {output}");
    assert!(output.contains("command"), "{output}");
}

#[test]
fn test_custom_markdown_command() {
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register("note", Command::Markdown("Remember to hydrate".to_owned()));
    let result = dispatcher.dispatch_line("/note");
    assert_eq!(
        result.output(),
        Some("Remember to hydrate"),
        "markdown body executed"
    );
}

#[test]
fn test_lua_command_execution() {
    let (root, _guard) = temp_root();
    let sandbox = LuaSandbox::new(SandboxTier::Project, &root, SandboxLimits::default())
        .expect("sandbox builds");
    sandbox
        .exec(
            r#"shadow.register_command("greet", function(args) return "hello " .. args.args end)"#,
        )
        .expect("lua command registers");
    let command = sandbox
        .take_registrations()
        .commands
        .into_iter()
        .next()
        .expect("one lua command");
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register("greet", lua_command(Arc::new(sandbox), command));
    let result = dispatcher.dispatch_line("/greet world");
    assert_eq!(
        result.output(),
        Some("hello world"),
        "lua command output matches"
    );
}

#[test]
fn test_unknown_command_rejected() {
    let dispatcher = CommandDispatcher::new();
    let result = dispatcher.dispatch_line("/nope");
    assert!(
        matches!(
            result,
            CommandResult::Error(CommandError::UnknownCommand { .. })
        ),
        "unknown_command returned: {result:?}"
    );
    // No action was taken.
    assert!(result.output().is_none());
}

#[test]
fn test_plugin_namespace_isolation() {
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register_plugin("alpha", "cmd", Command::Markdown("alpha".to_owned()));
    dispatcher.register_plugin("beta", "cmd", Command::Markdown("beta".to_owned()));
    assert_eq!(
        dispatcher.dispatch_line("/plugin:alpha:cmd").output(),
        Some("alpha")
    );
    assert_eq!(
        dispatcher.dispatch_line("/plugin:beta:cmd").output(),
        Some("beta")
    );
    // Neither leaks a top-level `cmd`.
    assert!(
        matches!(
            dispatcher.dispatch_line("/cmd"),
            CommandResult::Error(CommandError::UnknownCommand { .. })
        ),
        "no top-level `cmd` collision"
    );
}
