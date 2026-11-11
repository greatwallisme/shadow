//! JSON-RPC 2.0 message types for the IDE WebSocket protocol
//! (REQ-SHADOW-049-NOTIFY).

use serde::{Deserialize, Serialize};

/// A JSON-RPC 2.0 message on the IDE WebSocket.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum JsonRpcMessage {
    /// A notification (no `id` field) — the only direction in v1.
    Notification(JsonRpcNotification),
}

/// A JSON-RPC 2.0 notification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    /// Always "2.0".
    pub jsonrpc: String,
    /// Method name.
    pub method: String,
    /// Method parameters.
    #[serde(default)]
    pub params: serde_json::Value,
}

/// Parameters of the `selection_changed` notification.
///
/// `PartialEq` is load-bearing: the cache compares a re-sent snapshot against
/// the cached one to decide whether a DISMISSAL still applies
/// (REQ-SHADOW-049-PILL-DISMISS) — the extension re-broadcasts the current
/// state on every focus change, and an identical re-send must not resurrect a
/// pill the operator threw away.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionChangedParams {
    /// The selected text (empty when `selection.is_empty`).
    pub text: String,
    /// Absolute path of the file.
    pub file_path: String,
    /// `file://` URL of the file.
    #[serde(default)]
    pub file_url: String,
    /// The selection range.
    pub selection: SelectionRange,
}

/// A selection range in the editor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectionRange {
    /// Start position (0-based line, 0-based character).
    pub start: Position,
    /// End position (0-based line, 0-based character).
    pub end: Position,
    /// True when there is no selection (cursor only / file switch).
    #[serde(rename = "isEmpty")]
    pub is_empty: bool,
}

/// A position in the editor (0-based).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position {
    /// 0-based line number.
    pub line: u32,
    /// 0-based character (UTF-16 code unit) offset.
    pub character: u32,
}

impl SelectionChangedParams {
    /// Parse from a JSON-RPC notification params value.
    #[must_use]
    pub fn from_value(value: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }

    /// True when there is an active selection (not just a file open).
    #[must_use]
    pub fn has_selection(&self) -> bool {
        !self.selection.is_empty
    }

    /// True when this notification says "no editor is open at all".
    ///
    /// The extension sends an EMPTY snapshot (`filePath` empty, `isEmpty`)
    /// when the last editor closes — the "switched to nothing" transition the
    /// contract requires, since otherwise the client keeps a closed file as
    /// the current context. Such a snapshot carries no file to inject.
    #[must_use]
    pub fn is_no_editor(&self) -> bool {
        self.file_path.is_empty() && !self.has_selection()
    }

    /// The 1-based start line for display.
    #[must_use]
    pub fn start_line_display(&self) -> u32 {
        self.selection.start.line + 1
    }

    /// The 1-based end line for display.
    #[must_use]
    pub fn end_line_display(&self) -> u32 {
        self.selection.end.line + 1
    }

    /// How many lines this selection covers, as a 1-based CLOSED range.
    ///
    /// The pill, the timeline digest and the injected block must agree on this
    /// number (REQ-SHADOW-049-PILL): computing `end - start` in one place and
    /// `end - start + 1` in another is how a "12 lines" pill ends up beside an
    /// 11-line block. A file-only snapshot (`isEmpty`) covers one line — the
    /// cursor's own.
    #[must_use]
    pub fn selection_line_count(&self) -> u32 {
        self.selection
            .end
            .line
            .saturating_sub(self.selection.start.line)
            + 1
    }

    /// Short display: `<file-name>` or `<file-name>:<start>-<end>`.
    #[must_use]
    pub fn display_summary(&self) -> String {
        let name = std::path::Path::new(&self.file_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&self.file_path);
        if self.has_selection() {
            format!(
                "{}:{}-{}",
                name,
                self.start_line_display(),
                self.end_line_display()
            )
        } else {
            name.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_notification() -> serde_json::Value {
        serde_json::json!({
            "jsonrpc": "2.0",
            "method": "selection_changed",
            "params": {
                "text": "fn main() {}",
                "filePath": "/home/user/project/src/main.rs",
                "fileUrl": "file:///home/user/project/src/main.rs",
                "selection": {
                    "start": { "line": 9, "character": 0 },
                    "end":   { "line": 14, "character": 1 },
                    "isEmpty": false
                }
            }
        })
    }

    // REQ-SHADOW-049-NOTIFY: selection_changed carries text, path, range.
    #[test]
    fn test_selection_changed_parses_full_params() {
        let msg: JsonRpcNotification =
            serde_json::from_value(sample_notification()).expect("parses");
        assert_eq!(msg.jsonrpc, "2.0");
        assert_eq!(msg.method, "selection_changed");
        let params = SelectionChangedParams::from_value(&msg.params).expect("params");
        assert_eq!(params.text, "fn main() {}");
        assert_eq!(params.file_path, "/home/user/project/src/main.rs");
        assert!(!params.selection.is_empty);
        assert_eq!(params.selection.start.line, 9);
        assert_eq!(params.selection.end.line, 14);
    }

    // REQ-SHADOW-049-NOTIFY: isEmpty=true means file-only, no selection text.
    #[test]
    fn test_selection_changed_empty_is_file_only() {
        let val = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "selection_changed",
            "params": {
                "text": "",
                "filePath": "/home/user/project/src/lib.rs",
                "fileUrl": "file:///home/user/project/src/lib.rs",
                "selection": {
                    "start": { "line": 0, "character": 0 },
                    "end":   { "line": 0, "character": 0 },
                    "isEmpty": true
                }
            }
        });
        let msg: JsonRpcNotification = serde_json::from_value(val).expect("parses");
        let params = SelectionChangedParams::from_value(&msg.params).expect("params");
        assert!(!params.has_selection());
        assert!(params.text.is_empty());
    }

    // REQ-SHADOW-049-STATUS: display summary shows file name + range.
    #[test]
    fn test_display_summary_with_and_without_selection() {
        let full: JsonRpcNotification =
            serde_json::from_value(sample_notification()).expect("parses");
        let params = SelectionChangedParams::from_value(&full.params).expect("params");
        assert_eq!(params.display_summary(), "main.rs:10-15");

        let empty = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "selection_changed",
            "params": {
                "text": "",
                "filePath": "/home/user/project/src/lib.rs",
                "fileUrl": "",
                "selection": {
                    "start": { "line": 0, "character": 0 },
                    "end":   { "line": 0, "character": 0 },
                    "isEmpty": true
                }
            }
        });
        let msg: JsonRpcNotification = serde_json::from_value(empty).expect("parses");
        let params = SelectionChangedParams::from_value(&msg.params).expect("params");
        assert_eq!(params.display_summary(), "lib.rs");
    }
}
