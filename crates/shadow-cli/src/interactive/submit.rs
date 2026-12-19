//! The submit and command-table cluster: the line classifier, the
//! `SubmitRoute` grammar, the slash/host command tables, and the `!` harness
//! shell. (The MCP prompt expansion and the two command-table REBUILDS live in
//! [`super::mcp_face`] — those mutate the table, this module only reads it.)
//!
//! This is the "what did the operator just type" layer. It is pure: every
//! entry takes the raw line (or the event it produced) and returns a typed
//! route or a rendered event — no turn driving, no session mutation beyond the
//! event the caller applies.
//!
//! THE BODIES ARE MOVED VERBATIM (opt-cli §四 target). Only the four-space
//! de-indent is mechanical. The command tables and the route grammar are
//! frozen surface (`cli_contract`, contract 009/223), so a reordered arm here
//! would be a behaviour change, not a refactor.

use std::path::PathBuf;
use std::sync::Arc;

use crossterm::event::Event;
use std::str::FromStr as _;

use crossterm::event::{KeyCode, KeyEventKind};
use shadow_core::agent::{AgentLoop, Clock as _, SystemClock};
use shadow_core::builtin::run_shell_direct;
use shadow_tui::render::Model;

use super::{HOST_QUIT_SLASH, HOST_SLASH_TABLE, MINIMAL_FILTERED_BUILTINS, MINIMAL_FILTERED_HOST};

/// The outcome of a submitted prompt line (contract 131): `/quit` and
/// `/exit` exit, everything else is a prompt (the `/compact` command keeps
/// its existing path in the loop).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitOutcome {
    /// The submitted line was a quit command.
    Quit,
    /// The submitted line is an ordinary prompt.
    Prompt,
}

/// Classifies a submitted line as a quit command or a prompt (pure).
#[must_use]
pub fn classify_submit(line: &str) -> SubmitOutcome {
    // S14 (2026-10-06 收口评审): the tokenizer is the parse_command_line
    // single source — the hand-rolled prefix strip treated `/quit now` as a
    // prompt (the "name" was the whole tail), while every other host face
    // parsed `quit`.
    let name = shadow_commands::parse_command_line(line).map_or("", |(name, _)| name);
    if HOST_QUIT_SLASH.contains(&name) {
        SubmitOutcome::Quit
    } else {
        SubmitOutcome::Prompt
    }
}

/// Whether `name` stays registered on the builtin command face for
/// `profile` (contract 207) — the denylist definition of the filter. The
/// constructor realizes it as the retained allowlist; the whole-set test
/// (`test_minimal_command_surface_filtered`) pins the two against each
/// other, so a builtin added to the stock table turns the drift loud
/// instead of silently absent under Minimal.
#[must_use]
pub(crate) fn builtin_command_allowed(
    profile: shadow_protocol::StartupProfile,
    name: &str,
) -> bool {
    !(profile.is_minimal() && MINIMAL_FILTERED_BUILTINS.contains(&name))
}

/// Whether `name` stays registered on the host-routed command face for
/// `profile` (contract 207) — the single predicate the completion menu,
/// the host-args notice and the `/mcp` route arm consume.
#[must_use]
pub(crate) fn host_command_allowed(profile: shadow_protocol::StartupProfile, name: &str) -> bool {
    !(profile.is_minimal() && MINIMAL_FILTERED_HOST.contains(&name))
}

/// The dispatcher for one session profile (contract 207): Full is the
/// stock builtin table verbatim (`CommandDispatcher::new`); Minimal walks
/// the SAME full stock enumeration and drops the names the
/// [`builtin_command_allowed`] filter denies, so the denylist stays the
/// single production source of the filter and `dispatch` itself answers
/// the unknown-command error (no post-dispatch veto, no second command
/// table). Minimal now LITERALLY derives from the stock table (commands
/// N-4, 批4c1), so nothing can "silently miss" — what the whole-set test
/// pins instead is the RETAINED literal set and the denylist's effect, so
/// a denylist regression or an accidental stock-table removal turns red.
#[must_use]
pub(crate) fn dispatcher_for_profile(
    profile: shadow_protocol::StartupProfile,
) -> shadow_commands::CommandDispatcher {
    if !profile.is_minimal() {
        return shadow_commands::CommandDispatcher::new();
    }
    // Minimal now LITERALLY derives from the stock table (commands N-4,
    // 批4c1): walk `CommandDispatcher::new()`'s own registration and drop
    // the names the filter denies. The previous hand-written ten-name list
    // was a second command table the denylist could not see into — a
    // builtin could only be caught by the whole-set test after the fact.
    let stock = shadow_commands::CommandDispatcher::new();
    let mut dispatcher = shadow_commands::CommandDispatcher::default();
    for name in stock.names() {
        if !builtin_command_allowed(profile, name) {
            continue;
        }
        if let Some(command) = stock.get(name) {
            dispatcher.register(name, command.clone());
        }
    }
    dispatcher
}

/// Renders a filtered command line through the dispatcher (contract 207):
/// the three filtered route arms (`/dream`, `/remember`, `/mcp`) hand the
/// name back to the registry so a Minimal session sees the exact
/// unknown-command shape any unregistered name produces — never a
/// domain-specific notice that would betray the filter.
pub(crate) async fn render_filtered_dispatch(
    dispatcher: &shadow_commands::CommandDispatcher,
    name: &str,
    model: &mut Model,
) {
    match dispatcher.dispatch(name, "").await {
        // The filtered route arms only ever hand BUILT-IN names back (the
        // Minimal filter domain); a custom expansion would mean a custom
        // command claimed a filtered host name, which the assembly's
        // built-in protection forbids. The notice face covers both payload
        // shapes without inventing a second route.
        shadow_commands::CommandResult::Output(text)
        | shadow_commands::CommandResult::Expansion(text) => model.info_notice(text),
        shadow_commands::CommandResult::Error(e) => {
            model.apply(transient_error_event("command", &e.to_string()));
        }
    }
}

/// The full slash-command universe offered to the completion menu
/// (contract 142 revision): the dispatcher entries (name + description)
/// plus the VISIBLE host entries, deduped — the dispatcher keeps priority
/// on a name collision (it registered the name first, so its meaning never
/// changes). One assembly point so the menu, the fuzzy matcher and the
/// event loop cannot drift apart.
#[must_use]
pub fn completion_slash_entries(
    dispatcher_entries: &[(String, String)],
    startup_profile: shadow_protocol::StartupProfile,
) -> Vec<(String, String)> {
    let mut entries = dispatcher_entries.to_vec();
    for host in HOST_SLASH_TABLE
        .iter()
        .filter(|entry| entry.visible && host_command_allowed(startup_profile, entry.name))
    {
        if !entries.iter().any(|(name, _)| name == host.name) {
            entries.push((host.name.to_owned(), host.description.to_owned()));
        }
    }
    entries
}

/// The operator-facing `/help` line: EVERY executable slash command — the
/// dispatcher built-ins AND the host-routed commands alike — through the
/// SAME single source the completion menu uses
/// ([`completion_slash_entries`]): dispatcher entries ∪ visible host
/// entries, Minimal-profile filtered, so the help face and the menu can
/// never disagree about what exists. The former dispatcher-only list
/// omitted every host-routed name (`exit` / `clear` / `mcp` / `vault` /
/// `resume` / `rename`), describing a smaller command surface than the
/// menu actually offered.
#[must_use]
pub fn combined_help_line(
    dispatcher_entries: &[(String, String)],
    startup_profile: shadow_protocol::StartupProfile,
) -> String {
    let entries = completion_slash_entries(dispatcher_entries, startup_profile);
    let names: Vec<String> = entries.into_iter().map(|(name, _)| name).collect();
    format!("commands: {}", names.join(", "))
}

/// The Command arm's skill decision (contract 142 revision): `Some` when
/// the line's command token names a user-invocable skill the dispatcher
/// does not claim — the returned text is the expanded skill submission;
/// `None` keeps the dispatcher path. Pure, so the priority order
/// (built-ins, already decided by `route_submit`, then dispatcher, then
/// skills) is directly testable: an existing command's meaning never
/// changes when a skill shares its name.
#[must_use]
pub fn skill_line_override<'a>(
    line: &str,
    dispatcher_names: impl IntoIterator<Item = &'a str>,
    sources: &crate::completion::CompletionSources,
) -> Option<String> {
    let name = shadow_commands::parse_command_line(line)?.0;
    if dispatcher_names.into_iter().any(|known| known == name) {
        return None;
    }
    crate::completion::expand_skill_line(line, sources)
}

/// The Command arm's host-argument decision (contract 183 revision): `Some`
/// carries the accurate notice for a HOST-only slash command submitted WITH
/// arguments. Every [`HOST_SLASH_TABLE`] entry is argument-free (hidden
/// aliases included — hidden means "not in the menu", never "takes
/// arguments"), so the honest answer is "takes no arguments" — the
/// dispatcher's generic "unknown command `/name`" would deny a command the
/// host itself routes, which misdirects the operator (the review finding:
/// `/mcp docs-rs` reported `/mcp` as unknown while bare `/mcp` opens the
/// panel). `None` keeps the dispatcher path: a dispatcher-claimed name keeps
/// its own argument handling, the arg-less form never reaches the Command
/// arm (earlier host routes), and a guarded token (`/mcpdocs`) or the colon
/// form (`/mcp:docs-rs`, one whole unknown token) is genuinely unknown.
/// Pure, so the host-vs-dispatcher priority is directly testable.
#[must_use]
pub(crate) fn host_args_notice<'a>(
    line: &str,
    dispatcher_names: impl IntoIterator<Item = &'a str>,
    startup_profile: shadow_protocol::StartupProfile,
) -> Option<String> {
    let (token, rest) = shadow_commands::parse_command_line(line)?;
    if token.is_empty() {
        return None;
    }
    if rest.trim().is_empty() || dispatcher_names.into_iter().any(|known| known == token) {
        return None;
    }
    HOST_SLASH_TABLE
        .iter()
        .any(|entry| entry.name == token && host_command_allowed(startup_profile, entry.name))
        .then(|| format!("`/{token}` takes no arguments — submit `/{token}` alone"))
}

/// Where a submitted line routes (contracts 141/142): the quit commands keep
/// their existing priority, `/compact` keeps its host-driven compaction path,
/// a `!` / `!!` line becomes a direct shell exec, any other slash line goes
/// to the command dispatcher, and everything else stays an ordinary prompt.
/// Pure, so the routing table is directly testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitRoute {
    /// The submitted line was a quit command.
    Quit,
    /// The compaction command (host-driven path, contract 066): carries the
    /// operator's optional focus text (`/compact [instructions]`, contract
    /// 027 revision).
    Compact(
        /// The text after `/compact` (`None` when absent).
        Option<String>,
    ),
    /// The partial-compact pivot picker (contract 199): `/compact select` —
    /// the EXACT word only; `/compact selectable` keeps the full-round
    /// custom-instruction semantics above.
    CompactSelect,
    /// The clear command (contract 178): a fresh conversation in a fresh
    /// session file — the claude-code `/clear` (`/reset` / `/new`) parity.
    Clear,
    /// The dream command (host-driven memory consolidation, contract 160).
    Dream,
    /// The remember command with its text body (host-driven manual memory
    /// append, contract 160); empty text is a usage error at the host arm.
    Remember(
        /// The text after `/remember` (may be empty — the host reports the
        /// usage error).
        String,
    ),
    /// A direct shell exec; `excluded` is the `!!` variant whose output never
    /// enters the model context.
    Bang {
        /// Exclude the output from model-context replay (`!!`).
        excluded: bool,
        /// The command body without its prefix.
        command: String,
    },
    /// A slash command for the dispatcher (`/name args`).
    Command(
        /// The full command line as submitted.
        String,
    ),
    /// The effort command (contract 182): runtime reasoning-effort adjust,
    /// host-driven like `/compact` — carries the parsed level (`None` when
    /// absent: the show-current form) or the usage error text.
    Effort(Result<Option<shadow_provider::EffortLevel>, String>),
    /// The MCP panel command (contract 183 revision): a purely local
    /// presentation — all wired servers (or the empty state), tools expanded
    /// in the panel. No model turn, no session event. Parameter forms are
    /// retired: `/mcp` alone is the route.
    Mcp,
    /// The debug panel (REQ-SHADOW-DEBUG): the cache-diagnostics section, the
    /// resource readout, the skill/hook sections and the newest event-log rows
    /// in one floating card. `/status` stays an alias — the panel absorbed it.
    /// Purely local: no model turn, no session event.
    Debug,
    /// The vault panel command (REQ-SHADOW-040-TUI): a purely local
    /// read-only entry inventory plus the in-panel masked unlock input. No
    /// model turn, no session event; the CLI `shadow vault` face stays the
    /// management surface.
    Vault,
    /// The reload command (contract 228): re-scans the hot-reload classes
    /// and swaps the live faces. Host-driven like `/effort` — the
    /// dispatcher's `reload` builtin stays the non-interactive usage
    /// fallback. No argument form.
    Reload,
    /// The resume command (contract 192): `None` opens the picker, `Some`
    /// resolves the argument by the UUID-title grammar — an exact hit
    /// resumes directly, an ambiguous title opens the picker prefilled.
    /// Idle-only: the mid-turn submit arm refuses the route with a notice.
    Resume(
        /// The text after `/resume` (`None` when absent).
        Option<String>,
    ),
    /// The rename command (contract 192): sets the session title via a
    /// `user`-sourced `session_title_set` record. Empty text is the
    /// show-current form. The target is the ACTIVE session unless a picker
    /// rename staged one.
    Rename(
        /// The title text (may be empty — the host shows the current title).
        String,
    ),
    /// The rewind command (contract 193): opens the checkpoint picker
    /// (idle-only; the mid-turn submit arm refuses with a notice). No
    /// argument form exists — any trailing text is ignored, the `/status`
    /// discipline.
    Rewind,
    /// The experimental command (contract 221): browse and toggle the
    /// runtime feature flags — a purely local state read/write, no model
    /// turn, no session event. Carries the parsed action or the usage
    /// error text; the host arm holds the session's flag state.
    Experimental(Result<ExperimentalAction, String>),
    /// The cd command (contract 230): move the session working directory
    /// through the shared slot, re-assemble the prompt and re-root the
    /// extension watcher. `None` is the bare show-current form; the
    /// argument resolves at the apply arm (a bad path is an arm-level
    /// error). Idle-only like `/reload`.
    Cd(
        /// The text after `/cd` (`None` when absent).
        Option<String>,
    ),
    /// The add-dir command (contract 232): join a directory to the
    /// session's additional working-directory set through the shared slot,
    /// extend the sandbox boundary, re-assemble the prompt and arm an
    /// extension watcher for the new root. `None` is the bare show-list
    /// form; the argument resolves at the apply arm (a bad path is an
    /// arm-level error). Idle-only like `/cd`.
    AddDir(
        /// The text after `/add-dir` (`None` when absent).
        Option<String>,
    ),
    /// The ide command (REQ-SHADOW-049-IDE-CMD): manage the IDE
    /// integration connection. `None` is the bare connect-or-show form;
    /// `Some("disconnect")` closes the connection. Idle-only like `/cd`.
    Ide(
        /// The argument after `/ide` (`None` when absent).
        Option<String>,
    ),
    /// An ordinary prompt (the only route that can reach the provider).
    Prompt,
}

/// One parsed `/experimental` action (contract 221): the argument grammar
/// of the runtime flag surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExperimentalAction {
    /// `/experimental` — render the catalogue.
    List,
    /// `/experimental <name>` — flip the named flag.
    Flip {
        /// The flag name.
        name: String,
    },
    /// `/experimental <name> on|off` — set the named flag explicitly.
    Set {
        /// The flag name.
        name: String,
        /// The explicit target value.
        value: bool,
    },
}

/// Advances the runtime permission mode by one shift+tab step (contract
/// 182): `ask ⇄ allow` shuttle; `never` is not in the cycle — it only ever
/// exists as the configured starting point (or the `--no-approve` fold,
/// review C1), and one press leaves it for `ask` (the CC `bypass → default`
/// leave semantics). The write goes through the SAME single-source mapping
/// the startup assembly uses (review C2 — no second match table), and
/// nothing is persisted.
pub(crate) fn cycle_runtime_mode(
    context: &shadow_core::ToolContext,
    mode: &mut shadow_tui::render::PermissionMode,
) {
    let next = match mode {
        shadow_tui::render::PermissionMode::Ask => shadow_tui::render::PermissionMode::Allow,
        _ => shadow_tui::render::PermissionMode::Ask,
    };
    // The display vocabulary's labels are the mode-string vocabulary: the
    // label feeds the single source instead of a parallel table.
    let (policy, never) = crate::approval_policy_for_mode(next.label());
    if let Some(gate) = context.permission() {
        gate.set_policy(policy);
        gate.set_no_approve(never);
    }
    *mode = next;
}

/// The status-bar display mode for one runtime mode string (contract 182):
/// the injection-side projection through the single-source mapping. When the
/// `--no-approve` flag is present in an `ask` session, the fold is to
/// `never` — the deny the flag installs IS the never mode (the equivalence
/// documented on `permission_model`), so the bar shows the live gate's
/// truth (review C1). Under `allow` the allow policy dominates the gate and
/// the display stays `allow`.
#[must_use]
pub(crate) fn display_mode(mode: &str, no_approve: bool) -> shadow_tui::render::PermissionMode {
    if no_approve && mode != "allow" {
        return shadow_tui::render::PermissionMode::Never;
    }
    match crate::approval_policy_for_mode(mode) {
        (shadow_execpolicy::ApprovalPolicy::Never, _) => shadow_tui::render::PermissionMode::Allow,
        (_, true) => shadow_tui::render::PermissionMode::Never,
        _ => shadow_tui::render::PermissionMode::Ask,
    }
}

/// Projects the provider effort vocabulary onto the status-bar display
/// vocabulary (contract 182): the two enums are deliberately separate so
/// `shadow-tui` never depends on the provider crate.
#[must_use]
pub(crate) fn cli_effort_to_display(
    effort: shadow_provider::EffortLevel,
) -> shadow_tui::render::EffortLevel {
    match effort {
        shadow_provider::EffortLevel::Low => shadow_tui::render::EffortLevel::Low,
        shadow_provider::EffortLevel::Medium => shadow_tui::render::EffortLevel::Medium,
        shadow_provider::EffortLevel::High => shadow_tui::render::EffortLevel::High,
        shadow_provider::EffortLevel::Max => shadow_tui::render::EffortLevel::Max,
    }
}

/// The `/experimental` usage error for an unparseable argument (contract
/// 221): names the offending token and restates the grammar.
pub(crate) fn experimental_usage(offending: &str) -> String {
    format!("invalid argument `{offending}` (usage: /experimental [<name> [on|off]])")
}

/// Parses the `/experimental` argument tail (contract 221): no argument is
/// the list form, `<name>` flips, `<name> on|off` sets, anything else is
/// the usage error the host arm renders.
pub(crate) fn parse_experimental(arg: &str) -> Result<ExperimentalAction, String> {
    if arg.is_empty() {
        return Ok(ExperimentalAction::List);
    }
    let mut parts = arg.split_whitespace();
    let name = parts.next().unwrap_or_default();
    match parts.next() {
        None => Ok(ExperimentalAction::Flip {
            name: name.to_owned(),
        }),
        Some("on") => match parts.next() {
            None => Ok(ExperimentalAction::Set {
                name: name.to_owned(),
                value: true,
            }),
            Some(extra) => Err(experimental_usage(extra)),
        },
        Some("off") => match parts.next() {
            None => Ok(ExperimentalAction::Set {
                name: name.to_owned(),
                value: false,
            }),
            Some(extra) => Err(experimental_usage(extra)),
        },
        Some(value) => Err(experimental_usage(value)),
    }
}

/// The `/experimental` route (contract 221), `None` when the line is not
/// this command — the same word-boundary rule as `/effort`:
/// "/experimentalfoo" is NOT this command.
pub(crate) fn experimental_route(trimmed: &str) -> Option<SubmitRoute> {
    let rest = trimmed
        .strip_prefix("/experimental")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))?;
    // Parse here so the route carries the outcome — the host arm only
    // applies state and renders.
    Some(SubmitRoute::Experimental(parse_experimental(rest.trim())))
}

/// Runs one parsed `/experimental` action against the session's flag state
/// (contract 221). Pure over the flag state so every output face is
/// directly testable. The Minimal filter face is NOT here — it lives once,
/// in the host arm's `render_filtered_dispatch`, ahead of the parse
/// outcome. Errors are named, never silent.
pub(crate) fn experimental_output(
    state: &shadow_flags::FlagState,
    action: &ExperimentalAction,
) -> Result<String, String> {
    let now = chrono::Utc::now();
    match action {
        ExperimentalAction::List => Ok(shadow_flags::ExperimentalCommand::render(state, now)),
        ExperimentalAction::Flip { name } => {
            let value = !state.is_enabled(name);
            shadow_flags::ExperimentalCommand::apply(state, name, value, now)
                .map_err(|error| error.to_string())
        }
        ExperimentalAction::Set { name, value } => {
            shadow_flags::ExperimentalCommand::apply(state, name, *value, now)
                .map_err(|error| error.to_string())
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one routing table per submitted line: the arm ORDER is the priority contract (141/142/160/178/207/221), and splitting the table hides it"
)]
#[must_use]
pub(crate) fn route_submit(line: &str) -> SubmitRoute {
    if matches!(classify_submit(line), SubmitOutcome::Quit) {
        return SubmitRoute::Quit;
    }
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("/compact") {
        // Word-boundary rule (the /dream discipline): "/compactfoo" is NOT
        // the compact command — it falls through to the generic slash arm.
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            let instructions = rest.trim();
            // The pivot-picker subcommand is the EXACT word (contract 199):
            // any other argument keeps the full-round custom-instruction
            // semantics — "/compact selectable" compacts with that focus.
            if instructions == "select" {
                return SubmitRoute::CompactSelect;
            }
            return SubmitRoute::Compact(
                (!instructions.is_empty()).then(|| instructions.to_owned()),
            );
        }
    }
    if let Some(rest) = trimmed
        .strip_prefix("/clear")
        .or_else(|| trimmed.strip_prefix("/reset"))
        .or_else(|| trimmed.strip_prefix("/new"))
    {
        // `/reset` and `/new` are /clear aliases (the claude-code parity; no
        // independent command exists under either name).
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            return SubmitRoute::Clear;
        }
    }
    if let Some(rest) = trimmed
        .strip_prefix("/dream")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Same word-boundary rule as `/remember`: "/dreamxyz" is NOT the
        // dream command (it falls through to the generic slash arm, where a
        // user-defined command or the unknown-command notice handles it) —
        // a bare prefix match would hijack every /dream* line into running
        // a consolidation pass.
        let _ = rest;
        return SubmitRoute::Dream;
    }
    if let Some(rest) = trimmed
        .strip_prefix("/remember")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return SubmitRoute::Remember(rest.trim().to_owned());
    }
    if let Some(rest) = trimmed
        .strip_prefix("/effort")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Contract 182: parse here so the route carries the outcome — the
        // host arm only applies state and renders the notice. An absent
        // argument is the show-current form (`None`); an unparseable one is
        // the usage error the host arm renders.
        let arg = rest.trim();
        let parsed = if arg.is_empty() {
            Ok(None)
        } else {
            shadow_provider::EffortLevel::from_str(arg)
                .map(Some)
                .map_err(|_original| {
                    format!("invalid effort level `{arg}` (valid: low / medium / high / max)")
                })
        };
        return SubmitRoute::Effort(parsed);
    }
    if let Some(route) = experimental_route(trimmed) {
        return route;
    }
    if trimmed == "/mcp" {
        // Contract 183 revision: the local MCP panel — `/mcp` alone is the
        // route; the `/mcp:<name>` / `/mcp <name>` parameter forms are
        // retired and fall through to the generic slash arm, where the
        // host-args notice answers the space form ("takes no arguments" —
        // never the dispatcher's misleading "unknown command `/mcp`") and
        // "/mcpdocs" / the colon form stay genuinely unknown the way they
        // always were.
        return SubmitRoute::Mcp;
    }
    if trimmed == "/vault" {
        // REQ-SHADOW-040-TUI: the local vault panel — `/vault` alone is
        // the route (no argument forms).
        return SubmitRoute::Vault;
    }
    // The debug panel absorbed `/status` (REQ-SHADOW-DEBUG): both spellings
    // reach it, with the same word-boundary guard ("/statusxyz" is NOT this
    // command). Arguments are ignored — the panel has no parameter form.
    for word in ["/debug", "/status"] {
        if let Some(rest) = trimmed
            .strip_prefix(word)
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let _ = rest;
            return SubmitRoute::Debug;
        }
    }
    if let Some(rest) = trimmed
        .strip_prefix("/resume")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Contract 192: same word-boundary rule as `/remember` —
        // "/resumefoo" is NOT this command. No argument is the picker form.
        let arg = rest.trim();
        return SubmitRoute::Resume((!arg.is_empty()).then(|| arg.to_owned()));
    }
    if let Some(rest) = trimmed
        .strip_prefix("/rename")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return SubmitRoute::Rename(rest.trim().to_owned());
    }
    if let Some(rest) = trimmed
        .strip_prefix("/rewind")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Contract 193: same word-boundary rule — "/rewindfoo" is NOT this
        // command. Arguments are ignored (the picker has no parameter
        // form), the `/status` discipline.
        let _ = rest;
        return SubmitRoute::Rewind;
    }
    if let Some(rest) = trimmed
        .strip_prefix("/reload")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // Contract 228: same word-boundary rule — "/reloadfoo" is NOT this
        // command. No argument form (the reload face takes none).
        let _ = rest;
        return SubmitRoute::Reload;
    }
    // The `/cd` family (2026-10-03 review F-21): one loop over the
    // word-boundary commands — the 230 review flagged the boundary rule as
    // the trap a second hand-rolled copy would diverge on. `None` is the
    // bare form; the argument resolves at the apply arm.
    for (word, is_cd) in [("/cd", true), ("/add-dir", false)] {
        if let Some(rest) = trimmed
            .strip_prefix(word)
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            let arg = rest.trim();
            let arg = (!arg.is_empty()).then(|| arg.to_owned());
            return if is_cd {
                SubmitRoute::Cd(arg)
            } else {
                SubmitRoute::AddDir(arg)
            };
        }
    }
    if let Some(rest) = trimmed
        .strip_prefix("/ide")
        .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        // REQ-SHADOW-049-IDE-CMD: same word-boundary rule — "/idefoo" is
        // NOT this command. Bare form connects or shows status; the only
        // recognised argument is "disconnect".
        let arg = rest.trim();
        return SubmitRoute::Ide((!arg.is_empty()).then(|| arg.to_owned()));
    }
    if let Some(rest) = trimmed.strip_prefix("!!") {
        return SubmitRoute::Bang {
            excluded: true,
            command: rest.trim().to_owned(),
        };
    }
    if let Some(rest) = trimmed.strip_prefix('!') {
        return SubmitRoute::Bang {
            excluded: false,
            command: rest.trim().to_owned(),
        };
    }
    if trimmed.starts_with('/') {
        return SubmitRoute::Command(trimmed.to_owned());
    }
    SubmitRoute::Prompt
}

/// The rejection notice for a refused `!` submission (contract 141): rendered
/// through the existing error projection so it is visible in the timeline —
/// never persisted and never spawned.
pub(crate) fn bang_rejection_event(message: &str) -> shadow_protocol::Event {
    transient_error_event("bash_exec", message)
}

/// A transient operator-facing error event (contracts 141/142): rendered
/// through the error projection so it is visible in the timeline — never
/// persisted and never sent to the provider. Timestamps come from the core
/// clock face, the same authority every persisted event uses.
pub(crate) fn transient_error_event(kind: &str, message: &str) -> shadow_protocol::Event {
    shadow_protocol::Event {
        seq: 0,
        ts: SystemClock.now(),
        turn_id: String::new(),
        kind: shadow_protocol::EventKind::Error {
            kind: kind.to_owned(),
            message: message.to_owned(),
        },
        origin: None,
    }
}

/// The `/mcp` panel snapshot (contract 183 revision): converts the wiring
/// reports into the render layer's panel state — pure, so the row model is
/// directly testable. The conversion lives HERE because `shadow-tui` does
/// not depend on the mcp crate.
///
/// `connecting` (contract 186 revision) is the count of declared servers
/// whose handshakes are still in flight; failed servers ride the panel as
/// non-navigable rows so an unreachable server never silently disappears.
pub(crate) fn mcp_panel_from(
    reports: &[shadow_mcp::McpServerReport],
    failed: &[String],
    connecting: usize,
) -> shadow_tui::render::McpPanel {
    shadow_tui::render::McpPanel {
        servers: reports
            .iter()
            .map(|report| shadow_tui::render::McpPanelServer {
                name: report.name.clone(),
                transport: report.transport.to_owned(),
                trusted: report.trusted,
                tools: report
                    .tools
                    .iter()
                    .map(|tool| shadow_tui::render::McpPanelTool {
                        name: tool.name.clone(),
                        description: tool.description.clone(),
                    })
                    .collect(),
            })
            .collect(),
        failed: failed.to_vec(),
        connecting,
        cursor: 0,
        expanded: None,
    }
}

/// The pending-handshake count for the `/mcp` panel (contract 186
/// revision): declared servers that have neither landed a report nor been
/// reported failed, while the background wiring is still live. Zero once
/// the landing fired, so the connecting state can never linger.
pub(crate) fn mcp_pending_count(
    background: &crate::run::McpBackgroundWiring,
    reports: &[shadow_mcp::McpServerReport],
    failed: &[String],
) -> usize {
    if background.outcomes.is_none() {
        return 0;
    }
    background
        .servers
        .iter()
        .filter(|server| {
            !reports.iter().any(|report| report.name == server.name)
                && !failed.iter().any(|name| name == &server.name)
        })
        .count()
}

/// Discovers invocable skills for the slash menu (contract 142): the project
/// tree plus the global directory, gated by project trust like every other
/// project-content surface. Parse errors are diagnostics, not fatal.
/// Contract 207: Minimal skips the discovery face entirely — zero
/// `SkillLoader` calls, so the menu's skill area is empty and no parse
/// diagnostic can exist. The trust bit rides the assembly's ONE config read
/// (the [`TuiAssembly`] field) — a second `load_config()` here was duplicate
/// I/O, a TOCTOU window and a masked startup failure (shadow-cli review
/// CLI-9, the same shape the effort path retired).
pub(crate) fn discover_skills(
    startup_profile: shadow_protocol::StartupProfile,
    project_trusted: bool,
) -> (Vec<shadow_skills::Skill>, Vec<String>) {
    if startup_profile.is_minimal() {
        return (Vec::new(), Vec::new());
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // The resolver's None ("no home determinable") passes through untouched:
    // the loader then skips the global tier entirely — never a CWD-relative
    // stand-in, which would let a repo-supplied directory impersonate the
    // operator's globals (review 2026-09-01 on commit 082b5d2).
    let loader = shadow_skills::SkillLoader::new(
        cwd,
        crate::completion::global_skills_dir(),
        project_trusted,
    );
    let (skills, mut errors) = loader.discover();
    // The untrusted skip hint rides the same notice channel, single-sourced
    // on the loader: without it a trust-gated skip is indistinguishable
    // from "no skills exist" (contract 086 observability family).
    if let Some(hint) = loader.untrusted_skip_diagnostic() {
        errors.push(hint);
    }
    // The errors ride back to the caller: discovery runs INSIDE the alternate
    // screen, so raw stderr here would corrupt the ratatui grid — the caller
    // surfaces them as timeline notices instead.
    (skills, errors)
}

/// The busy rejection for a second `!` while one is in flight (contract 141):
/// one command at a time; the operator cancels with Esc first.
#[must_use]
pub fn bang_busy_rejection() -> shadow_protocol::Event {
    bang_rejection_event("a `!` command is already running; press Esc to cancel it first")
}

/// Guards a direct-exec start (contract 141): an empty command body is
/// rejected before any spawn attempt.
///
/// # Errors
///
/// Returns the rejection message for the caller to surface as a visible
/// error event instead of spawning.
pub fn start_bang_guard(command: &str) -> Result<(), String> {
    if command.is_empty() {
        return Err("`!` needs a command body".to_owned());
    }
    Ok(())
}

/// One finished `!` direct exec's terminal state (contract 141).
#[derive(Debug, Clone)]
pub struct BangResult {
    /// Captured combined output; the shared truncation marker is stamped when
    /// the byte cap latched (head preserved, tool collection semantics).
    pub output: String,
    /// The shell exit code; `None` when cancelled or timed out.
    pub exit_code: Option<i32>,
    /// True when the run was killed at the execution-timeout deadline —
    /// distinguishable from a user cancellation only through this flag
    /// (contract 141 review fix).
    pub timed_out: bool,
}

/// Runs one direct-exec command to its terminal state (contract 141): the
/// shared local-shell face with NO permission gate and NO sandbox — user
/// explicit input IS the authorization — bounded by the shared default tool
/// timeout. Cancelling drops the run future, whose armed process-group guard
/// kills the whole group; the cancelled result keeps no partial output and no
/// exit code.
///
/// This function holds no agent/provider handle, so a direct exec cannot
/// reach the provider by construction (the submission never queries). The
/// timeout is caller-chosen so tests can exercise the deadline path fast.
///
/// # Errors
///
/// Returns the diagnostic when the platform cannot spawn a POSIX shell.
pub async fn run_bang_command(
    command: String,
    run_timeout: std::time::Duration,
    cancel_rx: tokio::sync::oneshot::Receiver<()>,
) -> Result<BangResult, String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let run = run_shell_direct(&command, &cwd, run_timeout);
    tokio::pin!(run);
    tokio::select! {
        out = &mut run => match out {
            Ok(child) => Ok(BangResult {
                output: child.output,
                exit_code: child.exit_code,
                timed_out: child.timed_out,
            }),
            Err(e) => Err(e.to_string()),
        },
        () = async { let _ = cancel_rx.await; } => {
            Ok(BangResult {
                output: String::new(),
                exit_code: None,
                timed_out: false,
            })
        }
    }
}

/// Builds the terminal-state event of one direct exec (contract 141): one
/// event per run carrying command, output, status and the exclude flag. `seq`
/// is a stand-in — the session store assigns the real append order on
/// persist.
#[must_use]
pub fn bash_exec_event(
    turn_id: &str,
    command: &str,
    excluded: bool,
    result: &BangResult,
) -> shadow_protocol::Event {
    shadow_protocol::Event {
        seq: 0,
        ts: SystemClock.now(),
        turn_id: turn_id.to_owned(),
        kind: shadow_protocol::EventKind::BashExec {
            command: command.to_owned(),
            output: result.output.clone(),
            exit_code: result.exit_code,
            excluded,
            timed_out: result.timed_out,
        },
        origin: None,
    }
}

/// The contract-234 slash activation RECORD: the operator's explicit
/// `/skill-name` submit is one of the two face every skill shares (the
/// ONLY face a `disable-model-invocation` skill has — its model read face
/// is closed). Resolves the line's command token against the assembly-time
/// snapshot; returns the record event to persist and render, `None` when
/// the line carries no slash token, the session has no skills face, or the
/// skill was already activated (re-submitting an active skill, an unknown
/// or opted-out name). Observation only — no tool call is gated on it.
/// `seq` is a stand-in — the store assigns the real append order on
/// persist.
#[must_use]
pub(crate) fn skill_slash_activation_event(
    agent: &AgentLoop,
    line: &str,
) -> Option<shadow_protocol::Event> {
    let name = shadow_commands::parse_command_line(line)?.0;
    let record = agent.tool_context().skill_activations().get()?;
    let mut state = shadow_protocol::lock::lock(record);
    let active = state.record_by_slash(name)?;
    // The record destructures by value: the event takes the fields without
    // a second copy of each.
    let shadow_core::toolkit::RecordedActivation {
        name: skill,
        allowed_tools,
    } = active;
    Some(shadow_protocol::Event {
        seq: 0,
        ts: shadow_core::agent::session_clock().now(),
        turn_id: "skill".to_owned(),
        kind: shadow_protocol::EventKind::SkillActivated {
            skill,
            source: "slash".to_owned(),
            allowed_tools,
        },
        origin: None,
    })
}

/// The captured output of one terminal-state BashExec event (the driver's
/// live-injection step reads the terminal state back off the built event).
#[must_use]
pub(crate) fn event_output(event: &shadow_protocol::Event) -> &str {
    match &event.kind {
        shadow_protocol::EventKind::BashExec { output, .. } => output,
        _ => "",
    }
}

/// The exit code of one terminal-state BashExec event.
#[must_use]
pub(crate) fn event_exit_code(event: &shadow_protocol::Event) -> Option<i32> {
    match &event.kind {
        shadow_protocol::EventKind::BashExec { exit_code, .. } => *exit_code,
        _ => None,
    }
}

/// Whether one terminal-state BashExec event was a timeout kill.
#[must_use]
pub(crate) fn event_timed_out(event: &shadow_protocol::Event) -> bool {
    match &event.kind {
        shadow_protocol::EventKind::BashExec { timed_out, .. } => *timed_out,
        _ => false,
    }
}

/// True when the key event is the Esc cancel for a running direct exec
/// (contract 141). Kept OUT of [`key_router`] deliberately: the frozen key
/// surface (contract 130) gains no idle binding — Esc means cancel ONLY while
/// a direct exec is in flight, so the loop checks this before the reducer.
#[must_use]
pub(crate) fn is_bang_cancel_key(event: &Event) -> bool {
    matches!(event, Event::Key(key) if key.code == KeyCode::Esc && key.kind == KeyEventKind::Press)
}

/// The branch `git` reports for `cwd`, or `None` when `git` cannot answer:
/// no repository, an unborn branch, a `safe.directory` refusal, no `git`
/// binary. Kept apart from the fallback so [`BranchLabel`] never caches a
/// read that FAILED — a cached fallback froze the footer for the rest of the
/// session once git could answer again (2026-11-03 review defect).
///
/// A detached HEAD answers with the literal `HEAD`; that is no label, so the
/// checkout's short sha stands in (2026-11-03 review: the periodic refresh
/// made a mid-session `git checkout <tag>` swap the branch name for the
/// meaningless token).
fn git_branch(cwd: &std::path::Path) -> Option<String> {
    let name = run_git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if name != "HEAD" {
        return Some(name);
    }
    run_git(cwd, &["rev-parse", "--short", "HEAD"])
}

/// One `git -C <cwd> <args>` query, trimmed; `None` when the command fails,
/// prints nothing, or is not UTF-8.
fn run_git(cwd: &std::path::Path, args: &[&str]) -> Option<String> {
    std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// The cwd's short directory name — the label outside a repository.
fn short_dir_name(cwd: &std::path::Path) -> String {
    cwd.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The footer branch label (`UiStats::branch`), read on the POLLER thread.
///
/// Contract 230 revision (2026-11-03): the label is DERIVED state — the boot
/// read pinned it to the branch checked out when shadow started, so a
/// `git switch` made outside the session never reached the footer.
///
/// Second pass (2026-11-03 review): this type performs the blocking work —
/// the `.git` walk and the `git` spawn — so it must never run on the TUI
/// task. [`BranchPoller`] owns it on a dedicated thread; the loop only reads
/// [`BranchShare`]'s published snapshot. A hung mount (NFS/SMB server gone)
/// therefore stalls the poller alone, never key handling, streaming repaints
/// or the shutdown watch.
///
/// The poller's `park_timeout` cadence IS the throttle, so there is no
/// timestamp here: one beat, at most one read.
#[derive(Debug, Clone)]
pub(crate) struct BranchLabel {
    /// The directory the current label was read from (the session cwd).
    cwd: PathBuf,
    label: String,
    /// The repository HEAD that produced `label`, or `None` where no stamp
    /// can prove anything (only failed reads, and the cases [`HeadStamp::of`]
    /// refuses). An equal stamp proves the label cannot have moved, so the
    /// `git` spawn is skipped. Taken BEFORE the read: a switch racing the
    /// read then leaves a stale stamp, and the next beat re-reads instead of
    /// freezing.
    head_stamp: Option<HeadStamp>,
    /// Label reads performed by this instance. Test-only witness for the cost
    /// guard: an unchanged HEAD must add none (comparing the returned value
    /// cannot tell a skipped read from a re-read).
    #[cfg(test)]
    reads: u32,
}

/// What one [`BranchLabel::sync`] did — the caller needs to tell "skipped"
/// from "read and unchanged", which the label value alone cannot express.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncOutcome {
    /// HEAD is unchanged: the stamp short-circuited before any read, so no
    /// `git` process ran.
    Skipped,
    /// A read ran and the label did not move.
    ReadUnchanged,
    /// A read ran and the label moved.
    Moved,
}

/// What [`BranchLabel`] knows about the HEAD that produced the current label.
///
/// The stamp is HEAD's CONTENT, not its `(mtime, len)`: a timestamp is not
/// proof. A branch switch of equal-length names inside one tick on a
/// second-granularity filesystem (FAT, some SMB/NFS mounts) rewrites the file
/// with an identical pair, and a timestamp-preserving restore replays one.
/// The content IS the branch ref (`ref: refs/heads/<name>`, or the raw sha
/// when detached), so an equal value really does prove the ref was not
/// re-pointed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HeadStamp {
    /// `<gitdir>/HEAD`'s content.
    Head(String),
    /// No repository is reachable from the cwd, so the label is the cwd's
    /// short name — stable until the cwd moves or a repository appears.
    NoRepo,
}

impl HeadStamp {
    /// The stamp of the repository reachable from `cwd`; `None` where the
    /// stamp cannot model what `git` will answer, leaving the `git` spawn as
    /// the only truth:
    /// - `GIT_DIR` / `GIT_WORK_TREE` point `git` at a repository the walk
    ///   below cannot see,
    /// - the reftable backend (`<gitdir>/reftable/`) keeps a constant
    ///   `ref: refs/heads/.invalid` sentinel in HEAD and moves the ref
    ///   under `reftable/`,
    /// - HEAD is unreadable, or a `.git` FILE names a gitdir that does not
    ///   resolve.
    fn of(cwd: &std::path::Path) -> Option<Self> {
        if std::env::var_os("GIT_DIR").is_some() || std::env::var_os("GIT_WORK_TREE").is_some() {
            return None;
        }
        match discover_git_dir(cwd) {
            // Nothing to prove: the walk found no `.git` anywhere above.
            GitDir::Absent => Some(Self::NoRepo),
            // A `.git` exists but does not resolve — never claim stability.
            GitDir::Unresolved => None,
            GitDir::Found(gitdir) => {
                if gitdir.join("reftable").is_dir() {
                    return None;
                }
                std::fs::read_to_string(gitdir.join("HEAD"))
                    .ok()
                    .map(Self::Head)
            }
        }
    }
}

/// What [`discover_git_dir`] found, with the two "no directory" outcomes kept
/// apart: `Absent` can license a stable `NoRepo` stamp (only when the matching
/// read also fails — see [`BranchLabel::reread`]), while `Unresolved` must
/// fall back to spawning `git` (a wrong-but-cached answer is the freeze
/// defect).
enum GitDir {
    Found(PathBuf),
    Absent,
    Unresolved,
}

/// The git directory of the repository containing `cwd`, found by walking up
/// (a subdirectory cwd is the common case; `git -C` walks the same way). A
/// `.git` FILE is a linked worktree or a submodule and carries
/// `gitdir: <path>`, relative to the file's own directory. A BARE repository
/// has no `.git` at all: its own directory holds `HEAD` and `objects`, and
/// `git -C` answers there, so the walk must recognise it — reporting `Absent`
/// would cache a per-directory-name label that never follows a commit.
fn discover_git_dir(cwd: &std::path::Path) -> GitDir {
    for dir in cwd.ancestors() {
        let candidate = dir.join(".git");
        if candidate.is_dir() {
            return GitDir::Found(candidate);
        }
        if candidate.is_file() {
            let Ok(text) = std::fs::read_to_string(&candidate) else {
                return GitDir::Unresolved;
            };
            let Some(target) = text.trim().strip_prefix("gitdir:") else {
                return GitDir::Unresolved;
            };
            let path = dir.join(target.trim());
            return if path.is_dir() {
                GitDir::Found(path)
            } else {
                GitDir::Unresolved
            };
        }
        // The bare layout: `HEAD` plus `objects/` directly in `dir`.
        if dir == cwd && dir.join("HEAD").is_file() && dir.join("objects").is_dir() {
            return GitDir::Found(dir.to_path_buf());
        }
    }
    GitDir::Absent
}

impl BranchLabel {
    /// Reads the label for `cwd` now (the boot face, before the UI is live,
    /// and the seed the poller starts from).
    pub(crate) fn at(cwd: &std::path::Path) -> Self {
        let mut label = Self {
            cwd: cwd.to_path_buf(),
            label: String::new(),
            head_stamp: None,
            #[cfg(test)]
            reads: 0,
        };
        // Stamp BEFORE the read (see `head_stamp`).
        let stamp = HeadStamp::of(cwd);
        label.reread(cwd, stamp);
        label
    }

    /// Re-reads the label and records the stamp that guards the next read.
    /// Returns whether the label MOVED.
    ///
    /// A stamp is kept only when it is CONSISTENT with the outcome, because a
    /// stamp licenses skipping every later read:
    /// - a failed read is never cached under a HEAD stamp: HEAD's content can
    ///   stay byte-identical while the reason git failed disappears — a fresh
    ///   repository's first commit resolves an unborn branch without rewriting
    ///   HEAD (the branch ref is already in it), and a `safe.directory`
    ///   refusal or a missing `git` binary is fixed without touching it either;
    /// - a walk that found no repository is never cached when git DID answer
    ///   (a bare repository reached through `cwd` itself, or a `.git` the walk
    ///   could not model): the fallback name would then be frozen.
    ///
    /// Caching either froze the footer for the rest of the session.
    fn reread(&mut self, cwd: &std::path::Path, stamp: Option<HeadStamp>) -> SyncOutcome {
        self.count_read();
        let git = git_branch(cwd);
        let read_ok = git.is_some();
        let next = git.unwrap_or_else(|| short_dir_name(cwd));
        let moved = next != self.label;
        self.label = next;
        self.cwd = cwd.to_path_buf();
        self.head_stamp = match (read_ok, stamp) {
            (true, Some(HeadStamp::Head(content))) => Some(HeadStamp::Head(content)),
            // The one failed read that IS stable: no repository anywhere, so
            // the fallback is the cwd's short name.
            (false, Some(HeadStamp::NoRepo)) => Some(HeadStamp::NoRepo),
            _ => None,
        };
        if moved {
            SyncOutcome::Moved
        } else {
            SyncOutcome::ReadUnchanged
        }
    }

    /// Re-reads the label when the cwd moved or HEAD's stamp changed;
    /// otherwise keeps the cached read. The CALLER paces this — the poller's
    /// `park_timeout` is the only clock, so an unchanged HEAD costs one stamp
    /// read and no `git` process.
    pub(crate) fn sync(&mut self, cwd: &std::path::Path) -> SyncOutcome {
        if cwd != self.cwd {
            let stamp = HeadStamp::of(cwd);
            return self.reread(cwd, stamp);
        }
        // The cost guard: an unchanged HEAD cannot have moved the label, so
        // the `git` spawn is skipped entirely. Stamped BEFORE the label read,
        // so a switch racing it is caught on the next beat.
        let stamp = HeadStamp::of(cwd);
        if let Some(previous) = self.head_stamp.as_ref()
            && stamp.as_ref() == Some(previous)
        {
            return SyncOutcome::Skipped;
        }
        self.reread(cwd, stamp)
    }

    /// The label as it stands (a git branch short name, or the cwd short
    /// name outside a repository). Test-only: production reads the published
    /// [`BranchSnapshot`] through [`BranchShare`], never a live label.
    #[cfg(test)]
    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    /// How many label reads this instance performed (the cost guard's
    /// witness: an unchanged HEAD adds none).
    #[cfg(test)]
    pub(crate) fn reads(&self) -> u32 {
        self.reads
    }

    /// Counts one label read (test builds only).
    #[cfg(test)]
    fn count_read(&mut self) {
        self.reads = self.reads.saturating_add(1);
    }

    /// The production face of [`Self::count_read`]: nothing to count. The
    /// signature is shared with the test build so the call site reads the
    /// same either way.
    #[cfg(not(test))]
    #[expect(
        clippy::unused_self,
        reason = "the signature must match the test build's counter so the call site is shared"
    )]
    const fn count_read(&mut self) {}

    /// The published form of this label.
    fn snapshot(&self) -> BranchSnapshot {
        BranchSnapshot {
            cwd: self.cwd.clone(),
            label: self.label.clone(),
        }
    }
}

/// The point the poller publishes: the label together with the directory it
/// describes. Carrying the cwd is what lets a consumer refuse a snapshot
/// taken before a `/cd` that has not been re-read yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BranchSnapshot {
    cwd: PathBuf,
    label: String,
}

/// How often the poller re-reads HEAD. The poller's own beat is the ONLY
/// throttle: `refresh_stats` runs on every wake and the mid-turn ticker every
/// 100 ms, so a read per call would spawn `git` per keystroke. Half a second
/// keeps an out-of-session `git switch` effectively immediate (the boot face
/// measured 0.76–1.03 s for the whole switch), and `/cd` does not wait for a
/// beat at all — [`BranchShare::nudge`] wakes the thread at once.
pub(crate) const BRANCH_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(500);

/// The TUI-side face of the poller: a published snapshot, never a read.
///
/// Every method here is filesystem-free and process-free by construction —
/// that is the whole point of the split, and the structural guard pins it
/// (no `HeadStamp::of` / `git_branch` outside the poller thread).
#[derive(Debug, Clone)]
pub(crate) struct BranchShare {
    shared: Arc<BranchShared>,
}

#[derive(Debug)]
struct BranchShared {
    snapshot: std::sync::RwLock<Option<BranchSnapshot>>,
    /// Fires when the published label MOVED (a `/cd` landing on the same
    /// branch name is not a move: nothing visible changed).
    moved: tokio::sync::Notify,
    /// The `/cd` face's request for an immediate re-read.
    refresh_now: std::sync::atomic::AtomicBool,
    stop: std::sync::atomic::AtomicBool,
    /// Set by the thread right before it returns (the bounded-join witness).
    finished: std::sync::atomic::AtomicBool,
    /// Label reads the thread has performed (the cost guard's witness; the
    /// boot read is the seed, so callers subtract it).
    #[cfg(test)]
    reads: std::sync::RwLock<u32>,
    /// The poller's own handle, so `nudge` and `Drop` can unpark it.
    parker: std::sync::Mutex<Option<std::thread::Thread>>,
}

impl BranchShare {
    fn new() -> Self {
        Self {
            shared: Arc::new(BranchShared {
                snapshot: std::sync::RwLock::new(None),
                moved: tokio::sync::Notify::new(),
                refresh_now: std::sync::atomic::AtomicBool::new(false),
                stop: std::sync::atomic::AtomicBool::new(false),
                finished: std::sync::atomic::AtomicBool::new(false),
                #[cfg(test)]
                reads: std::sync::RwLock::new(0),
                parker: std::sync::Mutex::new(None),
            }),
        }
    }

    /// The label the poller published for `cwd`, or `None` while no snapshot
    /// covers it — the caller then keeps the previous frame rather than
    /// blanking the footer (a `/cd` whose nudge has not landed yet).
    pub(crate) fn label_for(&self, cwd: &std::path::Path) -> Option<String> {
        let snapshot = shadow_protocol::lock::read(&self.shared.snapshot);
        snapshot
            .as_ref()
            .filter(|snapshot| snapshot.cwd == cwd)
            .map(|snapshot| snapshot.label.clone())
    }

    /// Asks the poller to re-read now instead of at its next beat. Safe
    /// before the thread starts: the body checks the flag before parking.
    pub(crate) fn nudge(&self) {
        self.shared
            .refresh_now
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.unpark();
    }

    /// Resolves when the poller publishes a MOVED label. `notify_one` (not
    /// `notify_waiters`) is deliberate: a move published while nobody waits
    /// leaves a permit, so the next `moved()` returns at once instead of the
    /// change waiting for an unrelated keystroke.
    pub(crate) async fn moved(&self) {
        self.shared.moved.notified().await;
    }

    fn unpark(&self) {
        let parker = shadow_protocol::lock::lock(&self.shared.parker);
        if let Some(thread) = parker.as_ref() {
            thread.unpark();
        }
    }
}

/// Owns the thread that reads the label. Dropping it stops the thread.
pub(crate) struct BranchPoller {
    share: BranchShare,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl BranchPoller {
    /// Starts the poller over the shared cwd slot, seeded with the boot read
    /// so the first frame already carries a label. The slot is shared, so a
    /// `/cd` reaches the next beat with no extra plumbing.
    pub(crate) fn spawn(cwd: shadow_core::toolkit::CwdSlot, boot: BranchLabel) -> Self {
        Self::spawn_at(cwd, boot, BRANCH_POLL_INTERVAL)
    }

    /// The interval is injectable so a test can make the beat unreachable and
    /// prove the NUDGE (not the clock) produced the read.
    fn spawn_at(
        cwd: shadow_core::toolkit::CwdSlot,
        boot: BranchLabel,
        interval: std::time::Duration,
    ) -> Self {
        let share = BranchShare::new();
        let shared = Arc::clone(&share.shared);
        let spawned = std::thread::Builder::new()
            .name("shadow-branch".to_owned())
            .spawn(move || poll_loop(&shared, &cwd, boot, interval));
        Self {
            share,
            thread: match spawned {
                Ok(handle) => Some(handle),
                // A failed spawn is reported by the caller (the footer keeps
                // the boot label); there is no thread to stop.
                Err(error) => {
                    tracing::warn!(%error, "footer branch poller thread failed to start");
                    None
                }
            },
        }
    }

    /// Whether the poller thread actually started.
    pub(crate) fn started(&self) -> bool {
        self.thread.is_some()
    }

    /// The cloneable reader face.
    pub(crate) fn share(&self) -> BranchShare {
        self.share.clone()
    }

    /// Starts a poller with an explicit beat (tests only: a beat that never
    /// fires is what proves the nudge, and a short beat is what proves the
    /// cost guard).
    #[cfg(test)]
    pub(crate) fn spawn_at_for_test(
        cwd: shadow_core::toolkit::CwdSlot,
        boot: BranchLabel,
        interval: std::time::Duration,
    ) -> Self {
        Self::spawn_at(cwd, boot, interval)
    }

    /// How many beats performed a label READ (a skipped beat is not a read).
    /// Surfaced through the poller so the cost guard is measurable from the
    /// outside; the poller publishes it in `BranchSnapshot`'s sibling slot.
    #[cfg(test)]
    pub(crate) fn label_reads_for_test(&self) -> u32 {
        shadow_protocol::lock::read(&self.share.shared.reads).saturating_sub(1)
    }
}

impl BranchShare {
    /// A poller-less reader face for tests that only need the type (a route
    /// fixture never reads the label). Its snapshot is empty, so `label_for`
    /// answers `None` and callers keep their previous frame — exactly the
    /// production behaviour before the first beat.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::new()
    }

    /// Publishes a label for `cwd` without a thread — the consumer-side
    /// tests need a snapshot but must not start one (the point of those
    /// tests is that reading it touches no filesystem).
    #[cfg(test)]
    pub(crate) fn publish_for_test(&self, cwd: &std::path::Path, label: &str) {
        *shadow_protocol::lock::write(&self.shared.snapshot) = Some(BranchSnapshot {
            cwd: cwd.to_path_buf(),
            label: label.to_owned(),
        });
    }
}

/// The poller body: a beat (or a nudge), one read, one publish.
///
/// Every filesystem touch and every `git` spawn in the branch-label feature
/// happens on THIS thread, which is why a hung mount cannot freeze the UI.
fn poll_loop(
    shared: &BranchShared,
    cwd: &shadow_core::toolkit::CwdSlot,
    mut label: BranchLabel,
    interval: std::time::Duration,
) {
    set_parker(shared);
    // Publish the boot read at once: the first frame must not show an empty
    // branch segment while waiting out the first beat.
    let mut published = label.snapshot();
    *shadow_protocol::lock::write(&shared.snapshot) = Some(published.clone());
    loop {
        if shared.stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        // A nudge skips the wait entirely; an unpark that arrives after the
        // swap still lands (park consumes the token immediately).
        if !shared
            .refresh_now
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            std::thread::park_timeout(interval);
            if shared.stop.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
        }
        let outcome = label.sync(&cwd.get());
        record_reads(shared, &label);
        let snapshot = label.snapshot();
        if snapshot == published {
            continue;
        }
        *shadow_protocol::lock::write(&shared.snapshot) = Some(snapshot.clone());
        published = snapshot;
        // Only a MOVE wakes the loop: a cwd move that lands on the same name
        // changes nothing on screen, so it must not repaint.
        if outcome == SyncOutcome::Moved {
            shared.moved.notify_one();
        }
    }
    shared
        .finished
        .store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Registers the running thread's handle so `nudge` and `Drop` can unpark it.
fn set_parker(shared: &BranchShared) {
    let mut parker = shadow_protocol::lock::lock(&shared.parker);
    *parker = Some(std::thread::current());
}

/// Publishes the thread's read count (the cost guard's witness, test builds
/// only).
#[cfg(test)]
fn record_reads(shared: &BranchShared, label: &BranchLabel) {
    *shadow_protocol::lock::write(&shared.reads) = label.reads();
}

/// The production face of [`record_reads`]: nothing to publish.
#[cfg(not(test))]
const fn record_reads(_shared: &BranchShared, _label: &BranchLabel) {}

impl Drop for BranchPoller {
    fn drop(&mut self) {
        self.share
            .shared
            .stop
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.share.unpark();
        // Bounded wait, then detach. Joining unconditionally would let a
        // poller stuck inside a hung mount hold the session's exit — the very
        // freeze this split exists to prevent. In the normal path the thread
        // sees the stop on its next wake, so this exits within ~2 ms.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        while !self
            .share
            .shared
            .finished
            .load(std::sync::atomic::Ordering::Relaxed)
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        self.thread = None;
    }
}

#[cfg(test)]
mod tests {
    use super::{GitDir, HeadStamp, discover_git_dir};
    use std::path::{Path, PathBuf};

    /// Removes the fixture root on drop.
    struct RootGuard(PathBuf);

    impl Drop for RootGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_root() -> (PathBuf, RootGuard) {
        let dir = std::env::temp_dir().join(format!(
            "shadow-branch-stamp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp root");
        (dir.clone(), RootGuard(dir))
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent dir");
        }
        std::fs::write(path, text).expect("fixture write");
    }

    #[test]
    fn test_head_stamp_uses_the_head_content() {
        // The stamp must be HEAD's CONTENT: an (mtime, len) pair lets an
        // equal-length branch switch on a second-granularity filesystem look
        // unchanged, which froze the label for a whole session.
        let (root, _guard) = temp_root();
        let repo = root.join("repo");
        write(&repo.join(".git/HEAD"), "ref: refs/heads/aaa\n");
        let first = HeadStamp::of(&repo).expect("a repository stamp");
        assert_eq!(
            first,
            HeadStamp::Head("ref: refs/heads/aaa\n".to_owned()),
            "the stamp carries HEAD's exact content"
        );
        write(&repo.join(".git/HEAD"), "ref: refs/heads/bbb\n");
        let second = HeadStamp::of(&repo).expect("a repository stamp");
        assert_ne!(
            first, second,
            "two same-length branch refs must differ (no mtime dependence)"
        );
    }

    #[test]
    fn test_head_stamp_walks_up_from_a_subdirectory() {
        // The common cwd is a subdirectory: `git -C` walks up, and so must the
        // stamp — otherwise the cost guard never engages and every tick spawns
        // `git` for the life of the session.
        let (root, _guard) = temp_root();
        let repo = root.join("repo");
        write(&repo.join(".git/HEAD"), "ref: refs/heads/main\n");
        let nested = repo.join("crates/deep");
        std::fs::create_dir_all(&nested).expect("nested dir");
        assert_eq!(
            HeadStamp::of(&nested),
            HeadStamp::of(&repo),
            "the stamp is the containing repository's HEAD"
        );
    }

    #[test]
    fn test_head_stamp_resolves_a_gitdir_file() {
        // A linked worktree / submodule has `.git` as a FILE naming the real
        // gitdir; the stamp must follow it instead of giving up.
        let (root, _guard) = temp_root();
        let real = root.join("main.git");
        write(&real.join("HEAD"), "ref: refs/heads/worktree\n");
        let tree = root.join("tree");
        write(&tree.join(".git"), "gitdir: ../main.git\n");
        assert_eq!(
            HeadStamp::of(&tree),
            Some(HeadStamp::Head("ref: refs/heads/worktree\n".to_owned())),
            "the .git file's gitdir is the stamp source"
        );
    }

    #[test]
    fn test_head_stamp_refuses_the_reftable_backend() {
        // Reftable keeps a constant `ref: refs/heads/.invalid` in HEAD, so its
        // content proves nothing. Refusing the stamp is what keeps the label
        // following the real ref (under `<gitdir>/reftable/`).
        let (root, _guard) = temp_root();
        let repo = root.join("repo");
        write(&repo.join(".git/HEAD"), "ref: refs/heads/.invalid\n");
        write(&repo.join(".git/reftable/tables.list"), "");
        assert_eq!(
            HeadStamp::of(&repo),
            None,
            "an unmodelled HEAD must fall back to the git read"
        );
    }

    #[test]
    fn test_head_stamp_marks_an_absent_repository() {
        let (root, _guard) = temp_root();
        let plain = root.join("plain");
        std::fs::create_dir_all(&plain).expect("plain dir");
        assert_eq!(
            HeadStamp::of(&plain),
            Some(HeadStamp::NoRepo),
            "no repository above the cwd is a stable verdict"
        );
    }

    #[test]
    fn test_detached_head_labels_the_short_sha() {
        // `rev-parse --abbrev-ref HEAD` answers the literal `HEAD` when the
        // checkout is detached, which is no label at all. The refresh made
        // that token reach the footer mid-session, so it stands in for the
        // short sha instead.
        let (root, _guard) = temp_root();
        let repo = root.join("detached-repo");
        std::fs::create_dir_all(&repo).expect("repo dir");
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "smoke@test"],
            vec!["config", "user.name", "smoke"],
            vec!["commit", "--allow-empty", "-q", "-m", "fixture"],
            vec!["checkout", "-q", "--detach"],
        ] {
            let step = std::process::Command::new("git")
                .args(["-c", "commit.gpgsign=false"])
                .args(&args)
                .current_dir(&repo)
                .output()
                .expect("git runs");
            assert!(step.status.success(), "git {args:?} succeeds: {step:?}");
        }
        let label = super::BranchLabel::at(&repo);
        let sha = std::process::Command::new("git")
            .args([
                "-C",
                &repo.to_string_lossy(),
                "rev-parse",
                "--short",
                "HEAD",
            ])
            .output()
            .expect("git runs");
        let sha = String::from_utf8(sha.stdout)
            .expect("utf8")
            .trim()
            .to_owned();
        assert_ne!(label.label(), "HEAD", "the detached token is not a label");
        assert_eq!(label.label(), sha, "the footer names the detached commit");
    }

    #[test]
    fn test_bare_repository_cwd_is_recognised() {
        // A bare repository has no `.git` DIRECTORY: `HEAD` and `objects/` sit
        // in the cwd itself, and `git -C` answers there. Reporting the walk as
        // "absent" would cache the directory name as a stable label, so the
        // footer would never follow a commit made in the bare repo.
        let (root, _guard) = temp_root();
        let bare = root.join("bare.git");
        std::fs::create_dir_all(&bare).expect("bare dir");
        let init = std::process::Command::new("git")
            .args(["init", "-q", "--bare", &bare.to_string_lossy()])
            .output()
            .expect("git runs");
        assert!(init.status.success(), "git init --bare succeeds: {init:?}");
        assert!(!bare.join(".git").exists(), "a bare repo has no .git");
        assert!(
            matches!(discover_git_dir(&bare), GitDir::Found(_)),
            "the bare layout is the cwd's own gitdir"
        );
        assert!(
            matches!(HeadStamp::of(&bare), Some(HeadStamp::Head(_))),
            "the bare repository gets a content stamp, not a NoRepo verdict"
        );
    }

    #[test]
    fn test_unresolvable_gitdir_file_is_not_absent() {
        // A `.git` FILE naming a missing gitdir must NOT be reported as
        // `NoRepo`: caching that verdict would freeze the label, while the
        // truth may still resolve once the directory comes back.
        let (root, _guard) = temp_root();
        let tree = root.join("tree");
        write(&tree.join(".git"), "gitdir: ../missing.git\n");
        assert!(matches!(discover_git_dir(&tree), GitDir::Unresolved));
        assert_eq!(HeadStamp::of(&tree), None);
    }
}
