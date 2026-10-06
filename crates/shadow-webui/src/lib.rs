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
    /// Loads the embedded asset set. Infallible: the table is a
    /// compile-time `include_str!` set (review WU-3, batch 4b — the old
    /// `# Errors` section promised a `WebUiError::MissingAsset` the
    /// `-> Self` signature can never produce).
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

#[cfg(test)]
mod control_face_tests {
    // Contract 231: the control-plane asset guards. The asset is the unit
    // under test (the same include_str! source the server embeds), so the
    // assertions pin the behavior-bearing markers of the approved UI design:
    // the send/stop button four-state machine, the inline approval card,
    // and the session-state restore face. These are STRUCTURAL pins —
    // refactor-breakers, not behavior proofs (2026-10-03 review F-15): the
    // JS never executes here, which is exactly how the F-1 defect (a
    // self-answered card never settling) shipped green. The pins below are
    // scoped to the markers whose silent removal would regress a contract
    // behavior; broader behavior stays with the server-side wire tests.

    #[test]
    fn test_app_js_stop_state_sends_cancel_frame() {
        let app_js = include_str!("../assets/app.js");
        // The running state arms on the turn events and renders the Stop
        // label; the stopping state is a disabled debounce; the click sends
        // the cancel frame instead of submitting.
        assert!(
            app_js.contains("event.type === \"turn_started\"")
                && app_js.contains("event.type === \"turn_completed\""),
            "the button state rides the turn lifecycle events"
        );
        assert!(
            app_js.contains("sendButton.textContent = \"Stop\"")
                && app_js.contains("sendButton.textContent = \"Stop…\"")
                && app_js.contains("sendButton.textContent = \"Send\""),
            "the button is one element with the Send/Stop/Stopping labels"
        );
        assert!(
            app_js.contains("sendButton.disabled = true"),
            "the stopping and disconnected states disable the button"
        );
        assert!(
            app_js.contains("ws.send(JSON.stringify({ type: \"cancel\" }))"),
            "the running click sends the cancel frame"
        );
        assert!(
            app_js.contains("ev.preventDefault()"),
            "the running click suppresses the form submit path"
        );
    }

    #[test]
    fn test_app_js_permission_dialog_sends_approval_frame() {
        let app_js = include_str!("../assets/app.js");
        // The ask renders as an inline card with No / Yes buttons; each
        // answer sends the approval frame with its boolean.
        assert!(
            app_js.contains("event.type === \"permission_request\" && kind.decision === \"ask\""),
            "the ask state rides the permission_request frame"
        );
        assert!(
            app_js.contains("openApprovalCard(")
                && app_js.contains("deny.textContent = \"No\"")
                && app_js.contains("allow.textContent = \"Yes\""),
            "the card renders No / Yes buttons (CC option syntax)"
        );
        assert!(
            app_js
                .contains("ws.send(JSON.stringify({ type: \"approval\", allow: allowDecision }))"),
            "the card answer sends the approval frame"
        );
        assert!(
            app_js.contains("event.type === \"permission_granted\"")
                && app_js.contains("event.type === \"permission_denied\""),
            "the decision frames settle the card"
        );
        // The 2026-10-03 F-1/F-3 revision markers: the sent/settled split
        // (a self-answered card must still settle on its decision frame),
        // the single settle sink, and BOTH fallback arms (turn end AND
        // connection close) settling an unsettled card.
        assert!(
            app_js.contains("entry.sent = true") && app_js.contains("entry.settled = true"),
            "the card carries the sent/settled split (F-1)"
        );
        assert!(
            app_js.contains("function settleApprovalCard("),
            "one settle sink for the decision frame and the fallback arms (F-1)"
        );
        assert!(
            app_js.contains("entry.sent || entry.settled || !ws"),
            "the answer frame goes out exactly once under the split (F-1)"
        );
        assert!(
            app_js.contains("!pendingApproval.settled"),
            "a settled stale entry no longer blocks a live ask's card (F-3)"
        );
        assert!(
            app_js.matches("expireApprovalCards()").count() >= 2,
            "the turn-end arm AND the disconnect arm both settle an unsettled card (F-3)"
        );
        assert!(
            !app_js.contains("innerHTML"),
            "card content (model/policy produced) enters the DOM via textContent only"
        );
    }

    #[test]
    fn test_app_js_session_state_restores_controls() {
        let app_js = include_str!("../assets/app.js");
        // The session-state summary frame restores the desynced faces: the
        // button state, a pending approval card, and the question dialog.
        assert!(
            app_js.contains("event.type === \"session_state\""),
            "the summary frame is consumed as a control frame"
        );
        assert!(
            app_js.contains("turnRunning = event.turn_in_flight === true"),
            "the button state restores from turn_in_flight"
        );
        assert!(
            app_js.contains("event.pending_approval") && app_js.contains("openApprovalCard("),
            "a pending approval re-renders the card"
        );
        assert!(
            app_js.contains("event.pending_question")
                && app_js.contains("openQuestionDialog(event.pending_question.call_id"),
            "a pending question re-opens the dialog from the same data"
        );
    }
}
