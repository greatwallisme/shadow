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

#[cfg(test)]
mod upload_dom_safety_tests {
    /// Contract 181 revision (upload-control DOM safety): the embedded
    /// `app.js` inspects file MIME types through the `regex.test(...)` call
    /// form — a regex literal directly applied as a function is a runtime
    /// TypeError that kills the whole upload path — and renders external
    /// strings (file names) only through text-assignment DOM APIs, never
    /// `innerHTML` concatenation. The asset is the unit under test, so the
    /// assertions run against the same `include_str!` source the server
    /// embeds.
    #[test]
    fn test_app_js_mime_check_is_regex_test_call_form() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("/^image\\//.test(file.type"),
            "the MIME check must call .test() on the regex literal"
        );
        // The broken form (regex literal applied as a function) must never
        // return: `/re/(args)` throws TypeError at the first upload.
        let broken = regex_literal_called_as_function(app_js);
        assert!(
            !broken,
            "no regex literal may be invoked as a function in app.js"
        );
    }

    #[test]
    fn test_app_js_renders_external_strings_text_only() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            !app_js.contains("innerHTML"),
            "file names and transcript text enter the DOM via textContent only: no innerHTML anywhere"
        );
        assert!(
            app_js.contains("chip.textContent = img.name"),
            "attachment chips assign file names through textContent"
        );
    }

    /// Detects the `/pattern/(args)` shape: a regex literal immediately
    /// followed by a call paren. Scans with a tiny state machine so the
    /// detector itself survives arbitrary surrounding code (and cannot
    /// false-positive on its own source, which lives in this test file, not
    /// in the asset).
    fn regex_literal_called_as_function(source: &str) -> bool {
        let bytes = source.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'/'
                && i + 1 < bytes.len()
                && bytes[i + 1] != b'/'
                && bytes[i + 1] != b'*'
            {
                // Potential regex literal start: scan for the closing
                // unescaped slash.
                let mut j = i + 1;
                let mut escaped = false;
                let mut closed = None;
                while j < bytes.len() {
                    match bytes[j] {
                        b'\\' => escaped = !escaped,
                        b'/' if !escaped => {
                            closed = Some(j);
                            break;
                        }
                        b'\n' => break,
                        _ => escaped = false,
                    }
                    j += 1;
                }
                if let Some(close) = closed {
                    // After the closing slash, flags may appear (g/i/m);
                    // if the next significant char is '(' it is a call.
                    let mut k = close + 1;
                    while k < bytes.len() && bytes[k].is_ascii_alphabetic() {
                        k += 1;
                    }
                    if k < bytes.len() && bytes[k] == b'(' {
                        return true;
                    }
                    i = close + 1;
                    continue;
                }
            }
            i += 1;
        }
        false
    }
}
