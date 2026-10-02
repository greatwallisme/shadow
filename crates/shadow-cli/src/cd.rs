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
    /// The path does not exist (or is unreadable) — canonicalize failed;
    /// the original io error rides for the errno detail.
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
            Self::Missing { path, source } => {
                format!("no such directory: {} ({source})", path.display())
            }
            Self::NotADirectory(path) => format!("Not a directory: {}", path.display()),
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    shadow_protocol::platform::home_dir()
}

/// Resolves the `/cd <path>` argument (contract 230, claude-code parity):
/// a leading `~` expands to the home directory (an adaptation — CC's
/// `path.resolve` does not expand `~`; the divergence is recorded in the
/// contract), everything else resolves relative to the session cwd and
/// canonicalizes (symlink-resolved, the `pwd -P` parity). The target must
/// exist and be a directory.
pub(crate) fn resolve_cd_target(session_cwd: &Path, arg: &str) -> Result<PathBuf, CdTargetError> {
    let trimmed = arg.trim();
    let expanded = match trimmed {
        "~" => {
            return home_dir().ok_or(CdTargetError::NoHome).and_then(|home| {
                home.canonicalize()
                    .map_err(|source| CdTargetError::Missing {
                        path: home.clone(),
                        source,
                    })
            });
        }
        rest if rest.starts_with("~/") => match home_dir() {
            Some(home) => home.join(&rest[2..]),
            None => return Err(CdTargetError::NoHome),
        },
        _ => PathBuf::from(trimmed),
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
