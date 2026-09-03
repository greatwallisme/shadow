//! Session-stable environment facts for the system prompt's environment
//! block (contract 158, environment-block revision).

use std::path::Path;

use shadow_protocol::git_repository_root;
// Imported at file top, cfg-gated: the probe function is pruned on non-
// windows targets, but the type name must resolve on the windows target
// itself (a bare `size_of::<OSVERSIONINFOW>()` inside the pruned body was
// invisible here and a guaranteed E0412 on the platform this commit
// claims to support).
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;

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
    /// found walking up from the session cwd (probe single-sourced in
    /// `shadow_protocol::git_repository_root`).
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
    /// The git probe is the workspace-wide single source
    /// ([`shadow_protocol::git_repository_root`]): a `.git` entry —
    /// directory or worktree/submodule pointer file — is searched walking
    /// up from `cwd`, with relative paths normalized against the process
    /// cwd first so the probe can never attribute a foreign repository.
    ///
    /// The OS-version probe is best-effort per platform (`libc::uname` on
    /// unix, `RtlGetVersion` on windows); a probe failure omits the line
    /// rather than inventing a value.
    #[must_use]
    pub fn collect(cwd: &Path) -> Self {
        Self {
            working_directory: cwd.to_string_lossy().into_owned(),
            is_git_repository: git_repository_root(cwd).is_some(),
            platform: std::env::consts::OS,
            os_version: os_version(),
        }
    }

    /// Renders the model-facing block. Always non-empty: the caller's
    /// opt-out is `PromptLayers::environment = None`, which skips the
    /// whole block.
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

/// The cwd render + environment snapshot a session assembly needs, single
/// sourced here (contract 158 review revision): both production assembly
/// sites (CLI `compose_session_prompt`, SDK `assemble_default_prompt`) call
/// this once, so the lossy-cwd policy and the collection policy cannot
/// drift between the faces.
///
/// **Freeze discipline**: the returned snapshot is taken once per session
/// assembly and MUST be reused verbatim by any prompt rebuild (the 062/159
/// fingerprint rebuild path re-composes the prompt but never re-collects —
/// re-collection would let an on-disk change like a removed `.git` flip a
/// "session-stable" field mid-session and break the frozen prefix).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPromptContext {
    /// The lossy UTF-8 render of the session cwd (the env tail's policy).
    pub cwd: String,
    /// The environment block facts, collected once.
    pub environment: EnvironmentInfo,
}

/// Collects the per-session prompt context for `cwd` in one pass.
#[must_use]
pub fn collect_context(cwd: &Path) -> SessionPromptContext {
    SessionPromptContext {
        cwd: cwd.to_string_lossy().into_owned(),
        environment: EnvironmentInfo::collect(cwd),
    }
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
        // Lossy extraction, the same policy as the cwd path render: bytes
        // beyond UTF-8 (negative `c_char` on i8 targets) become U+FFFD
        // instead of being silently dropped — a truncated "Linux 6.1"
        // would read as truth to the model, a replacement char reads as
        // the encoding damage it is.
        let raw: Vec<u8> = bytes[..end]
            .iter()
            .map(|&b| u8::try_from(b).unwrap_or(0xFF))
            .collect();
        String::from_utf8_lossy(&raw).into_owned()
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
    let mut info = OSVERSIONINFOW {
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
        // A scratch chain with no .git anywhere reports
        // is_git_repository=false. The chain is fresh (never committed),
        // so the negative assertion holds wherever TMPDIR points — unless
        // the temp ROOT itself sits inside a checkout (a sandbox mounting
        // a .git above temp_dir), in which case the value is the host's
        // decision and only collector/probe agreement is asserted.
        let base = std::env::temp_dir().join("shadow-env-probe-nonrepo");
        let _ = std::fs::remove_dir_all(&base);
        let deep = base.join("a").join("b");
        std::fs::create_dir_all(&deep).expect("temp dir creates");
        let info = EnvironmentInfo::collect(&deep);
        let _ = std::fs::remove_dir_all(&base);
        if git_repository_root(&std::env::temp_dir()).is_some() {
            assert_eq!(
                info.is_git_repository,
                git_repository_root(&deep).is_some(),
                "collector tracks the single-source probe"
            );
        } else {
            assert!(
                !info.is_git_repository,
                "a scratch dir outside the repo is not a repository"
            );
        }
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
    fn test_collect_relative_cwd_normalized() {
        // A relative cwd must resolve its git probe against itself (joined
        // with the process cwd), never against the bare empty path segment
        // of the walk — the empty tail would stat ".git" in the process cwd
        // and attribute a foreign repository to the session directory.
        let relative = Path::new(".");
        let info = EnvironmentInfo::collect(relative);
        let absolute = std::env::current_dir().expect("process cwd readable");
        let expected = EnvironmentInfo::collect(&absolute);
        assert_eq!(
            info.is_git_repository, expected.is_git_repository,
            "relative and absolute probes agree"
        );
        // The working-directory render keeps the caller's own path shape
        // (lossy, unnormalized) — only the probe normalizes.
        assert_eq!(info.working_directory, ".");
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
