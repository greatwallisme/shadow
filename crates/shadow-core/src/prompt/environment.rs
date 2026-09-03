//! Session-stable environment facts for the system prompt's environment
//! block (contract 158, environment-block revision).

use std::path::Path;

/// The environment block facts: collected once at session assembly and
/// frozen for the whole session (snapshot discipline — the same invariant
/// the date line already obeys). Every field is session-stable by
/// construction, so the block never breaks the stable prefix mid-session.
///
/// Model-facing shape (composed by [`super::compose_system_prompt`]):
///
/// ```text
/// # Environment
/// You have been invoked in the following environment:
///  - Primary working directory: /repo
///  - Is a git repository: true
///  - Platform: linux
///  - OS Version: Linux 6.1.0-27-amd64
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentInfo {
    /// `true` when a `.git` entry (directory or work-tree pointer file) was
    /// found walking up from the session cwd.
    pub is_git_repository: bool,
    /// The compile-time platform (`std::env::consts::OS`): linux / macos /
    /// windows.
    pub platform: &'static str,
    /// The session's working directory as collected (lossy UTF-8 render of
    /// the cwd path — the same policy as the env tail's cwd line).
    pub working_directory: String,
    /// `uname -sr` equivalent ("Linux 6.1.0-27-amd64"); `None` when the
    /// platform's version probe fails — the line is then omitted rather
    /// than shipping a fabricated value.
    pub os_version: Option<String>,
}

impl EnvironmentInfo {
    /// Collects the environment facts for `cwd` at assembly time.
    ///
    /// The git probe walks up from `cwd` looking for a `.git` entry — a
    /// directory in a normal clone, a file in a worktree/submodule. Pure
    /// `std::fs`, no subprocess, and the walk stops at the filesystem root
    /// so a deep non-repo path costs only its depth in stat calls.
    ///
    /// The OS-version probe is best-effort per platform (`libc::uname` on
    /// unix, `RtlGetVersion` on windows); a probe failure omits the line
    /// rather than inventing a value.
    #[must_use]
    pub fn collect(cwd: &Path) -> Self {
        Self {
            working_directory: cwd.to_string_lossy().into_owned(),
            is_git_repository: is_git_repository(cwd),
            platform: std::env::consts::OS,
            os_version: os_version(),
        }
    }

    /// Renders the model-facing block, or an empty string when there is
    /// nothing to render (the caller omits the whole block then).
    #[must_use]
    pub fn render(&self) -> String {
        let mut out =
            String::from("# Environment\nYou have been invoked in the following environment:\n");
        out.push_str(" - Primary working directory: ");
        out.push_str(&self.working_directory);
        out.push('\n');
        out.push_str(" - Is a git repository: ");
        out.push_str(if self.is_git_repository {
            "true"
        } else {
            "false"
        });
        out.push('\n');
        out.push_str(" - Platform: ");
        out.push_str(self.platform);
        out.push('\n');
        if let Some(version) = &self.os_version {
            out.push_str(" - OS Version: ");
            out.push_str(version);
            out.push('\n');
        }
        out
    }
}

/// Walks up from `dir` looking for a `.git` entry (directory or pointer
/// file — worktrees and submodules both count as repositories).
fn is_git_repository(dir: &Path) -> bool {
    let mut current = Some(dir);
    while let Some(dir) = current {
        if dir.join(".git").exists() {
            return true;
        }
        current = dir.parent();
    }
    false
}

/// The platform OS version, `uname -sr` equivalent.
///
/// Unix: `libc::uname` — `sysname` + release joined with a single space
/// ("Linux 6.1.0-27-amd64"), the same shape `uname -sr` prints.
///
/// Windows: `RtlGetVersion` — the documented, manifest-safe version probe;
/// major.minor.build rendered in the same field position.
#[cfg(unix)]
fn os_version() -> Option<String> {
    // SAFETY: `libc::utsname` is a plain C array-of-arrays; a zeroed value
    // is a valid all-empty input for uname(2), which fills every field with
    // NUL-terminated bytes.
    let mut utsname: libc::utsname = unsafe { std::mem::zeroed() };
    // SAFETY: `utsname` is a valid, fully-owned `libc::utsname`; uname(2)
    // only writes NUL-terminated bytes into its fields.
    let rc = unsafe { libc::uname(std::ptr::from_mut(&mut utsname)) };
    if rc != 0 {
        return None;
    }
    let field = |bytes: &[libc::c_char]| -> String {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        bytes[..end]
            .iter()
            .filter_map(|&b| u8::try_from(b).ok())
            .map(char::from)
            .collect()
    };
    let sysname = field(&utsname.sysname);
    let release = field(&utsname.release);
    if sysname.is_empty() {
        return None;
    }
    if release.is_empty() {
        return Some(sysname);
    }
    Some(format!("{sysname} {release}"))
}

/// The platform OS version on Windows: `RtlGetVersion` (documented-safe
/// probe), rendered "major.minor.build".
#[cfg(target_os = "windows")]
fn os_version() -> Option<String> {
    let mut info = windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        dwMajorVersion: 0,
        dwMinorVersion: 0,
        dwBuildNumber: 0,
        dwPlatformId: 0,
        szCSDVersion: [0; 128],
    };
    // SAFETY: `info` is a valid, correctly sized OSVERSIONINFOW (the size
    // field is set above); RtlGetVersion writes only into it.
    let status = unsafe { windows_sys::Wdk::System::SystemServices::RtlGetVersion(&mut info) };
    if status != windows_sys::Win32::Foundation::STATUS_SUCCESS {
        return None;
    }
    Some(format!(
        "{}.{}.{}",
        info.dwMajorVersion, info.dwMinorVersion, info.dwBuildNumber
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_collect_reports_platform_and_git() {
        // The shadow workspace is a git checkout; the collector must see
        // the repo from any depth (the walk climbs to the .git entry).
        let cwd = Path::new(env!("CARGO_MANIFEST_DIR"));
        let info = EnvironmentInfo::collect(cwd);
        assert_eq!(info.platform, std::env::consts::OS);
        assert!(info.is_git_repository, "the workspace is a git repo");
        assert!(
            info.os_version.is_some(),
            "the test platform reports an OS version"
        );
    }

    #[test]
    fn test_collect_non_repo_reports_false() {
        // A temp directory outside any repo reports is_git_repository=false
        // (std::env::temp_dir is never inside the workspace checkout).
        let temp = std::env::temp_dir().join("shadow-env-probe-nonrepo");
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp).expect("temp dir creates");
        let info = EnvironmentInfo::collect(&temp);
        let _ = std::fs::remove_dir_all(&temp);
        assert!(
            !info.is_git_repository,
            "a scratch dir outside the repo is not a repository"
        );
    }

    #[test]
    fn test_worktree_pointer_file_counts_as_repo() {
        // A `.git` FILE (worktree/submodule pointer) is recognized the same
        // as a `.git` directory — exists() covers both shapes.
        let guard = crate::agent::testutil::TempDirGuard::new();
        let dir = guard.path();
        std::fs::write(dir.join(".git"), "gitdir: /elsewhere/xy\n").expect("pointer writes");
        let info = EnvironmentInfo::collect(dir);
        assert!(
            info.is_git_repository,
            "a worktree pointer file marks a repository"
        );
    }

    #[test]
    fn test_render_full_block() {
        let info = EnvironmentInfo {
            working_directory: "/repo".to_owned(),
            is_git_repository: true,
            platform: "linux",
            os_version: Some("Linux 6.1.0-27-amd64".to_owned()),
        };
        assert_eq!(
            info.render(),
            "# Environment\nYou have been invoked in the following environment:\n \
             - Primary working directory: /repo\n \
             - Is a git repository: true\n \
             - Platform: linux\n \
             - OS Version: Linux 6.1.0-27-amd64\n"
        );
    }

    #[test]
    fn test_render_omits_version_line_when_absent() {
        let info = EnvironmentInfo {
            working_directory: "/repo".to_owned(),
            is_git_repository: false,
            platform: "windows",
            os_version: None,
        };
        let rendered = info.render();
        assert!(
            !rendered.contains("OS Version"),
            "a failed probe omits the line: {rendered}"
        );
        assert!(rendered.contains("Is a git repository: false"));
    }
}
