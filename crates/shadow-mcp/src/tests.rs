//! Unit tests for MCP sanitization and connect failure (contract 012).

use crate::{DATA_BOUNDARY, McpClient, McpErrorKind, McpServerConfig, sanitize_for_context};
use shadow_protocol::EventKind;

#[test]
fn test_untrusted_server_sanitized() {
    // Untrusted content carrying invisible control characters (BEL, ESC, NUL).
    let dirty = "hello\u{0007}\u{001b}[31mworld\u{0000}";
    let cleaned = sanitize_for_context(dirty);
    assert!(
        cleaned.contains(DATA_BOUNDARY),
        "content is data-boundary wrapped"
    );
    assert!(!cleaned.contains('\u{0007}'), "BEL stripped");
    assert!(!cleaned.contains('\u{001b}'), "ESC stripped");
    assert!(!cleaned.contains('\u{0000}'), "NUL stripped");
    assert!(cleaned.contains("hello"), "visible text preserved");
    assert!(cleaned.contains("world"));

    // Contract 033 layers: invisible Unicode (tag characters, bidi
    // overrides) is stripped before the boundary wrap.
    let hidden = "safe\u{E_0052}\u{E_004D}\u{202E}text";
    let cleaned = sanitize_for_context(hidden);
    assert!(!cleaned.contains('\u{E_0052}'), "tag chars stripped");
    assert!(!cleaned.contains('\u{202E}'), "bidi override stripped");
    assert!(cleaned.contains("safetext"), "visible text preserved");
}

#[tokio::test]
async fn test_mcp_connect_failure() {
    // A stdio server whose command does not exist cannot be spawned.
    let config = McpServerConfig::stdio("nope", vec!["/nonexistent/mcp-server".to_owned()]);
    let error = McpClient::connect(&config)
        .await
        .expect_err("connect fails");
    assert_eq!(
        error.kind(),
        McpErrorKind::Transport,
        "connect failure is a transport error: {error}"
    );
    // The error maps to a session `error` event (contract 012 事件流).
    let event = error.event_kind();
    assert!(
        matches!(&event, EventKind::Error { kind, .. } if kind == "mcp_transport"),
        "maps to a session error event: {event:?}"
    );
}
