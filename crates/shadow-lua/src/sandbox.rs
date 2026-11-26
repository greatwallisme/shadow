//! Lua 5.4 sandbox runtime (contract 015).
//!
//! The sandbox exposes exactly one whitelist entry point — the `shadow.*`
//! table — and loads only the safe Lua standard libraries at the load root
//! (contract 227: `TABLE | STRING | MATH | COROUTINE | UTF8`; mlua always
//! loads the base `_G` table itself, so the hide list below is the defense
//! for the base-carried escapes: `print`, `dofile`, `load`, `loadfile`).
//! Resource limits (memory ceiling, instruction-hook deadline, stack depth)
//! bound every script. Plugin sources are trust-tiered: a project-tier
//! sandbox only installs the safe whitelist modules, while a global-tier
//! sandbox also gets the privileged ones.
//!
//! The instruction-hook deadline is a CLASS invariant (contract 227): it is
//! inescapable on every Lua execution path — the sandbox shadows
//! `coroutine.create`/`coroutine.wrap` so every script-created thread carries
//! the same hook as the main state (Lua 5.4 debug hooks are per-`lua_State`,
//! and the C `coroutine` library does not inherit them), and the deadline
//! escalation is per-thread, so `pcall` cannot swallow a timeout on any
//! thread.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mlua::{Lua, LuaOptions, LuaSerdeExt, StdLib, Thread, Value};
use thiserror::Error;

#[cfg(windows)]
use windows_sys::Win32::Foundation::FILETIME;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};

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
    /// REQ-SHADOW-037-LIMITS: sized so a real tool script fits — the 64 MiB
    /// `shadow.fs` read cap must hold inside the memory ceiling, and a tool
    /// call gets the same order of budget as a bash invocation. The
    /// `lua.timeout_secs` / `lua.memory_mb` config keys override both.
    fn default() -> Self {
        Self {
            memory_bytes: 128 * 1024 * 1024,
            timeout: std::time::Duration::from_secs(30),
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
}

impl SandboxError {
    /// The classified face of this error (contract 227 run reports): a
    /// resource-limit kill or a genuine script failure, without the message.
    #[must_use]
    pub fn kind(&self) -> SandboxRunErrorKind {
        match self {
            Self::Limit(_) => SandboxRunErrorKind::Limit,
            Self::Script(_) => SandboxRunErrorKind::Script,
        }
    }
}

/// The classified error face of a run report (contract 227): a resource
/// limit fired or the script genuinely failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxRunErrorKind {
    /// A resource limit fired (memory / deadline).
    Limit,
    /// The script failed (parse / runtime error).
    Script,
}

/// The host-facing report of one sandbox run (contract 227): wall-clock and
/// per-thread CPU durations, the VM's memory usage at completion, the
/// classified error (if any), and the bounded `shadow.terminal.write` text
/// the run produced. Drained per run through [`LuaSandbox::take_run_report`].
#[derive(Debug, Clone)]
pub struct SandboxRunReport {
    /// Wall-clock duration of the run.
    pub wall: Duration,
    /// Calling-thread CPU time consumed by the run (`None` when the platform
    /// clock is unavailable).
    pub cpu: Option<Duration>,
    /// The Lua VM's memory usage at run completion (bytes).
    pub memory_used: usize,
    /// Classified error face (kind + message) when the run failed.
    pub error: Option<(SandboxRunErrorKind, String)>,
    /// Bounded `shadow.terminal.write` text produced during the run.
    pub terminal: String,
}

/// The byte cap for the terminal text a run report carries: the buffer must
/// never grow unbounded with a chatty script (contract 227).
const RUN_TERMINAL_DRAIN_CAP: usize = 2048;

/// The write-side cap on the collected terminal buffer (third-party review
/// 2026-10-05, lua L-2): the Collected sink stops buffering once this is
/// spent, so a run that keeps writing cannot grow the host allocation
/// between drains. Comfortably above the drain cap, so a well-behaved run
/// never notices it.
const TERMINAL_BUFFER_CAP: usize = 64 * 1024;

/// The byte cap for the classified error message a run report carries
/// (contract 227 review fix): a script raising `error(string.rep(...))` must
/// not ride an unbounded string onto the wire, same shape as the terminal
/// cap.
pub(crate) const RUN_ERROR_DRAIN_CAP: usize = 2048;

/// Caps report text at `cap` bytes on a char boundary, marking the
/// truncation in ASCII (never silent).
pub(crate) fn cap_text_bytes(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_owned();
    }
    let mut end = cap;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}... (truncated)", &text[..end])
}

/// Caps drained terminal text at [`RUN_TERMINAL_DRAIN_CAP`] bytes.
fn cap_terminal_text(text: &str) -> String {
    cap_text_bytes(text, RUN_TERMINAL_DRAIN_CAP)
}

/// Samples the calling thread's CPU time (contract 227 decision: real
/// per-thread CPU from the platform clock, no new dependency). `None` when
/// the platform clock is unavailable.
#[must_use]
pub fn thread_cpu_time() -> Option<Duration> {
    #[cfg(target_os = "linux")]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: plain clock read into a local buffer; the id measures the
        // calling thread only.
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut ts) } == 0 {
            return Some(Duration::new(
                ts.tv_sec as u64,
                u32::try_from(ts.tv_nsec).unwrap_or(0),
            ));
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        // mach `thread_info(THREAD_BASIC_INFO)` over `libc`'s own bindings.
        //
        // The struct used to be declared by hand here and carried a
        // `freeze_count` field XNU does not have (mach/thread_info.h declares
        // eight integer_t fields: user_time, system_time, cpu_usage, policy,
        // run_state, flags, suspend_count, sleep_time). That made this
        // struct one `integer_t` too wide, so `count` overshot
        // `THREAD_BASIC_INFO_COUNT` and the kernel — which only rejects
        // `count < THREAD_BASIC_INFO_COUNT`, never the reverse — answered
        // KERN_SUCCESS and wrote the first ten integers back. Every field
        // from the fabricated one onward read its neighbour's value:
        // `freeze_count` held the kernel's `sleep_time` and `sleep_time` was
        // always zero. The symptom stayed invisible only because the clock is
        // computed from user_time + system_time, which sit before the shift.
        //
        // `shadow-debug`'s sampler already used this libc shape; this face now
        // does too, so the layout has exactly one authority and no hand-copied
        // C declaration can drift from it.
        //
        // SAFETY: `thread_basic_info` is a plain-old-data C struct; an
        // all-zero bit pattern is a valid value (libc derives no `Default`).
        let mut info: libc::thread_basic_info = unsafe { std::mem::zeroed() };
        let mut count = libc::THREAD_BASIC_INFO_COUNT;
        // `pthread_mach_thread_np` translates the calling thread's pthread
        // handle into a Mach port. Unlike `mach_thread_self` it grants no
        // send right, so there is nothing to deallocate — and unlike
        // `mach_thread_self` it is not deprecated in libc's bindings, which
        // keeps this face on the supported surface.
        // SAFETY: no arguments cross an ownership boundary; `pthread_self`
        // simply names the calling thread.
        let thread = unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) };
        // SAFETY: `thread_info` writes at most `count` integers into `info`,
        // whose size is exactly `THREAD_BASIC_INFO_COUNT` integers — both come
        // from libc, so the buffer/count pair cannot disagree.
        let ok = unsafe {
            libc::thread_info(
                thread,
                libc::THREAD_BASIC_INFO as u32,
                std::ptr::from_mut(&mut info).cast(),
                std::ptr::from_mut(&mut count),
            )
        } == 0;
        if ok {
            let micros = i64::from(info.user_time.seconds) * 1_000_000
                + i64::from(info.user_time.microseconds)
                + i64::from(info.system_time.seconds) * 1_000_000
                + i64::from(info.system_time.microseconds);
            return Some(Duration::from_micros(
                usize::try_from(micros.max(0)).unwrap_or(0) as u64,
            ));
        }
        None
    }
    #[cfg(windows)]
    {
        // GetThreadTimes on the calling thread's pseudo-handle (kernel + user).
        let to_100ns =
            |t: &FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: the pseudo-handle names the calling thread; the FILETIMEs
        // are plain output buffers.
        let ok = unsafe {
            GetThreadTimes(
                GetCurrentThread(),
                std::ptr::from_mut(&mut created),
                std::ptr::from_mut(&mut exited),
                std::ptr::from_mut(&mut kernel),
                std::ptr::from_mut(&mut user),
            )
        } != 0;
        if ok {
            return Some(Duration::from_nanos(
                to_100ns(&kernel).saturating_add(to_100ns(&user)) * 100,
            ));
        }
        None
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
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
/// The resolver the `shadow.vault` module consults (REQ-SHADOW-040-LUA):
/// the production adapter bridges the config-installed source; tests inject
/// a map. Owned by the `vault` module face — the dependency direction
/// (config → lua) forbids sharing one trait across both crates.
pub trait VaultResolver: std::fmt::Debug + Send + Sync {
    /// Resolves one reference to its secret value.
    fn resolve(&self, reference: &shadow_vault::VaultReference) -> Result<String, String>;
}

/// The sandbox is `Send + Sync`: the `Lua` VM is guarded by a mutex so tools
/// registered from it can be called from the async tool executor.
#[derive(Debug)]
pub struct LuaSandbox {
    lua: Mutex<Lua>,
    tier: SandboxTier,
    /// Ordered filesystem roots (REQ-SHADOW-037-FSROOTS): index 0 is the
    /// PRIMARY root (the script directory — also the `require` module search
    /// root); the session project root and configured `lua.fs_roots` follow.
    roots: Vec<PathBuf>,
    limits: SandboxLimits,
    /// The fired-deadline flag shared by every thread's instruction hook;
    /// each thread that observes it escalates ITSELF to every-instruction
    /// mode to defeat pcall-based timeout evasion (contract 227).
    deadline: Arc<AtomicBool>,

    registrations: Arc<Mutex<Registrations>>,
    /// Host-side buffer for [`TerminalSink::Collected`] writes.
    terminal_text: Arc<Mutex<String>>,
    /// Per-run arm state (contract 227): wall-clock start plus the CPU-time
    /// sample taken when the run armed, finalized into a report at run end.
    run_state: Mutex<RunArm>,
    /// The completed run's report, drained by [`LuaSandbox::take_run_report`].
    report: Mutex<Option<SandboxRunReport>>,
}

/// The arm-time samples of one run (contract 227).
#[derive(Debug, Default)]
struct RunArm {
    started: Option<std::time::Instant>,
    cpu0: Option<Duration>,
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
        Self::with_terminal_sink_and_roots(tier, root, Vec::new(), limits, sink)
    }

    /// [`LuaSandbox::with_terminal_sink`] with the additional filesystem
    /// roots after the primary (REQ-SHADOW-037-FSROOTS): the session project
    /// root and the configured `lua.fs_roots` entries, in that order. The
    /// primary root stays the script directory — `shadow.fs` writes of new
    /// paths land there and `require` searches only there.
    ///
    /// # Errors
    ///
    /// Returns an error when the Lua VM cannot be built or the whitelist entry
    /// point cannot be installed.
    pub fn with_terminal_sink_and_roots(
        tier: SandboxTier,
        root: impl Into<PathBuf>,
        extra_roots: Vec<PathBuf>,
        limits: SandboxLimits,
        sink: TerminalSink,
    ) -> Result<Self, SandboxError> {
        Self::with_vault_resolver(tier, root, extra_roots, limits, sink, None)
    }

    /// [`with_terminal_sink_and_roots`] with the `vault://` resolver the
    /// `shadow.vault` module consults (REQ-SHADOW-040-LUA). `None` keeps
    /// the module resolver-less: every `vault.get` call fails with the
    /// classified no-resolver error.
    pub fn with_vault_resolver(
        tier: SandboxTier,
        root: impl Into<PathBuf>,
        extra_roots: Vec<PathBuf>,
        limits: SandboxLimits,
        sink: TerminalSink,
        vault: Option<&Arc<dyn VaultResolver>>,
    ) -> Result<Self, SandboxError> {
        // Contract 227 load-root whitelist: only the safe Lua libraries are
        // linked into the VM. mlua always loads the base `_G` table itself
        // (state/raw.rs), so the hide list in `install_shadow_with_sink`
        // remains the defense for the base-carried escapes; `os` / `io` /
        // `package` never exist at all and `require` is the host-controlled
        // module face (REQ-SHADOW-037-MODULES).
        let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::COROUTINE | StdLib::UTF8;
        let lua = Lua::new_with(libs, LuaOptions::new()).map_err(SandboxError::from)?;
        let mut roots = vec![root.into()];
        roots.extend(extra_roots);
        let terminal_text = Arc::new(Mutex::new(String::new()));
        let registrations = Arc::new(Mutex::new(Registrations::default()));
        let deadline = Arc::new(AtomicBool::new(false));
        install_shadow_with_sink(
            &lua,
            tier,
            &roots,
            &registrations,
            &limits,
            sink,
            &terminal_text,
            vault,
        )?;
        if limits.memory_bytes > 0 {
            lua.set_memory_limit(limits.memory_bytes)?;
        }
        install_hooks(&lua, &deadline)?;
        install_coroutine_guards(&lua, &deadline)?;
        Ok(Self {
            lua: Mutex::new(lua),
            tier,
            roots,
            limits,
            deadline,
            registrations,
            terminal_text,
            run_state: Mutex::new(RunArm::default()),
            report: Mutex::new(None),
        })
    }

    /// Drains the text collected from `shadow.terminal.write` when the
    /// sandbox was built with [`TerminalSink::Collected`] (empty for the
    /// stdout sink).
    #[must_use]
    pub fn take_terminal_text(&self) -> String {
        std::mem::take(&mut shadow_protocol::lock::lock(&self.terminal_text))
    }

    /// The trust tier this sandbox was built for.
    #[must_use]
    pub fn tier(&self) -> SandboxTier {
        self.tier
    }

    /// The primary filesystem root scripts may touch through `shadow.fs` (the
    /// script directory; also the `require` module search root).
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.roots[0]
    }

    /// Every ordered filesystem root (primary first; REQ-SHADOW-037-FSROOTS).
    #[must_use]
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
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
        let ended = std::time::Instant::now();
        self.finish_run(&lua, watchdog, ended, result.as_ref().err());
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
        let ended = std::time::Instant::now();
        self.finish_run(&lua, watchdog, ended, value.as_ref().err());
        value
    }

    /// A borrow-free summary of the registrations declared by the loaded
    /// script, for inspection (names / events) without moving handles out.
    #[must_use]
    pub fn registration_summary(&self) -> crate::register::RegistrationSummary {
        let guard = shadow_protocol::lock::lock(&self.registrations);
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
        let mut guard = shadow_protocol::lock::lock(&self.registrations);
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
        let ended = std::time::Instant::now();
        self.finish_run(&lua, watchdog, ended, result.as_ref().err());
        result
    }

    /// Drains the completed run's report (contract 227): wall/CPU durations,
    /// memory, the classified error and the byte-capped terminal text the run
    /// wrote through `shadow.terminal.write`. `None` when no run completed
    /// since the last drain.
    #[must_use]
    pub fn take_run_report(&self) -> Option<SandboxRunReport> {
        let report = shadow_protocol::lock::lock(&self.report).take();
        // The discard-drain stays UNCONDITIONAL, but NEVER touches a taken
        // report: runs attach their own terminal at finish, so the buffer at
        // take time only holds non-run residue (the Lua command bridge calls
        // `sandbox.call` directly, no finish) — discarded, never ridden
        // forward into a later report.
        let _unused = self.take_terminal_text();
        report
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
        self.deadline.store(false, Ordering::Relaxed);
        install_hooks(lua, &self.deadline)?;
        *shadow_protocol::lock::lock(&self.run_state) = RunArm {
            started: Some(std::time::Instant::now()),
            cpu0: thread_cpu_time(),
        };
        Ok(self.spawn_watchdog())
    }

    /// Joins the watchdog, clears the deadline and records the run's report
    /// (contract 227). Same cancel-before-clear discipline as documented on
    /// [`Self::finish_watchdog`]; the report is drained through
    /// [`Self::take_run_report`]. `ended` is sampled by the CALLER right
    /// after the operation returns — before the watchdog join — so the
    /// watcher's poll-step wake latency never lands in the wall clock
    /// (contract 227 review fix).
    fn finish_run(
        &self,
        lua: &Lua,
        watchdog: Watchdog,
        ended: std::time::Instant,
        error: Option<&SandboxError>,
    ) {
        self.finish_watchdog(watchdog);
        let arm = {
            let mut guard = shadow_protocol::lock::lock(&self.run_state);
            std::mem::take(&mut *guard)
        };
        let wall = arm
            .started
            .map_or_else(Duration::default, |start| ended.duration_since(start));
        let cpu = arm
            .cpu0
            .zip(thread_cpu_time())
            .map(|(start, end)| end.saturating_sub(start));
        // The terminal text is drained and attached HERE, at this run's
        // finish (lua L-4, 2026-10-05 批3c修订): the report slot is
        // REPLACED on every finish, so a report left untaken across a
        // later run used to carry its successor's buffer — this run's text
        // plus the previous one's residue. Per-run drain keeps the
        // attribution exact.
        let report = SandboxRunReport {
            wall,
            cpu,
            memory_used: lua.used_memory(),
            error: error.map(|e| (e.kind(), e.to_string())),
            terminal: cap_terminal_text(&self.take_terminal_text()),
        };
        *shadow_protocol::lock::lock(&self.report) = Some(report);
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
            deadline.store(true, Ordering::Relaxed);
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
        //
        // Ordering::Relaxed suffices throughout (contract 227): every flag is
        // an independent variable re-read in a loop, the escalation swap below
        // is the one RMW that wants its total order, and the
        // cancel-before-join sequence above is synchronized by join()'s
        // happens-before — no inter-flag ordering is ever relied on.
        if let Some((handle, cancel)) = watchdog {
            cancel.store(true, Ordering::Relaxed);
            let _ = handle.join();
        }
        self.deadline.store(false, Ordering::Relaxed);
    }
}

/// Installs the `shadow.*` whitelist entry point and the tier-gated modules.
#[expect(
    clippy::too_many_arguments,
    reason = "the eight install inputs are the sandbox's own construction vocabulary; a params struct would only rename the constructor"
)]
fn install_shadow_with_sink(
    lua: &Lua,
    tier: SandboxTier,
    roots: &[PathBuf],
    registrations: &Arc<Mutex<Registrations>>,
    limits: &SandboxLimits,
    sink: TerminalSink,
    terminal_text: &Arc<Mutex<String>>,
    vault: Option<&Arc<dyn VaultResolver>>,
) -> Result<(), SandboxError> {
    let globals = lua.globals();
    // Hide the system channels: scripts must go through `shadow.*`. `print` is
    // removed too so host stdout is only reachable via `shadow.terminal.write`.
    // `require` is NOT on the hide list: it is reinstalled below as the
    // host-controlled module face (REQ-SHADOW-037-MODULES) — the C `package`
    // system stays absent, so arbitrary code loading remains impossible.
    for name in [
        "os", "io", "package", "dofile", "loadfile", "load", "debug", "print",
    ] {
        globals.set(name, mlua::Nil)?;
    }
    let shadow = lua.create_table()?;
    crate::stdlib::install_shadow_modules(lua, tier, roots, &shadow, limits, vault)?;
    crate::modules::install_require(lua, &roots[0], limits.timeout)?;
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
                let mut guard = shadow_protocol::lock::lock(&buffer);
                // Write-side cap (third-party review 2026-10-05, lua L-2):
                // the drain cap (RUN_TERMINAL_DRAIN_CAP) only bounds what a
                // finished run hands over — without a bound HERE one run
                // keeps appending until the deadline and the host buffer
                // grows unboundedly between drains. The write is CLAMPED to
                // the remaining room (batch-review fix: a single write of a
                // 32 MiB string used to land whole, one check before the
                // push admitted it); past the cap writes are dropped, and
                // the drain face keeps the head, which is the readable part
                // anyway.
                let remaining = TERMINAL_BUFFER_CAP.saturating_sub(guard.len());
                if remaining > 0 {
                    // Whole text fits: take it all (the char-boundary walk
                    // below yields a CHAR-START index and would silently
                    // drop the final character on an ordinary fit).
                    if text.len() <= remaining {
                        guard.push_str(&text);
                    } else {
                        let boundary = text
                            .char_indices()
                            .map(|(i, _)| i)
                            .take_while(|i| *i <= remaining)
                            .last()
                            .unwrap_or(0);
                        guard.push_str(&text[..boundary]);
                    }
                    guard.push('\n');
                }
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
        lua.create_function(
            move |lua,
                  (event, function, name, options): (
                String,
                mlua::Function,
                Option<String>,
                Option<mlua::Table>,
            )| {
                let (failure, on_timeout) =
                    hook_options(options.as_ref()).map_err(mlua::Error::external)?;
                let key = lua
                    .create_registry_value(function)
                    .map_err(mlua::Error::external)?;
                let mut guard = regs
                    .lock()
                    .map_err(|_poisoned| mlua::Error::external("registration lock poisoned"))?;
                guard.hooks.push(crate::register::RegisteredHook {
                    event,
                    function: key,
                    name,
                    failure,
                    on_timeout,
                });
                Ok(())
            },
        )?,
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

/// Reads the optional fourth `shadow.register_hook` argument: what the host
/// does when the hook fails or times out.
///
/// `{ failure = "block", on_timeout = "block" }` is how a guard hook opts
/// into failing CLOSED on both shapes. The defaults (`continue` / `pass`) are
/// unchanged from the pre-option form, so every existing script keeps its
/// behaviour.
///
/// Unknown keys and unknown values are LOUD registration errors, never
/// silently ignored: a typo (`{ fail = "block" }`, `{ failure = "blocked" }`)
/// would otherwise leave a guard fail-open while its source reads as if it
/// were fail-closed — the exact silent-safety-gap shape this option exists to
/// remove.
fn hook_options(
    options: Option<&mlua::Table>,
) -> Result<(shadow_hooks::FailurePolicy, shadow_hooks::TimeoutPolicy), String> {
    let Some(options) = options else {
        return Ok((
            shadow_hooks::FailurePolicy::FailedContinue,
            shadow_hooks::TimeoutPolicy::Pass,
        ));
    };
    for pair in options.clone().pairs::<mlua::Value, mlua::Value>() {
        let (key, _value) =
            pair.map_err(|error| format!("shadow.register_hook options: {error}"))?;
        let key_text = match &key {
            mlua::Value::String(text) => text.to_str().map_or_else(
                |_error| "<non-UTF-8 key>".to_owned(),
                |text| text.to_owned(),
            ),
            other => other.type_name().to_owned(),
        };
        if key_text != "failure" && key_text != "on_timeout" {
            return Err(format!(
                "shadow.register_hook options: unknown key `{key_text}` \
                 (the options are `failure` and `on_timeout`)"
            ));
        }
    }
    let failure = match options.get::<Option<String>>("failure") {
        Err(error) => return Err(format!("shadow.register_hook options.failure: {error}")),
        Ok(None) => shadow_hooks::FailurePolicy::FailedContinue,
        Ok(Some(value)) if value == "block" => shadow_hooks::FailurePolicy::FailedAbort,
        Ok(Some(value)) if value == "continue" => shadow_hooks::FailurePolicy::FailedContinue,
        Ok(Some(value)) => {
            return Err(format!(
                "shadow.register_hook options.failure must be \"block\" or \"continue\" \
                 (got `{value}`)"
            ));
        }
    };
    let on_timeout = match options.get::<Option<String>>("on_timeout") {
        Err(error) => return Err(format!("shadow.register_hook options.on_timeout: {error}")),
        Ok(None) => shadow_hooks::TimeoutPolicy::Pass,
        Ok(Some(value)) if value == "block" => shadow_hooks::TimeoutPolicy::Block,
        Ok(Some(value)) if value == "pass" => shadow_hooks::TimeoutPolicy::Pass,
        Ok(Some(value)) => {
            return Err(format!(
                "shadow.register_hook options.on_timeout must be \"block\" or \"pass\" \
                 (got `{value}`)"
            ));
        }
    };
    Ok((failure, on_timeout))
}

/// Installs the instruction hook that enforces the deadline on the main
/// state. Every script-created thread gets the same hook through
/// [`install_coroutine_guards`]; the hook body is shared
/// ([`deadline_hook_body`]).
///
/// The hook fires every 256 instructions normally. When the deadline has
/// fired, a thread escalates ITSELF to an every-instruction hook (see
/// [`deadline_hook_body`]): a Lua error raised from a hook is an ordinary
/// catchable error, so a script could otherwise swallow the timeout with
/// `pcall`/`xpcall` and resume past the deadline. With a per-instruction hook
/// even the pcall error handler is aborted, so the timeout error escapes
/// every protected call and the chunk — on the main thread and inside any
/// coroutine alike (contract 227).
fn install_hooks(lua: &Lua, deadline: &Arc<AtomicBool>) -> Result<(), SandboxError> {
    let deadline = Arc::clone(deadline);
    lua.set_hook(
        mlua::HookTriggers::new().every_nth_instruction(256),
        move |lua, debug| deadline_hook_body(lua, &deadline, debug),
    )
    .map_err(|e| SandboxError::Script(e.to_string()))
}

/// Shadows `coroutine.create`/`coroutine.wrap` so every script-created Lua
/// thread carries the deadline hook (contract 227 class invariant): Lua 5.4
/// debug hooks are per-`lua_State`, and the C `coroutine` library creates
/// threads without inheriting the main state's hook — an unhooked coroutine
/// would loop forever holding the VM mutex (the pre-227 hang). Both shadows
/// delegate to the original constructors and arm the fresh thread before any
/// script code can resume it; the `deadline` flag is shared with the main
/// state's hook.
fn install_coroutine_guards(lua: &Lua, deadline: &Arc<AtomicBool>) -> Result<(), SandboxError> {
    let coroutine: mlua::Table = lua.globals().get("coroutine")?;
    let original_create: mlua::Function = coroutine.get("create")?;

    // create: delegate, arm the fresh thread, return it unchanged.
    let create = original_create.clone();
    let deadline_for_create = Arc::clone(deadline);
    coroutine.set(
        "create",
        lua.create_function(move |_lua, function: mlua::Function| {
            let thread: Thread = create.call(function).map_err(mlua::Error::external)?;
            arm_thread_hook(&thread, &deadline_for_create)
                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            Ok(thread)
        })?,
    )?;

    // wrap: the same armed thread, wrapped by a Lua-level trampoline that
    // replicates NATIVE wrap semantics — the resume result re-raises through
    // `error(v, 0)`, which propagates the ORIGINAL error value. The previous
    // Rust-side `Thread::resume` closure stringified non-string error objects
    // through mlua's `pop_error` (`error({code=42})` surfaced as a flattened
    // tostring string), diverging from the coroutine library's value-identity
    // contract. Resuming a dead thread still errors, with the C library's
    // own message.
    let make_wrap: mlua::Function = lua
        .load(
            r"
return function(co)
  return function(...)
    local r = table.pack(coroutine.resume(co, ...))
    if r[1] then
      return table.unpack(r, 2, r.n)
    end
    error(r[2], 0)
  end
end
",
        )
        .eval()
        .map_err(SandboxError::from)?;
    let create = original_create.clone();
    let deadline_for_wrap = Arc::clone(deadline);
    coroutine.set(
        "wrap",
        lua.create_function(move |_lua, function: mlua::Function| {
            let thread: Thread = create.call(function).map_err(mlua::Error::external)?;
            arm_thread_hook(&thread, &deadline_for_wrap)
                .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
            make_wrap.call::<mlua::Function>(thread)
        })?,
    )?;
    Ok(())
}

/// Arms one Lua thread with the deadline hook — the same hook the main state
/// runs, over the shared `deadline` flag (contract 227).
fn arm_thread_hook(thread: &Thread, deadline: &Arc<AtomicBool>) -> Result<(), SandboxError> {
    let deadline = Arc::clone(deadline);
    thread
        .set_hook(
            mlua::HookTriggers::new().every_nth_instruction(256),
            move |lua, debug| deadline_hook_body(lua, &deadline, debug),
        )
        .map_err(|e| SandboxError::Script(e.to_string()))
}

/// The instruction-hook body shared by the main state and every script
/// thread: when the deadline fired, the CURRENT thread — main or coroutine;
/// `Lua::current_thread()` returns the running one inside a hook — escalates
/// ITSELF to an every-instruction hook and the timeout error is raised, so
/// `pcall` cannot swallow the timeout (contract 077 semantics, per thread).
///
/// The escalation is UNCONDITIONAL (contract 227 review fix): every thread
/// that observes the fired deadline installs its own per-instruction hook.
/// The previous one-shot shared flag let a second thread's `pcall` loop catch
/// the count-hook timeout forever after a first thread had consumed the
/// escalation — the deadline hang returned through the back door. The install
/// still runs at most once per thread: `set_hook` REPLACES this thread's
/// hook, so the every-instruction body below never re-enters here. An install
/// failure is swallowed: the timeout error itself is still raised, so the
/// kill classifies as `Limit` deterministically.
fn deadline_hook_body(
    lua: &Lua,
    deadline: &Arc<AtomicBool>,
    _debug: &mlua::debug::Debug,
) -> mlua::Result<mlua::VmState> {
    if deadline.load(Ordering::Relaxed) {
        let deadline_again = Arc::clone(deadline);
        let thread = lua.current_thread();
        let _ = thread.set_hook(
            mlua::HookTriggers::new().every_nth_instruction(1),
            move |_lua, _debug| {
                if deadline_again.load(Ordering::Relaxed) {
                    return Err(mlua::Error::RuntimeError(TIMEOUT_MESSAGE.to_owned()));
                }
                Ok(mlua::VmState::Continue)
            },
        );
        return Err(mlua::Error::RuntimeError(TIMEOUT_MESSAGE.to_owned()));
    }
    Ok(mlua::VmState::Continue)
}
