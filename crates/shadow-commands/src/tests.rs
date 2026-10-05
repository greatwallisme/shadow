//! Tests for slash command dispatch (contract 014).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use shadow_lua::{LuaSandbox, SandboxLimits, SandboxTier};

use crate::{
    Command, CommandDispatcher, CommandError, CommandResult, lua_command, mcp_prompt_command_name,
    parse_command_line, zip_prompt_arguments,
};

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

#[tokio::test]
async fn test_builtin_command_dispatch() {
    let dispatcher = CommandDispatcher::new();
    let result = dispatcher.dispatch_line("/status").await;
    let output = result.output().expect("status succeeds");
    assert!(output.contains("status"), "session stats output: {output}");
    assert!(output.contains("command"), "{output}");
}

#[tokio::test]
async fn test_custom_markdown_command() {
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register("note", Command::Markdown("Remember to hydrate".to_owned()));
    let result = dispatcher.dispatch_line("/note").await;
    assert_eq!(
        result.output(),
        Some("Remember to hydrate"),
        "markdown body executed"
    );
}

#[tokio::test]
async fn test_lua_command_execution() {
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
    let result = dispatcher.dispatch_line("/greet world").await;
    assert_eq!(
        result.output(),
        Some("hello world"),
        "lua command output matches"
    );
}

#[tokio::test]
async fn test_unknown_command_rejected() {
    let dispatcher = CommandDispatcher::new();
    let result = dispatcher.dispatch_line("/nope").await;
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

#[tokio::test]
async fn test_plugin_namespace_isolation() {
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register_plugin("alpha", "cmd", Command::Markdown("alpha".to_owned()));
    dispatcher.register_plugin("beta", "cmd", Command::Markdown("beta".to_owned()));
    assert_eq!(
        dispatcher.dispatch_line("/plugin:alpha:cmd").await.output(),
        Some("alpha")
    );
    assert_eq!(
        dispatcher.dispatch_line("/plugin:beta:cmd").await.output(),
        Some("beta")
    );
    // Neither leaks a top-level `cmd`.
    assert!(
        matches!(
            dispatcher.dispatch_line("/cmd").await,
            CommandResult::Error(CommandError::UnknownCommand { .. })
        ),
        "no top-level `cmd` collision"
    );
}

#[tokio::test]
async fn test_prompts_register_as_mcp_commands() {
    // Contract 226: server prompts register as slash commands under the CC
    // `mcp__<server>__<prompt>` spelling, and the completion faces (names /
    // entries) list them.
    let mut dispatcher = CommandDispatcher::default();
    for prompt in ["review", "summarize"] {
        dispatcher.register(
            mcp_prompt_command_name("docs", prompt),
            Command::McpPrompt {
                server: "docs".to_owned(),
                prompt: prompt.to_owned(),
                description: String::new(),
                arg_names: Vec::new(),
                required_names: Vec::new(),
            },
        );
    }
    for prompt in ["review", "summarize"] {
        let name = mcp_prompt_command_name("docs", prompt);
        assert_eq!(
            name,
            format!("mcp__docs__{prompt}"),
            "the CC spelling, verbatim"
        );
        assert!(
            dispatcher.names().any(|n| n == name),
            "the command is registered and completable: {name}"
        );
        assert!(
            dispatcher.entries().any(|(n, _)| n == name),
            "the menu lists the command: {name}"
        );
    }
    // The node survives dispatch (the non-interactive arm states the
    // routing contract; the interactive loop intercepts before dispatch).
    let line = format!("/{}", mcp_prompt_command_name("docs", "review"));
    let result = dispatcher.dispatch_line(&line).await;
    let text = result.output().expect("the routing note is an output");
    assert!(text.contains("interactive only"), "{text}");
}

#[tokio::test]
async fn test_prompt_args_zipped_positionally() {
    // Contract 226: command-line arguments zip onto the declared argument
    // names positionally (CC getPromptForCommand parity); an exhausted list
    // yields empty strings so the request shape stays total, and surplus
    // arguments are ignored.
    let arg_names = vec!["name".to_owned(), "tone".to_owned()];
    let zipped = zip_prompt_arguments(&arg_names, "alice warm");
    assert_eq!(zipped["name"], "alice");
    assert_eq!(zipped["tone"], "warm");
    let partial = zip_prompt_arguments(&arg_names, "just-one");
    assert_eq!(partial["name"], "just-one");
    assert_eq!(
        partial["tone"], "",
        "a missing argument stays an empty string"
    );
    let surplus = zip_prompt_arguments(&arg_names, "a b c d");
    assert_eq!(surplus["name"], "a");
    assert_eq!(surplus["tone"], "b");
    let empty = zip_prompt_arguments(&[], "ignored");
    assert_eq!(
        empty,
        serde_json::json!({}),
        "no declared arguments, no entries"
    );
}

#[tokio::test]
async fn test_prompt_command_carries_description_and_required() {
    // Contract 226, 2026-10-01 review fix: the completion menu carries the
    // prompt's description and the node carries the required flags — the
    // description rode the wire and was dropped, and `required` was parsed
    // and discarded.
    let mut dispatcher = CommandDispatcher::default();
    dispatcher.register(
        mcp_prompt_command_name("docs", "translate"),
        Command::McpPrompt {
            server: "docs".to_owned(),
            prompt: "translate".to_owned(),
            description: "Translate one document".to_owned(),
            arg_names: vec!["text".to_owned(), "tone".to_owned()],
            required_names: vec!["text".to_owned()],
        },
    );
    let entries: Vec<(String, String)> = dispatcher
        .entries()
        .map(|(name, description)| (name.to_owned(), description.to_owned()))
        .collect();
    assert!(
        entries.contains(&(
            mcp_prompt_command_name("docs", "translate"),
            "Translate one document".to_owned()
        )),
        "the menu entry carries the description: {entries:?}"
    );
    match dispatcher.get(&mcp_prompt_command_name("docs", "translate")) {
        Some(Command::McpPrompt {
            arg_names,
            required_names,
            ..
        }) => {
            assert_eq!(arg_names.len(), 2, "both declared arguments ride the node");
            assert_eq!(required_names, &vec!["text".to_owned()]);
        }
        // The assertion above pins the entry's presence, so this arm is
        // only reachable if that pin itself broke — fail through it.
        other => assert!(
            matches!(other, Some(Command::McpPrompt { .. })),
            "the prompt node resolves: {other:?}"
        ),
    }
}

#[tokio::test]
async fn test_parse_command_line_single_source() {
    // Contract 226, 2026-10-01 review fix: the tokenizer dispatch_line and
    // the interactive intercept share — one source, one shape.
    assert_eq!(
        parse_command_line("/deploy prod x"),
        Some(("deploy", "prod x"))
    );
    assert_eq!(parse_command_line("/status"), Some(("status", "")));
    assert_eq!(parse_command_line("  /status  "), Some(("status", "")));
    assert_eq!(parse_command_line("deploy prod"), None);
    // dispatch_line routes through the same parse: an unknown command with
    // arguments keeps the same (name, args) shape.
    let dispatcher = CommandDispatcher::default();
    let result = dispatcher.dispatch_line("/nope with args").await;
    assert!(
        matches!(
            result,
            CommandResult::Error(CommandError::UnknownCommand { name }) if name == "nope"
        ),
        "the token splits identically under dispatch_line"
    );
}

#[tokio::test]
async fn test_reload_t0_reports_usage_contract() {
    // Contract 228: the reload apply face lives in the interactive loop;
    // a non-interactive dispatcher (T0 frame face) reports the usage
    // contract and never reloads — the /effort /rewind sibling shape.
    let dispatcher = CommandDispatcher::new();
    let result = dispatcher.dispatch_line("/reload").await;
    let text = result
        .output()
        .expect("the usage contract is an Output result");
    assert!(text.contains("reload: interactive only"), "{text}");
}

#[tokio::test]
async fn test_cd_builtin_reports_usage_contract() {
    // Contract 230: the cwd slot lives on the interactive session's tool
    // context — a non-interactive dispatcher reports the usage contract and
    // never moves a directory (the /reload sibling shape).
    let dispatcher = CommandDispatcher::new();
    let result = dispatcher.dispatch_line("/cd /tmp").await;
    let text = result
        .output()
        .expect("the usage contract is an Output result");
    assert!(text.contains("cd: interactive only"), "{text}");
}

#[tokio::test]
async fn test_parse_command_line_tab_separator_single_source() {
    // commands N-1 (2026-10-05 批3c修订): the command token ends at the
    // first whitespace RUN — tabs included. The old space-only split made
    // a tab-separated command "unknown" to the dispatcher while the host
    // intercepts (split_whitespace) already claimed it.
    let (name, args) = crate::parse_command_line("/compact\targ").expect("parses");
    assert_eq!(name, "compact");
    assert_eq!(args, "arg");
    let (name, args) = crate::parse_command_line("/cd   /tmp").expect("parses");
    assert_eq!(name, "cd");
    assert_eq!(args, "/tmp", "the arg rest survives multi-space separation");
    let (name, args) = crate::parse_command_line("/help").expect("parses");
    assert_eq!(name, "help");
    assert_eq!(args, "");
}

#[test]
fn test_dispatch_lua_runs_off_executor() {
    // commands N-2 (2026-10-05 批3c修订, user decision = async dispatcher):
    // structural guard (the 227 tool-channel precedent) — the Lua arm body
    // runs the VM face through tokio spawn_blocking, never inline on the
    // async worker.
    let source = include_str!("commands.rs");
    let start = source
        .find("Some(Command::Lua { sandbox, function })")
        .expect("lua arm");
    let body = &source[start..];
    let arm_end = body
        .find("}\n        }\n    }\n}")
        .unwrap_or(body.len().min(3_000));
    let arm = &body[..arm_end];
    assert!(
        arm.contains("spawn_blocking"),
        "the Lua arm must run the VM on the blocking pool"
    );
    assert!(
        source.contains("pub async fn dispatch_line(&self, line: &str) -> CommandResult")
            && source
                .contains("pub async fn dispatch(&self, name: &str, args: &str) -> CommandResult"),
        "both dispatch entries are async"
    );
}
