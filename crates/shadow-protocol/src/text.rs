//! User-facing text projections (single source): the `1 error` / `N errors`
//! convention shared by every notice/tool surface (the LSP diagnostics
//! headline, the `lsp` tool result summary, the TUI diff digest), and the
//! operator-facing view of a model-facing tool result.
//!
//! Hand-rolled per-surface copies drift into divergent conventions — this is
//! the one place each wording/projection is decided.

/// Renders a hook's operator-facing attribution from its stored label.
///
/// The stored label is a MACHINE coordinate, not a name: a config-assembled
/// hook carries its config path (`hooks.post_tool_use`), and a Lua plugin
/// carries an absolute script path. Rendered verbatim on a timeline row, the
/// first repeats the event name the row already states and the second names
/// the operator's directory layout instead of the plugin. Worse, both are
/// identical across hooks on the same event, so a session with three
/// `post_tool_use` hooks could not say which one ran.
///
/// - `hooks.<event>` → `config` (the layer, not the per-event path — the event
///   is already on the row, and the config path is what identifies the kind);
/// - a Lua module label (`<module>` or `<module>#<hook>`) is already the
///   operator-facing name the loader derived from the plugin directory;
/// - an operator-set config `name` (`[hooks.<event>] name = "lint"`) is
///   kept verbatim — it is the one coordinate the OPERATOR chose, so the
///   projection must not rewrite it the way it rewrites the config path;
/// - anything else is an in-code label and is kept verbatim.
#[must_use]
pub fn hook_attribution(label: &str) -> String {
    if let Some(event) = label.strip_prefix("hooks.") {
        // A legacy absolute-path label from an older build: keep its module
        // directory so a resumed session's replayed rows still name the
        // plugin rather than the machine.
        return if event.contains('/') || event.contains('\\') {
            std::path::Path::new(event)
                .parent()
                .and_then(std::path::Path::file_name)
                .and_then(std::ffi::OsStr::to_str)
                .map_or_else(|| label.to_owned(), str::to_owned)
        } else {
            "config".to_owned()
        };
    }
    let legacy_lua_prefix = "lua:";
    if let Some(path) = label.strip_prefix(legacy_lua_prefix) {
        // `lua:<absolute script path>` from an older build (before the loader
        // switched to module names): name the plugin directory, not the path.
        return std::path::Path::new(path)
            .parent()
            .and_then(std::path::Path::file_name)
            .and_then(std::ffi::OsStr::to_str)
            .map_or_else(|| label.to_owned(), str::to_owned);
    }
    label.to_owned()
}

/// Formats a count with its noun: singular for exactly one
/// (`1 error`), plural otherwise (`0 errors`, `2 errors`).
#[must_use]
pub fn count_phrase(count: usize, singular: &str, plural: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural}")
    }
}

/// The data-boundary marker wrapping untrusted external content (contract
/// 033). Content read from disk, command output or MCP results enters the
/// MODEL context as data, never as instructions — one marker for every
/// source, and the model's defense directives key on this exact spelling.
///
/// It lives here, next to the event vocabulary, because every renderer that
/// shows a tool result must be able to RECOGNIZE the envelope in order to
/// strip it from the operator-facing view: a renderer cannot depend on the
/// sanitize pipeline whose output it is projecting.
pub const EXTERNAL_DATA_BOUNDARY: &str = "<external-data>";

/// The findings-prefix stem the wrap pipeline writes over a block whose
/// invisible characters were stripped (`[suspicious content stripped: …]`).
/// Shared so a display projection can recognize the prefix LINE without
/// duplicating the wording.
pub const SUSPICIOUS_CONTENT_PREFIX: &str = "[suspicious content ";

/// Projects a MODEL-facing tool result body onto its OPERATOR-facing form by
/// removing the contract-033 envelope's own two marker lines.
///
/// The envelope is addressed to the model; rendering it verbatim made a
/// plain `ls` show `<external-data>` as its summary row and four marker
/// lines in the expanded card. Nothing else is touched:
///
/// - the findings prefix line (`[suspicious content …]`) is KEPT — it
///   reports a real neutralization event;
/// - a marker line the CONTENT carried is kept as the wrap pipeline left it
///   (stamped `[content-embedded boundary marker neutralized]`, which is not
///   an exact marker match), because it is part of what the command printed;
/// - text that carries no head envelope is returned unchanged, so a
///   non-external tool result containing a marker line is never mutilated.
///
/// Trailing blank lines are dropped: they are line-terminator artifacts of
/// command output, not content (the same rule every result renderer already
/// applies when counting preview lines).
#[must_use]
pub fn display_result_body(text: &str) -> String {
    let is_marker = |line: &str| line.trim() == EXTERNAL_DATA_BOUNDARY;
    let lines: Vec<&str> = text.lines().collect();
    // Head envelope: the marker stands alone on line 0, or directly under a
    // findings prefix line.
    let head = if lines.first().is_some_and(|line| is_marker(line)) {
        Some(0)
    } else if lines.len() > 1
        && lines[0].trim().starts_with(SUSPICIOUS_CONTENT_PREFIX)
        && is_marker(lines[1])
    {
        Some(1)
    } else {
        None
    };
    let Some(head) = head else {
        return text.to_owned();
    };
    let mut body: Vec<&str> = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != head)
        .map(|(_, line)| *line)
        .collect();
    // Closing envelope: the LAST marker line. Content-borne markers cannot
    // match (the wrap pipeline stamps them), and anything trailing it is
    // harness text (the cwd-reset notice twin) or blank padding.
    if let Some(tail) = body.iter().rposition(|line| is_marker(line)) {
        body.remove(tail);
    }
    while body.last().is_some_and(|line| line.trim().is_empty()) {
        body.pop();
    }
    body.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{EXTERNAL_DATA_BOUNDARY, count_phrase, display_result_body, hook_attribution};

    #[test]
    fn test_count_phrase_singular_plural_forms() {
        assert_eq!(count_phrase(0, "error", "errors"), "0 errors");
        assert_eq!(count_phrase(1, "error", "errors"), "1 error");
        assert_eq!(count_phrase(2, "error", "errors"), "2 errors");
        // The generic-noun plural form (a different word, not a suffix).
        assert_eq!(count_phrase(1, "definition", "results"), "1 definition");
        assert_eq!(count_phrase(5, "definition", "results"), "5 results");
    }

    #[test]
    fn test_display_result_body_strips_envelope() {
        let wrapped = format!("{EXTERNAL_DATA_BOUNDARY}\nhello\n{EXTERNAL_DATA_BOUNDARY}");
        assert_eq!(display_result_body(&wrapped), "hello");
    }

    #[test]
    fn test_display_result_body_strips_envelope_with_trailing_notice() {
        // The bash cwd-reset shape: the harness notice rides AFTER the
        // envelope, so the display projection must still find the closing
        // marker and keep the notice as body text.
        let wrapped = format!(
            "{EXTERNAL_DATA_BOUNDARY}\n/tmp/x\n{EXTERNAL_DATA_BOUNDARY}\nShell cwd was reset to /tmp"
        );
        assert_eq!(
            display_result_body(&wrapped),
            "/tmp/x\nShell cwd was reset to /tmp"
        );
    }

    #[test]
    fn test_display_result_body_keeps_findings_prefix() {
        // The prefix line reports a REAL neutralization: the operator keeps
        // seeing it, only the envelope pair goes away.
        let wrapped = format!(
            "[suspicious content stripped: bidi_override(x1)]\n{EXTERNAL_DATA_BOUNDARY}\nbody\n{EXTERNAL_DATA_BOUNDARY}"
        );
        assert_eq!(
            display_result_body(&wrapped),
            "[suspicious content stripped: bidi_override(x1)]\nbody"
        );
    }

    #[test]
    fn test_display_result_body_keeps_content_borne_marker_line() {
        // A command that PRINTED the marker text: the wrap pipeline stamps
        // the embedded line, so it is not an exact marker match and must
        // survive as content.
        let stamped =
            format!("{EXTERNAL_DATA_BOUNDARY} [content-embedded boundary marker neutralized]");
        let wrapped =
            format!("{EXTERNAL_DATA_BOUNDARY}\na\n{stamped}\nb\n{EXTERNAL_DATA_BOUNDARY}");
        assert_eq!(display_result_body(&wrapped), format!("a\n{stamped}\nb"));
    }

    #[test]
    fn test_display_result_body_passes_through_unwrapped_text() {
        // A NON-external tool result that happens to contain a marker line
        // mid-body must never be mutilated: no head envelope, no strip.
        let plain = format!("a\n{EXTERNAL_DATA_BOUNDARY}\nb");
        assert_eq!(display_result_body(&plain), plain);
        assert_eq!(display_result_body("plain text"), "plain text");
        assert_eq!(display_result_body(""), "");
    }

    #[test]
    fn test_display_result_body_drops_trailing_blank_lines() {
        // The double-wrap shape (a stray blank line before the closing
        // marker) no longer occurs, but the projection must be robust: the
        // closing marker is the LAST marker, so the blank padding goes too.
        let wrapped = format!("{EXTERNAL_DATA_BOUNDARY}\nbody\n{EXTERNAL_DATA_BOUNDARY}\n\n");
        assert_eq!(display_result_body(&wrapped), "body");
    }

    #[test]
    fn test_hook_attribution_names_the_plugin_not_the_machine() {
        // Every surface that shows a hook (TUI timeline, /status panel) reads
        // this one projection. Before it, a config hook rendered its own
        // config path (`hooks.post_tool_use`) and a Lua plugin rendered an
        // ABSOLUTE path — so a row named the operator's directory layout
        // instead of the plugin, and two hooks on one event were
        // indistinguishable.
        assert_eq!(hook_attribution("hooks.pre_tool_use"), "config");
        assert_eq!(hook_attribution("hooks.stop"), "config");
        // The loader's current Lua shape: module (optionally `#hook`).
        assert_eq!(hook_attribution("code-quality"), "code-quality");
        assert_eq!(hook_attribution("planning#catchup"), "planning#catchup");
        // Legacy absolute-path labels (pre-module-name builds): a resumed
        // session replays them, and they must still name the plugin.
        assert_eq!(
            hook_attribution("lua:/home/me/.shadow/lua/code-quality/init.lua"),
            "code-quality"
        );
        assert_eq!(
            hook_attribution("hooks./home/me/.shadow/lua/planning/init.lua"),
            "planning"
        );
        // An in-code label is already operator-facing: kept verbatim.
        assert_eq!(
            hook_attribution("subagent-feedback-cap"),
            "subagent-feedback-cap"
        );
        // An operator-set config name is the coordinate the OPERATOR chose:
        // it renders as written, never collapsed to `config` and never
        // mistaken for a path.
        assert_eq!(hook_attribution("lint"), "lint");
        assert_eq!(hook_attribution("web-audit"), "web-audit");
    }

    #[test]
    fn test_display_result_body_handles_empty_envelope() {
        // A command that printed nothing: the envelope stands alone. The
        // projection yields an empty body, never the marker lines.
        let empty = format!("{EXTERNAL_DATA_BOUNDARY}\n{EXTERNAL_DATA_BOUNDARY}");
        assert_eq!(display_result_body(&empty), "");
    }

    #[test]
    fn test_display_result_body_preserves_crlf_free_body_bytes() {
        // Body bytes are preserved verbatim (no trim of meaningful
        // indentation), so a diff or table renders as the command printed it.
        let wrapped =
            format!("{EXTERNAL_DATA_BOUNDARY}\n    indented\n\ttabbed\n{EXTERNAL_DATA_BOUNDARY}");
        assert_eq!(display_result_body(&wrapped), "    indented\n\ttabbed");
    }
}
