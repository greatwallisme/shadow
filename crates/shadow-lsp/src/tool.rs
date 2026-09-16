//! The model-facing `lsp` tool (contract 203): a single tool exposing the
//! 9-operation protocol surface.
//!
//! Surface discipline (D1/D6 定夺): `is_concurrency_safe: true` (read-only,
//! parallel-safe), `interrupt_behavior: Cancel`, `external_output: true`
//! (server products are external content), `main_agent_only: true` (the
//! subagent tool face never carries it). Failures ride
//! `ToolOutput::is_error = true` — never prose-as-success (the CC 反面清单 3
//! fix).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::Value;
use shadow_core::tools::{
    InterruptBehavior, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::error::LspError;
use crate::manager::{LspManager, OpenDocument, path_for_uri};
use crate::protocol::{CallHierarchyItem, DocumentSymbol, Location, Position, WorkspaceSymbol};

/// The total output budget (contract 203 已定决策): beyond it the output
/// truncates with a marker.
pub const MAX_TOOL_OUTPUT_CHARS: usize = 100_000;

/// The truncation marker appended when the output hits the budget.
const TRUNCATED_MARKER: &str = "\n...[truncated]";

/// The whole git-ignore filtering budget (contract 203 已定决策: 整体 5s,
/// now covering ONE git process instead of one per 50-path batch).
const GIT_IGNORE_TIMEOUT: Duration = Duration::from_secs(5);

/// The 9 operations the tool exposes (model-facing names, contract 203).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operation {
    GoToDefinition,
    FindReferences,
    Hover,
    DocumentSymbol,
    WorkspaceSymbol,
    GoToImplementation,
    PrepareCallHierarchy,
    IncomingCalls,
    OutgoingCalls,
}

impl Operation {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "goToDefinition" => Some(Self::GoToDefinition),
            "findReferences" => Some(Self::FindReferences),
            "hover" => Some(Self::Hover),
            "documentSymbol" => Some(Self::DocumentSymbol),
            "workspaceSymbol" => Some(Self::WorkspaceSymbol),
            "goToImplementation" => Some(Self::GoToImplementation),
            "prepareCallHierarchy" => Some(Self::PrepareCallHierarchy),
            "incomingCalls" => Some(Self::IncomingCalls),
            "outgoingCalls" => Some(Self::OutgoingCalls),
            _ => None,
        }
    }

    /// Whether the operation needs `line` + `character` (1-based).
    fn needs_position(self) -> bool {
        matches!(
            self,
            Self::GoToDefinition
                | Self::FindReferences
                | Self::Hover
                | Self::GoToImplementation
                | Self::PrepareCallHierarchy
                | Self::IncomingCalls
                | Self::OutgoingCalls
        )
    }

    /// Whether the operation opens a file (all but `workspaceSymbol`).
    fn needs_file(self) -> bool {
        self != Self::WorkspaceSymbol
    }
}

/// The parsed, validated argument face.
#[derive(Debug)]
struct Args {
    operation: Operation,
    file_path: Option<String>,
    position: Option<Position>,
    query: Option<String>,
}

/// The single `lsp` tool.
pub struct LspTool {
    definition: ToolDefinition,
    manager: Arc<LspManager>,
}

impl std::fmt::Debug for LspTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LspTool").finish_non_exhaustive()
    }
}

impl LspTool {
    /// Builds the tool over a manager.
    #[must_use]
    pub fn new(manager: Arc<LspManager>) -> Self {
        Self {
            definition: ToolDefinition {
                name: "lsp".to_owned(),
                description: "Query language intelligence (definitions, references, hover \
                    documentation, symbols, call hierarchy) from the configured LSP servers. \
                    Positions are 1-based. workspaceSymbol needs no file_path; every other \
                    operation resolves its file to the routed server."
                    .to_owned(),
                input_schema: serde_json::json!({
                    "type": "object",
                    "properties": {
                        "operation": {
                            "type": "string",
                            "enum": [
                                "goToDefinition", "findReferences", "hover", "documentSymbol",
                                "workspaceSymbol", "goToImplementation", "prepareCallHierarchy",
                                "incomingCalls", "outgoingCalls"
                            ],
                            "description": "The language-intelligence operation to run."
                        },
                        "file_path": {
                            "type": "string",
                            "description": "The source file to query (required for every operation except workspaceSymbol; for workspaceSymbol it is an optional routing hint only — the document is not opened)."
                        },
                        "line": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "1-based line number (required by the position operations)."
                        },
                        "character": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "1-based column number (required by the position operations)."
                        },
                        "query": {
                            "type": "string",
                            "description": "The symbol query (workspaceSymbol only)."
                        }
                    },
                    "required": ["operation"]
                }),
                is_concurrency_safe: true,
                interrupt_behavior: InterruptBehavior::Cancel,
                external_output: true,
                outer_timeout_arg: None,
                parks_on_operator: false,
                main_agent_only: true,
            },
            manager,
        }
    }

    /// The argument-validation face: every violation is an `is_error` output
    /// BEFORE any LSP request could be sent (contract 203 入参非法场景).
    fn parse_args(args: &Value) -> Result<Args, ToolOutput> {
        let raw_operation = args
            .get("operation")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                ToolOutput::error("lsp: `operation` is required (one of the 9 operations)")
            })?;
        let operation = Operation::parse(raw_operation).ok_or_else(|| {
            ToolOutput::error(format!(
                "lsp: unknown operation `{raw_operation}` (expected goToDefinition / findReferences / \
                 hover / documentSymbol / workspaceSymbol / goToImplementation / prepareCallHierarchy / \
                 incomingCalls / outgoingCalls)"
            ))
        })?;
        let file_path = args
            .get("file_path")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if operation.needs_file() && file_path.as_deref().is_none_or(str::is_empty) {
            return Err(ToolOutput::error(format!(
                "lsp: `{raw_operation}` requires `file_path`"
            )));
        }
        let position = if operation.needs_position() {
            let line = integer_arg(args, "line")?;
            let character = integer_arg(args, "character")?;
            let Some(position) = Position::one_based(line, character) else {
                return Err(ToolOutput::error(format!(
                    "lsp: `line` and `character` are 1-based (got line {line}, character {character})"
                )));
            };
            Some(position)
        } else {
            None
        };
        let query = args.get("query").and_then(Value::as_str).map(str::to_owned);
        if operation == Operation::WorkspaceSymbol && query.as_deref().is_none_or(str::is_empty) {
            return Err(ToolOutput::error(
                "lsp: `workspaceSymbol` requires a non-empty `query`",
            ));
        }
        Ok(Args {
            operation,
            file_path,
            position,
            query,
        })
    }

    /// Executes one parsed call.
    async fn execute(&self, ctx: &ToolContext, args: &Args) -> ToolOutput {
        let result = self.dispatch(ctx, args).await;
        match result {
            Ok(text) => ToolOutput::ok(truncate_output(text)),
            // The error branch rides the SAME budget as the output branch
            // (review round C14): server-originated protocol messages are
            // external content and were an unbounded channel into the model
            // context.
            Err(error) => ToolOutput::error(truncate_output(format!("lsp: {error}"))),
        }
    }

    /// Runs the operation and formats the human-readable result.
    async fn dispatch(&self, ctx: &ToolContext, args: &Args) -> Result<String, LspError> {
        match args.operation {
            Operation::WorkspaceSymbol => {
                let client = match &args.file_path {
                    Some(path) if !path.is_empty() => {
                        // The file_path is a ROUTING hint only (review
                        // round C13): the global read-only query never
                        // opens the document — no full-file read, no
                        // didOpen, no LRU occupancy, no 10MB gate.
                        self.manager
                            .client_for_path(&resolve_path(ctx, path))
                            .await?
                    }
                    _ => self.manager.any_client().await?,
                };
                let query = args.query.as_deref().unwrap_or_default();
                let mut symbols = client.workspace_symbols(query).await?;
                filter_git_ignored_workspace(ctx, &mut symbols).await;
                Ok(format_workspace_symbols(query, &symbols))
            }
            Operation::DocumentSymbol => {
                let document = self.open(ctx, args).await?;
                let symbols = client_symbols(&document).await?;
                Ok(format_document_symbols(&document, &symbols))
            }
            Operation::Hover => {
                let document = self.open(ctx, args).await?;
                let position = args.position.expect("position validated");
                let hover = document.client.hover(&document.uri, position).await?;
                Ok(format_hover(position, hover))
            }
            Operation::GoToDefinition
            | Operation::FindReferences
            | Operation::GoToImplementation => {
                let document = self.open(ctx, args).await?;
                let position = args.position.expect("position validated");
                let mut locations = match args.operation {
                    Operation::GoToDefinition => {
                        document.client.definition(&document.uri, position).await?
                    }
                    Operation::FindReferences => {
                        document.client.references(&document.uri, position).await?
                    }
                    _ => {
                        document
                            .client
                            .implementation(&document.uri, position)
                            .await?
                    }
                };
                filter_git_ignored_locations(ctx, &mut locations).await;
                Ok(format_locations(args.operation, &locations))
            }
            Operation::PrepareCallHierarchy => {
                let document = self.open(ctx, args).await?;
                let position = args.position.expect("position validated");
                let items = document
                    .client
                    .prepare_call_hierarchy(&document.uri, position)
                    .await?;
                Ok(format_prepare(&items))
            }
            Operation::IncomingCalls | Operation::OutgoingCalls => {
                let document = self.open(ctx, args).await?;
                let position = args.position.expect("position validated");
                if args.operation == Operation::IncomingCalls {
                    let calls = document
                        .client
                        .incoming_calls(&document.uri, position)
                        .await?;
                    Ok(format_incoming(&calls))
                } else {
                    let calls = document
                        .client
                        .outgoing_calls(&document.uri, position)
                        .await?;
                    Ok(format_outgoing(&calls))
                }
            }
        }
    }

    /// Opens the operation's file (routing + lazy spawn + 10MB guard).
    async fn open(&self, ctx: &ToolContext, args: &Args) -> Result<OpenDocument, LspError> {
        let path = args.file_path.as_deref().unwrap_or_default();
        self.manager.open_document(&resolve_path(ctx, path)).await
    }
}

/// documentSymbol's client call (kept as a named step for the formatter).
async fn client_symbols(document: &OpenDocument) -> Result<Vec<DocumentSymbol>, LspError> {
    document.client.document_symbols(&document.uri).await
}

impl Tool for LspTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    fn run<'a>(
        &'a self,
        ctx: &'a ToolContext,
        args: Value,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args = match Self::parse_args(&args) {
                Ok(args) => args,
                Err(output) => return Ok(output),
            };
            Ok(self.execute(ctx, &args).await)
        })
    }
}

/// Renders an offending JSON argument value bounded: short values echo
/// verbatim, long ones collapse to a head plus byte total (review round
/// C14 — the raw `Value` display was an unbounded echo of harness-side
/// input into the model context, a channel no other tool error face has).
fn bounded_value(value: &Value) -> String {
    const MAX_INLINE_CHARS: usize = 120;
    let rendered = value.to_string();
    if rendered.chars().count() <= MAX_INLINE_CHARS {
        return rendered;
    }
    let head: String = rendered.chars().take(MAX_INLINE_CHARS).collect();
    format!("{head}...(total {} bytes)", rendered.len())
}

/// Reads a 1-based integer argument; every violation is an `is_error`.
fn integer_arg(args: &Value, key: &str) -> Result<u32, ToolOutput> {
    let Some(value) = args.get(key) else {
        return Err(ToolOutput::error(format!(
            "lsp: `{key}` is required (1-based)"
        )));
    };
    let Some(number) = value.as_i64() else {
        return Err(ToolOutput::error(format!(
            "lsp: `{key}` must be an integer, got `{}`",
            bounded_value(value)
        )));
    };
    if number < 1 {
        return Err(ToolOutput::error(format!(
            "lsp: `{key}` is 1-based, got {number}"
        )));
    }
    u32::try_from(number)
        .map_err(|source| ToolOutput::error(format!("lsp: `{key}` out of range: {source}")))
}

/// Resolves a possibly-relative path against the session cwd.
fn resolve_path(ctx: &ToolContext, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        ctx.cwd.join(path)
    }
}

// ---------- formatting (human-readable, 1-based display) ----------

/// Truncates the final output to the character budget with a marker.
fn truncate_output(text: String) -> String {
    if text.chars().count() <= MAX_TOOL_OUTPUT_CHARS {
        return text;
    }
    let keep = MAX_TOOL_OUTPUT_CHARS - TRUNCATED_MARKER.chars().count();
    let mut out: String = text.chars().take(keep).collect();
    out.push_str(TRUNCATED_MARKER);
    out
}

/// definition/references/implementation: grouped by file, `Line L:C` rows.
fn format_locations(operation: Operation, locations: &[Location]) -> String {
    let label = match operation {
        Operation::GoToDefinition => "definition",
        Operation::FindReferences => "reference",
        _ => "implementation",
    };
    if locations.is_empty() {
        return format!(
            "No {label} found. This may occur if the cursor is not on a symbol, or the {label} \
             lives in a library the LSP server has not indexed."
        );
    }
    let plural = if locations.len() == 1 {
        label
    } else {
        "results"
    };
    let mut out = format!("Found {} {plural}:\n", locations.len());
    let mut current_file = String::new();
    for location in locations {
        let file = path_for_uri(&location.uri);
        if file != current_file {
            file.clone_into(&mut current_file);
            out.push_str(&current_file);
            out.push('\n');
        }
        let _ = writeln!(
            out,
            "  Line {}:{}",
            location.range.start.line, location.range.start.character
        );
    }
    out.trim_end_matches('\n').to_owned()
}

/// hover: the `Hover info at L:C:` header plus the server contents.
fn format_hover(position: Position, hover: Option<crate::protocol::HoverResult>) -> String {
    match hover {
        Some(hover) => format!(
            "Hover info at {}:{}:\n\n{}",
            position.line, position.character, hover.contents
        ),
        None => "No hover information. The cursor may not be on a symbol the LSP server \
             recognizes, or the server has not indexed the file yet."
            .to_owned(),
    }
}

/// documentSymbol: an indented tree with kind labels.
fn format_document_symbols(document: &OpenDocument, symbols: &[DocumentSymbol]) -> String {
    if symbols.is_empty() {
        return format!(
            "No symbols in {}. The file may be empty, or the LSP server has not indexed it yet.",
            document.path.display()
        );
    }
    let mut out = format!("Symbols in {}:\n", document.path.display());
    for symbol in symbols {
        format_symbol_tree(symbol, 1, &mut out);
    }
    out.trim_end_matches('\n').to_owned()
}

/// One tree level (two-space indent per depth).
fn format_symbol_tree(symbol: &DocumentSymbol, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    let detail = symbol
        .detail
        .as_deref()
        .map(|detail| format!(" — {detail}"))
        .unwrap_or_default();
    let _ = writeln!(
        out,
        "{indent}{} ({}){} at Line {}:{}",
        symbol.name,
        symbol_kind_label(symbol.kind),
        detail,
        symbol.selection_range.start.line,
        symbol.selection_range.start.character
    );
    for child in &symbol.children {
        format_symbol_tree(child, depth + 1, out);
    }
}

/// workspaceSymbol: query header + one row per symbol.
fn format_workspace_symbols(query: &str, symbols: &[WorkspaceSymbol]) -> String {
    if symbols.is_empty() {
        return format!(
            "No workspace symbols matched `{query}`. The LSP server may still be indexing the \
             workspace, or the query matches no symbol name."
        );
    }
    let mut out = format!(
        "Workspace symbols matching `{query}` ({}):\n",
        symbols.len()
    );
    for symbol in symbols {
        let container = symbol
            .container_name
            .as_deref()
            .map(|container| format!(" in {container}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "{} ({}){} at {} Line {}:{}",
            symbol.name,
            symbol_kind_label(symbol.kind),
            container,
            path_for_uri(&symbol.location.uri),
            symbol.location.range.start.line,
            symbol.location.range.start.character
        );
    }
    out.trim_end_matches('\n').to_owned()
}

/// prepareCallHierarchy: one row per item.
fn format_prepare(items: &[CallHierarchyItem]) -> String {
    if items.is_empty() {
        return "No call hierarchy item at this position. The cursor may not be on a callable \
            symbol the LSP server recognizes."
            .to_owned();
    }
    let mut out = format!("Call hierarchy items ({}):\n", items.len());
    for item in items {
        let _ = writeln!(
            out,
            "{} ({}) at {} Line {}:{}",
            item.name,
            symbol_kind_label(item.kind),
            path_for_uri(&item.uri),
            item.selection_range.start.line,
            item.selection_range.start.character
        );
    }
    out.trim_end_matches('\n').to_owned()
}

/// incomingCalls: one row per caller with its call-site count.
fn format_incoming(calls: &[crate::protocol::IncomingCall]) -> String {
    if calls.is_empty() {
        return "No incoming calls found. The symbol may never be called, or the LSP server has \
            not indexed the callers."
            .to_owned();
    }
    let mut out = format!("Incoming calls ({}):\n", calls.len());
    for call in calls {
        let _ = writeln!(
            out,
            "{} ({}) at {} Line {}:{} — {} call site(s)",
            call.from.name,
            symbol_kind_label(call.from.kind),
            path_for_uri(&call.from.uri),
            call.from.selection_range.start.line,
            call.from.selection_range.start.character,
            call.from_ranges.len()
        );
    }
    out.trim_end_matches('\n').to_owned()
}

/// outgoingCalls: one row per callee with its call-site count.
fn format_outgoing(calls: &[crate::protocol::OutgoingCall]) -> String {
    if calls.is_empty() {
        return "No outgoing calls found. The symbol may call nothing, or the LSP server has \
            not indexed the callees."
            .to_owned();
    }
    let mut out = format!("Outgoing calls ({}):\n", calls.len());
    for call in calls {
        let _ = writeln!(
            out,
            "{} ({}) at {} Line {}:{} — {} call site(s)",
            call.to.name,
            symbol_kind_label(call.to.kind),
            path_for_uri(&call.to.uri),
            call.to.selection_range.start.line,
            call.to.selection_range.start.character,
            call.from_ranges.len()
        );
    }
    out.trim_end_matches('\n').to_owned()
}

/// The LSP SymbolKind number → a display label.
fn symbol_kind_label(kind: u32) -> &'static str {
    match kind {
        1 => "File",
        2 => "Module",
        3 => "Namespace",
        4 => "Package",
        5 => "Class",
        6 => "Method",
        7 => "Property",
        8 => "Field",
        9 => "Constructor",
        10 => "Enum",
        11 => "Interface",
        12 => "Function",
        13 => "Variable",
        14 => "Constant",
        15 => "String",
        16 => "Number",
        17 => "Boolean",
        18 => "Array",
        19 => "Object",
        20 => "Key",
        21 => "Null",
        22 => "EnumMember",
        23 => "Struct",
        24 => "Event",
        25 => "Operator",
        26 => "TypeParameter",
        _ => "Symbol",
    }
}

// ---------- git check-ignore filtering (contract 203) ----------

/// Drops locations whose paths `git check-ignore` reports (batched, bounded;
/// git unavailable = the list passes through unfiltered).
async fn filter_git_ignored_locations(ctx: &ToolContext, locations: &mut Vec<Location>) {
    let paths: Vec<String> = locations.iter().map(|l| path_for_uri(&l.uri)).collect();
    let Some(ignored) = git_ignored_paths(ctx, paths).await else {
        return;
    };
    locations.retain(|location| !ignored.contains(path_for_uri(&location.uri).as_str()));
}

/// The workspace-symbol twin of [`filter_git_ignored_locations`].
async fn filter_git_ignored_workspace(ctx: &ToolContext, symbols: &mut Vec<WorkspaceSymbol>) {
    let paths: Vec<String> = symbols
        .iter()
        .map(|symbol| path_for_uri(&symbol.location.uri))
        .collect();
    let Some(ignored) = git_ignored_paths(ctx, paths).await else {
        return;
    };
    symbols.retain(|symbol| !ignored.contains(path_for_uri(&symbol.location.uri).as_str()));
}

/// Runs `git check-ignore` over `paths` through ONE `--stdin -z` process
/// (the whole operation bounded by [`GIT_IGNORE_TIMEOUT`]). `None` = git
/// unavailable/failed: the caller keeps every result (contract 203
/// git 不可用跳过过滤).
///
/// Repository-root pre-partition (review round C12): the batched argv form
/// fatal-errorred (exit 128, whole filter abandoned) on any path outside
/// the repository — a normal shape for references results — while paths
/// outside the repo root can never match an ignore rule (ignore scope is
/// repository-internal), so they are classified not-ignored by
/// construction and never reach git. `git` echoes fed paths back verbatim,
/// so the returned set's members compare equal to the caller's strings.
async fn git_ignored_paths(
    ctx: &ToolContext,
    paths: Vec<String>,
) -> Option<std::collections::HashSet<String>> {
    if paths.is_empty() {
        return Some(std::collections::HashSet::new());
    }
    let cwd = ctx.cwd.clone();
    let work = async move {
        let probe = tokio::process::Command::new("git")
            .arg("rev-parse")
            .arg("--show-toplevel")
            .current_dir(&cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .ok()?;
        if !probe.status.success() {
            // Not inside a repository: no path can be ignored.
            return Some(std::collections::HashSet::new());
        }
        let root = String::from_utf8_lossy(&probe.stdout).trim().to_owned();
        if root.is_empty() {
            return None;
        }
        // Textual root-prefix match on the slash-normalized form; a
        // symlinked or `..`-shaped alias can only over-exclude here (its
        // paths then skip the filter), never corrupt the in-repo answers.
        let in_repo: Vec<String> = paths
            .into_iter()
            .filter(|path| {
                let normalized = path.replace('\\', "/");
                normalized == root || normalized.starts_with(&format!("{root}/"))
            })
            .collect();
        if in_repo.is_empty() {
            return Some(std::collections::HashSet::new());
        }
        let mut child = tokio::process::Command::new("git")
            .arg("check-ignore")
            .arg("--stdin")
            .arg("-z")
            .current_dir(&cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        let mut stdout = child.stdout.take()?;
        // Writer and reader run concurrently: check-ignore answers
        // streamingly, so a large path list must not fill the stdin pipe
        // while the stdout pipe stays unread.
        let writer = async {
            for path in &in_repo {
                let _ = stdin.write_all(path.as_bytes()).await;
                let _ = stdin.write_all(b"\0").await;
            }
            // Dropping the handle is the ONLY way to close the child's
            // stdin: tokio's `ChildStdin::shutdown` is a no-op, and git
            // reads to EOF before answering — without the drop the
            // pipeline deadlocks until the timeout kills it.
            drop(stdin);
        };
        let reader = async {
            let mut out = Vec::new();
            let _ = stdout.read_to_end(&mut out).await;
            out
        };
        let ((), output) = tokio::join!(writer, reader);
        let _ = child.wait().await;
        // The matched subset (NUL-separated, verbatim echoes); exit codes
        // 0/1 both mean the answers on stdout are authoritative.
        let mut ignored = std::collections::HashSet::new();
        for entry in output.split(|byte| *byte == 0) {
            if !entry.is_empty() {
                ignored.insert(String::from_utf8_lossy(entry).into_owned());
            }
        }
        Some(ignored)
    };
    tokio::time::timeout(GIT_IGNORE_TIMEOUT, work)
        .await
        .ok()
        .flatten()
}
