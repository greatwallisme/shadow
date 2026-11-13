//! Process-tree termination: the one place a child process group is killed.
//!
//! Four crates end a spawned tree — the bash tool (`shadow-core`), lifecycle
//! hooks (`shadow-hooks`), the sandbox RAII guard (`shadow-sandbox`) and the
//! Lua `process` stdlib — and they used to each spell the kill themselves.
//! That produced two behaviours for one operation: `shadow-hooks` converted
//! the group id with `i32::try_from` and returned on failure (fail-closed),
//! while the other three wrote `-(pgid as i32)`, which on a value above
//! `i32::MAX` becomes a POSITIVE pid and signals one unrelated process
//! instead of the group (fail-open).
//!
//! The fail-open shape is unreachable under Linux's default `pid_max`
//! (4194304), which is why it survived: nothing exercised it. It stops being
//! unreachable when `pid_max` is raised past 2^31, and Windows' `taskkill
//! /PID` consumes the same `u32`. A group kill that silently targets the
//! wrong process is the kind of defect that only shows up as "an unrelated
//! process died", so the conversion is centralised here with the fail-closed
//! reading, and a workspace guard keeps a fifth copy from appearing.

/// Kills the process tree rooted at `pgid` (a group kill on unix, `taskkill
/// /T` on windows).
///
/// `pgid` is a child's pid as reported by the OS, i.e. a `u32`. Callers spawn
/// the child with `process_group(0)`, so the child's pid IS its process-group
/// id and one call reaches every descendant it started.
///
/// Best effort by design: `ESRCH` (the group already exited) and `EPERM`
/// are ignored — this runs from `Drop` on the async executor and must not
/// block or panic.
///
/// The unix branch is **fail-closed**: a group id that does not fit `i32`
/// kills nothing. Casting instead (`-(pgid as i32)`) would turn the sign
/// positive and signal one unrelated process, which is the shape this single
/// source exists to forbid.
pub fn kill_process_group_tree(pgid: u32) {
    #[cfg(unix)]
    {
        let Ok(pgid) = i32::try_from(pgid) else {
            // Fail closed: an unconvertible id must not become a positive
            // target. Unreachable under the default `pid_max`, reachable once
            // an operator raises it past 2^31.
            return;
        };
        // SAFETY: `libc::kill` only inspects the integer process-group id. The
        // group belongs to a child the caller spawned with
        // `process_group(0)`, so `-pgid` designates that tree for as long as
        // the caller holds the guard; a recycled id cannot appear until the
        // whole group has been reaped.
        let _ = unsafe { libc::kill(-pgid, libc::SIGKILL) };
    }
    #[cfg(windows)]
    {
        // Windows has no POSIX process groups; `taskkill /T` walks the tree
        // from the direct child. `/PID` takes the decimal pid verbatim, so no
        // sign conversion happens here.
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pgid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    /// The fail-closed boundary itself: an id that does not fit `i32` must
    /// not be turned into a positive pid. Asserted on the conversion, which
    /// is the step that used to differ between the four copies, so the test
    /// runs on every platform (the `kill` call is unix-only).
    #[test]
    fn test_group_id_above_i32_max_is_refused_not_flipped() {
        let oversized = u32::MAX;
        assert!(
            i32::try_from(oversized).is_err(),
            "an id above i32::MAX cannot convert, which is what makes the \
             `as` cast flip the sign and signal an unrelated process"
        );
        // The boundary value itself still converts and stays negative when
        // negated, so a legal group id is never rejected by the guard.
        let boundary = u32::try_from(i32::MAX).expect("i32::MAX fits u32");
        let converted = i32::try_from(boundary).expect("boundary converts");
        assert!(
            converted.checked_neg().is_some(),
            "a convertible group id negates without overflow"
        );
    }

    /// The single-source property: no other crate may spell the group kill
    /// itself, under ANY spelling of the same operation.
    ///
    /// The needle set is every spelling this workspace has actually used:
    /// `libc::kill(-` (the single source), `libc::killpg(` (three call sites
    /// bypassed the guard before this revision — same operation, different
    /// name), and `libc::kill(pid, …)` against a negated group id. A guard
    /// that matched only one spelling certified the others as clean while
    /// they re-derived the very population this file exists to own.
    ///
    /// Test modules are exempt: witnesses must be able to spell the operation
    /// to prove the guard bites.
    #[test]
    fn test_group_kill_is_single_source() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        let spellings = [
            "libc::kill(-",
            "libc::killpg(",
            "-pgid, libc::SIGKILL",
            "-(pgid as i32)",
        ];
        for path in rust_sources_under(&root.join("crates")) {
            let source = std::fs::read_to_string(&path).expect("source readable");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            let code: String = non_test
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            for spelling in spellings {
                assert!(
                    !code.contains(spelling) || path.ends_with("shadow-protocol/src/process.rs"),
                    "{} spells the process-group kill itself ({spelling}); call \
                     shadow_protocol::process::kill_process_group_tree",
                    path.display()
                );
            }
        }
    }

    /// A group kill written as `killpg` is the same operation, and it slipped
    /// past the old single-spelling needle at three call sites. This witness
    /// pins the needle set itself so narrowing it back is a red test.
    #[test]
    fn test_group_kill_needle_set_covers_killpg() {
        let source = include_str!("process.rs");
        let guard = source
            .split("fn test_group_kill_is_single_source")
            .nth(1)
            .expect("guard test present");
        let needle_block = guard.split("];").next().expect("needle array");
        for spelling in ["libc::kill(-", "libc::killpg("] {
            assert!(
                needle_block.contains(spelling),
                "the single-source guard must scan for {spelling}: a guard \
                 that matches one spelling certifies the others as clean"
            );
        }
    }

    /// Collects every `.rs` file under `dir`, recursively.
    fn rust_sources_under(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        let entries = std::fs::read_dir(dir).expect("dir readable");
        for entry in entries {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                out.extend(rust_sources_under(&path));
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
        out
    }
}
