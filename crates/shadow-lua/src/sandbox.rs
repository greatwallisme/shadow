//! Lua 5.4 sandbox runtime (contract 015).
//!
//! The sandbox exposes exactly one whitelist entry point — the `shadow.*`
//! table — and hides every dangerous standard global (`os`, `io`, `package`,
//! `require`, `dofile`, `loadfile`, `load`, `debug`, and the `print` escape to
//! host stdout, which must route through `shadow.terminal.write`). Resource
//! limits (memory ceiling, instruction-hook deadline, stack depth) bound every
//! script. Plugin sources are trust-tiered: a project-tier sandbox only installs
//! the safe whitelist modules, while a global-tier sandbox also gets the
//! privileged ones.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use mlua::{Lua, LuaSerdeExt, Value};
use thiserror::Error;

use crate::register::Registrations;

/// Where a sandbox plugin came from; determines which `shadow.*` modules exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxTier {
    /// A project-level plugin: only the safe whitelist modules are available.
    Project,
    /// A globally trusted plugin: the full module surface is available.
    Global,
}

/// Resource limits applied to every script in a sandbox.
#[derive(Debug, Clone)]
pub struct SandboxLimits {
    /// Memory ceiling in bytes (`0` = unlimited).
    pub memory_bytes: usize,
    /// Instruction-deadline timeout (`0` = no timeout). Also bounds runaway
    /// recursion, which would otherwise loop past any practical stack depth.
    pub timeout: std::time::Duration,
}

impl Default for SandboxLimits {
    fn default() -> Self {
        Self {
            memory_bytes: 32 * 1024 * 1024,
            timeout: std::time::Duration::from_secs(5),
        }
    }
}

/// Errors produced by the sandbox.
#[derive(Debug, Error)]
pub enum SandboxError {
    /// The script hit a resource limit (memory / timeout / depth).
    #[error("sandbox limit exceeded: {0}")]
    Limit(String),
    /// The script could not be parsed or ran with an error.
    #[error("script error: {0}")]
    Script(String),
    /// A path operation was rejected by the sandbox root.
    #[error("path rejected: {0}")]
    Path(String),
}

/// The instruction-hook timeout message, recognized so a deadline kill maps to
/// `Limit` while genuine Lua runtime errors (nil index, `error(...)`) map to
/// `Script`. The message is the sandbox's private sentinel, never produced by
/// user scripts.
const TIMEOUT_MESSAGE: &str = "script timed out";

impl From<mlua::Error> for SandboxError {
    fn from(error: mlua::Error) -> Self {
        match error {
            mlua::Error::MemoryError(message) => Self::Limit(message),
            mlua::Error::RuntimeError(message) if message == TIMEOUT_MESSAGE => {
                Self::Limit(message)
            }
            other => Self::Script(other.to_string()),
        }
    }
}

/// A rebuildable Lua sandbox bound to a trust tier and a filesystem root.
///
/// The sandbox is `Send + Sync`: the `Lua` VM is guarded by a mutex so tools
/// registered from it can be called from the async tool executor.
#[derive(Debug)]
pub struct LuaSandbox {
    lua: Mutex<Lua>,
    tier: SandboxTier,
    root: PathBuf,
    limits: SandboxLimits,
    deadline: Arc<AtomicBool>,
    /// Set once the deadline has already fired; the instruction hook escalates
    /// to every-instruction mode to defeat pcall-based timeout evasion.
    escalated: Arc<AtomicBool>,
    registrations: Arc<Mutex<Registrations>>,
    /// Host-side buffer for [`TerminalSink::Collected`] writes.
    terminal_text: Arc<Mutex<String>>,
}

/// Where `shadow.terminal.write` sends its text (contract 164 review fix
/// F3): the process stdout (the interactive bridge) or a host-side buffer
/// (protocol/TUI sessions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TerminalSink {
    /// Writes go to the process stdout (the historical 016 behavior).
    #[default]
    Stdout,
    /// Writes are buffered host-side; the host drains them through
    /// [`LuaSandbox::take_terminal_text`] and surfaces them as session
    /// diagnostics instead of raw stdout bytes.
    Collected,
}

/// A running watchdog: its join handle and the cancel flag that stops it early.
type Watchdog = Option<(std::thread::JoinHandle<()>, Arc<AtomicBool>)>;

impl LuaSandbox {
    /// Creates a fresh sandbox for `tier`, rooted at `root`, with `limits`.
    ///
    /// # Errors
    ///
    /// Returns an error when the Lua VM cannot be built or the whitelist entry
    /// point cannot be installed.
    pub fn new(
        tier: SandboxTier,
        root: impl Into<PathBuf>,
        limits: SandboxLimits,
    ) -> Result<Self, SandboxError> {
        Self::with_terminal_sink(tier, root, limits, TerminalSink::Stdout)
    }

    /// [`LuaSandbox::new`] with the `shadow.terminal.write` destination
    /// selected (contract 164 review fix F3). [`TerminalSink::Stdout`] is
    /// the historical interactive-session bridge; [`TerminalSink::Collected`]
    /// keeps the module present but diverts every write into a host-side
    /// buffer instead of the process stdout — the right shape whenever the
    /// sandbox runs inside a session whose stdout is a protocol face
    /// (`shadow rpc` responses, `run --json`) or a TUI alternate screen,
    /// where raw bytes on stdout corrupt the stream.
    ///
    /// # Errors
    ///
    /// Returns an error when the Lua VM cannot be built or the whitelist entry
    /// point cannot be installed.
    pub fn with_terminal_sink(
        tier: SandboxTier,
        root: impl Into<PathBuf>,
        limits: SandboxLimits,
        sink: TerminalSink,
    ) -> Result<Self, SandboxError> {
        let lua = Lua::new();
        let root: PathBuf = root.into();
        let terminal_text = Arc::new(Mutex::new(String::new()));
        let registrations = Arc::new(Mutex::new(Registrations::default()));
        let deadline = Arc::new(AtomicBool::new(false));
        let escalated = Arc::new(AtomicBool::new(false));
        install_shadow_with_sink(
            &lua,
            tier,
            &root,
            &registrations,
            &limits,
            sink,
            &terminal_text,
        )?;
        if limits.memory_bytes > 0 {
            lua.set_memory_limit(limits.memory_bytes)?;
        }
        install_hooks(&lua, &deadline, &escalated)?;
        Ok(Self {
            lua: Mutex::new(lua),
            tier,
            root,
            limits,
            deadline,
            escalated,
            registrations,
            terminal_text,
        })
    }

    /// Drains the text collected from `shadow.terminal.write` when the
    /// sandbox was built with [`TerminalSink::Collected`] (empty for the
    /// stdout sink).
    #[must_use]
    pub fn take_terminal_text(&self) -> String {
        std::mem::take(
            &mut self
                .terminal_text
                .lock()
                .map_err(std::sync::PoisonError::into_inner)
                .expect("terminal text lock"),
        )
    }

    /// The trust tier this sandbox was built for.
    #[must_use]
    pub fn tier(&self) -> SandboxTier {
        self.tier
    }

    /// The filesystem root scripts may touch through `shadow.fs`.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Executes a chunk. The deadline watchdog is armed before running.
    ///
    /// # Errors
    ///
    /// Returns a script or limit error when the chunk fails.
    pub fn exec(&self, code: &str) -> Result<(), SandboxError> {
        let lua = self
            .lua
            .lock()
            .map_err(|_poisoned| SandboxError::Script("sandbox lock poisoned".to_owned()))?;
        let watchdog = self.arm_run(&lua)?;
        let result = lua.load(code).exec().map_err(SandboxError::from);
        self.finish_watchdog(watchdog);
        result
    }

    /// Evaluates an expression to a Lua value.
    ///
    /// # Errors
    ///
    /// Returns a script or limit error when the expression fails.
    pub fn eval(&self, expression: &str) -> Result<Value, SandboxError> {
        let lua = self
            .lua
            .lock()
            .map_err(|_poisoned| SandboxError::Script("sandbox lock poisoned".to_owned()))?;
        let watchdog = self.arm_run(&lua)?;
        let value = lua.load(expression).eval().map_err(SandboxError::from);
        self.finish_watchdog(watchdog);
        value
    }

    /// A borrow-free summary of the registrations declared by the loaded
    /// script, for inspection (names / events) without moving handles out.
    #[must_use]
    pub fn registration_summary(&self) -> crate::register::RegistrationSummary {
        let guard = self
            .registrations
            .lock()
            .expect("sandbox registrations lock not poisoned");
        crate::register::RegistrationSummary {
            tool_names: guard.tools.iter().map(|tool| tool.name.clone()).collect(),
            hook_events: guard.hooks.iter().map(|hook| hook.event.clone()).collect(),
            command_names: guard
                .commands
                .iter()
                .map(|command| command.name.clone())
                .collect(),
        }
    }

    /// Moves the registered tools / hooks / commands out of the sandbox so the
    /// host can bridge them into the tool / hook registries.
    #[must_use]
    pub fn take_registrations(&self) -> Registrations {
        let mut guard = self
            .registrations
            .lock()
            .expect("sandbox registrations lock not poisoned");
        std::mem::take(&mut *guard)
    }

    /// Calls a registered Lua function by its registry key, under the same
    /// resource limits as `exec`/`eval`.
    ///
    /// # Errors
    ///
    /// Returns a script error when the call fails.
    pub fn call(&self, key: &mlua::RegistryKey, args: Value) -> Result<Value, SandboxError> {
        let lua = self
            .lua
            .lock()
            .map_err(|_poisoned| SandboxError::Script("sandbox lock poisoned".to_owned()))?;
        let watchdog = self.arm_run(&lua)?;
        let result = (|| {
            let function: mlua::Function = lua.registry_value(key)?;
            function.call(args).map_err(SandboxError::from)
        })();
        self.finish_watchdog(watchdog);
        result
    }

    /// Converts a Lua value to JSON (used by tool bridges).
    ///
    /// # Errors
    ///
    /// Returns a script error when the value cannot be serialized.
    pub fn value_to_json(&self, value: Value) -> Result<serde_json::Value, SandboxError> {
        let lua = self
            .lua
            .lock()
            .map_err(|_poisoned| SandboxError::Script("sandbox lock poisoned".to_owned()))?;
        lua.from_value(value)
            .map_err(|e| SandboxError::Script(e.to_string()))
    }

    /// Converts a JSON value into a Lua value (used by tool bridges).
    ///
    /// # Errors
    ///
    /// Returns a script error when the value cannot be converted.
    pub fn json_to_lua(&self, value: &serde_json::Value) -> Result<Value, SandboxError> {
        let lua = self
            .lua
            .lock()
            .map_err(|_poisoned| SandboxError::Script("sandbox lock poisoned".to_owned()))?;
        lua.to_value(value)
            .map_err(|e| SandboxError::Script(e.to_string()))
    }

    /// Arms the deadline for one run: resets the shared flags, restores the
    /// cheap instruction hook (a previous run may have escalated it), and
    /// starts a watchdog when a timeout is configured. Must be called while
    /// holding the Lua lock, so a queued caller cannot clear or re-arm the
    /// running script's deadline.
    fn arm_run(&self, lua: &Lua) -> Result<Watchdog, SandboxError> {
        self.deadline.store(false, Ordering::SeqCst);
        self.escalated.store(false, Ordering::SeqCst);
        install_hooks(lua, &self.deadline, &self.escalated)?;
        Ok(self.spawn_watchdog())
    }

    /// Arms a cancellable thread that flips the deadline after the timeout.
    /// Returns the join handle and a cancel flag.
    fn spawn_watchdog(&self) -> Watchdog {
        if self.limits.timeout.is_zero() {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let deadline = Arc::clone(&self.deadline);
        let timeout = self.limits.timeout;
        let watch_cancel = Arc::clone(&cancel);
        let handle = std::thread::spawn(move || {
            // Poll in small steps so a completed exec can cancel the watchdog
            // promptly instead of blocking the caller for the full timeout.
            let step = std::time::Duration::from_millis(10);
            let mut elapsed = std::time::Duration::ZERO;
            while elapsed < timeout {
                if watch_cancel.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(step);
                elapsed += step;
            }
            deadline.store(true, Ordering::SeqCst);
        });
        Some((handle, cancel))
    }

    fn finish_watchdog(&self, watchdog: Watchdog) {
        // Signal cancel BEFORE clearing the deadline: the watchdog only sets
        // the deadline after observing cancel=false, so once cancel is set it
        // can never flip the deadline again — and join() guarantees it has
        // exited before the next run arms a fresh watchdog. Clearing first
        // would leave a window where a timing-out watchdog re-arms a stale
        // deadline that the next run's clear may not cover.
        if let Some((handle, cancel)) = watchdog {
            cancel.store(true, Ordering::SeqCst);
            let _ = handle.join();
        }
        self.deadline.store(false, Ordering::SeqCst);
    }
}

/// Installs the `shadow.*` whitelist entry point and the tier-gated modules.
fn install_shadow_with_sink(
    lua: &Lua,
    tier: SandboxTier,
    root: &Path,
    registrations: &Arc<Mutex<Registrations>>,
    limits: &SandboxLimits,
    sink: TerminalSink,
    terminal_text: &Arc<Mutex<String>>,
) -> Result<(), SandboxError> {
    let globals = lua.globals();
    // Hide the system channels: scripts must go through `shadow.*`. `print` is
    // removed too so host stdout is only reachable via `shadow.terminal.write`.
    for name in [
        "os", "io", "package", "require", "dofile", "loadfile", "load", "debug", "print",
    ] {
        globals.set(name, mlua::Nil)?;
    }
    let shadow = lua.create_table()?;
    crate::stdlib::install_shadow_modules(lua, tier, root, &shadow, limits)?;
    // Rebind the terminal bridge to the caller-chosen sink AFTER the stdlib
    // install (contract 164 review fix F3): the collected sink keeps the
    // module present (the 016 tier matrix is unchanged) but never lets
    // script text reach the process stdout.
    if sink == TerminalSink::Collected {
        let terminal = lua.create_table()?;
        let buffer = Arc::clone(terminal_text);
        terminal.set(
            "write",
            lua.create_function(move |_lua, text: String| {
                let mut guard = buffer
                    .lock()
                    .map_err(std::sync::PoisonError::into_inner)
                    .map_err(|e| mlua::Error::external(e.to_string()))?;
                guard.push_str(&text);
                guard.push('\n');
                Ok(())
            })?,
        )?;
        shadow.set("terminal", terminal)?;
    }
    install_registrars(lua, &shadow, registrations)?;
    globals.set("shadow", shadow)?;
    Ok(())
}

/// Installs the `shadow.register_*` entry points.
fn install_registrars(
    lua: &Lua,
    shadow: &mlua::Table,
    registrations: &Arc<Mutex<Registrations>>,
) -> Result<(), SandboxError> {
    let regs = Arc::clone(registrations);
    shadow.set(
        "register_tool",
        lua.create_function(
            move |lua,
                  (name, description, schema, function): (
                String,
                String,
                mlua::Table,
                mlua::Function,
            )| {
                let key = lua
                    .create_registry_value(function)
                    .map_err(mlua::Error::external)?;
                let schema_value: serde_json::Value = lua
                    .from_value(mlua::Value::Table(schema))
                    .map_err(mlua::Error::external)?;
                let mut guard = regs
                    .lock()
                    .map_err(|_poisoned| mlua::Error::external("registration lock poisoned"))?;
                guard.tools.push(crate::register::RegisteredTool {
                    name,
                    description,
                    schema: schema_value,
                    function: key,
                });
                Ok(())
            },
        )?,
    )?;
    let regs = Arc::clone(registrations);
    shadow.set(
        "register_hook",
        lua.create_function(move |lua, (event, function): (String, mlua::Function)| {
            let key = lua
                .create_registry_value(function)
                .map_err(mlua::Error::external)?;
            let mut guard = regs
                .lock()
                .map_err(|_poisoned| mlua::Error::external("registration lock poisoned"))?;
            guard.hooks.push(crate::register::RegisteredHook {
                event,
                function: key,
            });
            Ok(())
        })?,
    )?;
    let regs = Arc::clone(registrations);
    shadow.set(
        "register_command",
        lua.create_function(move |lua, (name, function): (String, mlua::Function)| {
            let key = lua
                .create_registry_value(function)
                .map_err(mlua::Error::external)?;
            let mut guard = regs
                .lock()
                .map_err(|_poisoned| mlua::Error::external("registration lock poisoned"))?;
            guard.commands.push(crate::register::RegisteredCommand {
                name,
                function: key,
            });
            Ok(())
        })?,
    )?;
    Ok(())
}

/// Installs the instruction hook that enforces the deadline.
///
/// The hook fires every 256 instructions normally. On the first deadline
/// firing it escalates to an every-instruction hook: a Lua error raised from a
/// hook is an ordinary catchable error, so a script could otherwise swallow the
/// timeout with `pcall`/`xpcall` and resume past the deadline. With a
/// per-instruction hook even the pcall error handler is aborted, so the
/// timeout error escapes every protected call and the chunk.
fn install_hooks(
    lua: &Lua,
    deadline: &Arc<AtomicBool>,
    escalated: &Arc<AtomicBool>,
) -> Result<(), SandboxError> {
    let deadline = Arc::clone(deadline);
    let escalated = Arc::clone(escalated);
    lua.set_hook(
        mlua::HookTriggers::new().every_nth_instruction(256),
        move |lua, _debug| {
            if deadline.load(Ordering::Relaxed) {
                if !escalated.swap(true, Ordering::SeqCst) {
                    let deadline_again = Arc::clone(&deadline);
                    let _ = lua.set_hook(
                        mlua::HookTriggers::new().every_nth_instruction(1),
                        move |_lua, _debug| {
                            if deadline_again.load(Ordering::Relaxed) {
                                return Err(mlua::Error::RuntimeError(TIMEOUT_MESSAGE.to_owned()));
                            }
                            Ok(mlua::VmState::Continue)
                        },
                    );
                }
                return Err(mlua::Error::RuntimeError(TIMEOUT_MESSAGE.to_owned()));
            }
            Ok(mlua::VmState::Continue)
        },
    )?;
    Ok(())
}
