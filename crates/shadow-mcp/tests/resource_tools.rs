//! Contract 226 resource-tool integration tests: the model-facing pair
//! `ListMcpResourcesTool` / `ReadMcpResourceTool` driven against the real
//! `shadow-mcp-mock` over stdio, plus the orchestrator-level sanitize face.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::json;
use shadow_core::builtin::builtin_registry;
use shadow_core::toolkit::ResultLimits;
use shadow_core::toolkit::{Tool, ToolContext, ToolError, ToolOrchestrator};
use shadow_mcp::{McpClient, McpResourceTool, McpResourcesHub, McpServerConfig};
use tokio::sync::Mutex;

/// Connects one `shadow-mcp-mock` stdio server and completes the handshake.
async fn connect_mock(name: &str, extra_args: &[&str]) -> Arc<Mutex<McpClient>> {
    let exe = env!("CARGO_BIN_EXE_shadow-mcp-mock").to_owned();
    let mut argv = vec![exe];
    argv.extend(extra_args.iter().map(|arg| (*arg).to_owned()));
    let config = McpServerConfig::stdio(name, argv);
    let mut client = McpClient::connect(&config).await.expect("connects");
    client.initialize().await.expect("initializes");
    Arc::new(Mutex::new(client))
}

/// A hub over the named mocks, each connected with `extra_args`.
async fn hub_with(servers: &[(&str, &[&str])]) -> McpResourcesHub {
    let mut clients = BTreeMap::new();
    for (name, args) in servers {
        clients.insert((*name).to_owned(), connect_mock(name, args).await);
    }
    McpResourcesHub::new(clients)
}

fn context() -> ToolContext {
    ToolContext::new(std::env::temp_dir(), std::env::temp_dir())
}

#[tokio::test]
async fn test_list_mcp_resources_lists_all_servers() {
    let hub = hub_with(&[("alpha", &[]), ("beta", &[])]).await;
    let tool = McpResourceTool::list(hub);
    let output = tool
        .run(&context(), json!({}))
        .await
        .expect("the listing runs");
    assert!(
        output.text.contains("[alpha] file:///mock/a.txt"),
        "{}",
        output.text
    );
    assert!(
        output.text.contains("[beta] file:///mock/a.txt"),
        "{}",
        output.text
    );
    assert!(!output.is_error, "a cross-server listing is a success face");
}

#[tokio::test]
async fn test_list_mcp_resources_filters_by_server() {
    let hub = hub_with(&[("alpha", &[]), ("beta", &[])]).await;
    let tool = McpResourceTool::list(hub);
    let output = tool
        .run(&context(), json!({ "server": "alpha" }))
        .await
        .expect("the filtered listing runs");
    assert!(output.text.contains("[alpha] "), "{}", output.text);
    assert!(
        !output.text.contains("[beta]"),
        "the filter excludes the other server: {}",
        output.text
    );
}

#[tokio::test]
async fn test_read_mcp_resource_returns_text() {
    let hub = hub_with(&[("alpha", &[])]).await;
    let tool = McpResourceTool::read(hub);
    let output = tool
        .run(
            &context(),
            json!({ "server": "alpha", "uri": "file:///mock/a.txt" }),
        )
        .await
        .expect("the read runs");
    assert!(
        output.text.contains("resource-a-body"),
        "the text content rides the output: {}",
        output.text
    );
}

#[tokio::test]
async fn test_read_mcp_resource_blob_persisted() {
    let hub = hub_with(&[("alpha", &[])]).await;
    let tool = McpResourceTool::read(hub);
    let output = tool
        .run(
            &context(),
            json!({ "server": "alpha", "uri": "file:///mock/blob.bin" }),
        )
        .await
        .expect("the read runs");
    let marker = "saved to ";
    let path_start = output
        .text
        .find(marker)
        .expect("the output names the persisted file")
        + marker.len();
    let path_end = output.text[path_start..]
        .find('\n')
        .map_or(output.text.len(), |p| path_start + p);
    let path = output.text[path_start..path_end].trim();
    let bytes = std::fs::read(path).expect("the blob file exists");
    assert_eq!(
        bytes, b"SHADOW-BLOB-BYTES",
        "the persisted bytes decode exactly"
    );
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn test_read_mcp_resource_capability_gated() {
    let hub = hub_with(&[("bare", &["--no-resources"])]).await;
    let tool = McpResourceTool::read(hub);
    let error = tool
        .run(
            &context(),
            json!({ "server": "bare", "uri": "file:///mock/a.txt" }),
        )
        .await
        .expect_err("the missing capability refuses the call");
    assert!(
        matches!(&error, ToolError::Execution { message, .. } if message.contains("does not support resources")),
        "the refusal names the capability: {error}"
    );
}

#[tokio::test]
async fn test_read_mcp_resource_unknown_server_errors() {
    let hub = hub_with(&[("alpha", &[])]).await;
    let tool = McpResourceTool::read(hub);
    let error = tool
        .run(
            &context(),
            json!({ "server": "ghost", "uri": "file:///mock/a.txt" }),
        )
        .await
        .expect_err("an unknown server refuses the call");
    assert!(
        matches!(&error, ToolError::Execution { message, .. } if message.contains("ghost") && message.contains("alpha")),
        "the refusal names the unknown server AND the available ones: {error}"
    );
}

#[tokio::test]
async fn test_resource_content_sanitized() {
    // The dirty resource carries invisible characters; driven through the
    // REAL orchestrator, the contract-033 chokepoint must sanitize the text
    // AND boundary-wrap it (external_output tools never ship raw).
    let hub = hub_with(&[("alpha", &[])]).await;
    let registry = builtin_registry();
    let _ = shadow_mcp::register_mcp_resource_tools(&registry, &hub);
    let orchestrator = ToolOrchestrator::new(Arc::new(registry), ResultLimits::default());
    let outcomes = orchestrator
        .execute(
            Arc::new(context()),
            vec![shadow_core::toolkit::ToolCallRequest {
                call_id: "c1".to_owned(),
                tool_name: "ReadMcpResourceTool".to_owned(),
                arguments: json!({ "server": "alpha", "uri": "file:///mock/dirty.txt" }),
                original_order: 0,
            }],
        )
        .await;
    assert_eq!(outcomes.len(), 1);
    assert!(
        outcomes[0].ok,
        "the read succeeds: {:?}",
        outcomes[0].reference
    );
    assert!(
        matches!(
            &outcomes[0].reference,
            shadow_protocol::ToolResultRef::Inline(_)
        ),
        "a small result stays inline: {:?}",
        outcomes[0].reference
    );
    let shadow_protocol::ToolResultRef::Inline(text) = &outcomes[0].reference else {
        unreachable!("classified inline by the matches! assert above")
    };
    let text = text.clone();
    assert!(
        text.contains(shadow_sanitize::EXTERNAL_DATA_BOUNDARY),
        "the result rides the data boundary at the orchestrator chokepoint: {text:?}"
    );
    assert!(
        !text.contains('\u{0007}') && !text.contains('\u{200b}'),
        "the invisible characters are stripped before the model sees them: {text:?}"
    );
    assert!(
        text.contains("dirty") && text.contains("resource"),
        "the visible body survives the cleaning: {text:?}"
    );
}

#[tokio::test]
async fn test_list_mcp_resources_follows_pagination() {
    // The 2026-10-01 review fix: a paged listing is followed to exhaustion —
    // the tool output carries BOTH pages, not a silent first page.
    let hub = hub_with(&[("paged", &["--page-resources"])]).await;
    let tool = McpResourceTool::list(hub);
    let output = tool
        .run(&context(), json!({}))
        .await
        .expect("the listing runs");
    assert!(
        output.text.contains("file:///mock/a.txt") && output.text.contains("mock-a"),
        "page one rides the output: {}",
        output.text
    );
    assert!(
        output.text.contains("file:///mock/blob.bin") && output.text.contains("mock-blob"),
        "page two rides the output (nextCursor followed): {}",
        output.text
    );
}

#[test]
fn test_persist_blob_refuses_oversize() {
    // The 2026-10-01 review fix: a blob past the byte cap is refused by
    // name — nothing is decoded to disk.
    let oversized = "A".repeat(64 * 1024 * 1024 / 3 * 4 + 8);
    let error = tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(async { shadow_mcp::persist_blob_for_test(&oversized, None).await })
        .expect_err("the oversize blob refuses");
    assert!(
        error.contains("too large to persist"),
        "the refusal names the cap: {error}"
    );
}
