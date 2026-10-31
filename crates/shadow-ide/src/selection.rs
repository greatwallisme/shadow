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
    pub fn update(&self, params: SelectionChangedParams) {
        let mut guard = self.inner.write().expect("cached selection lock");
        *guard = Some(params);
    }

    /// Read the current value.
    #[must_use]
    pub fn get(&self) -> Option<SelectionChangedParams> {
        self.inner.read().expect("cached selection lock").clone()
    }

    /// Clear the cache (on disconnect).
    pub fn clear(&self) {
        let mut guard = self.inner.write().expect("cached selection lock");
        *guard = None;
    }

    /// True when there is a cached selection.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.inner.read().expect("cached selection lock").is_some()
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
