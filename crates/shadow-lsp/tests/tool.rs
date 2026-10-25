//! Integration tests: the model-facing `lsp` tool (contract 203): argument
//! validation, operation dispatch, human-readable formatting, the 10MB file
//! guard, git-ignore filtering and output truncation.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use shadow_core::toolkit::{Tool, ToolContext, ToolOutput};
use shadow_lsp::{LspManager, LspServerConfig, LspTool};

/// The mock server binary path (cargo builds it for this test target).
fn mock_bin() -> &'static str {
    env!("CARGO_BIN_EXE_shadow-lsp-mock")
}

/// Builds a manager with one mock-routed server plus its method log path.
fn mock_manager(
    dir: &std::path::Path,
    extensions: &[(&str, &str)],
    script: Value,
) -> (Arc<LspManager>, std::path::PathBuf) {
    let log = dir.join("mock.log");
    let mut script = script;
    script["log"] = json!(log);
    let script_path = dir.join("script.json");
    std::fs::write(
        &script_path,
        serde_json::to_string_pretty(&script).expect("script"),
    )
    .expect("script writes");
    let mut config = LspServerConfig::new(
        "mock",
        vec![
            mock_bin().to_owned(),
            script_path.to_string_lossy().into_owned(),
        ],
        extensions
            .iter()
            .map(|(extension, language)| (extension.to_string(), language.to_string()))
            .collect(),
    );
    config.startup_timeout = Duration::from_secs(2);
    config.shutdown_timeout = Duration::from_millis(300);
    (Arc::new(LspManager::new(vec![config], 50)), log)
}

/// Reads a mock method log (`None` when the file was never created).
fn read_log(log: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// A tool context rooted at `dir`.
fn tool_ctx(dir: &std::path::Path) -> ToolContext {
    ToolContext::new(dir.to_path_buf(), dir.join(".spill"))
}

/// Runs the tool and returns the output.
async fn run_tool(tool: &LspTool, ctx: &ToolContext, args: Value) -> ToolOutput {
    tool.run(ctx, args).await.expect("tool run completes")
}

/// Writes a small source file into the tempdir.
fn write_source(dir: &std::path::Path, name: &str, content: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("dirs");
    }
    std::fs::write(&path, content).expect("source writes");
    path
}

fn range_json(line: u32, start: u32, end: u32) -> Value {
    json!({
        "start": {"line": line, "character": start},
        "end": {"line": line, "character": end}
    })
}

#[tokio::test]
async fn test_lsp_tool_hover_round_trip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = json!({
        "request_rules": [
            {"method": "textDocument/hover",
             "result": {"contents": {"kind": "markdown", "value": "**main** — the entry point"}}}
        ]
    });
    let (manager, _log) = mock_manager(dir.path(), &[("rs", "rust")], script);
    let tool = LspTool::new(Arc::clone(&manager));
    let source = write_source(dir.path(), "main.rs", "fn main() {}\n");
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": source.to_string_lossy(),
            "line": 1,
            "character": 3
        }),
    )
    .await;
    assert!(!output.is_error, "hover succeeds: {}", output.text);
    assert!(
        output
            .text
            .starts_with("Hover info at 1:3:\n\n**main** — the entry point"),
        "the hover header and contents land: {}",
        output.text
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_tool_workspace_symbol_without_file_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = write_source(dir.path(), "main.rs", "fn main() {}\n");
    let uri = format!("file://{}", source.to_string_lossy());
    let script = json!({
        "request_rules": [
            {"method": "workspace/symbol",
             "result": [{
                "name": "main",
                "kind": 12,
                "location": {"uri": uri, "range": range_json(0, 0, 4)},
                "containerName": "crate_root"
             }]}
        ]
    });
    let (manager, log) = mock_manager(dir.path(), &[("rs", "rust")], script);
    let tool = LspTool::new(Arc::clone(&manager));
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "workspaceSymbol",
            "query": "main"
        }),
    )
    .await;
    assert!(
        !output.is_error,
        "workspaceSymbol succeeds: {}",
        output.text
    );
    assert!(
        output
            .text
            .contains("Workspace symbols matching `main` (1):")
            && output.text.contains("main (Function) in crate_root at")
            && output.text.contains("Line 1:1"),
        "{}",
        output.text
    );
    let methods = read_log(&log);
    assert!(
        !methods.contains(&"textDocument/didOpen".to_owned()),
        "no file was opened for workspaceSymbol: {methods:?}"
    );
    assert!(methods.contains(&"workspace/symbol".to_owned()));
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_tool_unconfigured_returns_is_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let manager = Arc::new(LspManager::new(Vec::new(), 50));
    let tool = LspTool::new(manager);
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": "main.rs",
            "line": 1,
            "character": 1
        }),
    )
    .await;
    assert!(output.is_error, "an orphan call rides is_error");
    assert!(
        output.text.contains("no lsp server"),
        "the text explains nothing is configured: {}",
        output.text
    );
}

#[tokio::test]
async fn test_lsp_tool_rejects_oversized_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (manager, log) = mock_manager(dir.path(), &[("rs", "rust")], json!({}));
    let tool = LspTool::new(Arc::clone(&manager));
    let big = dir.path().join("big.rs");
    std::fs::write(&big, vec![b'x'; 10_000_001]).expect("big file writes");
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": big.to_string_lossy(),
            "line": 1,
            "character": 1
        }),
    )
    .await;
    assert!(output.is_error, "the oversized file is rejected");
    assert!(
        output.text.contains("byte limit"),
        "the limit is named: {}",
        output.text
    );
    assert!(
        !read_log(&log).contains(&"textDocument/didOpen".to_owned()),
        "no didOpen was ever sent"
    );
    assert!(
        !read_log(&log).contains(&"initialize".to_owned()),
        "a cold oversized rejection never spawned the server: {:?}",
        read_log(&log)
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_size_gate_spares_already_open_documents() {
    // Review round #3: the 10MB gate is a never-opened rule, not a
    // permanent ban — a document already open on the server keeps
    // answering queries after the file grows past the limit externally
    // (hover/definition/references would otherwise fail forever), while
    // the cold session still rejects without paying the spawn (pinned by
    // `test_lsp_tool_rejects_oversized_file`).
    let dir = tempfile::tempdir().expect("tempdir");
    let (manager, _log) = mock_manager(dir.path(), &[("rs", "rust")], json!({}));
    let tool = LspTool::new(Arc::clone(&manager));
    let ctx = tool_ctx(dir.path());
    let source = write_source(dir.path(), "grow.rs", "fn main() {}\n");
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": source.to_string_lossy(),
            "line": 1,
            "character": 1
        }),
    )
    .await;
    assert!(
        !output.is_error,
        "hover succeeds while small: {}",
        output.text
    );
    // The file grows past the limit AFTER the didOpen...
    std::fs::write(&source, vec![b'x'; 10_000_001]).expect("grow writes");
    // ...and the query still routes: the warm hit is not re-rejected.
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": source.to_string_lossy(),
            "line": 1,
            "character": 1
        }),
    )
    .await;
    assert!(
        !output.is_error,
        "the already-open document is not re-rejected: {}",
        output.text
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_tool_workspace_symbol_nonexistent_path_is_usage_error() {
    // Review round #9: the routing hint stays open-free, but the path must
    // EXIST — a hallucinated path used to start a server and return global
    // results with no signal that the path was fake, sending every later
    // edit down the phantom route.
    let dir = tempfile::tempdir().expect("tempdir");
    let (manager, log) = mock_manager(dir.path(), &[("rs", "rust")], json!({}));
    let tool = LspTool::new(Arc::clone(&manager));
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "workspaceSymbol",
            "file_path": dir.path().join("phantom.rs").to_string_lossy(),
            "query": "main"
        }),
    )
    .await;
    assert!(
        output.is_error,
        "the phantom path is rejected: {}",
        output.text
    );
    assert!(
        output.text.contains("cannot stat"),
        "the error names the stat failure: {}",
        output.text
    );
    assert!(
        read_log(&log).is_empty(),
        "no server was ever started for a phantom path: {:?}",
        read_log(&log)
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_references_filtered_by_git_ignore() {
    let dir = tempfile::tempdir().expect("tempdir");
    // A real git repository whose target/ directory is ignored.
    let init = std::process::Command::new("git")
        .arg("init")
        .current_dir(dir.path())
        .output()
        .expect("git init runs");
    assert!(init.status.success(), "git init succeeds");
    std::fs::write(dir.path().join(".gitignore"), "target/\n").expect("gitignore writes");
    let source = write_source(dir.path(), "src/main.rs", "fn main() {}\n");
    let generated = write_source(dir.path(), "target/gen.rs", "fn generated() {}\n");
    // A result OUTSIDE the repository (registry sources, macro expansions):
    // the batched argv form fatal-errorred (exit 128) on it and abandoned
    // the WHOLE filter — the mixed batch is the C12 regression shape.
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let outside = write_source(outside_dir.path(), "ext/ref.rs", "fn ext() {}\n");
    let source_uri = format!("file://{}", source.to_string_lossy());
    let generated_uri = format!("file://{}", generated.to_string_lossy());
    let outside_uri = format!("file://{}", outside.to_string_lossy());
    let script = json!({
        "request_rules": [
            {"method": "textDocument/references",
             "result": [
                {"uri": source_uri, "range": range_json(0, 3, 7)},
                {"uri": generated_uri, "range": range_json(0, 3, 7)},
                {"uri": outside_uri, "range": range_json(0, 3, 7)}
             ]}
        ]
    });
    let (manager, _log) = mock_manager(dir.path(), &[("rs", "rust")], script);
    let tool = LspTool::new(Arc::clone(&manager));
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "findReferences",
            "file_path": source.to_string_lossy(),
            "line": 1,
            "character": 4
        }),
    )
    .await;
    assert!(!output.is_error, "references succeed: {}", output.text);
    assert!(output.text.contains("src/main.rs"), "{}", output.text);
    assert!(
        !output.text.contains("target/gen.rs"),
        "the git-ignored entry was filtered even in a mixed batch: {}",
        output.text
    );
    assert!(
        output.text.contains("ext/ref.rs"),
        "the outside-repo reference survives the filter (it can never be ignored): {}",
        output.text
    );

    // Outside a git repository the filter steps aside and the list passes
    // through whole (git unavailable = no filtering).
    let plain = tempfile::tempdir().expect("tempdir");
    let plain_ctx = tool_ctx(plain.path());
    let output = run_tool(
        &tool,
        &plain_ctx,
        json!({
            "operation": "findReferences",
            "file_path": source.to_string_lossy(),
            "line": 1,
            "character": 4
        }),
    )
    .await;
    assert!(!output.is_error, "references succeed: {}", output.text);
    assert!(
        output.text.contains("target/gen.rs"),
        "git unavailable keeps every result: {}",
        output.text
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_tool_output_truncated_at_limit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let huge = "x".repeat(120_000);
    let script = json!({
        "request_rules": [
            {"method": "textDocument/hover",
             "result": {"contents": {"kind": "markdown", "value": huge}}}
        ]
    });
    let (manager, _log) = mock_manager(dir.path(), &[("rs", "rust")], script);
    let tool = LspTool::new(Arc::clone(&manager));
    let source = write_source(dir.path(), "main.rs", "fn main() {}\n");
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": source.to_string_lossy(),
            "line": 1,
            "character": 1
        }),
    )
    .await;
    assert!(!output.is_error, "hover succeeds");
    assert!(
        output.text.chars().count() <= 100_000,
        "the output fits the budget: {} chars",
        output.text.chars().count()
    );
    assert!(
        output.text.ends_with("...[truncated]"),
        "the truncation marker is appended"
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_route_miss_returns_no_server_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (manager, _log) = mock_manager(dir.path(), &[("rs", "rust")], json!({}));
    let tool = LspTool::new(Arc::clone(&manager));
    let source = write_source(dir.path(), "script.py", "print(1)\n");
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": source.to_string_lossy(),
            "line": 1,
            "character": 1
        }),
    )
    .await;
    assert!(output.is_error, "the unrouted extension rides is_error");
    assert!(
        output.text.contains("no lsp server") && output.text.contains("py"),
        "the text names the missing route: {}",
        output.text
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_tool_empty_result_explanatory_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = json!({
        "request_rules": [
            {"method": "textDocument/definition", "result": Value::Null}
        ]
    });
    let (manager, _log) = mock_manager(dir.path(), &[("rs", "rust")], script);
    let tool = LspTool::new(Arc::clone(&manager));
    let source = write_source(dir.path(), "main.rs", "fn main() {}\n");
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "goToDefinition",
            "file_path": source.to_string_lossy(),
            "line": 1,
            "character": 3
        }),
    )
    .await;
    assert!(
        !output.is_error,
        "an empty result is not an error: {}",
        output.text
    );
    assert!(
        output.text.contains("No definition found") && output.text.contains("not on a symbol"),
        "the explanatory text lands: {}",
        output.text
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_tool_invalid_args_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (manager, log) = mock_manager(dir.path(), &[("rs", "rust")], json!({}));
    let tool = LspTool::new(Arc::clone(&manager));
    let source = write_source(dir.path(), "main.rs", "fn main() {}\n");
    let ctx = tool_ctx(dir.path());
    // Missing `character`.
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": source.to_string_lossy(),
            "line": 1
        }),
    )
    .await;
    assert!(output.is_error);
    assert!(output.text.contains("character"), "{}", output.text);
    // A negative `line`.
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": source.to_string_lossy(),
            "line": -1,
            "character": 1
        }),
    )
    .await;
    assert!(output.is_error);
    assert!(output.text.contains("1-based"), "{}", output.text);
    // An unknown operation.
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "rename",
            "file_path": source.to_string_lossy()
        }),
    )
    .await;
    assert!(output.is_error);
    assert!(output.text.contains("unknown operation"), "{}", output.text);
    assert!(
        !log.exists(),
        "no LSP request (and no spawn) ever happened for invalid args: {:?}",
        read_log(&log)
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_tool_workspace_symbol_with_file_path_never_opens() {
    // Review round C13: the workspaceSymbol `file_path` is a ROUTING hint
    // only — the global read-only query must not open the document (no
    // full-file read, no didOpen, no LRU occupancy) nor trip the 10MB gate
    // on an unrelated large file.
    let dir = tempfile::tempdir().expect("tempdir");
    let (manager, log) = mock_manager(dir.path(), &[("rs", "rust")], json!({}));
    let tool = LspTool::new(Arc::clone(&manager));
    let source = write_source(dir.path(), "main.rs", "fn main() {}\n");
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "workspaceSymbol",
            "file_path": source.to_string_lossy(),
            "query": "main"
        }),
    )
    .await;
    assert!(!output.is_error, "the query resolves: {}", output.text);
    assert!(
        !read_log(&log).contains(&"textDocument/didOpen".to_owned()),
        "the routing hint never opened the document: {:?}",
        read_log(&log)
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_tool_oversized_arg_error_is_bounded() {
    // Review round C14: an offending JSON argument echoes BOUNDED — the
    // raw `Value` display was an unbounded channel into the model context.
    let dir = tempfile::tempdir().expect("tempdir");
    let (manager, _log) = mock_manager(dir.path(), &[("rs", "rust")], json!({}));
    let tool = LspTool::new(Arc::clone(&manager));
    let source = write_source(dir.path(), "main.rs", "fn main() {}\n");
    let ctx = tool_ctx(dir.path());
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "hover",
            "file_path": source.to_string_lossy(),
            "line": "x".repeat(200_000),
            "character": 1
        }),
    )
    .await;
    assert!(output.is_error, "the oversized value is rejected");
    assert!(
        output.text.len() < 1_000,
        "the error stays bounded: {} bytes",
        output.text.len()
    );
    assert!(
        output.text.contains("total") && output.text.contains("bytes"),
        "a long value collapses to a byte summary: {}",
        output.text
    );
    manager.shutdown_all().await;
}

#[tokio::test]
async fn test_lsp_parse_args_error_echo_bounded() {
    // Review round #5: parse_args echoed the raw `operation` argument on
    // its error sites and run()'s early exit bypassed the output budget —
    // the sibling path C14 closed for `Value` echoes. A 200KB operation
    // string must surface as a bounded error, not an unbounded channel.
    let dir = tempfile::tempdir().expect("tempdir");
    let (manager, _log) = mock_manager(dir.path(), &[("rs", "rust")], json!({}));
    let tool = LspTool::new(Arc::clone(&manager));
    let ctx = tool_ctx(dir.path());
    let giant = "x".repeat(200_000);
    let output = run_tool(&tool, &ctx, json!({"operation": giant})).await;
    assert!(output.is_error, "the unknown operation is rejected");
    assert!(
        output.text.chars().count() < 1_000,
        "the echoed argument is bounded: {} chars",
        output.text.chars().count()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_lsp_git_ignore_filter_survives_symlinked_aliases() {
    // Review round #4: rev-parse's root is CANONICAL while caller paths may
    // be aliases (symlinked workspace, macOS /private/var). The pre-fix
    // textual prefix match then mismatched on every path and failed OPEN —
    // the ignored entry leaked into the model context. The canonicalize
    // fallback re-aligns the two; here the results carry alias-shaped URIs
    // while the repository root reads back as the real path.
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("target")).expect("target dir");
    std::fs::write(dir.path().join(".gitignore"), "target/\n").expect("gitignore writes");
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .output()
        .expect("git init runs");
    assert!(init.status.success(), "git init succeeded");
    std::fs::write(dir.path().join("main.rs"), "fn main() {}\n").expect("source writes");
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(dir.path(), &alias).expect("symlink creates");
    let script = json!({
        "request_rules": [
            {"method": "textDocument/references", "result": [
                {"uri": format!("file://{}/main.rs", alias.display()), "range": range_json(0, 0, 4)},
                {"uri": format!("file://{}/target/gen.rs", alias.display()), "range": range_json(0, 0, 4)}
            ]}
        ]
    });
    let (manager, _log) = mock_manager(dir.path(), &[("rs", "rust")], script);
    let tool = LspTool::new(Arc::clone(&manager));
    let ctx = ToolContext::new(alias.clone(), dir.path().join(".spill"));
    let output = run_tool(
        &tool,
        &ctx,
        json!({
            "operation": "findReferences",
            "file_path": format!("{}/main.rs", alias.display()),
            "line": 1,
            "character": 4
        }),
    )
    .await;
    assert!(!output.is_error, "references resolve: {}", output.text);
    assert!(output.text.contains("main.rs"), "{}", output.text);
    assert!(
        !output.text.contains("gen.rs"),
        "the ignored entry is filtered even through the alias: {}",
        output.text
    );
    manager.shutdown_all().await;
}
