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
    /// File contents. Bytes, not `str`: the CJK font subsets are binary
    /// (design spec §2.4), and a text-typed body would have forced a second
    /// asset type with its own table, routing and cache posture. Text faces
    /// reach their bytes through [`Asset::text`].
    ///
    /// The index document is rebuilt at load time with the versioned
    /// subresource URLs (see [`WebAssets::embedded`]), so the body is owned
    /// there and borrowed for every other asset.
    pub body: Cow<'static, [u8]>,
    /// MIME type served in `Content-Type`.
    pub mime: &'static str,
    /// The `Cache-Control` value served with this asset (webui NU-8).
    /// The index is `no-cache` — every page load must carry the CURRENT
    /// `?v=` URLs, or a stale page would pin old hashes; the versioned
    /// subresources are content-addressed and cache `immutable`.
    pub cache_control: &'static str,
}

impl Asset {
    /// The body as UTF-8 text, or `None` for a binary asset (the font
    /// subsets). Text faces — the index rewrite, the structural guards — use
    /// this instead of assuming every asset is a string.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        std::str::from_utf8(&self.body).ok()
    }
}

/// The long-lived cache policy for the versioned subresources (webui
/// NU-8) — one constant so the two versioned assets cannot drift into
/// divergent postures.
pub const IMMUTABLE_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

/// The lowercase-hex content version of one asset body — the fingerprint
/// is the protocol FNV-1a single source (contract 041; the workspace
/// structural guard rejects any crate carrying its own constants), so the
/// version is deterministic across builds with zero drift risk.
fn content_version(body: &[u8]) -> String {
    format!("{:016x}", shadow_protocol::fnv1a(body))
}

/// The index document with every subresource URL carrying its content hash
/// (`?v=`, webui NU-8). That query is what lets the subresources cache
/// `immutable` — a new binary ships new hashes, so a long-lived cache entry
/// can never serve stale code to a fresh page. The lookup key stays the bare
/// path; the server strips the query before resolving.
///
/// The rewrites are anchored to the exact attribute forms: an unanchored path
/// replace would also rewrite any future prose, comment or source-map
/// reference mentioning the path.
fn versioned_index(stylesheet: &[u8]) -> String {
    // One row per subresource: the attribute form in `index.html`, and the
    // body whose hash it carries. Adding an asset is one row.
    let versioned_assets: [(&str, &[u8]); 16] = [
        (
            "src=\"/app.js\"",
            include_str!("../assets/app.js").as_bytes(),
        ),
        ("href=\"/style.css\"", stylesheet),
        (
            "src=\"/model.js\"",
            include_str!("../assets/model.js").as_bytes(),
        ),
        (
            "src=\"/sessions.js\"",
            include_str!("../assets/sessions.js").as_bytes(),
        ),
        (
            "src=\"/markdown.js\"",
            include_str!("../assets/markdown.js").as_bytes(),
        ),
        (
            "src=\"/i18n-tables.js\"",
            include_str!("../assets/i18n-tables.js").as_bytes(),
        ),
        (
            "src=\"/i18n.js\"",
            include_str!("../assets/i18n.js").as_bytes(),
        ),
        (
            "src=\"/theme.js\"",
            include_str!("../assets/theme.js").as_bytes(),
        ),
        (
            "src=\"/layout.js\"",
            include_str!("../assets/layout.js").as_bytes(),
        ),
        (
            "src=\"/settings.js\"",
            include_str!("../assets/settings.js").as_bytes(),
        ),
        (
            "src=\"/density.js\"",
            include_str!("../assets/density.js").as_bytes(),
        ),
        (
            "src=\"/rail.js\"",
            include_str!("../assets/rail.js").as_bytes(),
        ),
        (
            "src=\"/render.js\"",
            include_str!("../assets/render.js").as_bytes(),
        ),
        (
            "src=\"/complete.js\"",
            include_str!("../assets/complete.js").as_bytes(),
        ),
        (
            "src=\"/delegations.js\"",
            include_str!("../assets/delegations.js").as_bytes(),
        ),
        (
            "href=\"/favicon.svg\"",
            include_str!("../assets/favicon.svg").as_bytes(),
        ),
    ];
    let mut index = include_str!("../assets/index.html").to_owned();
    for (attribute, body) in versioned_assets {
        let bare = &attribute[..attribute.len() - 1];
        let versioned = format!("{bare}?v={}\"", content_version(body));
        index = index.replace(attribute, &versioned);
    }
    index
}

/// The stylesheet with its font URLs carrying the font bodies' content hashes.
///
/// `@font-face` names the fonts, not the index, so the stylesheet is the one
/// document that references them — and it is cached `immutable`. Without the
/// hash, a regenerated subset would keep serving the old bytes for a year from
/// every browser cache; with it, a new binary ships a new URL.
fn versioned_stylesheet() -> Vec<u8> {
    const FONTS: [(&str, &[u8]); 2] = [
        (
            "url(\"/font-core.woff2\")",
            include_bytes!("../assets/font-core.woff2"),
        ),
        (
            "url(\"/font-cjk.woff2\")",
            include_bytes!("../assets/font-cjk.woff2"),
        ),
    ];
    let mut css = include_str!("../assets/style.css").to_owned();
    for (attribute, body) in FONTS {
        let versioned = format!(
            "url(\"/{}?v={}\")",
            attribute
                .trim_start_matches("url(\"/")
                .trim_end_matches("\")"),
            content_version(body)
        );
        css = css.replace(attribute, &versioned);
    }
    css.into_bytes()
}

/// All embedded Web UI assets, keyed by URL path.
#[derive(Debug, Clone)]
pub struct WebAssets {
    files: BTreeMap<&'static str, Asset>,
}

/// Every JavaScript asset, one row each. Load order is the dependency order
/// declared in `index.html`; this table only decides what is SERVED, and the
/// two are cross-checked by the versioned-index guard.
const SCRIPTS: [(&str, &str); 14] = [
    ("/i18n-tables.js", include_str!("../assets/i18n-tables.js")),
    ("/i18n.js", include_str!("../assets/i18n.js")),
    ("/theme.js", include_str!("../assets/theme.js")),
    ("/layout.js", include_str!("../assets/layout.js")),
    ("/settings.js", include_str!("../assets/settings.js")),
    ("/model.js", include_str!("../assets/model.js")),
    ("/markdown.js", include_str!("../assets/markdown.js")),
    ("/density.js", include_str!("../assets/density.js")),
    ("/rail.js", include_str!("../assets/rail.js")),
    ("/sessions.js", include_str!("../assets/sessions.js")),
    ("/render.js", include_str!("../assets/render.js")),
    ("/complete.js", include_str!("../assets/complete.js")),
    ("/delegations.js", include_str!("../assets/delegations.js")),
    ("/app.js", include_str!("../assets/app.js")),
];

/// The embedded CJK subsets (design spec §2.4). Binary, served as bytes:
/// `include_bytes!` keeps them exact (a `str` round-trip would corrupt a woff2
/// stream). Their URLs carry a content hash inside the stylesheet, so a
/// regenerated subset cannot be served from a stale year-long cache entry.
const FONT_ASSETS: [(&str, &[u8]); 2] = [
    (
        "/font-core.woff2",
        include_bytes!("../assets/font-core.woff2"),
    ),
    (
        "/font-cjk.woff2",
        include_bytes!("../assets/font-cjk.woff2"),
    ),
];

impl WebAssets {
    /// Loads the embedded asset set. Infallible: the table is a
    /// compile-time `include_str!` set (review WU-3, batch 4b — the old
    /// `# Errors` section promised a `WebUiError::MissingAsset` the
    /// `-> Self` signature can never produce).
    #[must_use]
    pub fn embedded() -> Self {
        let stylesheet = versioned_stylesheet();
        let mut files: Vec<(&'static str, Asset)> = Vec::new();
        files.push((
            "/",
            Asset {
                body: Cow::Owned(versioned_index(&stylesheet).into_bytes()),
                mime: "text/html; charset=utf-8",
                cache_control: "no-cache",
            },
        ));
        for (path, body) in SCRIPTS {
            files.push((
                path,
                Asset {
                    body: Cow::Borrowed(body.as_bytes()),
                    mime: "application/javascript; charset=utf-8",
                    cache_control: IMMUTABLE_CACHE_CONTROL,
                },
            ));
        }
        files.push((
            "/style.css",
            Asset {
                body: Cow::Owned(stylesheet),
                mime: "text/css; charset=utf-8",
                cache_control: IMMUTABLE_CACHE_CONTROL,
            },
        ));
        for (path, body) in FONT_ASSETS {
            files.push((
                path,
                Asset {
                    body: Cow::Borrowed(body),
                    mime: "font/woff2",
                    cache_control: IMMUTABLE_CACHE_CONTROL,
                },
            ));
        }
        // The browser asks for `/favicon.ico` on every page load it has no
        // icon for; without an answer that is a 404 in the console on every
        // navigation (design review P2-14). An SVG document is a text asset,
        // so it rides the same table instead of opening a binary path.
        files.push((
            "/favicon.svg",
            Asset {
                body: Cow::Borrowed(include_str!("../assets/favicon.svg").as_bytes()),
                mime: "image/svg+xml; charset=utf-8",
                cache_control: IMMUTABLE_CACHE_CONTROL,
            },
        ));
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
            root.text().expect("text asset").contains("</html>"),
            "the root asset is the HTML document"
        );
    }

    #[test]
    fn test_get_serves_each_embedded_asset_by_exact_path() {
        let assets = WebAssets::embedded();
        let app = assets.get("/app.js").expect("app.js embedded");
        assert_eq!(app.mime, "application/javascript; charset=utf-8");
        assert!(
            app.text().expect("text asset").contains("WebSocket"),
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
        // A result with no card no longer reprints the wire line; a FAILED
        // orphan is the one case that stays visible, and it keys its severity
        // on the ok state.
        assert!(
            app_js.contains("if (kind.ok === false) {")
                && app_js.contains("notice.orphanToolFailure"),
            "an orphan tool_result keys its visible notice on the ok state"
        );
        // Phase 5: the row is still built from the STRUCTURED field, and its
        // wording now comes from the language table. The protocol's English
        // sentence is a MODEL-facing summary and must not be the UI's text.
        assert!(
            app_js.contains("if (kind.notice && kind.notice.kind === \"cwd_reset\")"),
            "the notice row is guarded on the structured cwd_reset kind"
        );
        assert!(
            app_js.contains("t(\"notice.cwdReset\", { dir: kind.notice.dir || \"\" })"),
            "the row text comes from the language table, parameterised by the dir"
        );
        assert!(
            !app_js.contains("Shell cwd was reset to"),
            "the protocol sentence is not pinned into the UI"
        );
    }

    #[test]
    fn test_app_js_tool_result_without_notice_stays_silent() {
        let app_js = include_str!("../assets/app.js");
        // No unconditional row construction: the only cwd_reset row sits
        // inside its guard, so a notice-less result renders no row.
        let guards = app_js
            .matches("if (kind.notice && kind.notice.kind === \"cwd_reset\")")
            .count();
        assert_eq!(guards, 1, "exactly one notice guard in the arm");
        let row_builds = app_js.matches("notice.cwdReset").count();
        assert_eq!(
            row_builds, 1,
            "the row is built only inside the guard (one table lookup)"
        );
        let guard_at = app_js
            .find("if (kind.notice && kind.notice.kind === \"cwd_reset\")")
            .expect("guard present");
        let row_at = app_js.find("notice.cwdReset").expect("row present");
        assert!(
            guard_at < row_at,
            "the row build sits after the guard — no notice, no row"
        );
    }

    #[test]
    fn test_app_js_wording_tracks_protocol_display_text() {
        // Phase 5 rewrote this pin (design spec §3.18.4, item 1). The
        // protocol's `display_text()` is the MODEL-facing summary — it is
        // appended to a bash result, so it must stay stable and is NOT
        // translated. The UI now branches on the structured `notice.kind` and
        // looks the sentence up, which is what keeps a Chinese UI from showing
        // an English sentence.
        let notice = shadow_protocol::ToolResultNotice::CwdReset {
            dir: "/tmp/proj".to_owned(),
        };
        assert_eq!(
            notice.display_text(),
            "Shell cwd was reset to /tmp/proj",
            "the protocol's model-facing summary is unchanged"
        );
        let app_js = include_str!("../assets/app.js");
        let table = include_str!("../assets/i18n/zh.json");
        assert!(
            app_js.contains("notice.cwdReset") && table.contains("\"notice.cwdReset\""),
            "the UI sentence comes from the table, keyed by the structured kind"
        );
        assert!(
            !app_js.contains("Shell cwd was reset to"),
            "the model-facing sentence is NOT reused as UI wording"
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
            app_js.contains("name.textContent = img.name + \" (\" +")
                || app_js.contains("chip.textContent = img.name"),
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
            app_js.contains("sendButton.setAttribute(\"data-state\", state)")
                && app_js.contains("\"composer.stopAria\"")
                && app_js.contains("\"composer.stoppingAria\"")
                && app_js.contains("\"composer.sendAria\""),
            "the button is one element with four states; its Send/Stop/Stopping \
             names come from the language table (drawn as icons)"
        );
        assert!(
            app_js
                .contains("sendButton.disabled = state === \"disabled\" || state === \"stopping\""),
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
                && app_js.contains("deny.textContent = t(\"approval.deny\")")
                && app_js.contains("allow.textContent = t(\"approval.allow\")"),
            "the card renders Deny / Allow buttons (labels from the language table)"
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
            app_js.contains("pendingApproval.sent = true")
                && app_js.contains("pendingApproval.settled = true"),
            "the card carries the sent/settled split (F-1)"
        );
        assert!(
            app_js.contains("function settleApprovalCard("),
            "one settle sink for the decision frame and the fallback arms (F-1)"
        );
        assert!(
            app_js.contains("pendingApproval.sent")
                && app_js.contains("pendingApproval.settled")
                && app_js.contains("ws.readyState !== WebSocket.OPEN"),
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
            arm.contains("model.closeStreaming()"),
            "the turn_completed arm closes the streaming block (NU-1)"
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
            app_js.contains("question.backlog"),
            "the dialog shows which question of how many is being answered"
        );
    }

    #[test]
    fn test_app_js_approval_card_keyboard_enter_escape_tab() {
        // Design spec §3.13: Enter allows, Esc denies, Tab cycles between the
        // card's own two buttons. A second send path would eventually diverge
        // from the clicks, so all three keys must call the SAME
        // `sendApprovalDecision` the buttons do.
        let app_js = include_str!("../assets/app.js");
        let card = app_js
            .split("card.addEventListener(\"keydown\"")
            .nth(1)
            .expect("the approval card's keyboard arm")
            .split("// Focus the deny button first")
            .next()
            .expect("keyboard body");
        for key in ["\"Enter\"", "\"Escape\"", "\"Tab\""] {
            assert!(
                card.contains(key),
                "the keyboard face handles {key}: {card}"
            );
        }
        assert_eq!(
            card.matches("sendApprovalDecision(").count(),
            2,
            "Enter and Escape ride the buttons' send path (allow + deny), \
             not a second one: {card}"
        );
        assert!(
            card.contains("ev.preventDefault()"),
            "Tab must be trapped inside the card, or focus escapes and the \
             parked turn waits forever: {card}"
        );
        // Settled cards must not keep answering: the card is an audit trace
        // once decided, and re-sending would rewrite that trace.
        assert!(
            card.contains("pendingApproval.settled"),
            "a settled card ignores the keys: {card}"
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
        // The wording lives in the language table (§3.18): the guard asserts
        // the CODES the client looks up, not an English sentence typed into
        // the script — a Chinese page must not show "approvals waiting".
        for needle in ["notice.queueBacklog", "notice.questionBacklog"] {
            assert!(
                app_js.contains(needle),
                "the backlog notice is surfaced through `{needle}`"
            );
        }
        let tables = include_str!("../assets/i18n-tables.js");
        for needle in ["notice.queueBacklog", "notice.questionBacklog"] {
            assert!(
                tables.contains(needle),
                "`{needle}` has wording in both language tables"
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
        // The card is re-projected from data on every change, so "pending" is
        // a function of `settled` rather than a class mutated on a stored node
        // (the old shape held the node, which is exactly what P0-2 broke on).
        assert!(
            app_js.contains(
                "card.className = entry.settled ? \"approval-card\" : \"approval-card pending\""
            ),
            "the settled card is projected without the pending class (NU-6)"
        );
        // Phase 5: the card's status word is translated, but the pending flag
        // is still a DATA projection (`entry.settled`), never a class mutated
        // on a stored node.
        assert!(
            app_js.contains("t(\"approval.\" + entry.outcome)")
                && app_js.contains("t(\"approval.pending\")"),
            "the status word comes from the language table, keyed by the outcome"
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
                    .contains("pushNotice(t(\"notice.waitingApproval\""),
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
        assert_eq!(content_version(b"a"), "af63dc4c8601ec8c");
        assert_eq!(content_version(b""), "cbf29ce484222325");
    }

    #[test]
    fn test_embedded_index_references_versioned_subresources() {
        let assets = WebAssets::embedded();
        let index = assets.get("/").expect("index asset");
        // EVERY non-index asset must be referenced with its content-hash
        // query by whichever document owns it — the index for scripts and
        // stylesheets, the stylesheet for the `@font-face` URLs. Adding an
        // asset without versioning it would silently ship a year-long
        // immutable cache entry keyed by a never-changing URL (webui NU-8).
        // The iteration makes the guard structural, not a name checklist.
        let index_text = index.text().expect("index is text");
        let stylesheet = assets
            .get("/style.css")
            .expect("stylesheet")
            .text()
            .expect("stylesheet is text");
        for (path, asset) in &assets.files {
            if *path == "/" {
                continue;
            }
            let version = content_version(&asset.body);
            let reference = format!("{path}?v={version}");
            assert!(
                index_text.contains(&reference) || stylesheet.contains(&reference),
                "every subresource is referenced with its content version by the \
                 document that owns it: {path}"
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
        // The call_id lookup moved from an object map to a scan over the
        // model's block list. The security property is the same — an
        // untrusted call_id is only ever compared, never used as a key — and
        // the shape that guarantees it is now `findToolBlock`.
        assert!(
            app_js.contains("model.findToolBlock(callId)"),
            "the tool lookup goes through the model's block scan"
        );
        let model_js = include_str!("../assets/model.js");
        let finder = model_js
            .split("function findToolBlock(callId)")
            .nth(1)
            .expect("finder body");
        assert!(
            finder.contains("data.callId === callId"),
            "the call_id is only compared against block data, never used as a \
             prototype-chain key"
        );
        assert!(
            !model_js.contains("Object.create(null)") && !model_js.contains("toolCards["),
            "no object map keyed by an untrusted call_id survives in the model"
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
            app_js.contains("if (callId && model.findToolBlock(callId) !== null) {"),
            "a duplicate tool_call frame cannot orphan the live card"
        );
        assert!(
            app_js.contains("if (!settleToolCard(kind.call_id, kind)) {"),
            "the tool_result arm settles by call_id, with the line fallback"
        );
        assert!(
            app_js.contains("notice.orphanToolFailure")
                && app_js.contains("if (kind.ok === false) {"),
            "an orphan result keys its visible notice on the ok state"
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
            completed.contains("sweepRunningToolCards(settled)"),
            "the turn boundary sweeps unresolved cards to interrupted"
        );
        assert!(
            app_js.contains("block.data.status = \"interrupted\""),
            "the sweep settles to the honest interrupted state"
        );
    }

    #[test]
    fn test_app_js_wires_the_change_card_locator() {
        // The e2e witness drives the rail's reported `call_id` through the
        // renderer, but it wires that path itself. This guard pins the SHIPPED
        // wiring: app.js hands the rail a locate callback, the rail reports the
        // change's call id (never its path), and the renderer exposes the jump.
        let app_js = include_str!("../assets/app.js");
        let rail_js = include_str!("../assets/rail.js");
        let render_js = include_str!("../assets/render.js");
        assert!(
            app_js.contains("onLocateChange: function (callId) {")
                && app_js.contains("renderer.locate(model, block.id)"),
            "the shipped page resolves the call id through the model and jumps"
        );
        assert!(
            rail_js.contains("onLocateChange(change.callId)"),
            "the rail reports the call id, not the path: two edits of one file \
             are two different cards"
        );
        assert!(
            rail_js.contains("typeof change.callId === \"string\""),
            "a card without a call id stays inert instead of becoming a dead button"
        );
        assert!(
            render_js.contains("locate: locate")
                && render_js.contains("function locate(model, blockId)"),
            "the renderer exposes the jump used above"
        );
        assert!(
            render_js.contains("turn.id === expandedTurnId"),
            "the tier must not fold the located turn back on the next frame"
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
            app_js.contains("t(\"tool.result.moreLines\""),
            "the overflow folds into a labelled row (label from the table)"
        );
        assert!(
            app_js.contains("reference.type === \"image\""),
            "an image result renders its media-type line"
        );
        assert!(
            app_js.contains("t(\"tool.result.spilled\""),
            "a spilled result renders its file path line"
        );
        // Argument payloads carry the same flood discipline as results, and
        // now they are capped twice: the collapsed row only ever shows a
        // one-line summary (design spec §3.9 forbids raw JSON there).
        let render_js = include_str!("../assets/render.js");
        assert!(
            render_js.contains("json.length > 120 ? json.slice(0, 120)"),
            "the collapsed row truncates an argument summary with a visible marker"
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
            started.contains("model.findToolBlock(kind.call_id)"),
            "a live card consumes the started frame (it already shows running)"
        );
        assert!(
            started.contains("traceEvent(event)"),
            "without a card the frame goes to the debug drawer, never the transcript"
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
        // The DIALOG's arm, anchored on its own listener: the approval card
        // has an Escape arm too, and a positional split picked whichever came
        // first in the file.
        let dialog = app_js
            .split("dialog.addEventListener(\"keydown\"")
            .nth(1)
            .expect("the question dialog's keyboard arm")
            .split("function closeQuestionDialog")
            .next()
            .expect("keyboard body");
        let escape = dialog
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
            dialog.contains("ev.key === \"Tab\"") && app_js.contains("focusables[0].focus()"),
            "focus enters the dialog and Tab cycles inside it"
        );
        let onclose = app_js
            .split("ws.onclose = function ()")
            .nth(1)
            .expect("onclose body");
        assert!(
            onclose.contains("closeQuestionDialog()") && onclose.contains("notice.questionClosed"),
            "a disconnect closes the dialog: its answer needs a live socket"
        );
    }

    #[test]
    fn test_index_html_labels_and_live_region() {
        let index = include_str!("../assets/index.html");
        // The accessible name now comes from the language table (data-i18n-attr),
        // with the inline Chinese value as the no-script fallback. The property
        // that matters is unchanged: the field HAS an accessible name.
        assert!(
            index.contains(
                "data-i18n-attr=\"placeholder:composer.placeholder;aria-label:composer.message\""
            ),
            "the message input carries an accessible name (webui NU-7), localized"
        );
        assert!(
            index.contains("data-i18n-attr=\"placeholder:composer.placeholder"),
            "the placeholder is localized through the same table"
        );
        // The live region is the hidden LABEL, not the control: the dot is
        // also the retry button, and `role="status"` on a button erases its
        // button role for assistive tech. What NU-7 needs is that state
        // changes are announced — that is the label's job.
        let conn_label = index
            .split("id=\"conn-label\"")
            .nth(1)
            .expect("conn-label element")
            .split('\n')
            .next()
            .expect("element line");
        assert!(
            conn_label.contains("role=\"status\""),
            "the connection state is a live region (webui NU-7)"
        );
        let conn_button = index
            .split("id=\"conn-state\"")
            .nth(1)
            .expect("conn-state element")
            .split('>')
            .next()
            .expect("element attributes");
        assert!(
            !conn_button.contains("role=\"status\""),
            "the retry control keeps its button role: the live region is the label"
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
        // Phase 4 replaced the single `--bg` light-dark() variable with the
        // full paired token table (design spec §2). The property worth pinning
        // survives the rewrite: a surface token exists in BOTH themes and
        // nothing consumes an undeclared colour.
        assert!(
            style.contains("--bg-canvas: #ffffff;")
                && style.contains("html[data-theme=\"dark\"]")
                && style.contains("--bg-canvas: #121417;"),
            "the canvas token is declared once per theme, in a pair"
        );
        assert!(
            style.contains("background: var(--bg-canvas);"),
            "the page consumes the token, not a literal colour"
        );
        assert!(
            style.contains("#attachments:not(:empty)") && style.contains("flex-basis: 100%;"),
            "a non-empty attachment tray takes its own full row (webui WU-7)"
        );
        assert!(
            style.contains(".tool-card.running"),
            "the tool card carries the pending highlight like the approval card"
        );
        // One card system: both cards read the SAME token names, so a retouch
        // cannot leave them visually divergent. Phase 4 renamed the tokens
        // (--card-pending-border/-bg → --warn/--warn-soft) but kept the rule.
        assert!(
            style.contains(".approval-card.pending { border-color: var(--warn); }")
                && style.contains(".tool-card.running {"),
            "both cards carry a pending face"
        );
        assert!(
            style.matches(".tool-card.running {").count() == 1
                && style.contains("border-color: var(--warn);"),
            "both pending faces consume the one warn token"
        );
    }
}

#[cfg(test)]
mod empty_state_tests {
    //! Phase 0 empty state (design spec §5): the transcript is empty until the
    //! first event, and a bare empty box reads as a broken page. The state is
    //! a first-paint affordance, not a timeline row — it must leave the DOM the
    //! moment real content lands, or it would sit above the conversation and be
    //! counted as one of the `MAX_NODES` rows.

    #[test]
    fn test_index_html_carries_the_empty_state() {
        let index = include_str!("../assets/index.html");
        assert!(
            index.contains("id=\"empty-state\""),
            "the served document must carry the empty state"
        );
        // The text lives in the document, not in app.js: a script-less paint
        // (or a slow script) must still show something.
        let start = index.find("id=\"empty-state\"").expect("empty state");
        let tail = &index[start..];
        assert!(
            tail.contains("empty-title") && tail.contains("empty-hint"),
            "the empty state carries a title and a hint"
        );
    }

    #[test]
    fn test_app_js_empty_state_cleared_on_first_content() {
        // The removal moved into the renderer (one place that writes the
        // transcript), so a new block kind cannot forget it: `draw()` calls
        // `clearEmpty()` before reconciling any non-empty window.
        let render_js = include_str!("../assets/render.js");
        assert!(
            render_js.contains("function clearEmpty()"),
            "the empty state needs a single removal face"
        );
        assert_eq!(
            render_js.matches("clearEmpty();").count(),
            1,
            "exactly one call site — the draw path that reconciles content"
        );
        let draw = render_js
            .split("function draw()")
            .nth(1)
            .expect("draw body")
            .split("\n    }")
            .next()
            .expect("draw scope");
        assert!(
            draw.contains("clearEmpty();"),
            "the draw path clears the hint before reconciling turns"
        );
        // The removal must be scoped to the transcript: an id lookup alone
        // would also match a copy living outside it.
        let remover = render_js
            .split("function clearEmpty()")
            .nth(1)
            .expect("remover body")
            .split("\n    }")
            .next()
            .expect("remover scope");
        assert!(
            remover.contains("parentNode === transcript"),
            "the remover only detaches a hint that belongs to the transcript"
        );
    }

    #[test]
    fn test_style_css_empty_state_does_not_overflow() {
        let style = include_str!("../assets/style.css");
        // Anchored at a line start: `#transcript > #empty-state {` is a
        // different rule that happens to contain this substring, and matching
        // it would inspect the wrong declaration block.
        let block = style
            .split("\n#empty-state {")
            .nth(1)
            .expect("empty-state rule")
            .split('}')
            .next()
            .expect("rule body");
        // Measured defect: content-box min-height:100% plus padding pushed the
        // block past the viewport (bottom 910 on a 900px window) and the
        // centering landed off-axis.
        // Phase 4 moved `box-sizing: border-box` to the universal selector
        // (every element needs it, not just this block). The property that
        // matters is unchanged: the empty state's height INCLUDES its padding.
        assert!(
            block.contains("min-height: 100%")
                && include_str!("../assets/style.css").contains("* { box-sizing: border-box; }"),
            "min-height:100% plus padding only stays inside the scroller with \
             border-box sizing"
        );
        assert!(
            block.contains("min-height: 100%"),
            "the hint centers within the full transcript height"
        );
    }
}

#[cfg(test)]
mod timeline_model_tests {
    //! Phase 2 timeline model: the transcript is data (turns → blocks) and the
    //! DOM is reconciled against it by key. The properties pinned here are the
    //! ones the old node-count design broke: control state survives a trim,
    //! reasoning is a first-class block, and a trim is never silent.

    fn model_js() -> &'static str {
        include_str!("../assets/model.js")
    }

    fn render_js() -> &'static str {
        include_str!("../assets/render.js")
    }

    #[test]
    fn test_model_holds_turns_and_blocks_not_dom_nodes() {
        let src = model_js();
        // The model is pure data: no document access at all, which is what
        // lets control-plane state outlive any DOM trim.
        for forbidden in ["document.", "createElement", "appendChild", "textContent"] {
            assert!(
                !src.contains(forbidden),
                "the model must not touch the DOM (`{forbidden}` found)"
            );
        }
        assert!(
            src.contains("function makeTurn(") && src.contains("function makeBlock("),
            "turns and blocks are the two model units"
        );
        assert!(
            src.contains("windowTurns: 30"),
            "the rendered window is a turn count, not a DOM node count"
        );
    }

    #[test]
    fn test_disclosure_overrides_are_scoped_to_the_sessions_id() {
        // Turn ids restart at `turn-1` per conversation, so the renderer keys
        // its per-turn overrides by the session the model names; a replay of
        // another session is what tells it to drop them. Both halves of the
        // hand-off are pinned: the model carries the key, the replay sets it.
        let app_js = include_str!("../assets/app.js");
        assert!(
            model_js().contains("session: function ()")
                && render_js().contains("function syncSession(model)"),
            "the model names its session and the renderer reads it"
        );
        assert!(
            app_js.matches("model.reset(sessionId)").count() == 2,
            "both replay arms (the window and its error path) name the session, \
             so a switch cannot inherit the previous conversation's disclosure"
        );
        assert!(
            render_js().contains("expandedTurns = {};"),
            "a session change drops the overrides"
        );
    }

    #[test]
    fn test_control_plane_state_carries_no_node_handles() {
        let app_js = include_str!("../assets/app.js");
        // P0-2's mechanism: the approval entry used to hold `root`, `status`
        // and `actions` nodes, so a trimmed node left `settled === false`
        // blocking every later ask. The entry is now pure data.
        let entry = app_js
            .split("pendingApproval = {")
            .nth(1)
            .expect("approval entry literal")
            .split("};")
            .next()
            .expect("entry scope");
        for forbidden in ["root:", "status:", "actions:"] {
            assert!(
                !entry.contains(forbidden),
                "the approval entry must not hold a `{forbidden}` node handle"
            );
        }
        assert!(
            entry.contains("tool:") && entry.contains("sent:") && entry.contains("settled:"),
            "the entry carries data only: tool, sent, settled"
        );
        // The card is projected into a slot OUTSIDE the scrollable transcript.
        let index = include_str!("../assets/index.html");
        assert!(
            index.contains("id=\"approval-slot\""),
            "the approval slot exists"
        );
        let slot_at = index.find("id=\"approval-slot\"").expect("slot");
        let transcript_end = index.find("</section>").expect("transcript end");
        assert!(
            slot_at > transcript_end,
            "the slot sits after the transcript, so a window trim cannot take it"
        );
    }

    #[test]
    fn test_reasoning_is_a_first_class_block() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("event.type === \"reasoning_delta\"")
                && app_js.contains("model.appendText(\"reasoning\""),
            "reasoning deltas grow ONE reasoning block instead of one row each"
        );
        assert!(
            app_js.contains("event.type === \"reasoning_text\""),
            "the whole-block reasoning form has its own arm"
        );
        let render = render_js();
        assert!(
            render.contains("function summarize(") && render.contains("function buildReasoning("),
            "the renderer folds reasoning to a summary line"
        );
        // The summary advances per completed paragraph, not per character.
        let summarizer = render
            .split("function summarize(")
            .nth(1)
            .expect("summarizer")
            .split("\n  }")
            .next()
            .expect("scope");
        assert!(
            summarizer.contains("split(/\\r?\\n(?:[\\t ]*\\r?\\n)+/)"),
            "the summary is taken from the last completed paragraph"
        );
    }

    #[test]
    fn test_trim_is_a_turn_window_and_is_visible() {
        let render = render_js();
        assert!(
            render.contains("function reconcileFoldedHead("),
            "a folded head row exists"
        );
        assert!(
            render.contains("t(\"turn.folded\", { count: hidden })"),
            "the row names how many turns were folded away (through the table)"
        );
        assert!(
            !render.contains("MAX_NODES"),
            "no node-count trim survives in the renderer"
        );
        let model = model_js();
        assert!(
            model.contains("function windowed()"),
            "the window is computed by the model"
        );
    }

    #[test]
    fn test_scroll_follows_only_while_at_bottom() {
        let render = render_js();
        assert!(
            render.contains("var FOLLOW_SLACK_PX = 40") && render.contains("function isAtBottom()"),
            "follow intent is derived from the distance to the bottom"
        );
        // The scroll listener is the ONLY place the flag changes, and growth
        // only scrolls when the flag holds.
        assert!(
            render.contains("transcript.addEventListener(\"scroll\""),
            "reader movement updates the follow intent"
        );
        let draw = render
            .split("function draw()")
            .nth(1)
            .expect("draw body")
            .split("\n    }")
            .next()
            .expect("draw scope");
        assert!(
            draw.contains("if (follow) {"),
            "growth scrolls to the bottom only while following"
        );
    }

    #[test]
    fn test_streaming_is_batched_per_frame() {
        let render = render_js();
        assert!(
            render.contains("requestAnimationFrame(draw)"),
            "reconciliation is batched into one animation frame"
        );
        // The old renderer read scrollHeight after every append, forcing a
        // synchronous layout per token. Now it appears exactly twice in code:
        // the bottom check and the follow-scroll itself — never inside a
        // per-block patch.
        let scroll_reads = render
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .filter(|line| line.contains("scrollHeight"))
            .count();
        assert_eq!(
            scroll_reads, 4,
            "scrollHeight is read for the bottom check, the follow scroll and \
             the two back-to-bottom reads only, never per append"
        );
        let patch = render
            .split("function patch(node, block)")
            .nth(1)
            .expect("patch body")
            .split("\n    }")
            .next()
            .expect("patch scope");
        assert!(
            !patch.contains("scrollHeight"),
            "patching a block never measures the scrollport"
        );
        let schedule = render
            .split("function schedule(model)")
            .nth(1)
            .expect("schedule body");
        assert!(
            schedule.contains("if (scheduled) {") && schedule.contains("return;"),
            "a second mutation in the same frame coalesces instead of drawing"
        );
    }

    #[test]
    fn test_reconciliation_keys_patch_instead_of_rebuild() {
        let render = render_js();
        assert!(
            render.contains("data-block-id") && render.contains("data-turn-id"),
            "blocks and turns carry stable keys"
        );
        let reconcile = render
            .split("function reconcileBlocks(container, blocks)")
            .nth(1)
            .expect("reconcile body");
        assert!(
            reconcile.contains("querySelector('[data-block-id=\"' + block.id + '\"]')"),
            "an existing node is looked up by key"
        );
        assert!(
            reconcile.contains("patch(node, block)"),
            "an existing node is patched, not rebuilt"
        );
    }

    #[test]
    fn test_tool_row_keeps_raw_json_out_of_the_collapsed_state() {
        let render = render_js();
        let summary = render
            .split("function toolSummary(block)")
            .nth(1)
            .expect("summary body")
            .split("\n  }")
            .next()
            .expect("scope");
        assert!(
            summary.contains("json.length > 120 ? json.slice(0, 120)"),
            "the collapsed row only ever shows a truncated one-line summary"
        );
        // The expandable body exists, so the raw payload is still reachable.
        // Its three-state contract (`auto` follows the tier, a click records
        // the reader's choice) replaced the old boolean `hidden` flip.
        assert!(
            render.contains("root.setAttribute(\"data-open\", \"auto\")")
                && render.contains(
                    "root.getAttribute(\"data-open\") === \"true\" ? \"false\" : \"true\""
                ),
            "the tool row expands to show the body"
        );
    }
}

#[cfg(test)]
mod history_replay_tests {
    //! Phase 3: the sidebar and the history replay. The behavioural witnesses
    //! for these live in `shadow-server`'s CDP suite (a real browser against a
    //! real store); what is pinned here are the STRUCTURAL properties that
    //! would let that behaviour rot silently — one token site, no HTML
    //! interpretation of disk-sourced strings, and an ordering guarantee the
    //! replay depends on.

    fn index_html() -> &'static str {
        include_str!("../assets/index.html")
    }

    fn sessions_js() -> &'static str {
        include_str!("../assets/sessions.js")
    }

    fn app_js() -> &'static str {
        include_str!("../assets/app.js")
    }

    #[test]
    fn test_index_html_declares_the_session_sidebar() {
        let index = index_html();
        assert!(
            index.contains("id=\"sidebar\"") && index.contains("id=\"session-list\""),
            "the sidebar and its list container are in the document, not built by script"
        );
        assert!(
            index.contains("aria-label=\"sessions\"") && index.contains("aria-label=\"会话列表\""),
            "both the region and the list carry accessible names"
        );
        // Load order is the dependency order: app.js consumes ShadowSessions,
        // so it must be declared after it.
        let sessions_at = index.find("/sessions.js").expect("sessions.js referenced");
        let app_at = index.find("/app.js").expect("app.js referenced");
        assert!(
            sessions_at < app_at,
            "sessions.js loads before app.js (app.js calls ShadowSessions.create)"
        );
    }

    #[test]
    fn test_sessions_js_has_no_inner_html_and_one_http_helper() {
        let src = sessions_js();
        // A session title comes from a file on disk. Interpreting any of it as
        // HTML is an injection face, so the sidebar only ever writes text.
        assert!(
            !src.contains("innerHTML") && !src.contains("outerHTML"),
            "the sidebar must never interpret disk-sourced strings as HTML"
        );
        assert!(
            src.contains("textContent"),
            "rows are built from text nodes"
        );
        // One URL builder + one fetch call site: the token is added in exactly
        // one place, so no face can slip a request past the gate.
        assert_eq!(
            src.matches("fetch(").count(),
            1,
            "exactly one fetch call site (the token site is the URL builder)"
        );
        assert_eq!(
            src.matches("token=").count(),
            1,
            "the token is appended in exactly one place"
        );
        assert!(
            src.contains("credentials: \"omit\""),
            "history requests never ride cookies"
        );
    }

    #[test]
    fn test_sessions_js_marks_the_current_session_row() {
        let src = sessions_js();
        // The client must be able to tell the session it is DRIVING from one
        // it is merely looking at, or clicking a row cannot decide whether to
        // adopt it.
        assert!(
            src.contains("aria-current"),
            "the driven row is marked for both sighted and assistive readers"
        );
        assert!(
            src.contains("current_session_id"),
            "the marker comes from the server's own fact, not a local guess"
        );
        // Fallback order must match the CLI picker: title, then first prompt,
        // then the id. A row always renders something.
        let title = src
            .split("function rowTitle(row)")
            .nth(1)
            .expect("rowTitle")
            .split("function rowMeta")
            .next()
            .expect("rowTitle body");
        let title_at = title.find("row.title").expect("title first");
        let prompt_at = title.find("row.first_prompt").expect("prompt second");
        let id_at = title.find("row.id").expect("id last");
        assert!(
            title_at < prompt_at && prompt_at < id_at,
            "fallback order is title → first_prompt → id"
        );
        assert!(
            src.contains("row.degraded"),
            "a degraded row still lists and says why"
        );
    }

    #[test]
    fn test_app_js_replays_history_before_live_frames() {
        let src = app_js();
        // Replay must be issued on open, before any frame is applied.
        let onopen = src
            .split("ws.onopen = function ()")
            .nth(1)
            .expect("onopen arm")
            .split("ws.onmessage")
            .next()
            .expect("onopen body");
        assert!(
            onopen.contains("replay("),
            "the socket open path replays the file window"
        );
        assert!(
            onopen.contains("sessions.load()"),
            "the sidebar is refreshed on every (re)connection"
        );
        // A frame that lands mid-replay is buffered, not applied: applying it
        // would be wiped by the replay's reset, or drawn twice.
        assert!(
            src.contains("pendingFrames.push(event)"),
            "frames arriving during a replay are buffered"
        );
        // The buffer drains in arrival order once a rebuild lands. The drain
        // is ONE function both rebuild paths call (the replay and the older-
        // page load), so the guard names it rather than counting
        // `replayInFlight = false;` occurrences — that count broke the moment
        // a second rebuild path existed, without the property changing.
        let drain = src
            .split("function drainPending()")
            .nth(1)
            .expect("drain function")
            .split("\n  }")
            .next()
            .expect("drain body");
        assert!(
            drain.contains("pendingFrames.shift()"),
            "the buffer drains in arrival order once the replay lands"
        );
        assert_eq!(
            src.matches("drainPending();").count(),
            2,
            "both rebuild paths (initial replay, older page) drain through it"
        );
    }

    #[test]
    fn test_model_supports_reset_and_turn_replacement() {
        let src = include_str!("../assets/model.js");
        for name in [
            "function reset(",
            "function removeTurn(",
            "function findTurn(",
        ] {
            assert!(src.contains(name), "the model exposes `{name}`");
        }
        let reset = src
            .split("function reset(sessionId)")
            .nth(1)
            .expect("reset body")
            .split("function removeTurn")
            .next()
            .expect("reset scope");
        assert!(
            reset.contains("timeline.turns = []") && reset.contains("timeline.current = null"),
            "reset drops both the turn list and the running pointer (a stale pointer \
             would let the next frame append to a turn that no longer exists)"
        );
        // The model is still pure data after gaining these.
        for forbidden in ["document.", "createElement", "textContent"] {
            assert!(
                !src.contains(forbidden),
                "reset/removeTurn must not make the model touch the DOM (`{forbidden}`)"
            );
        }
    }

    #[test]
    fn test_app_js_replay_skips_unknown_events() {
        let src = app_js();
        // The replay path takes a flag; the unknown-event row is LIVE only.
        assert!(
            src.contains("function handleEvent(event, replay)"),
            "the event chain knows which mode it is in"
        );
        let fallback = src
            .split("} else if (event.seq !== undefined")
            .nth(1)
            .expect("unknown-event arm")
            .split("pushNotice")
            .next()
            .expect("arm guard");
        assert!(
            fallback.contains("!replay"),
            "the `[seq] type` diagnostic row is suppressed during replay"
        );
        // Control-plane arms are history during replay: opening the approval
        // slot or a question dialog for a decision already made would show a
        // pending-looking card with no way to answer it.
        for arm in [
            "event.type === \"permission_request\" && kind.decision === \"ask\"",
            "event.type === \"permission_granted\"",
            "event.type === \"permission_denied\"",
        ] {
            let at = src.find(arm).expect("control-plane arm");
            let guard = &src[at..(at + arm.len() + 40).min(src.len())];
            assert!(
                guard.contains("!replay"),
                "`{arm}` is guarded against the replay path"
            );
        }
    }

    #[test]
    fn test_app_js_tops_up_from_the_replay_anchor() {
        let src = app_js();
        assert!(
            src.contains("topUp()"),
            "the turn boundary tops up from the file"
        );
        let top_up = src
            .split("function topUp()")
            .nth(1)
            .expect("topUp body")
            .split("function connect()")
            .next()
            .expect("topUp scope");
        assert!(
            top_up.contains("after: replayAnchor"),
            "paging uses the FILE seq anchor, never a wire seq"
        );
        assert!(
            top_up.contains("last_seq"),
            "the anchor advances to what the server reported, not to a local guess"
        );
        assert!(
            top_up.contains("has_more_after"),
            "a window that is not the whole gap keeps paging instead of truncating"
        );
        // The anchor is set from the replay response, not from a frame seq.
        let replay = src
            .split("function replay(sessionId)")
            .nth(1)
            .expect("replay body")
            .split("function topUpApply")
            .next()
            .expect("replay scope");
        assert!(
            replay.contains("body.last_seq"),
            "the anchor comes from the window response's `last_seq`"
        );
        assert!(
            !replay.contains("event.seq"),
            "a replayed event's seq is not used as an anchor"
        );
    }
}

#[cfg(test)]
mod plugin_face_tests {
    //! The four extension-diagnostic frames the Web UI used to drop on the
    //! floor. `handleEvent` consumed 20 event types and every other kind fell
    //! into `traceEvent`, which renders nothing unless the debug drawer is
    //! open — so a reader could not tell a configured Lua plugin or language
    //! server from one that never fired. These pins hold each dedicated arm in
    //! place and hold the two security-relevant projections: the envelope never
    //! reaches the transcript, and the Lua run report never carries its error
    //! body or terminal text (the TUI contract's rule, applied to this face).

    #[test]
    fn test_app_js_renders_hook_feedback_row() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("event.type === \"hook_context_injected\""),
            "the hook feedback frame has its own arm"
        );
        assert!(
            app_js.contains("pushHookFeedbackNotice(kind)"),
            "the arm routes through the projection helper"
        );
        // The body is model-facing; the envelope must be stripped before any
        // line reaches the transcript.
        assert!(
            app_js.contains("REMINDER_OPEN") && app_js.contains("REMINDER_CLOSE"),
            "the envelope halves are recognized for stripping"
        );
        // The additional-context stem is `… from <label>:<body>` (bare colon).
        // The parser must split at the FIRST colon — not the Rust-side `": "`
        // probe, which never matches this shape and would latch onto a colon
        // inside the body instead, truncating the label and losing body text.
        assert!(
            app_js.contains("var colon = afterContext.indexOf(\":\");"),
            "the context stem splits at the first bare colon, matching the producer"
        );
        assert!(
            app_js.contains("unpackReminder(kind.content)"),
            "the hook arm strips the envelope from the body it renders"
        );
        // The plugin attribution comes from the stem the producer stamped,
        // falling back to the event's own hook field — never the event name
        // alone, or every plugin on one event renders identically.
        assert!(
            app_js.contains("var attribution = unpacked.label || kind.hook || \"?\""),
            "the row names the plugin, not just the event"
        );
    }

    #[test]
    fn test_app_js_renders_lsp_diagnostics_row() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("event.type === \"lsp_diagnostics_injected\""),
            "the LSP diagnostics frame has its own arm"
        );
        assert!(
            app_js.contains("notice.lspDiagnostics")
                && app_js.contains("notice.lspDiagnosticsBare"),
            "both the summarised and the bare headline come from the language table"
        );
        assert!(
            app_js.contains("Array.isArray(kind.preview)"),
            "the entry preview is guarded on its array shape"
        );
    }

    #[test]
    fn test_app_js_lua_report_shows_cost_shape_only() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("event.type === \"lua_run_report\""),
            "the Lua run report frame has its own arm"
        );
        // Contract: only the classification and the cost shape render. The error
        // body and the script's terminal text are post-mortem material. The
        // assertions scope to THIS arm's body — `kind.error_kind` elsewhere
        // would satisfy a whole-file `contains("kind.error")` and the guard
        // would pass while the body leaked.
        let start = app_js
            .find("event.type === \"lua_run_report\"")
            .expect("the arm is present");
        let end = app_js[start..]
            .find("} else if (event.type === \"hook_failed\")")
            .map(|offset| start + offset)
            .expect("the arm ends before the next one");
        let arm = &app_js[start..end];
        assert!(
            !arm.contains("terminal_output") && !arm.contains("kind.error,"),
            "neither the terminal text nor the raw error body renders: {arm}"
        );
        assert!(
            arm.contains("notice.pluginRunCost") && arm.contains("notice.pluginRun"),
            "the cost line and its no-duration form come from the language table"
        );
    }

    #[test]
    fn test_app_js_renders_hook_failed_row() {
        let app_js = include_str!("../assets/app.js");
        assert!(
            app_js.contains("event.type === \"hook_failed\""),
            "the hook failure frame has its own arm"
        );
        assert!(
            app_js.contains("notice.hookFailed"),
            "the failure row comes from the language table"
        );
    }

    #[test]
    fn test_app_js_extension_frames_precede_the_trace_fallback() {
        let app_js = include_str!("../assets/app.js");
        // The arms must sit BEFORE the catch-all, or the fallback swallows them
        // and the whole change is dead code that still compiles.
        let fallback = app_js
            .find("} else if (event.seq !== undefined && !replay) {")
            .expect("the trace fallback is present");
        for needle in [
            "event.type === \"hook_context_injected\"",
            "event.type === \"lsp_diagnostics_injected\"",
            "event.type === \"lua_run_report\"",
            "event.type === \"hook_failed\"",
        ] {
            let at = app_js
                .find(needle)
                .unwrap_or_else(|| panic!("missing arm: {needle}"));
            assert!(
                at < fallback,
                "the `{needle}` arm must precede the trace fallback"
            );
        }
    }
}
