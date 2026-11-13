//! The debug root: `<project>/.shadow/debug/`.
//!
//! Every runtime artifact this process produces about itself — the event log,
//! metrics, incident bundles and tracing files — lives under one directory that
//! belongs to the project it describes.
//!
//! A user-level root (`~/.shadow/diagnostics/`) was wrong for two measured
//! reasons: two projects running at once interleaved their metrics into one
//! shared home, and a project's forensics were stored somewhere the project
//! could not be shipped with.
//!
//! The project directory is not always writable (a read-only mount, a CI cache
//! directory). That case must NOT silently redirect to the user's home and must
//! NOT fail the session: [`probe`] reports it, the caller prints one notice, and
//! the process runs with artifacts disabled.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;

use crate::EVENTS_FILE;
use crate::{DEBUG_DIR_RELATIVE, DEBUG_SUBDIRS};

/// The resolved debug root plus its write state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugRoot {
    /// The absolute directory every artifact lands under.
    pub path: PathBuf,
    /// False when the directory cannot be created, written, or made private:
    /// the process keeps running with artifacts disabled and says why once.
    pub writable: bool,
    /// Why artifacts are disabled, when [`Self::writable`] is false. `None`
    /// for a healthy root. The operator-facing line names this verbatim so a
    /// permission problem is not reported as "not writable" when the directory
    /// IS writable but could not be made private.
    pub disable_reason: Option<String>,
}

impl DebugRoot {
    /// A healthy root at `path`.
    #[must_use]
    pub fn writable_at(path: PathBuf) -> Self {
        Self {
            path,
            writable: true,
            disable_reason: None,
        }
    }

    /// A root whose artifacts are disabled for `reason`.
    #[must_use]
    pub fn disabled_at(path: PathBuf, reason: impl Into<String>) -> Self {
        Self {
            path,
            writable: false,
            disable_reason: Some(reason.into()),
        }
    }

    /// The event log's path, when the root is writable.
    #[must_use]
    pub fn events_path(&self) -> Option<PathBuf> {
        self.writable.then(|| self.path.join(EVENTS_FILE))
    }

    /// The one line the headless faces print instead of dumping row bodies.
    ///
    /// Takes the EFFECTIVE level rather than the configured one: a process-level
    /// `--debug` can raise it, and a pointer that reported `silent` while rows
    /// were being written would be a lie.
    #[must_use]
    pub fn pointer_line(&self, level: shadow_protocol::DebugLevel) -> String {
        if self.writable {
            format!("debug: level={} -> {}", level.as_str(), self.path.display())
        } else {
            let why = self.disable_reason.as_deref().unwrap_or("not writable");
            format!(
                "debug: {} — artifacts disabled for this session ({why})",
                self.path.display()
            )
        }
    }
}

/// Resolves the debug root for a project and a configured directory.
///
/// `configured` is the `[debug] dir` value: a relative path resolves against
/// `project_root`, an absolute path is used verbatim. Reading the user's home
/// here is exactly what this function must NOT do.
#[must_use]
pub fn debug_home(project_root: &Path, configured: &Path) -> PathBuf {
    if configured.is_absolute() {
        configured.to_path_buf()
    } else {
        project_root.join(configured)
    }
}

/// The default absolute debug root for `project_root` (`<project>/.shadow/debug`).
#[must_use]
pub fn debug_root(project_root: &Path) -> PathBuf {
    project_root.join(".shadow").join(DEBUG_DIR_RELATIVE)
}

/// Whether `root` can be created and written, probing with a real file.
///
/// A permission-bit check lies on ACLs and on read-only mounts, so the probe
/// creates and removes a file. Creating the directory is itself the test when it
/// is absent.
#[must_use]
pub fn probe(root: &Path) -> bool {
    if root.is_dir() {
        let probe = root.join(".write-probe");
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&probe)
        {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    } else {
        std::fs::create_dir_all(root).is_ok()
    }
}

/// Resolves [`DebugRoot`] for a project: the configured directory, its
/// writability, and creation of the four-artifact layout.
///
/// The layout creation is part of the writability decision, NOT best effort.
/// The privacy promise is that the root is `0700`; if that cannot be
/// established (a directory owned by another user, an ACL that refuses the
/// mode change, a path component that is not a directory) then writing request
/// bodies there would expose them to whoever else can read the directory — the
/// session runs with artifacts disabled and says why.
#[must_use]
pub fn resolve(project_root: &Path, configured: &Path) -> DebugRoot {
    let path = debug_home(project_root, configured);
    if !probe(&path) {
        return DebugRoot::disabled_at(path, "not writable");
    }
    match ensure_debug_home(&path) {
        Ok(()) => DebugRoot::writable_at(path),
        Err(error) => {
            DebugRoot::disabled_at(path, format!("cannot make the root private: {error}"))
        }
    }
}

/// Whether an unwritable root has already printed its one notice.
static DEGRADE_NOTICE_EMITTED: AtomicBool = AtomicBool::new(false);

/// The one-line degradation notice, returned the FIRST time an unwritable root
/// is assembled and `None` on every later call.
///
/// The session keeps running with artifacts disabled (REQ-SHADOW-DEBUG): a
/// read-only project is a normal condition, not an error. The notice fires
/// once because a per-tick warning would be exactly the noise the debug face
/// exists to remove, and silently redirecting to the user's home is forbidden.
#[must_use]
pub fn degrade_notice(root: &DebugRoot) -> Option<String> {
    if root.writable {
        return None;
    }
    if DEGRADE_NOTICE_EMITTED.swap(true, Ordering::SeqCst) {
        return None;
    }
    Some(root.pointer_line(shadow_protocol::DebugLevel::Silent))
}

/// Creates the debug root and its subdirectories, private to the user.
///
/// # Errors
///
/// Returns the I/O error when a directory cannot be created or its mode cannot
/// be set.
pub fn ensure_debug_home(root: &Path) -> std::io::Result<()> {
    let mut dirs = vec![root.to_path_buf()];
    dirs.extend(DEBUG_SUBDIRS.iter().map(|name| root.join(name)));
    for dir in dirs {
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        set_private(&dir)?;
    }
    Ok(())
}

/// Sets `0700` on a private debug directory (unix only).
#[cfg(unix)]
fn set_private(dir: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

#[cfg(test)]
mod tests {
    use super::*;
    use shadow_protocol::DebugLevel;

    /// Creates a guarded fixture directory.
    ///
    /// The guard owns the directory so an unwinding assertion still cleans
    /// up; the helper used to return a bare `PathBuf`, leaving teardown to
    /// each test body.
    fn temp_dir(tag: &str) -> (PathBuf, shadow_testkit::TempDir) {
        let guard = shadow_testkit::TempDir::new(&format!("shadow-debug-home-{tag}"));
        (guard.path().to_path_buf(), guard)
    }

    #[test]
    fn test_debug_home_resolves_under_project_root() {
        // The root belongs to the PROJECT. Reading the user's home here would
        // reintroduce the interleaved-metrics defect the move exists to kill.
        let project = Path::new("/work/proj");
        let root = debug_home(project, Path::new(".shadow/debug"));
        assert_eq!(root, Path::new("/work/proj/.shadow/debug"));
        assert_eq!(debug_root(project), Path::new("/work/proj/.shadow/debug"));
        assert!(
            !root.starts_with(std::env::var("HOME").unwrap_or_default()),
            "the resolution must not leave the project: {}",
            root.display()
        );
    }

    #[test]
    fn test_absolute_override_is_used_verbatim() {
        let project = Path::new("/work/proj");
        assert_eq!(
            debug_home(project, Path::new("/var/tmp/shadow")),
            Path::new("/var/tmp/shadow"),
            "an absolute dir is used verbatim"
        );
    }

    #[test]
    fn test_ensure_creates_four_names_privately() {
        let (base, _guard) = temp_dir("layout");
        let root = debug_home(&base, Path::new(".shadow/debug"));
        ensure_debug_home(&root).expect("creates");
        assert!(root.is_dir(), "the root exists");
        for name in ["metrics", "incidents", "logs"] {
            assert!(root.join(name).is_dir(), "{name}/ exists");
        }
        #[cfg(unix)]
        let mode = std::fs::metadata(&root)
            .expect("metadata")
            .permissions()
            .mode();
        #[cfg(unix)]
        assert_eq!(mode & 0o777, 0o700, "the root is private: {mode:o}");
    }

    #[test]
    fn test_unwritable_root_degrades_once_without_writing() {
        // A regular file squatting on the root's path makes creation fail
        // deterministically (unlike chmod, which root ignores): the probe must
        // report the degradation, hand out no events path, and leave the
        // project untouched.
        let (base, _guard) = temp_dir("readonly");
        let root = debug_home(&base, Path::new(".shadow/debug"));
        std::fs::create_dir_all(root.parent().expect("shadow dir")).expect("parent");
        std::fs::write(&root, b"blocker").expect("file on the root path");
        let resolved = resolve(&base, Path::new(".shadow/debug"));
        assert!(!resolved.writable, "a blocked root reports not writable");
        assert!(
            resolved.events_path().is_none(),
            "no events path is handed out"
        );
        assert_eq!(
            std::fs::read(&root).expect("blocker still there"),
            b"blocker",
            "the resolution writes nothing"
        );
        for name in ["metrics", "incidents", "logs"] {
            assert!(!root.join(name).exists(), "no {name}/ is created");
        }
        let first = degrade_notice(&resolved).expect("the first assembly prints the notice");
        assert!(first.contains("not writable"), "{first}");
        assert!(
            degrade_notice(&resolved).is_none(),
            "the second assembly does not repeat the notice"
        );
    }

    #[test]
    fn test_layout_obstruction_disables_artifacts_with_a_reason() {
        // The privacy promise is that the root is `0700`; establishing the
        // four-artifact layout is part of that decision, not best effort. A
        // regular file where `metrics/` belongs makes `ensure_debug_home` fail
        // deterministically, and the old code swallowed that error while still
        // reporting the root writable — so the session wrote request bodies into
        // a root whose mode it never managed to set.
        let (base, _guard) = temp_dir("layout-blocked");
        let root = debug_home(&base, Path::new(".shadow/debug"));
        std::fs::create_dir_all(&root).expect("root");
        std::fs::write(root.join("metrics"), b"blocker").expect("file on metrics/");
        let resolved = resolve(&base, Path::new(".shadow/debug"));
        assert!(
            !resolved.writable,
            "an unestablishable layout disables artifacts"
        );
        assert!(resolved.events_path().is_none(), "no events path");
        let line = resolved.pointer_line(shadow_protocol::DebugLevel::Trace);
        assert!(
            line.contains("cannot make the root private"),
            "the reason is named, not generalized to 'not writable': {line}"
        );
    }

    #[test]
    fn test_pointer_line_names_level_and_path() {
        let root = DebugRoot::writable_at(PathBuf::from("/work/proj/.shadow/debug"));
        let line = root.pointer_line(DebugLevel::Verbose);
        assert!(line.contains("level=verbose"), "{line}");
        assert!(line.contains("/work/proj/.shadow/debug"), "{line}");
        assert_eq!(
            root.events_path(),
            Some(PathBuf::from("/work/proj/.shadow/debug/events.jsonl"))
        );
    }
}
