//! The MCP prompt face and the two command-table rebuilds: prompt
//! expansion into the live dispatcher, the prompt-command registration, and
//! the completion-source rebuild.
//!
//! These are the faces that change the COMMAND TABLE at runtime (`/reload`,
//! the MCP wiring arm). They are here rather than in `submit` because they
//! mutate the table while `submit` only reads it.
//!
//! THE BODIES ARE MOVED VERBATIM (opt-cli §四 target). Only the four-space
//! de-indent is mechanical. The registration ORDER is frozen surface
//! (contract 183/207), so nothing was reordered.

use std::sync::Arc;

use ratatui::{Terminal, backend::CrosstermBackend};
use shadow_tui::render::{Model, Renderer};

use super::{RouteOutcome, completion_slash_entries, transient_error_event};

/// Expands one MCP prompt command line (contract 226): the command token
/// resolves against the wiring's prompt commands (the shared
/// `parse_command_line` tokenizer — 2026-10-01 review fix), the line's
/// arguments must cover the prompt's required names (a missing one is
/// refused locally, never shipped as an empty substitution), and the
/// `prompts/get` round rides a spawned job under a redraw ticker (2026-10-01
/// review fix — a slow server must not freeze the idle loop's keys and
/// repaints; the same shape the `/!` arm runs). The cleaned message texts
/// become the turn's user input (the expansion, never the command line, is
/// the prompt — the CC `getPromptForCommand` semantics); an expansion whose
/// clean text is empty stays a notice, not a boundary-marker turn (2026-10-01
/// review fix — the wrap is never empty, so the emptiness test runs on the
/// clean text). `None` when the line names no MCP prompt command, so the
/// caller falls through to the dispatcher; a server-side failure renders as
/// a transient error.
pub(crate) async fn mcp_prompt_expansion(
    line: &str,
    mcp_face: &shadow_mcp::McpCapabilityFace,
    dispatcher: &shadow_commands::CommandDispatcher,
    model: &mut Model,
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    renderer: &Renderer,
    prompt: &mut crate::editing::LineEdit,
) -> Option<RouteOutcome> {
    let (name, args) = shadow_commands::parse_command_line(line)?;
    // Only a name the dispatcher actually holds as an MCP prompt node
    // expands here — every other shape (unknown command, built-in, custom)
    // keeps its own arm.
    let command = dispatcher.get(name)?;
    let shadow_commands::Command::McpPrompt {
        server,
        prompt: prompt_name,
        arg_names,
        required_names,
        ..
    } = command
    else {
        return None;
    };
    // A required argument with no positional supplier is a local refusal
    // (2026-10-01 review fix): the server never sees an empty substitution.
    let supplied: Vec<&str> = args.split_whitespace().collect();
    let missing: Vec<&str> = required_names
        .iter()
        .filter_map(|required| {
            let position = arg_names.iter().position(|name| name == required)?;
            (position >= supplied.len()).then_some(required.as_str())
        })
        .collect();
    if !missing.is_empty() {
        model.info_notice(format!(
            "mcp prompt `{name}` requires argument(s): {}",
            missing.join(", ")
        ));
        return Some(RouteOutcome::Handled);
    }
    let Some(client) = mcp_face.hub.client(server.as_str()) else {
        model.apply(transient_error_event(
            "command",
            &format!("mcp prompt `{name}`: server {server:?} is not connected"),
        ));
        return Some(RouteOutcome::Handled);
    };
    let arguments = shadow_commands::zip_prompt_arguments(arg_names.as_slice(), args);
    // The network round runs OUTSIDE the caller's arm: a spawned job under a
    // redraw ticker keeps the loop alive (keys, repaints, exit confirmation)
    // for as long as the server takes (2026-10-01 review fix).
    let mut job = tokio::spawn({
        let client = Arc::clone(&client);
        let prompt_name = prompt_name.clone();
        async move {
            let mut client = client.lock().await;
            client.get_prompt(prompt_name.as_str(), arguments).await
        }
    });
    let mut ticker = tokio::time::interval(std::time::Duration::from_millis(100));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let messages = loop {
        // The same per-tick render sync the `/!` arm runs: the input bar
        // shows the live buffer while the round is in flight.
        model.prompt.clear();
        model.prompt.push_str(prompt.text());
        model.prompt_caret = prompt.cursor();
        if terminal.draw(|frame| renderer.draw(frame, model)).is_err() {
            return Some(RouteOutcome::Exit);
        }
        tokio::select! {
            result = &mut job => {
                break match result {
                    Ok(messages) => messages,
                    Err(join_error) => {
                        model.apply(transient_error_event(
                            "command",
                            &format!("mcp prompt `{name}` failed: task aborted: {join_error}"),
                        ));
                        return Some(RouteOutcome::Handled);
                    }
                };
            }
            _ = ticker.tick() => {}
        }
    };
    match messages {
        Ok(messages) => {
            let joined = messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
            // The expansion is external server content: the contract-033
            // pipeline sanitizes it before it enters the session (contract
            // 226; the orchestrator choke point does not see this face).
            // The pipeline is applied by hand here (strip + wrap) so the
            // no-content face can test the CLEAN text — the wrapped result
            // is never empty, and testing it made the guard dead code
            // (2026-10-01 review fix).
            let report = shadow_sanitize::strip_invisible(&joined);
            if report.clean.trim().is_empty() {
                model.info_notice(format!("mcp prompt `{name}` returned no content"));
                return Some(RouteOutcome::Handled);
            }
            let expanded =
                shadow_sanitize::wrap_for_model_context(&report.clean, &report.finding_labels());
            // Contract 229 parity with the skill arm: the expansion is the
            // model text, the operator's command line is the display text —
            // the TUI renders the line, never the server body.
            Some(RouteOutcome::TurnWithDisplay {
                model_text: expanded,
                display_text: line.to_owned(),
                ide_summary: String::new(),
            })
        }
        Err(e) => {
            model.apply(transient_error_event(
                "command",
                &format!("mcp prompt `{name}` failed: {e}"),
            ));
            Some(RouteOutcome::Handled)
        }
    }
}

/// Registers one landing's prompt commands into the dispatcher (contract
/// 226): the CC `mcp__<server>__<prompt>` spelling, FIRST REGISTRATION
/// WINS (2026-10-01 review fix) — a colliding name (a user custom command,
/// an earlier prompt) skips the new node, and its name comes back so the
/// caller can notice the skip.
pub(crate) fn register_mcp_prompt_commands(
    dispatcher: &mut shadow_commands::CommandDispatcher,
    prompts: &[shadow_mcp::McpPromptCommand],
) -> Vec<String> {
    let mut skipped = Vec::new();
    for prompt_cmd in prompts {
        let name = shadow_commands::mcp_prompt_command_name(&prompt_cmd.server, &prompt_cmd.prompt);
        // The prompt name comes from the MCP server; a whitespace/control
        // name could never be typed (`parse_command_line` splits on
        // whitespace), so it is skipped under the same single-source name
        // rule the markdown and Lua registration paths apply — never
        // registered as an uninvocable command.
        if let Some(problem) = shadow_commands::invalid_command_name_reason(&name) {
            tracing::warn!("mcp prompt command `{name}` skipped: {problem}");
            skipped.push(name);
            continue;
        }
        if dispatcher.get(&name).is_some() {
            skipped.push(name);
            continue;
        }
        dispatcher.register(
            name,
            shadow_commands::Command::McpPrompt {
                server: prompt_cmd.server.clone(),
                prompt: prompt_cmd.prompt.clone(),
                description: prompt_cmd.description.clone(),
                arg_names: prompt_cmd.arg_names.clone(),
                required_names: prompt_cmd.required_names.clone(),
            },
        );
    }
    skipped
}

#[allow(
    clippy::too_many_arguments,
    reason = "the swap touches the loop's command-table state one-to-one (dispatcher, cwd, trust, lua bindings, skills, profile, model, menu sources, global dir); a bundle struct would just rename the same state"
)]
pub(crate) fn swap_command_table(
    dispatcher: &mut shadow_commands::CommandDispatcher,
    cwd: &std::path::Path,
    trusted: bool,
    lua_commands: &[shadow_lua::LuaCommandBinding],
    skills: &[shadow_skills::Skill],
    command_profile: shadow_protocol::StartupProfile,
    model: &mut Model,
    sources: &mut crate::completion::CompletionSources,
    global_dir: Option<&std::path::Path>,
) -> Vec<(String, u64)> {
    dispatcher.remove_custom_commands();
    // The same seam the startup wiring rides, with the global dir injected
    // (the production callers resolve it from HOME; tests inject a fixture
    // root — hermetic cores, the run.rs wiring discipline).
    let (baseline, warnings) = crate::run::wire_custom_commands_with_global_dir(
        dispatcher,
        cwd,
        trusted,
        lua_commands,
        global_dir,
    );
    for warning in &warnings {
        model.warn_notice(format!("reload: {warning}"));
    }
    *sources = rebuild_completion_sources(dispatcher, command_profile, skills);
    baseline
}

pub(crate) fn rebuild_completion_sources(
    dispatcher: &shadow_commands::CommandDispatcher,
    startup_profile: shadow_protocol::StartupProfile,
    skills: &[shadow_skills::Skill],
) -> crate::completion::CompletionSources {
    let entries = dispatcher
        .entries()
        .map(|(name, description)| (name.to_owned(), description.to_owned()))
        .collect::<Vec<_>>();
    crate::completion::build_sources(&completion_slash_entries(&entries, startup_profile), skills)
}
