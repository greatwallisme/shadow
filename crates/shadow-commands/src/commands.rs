//! Slash command dispatch (contract 014).
//!
//! Built-in commands (`/status`, `/help`) plus user commands implemented as
//! markdown bodies or Lua scripts. Plugin-provided commands are isolated under
//! a `plugin:<name>:<cmd>` namespace so two plugins never collide. An unknown
//! command yields an [`CommandError::UnknownCommand`].

use std::collections::BTreeMap;

use shadow_lua::LuaSandbox;
use thiserror::Error;

/// The `plugin:<name>:<cmd>` separator.
pub const PLUGIN_SEPARATOR: &str = ":";

/// Errors produced while dispatching a slash command.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum CommandError {
    /// The command name is not registered.
    #[error("unknown command `/{}`", name)]
    UnknownCommand { name: String },
    /// The command body could not run.
    #[error("command `/{}` failed: {message}", name)]
    Execution { name: String, message: String },
}

/// The outcome of one dispatch.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub enum CommandResult {
    /// The command produced output.
    Output(String),
    /// The command produced a prompt expansion (REQ-SHADOW-043-COMMANDS):
    /// the rendered body is the user message a turn is driven with — the
    /// same semantics the skill-line expansion and MCP prompt expansion
    /// ride (contracts 142/226/229). Built-ins never produce this shape;
    /// custom commands (markdown / Lua) always do.
    Expansion(String),
    /// The command failed.
    Error(CommandError),
}

impl CommandResult {
    /// The output text, if the command succeeded.
    #[must_use]
    pub fn output(&self) -> Option<&str> {
        match self {
            Self::Output(text) => Some(text),
            Self::Expansion(_) | Self::Error(_) => None,
        }
    }

    /// The expansion text, if the command produced a prompt expansion.
    #[must_use]
    pub fn expansion(&self) -> Option<&str> {
        match self {
            Self::Expansion(text) => Some(text),
            _ => None,
        }
    }
}

/// A runnable command body.
#[derive(Debug, Clone)]
pub enum Command {
    /// A built-in handler.
    Builtin(Builtin),
    /// A markdown command body (REQ-SHADOW-043-COMMANDS): the body renders
    /// through the protocol template single source and dispatches as an
    /// [`CommandResult::Expansion`].
    Markdown {
        /// The rendered command body (the prompt template).
        body: String,
        /// The menu description (the frontmatter `description` key; empty
        /// when the file declared none — the menu renders the label alone).
        description: String,
    },
    /// A Lua script function executed in a shared sandbox.
    ///
    /// Carries the SAME `LuaCommandBinding` the host assembly already passes
    /// around, rather than its own `(sandbox, RegistryKey)` pair: two spellings
    /// of "one registered Lua command" drift, and this one leaked `mlua` into
    /// the crate's public API — every consumer of `Command` had to name the
    /// embedding library to pattern-match a slash command. The binding keeps
    /// the handle opaque and adds the script attribution the host needs.
    Lua(Box<shadow_lua::LuaCommandBinding>),
    /// An MCP server prompt registered as a slash command (contract 226).
    /// The dispatcher holds only the data; the execution face (`prompts/get`)
    /// belongs to the host that holds the connected clients — the
    /// interactive loop intercepts the line before dispatch, the way the
    /// host-driven built-ins route.
    McpPrompt {
        /// The configured server name.
        server: String,
        /// The prompt's name.
        prompt: String,
        /// Human-readable description for the completion menu (2026-10-01
        /// review fix: the description rode the wire and was dropped).
        description: String,
        /// Declared argument names, declaration order.
        arg_names: Vec<String>,
        /// The declared argument names marked `required` (2026-10-01 review
        /// fix): a submission missing one is refused locally.
        required_names: Vec<String>,
    },
}

impl Command {
    /// A markdown command with no menu description — the compact spelling
    /// for hosts that carry the description on the loader payload only.
    #[must_use]
    pub fn markdown(body: impl Into<String>) -> Self {
        Self::Markdown {
            body: body.into(),
            description: String::new(),
        }
    }

    /// A Lua command from a loader binding (REQ-SHADOW-043-CLI): the
    /// sandbox arc and the shared registry-key arc clone, so the SAME
    /// binding can re-register after a reload table swap.
    #[must_use]
    pub fn lua(binding: &shadow_lua::LuaCommandBinding) -> Self {
        Self::Lua(Box::new(binding.clone()))
    }
}

/// The exhaustive set of built-in commands: adding one is a compile error
/// until it is handled, instead of a runtime "unhandled built-in" error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    /// `/debug` (absorbing `/status`, REQ-SHADOW-DEBUG): the diagnostics
    /// panel. Host-driven like `/effort` — the interactive loop intercepts
    /// the line at `route_submit` and renders core's `status_text` plus the
    /// resource / skills / hooks sections and the event-log tail in a
    /// floating card above the activity row (contract 010 card-zone rule);
    /// this arm is the dispatcher's own fallback face — the interaction
    /// happens in the host, and unit tests pin the readiness summary shape.
    Debug,
    /// `/help`: list the registered command names.
    Help,
    /// `/compact`: run one explicit compaction round over the live session
    /// (contract 066). The dispatcher routes to the host's compaction path;
    /// the command layer itself holds no compaction logic.
    Compact,
    /// `/dream`: run the deterministic four-phase memory consolidation
    /// (contract 160). Host-driven like `/compact` — the command layer holds
    /// no memory logic; the host runs `DreamPass` and reports the outcome.
    Dream,
    /// `/remember <text>`: append one manual memory entry (contract 160).
    /// The host writes the topic file and index line through the same
    /// `MemoryStore` the extractor uses; missing text is a usage error.
    Remember,
    /// `/effort [level]`: runtime reasoning-effort adjust (contract 182).
    /// Host-driven like `/compact` — the interactive loop intercepts the
    /// line at `route_submit` and applies the runtime state; this arm is
    /// the dispatcher's own fallback face — v1's only production consumer is
    /// the interactive host routing, no non-interactive consumer exists
    /// (commands CM-2), and unit tests pin the usage summary shape.
    Effort,
    /// `/rewind`: open the checkpoint rewind picker (contract 193).
    /// Host-driven like `/compact` — the interactive loop intercepts the
    /// line at `route_submit`, opens the picker and resolves the
    /// three-choice restore; this arm is the dispatcher's own fallback
    /// face — v1's only production consumer is the interactive host
    /// routing, no non-interactive consumer exists (commands CM-2), and
    /// unit tests pin the usage summary shape.
    Rewind,
    /// `/experimental [name] [on|off]`: browse and toggle the runtime
    /// feature flags (contract 221). Host-driven like `/effort` — the
    /// interactive loop intercepts the line at `route_submit` and applies
    /// the session's flag state through `shadow-flags`' command logic;
    /// this arm is the dispatcher's own fallback face — v1's only
    /// production consumer is the interactive host routing, no
    /// non-interactive consumer exists (commands CM-2), and unit tests
    /// pin the usage summary shape.
    Experimental,
    /// `/reload`: rescan and apply hot-reload scopes (contract 228,
    /// REQ-SHADOW-043-CONFIG: the Command class is a live rescan scope
    /// now). Host-driven like `/effort` — the interactive loop
    /// intercepts the line at `route_submit` and runs the reload apply
    /// face (skills / agents / permissions / hooks / commands); this
    /// arm is the dispatcher's own fallback face — v1's only production
    /// consumer is the interactive host routing, no non-interactive
    /// consumer exists (commands CM-2), and unit tests pin the usage
    /// summary shape.
    Reload,
    /// `/cd <path>`: change the session working directory (contract 230,
    /// claude-code parity). Host-driven like `/effort` — the interactive
    /// loop intercepts the line at `route_submit`, validates and applies
    /// the move through the shared cwd slot and fires `cwd_changed`; this
    /// arm is the dispatcher's own fallback face — v1's only production
    /// consumer is the interactive host routing, no non-interactive
    /// consumer exists (commands CM-2), and unit tests pin the usage
    /// summary shape.
    Cd,
    /// `/add-dir <path>`: join a directory to the session's additional
    /// working-directory set (contract 232, claude-code parity).
    /// Host-driven like `/cd` — the interactive loop intercepts the line
    /// at `route_submit`, validates and applies the join through the
    /// shared additional-dirs slot and fires `dir_added`; this arm is
    /// the dispatcher's own fallback face — v1's only production
    /// consumer is the interactive host routing, no non-interactive
    /// consumer exists (commands CM-2), and unit tests pin the usage
    /// summary shape.
    AddDir,
    /// `/ide`: manage the IDE integration connection (REQ-SHADOW-049-IDE-CMD).
    /// Host-driven like `/effort` — the interactive loop intercepts the line
    /// at `route_submit` and runs the three-state connect/disconnect face;
    /// this arm is the dispatcher's own fallback face — v1's only production
    /// consumer is the interactive host routing, no non-interactive consumer
    /// exists (commands CM-2), and unit tests pin the usage summary shape.
    Ide,
}

impl Builtin {
    /// The one-line menu description (contract 142 revision): surfaced
    /// through the completion menu's description column. The exhaustive
    /// match keeps a new builtin from shipping without a description.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::Debug => "Show cache, resource, skills, hooks and debug events",
            Self::Help => "List the registered commands",
            Self::Compact => "Fold the conversation into a summary",
            Self::Dream => "Run the memory consolidation pass",
            Self::Remember => "Append a manual memory entry",
            Self::Effort => "Show or set the reasoning effort level",
            Self::Rewind => "Rewind files and/or conversation to a checkpoint",
            Self::Experimental => "Browse and toggle experimental feature flags",
            Self::Reload => "Rescan skills, agents, permissions and hooks",
            Self::Cd => "Change the session working directory",
            Self::AddDir => "Add a new working directory",
            Self::Ide => "Connect or disconnect the IDE integration",
        }
    }
}

/// A slash-command dispatcher with built-ins and layered registrations.
/// `Default` is the EMPTY dispatcher (no commands at all); only
/// [`CommandDispatcher::new`] carries the 11 built-ins. The two
/// constructors are intentionally distinct — embedders that want the
/// slash-command surface must call `new` (contract 014 review N-3: the
/// derived empty default used to be undocumented).
#[derive(Debug, Default)]
pub struct CommandDispatcher {
    commands: BTreeMap<String, Command>,
    /// The live render cells (REQ-SHADOW-042-COMMANDS). `None` renders
    /// every form verbatim (the dispatcher still serves as before).
    render_cells: Option<RenderCells>,
}

/// The live render cells (REQ-SHADOW-042-COMMANDS): the host hands over the
/// SAME `Arc`s its `ToolContext` holds, so a mid-session `/cd` or `/effort`
/// flip reaches the very next dispatch — one cell, no mirroring. An absent
/// cell set (`with_render_cells` never called) renders every form verbatim.
#[derive(Debug, Clone)]
pub struct RenderCells {
    /// The project working directory (live cell).
    pub project_dir: std::sync::Arc<std::sync::RwLock<std::path::PathBuf>>,
    /// The session id cell (`None` = the id form renders verbatim).
    pub session_id: std::sync::Arc<std::sync::RwLock<Option<String>>>,
    /// The session effort cell (`None` = the effort form renders verbatim).
    pub effort: std::sync::Arc<std::sync::RwLock<Option<String>>>,
}

impl CommandDispatcher {
    /// A dispatcher with the built-in commands registered.
    #[must_use]
    pub fn new() -> Self {
        let mut dispatcher = Self::default();
        dispatcher.register("debug", Command::Builtin(Builtin::Debug));
        // `/status` is an alias of `/debug` (REQ-SHADOW-DEBUG): the panel
        // absorbed the old cache-only face, and the old spelling keeps
        // working so muscle memory and scripts do not break.
        dispatcher.register("status", Command::Builtin(Builtin::Debug));
        dispatcher.register("help", Command::Builtin(Builtin::Help));
        dispatcher.register("compact", Command::Builtin(Builtin::Compact));
        dispatcher.register("dream", Command::Builtin(Builtin::Dream));
        dispatcher.register("remember", Command::Builtin(Builtin::Remember));
        dispatcher.register("effort", Command::Builtin(Builtin::Effort));
        dispatcher.register("rewind", Command::Builtin(Builtin::Rewind));
        dispatcher.register("experimental", Command::Builtin(Builtin::Experimental));
        dispatcher.register("reload", Command::Builtin(Builtin::Reload));
        dispatcher.register("cd", Command::Builtin(Builtin::Cd));
        dispatcher.register("add-dir", Command::Builtin(Builtin::AddDir));
        dispatcher.register("ide", Command::Builtin(Builtin::Ide));
        dispatcher
    }

    /// Attaches the live render cells (REQ-SHADOW-042-COMMANDS): the host
    /// passes the SAME `Arc`s its context holds, so the cells stay live — a
    /// mid-session `/cd` or `/effort` flip reaches the very next dispatch.
    #[must_use]
    pub fn with_render_cells(mut self, cells: RenderCells) -> Self {
        self.render_cells = Some(cells);
        self
    }

    /// Removes every custom command (markdown / Lua), keeping built-ins and
    /// MCP prompt nodes (REQ-SHADOW-043-CLI): the `/reload` swap face
    /// clears exactly the entries the custom-command re-registration owns,
    /// so a rescan rebuilds the table without touching host-routed arms or
    /// live MCP prompt routing.
    pub fn remove_custom_commands(&mut self) {
        self.commands.retain(|_, command| {
            !matches!(command, Command::Markdown { .. } | Command::Lua { .. })
        });
    }

    /// Registers a top-level command.
    ///
    /// A duplicate name REPLACES the previous registration (last write
    /// wins — commands CM-4, 批4c1): the hot-reload and profile faces build
    /// fresh dispatchers, so no production path depends on clobbering, and
    /// the stock builtin table is collision-free by construction (pinned by
    /// `test_stock_builtin_table_is_collision_free`). A future caller that
    /// must not clobber should check `get` first.
    pub fn register(&mut self, name: impl Into<String>, command: Command) {
        self.commands.insert(name.into(), command);
    }

    /// Registers a plugin command under the `plugin:<name>:<cmd>` namespace.
    ///
    /// Same last-write-wins duplicate semantics as [`Self::register`]; the
    /// namespaced key keeps plugins from shadowing top-level commands.
    pub fn register_plugin(
        &mut self,
        plugin: impl Into<String>,
        name: impl Into<String>,
        command: Command,
    ) {
        let key = format!(
            "plugin{PLUGIN_SEPARATOR}{}{PLUGIN_SEPARATOR}{}",
            plugin.into(),
            name.into()
        );
        self.commands.insert(key, command);
    }

    /// The registered command names.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.commands.keys().map(String::as_str)
    }

    /// The command registered under `name`, if any (contract 226: the
    /// host checks whether a submitted line names an MCP prompt node it
    /// must expand itself, before generic dispatch claims the line).
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&Command> {
        self.commands.get(name)
    }

    /// The registered commands with their menu descriptions (contract 142
    /// revision): built-ins carry their static line, markdown commands their
    /// frontmatter description, Lua commands an empty description (the menu
    /// renders the label alone).
    pub fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.commands.iter().map(|(name, command)| {
            let description = match command {
                Command::Builtin(kind) => kind.description(),
                Command::Markdown { description, .. } | Command::McpPrompt { description, .. } => {
                    description.as_str()
                }
                Command::Lua { .. } => "",
            };
            (name.as_str(), description)
        })
    }

    /// Parses and dispatches a full command line (`/name [args]`).
    ///
    /// # Errors
    ///
    /// Returns the command's error face for unknown commands and command
    /// failures.
    pub async fn dispatch_line(&self, line: &str) -> CommandResult {
        let Some((name, args)) = parse_command_line(line) else {
            return CommandResult::Error(CommandError::Execution {
                name: String::new(),
                message: "expected a `/command` line".to_owned(),
            });
        };
        // A lone `/` (or `/   `) parses to an EMPTY command name; falling
        // through would render the misleading "unknown command `/`" — the
        // backticks would carry the slash prefix, not the name the user
        // actually failed to type (commands CM-5, 批4c1).
        if name.is_empty() {
            return CommandResult::Error(CommandError::Execution {
                name: name.to_owned(),
                message: "empty command name: a lone `/` names no command (try `/help`)".to_owned(),
            });
        }
        self.dispatch(name, args).await
    }

    /// Dispatches `/name args`.
    ///
    /// # Errors
    ///
    /// Returns the command's error face for unknown commands and command
    /// failures.
    pub async fn dispatch(&self, name: &str, args: &str) -> CommandResult {
        match self.commands.get(name) {
            None => CommandResult::Error(CommandError::UnknownCommand {
                name: name.to_owned(),
            }),
            Some(Command::Builtin(kind)) => self.run_builtin(*kind, args),
            Some(Command::Markdown { body, .. }) => {
                // REQ-SHADOW-042-COMMANDS: the body renders through the
                // protocol single source. Commands carry no skill directory,
                // so the SKILL_DIR form rides verbatim by contract; the
                // other variables render from the live cells when attached.
                // REQ-SHADOW-043-COMMANDS: the submitted arguments ride the
                // `${SHADOW_ARGUMENTS}` slot — present only when the line
                // carried arguments (a bare `/cmd` keeps the form verbatim,
                // the absent-source rule).
                let submitted = args.trim();
                let arguments = (!submitted.is_empty()).then_some(submitted);
                let rendered = match &self.render_cells {
                    Some(cells) => {
                        // Poison-tolerant like the sibling cells: a poisoned
                        // lock still yields the CURRENT value (recovered via
                        // the guard), never an empty path rendered in place
                        // of the operator's text.
                        let project_dir = shadow_protocol::lock::read(&cells.project_dir).clone();
                        let session_id = shadow_protocol::lock::read(&cells.session_id).clone();
                        let effort = shadow_protocol::lock::read(&cells.effort).clone();
                        let variables = shadow_protocol::template_render::TemplateVariables {
                            skill_dir: None,
                            project_dir: &project_dir,
                            session_id: session_id.as_deref(),
                            effort: effort.as_deref(),
                            arguments,
                        };
                        shadow_protocol::template_render::render_template_variables(
                            body, &variables,
                        )
                    }
                    // Without live cells every form renders verbatim — the
                    // render_cells contract (the arguments slot included:
                    // the cells arm is the production shape, the host always
                    // attaches).
                    None => body.clone(),
                };
                CommandResult::Expansion(rendered)
            }
            // Contract 226: `prompts/get` is async network I/O the sync
            // dispatcher cannot run — the interactive loop intercepts the
            // line before dispatch (the host-driven built-in routing
            // pattern). A dispatcher that still sees the node reports the
            // routing contract instead of pretending to expand.
            // Contract 226: `prompts/get` is async network I/O the sync
            // dispatcher cannot run — the interactive loop intercepts the
            // line before dispatch (the host-driven built-in routing
            // pattern). A dispatcher that still sees the node reports the
            // routing contract as an ERROR, not a success-shaped Output:
            // a future non-interactive consumer must be able to tell
            // "expanded" from "not executed" by the result shape alone
            // (commands N-5, 批4c1).
            Some(Command::McpPrompt { .. }) => CommandResult::Error(CommandError::Execution {
                name: name.to_owned(),
                message: "mcp prompt is interactive-only: run it from the TUI input line"
                    .to_owned(),
            }),
            Some(Command::Lua(binding)) => {
                // The VM face runs on the blocking pool (commands N-2,
                // 2026-10-05 批3c修订, user decision = async dispatcher): a
                // long script must not pin the async worker the way the
                // tool channel's 227 discipline already forbids.
                let args = serde_json::json!({ "args": args.to_owned() });
                let executed = {
                    let sandbox = std::sync::Arc::clone(&binding.sandbox);
                    let function = std::sync::Arc::clone(&binding.function);
                    tokio::task::spawn_blocking(move || {
                        sandbox
                            .json_to_lua(&args)
                            .and_then(|value| sandbox.call(&function, value))
                            .map(|result| lua_text(&sandbox, result))
                    })
                    .await
                };
                match executed {
                    // REQ-SHADOW-043-COMMANDS: a custom command's return text
                    // is the prompt expansion — the same shape the markdown
                    // body produces (the host drives the turn with it).
                    Ok(Ok(text)) => CommandResult::Expansion(text),
                    // A blocking-pool panic and a sandbox error share the
                    // command's execution-error face (the join failure
                    // stringifies the panic).
                    Ok(Err(error)) => CommandResult::Error(CommandError::Execution {
                        name: name.to_owned(),
                        message: error.to_string(),
                    }),
                    Err(join) => CommandResult::Error(CommandError::Execution {
                        name: name.to_owned(),
                        message: join.to_string(),
                    }),
                }
            }
        }
    }

    fn run_builtin(&self, kind: Builtin, _args: &str) -> CommandResult {
        match kind {
            Builtin::Debug => CommandResult::Output(format!(
                "shadow debug: ready ({} command(s) available)",
                self.commands.len()
            )),
            Builtin::Help => {
                let names = self.names().collect::<Vec<_>>().join(", ");
                CommandResult::Output(format!("commands: {names}"))
            }
            // The compaction round itself is host-driven (the host owns the
            // AgentLoop and session store); dispatch acknowledges routing so
            // the interactive / rpc entry points can run their compaction
            // path on seeing this builtin (contract 066).
            Builtin::Compact => CommandResult::Output(
                "compact: session compaction triggered".to_owned(),
            ),
            // Contract 160: both memory built-ins are host-driven the same
            // way — the host owns the MemoryStore; dispatch only routes.
            Builtin::Dream => CommandResult::Output(
                "dream: memory consolidation triggered".to_owned(),
            ),
            Builtin::Remember => CommandResult::Output(
                "remember: manual memory append triggered".to_owned(),
            ),
            // Contract 182: the dispatcher holds no runtime effort state,
            // so the builtin reports the usage contract. The interactive
            // loop routes `/effort` lines before dispatch and never reaches
            // this arm — it is the fallback face (commands CM-2: no
            // non-interactive consumer exists in v1).
            Builtin::Effort => CommandResult::Output(
                "effort: usage `/effort <low|medium|high|max>` (session only); `/effort` alone shows the current level"
                    .to_owned(),
            ),
            // Contract 193: the dispatcher holds no picker; the builtin
            // reports the usage contract. The interactive loop routes
            // `/rewind` lines before dispatch and never reaches this arm —
            // it is the fallback face (commands CM-2: no non-interactive
            // consumer exists in v1).
            Builtin::Rewind => CommandResult::Output(
                "rewind: interactive only — open /rewind in the TUI to pick a checkpoint"
                    .to_owned(),
            ),
            // Contract 221: the dispatcher holds no flag state to toggle,
            // so the builtin reports the usage contract. The interactive
            // loop routes `/experimental` lines before dispatch and never
            // reaches this arm — it is the fallback face (commands CM-2: no
            // non-interactive consumer exists in v1).
            Builtin::Experimental => CommandResult::Output(
                // The usage string is the command's one canonical grammar
                // spelling (contract 221 revision) — the same bytes the
                // interactive usage error and the render footer carry.
                "experimental: usage `/experimental [<name> [on|off]]` (session only)"
                    .to_owned(),
            ),
            Builtin::Reload => CommandResult::Output(
                // Contract 228: the reload apply face lives in the
                // interactive loop (it holds the session handles); the
                // dispatcher has nothing to reload into — this is the
                // fallback face (commands CM-2: no non-interactive consumer
                // exists in v1).
                "reload: interactive only — run /reload in the session to rescan skills, agents, permissions, hooks and commands"
                    .to_owned(),
            ),
            Builtin::Cd => CommandResult::Output(
                // Contract 230: the cwd slot lives on the interactive
                // session's tool context; the dispatcher has no session
                // directory to move — this is the fallback face (commands
                // CM-2: no non-interactive consumer exists in v1).
                "cd: interactive only — run /cd <path> in the session to change the working directory; /cd alone shows the current one"
                    .to_owned(),
            ),
            Builtin::AddDir => CommandResult::Output(
                // Contract 232: the additional-dirs slot lives on the
                // interactive session's tool context; the dispatcher has no
                // session set to extend — this is the fallback face
                // (commands CM-2: no non-interactive consumer exists in v1).
                "add-dir: interactive only — run /add-dir <path> in the session to add a working directory; /add-dir alone shows the current list"
                    .to_owned(),
            ),
            Builtin::Ide => CommandResult::Output(
                // REQ-SHADOW-049-IDE-CMD: the connection state lives on the
                // interactive session's IDE slot; the dispatcher has no
                // WebSocket handle — this is the fallback face (commands
                // CM-2: no non-interactive consumer exists in v1).
                "ide: interactive only — run /ide in the session to connect or disconnect the IDE integration"
                    .to_owned(),
            ),
        }
    }
}

/// Converts a registered Lua command into a dispatcher entry.
#[must_use]
pub fn lua_command(binding: shadow_lua::LuaCommandBinding) -> Command {
    Command::Lua(Box::new(binding))
}

/// Splits one submitted slash line into its command token and the argument
/// rest — the single tokenizer both [`CommandDispatcher::dispatch_line`]
/// and every host-side intercept consume (2026-10-01 review fix: an
/// intercept is only correct while it parses the line the dispatcher
/// parses). `None` when the line carries no leading `/`.
#[must_use]
pub fn parse_command_line(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim().strip_prefix('/')?;
    let rest = rest.trim_start();
    // The command token ends at the FIRST whitespace run — tabs included
    // (commands N-1, 2026-10-05 批3c修订): the host intercepts tokenize the
    // same way, so a tab-separated command can no longer be "unknown" to
    // the dispatcher while an intercept already claimed it.
    match rest.split_once(char::is_whitespace) {
        Some((name, args)) => Some((name, args.trim_start())),
        None => Some((rest, "")),
    }
}

/// The slash-command name of one server prompt — CC
/// `buildMcpPromptCommandName` verbatim: `mcp__<server>__<prompt>`
/// (contract 226). Lives here (not in shadow-mcp) so the dispatcher's own
/// registration face and its tests consume one spelling.
#[must_use]
pub fn mcp_prompt_command_name(server: &str, prompt: &str) -> String {
    format!("mcp__{server}__{prompt}")
}

/// Zips the command line's arguments onto the prompt's declared argument
/// names positionally (CC `getPromptForCommand` parity, contract 226):
/// whitespace-split, declaration order, an exhausted list yields empty
/// strings so the request shape stays total. Returns the `prompts/get`
/// `arguments` object.
#[must_use]
pub fn zip_prompt_arguments(arg_names: &[String], args: &str) -> serde_json::Value {
    let supplied: Vec<&str> = args.split_whitespace().collect();
    let mut map = serde_json::Map::new();
    for (position, name) in arg_names.iter().enumerate() {
        map.insert(
            name.clone(),
            serde_json::Value::String(
                supplied
                    .get(position)
                    .map(|piece| (*piece).to_owned())
                    .unwrap_or_default(),
            ),
        );
    }
    serde_json::Value::Object(map)
}

/// Renders a Lua call result as command output text.
///
/// Delegates to the tool channel's projection ([`shadow_lua::render_result`])
/// rather than keeping a second one: the two faces read the SAME VM, so a
/// local copy drifts the moment either changes. It already had — this one
/// rendered a string through `to_string_lossy`, silently rewriting every
/// non-UTF-8 byte into U+FFFD, while the tool face had been fixed (L-5) to
/// report an explicit length+hex form instead of corrupting the data.
fn lua_text(sandbox: &LuaSandbox, value: mlua::Value) -> String {
    shadow_lua::render_result(sandbox, value)
}

#[cfg(test)]
mod effort_tests {
    use super::*;

    #[tokio::test]
    async fn test_builtin_exhaustiveness_after_effort() {
        // Contract 182: adding `Effort` keeps the enum exhaustive — every
        // existing builtin still dispatches with its original behavior.
        let dispatcher = CommandDispatcher::new();
        assert!(matches!(
            dispatcher.dispatch_line("/status").await,
            CommandResult::Output(_)
        ));
        assert!(matches!(
            dispatcher.dispatch_line("/help").await,
            CommandResult::Output(_)
        ));
        assert_eq!(
            dispatcher.dispatch_line("/effort").await,
            dispatcher.dispatch("effort", "").await
        );
        // Unknown commands still error.
        assert!(matches!(
            dispatcher.dispatch_line("/nope").await,
            CommandResult::Error(CommandError::UnknownCommand { .. })
        ));
    }

    #[tokio::test]
    async fn test_experimental_builtin_usage() {
        // Contract 221: the non-interactive face is the usage summary — a
        // dispatcher without flag state never toggles, and the stock table
        // registers the command.
        let dispatcher = CommandDispatcher::new();
        assert!(
            dispatcher.names().any(|name| name == "experimental"),
            "the stock table registers /experimental"
        );
        let result = dispatcher.dispatch_line("/experimental").await;
        let text = result.output().expect("the usage face is an output");
        assert!(text.contains("usage"), "{text}");
        // Contract 221 revision: the canonical grammar spelling — the same
        // bytes the interactive usage error and the render footer carry.
        assert!(text.contains("/experimental [<name> [on|off]]"), "{text}");
    }

    #[tokio::test]
    async fn test_builtin_entries_carry_descriptions() {
        // Contract 142 revision: every built-in ships a non-empty menu
        // description (the exhaustive `Builtin::description` match makes a
        // new builtin a compile error until it carries one — this pins the
        // runtime side: no registered builtin reaches the menu blank).
        let dispatcher = CommandDispatcher::new();
        let builtins = dispatcher
            .entries()
            .filter(|(name, _)| matches!(dispatcher.commands.get(*name), Some(Command::Builtin(_))))
            .collect::<Vec<_>>();
        assert!(!builtins.is_empty(), "the registry has builtins");
        for (name, description) in builtins {
            assert!(
                !description.is_empty(),
                "builtin `{name}` needs a menu description"
            );
        }
    }
}

#[cfg(test)]
mod add_dir_tests {
    use super::*;

    #[tokio::test]
    async fn test_add_dir_builtin_reports_usage_contract() {
        // Contract 232: the non-interactive face is the usage summary (the
        // /cd discipline — the slot lives on the interactive session's tool
        // context, a bare dispatcher has no session set to extend), and the
        // stock table registers `add-dir` with the CC-worded description.
        let dispatcher = CommandDispatcher::new();
        assert!(dispatcher.names().any(|name| name == "add-dir"));
        let result = dispatcher.dispatch_line("/add-dir /tmp").await;
        match result {
            CommandResult::Output(text) => {
                assert!(
                    text.contains("add-dir: interactive only")
                        && text.contains("/add-dir alone shows the current list"),
                    "{text}"
                );
            }
            other @ (CommandResult::Error(_) | CommandResult::Expansion(_)) => {
                panic!("the usage contract renders as output: {other:?}")
            }
        }
        assert_eq!(
            Builtin::AddDir.description(),
            "Add a new working directory",
            "the CC-worded description"
        );
    }
}
