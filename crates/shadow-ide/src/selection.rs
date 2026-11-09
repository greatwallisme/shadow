//! Selection cache (REQ-SHADOW-049-CACHE).

use std::sync::{Arc, RwLock};

use crate::protocol::SelectionChangedParams;

/// A thread-safe snapshot of the most recent editor selection.
#[derive(Debug, Clone, Default)]
pub struct CachedSelection {
    inner: Arc<RwLock<Option<SelectionChangedParams>>>,
}

impl CachedSelection {
    /// Create an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the cached value.
    ///
    /// Poisoned-lock recovery is the workspace default
    /// (`shadow_protocol::lock`): a bare `expect` here turned one unrelated
    /// panic into a cache the status bar could never read again, so every
    /// later render panicked too — an occasional fault amplified into a
    /// permanently broken panel.
    pub fn update(&self, params: SelectionChangedParams) {
        *shadow_protocol::lock::write(&self.inner) = Some(params);
    }

    /// Read the current value.
    #[must_use]
    pub fn get(&self) -> Option<SelectionChangedParams> {
        shadow_protocol::lock::read(&self.inner).clone()
    }

    /// Clear the cache (on disconnect).
    pub fn clear(&self) {
        *shadow_protocol::lock::write(&self.inner) = None;
    }

    /// True when there is a cached selection.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        shadow_protocol::lock::read(&self.inner).is_some()
    }

    /// Render the status-bar fragment, e.g. `main.rs:10-15` (no prefix —
    /// the TUI footer owns the `ide: ` label).
    /// Returns `None` when there is no cached value.
    #[must_use]
    pub fn status_bar_fragment(&self) -> Option<String> {
        self.get().map(|p| p.display_summary())
    }
}

/// A point-in-time copy of the selection, used at prompt-injection time.
pub type SelectionSnapshot = Option<SelectionChangedParams>;

/// Render the `<ide-context>` block for prompt injection.
///
/// Returns an empty string when there is nothing to inject.
#[must_use]
pub fn render_ide_context(snapshot: &SelectionSnapshot) -> String {
    let Some(params) = snapshot else {
        return String::new();
    };
    if params.has_selection() {
        format!(
            "<ide-context>\ncurrent file: {}\nselected: lines {}-{}\n```\n{}\n```\n</ide-context>\n",
            params.file_path,
            params.start_line_display(),
            params.end_line_display(),
            params.text,
        )
    } else {
        format!(
            "<ide-context>\ncurrent file: {}\n</ide-context>\n",
            params.file_path
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Position, SelectionRange};

    fn make_params(
        text: &str,
        file: &str,
        start: u32,
        end: u32,
        empty: bool,
    ) -> SelectionChangedParams {
        SelectionChangedParams {
            text: text.to_owned(),
            file_path: file.to_owned(),
            file_url: String::new(),
            selection: SelectionRange {
                start: Position {
                    line: start,
                    character: 0,
                },
                end: Position {
                    line: end,
                    character: 0,
                },
                is_empty: empty,
            },
        }
    }

    // REQ-SHADOW-049-CACHE: new value overrides old value.
    #[test]
    fn test_new_selection_overrides_cache() {
        let cache = CachedSelection::new();
        cache.update(make_params("aaa", "/a.rs", 0, 2, false));
        cache.update(make_params("bbb", "/b.rs", 19, 24, false));
        let got = cache.get().expect("has value");
        assert_eq!(got.file_path, "/b.rs");
        assert_eq!(got.selection.start.line, 19);
    }

    // REQ-SHADOW-049-CACHE: disconnect clears the cache.
    #[test]
    fn test_disconnect_clears_cached_selection() {
        let cache = CachedSelection::new();
        cache.update(make_params("aaa", "/a.rs", 0, 2, false));
        assert!(cache.is_connected());
        cache.clear();
        assert!(!cache.is_connected());
        assert!(cache.get().is_none());
    }

    // REQ-SHADOW-049-INJECT: full context block with selection.
    #[test]
    fn test_render_ide_context_with_selection() {
        let snap = Some(make_params("fn main() {}", "/p/main.rs", 9, 14, false));
        let ctx = render_ide_context(&snap);
        assert!(ctx.contains("<ide-context>"));
        assert!(ctx.contains("current file: /p/main.rs"));
        assert!(ctx.contains("selected: lines 10-15"));
        assert!(ctx.contains("fn main() {}"));
        assert!(ctx.contains("</ide-context>"));
    }

    // REQ-SHADOW-049-INJECT: file-path only when no selection.
    #[test]
    fn test_render_ide_context_file_only() {
        let snap = Some(make_params("", "/p/lib.rs", 0, 0, true));
        let ctx = render_ide_context(&snap);
        assert!(ctx.contains("current file: /p/lib.rs"));
        assert!(!ctx.contains("selected:"));
    }

    // REQ-SHADOW-049-INJECT: nothing when no cached value.
    #[test]
    fn test_render_ide_context_empty_when_no_snapshot() {
        let ctx = render_ide_context(&None);
        assert!(ctx.is_empty());
    }

    /// A poisoned lock must not take the cache down with it. The old code
    /// called `.expect("cached selection lock")` on all four entry points, so
    /// one unrelated panic while the lock was held turned every later status
    /// bar render and selection read into a panic of its own.
    #[test]
    fn test_poisoned_cache_lock_still_serves_reads() {
        let cache = CachedSelection::new();
        cache.update(make_params("before", "/a.rs", 0, 1, false));

        // Poison the inner lock: a thread panics while holding the write
        // guard. `catch_unwind` keeps the panic from failing this test.
        let inner = Arc::clone(&cache.inner);
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = inner.write().expect("first acquisition is unpoisoned");
            panic!("holder panics while holding the cache lock");
        }));
        assert!(poisoned.is_err(), "the holder must actually have panicked");
        assert!(cache.inner.is_poisoned(), "the lock is poisoned");

        // Every entry point keeps working: recovery, not a second failure.
        assert!(cache.is_connected(), "reads recover");
        assert_eq!(
            cache.get().expect("cached value survives").file_path,
            "/a.rs"
        );
        cache.update(make_params("after", "/b.rs", 5, 9, false));
        assert_eq!(
            cache.get().expect("cached value updates").file_path,
            "/b.rs"
        );
        cache.clear();
        assert!(!cache.is_connected(), "clears recover too");
    }

    // REQ-SHADOW-049-STATUS: status bar fragments.
    #[test]
    fn test_status_bar_fragment() {
        let cache = CachedSelection::new();
        assert!(cache.status_bar_fragment().is_none());
        cache.update(make_params("x", "/p/main.rs", 9, 14, false));
        assert_eq!(
            cache.status_bar_fragment().as_deref(),
            Some("main.rs:10-15")
        );
        cache.update(make_params("", "/p/lib.rs", 0, 0, true));
        assert_eq!(cache.status_bar_fragment().as_deref(), Some("lib.rs"));
        cache.clear();
        assert!(cache.status_bar_fragment().is_none());
    }
}
