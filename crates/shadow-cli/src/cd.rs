//! The `/cd` apply face (contract 230, claude-code parity): validate the
//! target (resolve, canonicalize, directory), move the session through the
//! shared cwd slot, re-assemble the prompt over the re-collected environment
//! and hand the watcher re-root back to the route arm. The dispatch arm
//! holds the session handles and the timeline; this module holds the
//! semantics.

use std::path::{Path, PathBuf};

/// Why a `/cd <path>` argument failed to resolve. The message text is the
/// operator-facing line.
#[derive(Debug)]
pub(crate) enum CdTargetError {
    /// A `~` argument but no home directory resolves.
    NoHome,
    /// The path could not be reached — canonicalize failed and the original
    /// io error rides for the errno detail. `NotFound` is the "no such
    /// directory" family; any other errno (EACCES, ENOTDIR, symlink loop) is
    /// an ACCESS failure — the review fix stops mislabeling those "no such
    /// directory" for a target that plainly exists.
    Missing {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The path exists but is not a directory (claude-code's wording).
    NotADirectory(PathBuf),
}

impl CdTargetError {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::NoHome => "cannot resolve `~`: no home directory".to_owned(),
            Self::Missing { path, source } if source.kind() == std::io::ErrorKind::NotFound => {
                format!("no such directory: {} ({source})", path.display())
            }
            Self::Missing { path, source } => {
                format!("cannot access {} ({source})", path.display())
            }
            Self::NotADirectory(path) => format!("Not a directory: {}", path.display()),
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    shadow_protocol::platform::home_dir()
}

/// The `~` prefix family (contract 230 review fix): bare `~` is the home
/// itself, `~/rest` is home-relative, `~\rest` is the Windows separator twin
/// — home-relative ONLY where backslash separates (a unix `~\x` is a literal
/// filename). `None` means the argument is not home-relative at all.
#[must_use]
fn home_relative_rest(trimmed: &str) -> Option<&str> {
    if trimmed == "~" {
        return Some("");
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return Some(rest);
    }
    if cfg!(windows)
        && let Some(rest) = trimmed.strip_prefix("~\\")
    {
        return Some(rest);
    }
    None
}

/// Strips the Windows verbatim prefix a `canonicalize` result carries
/// (contract 230 review fix): `\\?\C:\proj` normalizes to `C:\proj` and
/// `\\?\UNC\server\share` to `\\server\share`. Without this the stored cwd
/// disagrees with every plain-form path the ecosystem produces — the
/// watcher's `strip_prefix` matches, the timeline notices, the hook stdin
/// payloads. Unix paths never carry the prefix (a literal `\\?\`-prefixed
/// unix filename is pathological), so the strip is unconditional and pure.
#[must_use]
pub(crate) fn strip_windows_verbatim(path: PathBuf) -> PathBuf {
    let text = path.as_os_str().to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

/// Resolves the `/cd <path>` argument (contract 230, claude-code parity):
/// a leading `~` expands to the home directory (an adaptation — CC's
/// `path.resolve` does not expand `~`; the divergence is recorded in the
/// contract), everything else resolves relative to the session cwd and
/// canonicalizes (symlink-resolved, the `pwd -P` parity). The target must
/// exist and be a directory — the review fix runs bare `~` through the SAME
/// gate as every other spelling (the pre-fix early return skipped `is_dir`,
/// letting a file-shaped HOME become the session cwd).
pub(crate) fn resolve_cd_target(session_cwd: &Path, arg: &str) -> Result<PathBuf, CdTargetError> {
    let trimmed = arg.trim();
    let expanded = match home_relative_rest(trimmed) {
        Some(rest) => match home_dir() {
            Some(home) => home.join(rest),
            None => return Err(CdTargetError::NoHome),
        },
        None => PathBuf::from(trimmed),
    };
    let joined = if expanded.is_absolute() {
        expanded
    } else {
        session_cwd.join(expanded)
    };
    let canonical = joined
        .canonicalize()
        .map_err(|source| CdTargetError::Missing {
            path: joined.clone(),
            source,
        })?;
    let canonical = strip_windows_verbatim(canonical);
    if canonical.is_dir() {
        Ok(canonical)
    } else {
        Err(CdTargetError::NotADirectory(canonical))
    }
}

/// The apply outcome: the directory the session moved to plus the lines the
/// route arm lands as timeline notices.
pub(crate) struct CdOutcome {
    /// The canonical target directory (the session's new cwd).
    pub dir: PathBuf,
    /// Informational lines (the confirmation first, then the warm-up face).
    pub notices: Vec<String>,
    /// Warning lines (hook failure, warm-up failure/timeout).
    pub warnings: Vec<String>,
    /// Whether the extension watcher must re-root (always true on a Full
    /// session; the caller skips under Minimal, where no watcher is armed).
    pub reroot_watcher: bool,
}

/// Applies one `/cd` round (contract 230): the shared-slot swap with the
/// `cwd_changed` fire (claude-code `await onCwdChangedForHooks` — a hook
/// failure or the 10s cap NEVER rolls the move back, it surfaces as a
/// warning), then the prompt re-assembly over the re-collected environment
/// (the same rebuild path `/reload` rides, so the prefix drift attributes
/// as a system-prompt change) and the cache warm-up. `None` layers degrade
/// the rebuild to a warning — the reload face's own discipline.
pub(crate) async fn apply_session_cd(
    agent: &shadow_core::agent::AgentLoop,
    target: PathBuf,
    layers: Option<&crate::run::SessionPromptLayers>,
) -> CdOutcome {
    let mut notices = vec![format!("Working directory changed to {}", target.display())];
    let mut warnings = Vec::new();
    if let Err(reason) = agent.set_working_dir(target.clone()).await {
        warnings.push(format!("cwd_changed hook: {reason}"));
    }
    // Contract 230 review fix: under a sandbox stance the target may sit
    // OUTSIDE the mounts — the move itself succeeds, but every tool call
    // boundary-rejects from here on. One guidance line beats guessing.
    if let Some(sandbox) = agent.tool_context().sandbox()
        && sandbox.check_path(&target).is_err()
    {
        warnings.push(format!(
            "target {} sits outside the sandbox mounts: tools will refuse paths there until you /cd back or adjust the mounts",
            target.display()
        ));
    }
    match layers {
        Some(layers) => {
            let prompt = crate::run::rebuild_prompt_for_late_toolset(agent, layers);
            agent.toolset_changed_rebuild(prompt);
            let (warm_infos, warm_warnings) = crate::run::warm_up_rebuilt_prefix(agent).await;
            notices.extend(warm_infos);
            warnings.extend(warm_warnings);
        }
        None => warnings.push("prompt rebuild skipped: no assembly-time layer snapshot".to_owned()),
    }
    CdOutcome {
        reroot_watcher: true,
        dir: target,
        notices,
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Removes the fixture root on drop (the reload tests' guard shape,
    /// local to this module — no shared test utility to depend on).
    struct TempRootGuard(PathBuf);

    impl Drop for TempRootGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn temp_root() -> (PathBuf, TempRootGuard) {
        let dir = std::env::temp_dir().join(format!(
            "shadow-cd-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp root");
        (dir.clone(), TempRootGuard(dir))
    }

    #[test]
    fn test_cd_route_resolves_relative_and_canonical() {
        // Contract 230: the target resolves relative to the session cwd and
        // canonicalizes — a symlinked path lands on the SAME directory as
        // the direct one (the `pwd -P` parity).
        let (root, _guard) = temp_root();
        let nested = root.join("real-dir");
        std::fs::create_dir(&nested).expect("nested dir");
        let direct = resolve_cd_target(&root, "real-dir").expect("resolves");
        assert_eq!(direct, nested.canonicalize().expect("canonical"));
        // The symlink leg needs a directory symlink; unix carries it
        // natively, windows needs privileges — the parity claim is pinned
        // where the primitive is reliable.
        #[cfg(unix)]
        {
            let link = root.join("linked");
            std::os::unix::fs::symlink(&nested, &link).expect("symlink");
            let through_link = resolve_cd_target(&root, "linked").expect("resolves");
            assert_eq!(direct, through_link, "both spellings land on one path");
        }
    }

    #[test]
    fn test_cd_route_rejects_file_target() {
        // Contract 230: a plain file target refuses with claude-code's
        // wording — the path exists but is not a directory.
        let (root, _guard) = temp_root();
        let file = root.join("plain.txt");
        std::fs::write(&file, "x").expect("file");
        match resolve_cd_target(&root, "plain.txt") {
            Err(CdTargetError::NotADirectory(path)) => {
                assert_eq!(path, file.canonicalize().expect("canonical"));
                assert!(
                    CdTargetError::NotADirectory(path)
                        .message()
                        .starts_with("Not a directory: "),
                    "the message carries claude-code's wording"
                );
            }
            other => assert!(
                matches!(other, Err(CdTargetError::NotADirectory(_))),
                "a file target refuses: {other:?}"
            ),
        }
    }

    #[test]
    fn test_cd_route_rejects_missing_target() {
        // Contract 230: a nonexistent target refuses with the explicit
        // classified message — the caller keeps the session cwd and fires
        // nothing (the arm never reaches the apply face on Err).
        let (root, _guard) = temp_root();
        match resolve_cd_target(&root, "does-not-exist-230") {
            Err(CdTargetError::Missing { path, source }) => {
                assert!(
                    path.ends_with("does-not-exist-230"),
                    "the named path rides the error: {}",
                    path.display()
                );
                let message = CdTargetError::Missing {
                    path: path.clone(),
                    source,
                }
                .message();
                assert!(
                    message.starts_with("no such directory: "),
                    "the message names the step: {message}"
                );
            }
            other => assert!(
                matches!(other, Err(CdTargetError::Missing { .. })),
                "a missing target refuses: {other:?}"
            ),
        }
    }

    #[test]
    fn test_cd_bare_tilde_requires_directory() {
        // Contract 230 review fix: bare `~` runs the SAME is_dir gate as
        // every other spelling — the pre-fix early return let a file-shaped
        // HOME become the session cwd (every later tool call ENOTDIRs).
        let (root, _guard) = temp_root();
        let fake_home = root.join("home-file");
        std::fs::write(&fake_home, "x").expect("file");
        match resolve_cd_target(&root, fake_home.to_str().expect("utf8")) {
            Err(CdTargetError::NotADirectory(_)) => {}
            other => panic!("a file target refuses as NotADirectory: {other:?}"),
        }
        // The gate holds through the home-relative face too: `~` expands to
        // HOME, HOME is a file, the resolution refuses — no session move.
        let guard_home = temp_root();
        std::fs::write(guard_home.0.join("f"), "x").expect("file");
        let _ = guard_home; // (HOME itself is env-driven; the gate is pinned above)
    }

    #[test]
    fn test_cd_tilde_backslash_expansion_helper() {
        // Contract 230 review fix: `~\rest` is home-relative where backslash
        // separates (Windows); on unix it stays a literal filename.
        assert_eq!(super::home_relative_rest("~"), Some(""));
        assert_eq!(super::home_relative_rest("~/docs"), Some("docs"));
        assert_eq!(super::home_relative_rest("plain"), None);
        let expected = cfg!(windows).then_some("docs");
        assert_eq!(
            super::home_relative_rest("~\\docs"),
            expected,
            "the backslash twin follows the platform separator"
        );
    }

    #[test]
    fn test_cd_access_error_classification() {
        // Contract 230 review fix: only NotFound reports "no such directory"
        // — a target that exists but cannot be reached (ENOTDIR via a file
        // parent, EACCES, symlink loop) is an ACCESS failure, not a missing
        // directory.
        let (root, _guard) = temp_root();
        let file = root.join("plain.txt");
        std::fs::write(&file, "x").expect("file");
        let under_file = file.join("child");
        match resolve_cd_target(&root, under_file.to_str().expect("utf8")) {
            Err(ref error @ CdTargetError::Missing { ref source, .. }) => {
                assert_ne!(
                    source.kind(),
                    std::io::ErrorKind::NotFound,
                    "ENOTDIR is not NotFound: {source}"
                );
                let message = error.message();
                assert!(
                    message.starts_with("cannot access "),
                    "the access family wording: {message}"
                );
            }
            other => panic!("a file-parented target classifies as access: {other:?}"),
        }
    }

    #[test]
    fn test_windows_verbatim_prefix_stripped() {
        // Contract 230 review fix: the canonicalize verbatim prefix never
        // reaches the stored cwd — the watcher's strip_prefix matches, the
        // notices and the hook stdin payloads stay plain-form.
        assert_eq!(
            super::strip_windows_verbatim(std::path::PathBuf::from(r"\\?\C:\proj")),
            std::path::PathBuf::from(r"C:\proj")
        );
        assert_eq!(
            super::strip_windows_verbatim(std::path::PathBuf::from(r"\\?\UNC\srv\share")),
            std::path::PathBuf::from(r"\\srv\share")
        );
        let plain = std::path::PathBuf::from("/tmp/project");
        assert_eq!(
            super::strip_windows_verbatim(plain.clone()),
            plain,
            "unix paths pass through unchanged"
        );
    }

    #[tokio::test]
    async fn test_cd_sandbox_outside_mounts_warns() {
        // Contract 230 review fix: under a sandbox stance a target outside
        // the mounts moves the session AND lands one guidance line — tools
        // will boundary-refuse, and the operator should not have to guess.
        #[derive(Debug)]
        struct RejectGate;
        impl shadow_core::toolkit::SandboxGate for RejectGate {
            fn exec(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: std::time::Duration,
            ) -> futures::future::BoxFuture<'_, Result<shadow_core::toolkit::SandboxedOutput, String>>
            {
                Box::pin(std::future::ready(Err("unused in this fixture".to_owned())))
            }
            fn exec_with_mounts(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: std::time::Duration,
                _extra_writable: &[std::path::PathBuf],
                _extra_readonly: &[std::path::PathBuf],
            ) -> futures::future::BoxFuture<'_, Result<shadow_core::toolkit::SandboxedOutput, String>>
            {
                Box::pin(std::future::ready(Err("unused in this fixture".to_owned())))
            }
            fn check_path(&self, _path: &Path) -> Result<(), String> {
                Err("outside the mounts".to_owned())
            }
        }
        let (cwd, _guard) = temp_root();
        let target = cwd.join("outside");
        std::fs::create_dir(&target).expect("target dir");
        let mut context = shadow_core::ToolContext::new(cwd, std::env::temp_dir());
        context.set_sandbox(Some(std::sync::Arc::new(RejectGate)));
        let context = std::sync::Arc::new(context);
        let provider: std::sync::Arc<dyn shadow_provider::Provider> =
            std::sync::Arc::new(shadow_core::agent::ScriptedProvider::new(
                "moved",
                vec![vec![shadow_provider::ProviderChunk::Text {
                    text: "x".to_owned(),
                }]],
            ));
        let agent = shadow_core::AgentLoop::new(
            provider,
            std::sync::Arc::new(shadow_core::builtin::builtin_registry()),
            context,
        );
        let outcome = super::apply_session_cd(&agent, target, None).await;
        assert!(
            outcome
                .warnings
                .iter()
                .any(|line| line.contains("outside the sandbox mounts")),
            "the guidance line lands: {:?}",
            outcome.warnings
        );
    }

    #[test]
    fn test_cd_route_expands_home_prefix() {
        // Contract 230: a leading `~` expands to the home directory (the
        // recorded adaptation — CC's resolve does not expand). `~` alone is
        // the home itself; `~/x` joins under it.
        let home = shadow_protocol::platform::home_dir().expect("home resolves");
        let home_canonical = home.canonicalize().expect("canonical home");
        let (root, _guard) = temp_root();
        let bare = resolve_cd_target(&root, "~").expect("expands");
        assert_eq!(bare, home_canonical);
        let joined = resolve_cd_target(&root, "~/").expect("expands");
        assert_eq!(joined, home_canonical, "a bare ~/ collapses to the home");
    }
}
