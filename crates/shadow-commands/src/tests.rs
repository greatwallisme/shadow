//! Tests for slash command dispatch (contract 014).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use shadow_lua::{LuaSandbox, SandboxLimits, SandboxTier};

// REQ-SHADOW-042-COMMANDS scenario pins: the Markdown body renders through
// the protocol single source against the live cells.

fn render_cells_with(
    dir: &str,
    session_id: Option<&str>,
    effort: Option<&str>,
) -> crate::RenderCells {
    crate::RenderCells {
        project_dir: std::sync::Arc::new(std::sync::RwLock::new(std::path::PathBuf::from(dir))),
        session_id: std::sync::Arc::new(std::sync::RwLock::new(session_id.map(str::to_owned))),
        effort: std::sync::Arc::new(std::sync::RwLock::new(effort.map(str::to_owned))),
    }
}

use crate::{
    Command, CommandDispatcher, CommandError, CommandResult, lua_command, mcp_prompt_command_name,
    parse_command_line, zip_prompt_arguments,
};

/// Wraps a drained registration in the host-facing binding the command face
/// now takes (the same type `register_user_tools` produces in production).
fn binding_of(
    sandbox: Arc<LuaSandbox>,
    command: shadow_lua::RegisteredCommand,
) -> shadow_lua::LuaCommandBinding {
    shadow_lua::LuaCommandBinding {
        name: command.name,
        script: PathBuf::from("test.lua"),
        sandbox,
        function: Arc::new(command.function),
    }
}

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
    // commands CM-3 (批4c1): the dispatcher's /status face is the readiness
    // line plus the LIVE registered-command count. Pin the count itself and
    // prove it moves with the table — words like "status"/"command" any
    // readiness line carries prove nothing.
    let dispatcher = CommandDispatcher::new();
    let stock_count = dispatcher.names().count();
    let result = dispatcher.dispatch_line("/status").await;
    let output = result.output().expect("status succeeds");
    assert!(
        output.contains(&format!("{stock_count} command(s) available")),
        "status must report the live registered count {stock_count}: {output}"
    );
    let mut grown = CommandDispatcher::new();
    grown.register("extra", Command::markdown("body"));
    let grown_result = grown.dispatch_line("/status").await;
    let grown_output = grown_result.output().expect("status succeeds");
    assert!(
        grown_output.contains(&format!("{} command(s) available", stock_count + 1)),
        "the count must track one extra registration: {grown_output}"
    );
}

#[tokio::test]
async fn test_custom_markdown_command() {
    // REQ-SHADOW-043-COMMANDS: a custom markdown command expands — the
    // body (rendered; without live cells every form rides verbatim) is the
    // prompt expansion the host drives a turn with, never a local notice.
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register("note", Command::markdown("Remember to hydrate"));
    let result = dispatcher.dispatch_line("/note").await;
    assert_eq!(
        result.expansion(),
        Some("Remember to hydrate"),
        "markdown body executes as the expansion"
    );
    assert!(
        result.output().is_none(),
        "custom commands never produce the builtin output face"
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
    dispatcher.register("greet", lua_command(binding_of(Arc::new(sandbox), command)));
    let result = dispatcher.dispatch_line("/greet world").await;
    assert_eq!(
        result.expansion(),
        Some("hello world"),
        "lua command output matches (the expansion shape)"
    );
}

/// The command face and the tool face read the SAME VM, so they must render a
/// Lua string the SAME way. This one used to call `to_string_lossy`, silently
/// rewriting every non-UTF-8 byte into U+FFFD — while the tool face had already
/// been fixed (L-5) to report an explicit length+hex form instead of corrupting
/// the bytes. Two projections of one value drifting is exactly what happened.
#[tokio::test]
async fn test_lua_command_binary_output_is_marked_not_corrupted() {
    let (root, _guard) = temp_root();
    let sandbox = LuaSandbox::new(SandboxTier::Project, &root, SandboxLimits::default())
        .expect("sandbox builds");
    // A command returning a string with a 0xFF byte: not valid UTF-8.
    sandbox
        .exec(r#"shadow.register_command("bin", function() return "\xff\xfeAB" end)"#)
        .expect("lua command registers");
    let command = sandbox
        .take_registrations()
        .commands
        .into_iter()
        .next()
        .expect("one lua command");
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register("bin", lua_command(binding_of(Arc::new(sandbox), command)));
    let result = dispatcher.dispatch_line("/bin").await;
    let output = result.expansion().expect("binary return still expands");
    assert!(
        !output.contains('\u{fffd}'),
        "non-UTF-8 bytes must never be rewritten to U+FFFD: {output}"
    );
    assert!(
        output.starts_with("<binary:"),
        "a binary return is marked explicitly with its length and hex: {output}"
    );
    assert!(
        output.contains("ff fe 41 42"),
        "the bytes survive byte-identically in hex: {output}"
    );
}

#[test]
fn test_unknown_command_rejected_182() {
    test_unknown_command_rejected();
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
    dispatcher.register_plugin("alpha", "cmd", Command::markdown("alpha"));
    dispatcher.register_plugin("beta", "cmd", Command::markdown("beta"));
    assert_eq!(
        dispatcher
            .dispatch_line("/plugin:alpha:cmd")
            .await
            .expansion(),
        Some("alpha")
    );
    assert_eq!(
        dispatcher
            .dispatch_line("/plugin:beta:cmd")
            .await
            .expansion(),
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
    // The node survives dispatch (the non-interactive arm reports the
    // routing contract as an ERROR — commands N-5, 批4c1; the interactive
    // loop intercepts before dispatch).
    let line = format!("/{}", mcp_prompt_command_name("docs", "review"));
    let result = dispatcher.dispatch_line(&line).await;
    assert!(
        result.output().is_none(),
        "not-executed is not output: {result:?}"
    );
    if let CommandResult::Error(CommandError::Execution { message, .. }) = &result {
        assert!(message.contains("interactive-only"), "{message}");
    }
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
    let start = source.find("Some(Command::Lua(binding))").expect("lua arm");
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

#[tokio::test]
async fn test_stock_builtin_table_is_collision_free() {
    // commands CM-4 (批4c1) structural guard: `new()` registers each stock
    // builtin exactly once — a future builtin whose name collides with an
    // existing entry would silently shadow it, so the table shape is pinned
    // here. `register` itself is documented last-write-wins (hot-reload and
    // profile faces build fresh dispatchers, nothing clobbers in
    // production).
    let dispatcher = CommandDispatcher::new();
    let names: Vec<&str> = dispatcher.names().collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(
        sorted.len(),
        names.len(),
        "stock builtin names must be distinct: {names:?}"
    );
    // Duplicate registration is observable last-write-wins: the new body
    // takes over the name.
    let mut dup = CommandDispatcher::new();
    dup.register("help", Command::markdown("overridden"));
    let help_result = dup.dispatch_line("/help").await;
    assert_eq!(help_result.expansion(), Some("overridden"));
}

#[tokio::test]
async fn test_empty_command_name_names_the_problem() {
    // commands CM-5 (批4c1): a lone `/` parses to an empty command name;
    // the error face must say so instead of the misleading
    // "unknown command `/`".
    let dispatcher = CommandDispatcher::new();
    let result = dispatcher.dispatch_line("/").await;
    assert!(
        matches!(result, CommandResult::Error(CommandError::Execution { .. })),
        "expected an execution error for the empty name, got {result:?}"
    );
    if let CommandResult::Error(CommandError::Execution { name, message }) = &result {
        assert_eq!(name, "");
        assert!(
            message.contains("empty command name"),
            "the error must name the empty-command-name problem: {message}"
        );
    }
}

#[tokio::test]
async fn test_mcp_prompt_outside_interactive_is_an_error_not_output() {
    // commands N-5 (批4c1): a non-interactive consumer must tell "expanded"
    // from "not executed" by the RESULT SHAPE alone — the routing contract
    // is reported as an error, never a success-shaped Output.
    let mut dispatcher = CommandDispatcher::new();
    let name = mcp_prompt_command_name("srv", "run");
    dispatcher.register(
        name.as_str(),
        Command::McpPrompt {
            server: "srv".to_owned(),
            prompt: "run".to_owned(),
            description: String::new(),
            arg_names: Vec::new(),
            required_names: Vec::new(),
        },
    );
    let result = dispatcher.dispatch_line(&format!("/{name}")).await;
    assert!(
        result.output().is_none(),
        "a not-executed expansion must not carry the success shape: {result:?}"
    );
    if let CommandResult::Error(CommandError::Execution { message, .. }) = &result {
        assert!(
            message.contains("interactive-only"),
            "the error must point at the routing contract: {message}"
        );
    }
}

#[tokio::test]
async fn test_command_body_renders_identity_variables() {
    let mut dispatcher = crate::CommandDispatcher::new().with_render_cells(render_cells_with(
        "/work/repo",
        Some("sess-1"),
        Some("high"),
    ));
    dispatcher.register(
        "probe",
        crate::Command::Markdown {
            body: "p=${SHADOW_PROJECT_DIR} i=${SHADOW_SESSION_ID} e=${SHADOW_EFFORT} s=${SHADOW_SKILL_DIR}"
                .to_owned(),
            description: String::new(),
        },
    );
    let result = dispatcher.dispatch("probe", "").await;
    assert_eq!(
        result.expansion(),
        Some("p=/work/repo i=sess-1 e=high s=${SHADOW_SKILL_DIR}"),
        "commands carry no skill dir: that form rides verbatim"
    );
}

#[tokio::test]
async fn test_command_body_missing_effort_keeps_form() {
    let mut dispatcher =
        crate::CommandDispatcher::new().with_render_cells(render_cells_with("/w", Some("s"), None));
    dispatcher.register("probe", crate::Command::markdown("e=${SHADOW_EFFORT}"));
    let result = dispatcher.dispatch("probe", "").await;
    assert_eq!(
        result.expansion(),
        Some("e=${SHADOW_EFFORT}"),
        "absence keeps the form"
    );
}

#[tokio::test]
async fn test_command_body_undefined_form_kept_verbatim() {
    let mut dispatcher =
        crate::CommandDispatcher::new().with_render_cells(render_cells_with("/w", None, None));
    dispatcher.register(
        "probe",
        crate::Command::markdown("keep ${NOT_A_SHADOW_VAR}"),
    );
    let result = dispatcher.dispatch("probe", "").await;
    assert_eq!(
        result.expansion(),
        Some("keep ${NOT_A_SHADOW_VAR}"),
        "an unknown form rides verbatim"
    );
}

#[tokio::test]
async fn test_markdown_command_dispatch_expands_arguments() {
    // REQ-SHADOW-043-COMMANDS: the submitted arguments ride the
    // `${SHADOW_ARGUMENTS}` slot through the render single source (the
    // cells arm is the production shape — the host always attaches).
    let mut dispatcher =
        CommandDispatcher::new().with_render_cells(render_cells_with("/work/repo", None, None));
    dispatcher.register(
        "fix",
        Command::Markdown {
            body: "please ${SHADOW_ARGUMENTS}".to_owned(),
            description: String::new(),
        },
    );
    let result = dispatcher.dispatch("fix", "repair the flaky test").await;
    assert_eq!(
        result.expansion(),
        Some("please repair the flaky test"),
        "the arguments substitute into the body"
    );
    // A bare command keeps the form verbatim (the absent-source rule).
    let bare = dispatcher.dispatch("fix", "").await;
    assert_eq!(
        bare.expansion(),
        Some("please ${SHADOW_ARGUMENTS}"),
        "no arguments keeps the form"
    );
}

#[tokio::test]
async fn test_lua_command_dispatch_expands_output() {
    // REQ-SHADOW-043-COMMANDS: a Lua command's return text is the prompt
    // expansion — the same shape the markdown body produces.
    let (root, _guard) = temp_root();
    let sandbox = LuaSandbox::new(SandboxTier::Project, &root, SandboxLimits::default())
        .expect("sandbox builds");
    sandbox
        .exec(r#"shadow.register_command("topic", function() return "the topic text" end)"#)
        .expect("lua command registers");
    let command = sandbox
        .take_registrations()
        .commands
        .into_iter()
        .next()
        .expect("one lua command");
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register("topic", lua_command(binding_of(Arc::new(sandbox), command)));
    let result = dispatcher.dispatch_line("/topic").await;
    assert_eq!(
        result.expansion(),
        Some("the topic text"),
        "the Lua return text is the expansion"
    );
    assert!(result.output().is_none(), "never the builtin output face");
}
