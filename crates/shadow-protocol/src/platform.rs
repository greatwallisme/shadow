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
