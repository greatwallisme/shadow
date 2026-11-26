//! `shadow-sandbox` — Linux sandbox enforcement (contract 032).
//!
//! Stance: **sandbox-as-boundary** — when a sandbox is enabled, the tool
//! process really runs inside it; there is no "looks safe but relies on
//! the host" partial sandbox, and no silent fallback to local direct.
//!
//! Modes:
//! - [`Mode::LocalDirect`] (default): plain subprocess, performance first.
//! - [`Mode::Bubblewrap`]: the tool process is placed inside a `bwrap`
//!   mount/pid/net namespace jail with only the workspace bind-mounted.
//! - [`Mode::Container`]: tool execution is routed to a container runtime
//!   (isolation environment owned by the operator).
//!
//! Initialization failures are explicit ([`Error::Init`]): the sandbox
//! never degrades to an unsafe mode on its own.

#[cfg(unix)]
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use shadow_protocol::pathing::path_within;
use tokio::process::Command;

/// Sandbox execution mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Plain local subprocess (default; performance first).
    #[default]
    LocalDirect,
    /// `bwrap` namespace isolation (Linux).
    Bubblewrap,
    /// Tool execution routed into a container runtime.
    Container,
}

/// Sandbox configuration (contract 032).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxConfig {
    /// Enforcement mode.
    pub mode: Mode,
    /// Paths bind-mounted read-write into the sandbox (the workspace).
    pub writable: Vec<PathBuf>,
    /// Paths bind-mounted read-only into the sandbox.
    pub readonly: Vec<PathBuf>,
    /// Container image used by [`Mode::Container`]; required in that mode.
    pub image: Option<String>,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            mode: Mode::LocalDirect,
            writable: Vec::new(),
            readonly: Vec::new(),
            image: None,
        }
    }
}

/// A prepared sandbox: either a local-direct passthrough or an initialized
/// isolation environment.
#[derive(Debug, Clone)]
pub struct Sandbox {
    config: SandboxConfig,
    /// Container runtime selected at init (container mode only).
    runtime: Option<&'static str>,
    /// The session's debug sink (REQ-SHADOW-DEBUG): one row per sandboxed
    /// run, naming the mode and the wall time. Inert until the host installs
    /// one.
    debug: shadow_debug::SinkHandle,
}

/// Process-level deadline for one sandboxed run (contracts 122/126): a
/// jailed command that neither exits nor ends its output drain is killed
/// here (process group for LocalDirect/Bubblewrap, direct child for
/// Container), so `Sandbox::run` can never hang forever. Aligned with the
/// tool-context timeout semantics (`ToolContext::timeout`, 30s default).
pub const SANDBOX_RUN_TIMEOUT: Duration = Duration::from_secs(30);

/// The host system directories the bubblewrap jail mounts READ-ONLY by
/// default (contract 032 revision, third-party review 2026-10-07 SB-3):
/// without them every tool binary was unreachable inside the jail. Minimal
/// resolve-and-exec set — nothing user- or project-shaped; each entry is
/// existence-filtered at assembly (SB-8 discipline) since not every host
/// has `/lib64`.
const DEFAULT_SYSTEM_READONLY_DIRS: [&str; 5] = ["/usr", "/bin", "/sbin", "/lib", "/lib64"];

/// Individually-mounted `/etc` files the jail needs to RUN binaries
/// correctly, kept as an explicit list so the host's authentication
/// database (`/etc/shadow`) and similar never ride into the jail. Each is
/// existence-filtered at assembly like the system trees above.
const DEFAULT_SYSTEM_READONLY_FILES: [&str; 8] = [
    "/etc/ld.so.cache",
    "/etc/ld.so.conf",
    "/etc/nsswitch.conf",
    "/etc/passwd",
    "/etc/group",
    "/etc/resolv.conf",
    "/etc/localtime",
    "/etc/ssl",
];

/// Sandbox errors.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Sandbox initialization failed; execution must NOT silently fall
    /// back to an unsafe mode (contract 032 `init_error`).
    #[error("sandbox init_error: {0}")]
    Init(String),
    /// The sandboxed execution itself failed.
    #[error("sandbox exec error: {0}")]
    Exec(String),
    /// The command was refused by the sandbox boundary.
    #[error("sandbox boundary violation: {0}")]
    Boundary(String),
}

/// The outcome of one sandboxed execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutcome {
    /// Exit status when the process ran.
    pub exit_code: Option<i32>,
    /// Combined stdout/stderr when captured.
    pub output: String,
}

impl Sandbox {
    /// Installs the session's debug sink (REQ-SHADOW-DEBUG). Channel B: the
    /// sandbox is constructed at assembly, so it takes the sink there rather
    /// than growing a parameter on every `run` call site.
    #[must_use]
    pub fn with_debug_sink(mut self, sink: shadow_debug::SinkHandle) -> Self {
        self.debug = sink;
        self
    }

    /// Creates a sandbox in the configured mode.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Init`] when the configured isolation backend is
    /// unavailable (e.g. `bwrap` not on PATH): the caller must surface
    /// this explicitly, never downgrade to [`Mode::LocalDirect`].
    pub async fn init(config: SandboxConfig) -> Result<Self, Error> {
        // Review round 2 (R3): a DECLARED config root that does not exist at
        // init is a configuration typo — fail loudly here, not silently at
        // every launch (the SB-8 wrap-face filter only self-heals roots that
        // VANISH mid-session; it must never be the first signal that the
        // operator mistyped a path). Structural checks own their shapes
        // first: relative and non-UTF-8 paths fall through to the per-mode
        // validation, which names THOSE causes.
        for path in config.writable.iter().chain(config.readonly.iter()) {
            if path.is_absolute() && path.to_str().is_some() && !path.is_dir() {
                return Err(Error::Init(format!(
                    "sandbox mount root does not exist (or is not a directory): {}",
                    path.display()
                )));
            }
        }
        match config.mode {
            Mode::LocalDirect => Ok(Self {
                config,
                runtime: None,
                debug: std::sync::Arc::new(shadow_debug::NullSink),
            }),
            Mode::Bubblewrap => {
                for path in config.writable.iter().chain(config.readonly.iter()) {
                    if !path.is_absolute() {
                        return Err(Error::Init(format!(
                            "sandbox mount paths must be absolute: {}",
                            path.display()
                        )));
                    }
                    validate_mount_path_utf8(path)?;
                }
                if !bwrap_available().await {
                    return Err(Error::Init(
                        "bubblewrap (bwrap) is not installed on this host".to_owned(),
                    ));
                }
                Ok(Self {
                    config,
                    runtime: None,
                    debug: std::sync::Arc::new(shadow_debug::NullSink),
                })
            }
            Mode::Container => {
                let Some(image) = config.image.as_deref() else {
                    return Err(Error::Init(
                        "container mode requires `image` in the sandbox config".to_owned(),
                    ));
                };
                if image.trim().is_empty() {
                    return Err(Error::Init(
                        "container mode `image` must not be empty".to_owned(),
                    ));
                }
                // SB-9 (batch 4c2): the container arm validates config-mount
                // absoluteness exactly like the bubblewrap arm above — a
                // relative mount would resolve against an arbitrary process
                // cwd at `--volume` assembly time, a boundary defect rather
                // than a per-call detail.
                for path in config.writable.iter().chain(config.readonly.iter()) {
                    if !path.is_absolute() {
                        return Err(Error::Init(format!(
                            "sandbox mount paths must be absolute: {}",
                            path.display()
                        )));
                    }
                    validate_mount_path_utf8(path)?;
                }
                let Some(runtime) = detect_container_runtime().await else {
                    return Err(Error::Init(
                        "no container runtime (podman/docker) found on this host".to_owned(),
                    ));
                };
                Ok(Self {
                    config,
                    runtime: Some(runtime),
                    debug: std::sync::Arc::new(shadow_debug::NullSink),
                })
            }
        }
    }

    /// The active configuration.
    #[must_use]
    pub fn config(&self) -> &SandboxConfig {
        &self.config
    }

    /// True when tool execution is isolated (non-local modes).
    #[must_use]
    pub fn is_isolated(&self) -> bool {
        !matches!(self.config.mode, Mode::LocalDirect)
    }

    /// Builds the launch command for `argv0` in the active mode.
    ///
    /// Local direct runs the command as-is; bwrap wraps it in namespace
    /// flags; container routes it through the runtime. Declares no extra
    /// mounts — the per-call injection face is
    /// [`Self::wrap_command_with_mounts`], which this method delegates to
    /// with empty lists, so the no-extra-mounts face is identical by
    /// CONSTRUCTION (contract 032, the 2026-09-24 review revision).
    #[must_use]
    pub fn wrap_command(&self, argv0: &str) -> Vec<String> {
        self.wrap_command_with_mounts(argv0, &[], &[])
    }

    /// Builds the launch command for `argv0` with per-call extra mounts
    /// (contract 032 exec-mount injection face, the 2026-09-24 review
    /// revision): `extra_writable`/`extra_readonly` are appended AFTER the
    /// configured mounts with the SAME per-mode shapes (bwrap
    /// `--bind`/`--ro-bind`, container `--volume`), so a declared directory
    /// is reachable inside this execution's jail exactly as a configured
    /// one is. `local_direct` has no jail — the extras are a no-op there
    /// (the direct subprocess already reaches every path).
    #[must_use]
    pub fn wrap_command_with_mounts(
        &self,
        argv0: &str,
        extra_writable: &[PathBuf],
        extra_readonly: &[PathBuf],
    ) -> Vec<String> {
        match self.config.mode {
            Mode::LocalDirect => vec![argv0.to_owned()],
            Mode::Bubblewrap => {
                let mut cmd = vec![
                    "bwrap".to_owned(),
                    "--unshare-all".to_owned(),
                    "--die-with-parent".to_owned(),
                    "--proc".to_owned(),
                    "/proc".to_owned(),
                    "--dev".to_owned(),
                    "/dev".to_owned(),
                    // A fresh empty tmpfs: jail-side /tmp writes live only
                    // for the jailed process's lifetime and never reach the
                    // host /tmp (see `check_path`'s note on /tmp).
                    "--tmpfs".to_owned(),
                    "/tmp".to_owned(),
                ];
                // SB-3 (batch 4d, contract 032 revision): the default system
                // directories ride the jail READ-ONLY — without them the
                // sample-configured bubblewrap mode produced a jail where
                // every tool binary was unreachable (`bwrap: execvp ls: No
                // such file or directory` shape), contradicting the example
                // config. Read-only: the host system tree stays immutable
                // inside the jail, so the sandbox_boundary stance is intact.
                // Existence filtering follows the same discipline as the
                // config mounts below (SB-8), and the list stays minimal —
                // everything a toolchain needs to RESOLVE and EXEC, nothing
                // user- or project-shaped.
                for dir in DEFAULT_SYSTEM_READONLY_DIRS {
                    let path = std::path::Path::new(dir);
                    if path.is_dir() {
                        cmd.push("--ro-bind".to_owned());
                        cmd.push((*dir).to_owned());
                        cmd.push((*dir).to_owned());
                    }
                }
                // Individual `/etc` files: the dynamic loader cache, NSS
                // name-service config, the uid/gid maps, DNS and timezone
                // resolution, and the TLS trust store. A plain binary
                // resolves and executes without these, but fails in
                // hard-to-diagnose ways once it touches the network or
                // looks up a user. Listed one by one — a whole-`/etc`
                // bind would expose the host's auth database (`/etc/shadow`)
                // and unrelated config into the jail.
                for file in DEFAULT_SYSTEM_READONLY_FILES {
                    let path = std::path::Path::new(file);
                    if path.exists() {
                        cmd.push("--ro-bind".to_owned());
                        cmd.push((*file).to_owned());
                        cmd.push((*file).to_owned());
                    }
                }
                // SB-8 (batch 4c2): config mounts share the additional
                // roots' F-5 self-heal — `--bind` with a missing source
                // fails every launch outright, so a config root deleted
                // mid-session (tmp cleaners, unmounted volumes) degrades to
                // "not mounted" exactly like an additional root does, never
                // taking the whole tool domain down.
                for path in self.config.writable.iter().filter(|p| p.is_dir()) {
                    cmd.push("--bind".to_owned());
                    cmd.push(render(path));
                    cmd.push(render(path));
                }
                for path in self.config.readonly.iter().filter(|p| p.is_dir()) {
                    cmd.push("--ro-bind".to_owned());
                    cmd.push(render(path));
                    cmd.push(render(path));
                }
                // The per-call extras share the config mounts' missing-root
                // self-heal (SB-8 discipline, now applied at this API rather
                // than only at the CoreSandboxGate caller): an extra root
                // deleted mid-session degrades to "not mounted" instead of
                // failing every launch.
                for path in extra_writable.iter().filter(|p| p.is_dir()) {
                    cmd.push("--bind".to_owned());
                    cmd.push(render(path));
                    cmd.push(render(path));
                }
                for path in extra_readonly.iter().filter(|p| p.is_dir()) {
                    cmd.push("--ro-bind".to_owned());
                    cmd.push(render(path));
                    cmd.push(render(path));
                }
                cmd.push(argv0.to_owned());
                cmd
            }
            Mode::Container => {
                let mut cmd = vec![
                    self.runtime.unwrap_or("podman").to_owned(),
                    "run".to_owned(),
                    "--rm".to_owned(),
                    "--network=none".to_owned(),
                ];
                // SB-8: the same missing-root self-heal as the bwrap arm.
                for path in self.config.writable.iter().filter(|p| p.is_dir()) {
                    let target = render(path);
                    cmd.push("--volume".to_owned());
                    cmd.push(format!("{target}:{target}:Z"));
                }
                // SB-9 (batch 4c2): readonly volumes carry the SELinux
                // private-relabel flag too (`:ro` — both runtimes accept
                // the combined spelling), so a mixed writable/readonly
                // mount set does not straddle two labels.
                for path in self.config.readonly.iter().filter(|p| p.is_dir()) {
                    let target = render(path);
                    cmd.push("--volume".to_owned());
                    cmd.push(format!("{target}:{target}:ro,Z"));
                }
                // SB-8: the same missing-root self-heal as the bwrap arm,
                // extended to the per-call extras (a vanished extra root
                // degrades to "not mounted", never fails every launch).
                for path in extra_writable.iter().filter(|p| p.is_dir()) {
                    let target = render(path);
                    cmd.push("--volume".to_owned());
                    cmd.push(format!("{target}:{target}:Z"));
                }
                for path in extra_readonly.iter().filter(|p| p.is_dir()) {
                    let target = render(path);
                    cmd.push("--volume".to_owned());
                    cmd.push(format!("{target}:{target}:ro,Z"));
                }
                cmd.push(
                    self.config
                        .image
                        .clone()
                        .unwrap_or_else(|| "scratch".to_owned()),
                );
                cmd.push(argv0.to_owned());
                cmd
            }
        }
    }

    /// Resolves a path a tool wants to touch against the sandbox boundary.
    ///
    /// Outside-paths are rejected only in isolated modes: in `local_direct`
    /// the sandbox imposes no boundary (performance-first default). The path is
    /// lexically normalized first, so a `../` escape that still "starts with"
    /// the mount root on raw components is rejected (contract 043).
    ///
    /// Note: this is a *boundary* admission check — "the path is inside a
    /// declared mount" — not a promise about where a write lands. In
    /// bubblewrap mode the jail's `/tmp` is a fresh `--tmpfs`, so a path
    /// under `/tmp` that is declared writable passes this check but its
    /// writes live only for the jailed process's lifetime (the sandboxed
    /// shell sees one `/tmp`, the unsandboxed host another). Use a
    /// project-root path for anything that must persist.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Boundary`] when the path escapes the sandbox in an
    /// isolated mode (`sandbox_boundary` stance).
    pub fn check_path(&self, path: &Path) -> Result<(), Error> {
        if !self.is_isolated() {
            return Ok(());
        }
        let inside = self
            .config
            .writable
            .iter()
            .chain(self.config.readonly.iter())
            .any(|root| shadow_protocol::pathing::path_within(path, root));
        if inside {
            Ok(())
        } else {
            Err(Error::Boundary(format!(
                "path {} is outside the sandbox mounts",
                path.display()
            )))
        }
    }

    /// Runs a command inside the sandbox with the default
    /// [`SANDBOX_RUN_TIMEOUT`] deadline. See [`Self::run_with_timeout`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::Exec`] when the launch fails, the command cannot
    /// be spawned, or the run exceeds the deadline; boundary violations
    /// surface via [`Self::check_path`] before the call.
    pub async fn run(&self, argv: &[String]) -> Result<ExecOutcome, Error> {
        // `run` keeps the process-current working directory (the historical
        // behavior); the cwd-aware path is `run_with_timeout`'s `cwd`
        // parameter, which the gate threads from the tool context.
        self.run_with_timeout(argv, SANDBOX_RUN_TIMEOUT, std::path::Path::new("."))
            .await
    }

    /// Runs a command inside the sandbox with an explicit run deadline.
    ///
    /// Output collection goes through the workspace-canonical capped
    /// collector (`shadow_core::builtin::collect_child_output`, contracts
    /// 122/127): the byte cap bites DURING collection, and past it the
    /// output is truncated with the marker while the streams keep draining
    /// to EOF — a finite command that merely outgrew the cap completes
    /// naturally with its real exit code. Only `run_timeout` aborts a run:
    /// when it fires, the process-group guard (LocalDirect/Bubblewrap)
    /// group-kills the whole tree — a `sh -c "sleep 1000"` grandchild is
    /// never orphaned (contract 126) — and the direct child is reaped.
    ///
    /// Two deadline outcomes: when the cap latched during collection, the
    /// bounded partial output (with the truncation marker) is returned as
    /// the outcome — an abort, never a claimed success; otherwise a
    /// [`Error::Exec`] timeout error is reported.
    ///
    /// Container mode is the honest exception (contract 126): the
    /// container's inner tree is not in the runtime process's group, so v1
    /// kills only the runtime child and lets the container runtime manage
    /// the rest — the error never claims the tree was cleaned.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Exec`] when the launch fails, the command cannot
    /// be spawned, or the run exceeds `run_timeout` before any output cap
    /// latched; boundary violations surface via [`Self::check_path`]
    /// before the call.
    pub async fn run_with_timeout(
        &self,
        argv: &[String],
        run_timeout: Duration,
        cwd: &Path,
    ) -> Result<ExecOutcome, Error> {
        let mut wrapped = self.wrap_command(&argv[0]);
        wrapped.extend(argv[1..].iter().cloned());
        self.run_wrapped(&wrapped, run_timeout, cwd).await
    }

    /// Runs a command inside the sandbox with per-call extra mounts
    /// (contract 032 exec-mount injection face, the 2026-09-24 review
    /// revision): the jail for THIS execution additionally bind-mounts
    /// `extra_writable` read-write and `extra_readonly` read-only. Relative
    /// paths are refused before any command runs, on every mode — the same
    /// absolute rule the init-time mount validation applies.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Boundary`] for a relative extra mount (nothing is
    /// executed), and [`Error::Exec`] under the same faces as
    /// [`Self::run_with_timeout`].
    pub async fn exec_with_mounts(
        &self,
        argv: &[String],
        run_timeout: Duration,
        cwd: &Path,
        extra_writable: &[PathBuf],
        extra_readonly: &[PathBuf],
    ) -> Result<ExecOutcome, Error> {
        Self::validate_extra_mounts(extra_writable, extra_readonly)?;
        let mut wrapped = self.wrap_command_with_mounts(&argv[0], extra_writable, extra_readonly);
        wrapped.extend(argv[1..].iter().cloned());
        self.run_wrapped(&wrapped, run_timeout, cwd).await
    }

    /// The absolute-path rule the exec-mount face shares with the init-time
    /// mount validation (contract 032): a relative extra mount would
    /// resolve against an arbitrary process cwd — a boundary defect, not a
    /// per-call detail — so it is refused before anything runs.
    fn validate_extra_mounts(
        extra_writable: &[PathBuf],
        extra_readonly: &[PathBuf],
    ) -> Result<(), Error> {
        for path in extra_writable.iter().chain(extra_readonly) {
            if !path.is_absolute() {
                return Err(Error::Boundary(format!(
                    "extra mount paths must be absolute: {}",
                    path.display()
                )));
            }
            validate_mount_path_utf8(path).map_err(|error| Error::Boundary(error.to_string()))?;
        }
        Ok(())
    }

    /// Runs an already-wrapped command vector — the shared launch body of
    /// [`Self::run_with_timeout`] and [`Self::exec_with_mounts`].
    ///
    /// # Errors
    ///
    /// The same faces [`Self::run_with_timeout`] documents.
    async fn run_wrapped(
        &self,
        wrapped: &[String],
        run_timeout: Duration,
        cwd: &Path,
    ) -> Result<ExecOutcome, Error> {
        let started = std::time::Instant::now();
        let outcome = self.run_wrapped_inner(wrapped, run_timeout, cwd).await;
        // REQ-SHADOW-DEBUG (tools channel): a sandboxed run reports its mode
        // and wall time — the one fact the tool card cannot show is which
        // isolation backend actually ran.
        let ok = outcome.is_ok();
        let mode = format!("{:?}", self.config.mode);
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        shadow_debug::emit_if_armed(&*self.debug, || {
            shadow_debug::DebugEvent::new(
                shadow_debug::DebugChannel::Tools,
                format!("sandbox mode={mode} ok={ok} duration_ms={elapsed_ms}"),
            )
            .field("mode", &mode)
            .field(shadow_debug::field::FIELD_OK, ok)
            .field(shadow_debug::field::FIELD_DURATION_MS, elapsed_ms)
        });
        outcome
    }

    /// The run body (measured by the wrapper above).
    async fn run_wrapped_inner(
        &self,
        wrapped: &[String],
        run_timeout: Duration,
        cwd: &Path,
    ) -> Result<ExecOutcome, Error> {
        // SB-10 (batch 4c2): the LocalDirect face spawns `sh` natively — on
        // Windows that is exactly the face core's bash tool refuses with the
        // clear POSIX diagnostic (`local_shell`'s windows fallback), and the
        // sandboxed path must not bypass it with a raw OS spawn error. The
        // bwrap/container faces are untouched: a container runtime is
        // legitimately usable on Windows. `cfg!` keeps the branch
        // compile-checked on every platform.
        if cfg!(windows) && matches!(self.config.mode, Mode::LocalDirect) {
            return Err(Error::Exec(
                "bash tool requires a POSIX shell and is not supported on this platform".to_owned(),
            ));
        }
        let mut builder = Command::new(&wrapped[0]);
        builder.args(&wrapped[1..]);
        // The command runs at the caller's working directory (contract 128
        // R9 F2): the sandboxed path must honour `cwd` the same way the
        // local-direct `local_shell` does — a relative path in a command
        // resolves against the tool context's cwd, not the process launch
        // cwd. Container mode passes the host current dir to the runtime
        // client; the container-internal workdir stays operator-controlled.
        builder.current_dir(cwd);
        // Contract 205: the session-scoped startup switch is stripped by
        // the SAME single strip the bash tool's direct face uses — a
        // per-face env_remove here would leak `SHADOW_MINIMAL` through the
        // sandbox face of every tool-executed nested `shadow`.
        shadow_core::builtin::strip_session_env(&mut builder);
        // kill_on_drop is the backstop when the whole future is dropped
        // (tool timeout); the process-group guard below covers the tree.
        builder.kill_on_drop(true);
        // LocalDirect/Bubblewrap: the direct child leads its own process
        // group so the guard's group kill reaches every descendant.
        // Container: the runtime child is the boundary — the inner tree is
        // not ours to kill (honest limitation, contract 126).
        #[cfg(unix)]
        if matches!(self.config.mode, Mode::LocalDirect | Mode::Bubblewrap) {
            builder.process_group(0);
        }
        let mut child = shadow_core::builtin::spawn_child_capped(&mut builder)
            .map_err(|e| Error::Exec(e.to_string()))?;
        // RAII process-group guard held across the whole run: on any
        // non-natural exit — the deadline firing or the future itself
        // being dropped — the armed guard group-kills (`kill -9 -- -pgid`)
        // so sh AND its grandchildren die together (contract 126).
        #[cfg(unix)]
        let mut group_guard = if matches!(self.config.mode, Mode::LocalDirect | Mode::Bubblewrap) {
            child.id().map(ProcessGroupGuard::new)
        } else {
            None
        };
        #[cfg(not(unix))]
        let mut group_guard: Option<ProcessGroupGuard> = None;
        // The drain deadline is anchored BEFORE the spawn (contract 133):
        // spawn latency must not eat the reap reserve, or an outer wrapper
        // with the same budget preempts the graceful path.
        let drain_deadline = shadow_core::builtin::drain_deadline(run_timeout);
        let collected = Box::pin(shadow_core::builtin::collect_child_output(
            &mut child,
            drain_deadline,
            run_timeout,
        ))
        .await;
        if collected.timed_out {
            // Deadline fired mid-collection: the guard (still armed)
            // group-kills on drop; in Container mode the direct kill
            // targets the runtime child. Then reap the direct child.
            // The non-unix `ProcessGroupGuard` is a unit struct with no
            // Drop impl, so `drop(...)` here only extends a lifetime and
            // clippy rejects it. Taking the value is what releases the
            // Option either way.
            #[cfg(unix)]
            drop(group_guard.take());
            #[cfg(not(unix))]
            group_guard.take();
            let _ = child.kill().await;
            let _ = child.wait().await;
            if collected.truncated {
                // Cap latched: the bounded partial output is a result to
                // report (aborted, so exit_code is None — never a claimed
                // success), not a silent error.
                return Ok(ExecOutcome {
                    exit_code: None,
                    output: collected.output,
                });
            }
            // The collector aborts at `run_timeout - reap_reserve` (the
            // internal deadline that leaves the group-kill+reap a reserve),
            // so the message reports that ACTUAL cutoff, not the nominal
            // `run_timeout` — the run never reached `run_timeout` when this
            // fires (contract 128 R9 F6).
            let effective =
                run_timeout.saturating_sub(shadow_core::builtin::reap_reserve(run_timeout));
            return Err(Error::Exec(format!(
                "sandbox run exceeded {effective:?} deadline"
            )));
        }
        group_guard.as_mut().map(ProcessGroupGuard::disarm);
        Ok(ExecOutcome {
            exit_code: collected.exit_code,
            output: collected.output,
        })
    }
}

/// Kills a child process group on drop (RAII, contract 126): the group id
/// equals the child pid because the child was spawned with
/// `process_group(0)`, so `kill(-pgid)` terminates the child and every
/// descendant it spawned. The guard is armed across the whole run and only
/// disarmed on a natural end — the same discipline as `local_shell`'s
/// guard (contract 043) applied to the sandbox path.
#[cfg(unix)]
struct ProcessGroupGuard {
    pgid: u32,
    armed: bool,
}

#[cfg(unix)]
impl ProcessGroupGuard {
    fn new(pgid: u32) -> Self {
        Self { pgid, armed: true }
    }

    /// Marks the group as fully reaped on the natural-exit path.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

#[cfg(unix)]
impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if self.armed {
            // Best-effort group kill (contract 128 R9 F8): the single source
            // calls `libc::kill` directly — no `kill` subprocess, so this can
            // run from `Drop` on the async executor, and the syscall has no
            // `kill -9 -- -pgid` option-parsing ambiguity.
            shadow_protocol::process::kill_process_group_tree(self.pgid);
        }
    }
}

/// Windows: no POSIX process groups; the direct child's `kill_on_drop` is
/// the only kill mechanism, so the guard is a no-op that keeps the run
/// path uniform. No constructor exists: the run path never builds one on
/// Windows (the `Option` stays `None`), and a missing constructor keeps
/// `dead_code` quiet on Windows targets (contract 126 R8). `disarm` stays
/// because the natural-end path calls it unconditionally through the
/// shared `Option`-shaped run code.
#[cfg(not(unix))]
#[expect(
    clippy::unused_self,
    reason = "the unix face reads self to kill the group; the receiver is kept so the shared call site is identical on both platforms"
)]
impl ProcessGroupGuard {
    fn disarm(&mut self) {}
}

#[cfg(not(unix))]
struct ProcessGroupGuard;

/// SB-11 (batch 4c2, third-party review): a mount path that cannot
/// represent as UTF-8 would be silently rewritten into U+FFFD by
/// [`render`] — the jail mounting a DIFFERENT path while claiming the
/// configured one. Every mount input (config at init, per-call extras)
/// passes this gate, so `render`'s lossy conversion is unreachable for
/// validated input.
#[cfg(unix)]
fn validate_mount_path_utf8(path: &Path) -> Result<(), Error> {
    if std::str::from_utf8(path.as_os_str().as_bytes()).is_ok() {
        Ok(())
    } else {
        Err(Error::Init(format!(
            "sandbox mount path is not valid UTF-8: {}",
            path.display()
        )))
    }
}

#[cfg(not(unix))]
fn validate_mount_path_utf8(path: &Path) -> Result<(), Error> {
    if path.to_str().is_some() {
        Ok(())
    } else {
        Err(Error::Init(format!(
            "sandbox mount path is not valid UTF-8: {}",
            path.display()
        )))
    }
}

fn render(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// True when `bwrap` runs on this host.
async fn bwrap_available() -> bool {
    Command::new("bwrap")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

/// True when a container runtime is present (podman preferred, docker
/// fallback). Returns the found runtime's binary name through `found` so
/// later command construction uses the same runtime the probe selected.
async fn detect_container_runtime() -> Option<&'static str> {
    for runtime in ["podman", "docker"] {
        if Command::new(runtime)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|s| s.success())
        {
            return Some(runtime);
        }
    }
    None
}

// (review SB-2 batch 4a: the sandbox-side `no_approve` field + bool-form
// `apply_no_approve` duplicate were retired — the approval override has ONE
// source in shadow-execpolicy::apply_no_approve over the typed verdict
// (model.rs), and the sandbox copy had zero production consumers.)
/// [`shadow_core::toolkit::SandboxGate`] adapter over an initialized
/// [`Sandbox`], so the core tool layer executes through the sandbox
/// boundary without depending on this crate's concrete types.
#[derive(Debug, Clone)]
pub struct CoreSandboxGate {
    sandbox: Sandbox,
    /// The session's additional working directories (contract 232): the
    /// `/add-dir` apply face extends the boundary at runtime — the roots
    /// join `check_path`'s admission set and every execution's writable
    /// mounts. The gate holds a CLONE of the assembly's shared
    /// [`shadow_core::toolkit::AdditionalDirsSlot`] (2026-10-03 review F-8:
    /// the single source for the set — the previous own-`RwLock` copy made
    /// every join a paired double-write whose halves could silently drift).
    /// The frozen `SandboxConfig` is untouched: the boot mounts keep their
    /// construction-time shape.
    additional: shadow_core::toolkit::AdditionalDirsSlot,
}

impl CoreSandboxGate {
    /// Wraps an initialized sandbox with the assembly's additional-dirs
    /// slot — the SAME slot the session's `ToolContext` holds, so a slot
    /// join is visible to the boundary without a second write face.
    #[must_use]
    pub fn new(sandbox: Sandbox, additional: shadow_core::toolkit::AdditionalDirsSlot) -> Self {
        Self {
            sandbox,
            additional,
        }
    }

    /// The additional root set snapshot (the lock-recovery discipline of
    /// the slot family; `check_path` borrows through the slot's `read`
    /// instead — the exec face needs the owned vec for the async move).
    fn additional_roots(&self) -> Vec<PathBuf> {
        self.additional.get()
    }
}

impl shadow_core::toolkit::SandboxGate for CoreSandboxGate {
    fn exec(
        &self,
        command: &str,
        cwd: &Path,
        timeout: Duration,
    ) -> futures::future::BoxFuture<'_, Result<shadow_core::toolkit::SandboxedOutput, String>> {
        // The gate receives a shell command string; the sandbox runs argv,
        // so route it through `sh -c` inside the boundary. The command AND
        // the working directory are owned before the future so nothing
        // outlives the borrow (contract 128 R9 F2: the sandboxed run must
        // honour the caller's cwd — a relative path resolves against the
        // tool context, not the process launch cwd). The run deadline is
        // the caller's injected timeout, not a fixed sandbox constant, so
        // the bash tool's configured deadline is honoured on the sandbox
        // path too (contract 127 R8 gate wiring).
        // SB-6 (2026-10-04 third-party review): the no-mounts face
        // delegates to `exec_with_mounts` instead of `run_with_timeout` —
        // the mount-joining face is where the contract-232 additional
        // roots are appended, so an `exec` call must ride the same join or
        // the added directories would be invisible to plain bash
        // execution while `check_path` admits them (an admitted-but-
        // unreachable split).
        self.exec_with_mounts(command, cwd, timeout, &[], &[])
    }

    fn exec_with_mounts(
        &self,
        command: &str,
        cwd: &Path,
        timeout: Duration,
        extra_writable: &[PathBuf],
        extra_readonly: &[PathBuf],
    ) -> futures::future::BoxFuture<'_, Result<shadow_core::toolkit::SandboxedOutput, String>> {
        // Same routing and ownership discipline as `exec` above: the
        // command AND every borrowed list are owned before the future so
        // nothing outlives the borrow; the mounts ride into
        // `Sandbox::exec_with_mounts` (contract 032 exec-mount injection).
        // Contract 232: the additional root set rides EVERY execution as
        // writable mounts, concatenated after the caller's own declared
        // mounts — a caller's declaration is never dropped or narrowed
        // (the 032 discipline the memory-store wrapper pins). A root that
        // no longer exists on disk is SKIPPED (2026-10-03 review F-5):
        // `--bind` with a missing source fails every launch outright, and
        // the join gate is the only place that validated existence — a
        // root deleted mid-session (tmp cleaners, unmounted volumes) must
        // degrade to "not mounted", never take the whole tool domain down.
        let argv: Vec<String> = vec!["sh".to_owned(), "-c".to_owned(), command.to_owned()];
        let owned_cwd = cwd.to_owned();
        let mut owned_writable = extra_writable.to_vec();
        owned_writable.extend(
            self.additional_roots()
                .into_iter()
                .filter(|root| root.is_dir()),
        );
        let owned_readonly = extra_readonly.to_vec();
        Box::pin(async move {
            let outcome = self
                .sandbox
                .exec_with_mounts(&argv, timeout, &owned_cwd, &owned_writable, &owned_readonly)
                .await
                .map_err(|e| e.to_string())?;
            Ok(shadow_core::toolkit::SandboxedOutput {
                output: outcome.output,
                success: outcome.exit_code == Some(0),
            })
        })
    }

    fn check_path(&self, path: &Path) -> Result<(), String> {
        // Contract 232: the additional roots join the admission set — the
        // boot mounts are consulted first (their verdict is authoritative
        // for them), an escape then checks the additional set lexically,
        // and only a miss on BOTH is a boundary violation. The
        // `LocalDirect` pass-through face is untouched: the gate's inner
        // `Ok` short-circuits before the additional set is ever read (the
        // 权限域扩张 stance — added directories never CREATE a wall). The
        // containment predicate is shadow-protocol's single source
        // (2026-10-03 review F-14) and the set is borrowed under the read
        // lock, not cloned per call (F-19 — this runs on every file-tool
        // call).
        match self.sandbox.check_path(path) {
            Ok(()) => Ok(()),
            Err(boundary) => {
                let admitted = self
                    .additional
                    .read(|roots| roots.iter().any(|root| path_within(path, root)));
                if admitted {
                    Ok(())
                } else {
                    Err(boundary.to_string())
                }
            }
        }
    }
}
