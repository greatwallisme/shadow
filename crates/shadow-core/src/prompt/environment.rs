//! Session-stable environment facts for the system prompt's environment
//! block (contract 158, environment-block revision) and the detected
//! fast-search binaries for the Search tools section (contract 158's
//! search-tools revision).

use std::path::Path;
use std::process::Command;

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
    /// The fast tools probed once at assembly (contract 158's search-tools
    /// revision), rendered as the Search tools section right after this
    /// block and gated by the same `environment` layer — no parallel
    /// prompt layer of its own. Empty on machines without the tools.
    pub tool_hints: Vec<ToolHint>,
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
    /// rather than inventing a value. The tool-hint probe spawns the
    /// platform probe binary two to four times (bounded, milliseconds) —
    /// like every field here the result freezes with the session.
    #[must_use]
    pub fn collect(cwd: &Path) -> Self {
        Self {
            working_directory: render_display_cwd(&cwd.to_string_lossy()),
            is_git_repository: git_repository_root(cwd).is_some(),
            platform: std::env::consts::OS,
            os_version: os_version(),
            tool_hints: detect_tool_hints(),
        }
    }

    /// Renders the model-facing block. Always non-empty: the caller's
    /// opt-out is `PromptLayers::environment = None`, which skips the
    /// whole block. The detected tool hints ride the block itself as one
    /// environment entry line after the OS-version line — no separate
    /// section, no second render channel; the line is absent entirely on
    /// machines where nothing was detected.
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
        if !self.tool_hints.is_empty() {
            let hints = self
                .tool_hints
                .iter()
                .map(|hint| format!("use `{}` instead of `{}`", hint.binary, hint.replaces))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(" - Search tools: ");
            out.push_str(&hints);
            out.push('\n');
        }
        out
    }
}

/// One detected fast tool: the exact binary name found on PATH and the
/// classic command it replaces in a shell invocation (contract 158's
/// search-tools revision, user-adjudicated 2026-09-21). A deliberately
/// two-field row — adding a tool family is a row in [`TOOL_FAMILIES`],
/// never a new type, a new prompt layer, or a new gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolHint {
    /// The detected binary name, exactly as the probe resolved it (`fd`
    /// when the short name exists, `fdfind` on Debian-style layouts) —
    /// naming an alias the machine cannot run would send the model back
    /// to the classic command after one failed attempt.
    pub binary: &'static str,
    /// The classic shell command this binary replaces (`find`, `grep`).
    pub replaces: &'static str,
}

/// The detection catalog, one row per tool family, candidates in
/// canonical-first probe order. This table is the ONLY extension point:
/// a future family (edit tools, whatever comes next) lands as one more
/// row and rides detection, rendering, gating and freezing unchanged.
const TOOL_FAMILIES: [(&[&str], &str); 2] =
    [(&["fd", "fdfind"], "find"), (&["rg", "ripgrep"], "grep")];

/// Probes the catalog against the session PATH (one `which`/`where`
/// spawn per candidate, two to four bounded spawns run once per session
/// at assembly and frozen from then on). A missing probe binary or a
/// non-zero exit counts as "not detected" — a machine without the tools
/// simply gets no section, never a fabricated hint.
#[must_use]
pub fn detect_tool_hints() -> Vec<ToolHint> {
    detect_tool_hints_with(probe_path)
}

/// Probes the catalog through an injected probe (hermetic tests — the
/// detection logic never touches the process environment).
#[must_use]
pub fn detect_tool_hints_with(probe: impl Fn(&str) -> bool) -> Vec<ToolHint> {
    TOOL_FAMILIES
        .iter()
        .filter_map(|(candidates, replaces)| {
            candidates
                .iter()
                .copied()
                .find(|name| probe(name))
                .map(|binary| ToolHint { binary, replaces })
        })
        .collect()
}

/// Probes one binary name via the platform's external probe binary
/// (`which` on unix, `where` on windows). A spawn failure (the probe
/// binary itself missing on minimal images) is "not detected", matching
/// the environment block's failed-probe-omits-the-line semantics.
fn probe_path(name: &str) -> bool {
    #[cfg(unix)]
    let mut command = Command::new("which");
    #[cfg(target_os = "windows")]
    let mut command = Command::new("where");
    command.arg(name);
    bounded_probe(command)
}

/// NF-5 (batch 4c2, third-party review): the probe was UNBOUNDED — a hung
/// `which` (a wedged NFS mount on PATH, a name-triggered remote lookup)
/// stalled the whole session assembly behind it. The child waits under a
/// deadline: past [`PROBE_TIMEOUT`] it is killed and reads "not detected",
/// the same failed-probe-omits-the-line semantics. The `(program, args)`
/// seam exists so the hang shape is testable (a real `which` cannot be
/// made to hang deterministically).
#[must_use]
fn bounded_probe(mut command: std::process::Command) -> bool {
    const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return false;
    };
    let deadline = std::time::Instant::now() + PROBE_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => return false,
        }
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
    /// The assembly-time LOCAL calendar day (review fix PR-3): the prompt
    /// tail's `Today's date` reads this snapshot value — the former UTC day
    /// mislabeled mornings in east-of-UTC timezones, and re-reading a live
    /// `ContextManager` per composition made the date a construction-order
    /// accident instead of a structural freeze. `ContextManager::current_date`
    /// keeps the separate UTC wire-prefix face (contract 005 revision).
    pub date: chrono::NaiveDate,
}

/// Collects the per-session prompt context for `cwd` in one pass.
#[must_use]
pub fn collect_context(cwd: &Path) -> SessionPromptContext {
    SessionPromptContext {
        // NF-4 (batch 4c2, third-party review): the rendered cwd rides the
        // trusted-content hygiene — a cwd carrying a newline or angle
        // bracket could otherwise forge a line (or a heading-shaped
        // fragment) inside the composed prefix. Both display faces (the
        // environment block's `Primary working directory` row and the
        // prompt tail's `Current working directory` line) read this ONE
        // value, so the pass is single-sourced here.
        cwd: render_display_cwd(&cwd.to_string_lossy()),
        environment: EnvironmentInfo::collect(cwd),
        date: assembly_local_date(),
    }
}

/// The display hygiene for a rendered cwd (NF-4): angle brackets
/// neutralized and whitespace runs collapsed, the same trusted-content
/// shape the listings ride.
#[must_use]
pub fn render_display_cwd(cwd: &str) -> String {
    shadow_sanitize::collapse_whitespace(&shadow_sanitize::neutralize_angle_brackets(cwd))
}

/// The operator's local calendar day, read once per call site — callers
/// freeze the value (the session memo / snapshot), never re-read it
/// mid-session. Single source for every date freeze (review fix PR-3).
#[must_use]
pub fn assembly_local_date() -> chrono::NaiveDate {
    chrono::Local::now().date_naive()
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

    /// An environment snapshot over the given tool hints — the four base
    /// facts are fixed so hint-line assertions read on their own.
    fn env_with_hints(tool_hints: Vec<ToolHint>) -> EnvironmentInfo {
        EnvironmentInfo {
            working_directory: "/repo".to_owned(),
            is_git_repository: true,
            platform: "linux",
            os_version: Some("Linux 6.1.0-27-amd64".to_owned()),
            tool_hints,
        }
    }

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
    fn test_environment_worktree_pointer_counts_as_repo() {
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
            tool_hints: Vec::new(),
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
            tool_hints: Vec::new(),
        };
        let rendered = info.render();
        assert!(
            !rendered.contains("OS Version"),
            "a failed probe omits the line: {rendered}"
        );
        assert!(rendered.contains("Is a git repository: false"));
    }

    #[test]
    fn test_search_tools_alias_canonical_first() {
        // Both names on the probe resolve to the canonical short name: the
        // hint names `fd`, never the Debian alias `fdfind` (the model would
        // run fdfind, fail outside Debian layouts, and fall back to find —
        // the exact regression the canonical-first order exists to prevent).
        let hints = detect_tool_hints_with(|name| name == "fd" || name == "fdfind");
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].binary, "fd");
        assert_eq!(hints[0].replaces, "find");
        // The families probe independently through one catalog walk: rg
        // resolves alongside fd.
        let hints = detect_tool_hints_with(|name| name != "ripgrep");
        assert_eq!(hints.len(), 2);
        assert_eq!(hints[0].binary, "fd");
        assert_eq!(hints[1].binary, "rg");
        assert_eq!(hints[1].replaces, "grep");
    }

    #[test]
    fn test_search_tools_alias_only_detected_name() {
        // Debian-style layouts ship only the aliased binaries: the entry
        // carries the exact detected name (fdfind / ripgrep), never the
        // canonical short form the machine cannot run.
        let hints = detect_tool_hints_with(|name| name == "fdfind" || name == "ripgrep");
        assert_eq!(hints.len(), 2);
        assert_eq!(hints[0].binary, "fdfind");
        assert_eq!(hints[1].binary, "ripgrep");
        let rendered = env_with_hints(hints).render();
        assert!(rendered.contains(
            " - Search tools: use `fdfind` instead of `find`, use `ripgrep` instead of `grep`\n"
        ));
        assert!(
            !rendered.contains("`fd`") && !rendered.contains("`rg`"),
            "undetected canonical names stay out: {rendered}"
        );
    }

    #[test]
    fn test_search_tools_undetected_family_omitted() {
        // Only the detected family is named: an undetected family
        // contributes no row and neither of its names appears anywhere.
        let hints = detect_tool_hints_with(|name| name == "fd");
        assert_eq!(hints.len(), 1);
        assert_eq!(hints[0].binary, "fd");
        let rendered = env_with_hints(hints).render();
        assert!(rendered.contains(" - Search tools: use `fd` instead of `find`\n"));
        assert!(
            !rendered.contains("rg") && !rendered.contains("ripgrep"),
            "undetected family unnamed: {rendered}"
        );
    }

    #[test]
    fn test_search_tools_render_empty_when_none_detected() {
        // Nothing detected renders no entry line at all — the block keeps
        // its pre-feature shape on machines without the tools.
        let rendered = env_with_hints(Vec::new()).render();
        assert!(
            !rendered.contains("Search tools"),
            "no detection renders no entry: {rendered}"
        );
    }

    #[test]
    fn test_search_tools_render_entry_line() {
        let rendered = env_with_hints(vec![
            ToolHint {
                binary: "fd",
                replaces: "find",
            },
            ToolHint {
                binary: "rg",
                replaces: "grep",
            },
        ])
        .render();
        assert!(
            rendered.contains(
                " - Search tools: use `fd` instead of `find`, use `rg` instead of `grep`\n"
            )
        );
    }

    #[test]
    fn test_search_tools_system_probe_platform_binary() {
        // The production probe rides the platform's external probe binary
        // (`which` on unix, `where` on windows): a name that exists on the
        // platform resolves, a name that cannot exist reports undetected
        // (spawn failure is "not found", never fabricated). The command
        // choice is pinned structurally to the single production source.
        #[cfg(unix)]
        assert!(probe_path("sh"), "sh exists on every unix PATH");
        #[cfg(target_os = "windows")]
        assert!(probe_path("where"), "where.exe ships with windows");
        assert!(!probe_path("shadow-no-such-binary-zzz"));
        let source = include_str!("environment.rs");
        #[cfg(unix)]
        assert!(
            source.contains("Command::new(\"which\")"),
            "the unix probe is which"
        );
        #[cfg(target_os = "windows")]
        assert!(
            source.contains("Command::new(\"where\")"),
            "the windows probe is where"
        );
    }
}

#[cfg(test)]
mod probe_tests {
    use super::bounded_probe;
    use std::process::Command;

    #[test]
    fn test_hung_probe_times_out_to_not_detected() {
        // Batch 4c2 (third-party review NF-5): a hung probe binary used to
        // stall the session assembly unboundedly. `sleep 30` as the probe
        // is the deterministic hang shape: the deadline kills it inside
        // ~2s and the answer reads "not detected".
        let started = std::time::Instant::now();
        let mut command = Command::new("sleep");
        command.arg("30");
        let detected = bounded_probe(command);
        let elapsed = started.elapsed();
        assert!(!detected, "the hung probe reads not detected");
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "the deadline bounds the wait, took {elapsed:?}"
        );
    }

    #[test]
    fn test_fast_probe_still_succeeds() {
        // The bounded face keeps the real probe semantics: a present
        // binary answers true well inside the deadline.
        assert!(
            bounded_probe(Command::new("true")),
            "a succeeding probe answers true"
        );
        assert!(
            !bounded_probe(Command::new("false")),
            "a failing probe answers false"
        );
    }
}

#[cfg(test)]
mod cwd_hygiene_tests {
    use super::render_display_cwd;

    #[test]
    fn test_display_cwd_neutralizes_line_breaks_and_angles() {
        // Batch 4c2 (third-party review NF-4): the rendered cwd could
        // carry a newline or angle bracket — a line (or heading-shaped
        // fragment) forged inside the composed prefix. The hygiene pass
        // collapses whitespace and neutralizes the brackets.
        assert_eq!(render_display_cwd("/repo\n/evil"), "/repo /evil");
        assert_eq!(render_display_cwd("/a<b>"), "/a＜b＞");
        assert_eq!(render_display_cwd("/normal"), "/normal");
    }
}
