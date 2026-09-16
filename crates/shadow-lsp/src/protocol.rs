//! LSP protocol surface (contract 202): method vocabulary, request parameter
//! builders and typed result parsing.
//!
//! Position discipline (contract 202 已定决策): the tool boundary is 1-based,
//! the wire is 0-based, and [`Position`] is the ONLY conversion point — no
//! `line - 1` arithmetic may appear anywhere else.

use serde_json::{Map, Value};

/// The JSON-RPC version string used by LSP.
pub const JSONRPC_VERSION: &str = "2.0";

/// JSON-RPC error code for `ContentModified` — the only retried code
/// (contract 202 重试决策).
pub const CONTENT_MODIFIED_CODE: i64 = -32801;

/// JSON-RPC error code for `MethodNotFound`, used when answering a
/// server-to-client request the client does not implement.
pub const METHOD_NOT_FOUND_CODE: i64 = -32601;

// Lifecycle methods.
pub const METHOD_INITIALIZE: &str = "initialize";
pub const NOTIFICATION_INITIALIZED: &str = "initialized";
pub const METHOD_SHUTDOWN: &str = "shutdown";
pub const NOTIFICATION_EXIT: &str = "exit";

// Document synchronization notifications.
pub const NOTIFICATION_DID_OPEN: &str = "textDocument/didOpen";
pub const NOTIFICATION_DID_CHANGE: &str = "textDocument/didChange";
pub const NOTIFICATION_DID_SAVE: &str = "textDocument/didSave";
pub const NOTIFICATION_DID_CLOSE: &str = "textDocument/didClose";

// The 9-operation request surface (contract 202 协议面映射).
pub const METHOD_DEFINITION: &str = "textDocument/definition";
pub const METHOD_REFERENCES: &str = "textDocument/references";
pub const METHOD_HOVER: &str = "textDocument/hover";
pub const METHOD_DOCUMENT_SYMBOL: &str = "textDocument/documentSymbol";
pub const METHOD_WORKSPACE_SYMBOL: &str = "workspace/symbol";
pub const METHOD_IMPLEMENTATION: &str = "textDocument/implementation";
pub const METHOD_PREPARE_CALL_HIERARCHY: &str = "textDocument/prepareCallHierarchy";
pub const METHOD_INCOMING_CALLS: &str = "callHierarchy/incomingCalls";
pub const METHOD_OUTGOING_CALLS: &str = "callHierarchy/outgoingCalls";

// The single server-to-client notification the client subscribes to.
pub const NOTIFICATION_PUBLISH_DIAGNOSTICS: &str = "textDocument/publishDiagnostics";

// The settings push + pull pair (contract 203 settings 决策).
pub const NOTIFICATION_DID_CHANGE_CONFIGURATION: &str = "workspace/didChangeConfiguration";
pub const REQUEST_WORKSPACE_CONFIGURATION: &str = "workspace/configuration";

/// A 1-based position at the tool/API boundary. Convert with
/// [`Position::to_wire`] when building a request and [`Position::from_wire`]
/// when parsing a response — the single conversion source (contract 202).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// 1-based line.
    pub line: u32,
    /// 1-based character (column).
    pub character: u32,
}

impl Position {
    /// Builds a 1-based position; both components must be at least 1.
    #[must_use]
    pub fn one_based(line: u32, character: u32) -> Option<Self> {
        if line == 0 || character == 0 {
            return None;
        }
        Some(Self { line, character })
    }

    /// Converts to the 0-based wire pair.
    #[must_use]
    pub fn to_wire(self) -> (u32, u32) {
        (self.line - 1, self.character - 1)
    }

    /// Converts a 0-based wire pair to the 1-based boundary form.
    #[must_use]
    pub fn from_wire(line: u32, character: u32) -> Self {
        Self {
            line: line.saturating_add(1),
            character: character.saturating_add(1),
        }
    }

    /// The wire JSON form (`{"line":..,"character":..}`, 0-based).
    #[must_use]
    pub fn to_wire_json(self) -> Value {
        let (line, character) = self.to_wire();
        serde_json::json!({ "line": line, "character": character })
    }
}

/// A 1-based range at the tool/API boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    /// Range start (inclusive), 1-based.
    pub start: Position,
    /// Range end (exclusive), 1-based.
    pub end: Position,
}

impl Range {
    /// Parses a wire `{"start":{..},"end":{..}}` object, converting to 1-based.
    #[must_use]
    pub fn from_wire_json(value: &Value) -> Option<Self> {
        let start = parse_wire_position(value.get("start")?)?;
        let end = parse_wire_position(value.get("end")?)?;
        Some(Self { start, end })
    }
}

/// Parses a wire `{"line":..,"character":..}` position (0-based) to 1-based.
#[must_use]
fn parse_wire_position(value: &Value) -> Option<Position> {
    let line = value.get("line")?.as_u64()?;
    let character = value.get("character")?.as_u64()?;
    Some(Position::from_wire(
        u32::try_from(line).ok()?,
        u32::try_from(character).ok()?,
    ))
}

/// A location result (definition / references / implementation), 1-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// Target document URI.
    pub uri: String,
    /// Target range, 1-based.
    pub range: Range,
}

/// The result of a `textDocument/hover` request: the flattened markup text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverResult {
    /// Markdown (or plaintext) content, multi-part contents joined.
    pub contents: String,
}

/// A hierarchical document symbol, 1-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentSymbol {
    /// Symbol name.
    pub name: String,
    /// Optional detail (signature etc.).
    pub detail: Option<String>,
    /// The LSP symbol kind number.
    pub kind: u32,
    /// The full extent of the symbol, 1-based.
    pub range: Range,
    /// The identifier's own extent, 1-based.
    pub selection_range: Range,
    /// Nested symbols.
    pub children: Vec<DocumentSymbol>,
}

/// A workspace-wide symbol match, 1-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSymbol {
    /// Symbol name.
    pub name: String,
    /// The LSP symbol kind number.
    pub kind: u32,
    /// Where the symbol lives, 1-based.
    pub location: Location,
    /// Optional container (module/class) name.
    pub container_name: Option<String>,
}

/// A call-hierarchy item. `raw` keeps the exact wire object: the follow-up
/// incoming/outgoing calls request MUST echo the item back verbatim, while
/// the display fields are parsed 1-based.
#[derive(Debug, Clone, PartialEq)]
pub struct CallHierarchyItem {
    /// Symbol name.
    pub name: String,
    /// The LSP symbol kind number.
    pub kind: u32,
    /// The document the symbol is defined in.
    pub uri: String,
    /// The full extent, 1-based.
    pub range: Range,
    /// The identifier's own extent, 1-based.
    pub selection_range: Range,
    /// Optional detail.
    pub detail: Option<String>,
    /// The verbatim wire item, echoed into follow-up requests.
    pub raw: Value,
}

/// One `callHierarchy/incomingCalls` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct IncomingCall {
    /// The caller.
    pub from: CallHierarchyItem,
    /// The call sites within the caller, 1-based.
    pub from_ranges: Vec<Range>,
}

/// One `callHierarchy/outgoingCalls` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct OutgoingCall {
    /// The callee.
    pub to: CallHierarchyItem,
    /// The call sites in the source item, 1-based.
    pub from_ranges: Vec<Range>,
}

/// Diagnostic severity per the LSP numbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// `1` — an error.
    Error,
    /// `2` — a warning.
    Warning,
    /// `3` — an information note.
    Information,
    /// `4` — a hint.
    Hint,
}

impl Severity {
    /// Parses the LSP severity number.
    #[must_use]
    pub fn from_number(value: u64) -> Option<Self> {
        match value {
            1 => Some(Self::Error),
            2 => Some(Self::Warning),
            3 => Some(Self::Information),
            4 => Some(Self::Hint),
            _ => None,
        }
    }

    /// The display word used by injected diagnostic blocks (contract 204 格式
    /// 对齐 CC: `Error|Warning|Info|Hint`).
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Information => "Info",
            Self::Hint => "Hint",
        }
    }
}

/// One diagnostic entry, 1-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Where the diagnostic applies, 1-based.
    pub range: Range,
    /// Severity (absent in the wire = `None`).
    pub severity: Option<Severity>,
    /// The diagnostic code, normalized to a string (the wire allows numbers).
    pub code: Option<String>,
    /// The producing source (e.g. `rustc`, `clippy`).
    pub source: Option<String>,
    /// The human-readable message.
    pub message: String,
}

/// A `textDocument/publishDiagnostics` notification payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishDiagnostics {
    /// The document URI.
    pub uri: String,
    /// The document version the diagnostics were computed for, when sent.
    pub version: Option<u64>,
    /// The diagnostics (empty = cleared).
    pub diagnostics: Vec<Diagnostic>,
}

impl PublishDiagnostics {
    /// Parses a notification `params` object.
    #[must_use]
    pub fn from_params(params: &Value) -> Option<Self> {
        let uri = params.get("uri")?.as_str()?.to_owned();
        let version = params.get("version").and_then(Value::as_u64);
        let diagnostics = params
            .get("diagnostics")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(parse_diagnostic).collect())
            .unwrap_or_default();
        Some(Self {
            uri,
            version,
            diagnostics,
        })
    }
}

/// Parses one wire diagnostic entry.
fn parse_diagnostic(value: &Value) -> Option<Diagnostic> {
    let range = Range::from_wire_json(value.get("range")?)?;
    let severity = value
        .get("severity")
        .and_then(Value::as_u64)
        .and_then(Severity::from_number);
    let code = value
        .get("code")
        .filter(|code| !code.is_null())
        .map(|code| match code {
            Value::String(text) => text.clone(),
            // LSP allows number codes; bool is outside the spec but the
            // fallback costs nothing and never invents a value. An explicit
            // `null` code is absence (filtered above), never the string
            // "null".
            other => other.to_string(),
        });
    let source = value
        .get("source")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let message = value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Some(Diagnostic {
        range,
        severity,
        code,
        source,
        message,
    })
}

/// Builds the `initialize` request params (contract 202 握手决策):
/// `clientInfo.name = "shadow"`, the cwd-derived `rootUri`, passthrough
/// `initializationOptions` and the precise capability set the client actually
/// uses. `workspace.configuration` is declared only when `settings` is
/// configured (the CC capability shape: the capability advertises a real
/// behavior, never a dead one).
#[must_use]
pub fn initialize_params(
    root_uri: &str,
    initialization_options: Option<&Value>,
    has_settings: bool,
) -> Value {
    let mut params = serde_json::json!({
        "processId": std::process::id(),
        "clientInfo": { "name": "shadow", "version": env!("CARGO_PKG_VERSION") },
        "rootUri": root_uri,
        "capabilities": {
            "general": {
                "positionEncodings": ["utf-16"]
            },
            "textDocument": {
                "synchronization": { "didSave": true },
                "publishDiagnostics": {
                    "relatedInformation": true,
                    "tagSupport": { "valueSet": [1, 2] }
                },
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                "definition": { "linkSupport": true },
                "references": {},
                "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                "implementation": {},
                "callHierarchy": {}
            }
        }
    });
    if has_settings {
        params["capabilities"]["workspace"] = serde_json::json!({ "configuration": true });
    }
    if let Some(options) = initialization_options {
        params["initializationOptions"] = options.clone();
    }
    params
}

/// Builds the params shared by position-based requests (`definition`,
/// `references`, `hover`, `implementation`, `prepareCallHierarchy`).
#[must_use]
pub fn text_document_position_params(uri: &str, position: Position) -> Value {
    serde_json::json!({
        "textDocument": { "uri": uri },
        "position": position.to_wire_json()
    })
}

/// Builds `references` params (`includeDeclaration: true`, contract 202).
#[must_use]
pub fn references_params(uri: &str, position: Position) -> Value {
    let mut params = text_document_position_params(uri, position);
    params["context"] = serde_json::json!({ "includeDeclaration": true });
    params
}

/// Parses a `definition` / `implementation` result: `null`, a single
/// `Location`, `Location[]`, or `LocationLink[]` (the client declares
/// `linkSupport`, so servers may answer with either shape).
#[must_use]
pub fn parse_locations(value: &Value) -> Vec<Location> {
    match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().filter_map(parse_location_like).collect(),
        single => parse_location_like(single).into_iter().collect(),
    }
}

/// Parses one `Location` or one `LocationLink`.
fn parse_location_like(value: &Value) -> Option<Location> {
    // LocationLink: { targetUri, targetRange, targetSelectionRange, .. }.
    if let Some(target_uri) = value.get("targetUri").and_then(Value::as_str) {
        let range = value
            .get("targetSelectionRange")
            .and_then(Range::from_wire_json)
            .or_else(|| value.get("targetRange").and_then(Range::from_wire_json))?;
        return Some(Location {
            uri: target_uri.to_owned(),
            range,
        });
    }
    let uri = value.get("uri").and_then(Value::as_str)?.to_owned();
    let range = Range::from_wire_json(value.get("range")?)?;
    Some(Location { uri, range })
}

/// Parses a `hover` result into flattened text: `contents` may be a
/// `MarkupContent`, a `MarkedString`, or an array of marked strings.
#[must_use]
pub fn parse_hover(value: &Value) -> Option<HoverResult> {
    if value.is_null() {
        return None;
    }
    let contents = value.get("contents")?;
    let text = flatten_marked(contents);
    if text.is_empty() {
        return None;
    }
    Some(HoverResult { contents: text })
}

/// Flattens LSP marked/markup content into plain text.
fn flatten_marked(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(flatten_marked)
            .filter(|piece| !piece.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(_) => {
            // Field-shape discrimination: LSP MarkedString carries
            // `language` + `value`, MarkupContent carries `kind` + `value` —
            // BOTH carry `value`, so `language` is the only separating
            // predicate and must be tested first (a `value`-first test makes
            // the fenced branch unreachable for every legal MarkedString).
            if let Some(language) = value.get("language").and_then(Value::as_str) {
                let body = value
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                format!("```{language}\n{body}\n```")
            } else if let Some(markup) = value.get("value").and_then(Value::as_str) {
                markup.to_owned()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    }
}

/// Parses a `documentSymbol` result. Servers answer either the hierarchical
/// `DocumentSymbol[]` (declared support) or the flat `SymbolInformation[]`.
#[must_use]
pub fn parse_document_symbols(value: &Value) -> Vec<DocumentSymbol> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(parse_document_symbol_like)
        .collect()
}

/// Parses one hierarchical `DocumentSymbol` or one flat `SymbolInformation`.
fn parse_document_symbol_like(value: &Value) -> Option<DocumentSymbol> {
    let name = value.get("name")?.as_str()?.to_owned();
    let kind = value
        .get("kind")
        .and_then(Value::as_u64)
        .and_then(|kind| u32::try_from(kind).ok())?;
    let detail = value
        .get("detail")
        .and_then(Value::as_str)
        .map(str::to_owned);
    // Flat SymbolInformation carries a `location` instead of ranges.
    if let Some(location) = value.get("location") {
        let parsed = parse_location_like(location)?;
        return Some(DocumentSymbol {
            name,
            detail,
            kind,
            range: parsed.range,
            selection_range: parsed.range,
            children: Vec::new(),
        });
    }
    let range = Range::from_wire_json(value.get("range")?)?;
    let selection_range = value
        .get("selectionRange")
        .and_then(Range::from_wire_json)
        .unwrap_or(range);
    let children = value
        .get("children")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(parse_document_symbol_like)
                .collect()
        })
        .unwrap_or_default();
    Some(DocumentSymbol {
        name,
        detail,
        kind,
        range,
        selection_range,
        children,
    })
}

/// Parses a `workspace/symbol` result (`SymbolInformation[]`).
#[must_use]
pub fn parse_workspace_symbols(value: &Value) -> Vec<WorkspaceSymbol> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?.to_owned();
            let kind = item
                .get("kind")
                .and_then(Value::as_u64)
                .and_then(|kind| u32::try_from(kind).ok())?;
            let location = parse_location_like(item.get("location")?)?;
            let container_name = item
                .get("containerName")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(WorkspaceSymbol {
                name,
                kind,
                location,
                container_name,
            })
        })
        .collect()
}

/// Parses a `prepareCallHierarchy` result, keeping each item's raw wire form
/// for the verbatim echo into the follow-up request.
#[must_use]
pub fn parse_call_hierarchy_items(value: &Value) -> Vec<CallHierarchyItem> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let name = item.get("name")?.as_str()?.to_owned();
            let kind = item
                .get("kind")
                .and_then(Value::as_u64)
                .and_then(|kind| u32::try_from(kind).ok())?;
            let uri = item.get("uri")?.as_str()?.to_owned();
            let range = Range::from_wire_json(item.get("range")?)?;
            let selection_range = item
                .get("selectionRange")
                .and_then(Range::from_wire_json)
                .unwrap_or(range);
            let detail = item
                .get("detail")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(CallHierarchyItem {
                name,
                kind,
                uri,
                range,
                selection_range,
                detail,
                raw: item.clone(),
            })
        })
        .collect()
}

/// Builds the follow-up `callHierarchy/incomingCalls|outgoingCalls` params:
/// the chosen item echoed verbatim.
#[must_use]
pub fn call_hierarchy_calls_params(item: &CallHierarchyItem) -> Value {
    let mut params = Map::new();
    params.insert("item".to_owned(), item.raw.clone());
    Value::Object(params)
}

/// Parses an `incomingCalls` result.
#[must_use]
pub fn parse_incoming_calls(value: &Value) -> Vec<IncomingCall> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let from = parse_call_hierarchy_items(&serde_json::json!([item.get("from")?]))
                .into_iter()
                .next()?;
            let from_ranges = parse_wire_ranges(item.get("fromRanges"));
            Some(IncomingCall { from, from_ranges })
        })
        .collect()
}

/// Parses an `outgoingCalls` result.
#[must_use]
pub fn parse_outgoing_calls(value: &Value) -> Vec<OutgoingCall> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let to = parse_call_hierarchy_items(&serde_json::json!([item.get("to")?]))
                .into_iter()
                .next()?;
            let from_ranges = parse_wire_ranges(item.get("fromRanges"));
            Some(OutgoingCall { to, from_ranges })
        })
        .collect()
}

/// Parses a wire range array into 1-based ranges.
fn parse_wire_ranges(value: Option<&Value>) -> Vec<Range> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Range::from_wire_json).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{Position, Range};

    #[test]
    fn position_conversion_is_the_single_source() {
        let position = Position::one_based(10, 5).expect("valid 1-based");
        assert_eq!(position.to_wire(), (9, 4));
        let back = Position::from_wire(9, 4);
        assert_eq!(back, position);
        assert!(Position::one_based(0, 5).is_none());
        assert!(Position::one_based(10, 0).is_none());
    }

    #[test]
    fn range_parses_wire_to_one_based() {
        let wire = serde_json::json!({
            "start": { "line": 0, "character": 0 },
            "end": { "line": 3, "character": 7 }
        });
        let range = Range::from_wire_json(&wire).expect("parses");
        assert_eq!(
            range.start,
            Position {
                line: 1,
                character: 1
            }
        );
        assert_eq!(
            range.end,
            Position {
                line: 4,
                character: 8
            }
        );
    }

    #[test]
    fn hover_marked_string_keeps_language_fence_and_markup_stays_plain() {
        let mixed = serde_json::json!([
            {"language": "rust", "value": "let x = 1;"},
            {"kind": "markdown", "value": "plain docs"}
        ]);
        let text = super::flatten_marked(&mixed);
        assert!(
            text.contains("```rust\nlet x = 1;\n```"),
            "the MarkedString keeps its language fence: {text}"
        );
        assert!(text.contains("plain docs"), "{text}");

        // A MarkupContent object has `kind` + `value` but no `language`:
        // it stays plain text.
        let markup =
            super::flatten_marked(&serde_json::json!({"kind": "markdown", "value": "only docs"}));
        assert_eq!(markup, "only docs");
    }

    #[test]
    fn diagnostic_code_null_is_absence_not_a_value() {
        let with_code = |code: serde_json::Value| {
            serde_json::json!({
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                "code": code,
                "message": "boom"
            })
        };
        let explicit = super::parse_diagnostic(&with_code(serde_json::json!("E0432")))
            .expect("string code parses");
        assert_eq!(explicit.code.as_deref(), Some("E0432"));
        let numeric = super::parse_diagnostic(&with_code(serde_json::json!(432)))
            .expect("number code parses");
        assert_eq!(numeric.code.as_deref(), Some("432"));
        let nulled =
            super::parse_diagnostic(&with_code(serde_json::Value::Null)).expect("null code parses");
        assert_eq!(
            nulled.code, None,
            "an explicit null code is absence, not the string \"null\""
        );
        let missing = super::parse_diagnostic(&serde_json::json!({
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
            "message": "boom"
        }))
        .expect("missing code parses");
        assert_eq!(missing.code, None);
    }
}
