//! Platform home-directory resolution — the single source every crate
//! consumes (contract 186 revision, review finding MC-8): sibling crates
//! hand-rolling their own `HOME` / `%USERPROFILE%` read is the recurring
//! "same mechanism, sibling copies" class the 041/077/081 single-source
//! contracts keep retiring. An EMPTY variable counts as unset — treating it
//! as a path would let in-repo `.shadow/` state read as the trusted global
//! layer, the exact discipline the config face documented for its own copy.

use std::path::PathBuf;

/// The platform home directory: unix `$HOME`, windows `%USERPROFILE%`.
/// An empty value counts as unset ([`None`]).
#[must_use]
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| !home.as_os_str().is_empty())
    }
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .filter(|home| !home.as_os_str().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes the process-global env mutation; tests in this binary that
    /// read the same variable must take the lock (same discipline as the
    /// catalog HOME-swap integration tests).
    static HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Paths allowed to read the platform home variables directly: this
    /// module (the single source itself) and the contract-120 known_hosts
    /// face (its own `~/.ssh` base with the pinned `HOME` → `USERPROFILE`
    /// fallback chain — a documented exception, not a stray copy).
    /// `shadow-config/src/lib.rs` is the second: the loader's injected
    /// `EnvSource` seam (`~` expansion, contract 125) must read the var
    /// pair through the injected map to stay testable, and the public
    /// global-config face already consumes `home_dir` — the private
    /// env-source twins mirror THIS module's var selection and empty
    /// filter by contract (review PR-3, batch 4b: the guard now sees the
    /// `env.get` shape too, so a THIRD copy still turns red).
    fn allowed_local_home_reader(path: &str) -> bool {
        path.ends_with("shadow-protocol/src/platform.rs")
            || path.ends_with("shadow-ssh/src/lib.rs")
            || path.ends_with("shadow-config/src/lib.rs")
    }

    #[test]
    fn no_local_home_reads_outside_the_single_source() {
        // Structural guard (contract 186 revision, MC-8 sweep, review
        // fix): no non-test src file outside the allowlist may read
        // `HOME` / `USERPROFILE` directly. Every crate consumes this
        // module instead; a new local read turns the whole-workspace scan
        // red here, not six months later as a fifth sibling copy.
        // `<workspace>/crates`: the manifest dir is `<crates>/shadow-protocol`.
        let crates_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut offenders = Vec::new();
        let mut stack = vec![crates_dir.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let is_src_rs = path
                    .components()
                    .any(|component| component.as_os_str() == "src")
                    && path.extension().is_some_and(|ext| ext == "rs");
                let is_test_module = path.file_name().is_some_and(|name| name == "tests.rs");
                if !is_src_rs || is_test_module {
                    continue;
                }
                let Ok(source) = std::fs::read_to_string(&path) else {
                    continue;
                };
                // Only the non-test region of each file: test modules
                // legitimately manipulate the environment.
                let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
                let hits_local_read = non_test.contains("var_os(\"HOME\")")
                    || non_test.contains("var_os(\"USERPROFILE\")")
                    || non_test.contains("env.get(\"HOME\")")
                    || non_test.contains("env.get(\"USERPROFILE\")");
                if hits_local_read && !allowed_local_home_reader(&path.to_string_lossy()) {
                    offenders.push(path.to_string_lossy().into_owned());
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "local HOME/USERPROFILE reads outside the platform single source \
             (consume shadow_protocol::platform::home_dir instead): {offenders:?}"
        );
        // Guard precondition: the scan actually traversed the workspace
        // and found the allowlisted faces.
        let saw_platform = std::fs::read_to_string(
            crates_dir
                .join("shadow-protocol")
                .join("src")
                .join("platform.rs"),
        )
        .is_ok_and(|source| source.contains("var_os(\"HOME\")"));
        assert!(
            saw_platform,
            "guard precondition: the single source is in scan range"
        );
    }

    #[test]
    fn home_dir_reads_platform_variable_and_filters_empty() {
        let _guard = HOME_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let original = std::env::var_os(key);
        // SAFETY: single-threaded relative to the variable — every reader of
        // HOME/USERPROFILE in this test binary holds HOME_LOCK.
        unsafe { std::env::set_var(key, "/tmp/shadow-protocol-home-test") };
        assert_eq!(
            home_dir()
                .map(|path| path.to_string_lossy().into_owned())
                .as_deref(),
            Some("/tmp/shadow-protocol-home-test")
        );
        // SAFETY: see above.
        unsafe { std::env::set_var(key, "") };
        assert!(home_dir().is_none(), "an empty home counts as unset");
        match original {
            Some(value) => {
                // SAFETY: see above.
                unsafe { std::env::set_var(key, value) };
            }
            None => {
                // SAFETY: see above.
                unsafe { std::env::remove_var(key) };
            }
        }
    }
}
