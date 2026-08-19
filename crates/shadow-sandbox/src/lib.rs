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

use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::timeout;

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
            image: None,
            no_approve: bool::default(),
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
}

/// Process-level deadline for one sandboxed run (contract 122): a jailed
/// command that neither exits nor fills the output cap is killed here, so
/// `Sandbox::run` can never hang forever. Aligned with the tool-context
/// timeout semantics (`ToolContext::timeout`, 30s default).
pub const SANDBOX_RUN_TIMEOUT: Duration = Duration::from_secs(30);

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
            Mode::LocalDirect => Ok(Self {
                config,
                runtime: None,
            }),
            Mode::Bubblewrap => {
                for path in config.writable.iter().chain(config.readonly.iter()) {
                    if !path.is_absolute() {
                        return Err(Error::Init(format!(
                            "sandbox mount paths must be absolute: {}",
                            path.display()
                        )));
                    }
                }
                if !bwrap_available().await {
                    return Err(Error::Init(
                        "bubblewrap (bwrap) is not installed on this host".to_owned(),
                    ));
                }
                Ok(Self {
                    config,
                    runtime: None,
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
                let Some(runtime) = detect_container_runtime().await else {
                    return Err(Error::Init(
                        "no container runtime (podman/docker) found on this host".to_owned(),
                    ));
                };
                Ok(Self {
                    config,
                    runtime: Some(runtime),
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
            Mode::Container => {
                let mut cmd = vec![
                    self.runtime.unwrap_or("podman").to_owned(),
                    "run".to_owned(),
                    "--rm".to_owned(),
                    "--network=none".to_owned(),
                ];
                for path in &self.config.writable {
                    let target = render(path);
                    cmd.push("--volume".to_owned());
                    cmd.push(format!("{target}:{target}:Z"));
                }
                for path in &self.config.readonly {
                    let target = render(path);
                    cmd.push("--volume".to_owned());
                    cmd.push(format!("{target}:{target}:ro"));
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
    /// # Errors
    ///
    /// Returns [`Error::Boundary`] when the path escapes the sandbox in an
    /// isolated mode (`sandbox_boundary` stance).
    pub fn check_path(&self, path: &Path) -> Result<(), Error> {
        if !self.is_isolated() {
            return Ok(());
        }
        let normalized = lexically_normalize(path);
        let inside = self
            .config
            .writable
            .iter()
            .chain(self.config.readonly.iter())
            .any(|root| normalized.starts_with(lexically_normalize(root).as_path()));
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
    /// Output collection goes through the workspace-canonical capped
    /// collector (`shadow_core::tooling::collect_child_output`, contract
    /// 122): the byte cap bites DURING collection — a jailed command that
    /// streams forever (`yes`) is killed at the cap instead of buffering
    /// without bound. A process-level deadline bounds the whole run; past
    /// it the child is killed and the run reports a timeout error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Exec`] when the launch fails, the command cannot
    /// be spawned, or the run exceeds [`SANDBOX_RUN_TIMEOUT`]; boundary
    /// violations surface via [`Self::check_path`] before the call.
    pub async fn run(&self, argv: &[String]) -> Result<ExecOutcome, Error> {
        let mut wrapped = self.wrap_command(&argv[0]);
        wrapped.extend(argv[1..].iter().cloned());
        let mut builder = Command::new(&wrapped[0]);
        builder.args(&wrapped[1..]);
        let mut child = shadow_core::tooling::spawn_child_capped(&mut builder)
            .map_err(|e| Error::Exec(e.to_string()))?;
        let collect = Box::pin(timeout(
            SANDBOX_RUN_TIMEOUT,
            shadow_core::tooling::collect_child_output(&mut child),
        ));
        let Ok(collected) = collect.await else {
            // Deadline hit: the collector future is dropped (its kill did
            // not run), so kill here before reporting the timeout.
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(Error::Exec(format!(
                "sandbox run exceeded {SANDBOX_RUN_TIMEOUT:?} deadline"
            )));
        };
        Ok(ExecOutcome {
            exit_code: collected.exit_code,
            output: collected.output,
        })
    }
}

fn render(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Lexically normalizes a path by removing `.` and collapsing `..` segments
/// without touching the filesystem (the target may not exist yet, so
/// `canonicalize` is unavailable). A `..` that would pop past the root is
/// dropped. Used by [`Sandbox::check_path`] so a raw `starts_with` comparison
/// cannot be bypassed with a `sub/../../etc/shadow` escape (contract 043).
#[must_use]
fn lexically_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                // Never pop past the filesystem root or an empty path.
                if out.file_name().is_some() {
                    out.pop();
                }
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
#[test]
fn test_lexically_normalize_rejects_escape() {
    let root = Path::new("/workspace");
    // A parent traversal that still "starts with" the root on raw components.
    let escape = lexically_normalize(&root.join("../../etc/shadow"));
    assert!(
        !escape.starts_with(root),
        "normalized escape {escape:?} must not stay inside {root:?}"
    );
    // A within-root traversal is preserved inside the boundary.
    let inside = lexically_normalize(&root.join("sub/../file.txt"));
    assert_eq!(inside, root.join("file.txt"));
    // A path that never escapes stays inside.
    let ok = lexically_normalize(&root.join("src/main.rs"));
    assert!(ok.starts_with(root));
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

/// [`shadow_core::tools::SandboxGate`] adapter over an initialized
/// [`Sandbox`], so the core tool layer executes through the sandbox
/// boundary without depending on this crate's concrete types.
#[derive(Debug, Clone)]
pub struct CoreSandboxGate {
    sandbox: Sandbox,
}

impl CoreSandboxGate {
    /// Wraps an initialized sandbox.
    #[must_use]
    pub fn new(sandbox: Sandbox) -> Self {
        Self { sandbox }
    }
}

impl shadow_core::tools::SandboxGate for CoreSandboxGate {
    fn exec(
        &self,
        command: &str,
        _cwd: &Path,
    ) -> futures::future::BoxFuture<'_, Result<shadow_core::tools::SandboxedOutput, String>> {
        // The gate receives a shell command string; the sandbox runs argv,
        // so route it through `sh -c` inside the boundary. The command is
        // owned before the future so nothing outlives the borrow.
        let argv: Vec<String> = vec!["sh".to_owned(), "-c".to_owned(), command.to_owned()];
        Box::pin(async move {
            let outcome = self.sandbox.run(&argv).await.map_err(|e| e.to_string())?;
            Ok(shadow_core::tools::SandboxedOutput {
                output: outcome.output,
                success: outcome.exit_code == Some(0),
            })
        })
    }

    fn check_path(&self, path: &Path) -> Result<(), String> {
        self.sandbox.check_path(path).map_err(|e| e.to_string())
    }
}
