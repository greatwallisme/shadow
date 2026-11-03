//! `shadow-webui` — embedded Web UI assets (contract 029).
//!
//! Zero-build Vanilla JS per HLD: the browser client is plain HTML/JS/CSS
//! with no bundler. The files live in `assets/` and are embedded into the
//! `shadow` binary at compile time via `include_str!` so a single static
//! artifact serves the UI. [`WebAssets`] serves each file with its MIME
//! type and reports missing files as errors instead of crashing.

use std::borrow::Cow;
use std::collections::BTreeMap;

/// One embedded asset file.
///
/// The URL path it is served under lives in the [`WebAssets`] table key —
/// the old `path` field duplicated it verbatim and had zero readers
/// anywhere in the workspace (third-party review 2026-10-07, webui WU-4).
#[derive(Debug, Clone)]
pub struct Asset {
    /// File contents. The index document is rebuilt at load time with the
    /// versioned subresource URLs (see [`WebAssets::embedded`]), so the
    /// body is owned there and borrowed for the verbatim assets.
    pub body: Cow<'static, str>,
    /// MIME type served in `Content-Type`.
    pub mime: &'static str,
    /// The `Cache-Control` value served with this asset (webui NU-8).
    /// The index is `no-cache` — every page load must carry the CURRENT
    /// `?v=` URLs, or a stale page would pin old hashes; the versioned
    /// subresources are content-addressed and cache `immutable`.
    pub cache_control: &'static str,
}

/// The long-lived cache policy for the versioned subresources (webui
/// NU-8) — one constant so the two versioned assets cannot drift into
/// divergent postures.
pub const IMMUTABLE_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// The lowercase-hex content version of one asset body — the fingerprint
/// is the protocol FNV-1a single source (contract 041; the workspace
/// structural guard rejects any crate carrying its own constants), so the
/// version is deterministic across builds with zero drift risk.
fn content_version(body: &str) -> String {
    format!("{:016x}", shadow_protocol::fnv1a(body.as_bytes()))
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
        // The index is rewritten once per load: the subresource URLs gain
        // a content-hash query (`?v=`, webui NU-8), which is what lets
        // them cache `immutable` — a new binary ships new hashes, so the
        // long-lived cache entries can never serve stale code to a fresh
        // page. The rewrite is anchored to the exact attribute forms: an
        // unanchored path replace would also rewrite any future prose,
        // comment or source-map reference mentioning the path. The
        // lookup key stays the bare path; the server strips the query
        // before resolving (`uri.path()`).
        let index = include_str!("../assets/index.html")
            .replace(
                "src=\"/app.js\"",
                &format!(
                    "src=\"/app.js?v={}\"",
                    content_version(include_str!("../assets/app.js"))
                ),
            )
            .replace(
                "href=\"/style.css\"",
                &format!(
                    "href=\"/style.css?v={}\"",
                    content_version(include_str!("../assets/style.css"))
                ),
            );
        let files = [
            (
                "/",
                Asset {
                    body: Cow::Owned(index),
                    mime: "text/html; charset=utf-8",
                    cache_control: "no-cache",
                },
            ),
            (
                "/app.js",
                Asset {
                    body: Cow::Borrowed(include_str!("../assets/app.js")),
                    mime: "application/javascript; charset=utf-8",
                    cache_control: IMMUTABLE_CACHE_CONTROL,
                },
            ),
            (
                "/style.css",
                Asset {
                    body: Cow::Borrowed(include_str!("../assets/style.css")),
                    mime: "text/css; charset=utf-8",
                    cache_control: IMMUTABLE_CACHE_CONTROL,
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
    fn test_app_js_question_options_guard_and_backlog_badge() {
        let app_js = include_str!("../assets/app.js");
        // The inner options list is model-produced raw JSON validated only
        // when the tool runs; a non-array must degrade to a notice inside the
        // per-question loop, not throw and kill the whole onmessage callback.
        assert!(
            app_js.contains("!Array.isArray(q.options)"),
            "each question guards its options list before forEach"
        );
        let loop_body = app_js
            .split("questions.forEach(function (q, qIndex) {")
            .nth(1)
            .expect("per-question loop body");
        let guarded = loop_body
            .split("q.options.forEach")
            .next()
            .expect("loop head before the inner forEach");
        assert!(
            guarded.contains("!Array.isArray(q.options)"),
            "the options guard sits before the inner forEach in loop order"
        );
        // The queue can hold more than one parked ask (a parent turn and a
        // subagent share the gate); the dialog names the advertised front so
        // the operator knows answering will not drain the queue.
        assert!(
            app_js.contains("\"question 1/\" + pendingTotal"),
            "the dialog shows which question of how many is being answered"
        );
    }

    #[test]
    fn test_app_js_session_state_surfaces_queue_backlog() {
        let app_js = include_str!("../assets/app.js");
        // The reconnect summary advertises how many asks are parked, front
        // included; the front alone cannot express a backlog, so the client
        // surfaces the counts as notices alongside the re-rendered card.
        assert!(
            app_js.contains("event.pending_approval_count")
                && app_js.contains("event.pending_question_count"),
            "session_state consumes both queue-backlog counts"
        );
        for needle in ["approvals waiting", "questions waiting"] {
            assert!(
                app_js.contains(needle),
                "the backlog notice is surfaced for `{needle}`"
            );
        }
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

#[cfg(test)]
mod batch6_wu1_face_tests {
    //! Batch 6 WU-1 (the tool card face) plus the four deferred review
    //! items riding the same batch (WU-7 surface variables, NU-2 dialog
    //! keyboard/disconnect faces, NU-7 semantic labels, NU-8 versioned
    //! caching). Same discipline as the contract 231 pins: structural
    //! refactor-breakers over the embedded assets, scoped to markers whose
    //! silent removal would regress the face.

    use super::{IMMUTABLE_CACHE_CONTROL, WebAssets, content_version};

    #[test]
    fn test_content_version_hashes_through_the_protocol_single_source() {
        // The version is the protocol FNV-1a single source's output in
        // lowercase hex — pinned to the PUBLISHED vectors (externally
        // verified), so both the wiring and the format anchor to truth
        // outside this function's own body.
        assert_eq!(content_version("a"), "af63dc4c8601ec8c");
        assert_eq!(content_version(""), "cbf29ce484222325");
    }

    #[test]
    fn test_embedded_index_references_versioned_subresources() {
        let assets = WebAssets::embedded();
        let index = assets.get("/").expect("index asset");
        // EVERY non-index asset must appear in the index with its
        // content-hash query: adding a fourth asset without versioning it
        // would silently ship a year-long immutable cache entry keyed by
        // a never-changing URL (webui NU-8). The iteration makes the
        // guard structural, not a two-name checklist.
        for (path, asset) in &assets.files {
            if *path == "/" {
                continue;
            }
            let version = content_version(&asset.body);
            assert!(
                index.body.contains(&format!("{path}?v={version}")),
                "every subresource is referenced with its content version: {path}"
            );
        }
        // The lookup key stays the bare path: the server strips the query
        // (`uri.path()`) before resolving, so a versioned URL is not a
        // table entry of its own.
        assert!(
            assets.get("/app.js?v=whatever").is_err(),
            "the table resolves by path; the version query is not part of the key"
        );
    }

    #[test]
    fn test_cache_control_policy_is_single_sourced_per_asset() {
        let assets = WebAssets::embedded();
        assert_eq!(
            assets.get("/").expect("index").cache_control,
            "no-cache",
            "the index must revalidate so every page load carries current hashes"
        );
        assert_eq!(
            assets.get("/app.js").expect("app.js").cache_control,
            IMMUTABLE_CACHE_CONTROL,
            "the versioned script caches long"
        );
        assert_eq!(
            assets.get("/style.css").expect("style.css").cache_control,
            IMMUTABLE_CACHE_CONTROL,
            "the versioned stylesheet caches long"
        );
    }

    #[test]
    fn test_app_js_tool_card_opens_and_settles_by_call_id() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("var toolCards = Object.create(null);"),
            "the call_id-keyed card map is prototype-free — an untrusted \
             call_id must never reach the prototype chain"
        );
        assert!(
            app_js.contains("} else if (event.type === \"tool_call\") {"),
            "every non-AskUserQuestion tool_call opens a card"
        );
        assert!(
            app_js.contains(
                "openToolCard(kind.call_id || \"\", kind.tool_name || \"tool\", kind.arguments)"
            ),
            "the card opens from the wire payload with the tool fallback"
        );
        assert!(
            app_js.contains("if (hasLiveToolCard(callId)) {"),
            "a duplicate tool_call frame cannot orphan the live card"
        );
        assert!(
            app_js.contains("if (!settleToolCard(kind.call_id, kind)) {"),
            "the tool_result arm settles by call_id, with the line fallback"
        );
        assert!(
            app_js.contains("(kind.ok === false ? \"error\" : \"info\","),
            "the fallback line keys its severity on the ok state"
        );
        // The turn-end sweep: a card whose result frame never arrived
        // settles to "interrupted" instead of an eternal badge.
        let completed = app_js
            .split("event.type === \"turn_completed\"")
            .nth(1)
            .expect("turn_completed arm")
            .split("} else if")
            .next()
            .expect("arm scope");
        assert!(
            completed.contains("sweepRunningToolCards()"),
            "the turn boundary sweeps unresolved cards to interrupted"
        );
        assert!(
            app_js.contains("entry.status.textContent = \"interrupted\""),
            "the sweep settles to the honest interrupted state"
        );
    }

    #[test]
    fn test_app_js_tool_card_renders_all_three_reference_forms() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("typeof reference === \"string\""),
            "inline text renders as the previewed output block"
        );
        assert!(
            app_js.contains("TOOL_RESULT_PREVIEW_LINES = 10"),
            "the inline preview is head-only, ten lines"
        );
        assert!(
            app_js.contains("lines[lines.length - 1] === \"\""),
            "a trailing newline is not counted as an extra fold line"
        );
        assert!(
            app_js.contains("\" more lines\""),
            "the overflow folds into a details block"
        );
        assert!(
            app_js.contains("reference.type === \"image\""),
            "an image result renders its media-type line"
        );
        assert!(
            app_js.contains("result spilled to "),
            "a spilled result renders its file path line"
        );
        // Argument payloads carry the same flood discipline as results:
        // capped in the data, not just visually.
        assert!(
            app_js.contains("TOOL_ARGS_PREVIEW_CHARS = 2000")
                && app_js.contains("\"\\n... (arguments truncated)\""),
            "oversized arguments are truncated with a visible marker"
        );
    }

    #[test]
    fn test_app_js_tool_call_started_consumed_by_live_card() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("event.type === \"tool_call_started\""),
            "the execution-start face has its own arm"
        );
        let started = app_js
            .split("event.type === \"tool_call_started\"")
            .nth(1)
            .expect("started arm")
            .split("} else if")
            .next()
            .expect("arm scope");
        assert!(
            started.contains("hasLiveToolCard(kind.call_id)"),
            "a live card consumes the started frame (it already shows running)"
        );
        assert!(
            started.contains("appendEvent(\"info\", \"[\" + event.seq + \"] \" + event.type)"),
            "without a card the frame keeps the unlisted-type fallback line"
        );
    }

    #[test]
    fn test_app_js_question_dialog_escape_focus_and_disconnect() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("dialog.setAttribute(\"role\", \"dialog\")")
                && app_js.contains("dialog.setAttribute(\"aria-modal\", \"true\")"),
            "the dialog announces itself as modal (webui NU-2/NU-7)"
        );
        let escape = app_js
            .split("ev.key === \"Escape\"")
            .nth(1)
            .expect("escape arm")
            .split("} else if")
            .next()
            .expect("arm scope");
        assert!(
            escape.contains("decline.click()"),
            "Escape is Decline — the same frame the button sends"
        );
        assert!(
            app_js.contains("ev.key === \"Tab\"") && app_js.contains("focusables[0].focus()"),
            "focus enters the dialog and Tab cycles inside it"
        );
        let onclose = app_js
            .split("ws.onclose = function ()")
            .nth(1)
            .expect("onclose body");
        assert!(
            onclose.contains("closeQuestionDialog()")
                && onclose.contains("question dialog closed (connection lost)"),
            "a disconnect closes the dialog: its answer needs a live socket"
        );
    }

    #[test]
    fn test_index_html_labels_and_live_region() {
        let index = include_str!("../assets/index.html");
        assert!(
            index.contains("aria-label=\"Message\""),
            "the message input carries an accessible name (webui NU-7)"
        );
        let conn_line = index
            .split("id=\"conn-state\"")
            .nth(1)
            .expect("conn-state element")
            .split('\n')
            .next()
            .expect("element line");
        assert!(
            conn_line.contains("role=\"status\""),
            "the connection state is a live region (webui NU-7)"
        );
    }

    #[test]
    fn test_app_js_debug_panel_streams_and_bounds_rows() {
        // REQ-SHADOW-DEBUG: the webui is the third switch carrier (config
        // file + TUI /debug + webui). The panel opens on demand, streams from
        // the dedicated `/ws/debug` socket, renders a gap frame as a counted
        // drop, and caps the row list — an armed session emits per tool call,
        // so an unbounded list is a leak dressed as a feature.
        let app = include_str!("../assets/app.js");
        assert!(
            app.contains("/ws/debug"),
            "the panel reads the dedicated debug channel"
        );
        assert!(
            app.contains("MAX_DEBUG_ROWS")
                && app.contains("removeChild(debugRows.firstElementChild)"),
            "the row list is capped: {app}"
        );
        assert!(
            app.contains("debug_gap") && app.contains("debug_unavailable"),
            "both control frames are rendered instead of silently dropped"
        );
        assert!(
            app.contains("row.fields") && app.contains("row.channel"),
            "a row renders its channel and its structured fields"
        );
        let index = include_str!("../assets/index.html");
        assert!(
            index.contains("id=\"debug-panel\"") && index.contains("aria-controls=\"debug-panel\""),
            "the panel is a labelled region toggled by its button"
        );
        let style = include_str!("../assets/style.css");
        assert!(
            style.contains("#debug-panel[hidden] { display: none; }"),
            "hidden must actually hide the fixed panel"
        );
    }

    #[test]
    fn test_style_css_surface_variable_and_tool_card_face() {
        let style = include_str!("../assets/style.css");
        // Progressive enhancement: the legacy dark default comes first
        // (an unsupported light-dark() would compute to transparent — a
        // var() fallback cannot rescue that), and @supports upgrades the
        // variable to the scheme-tracking pair (webui WU-7).
        assert!(
            style.contains("--bg: #1e1e2e;")
                && style.contains("@supports (color: light-dark(#ffffff, #1e1e2e))")
                && style.contains("--bg: light-dark(#ffffff, #1e1e2e);"),
            "the surface variable degrades safely and upgrades where supported"
        );
        assert!(
            style.contains("background: var(--bg);"),
            "the dialog consumes the variable with no inline color fallback"
        );
        assert!(
            style.contains("#attachments:not(:empty)") && style.contains("flex-basis: 100%;"),
            "a non-empty attachment tray takes its own full row (webui WU-7)"
        );
        assert!(
            style.contains(".tool-card.running"),
            "the tool card carries the pending highlight like the approval card"
        );
        // One card system: both cards consume the shared palette
        // variables, so a retouch cannot leave them visually divergent.
        assert!(
            style.matches("var(--card-pending-border);").count() == 2
                && style.matches("var(--status-ok);").count() == 2,
            "the approval card and the tool card share one palette"
        );
    }
}
