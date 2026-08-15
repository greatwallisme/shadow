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

use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde::{Deserialize, Serialize};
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
    /// `--approve`/`--no-approve` one-shot trust override: when true, every
    /// operation that would require approval is intercepted instead.
    pub no_approve: bool,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            mode: Mode::LocalDirect,
            writable: Vec::new(),
            readonly: Vec::new(),
            no_approve: bool::default(),
        }
    }
}

/// A prepared sandbox: either a local-direct passthrough or an initialized
/// isolation environment.
#[derive(Debug, Clone)]
pub struct Sandbox {
    config: SandboxConfig,
}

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
    /// Creates a sandbox in the configured mode.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Init`] when the configured isolation backend is
    /// unavailable (e.g. `bwrap` not on PATH): the caller must surface
    /// this explicitly, never downgrade to [`Mode::LocalDirect`].
    pub async fn init(config: SandboxConfig) -> Result<Self, Error> {
        match config.mode {
            Mode::LocalDirect => Ok(Self { config }),
            Mode::Bubblewrap => {
                if !bwrap_available().await {
                    return Err(Error::Init(
                        "bubblewrap (bwrap) is not installed on this host".to_owned(),
                    ));
                }
                Ok(Self { config })
            }
            Mode::Container => {
                if !container_runtime_available().await {
                    return Err(Error::Init(
                        "no container runtime (podman/docker) found on this host".to_owned(),
                    ));
                }
                Ok(Self { config })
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
    /// flags; container routes it through the runtime.
    #[must_use]
    pub fn wrap_command(&self, argv0: &str) -> Vec<String> {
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
                    "--tmpfs".to_owned(),
                    "/tmp".to_owned(),
                ];
                for path in &self.config.writable {
                    cmd.push("--bind".to_owned());
                    cmd.push(render(path));
                    cmd.push(render(path));
                }
                for path in &self.config.readonly {
                    cmd.push("--ro-bind".to_owned());
                    cmd.push(render(path));
                    cmd.push(render(path));
                }
                cmd.push(argv0.to_owned());
                cmd
            }
            Mode::Container => vec![
                "podman".to_owned(),
                "run".to_owned(),
                "--rm".to_owned(),
                "--network=none".to_owned(),
                argv0.to_owned(),
            ],
        }
    }

    /// Resolves a path a tool wants to touch against the sandbox boundary.
    ///
    /// Outside-paths are rejected only in isolated modes: in `local_direct`
    /// the sandbox imposes no boundary (performance-first default).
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
            .any(|root| path.starts_with(root));
        if inside {
            Ok(())
        } else {
            Err(Error::Boundary(format!(
                "path {} is outside the sandbox mounts",
                path.display()
            )))
        }
    }

    /// Runs a command inside the sandbox.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Exec`] when the launch fails or the command cannot
    /// be spawned; boundary violations surface via [`Self::check_path`]
    /// before the call.
    pub async fn run(&self, argv: &[String]) -> Result<ExecOutcome, Error> {
        let mut wrapped = self.wrap_command(&argv[0]);
        wrapped.extend(argv[1..].iter().cloned());
        let output = Command::new(&wrapped[0])
            .args(&wrapped[1..])
            .stdin(Stdio::null())
            .output()
            .await
            .map_err(|e| Error::Exec(e.to_string()))?;
        Ok(ExecOutcome {
            exit_code: output.status.code(),
            output: String::from_utf8_lossy(&output.stdout).into_owned(),
        })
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
/// fallback).
async fn container_runtime_available() -> bool {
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
            return true;
        }
    }
    false
}

/// Applies the `--no-approve` override to a permission-mode decision.
///
/// Under `--no-approve`, operations that would require approval are
/// intercepted (denied) instead of prompted: the flag forces the
/// no-approval mode for the whole session.
#[must_use]
pub fn apply_no_approve(ask_decision: bool, no_approve: bool) -> bool {
    if no_approve && ask_decision {
        // Would-ask operations are intercepted, never auto-approved.
        return false;
    }
    ask_decision
}
