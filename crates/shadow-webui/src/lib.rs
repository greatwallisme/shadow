//! `shadow-webui` — embedded Web UI assets (contract 029).
//!
//! Zero-build Vanilla JS per HLD: the browser client is plain HTML/JS/CSS
//! with no bundler. The files live in `assets/` and are embedded into the
//! `shadow` binary at compile time via `include_str!` so a single static
//! artifact serves the UI. [`WebAssets`] serves each file with its MIME
//! type and reports missing files as errors instead of crashing.

use std::collections::BTreeMap;

/// One embedded asset file.
#[derive(Debug, Clone)]
pub struct Asset {
    /// URL path it is served under (e.g. `/index.html`).
    pub path: &'static str,
    /// File contents.
    pub body: &'static str,
    /// MIME type served in `Content-Type`.
    pub mime: &'static str,
}

/// All embedded Web UI assets, keyed by URL path.
#[derive(Debug, Clone)]
pub struct WebAssets {
    files: BTreeMap<&'static str, Asset>,
}

impl WebAssets {
    /// Loads the embedded asset set.
    ///
    /// # Errors
    ///
    /// Returns [`WebUiError::MissingAsset`] only if the compile-time asset
    /// table is inconsistent (cannot happen with the static table below).
    #[must_use]
    pub fn embedded() -> Self {
        let files = [
            (
                "/",
                Asset {
                    path: "/",
                    body: include_str!("../assets/index.html"),
                    mime: "text/html; charset=utf-8",
                },
            ),
            (
                "/app.js",
                Asset {
                    path: "/app.js",
                    body: include_str!("../assets/app.js"),
                    mime: "application/javascript; charset=utf-8",
                },
            ),
            (
                "/style.css",
                Asset {
                    path: "/style.css",
                    body: include_str!("../assets/style.css"),
                    mime: "text/css; charset=utf-8",
                },
            ),
        ];
        Self {
            files: files.into_iter().collect(),
        }
    }

    /// Serves one path.
    ///
    /// # Errors
    ///
    /// Returns [`WebUiError::MissingAsset`] when the path is not part of
    /// the embedded UI; the caller answers with an error response and the
    /// server keeps running (contract 029 `webui asset load failure`).
    pub fn get(&self, path: &str) -> Result<&Asset, WebUiError> {
        // `/` and `/index.html` are the same document.
        let normalized = if path == "/index.html" { "/" } else { path };
        self.files
            .get(normalized)
            .ok_or_else(|| WebUiError::MissingAsset(normalized.to_owned()))
    }
}

/// Web UI asset errors.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
// Error semantics are documented on the enum variants; a # Errors
// section would duplicate that guidance.
pub enum WebUiError {
    /// The requested path is not an embedded asset.
    #[error("webui asset not found: {0}")]
    MissingAsset(String),
}
