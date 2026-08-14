//! Lua 5.4 sandbox runtime (contract 015).
//!
//! The sandbox exposes exactly one whitelist entry point — the `shadow.*`
//! table — and hides every dangerous standard global (`os`, `io`, `package`,
//! `require`, `dofile`, `loadfile`, `load`, `debug`). Resource limits (memory
//! ceiling, instruction-hook deadline, stack depth) bound every script. Plugin
//! sources are trust-tiered: a project-tier sandbox only installs the safe
//! whitelist modules, while a global-tier sandbox also gets the privileged ones.

use std::path::{Component, Path, PathBuf};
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

impl From<mlua::Error> for SandboxError {
    fn from(error: mlua::Error) -> Self {
        match error {
            mlua::Error::MemoryError(message) | mlua::Error::RuntimeError(message) => {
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
    registrations: Arc<Mutex<Registrations>>,
}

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
        let lua = Lua::new();
        let root: PathBuf = root.into();
        let registrations = Arc::new(Mutex::new(Registrations::default()));
        let deadline = Arc::new(AtomicBool::new(false));
        install_shadow(&lua, tier, &root, &registrations)?;
        if limits.memory_bytes > 0 {
            lua.set_memory_limit(limits.memory_bytes)?;
        }
        install_hooks(&lua, &deadline)?;
        Ok(Self {
            lua: Mutex::new(lua),
            tier,
            root,
            limits,
            deadline,
            registrations,
        })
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
        self.deadline.store(false, Ordering::SeqCst);
        let watchdog = self.spawn_watchdog();
        let lua = self
            .lua
            .lock()
            .map_err(|_poisoned| SandboxError::Script("sandbox lock poisoned".to_owned()))?;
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
        self.deadline.store(false, Ordering::SeqCst);
        let watchdog = self.spawn_watchdog();
        let lua = self
            .lua
            .lock()
            .map_err(|_poisoned| SandboxError::Script("sandbox lock poisoned".to_owned()))?;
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

    /// Calls a registered Lua function by its registry key.
    ///
    /// # Errors
    ///
    /// Returns a script error when the call fails.
    pub fn call(&self, key: &mlua::RegistryKey, args: Value) -> Result<Value, SandboxError> {
        let lua = self
            .lua
            .lock()
            .map_err(|_poisoned| SandboxError::Script("sandbox lock poisoned".to_owned()))?;
        let function: mlua::Function = lua.registry_value(key)?;
        function.call(args).map_err(SandboxError::from)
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

    /// Arms a cancellable thread that flips the deadline after the timeout.
    /// Returns the join handle and a cancel flag.
    fn spawn_watchdog(&self) -> Option<(std::thread::JoinHandle<()>, Arc<AtomicBool>)> {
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

    fn finish_watchdog(&self, watchdog: Option<(std::thread::JoinHandle<()>, Arc<AtomicBool>)>) {
        self.deadline.store(false, Ordering::SeqCst);
        if let Some((handle, cancel)) = watchdog {
            cancel.store(true, Ordering::SeqCst);
            let _ = handle.join();
        }
    }
}

/// Installs the `shadow.*` whitelist entry point and the tier-gated modules.
fn install_shadow(
    lua: &Lua,
    tier: SandboxTier,
    root: &Path,
    registrations: &Arc<Mutex<Registrations>>,
) -> Result<(), SandboxError> {
    let globals = lua.globals();
    // Hide the system channels: scripts must go through `shadow.*`.
    for name in [
        "os", "io", "package", "require", "dofile", "loadfile", "load", "debug",
    ] {
        globals.set(name, mlua::Nil)?;
    }
    let shadow = lua.create_table()?;
    let root_for_fs = Arc::new(root.to_path_buf());
    shadow.set("fs", install_fs(lua, &root_for_fs)?)?;
    shadow.set("path", install_path(lua)?)?;
    if tier == SandboxTier::Global {
        shadow.set("process", install_process(lua)?)?;
    }
    install_registrars(lua, &shadow, registrations)?;
    globals.set("shadow", shadow)?;
    Ok(())
}

/// `shadow.fs` — file reads/writes confined to the sandbox root.
fn install_fs(lua: &Lua, root: &Arc<PathBuf>) -> Result<mlua::Table, SandboxError> {
    let fs = lua.create_table()?;
    let read_root = Arc::clone(root);
    fs.set(
        "read_file",
        lua.create_function(move |_lua, path: String| {
            let target = resolve(&read_root, &path)?;
            std::fs::read_to_string(&target)
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))
        })?,
    )?;
    let write_root = Arc::clone(root);
    fs.set(
        "write_file",
        lua.create_function(move |_lua, (path, content): (String, String)| {
            let target = resolve(&write_root, &path)?;
            std::fs::write(&target, &content)
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
            Ok(())
        })?,
    )?;
    let list_root = Arc::clone(root);
    fs.set(
        "list_dir",
        lua.create_function(move |_lua, path: String| {
            let target = resolve(&list_root, &path)?;
            let entries = std::fs::read_dir(&target)
                .map_err(|e| mlua::Error::RuntimeError(format!("{}: {e}", target.display())))?;
            let mut names = Vec::new();
            for entry in entries {
                names.push(
                    entry
                        .map_err(mlua::Error::external)?
                        .file_name()
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            names.sort();
            Ok(names)
        })?,
    )?;
    Ok(fs)
}

/// `shadow.path` — cross-platform path helpers.
fn install_path(lua: &Lua) -> Result<mlua::Table, SandboxError> {
    let path = lua.create_table()?;
    path.set(
        "join",
        lua.create_function(|_lua, parts: mlua::Variadic<String>| {
            let joined: PathBuf = parts.iter().map(|p| PathBuf::from(p.as_str())).collect();
            Ok(joined.to_string_lossy().into_owned())
        })?,
    )?;
    path.set(
        "basename",
        lua.create_function(|_lua, p: String| {
            Ok(Path::new(&p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default())
        })?,
    )?;
    path.set(
        "dirname",
        lua.create_function(|_lua, p: String| {
            Ok(Path::new(&p)
                .parent()
                .map(|d| d.to_string_lossy().into_owned())
                .unwrap_or_default())
        })?,
    )?;
    Ok(path)
}

/// `shadow.process` — platform-shell process execution (global tier only).
fn install_process(lua: &Lua) -> Result<mlua::Table, SandboxError> {
    let process = lua.create_table()?;
    process.set(
        "run",
        lua.create_function(|_lua, command: String| {
            let output = run_shell(&command)?;
            let text = String::from_utf8_lossy(&output.stdout).into_owned();
            Ok(text)
        })?,
    )?;
    Ok(process)
}

/// Runs `command` through the platform shell, capturing stdout/stderr.
fn run_shell(command: &str) -> Result<std::process::Output, mlua::Error> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .arg("/C")
            .arg(command)
            .output()
            .map_err(mlua::Error::external)
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::process::Command::new("sh")
            .arg("-c")
            .arg(command)
            .output()
            .map_err(mlua::Error::external)
    }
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

/// Resolves a script-supplied path against the sandbox root, rejecting
/// escapes (absolute paths, parent traversal, drive prefixes).
fn resolve(root: &Path, input: &str) -> Result<PathBuf, mlua::Error> {
    let escapes = Path::new(input).components().any(|component| {
        matches!(
            component,
            Component::RootDir | Component::ParentDir | Component::Prefix(_)
        )
    });
    if escapes {
        return Err(mlua::Error::RuntimeError(format!(
            "path `{input}` escapes the sandbox root"
        )));
    }
    Ok(root.join(input))
}

/// Installs the instruction hook that enforces the deadline.
fn install_hooks(lua: &Lua, deadline: &Arc<AtomicBool>) -> Result<(), SandboxError> {
    let deadline = Arc::clone(deadline);
    lua.set_hook(
        mlua::HookTriggers::new().every_nth_instruction(256),
        move |_lua, _debug| {
            if deadline.load(Ordering::Relaxed) {
                return Err(mlua::Error::RuntimeError("script timed out".to_owned()));
            }
            Ok(mlua::VmState::Continue)
        },
    )?;
    Ok(())
}
