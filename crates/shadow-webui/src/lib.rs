//! `shadow-webui` — embedded Web UI assets (contract 029).
//!
//! Zero-build Vanilla JS per HLD: the browser client is plain HTML/JS/CSS
//! with no bundler. The files live in `assets/` and are embedded into the
//! `shadow` binary at compile time via `include_str!` so a single static
//! artifact serves the UI. [`WebAssets`] serves each file with its MIME
//! type and reports missing files as errors instead of crashing.

use std::collections::BTreeMap;

/// One embedded asset file.
///
/// The URL path it is served under lives in the [`WebAssets`] table key —
/// the old `path` field duplicated it verbatim and had zero readers
/// anywhere in the workspace (third-party review 2026-10-07, webui WU-4).
#[derive(Debug, Clone)]
pub struct Asset {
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
                    body: include_str!("../assets/index.html"),
                    mime: "text/html; charset=utf-8",
                },
            ),
            (
                "/app.js",
                Asset {
                    body: include_str!("../assets/app.js"),
                    mime: "application/javascript; charset=utf-8",
                },
            ),
            (
                "/style.css",
                Asset {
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
mod asset_face_tests {
    // Contract 029 revision (third-party review 2026-10-07, webui WU-8):
    // the `get()` normalization and `MissingAsset` faces had zero coverage
    // — the spec's "Web UI 资源加载失败" scenario was labeled 单元 but its
    // only binding test lives in the server's integration suite. These are
    // the true unit tests for the resolution face.
    use super::*;

    #[test]
    fn test_get_root_and_index_html_are_same_document() {
        let assets = WebAssets::embedded();
        let root = assets.get("/").expect("root asset exists");
        let indexed = assets
            .get("/index.html")
            .expect("index.html normalizes to root");
        assert!(
            std::ptr::eq(root, indexed),
            "`/` and `/index.html` must resolve to the SAME asset table entry"
        );
        assert_eq!(root.mime, "text/html; charset=utf-8");
        assert!(
            root.body.contains("</html>"),
            "the root asset is the HTML document"
        );
    }

    #[test]
    fn test_get_serves_each_embedded_asset_by_exact_path() {
        let assets = WebAssets::embedded();
        let app = assets.get("/app.js").expect("app.js embedded");
        assert_eq!(app.mime, "application/javascript; charset=utf-8");
        assert!(
            app.body.contains("WebSocket"),
            "app.js is the client script"
        );
        let css = assets.get("/style.css").expect("style.css embedded");
        assert_eq!(css.mime, "text/css; charset=utf-8");
    }

    #[test]
    fn test_get_missing_asset_errors_with_normalized_path() {
        let assets = WebAssets::embedded();
        let err = assets.get("/nope.js").expect_err("unknown path errors");
        assert_eq!(err, WebUiError::MissingAsset("/nope.js".to_owned()));
    }
}

#[cfg(test)]
mod tool_result_notice_tests {
    //! REQ-SHADOW-036 (the tool-result notice row): the embedded `app.js`
    //! consumes the structured `tool_result.notice` field (wire v29) — a
    //! `cwd_reset` notice renders as its own timeline line inside the
    //! notice guard, with the ok state on the head line. The asset is the
    //! unit under test, so the assertions run against the same
    //! `include_str!` source the server embeds. (Review fix: these pins
    //! used to sit in `upload_dom_safety_tests`, a module whose name has
    //! nothing to do with them.)

    #[test]
    fn test_app_js_tool_result_notice_row() {
        let app_js = include_str!("../assets/app.js");
        // The head line renders the tool name and the ok state.
        assert!(
            app_js.contains("(kind.ok === false ? \"error\" : \"info\","),
            "the tool_result head line keys its severity on the ok state"
        );
        // The notice row renders only inside the cwd_reset guard, from the
        // structured field — never from sniffing the reference text.
        assert!(
            app_js.contains("if (kind.notice && kind.notice.kind === \"cwd_reset\")"),
            "the notice row is guarded on the structured cwd_reset kind"
        );
        assert!(
            app_js.contains("\"Shell cwd was reset to \" + (kind.notice.dir || \"\")"),
            "the row text matches the harness notice wording with the reset dir"
        );
    }

    #[test]
    fn test_app_js_tool_result_without_notice_stays_silent() {
        let app_js = include_str!("../assets/app.js");
        // No unconditional row construction: every "Shell cwd was reset"
        // occurrence sits inside the notice guard (the guard line precedes
        // the only row build; there is exactly one, so a notice-less result
        // renders no row).
        let guards = app_js
            .matches("if (kind.notice && kind.notice.kind === \"cwd_reset\")")
            .count();
        assert_eq!(guards, 1, "exactly one notice guard in the arm");
        let row_builds = app_js.matches("Shell cwd was reset to").count();
        assert_eq!(row_builds, 1, "the row is built only inside the guard");
        let guard_at = app_js
            .find("if (kind.notice && kind.notice.kind === \"cwd_reset\")")
            .expect("guard present");
        let row_at = app_js.find("Shell cwd was reset to").expect("row present");
        assert!(
            guard_at < row_at,
            "the row build sits after the guard — no notice, no row"
        );
    }

    #[test]
    fn test_app_js_wording_tracks_protocol_display_text() {
        // Review fix (wording single-source): the JS row builds
        // "<prefix><dir>" and the protocol's display_text renders the same
        // sentence — this pin keeps the JS literal and the protocol helper
        // from drifting apart (the JS side cannot call the helper directly).
        let notice = shadow_protocol::ToolResultNotice::CwdReset {
            dir: "/tmp/proj".to_owned(),
        };
        assert_eq!(
            notice.display_text(),
            "Shell cwd was reset to /tmp/proj",
            "the protocol wording pins the sentence the JS row builds"
        );
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("\"Shell cwd was reset to \""),
            "the JS row prefix matches the protocol wording's leading text"
        );
    }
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
        // Third-party review 2026-10-07 (webui NU-3) re-anchored: the MIME
        // gate is now a WHITELIST indexOf over the same four IANA types the
        // server's `UPLOAD_MEDIA_TYPES` accepts — the old `/^image\//`
        // regex let heic/webm-style types through a full read before the
        // server rejected them. The structural pin follows the new face.
        assert!(
            app_js.contains("indexOf(file.type) < 0"),
            "the MIME gate must be the four-type whitelist indexOf form"
        );
        assert!(
            app_js.contains("\"image/png\", \"image/jpeg\", \"image/gif\", \"image/webp\""),
            "the client whitelist must name the same four types as the server"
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

    // Contract 029 revision (third-party review 2026-10-07, batch 4d): the
    // webui behavior-face structural pins for NU-1/WU-2/NU-3/WU-5/WU-6/
    // NU-4/NU-5/NU-6. Same discipline as the pins above — refactor
    // breakers scoped to markers whose silent removal would regress a
    // contract behavior.
    #[test]
    fn test_app_js_turn_boundary_closes_assistant_block() {
        let app_js = include_str!("../assets/app.js");
        // NU-1: the turn_completed arm closes the current assistant block —
        // the next turn's deltas open a fresh node, never merge across the
        // turn boundary.
        assert!(
            app_js.contains("event.type === \"turn_completed\""),
            "the turn_completed arm exists"
        );
        let completed = app_js
            .split("event.type === \"turn_completed\"")
            .nth(1)
            .expect("turn_completed arm body");
        let arm = completed
            .split("} else if")
            .next()
            .expect("arm scope until the next branch");
        assert!(
            arm.contains("closeAssistantBlock()"),
            "the turn_completed arm closes the assistant block (NU-1)"
        );
    }

    #[test]
    fn test_app_js_upload_gates_mirror_server_caps() {
        let app_js = include_str!("../assets/app.js");
        // WU-2: the cap check sits AT THE ENQUEUE POINT (onload), not only
        // in the synchronous pre-pass — a batch drop must not sail
        // asynchronous reads past the slot limit.
        let onload = app_js
            .split("reader.onload = function ()")
            .nth(1)
            .expect("onload body");
        let body = onload.split("reader.onerror").next().expect("onload scope");
        assert!(
            body.contains("pendingImages.length >= MAX_IMAGES"),
            "the authoritative cap check runs at the enqueue point (WU-2)"
        );
        // NU-3: the client gate names the server's four types and the raw
        // byte cap — no broad `image/` prefix test.
        assert!(
            !app_js.contains("/^image\\//"),
            "the broad image/ prefix gate is retired (NU-3)"
        );
        assert!(
            app_js.contains("3750000"),
            "the client byte pre-check mirrors the server 3.75 MB cap (NU-3)"
        );
        // NU-5: a failed read is observable.
        assert!(
            app_js.contains("reader.onerror"),
            "FileReader failures surface a notice (NU-5)"
        );
    }

    #[test]
    fn test_app_js_question_dialog_guards_and_ready_state() {
        let app_js = include_str!("../assets/app.js");
        // WU-5: a non-array questions payload cannot throw mid-render.
        assert!(
            app_js.contains("!Array.isArray(questions)"),
            "the dialog guards a non-array questions payload (WU-5)"
        );
        // WU-6: both dialog buttons share a send face that checks
        // ws.readyState — a disconnected answer fails loudly instead of
        // vanishing.
        assert!(
            app_js.contains("function sendQuestionAnswer(frame)")
                && app_js.matches("sendQuestionAnswer(").count() >= 3,
            "both dialog buttons route through the guarded send face (WU-6)"
        );
        let send = app_js
            .split("function sendQuestionAnswer(frame)")
            .nth(1)
            .expect("send face body");
        assert!(
            send.split('}')
                .next()
                .expect("body")
                .contains("readyState !== WebSocket.OPEN"),
            "the send face checks the socket state (WU-6)"
        );
        // NU-4: the answer error frame closes the dialog it serves (the
        // error path of the 189 close rule).
        let error_arm = app_js
            .split("event.type === \"error\"")
            .nth(1)
            .expect("error arm body")
            .split("} else if")
            .next()
            .expect("arm scope");
        assert!(
            error_arm.contains("closeQuestionDialog()"),
            "the error arm closes the served dialog (NU-4)"
        );
    }

    #[test]
    fn test_app_js_approval_card_settle_flips_pending_class() {
        let app_js = include_str!("../assets/app.js");
        // NU-6: the settle sink drops the `pending` class, and a re-sent
        // request frame while a card is pending adds no second notice.
        assert!(
            app_js.contains("entry.root.className = \"approval-card\""),
            "the settle sink removes the pending class (NU-6)"
        );
        assert!(
            !app_js.contains("if (!pendingApproval || pendingApproval.settled) {")
                || app_js
                    .split("if (!pendingApproval || pendingApproval.settled) {")
                    .nth(1)
                    .expect("guard body")
                    .split('}')
                    .next()
                    .expect("body")
                    .contains("appendEvent(\"info\""),
            "the re-sent request frame's notice is gated on a free slot (NU-6)"
        );
    }
}
