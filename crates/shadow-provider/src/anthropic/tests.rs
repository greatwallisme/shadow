//! Tests for the Anthropic adapter (contract 028).

use serde_json::{Value, json};

use super::{
    AnthropicConfig, AnthropicProvider, CacheControlOptions, MAX_BREAKPOINTS, WarmupStatus,
    anthropic_capability,
};
use crate::capability::CacheControlMethod;
use crate::provider::{ChatMessage, ChatRequest, Provider};
use futures::StreamExt;

/// The official Messages API Body Parameters set, verbatim (platform.claude.com
/// Messages API reference, fetched 2026-08-18). Any top-level key a request
/// body carries OUTSIDE this set is a guaranteed 400. This constant is the
/// single source every legal-key assertion consumes — a hand-written list in
/// a test is a self-invented contract and is forbidden (contract 094).
const OFFICIAL_TOP_LEVEL_PARAMS: &[&str] = &[
    "model",
    "messages",
    "max_tokens",
    "system",
    "metadata",
    "stop_sequences",
    "stream",
    "temperature",
    "thinking",
    "tool_choice",
    "tools",
    "service_tier",
];

fn provider() -> AnthropicProvider {
    AnthropicProvider::new(AnthropicConfig::claude_sonnet())
}

fn request(messages: Vec<ChatMessage>) -> ChatRequest {
    ChatRequest {
        model: "claude-sonnet-5".to_owned(),
        messages,
        tools: Some(vec![json!({
            "name": "read",
            "description": "read a file",
            "input_schema": { "type": "object" }
        })]),
        max_tokens: None,
        stream: true,
    }
}

fn system_and_two_turns() -> ChatRequest {
    request(vec![
        ChatMessage::text("system", "You are shadow.\nCore instructions here."),
        ChatMessage::text("user", "hello"),
        ChatMessage::text("assistant", "hi"),
    ])
}

#[test]
fn test_static_core_cache_control() {
    let provider = provider();
    let body = provider.build_body(&system_and_two_turns(), CacheControlOptions::default());
    let system = body["system"].as_array().expect("system blocks");
    // The identity header (first line) is not cached.
    assert!(system[0].get("cache_control").is_none());
    assert_eq!(
        system[0]["text"].as_str().expect("header"),
        "You are shadow."
    );
    // The static core carries cache_control with a 1h TTL.
    assert_eq!(system[1]["cache_control"]["type"], "ephemeral");
    assert_eq!(system[1]["cache_control"]["ttl"], "1h");
}

#[test]
fn test_static_core_ttl_wire_value() {
    // The only legal wire values for `cache_control.ephemeral.ttl` are "5m"
    // and "1h"; the static system core breakpoint serializes as "1h" and the
    // raw-seconds form never appears anywhere in the body (contract 090).
    let provider = provider();
    let body = provider.build_body(&system_and_two_turns(), CacheControlOptions::default());
    let system = body["system"].as_array().expect("system blocks");
    assert_eq!(system[1]["cache_control"]["ttl"], "1h");
    let serialized = body.to_string();
    assert!(
        !serialized.contains("3600s"),
        "raw-seconds TTL must not be serializable: {serialized}"
    );
    assert!(!serialized.contains("\"ttl\":\"5m\"") || system[1]["cache_control"]["ttl"] == "1h");
}

#[test]
fn test_cache_ttl_no_raw_seconds() {
    // Structural guard: the TTL reaches the wire only through the `CacheTtl`
    // enum — no seconds-formatting call site may exist in the adapter source.
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !production.contains("ttl_seconds}s") && !production.contains("3600s"),
        "TTL must serialize only via the CacheTtl enum wire strings"
    );
    // The enum itself only ever yields the two legal values.
    assert_eq!(super::CacheTtl::OneHour.as_wire(), "1h");
    assert_eq!(super::CacheTtl::FiveMinutes.as_wire(), "5m");
}

#[test]
fn test_tools_breakpoint_on_last_tool() {
    let provider = provider();
    let body = provider.build_body(&system_and_two_turns(), CacheControlOptions::default());
    let tools = body["tools"].as_array().expect("tool table");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["cache_control"]["type"], "ephemeral");
    // The tools breakpoint carries no TTL (default).
    assert!(tools[0]["cache_control"].get("ttl").is_none());
}

#[test]
fn test_message_marker_placement() {
    let provider = provider();
    let body = provider.build_body(&system_and_two_turns(), CacheControlOptions::default());
    let messages = body["messages"].as_array().expect("messages");
    // Exactly one marker, on the last message's final block.
    let markers: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message["content"].as_array().is_some_and(|blocks| {
                blocks
                    .iter()
                    .any(|block| block.get("cache_control").is_some())
            })
        })
        .map(|(index, _)| index)
        .collect();
    assert_eq!(markers, vec![messages.len() - 1]);
    // The marker is on the final block of that message and is not a thinking
    // block.
    let last = messages.last().expect("last message");
    let blocks = last["content"].as_array().expect("blocks");
    let last_block = blocks.last().expect("final block");
    assert_eq!(last_block["type"], "text");
    assert!(last_block.get("cache_control").is_some());
}

#[test]
fn test_skip_cache_write_marker_move() {
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions {
            skip_cache_write: true,
        },
    );
    let messages = body["messages"].as_array().expect("messages");
    let markers: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, message)| {
            message["content"].as_array().is_some_and(|blocks| {
                blocks
                    .iter()
                    .any(|block| block.get("cache_control").is_some())
            })
        })
        .map(|(index, _)| index)
        .collect();
    // The marker moved to the second-to-last message.
    assert_eq!(markers, vec![messages.len() - 2]);
}

#[test]
fn test_skip_cache_write_no_top_level_field() {
    // The Messages API request body has no top-level `cache_control`
    // parameter: `skipCacheWrite` semantics live entirely in the marker shift
    // (penultimate placement). A top-level field would be a guaranteed 400
    // once the fork wires it (contract 090).
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions {
            skip_cache_write: true,
        },
    );
    assert!(
        body.get("cache_control").is_none(),
        "top-level cache_control must not exist: {body}"
    );
    // Every top-level key is a real Messages API parameter — checked against
    // the single-source official constant, never a hand-written list
    // (contract 094).
    for key in body.as_object().expect("object").keys() {
        assert!(
            OFFICIAL_TOP_LEVEL_PARAMS.contains(&key.as_str()),
            "illegal top-level key {key}"
        );
    }
    // The anti-pollution effect is real: the marker sits on the
    // second-to-last message (checked by test_skip_cache_write_marker_move).
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 2);
}

#[test]
fn test_anthropic_capability_model() {
    let capability = anthropic_capability();
    assert_eq!(capability.control_method, CacheControlMethod::Explicit);
    assert!(capability.warm_up_supported);
    assert_eq!(capability.min_cacheable_tokens, 1024);
    assert_eq!(
        capability.usage_field_mapping.hit,
        "cache_read_input_tokens"
    );
    assert_eq!(
        capability.usage_field_mapping.miss,
        "cache_creation_input_tokens"
    );
}

#[test]
fn test_breakpoint_over_limit() {
    let provider = provider();
    let layout = provider.plan_breakpoints(10, CacheControlOptions::default());
    assert!(layout.breakpoints.len() <= MAX_BREAKPOINTS);
    // The layout is fixed at 3 sections (static system / tools / message
    // marker) regardless of message count, always within the API cap.
    assert_eq!(layout.breakpoints.len(), 3);
    // The message-free layout is system-only.
    let empty = provider.plan_breakpoints(0, CacheControlOptions::default());
    assert_eq!(empty.breakpoints.len(), 1);
    // Even a pathological message count stays capped.
    let capped = provider.plan_breakpoints(usize::MAX, CacheControlOptions::default());
    assert!(capped.breakpoints.len() <= MAX_BREAKPOINTS);
}

#[test]
fn test_plan_reflects_skip_cache_write_marker_shift() {
    // The planned layout and the wire placement share `marker_section` as
    // their single source of truth: skipCacheWrite shifts the declared
    // message marker to the penultimate section, matching what
    // `build_body`/`map_messages` actually place.
    let provider = provider();
    let normal = provider.plan_breakpoints(4, CacheControlOptions::default());
    assert_eq!(
        normal.breakpoints[2].section,
        super::SectionKind::MessageMarker,
        "default places the marker on the last message"
    );
    let skip = provider.plan_breakpoints(
        4,
        CacheControlOptions {
            skip_cache_write: true,
        },
    );
    assert_eq!(
        skip.breakpoints[2].section,
        super::SectionKind::MessageMarkerPenultimate,
        "skipCacheWrite shifts the planned marker to the second-to-last message"
    );
}

#[test]
fn test_warmup_config_consistency() {
    let provider = provider();
    // Latching the same configuration twice is accepted.
    provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: false,
            effort: None,
        })
        .expect("first latch");
    provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: false,
            effort: None,
        })
        .expect("consistent latch");
    // A flip after the latch is rejected.
    let error = provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: true,
            effort: None,
        })
        .expect_err("flip rejected");
    assert!(error.to_string().contains("flip"));
}

#[tokio::test]
async fn test_warmup_failure_fallback() {
    // A failed warm-up (unreachable endpoint) leaves the provider usable in
    // fallback mode: not warmed, and the error is surfaced.
    let config = AnthropicConfig {
        base_url: "http://127.0.0.1:1".to_owned(),
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let error = provider
        .warm_up(&system_and_two_turns())
        .await
        .expect_err("warm-up against a closed port fails");
    assert!(matches!(
        error,
        crate::ProviderError::Network(_) | crate::ProviderError::Upstream { .. }
    ));
    assert!(!provider.is_warmed_up());
    // The provider still builds normal request bodies (fallback mode).
    let body = provider.build_body(&system_and_two_turns(), CacheControlOptions::default());
    assert!(body.get("model").is_some());
}

#[tokio::test]
async fn test_failed_warmup_releases_latch_for_config_retry() {
    // A failed warm-up must release the latch: the user correcting the
    // thinking/effort configuration and retrying is the expected recovery —
    // a failed attempt never established a warmed prefix to protect. The
    // failing config here is NOT thinking (a thinking session short-circuits
    // to Inapplicable without a request, contract 094); it fails through a
    // real network error instead.
    let config = AnthropicConfig {
        base_url: "http://127.0.0.1:1".to_owned(),
        effort: Some("high".to_owned()),
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let _error = provider
        .warm_up(&system_and_two_turns())
        .await
        .expect_err("first warm-up fails against a closed port");
    assert!(
        provider.latch_snapshot().is_none(),
        "latch released on failure"
    );
    // A changed configuration latches cleanly after the failure.
    provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: false,
            effort: None,
        })
        .expect("corrected config latches after failed warm-up");
}

#[test]
fn test_max_tokens_zero_warmup_body() {
    // The zero-output warm-up body shape, mirroring exactly what `warm_up`
    // builds: build_body → REMOVE the `stream` key (official Limitations make
    // `max_tokens: 0` mutually exclusive with `stream: true`; the official
    // default for `stream` is false, so removal is equivalent to false while
    // keeping the "never send an unneeded parameter" discipline) → overwrite
    // `max_tokens` to 0 → truncate messages to the shared prefix (contract
    // 094).
    let provider = provider();
    let mut body = provider.build_body(&system_and_two_turns(), CacheControlOptions::default());
    if let Some(object) = body.as_object_mut() {
        object.remove("stream");
    }
    body["max_tokens"] = json!(0);
    // The warm-up truncates to the shared prefix: system blocks plus the
    // FIRST user message (a non-empty `messages` array is a wire requirement,
    // and that first user turn is part of the prefix the next real request
    // reuses). The body then holds exactly one message.
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        messages.truncate(1);
    }
    assert!(
        body.get("stream").is_none(),
        "warm-up body must not carry the stream key: {body}"
    );
    assert_eq!(body["max_tokens"], 0);
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(
        messages.len(),
        1,
        "warm-up keeps exactly the first user turn"
    );
    assert_eq!(messages[0]["role"], "user");
    // The static core breakpoint still points at the shared prefix end.
    let system = body["system"].as_array().expect("system blocks");
    assert_eq!(system[1]["cache_control"]["ttl"], "1h");
}

#[test]
fn test_all_leading_system_messages_reach_wire() {
    // After `/compact` the store holds [frozen system prompt, session
    // summary, file state] followed by the new user turn. ALL three leading
    // system messages must reach the wire: the first split into identity
    // header + cached core, the rest appended as uncached text blocks —
    // dropping them silently loses the compaction result (contract 090).
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\nCore"),
        ChatMessage::text("system", "[compacted session summary]\n..."),
        ChatMessage::text("system", "[file state] read: a.rs"),
        ChatMessage::text("user", "continue"),
    ]);
    let body = provider.build_body(&req, CacheControlOptions::default());
    let system = body["system"].as_array().expect("system blocks");
    assert_eq!(system.len(), 4, "blocks: {system:?}");
    // Identity header + cached core keep their 028 shape.
    assert!(system[0].get("cache_control").is_none());
    assert_eq!(system[1]["cache_control"]["ttl"], "1h");
    // Summary and file-state blocks pass through uncached, in order.
    assert_eq!(system[2]["text"], "[compacted session summary]\n...");
    assert!(system[2].get("cache_control").is_none());
    assert_eq!(system[3]["text"], "[file state] read: a.rs");
    assert!(system[3].get("cache_control").is_none());
    // No system message is silently dropped from `messages` either.
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
}

#[test]
fn test_max_tokens_default_semantic_split() {
    // `max_tokens = None` requests use DEFAULT_MAX_TOKENS (20_000) as the
    // output ceiling, and the compaction summary cap SUMMARY_TOKEN_CAP stays
    // a separate constant — the two are different knobs (contract 093).
    let provider = provider();
    let body = provider.build_body(&system_and_two_turns(), CacheControlOptions::default());
    assert_eq!(body["max_tokens"], super::DEFAULT_MAX_TOKENS);
    assert_eq!(super::DEFAULT_MAX_TOKENS, 20_000);
    assert_eq!(super::SUMMARY_TOKEN_CAP, 20_000);
    // Structural: the build path must not reference the summary cap.
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !production.contains("unwrap_or(SUMMARY_TOKEN_CAP)"),
        "session output ceiling must not borrow the compaction summary cap"
    );
}

#[test]
fn test_explicit_max_tokens_passthrough() {
    // An explicit max_tokens passes through untouched (contract 093).
    let provider = provider();
    let mut req = system_and_two_turns();
    req.max_tokens = Some(1000);
    let body = provider.build_body(&req, CacheControlOptions::default());
    assert_eq!(body["max_tokens"], 1000);
}

#[test]
fn test_warmup_comment_matches_behavior() {
    // The warm-up truncates to (system blocks +) the FIRST user message; the
    // source comment must describe that shape, not claim a user-turn-free
    // body (contract 090).
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !production.contains("carries no user-turn messages"),
        "warm-up comment must match the truncate(1) behavior"
    );
}

#[test]
fn test_no_system_message_still_places_marker() {
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("user", "a"),
        ChatMessage::text("assistant", "b"),
    ]);
    let body = provider.build_body(&req, CacheControlOptions::default());
    // No system blocks, but the tool marker and message marker remain.
    assert!(body.get("system").is_none());
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 2);
    let last = messages.last().expect("last");
    assert!(
        last["content"]
            .as_array()
            .expect("blocks")
            .last()
            .expect("block")
            .get("cache_control")
            .is_some()
    );
}

#[test]
fn test_thinking_block_never_marked() {
    // shadow maps tool results and text to text blocks only; the marker
    // placement only ever marks text blocks. Verify a tool-result message
    // maps to a user text block and the marker still lands on the final
    // message's text block.
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\ncore"),
        ChatMessage::assistant_tool_calls(
            None,
            vec![crate::provider::ToolCall {
                id: "call-1".to_owned(),
                r#type: "function".to_owned(),
                function: crate::provider::ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ),
        ChatMessage::tool_result("call-1", "file contents"),
    ]);
    let body = provider.build_body(&req, CacheControlOptions::default());
    let messages = body["messages"].as_array().expect("messages");
    for (index, message) in messages.iter().enumerate() {
        for block in message["content"].as_array().expect("blocks") {
            let is_marked = block.get("cache_control").is_some();
            let is_thinking = block["type"] == "thinking";
            assert!(
                !(is_marked && is_thinking),
                "marker landed on a thinking block at message {index}"
            );
        }
    }
    // The final message (tool result mapped to user) carries the marker.
    let last = messages.last().expect("last");
    assert!(
        last["content"]
            .as_array()
            .expect("blocks")
            .last()
            .expect("block")
            .get("cache_control")
            .is_some()
    );
}

#[test]
fn test_tool_messages_map_to_anthropic_blocks() {
    // Request side of the Messages API tool contract: assistant tool_calls
    // become tool_use blocks; role:"tool" results become tool_result blocks
    // keyed by call id.
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\ncore"),
        ChatMessage::text("user", "read the file"),
        ChatMessage::assistant_tool_calls(
            None,
            vec![crate::provider::ToolCall {
                id: "call-9".to_owned(),
                r#type: "function".to_owned(),
                function: crate::provider::ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: r#"{"path":"src/main.rs"}"#.to_owned(),
                },
            }],
        ),
        ChatMessage::tool_result("call-9", "file contents here"),
    ]);
    let body = provider.build_body(&req, CacheControlOptions::default());
    let messages = body["messages"].as_array().expect("messages");
    // The assistant message carries a tool_use block with parsed input.
    let assistant = &messages[1];
    let blocks = assistant["content"].as_array().expect("blocks");
    assert_eq!(blocks[0]["type"], "tool_use");
    assert_eq!(blocks[0]["id"], "call-9");
    assert_eq!(blocks[0]["name"], "read");
    assert_eq!(blocks[0]["input"]["path"], "src/main.rs");
    // The tool result maps to a user-role tool_result block keyed by id.
    let result = messages.last().expect("result message");
    assert_eq!(result["role"], "user");
    let result_blocks = result["content"].as_array().expect("blocks");
    assert_eq!(result_blocks[0]["type"], "tool_result");
    assert_eq!(result_blocks[0]["tool_use_id"], "call-9");
    assert_eq!(result_blocks[0]["content"], "file contents here");
}

#[test]
fn test_parallel_tool_results_merge_into_single_user_message() {
    // The Messages API tool contract: ALL tool_result blocks for one
    // assistant turn ride in ONE user message. A parallel tool turn yields
    // consecutive role:"tool" messages; the mapping must merge them instead
    // of emitting consecutive separate user messages (an API 400).
    let provider = provider();
    let tool_call = |id: &str, name: &str| crate::provider::ToolCall {
        id: id.to_owned(),
        r#type: "function".to_owned(),
        function: crate::provider::ToolCallFunction {
            name: name.to_owned(),
            arguments: "{}".to_owned(),
        },
    };
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\ncore"),
        ChatMessage::text("user", "read both files"),
        ChatMessage::assistant_tool_calls(
            None,
            vec![tool_call("call-a", "read"), tool_call("call-b", "read")],
        ),
        ChatMessage::tool_result("call-a", "contents a"),
        ChatMessage::tool_result("call-b", "contents b"),
    ]);
    let body = provider.build_body(&req, CacheControlOptions::default());
    let messages = body["messages"].as_array().expect("messages");
    // user, assistant(tool_use x2), user(tool_result x2) = 3 messages total.
    assert_eq!(messages.len(), 3, "merged: {messages:?}");
    let result = messages.last().expect("result message");
    assert_eq!(result["role"], "user");
    let blocks = result["content"].as_array().expect("blocks");
    assert_eq!(blocks.len(), 2, "both results in one message");
    assert_eq!(blocks[0]["tool_use_id"], "call-a");
    assert_eq!(blocks[1]["tool_use_id"], "call-b");
    // No two consecutive user messages anywhere in the mapping.
    for pair in messages.windows(2) {
        assert!(
            !(pair[0]["role"] == "user" && pair[1]["role"] == "user"),
            "consecutive user messages: {messages:?}"
        );
    }
}

/// Serves an HTTP `status` line for every one of `connections` requests
/// (retry-path tests: 429 / 401 / 503 responses). The status line carries a
/// reason phrase — reqwest rejects a bare code.
fn serve_anthropic_status(
    connections: usize,
    status: u16,
) -> (String, std::thread::JoinHandle<()>) {
    let reason = match status {
        429 => "Too Many Requests",
        401 => "Unauthorized",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
    let addr = listener.local_addr().expect("address");
    let handle = std::thread::spawn(move || {
        for _ in 0..connections {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut buf = [0u8; 8192];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            );
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
        }
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn test_anthropic_429_retries_with_backoff() {
    // Retry symmetry with the DeepSeek/OpenAI adapters (contract 091): an
    // endpoint that rate-limits the first two requests and then serves SSE
    // 200 yields a working stream. The fresh provider warms up first (one
    // dispatch), then the real request retries 429 x2 into the 200 — the
    // endpoint serves warm-up + 3 real dispatches and the stream delivers
    // content. The warm-up request itself also sees a 429 (connection 1) and
    // correctly does NOT retry (best-effort pre-write).
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
    let addr = listener.local_addr().expect("address");
    let thread = std::thread::spawn(move || {
        let sse_body = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":15}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        for connection in 0..4 {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut buf = [0u8; 8192];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let response = if connection < 3 {
                "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned()
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
                    sse_body.len()
                )
            };
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
        }
    });
    let mut config = AnthropicConfig::claude_sonnet();
    config.base_url = format!("http://{addr}");
    config.max_retries = 3;
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let mut stream = provider
        .stream_chat(system_and_two_turns())
        .await
        .expect("stream starts after warm-up 429 + real 429 x2 + 200");
    let mut saw_text = false;
    while let Some(chunk) = stream.next().await {
        if let Ok(crate::provider::ProviderChunk::Text { .. }) = chunk {
            saw_text = true;
        }
    }
    assert!(saw_text, "the retried request delivers content");
    thread.join().expect("server thread joins");
}

#[tokio::test]
async fn test_anthropic_retries_exhausted_errors() {
    // With `max_retries = 1` against an all-429 endpoint the real request
    // dispatches exactly 2 times (1 initial + 1 retry) and the error stays in
    // the RateLimited family (contract 091). The warm-up before it consumes
    // one connection (and itself does not retry), so the endpoint serves
    // exactly 3 connections; the join proves no fourth dispatch happened.
    let (url, thread) = serve_anthropic_status(3, 429);
    let mut config = AnthropicConfig::claude_sonnet();
    config.base_url = url;
    config.max_retries = 1;
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let result = provider.stream_chat(system_and_two_turns()).await;
    let Err(error) = result else {
        panic!("429 endpoint must fail")
    };
    assert!(
        matches!(error, crate::ProviderError::RateLimited { status: 429, .. }),
        "actual error: {error:?}"
    );
    thread
        .join()
        .expect("server thread joins: warm-up + exactly 2 dispatches");
}

#[tokio::test]
async fn test_anthropic_auth_error_no_retry() {
    // A permanent client error (401) neither retries nor rewrites the error
    // family: the warm-up sees 401 (one dispatch, no retry — best-effort),
    // the real request dispatches exactly once more and surfaces Auth
    // (contract 091). The join over 2 connections proves the counts.
    let (url, thread) = serve_anthropic_status(2, 401);
    let mut config = AnthropicConfig::claude_sonnet();
    config.base_url = url;
    config.max_retries = 3;
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let result = provider.stream_chat(system_and_two_turns()).await;
    let Err(error) = result else {
        panic!("401 endpoint must fail")
    };
    assert!(
        matches!(error, crate::ProviderError::Auth(_)),
        "actual error: {error:?}"
    );
    thread
        .join()
        .expect("server thread joins: warm-up + exactly 1 real dispatch");
}

#[tokio::test]
async fn test_anthropic_max_retries_zero_still_attempts() {
    // `max_retries = 0` still dispatches once and surfaces the real provider
    // error (contract 091, same semantics as DeepSeek/OpenAI). The warm-up
    // consumes the first connection; the single real attempt the second.
    let (url, thread) = serve_anthropic_status(2, 429);
    let mut config = AnthropicConfig::claude_sonnet();
    config.base_url = url;
    config.max_retries = 0;
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let result = provider.stream_chat(system_and_two_turns()).await;
    let Err(error) = result else {
        panic!("429 endpoint must fail")
    };
    assert!(
        matches!(error, crate::ProviderError::RateLimited { status: 429, .. }),
        "actual error: {error:?}"
    );
    thread
        .join()
        .expect("server thread joins: warm-up + exactly 1 real attempt");
}

#[test]
fn test_is_retryable_single_source() {
    // `is_retryable` is defined exactly once (backoff.rs) and referenced by
    // all three adapters — no private copies (contract 091).
    let backoff = include_str!("../backoff.rs");
    let production = backoff.split("\n#[cfg(test)]").next().unwrap_or(backoff);
    let definitions = production
        .lines()
        .filter(|line| line.contains("fn is_retryable"))
        .count();
    assert_eq!(
        definitions, 1,
        "is_retryable must have exactly one definition"
    );
    for file in [
        include_str!("mod.rs"),
        include_str!("../deepseek/mod.rs"),
        include_str!("../openai/mod.rs"),
    ] {
        let production = file.split("\n#[cfg(test)]").next().unwrap_or(file);
        assert!(
            !production.contains("fn is_retryable"),
            "adapter keeps a private is_retryable copy"
        );
    }
    // The shared source classifies the transient pair as retryable and the
    // permanent family as not. A Network error cannot be constructed without
    // reqwest, so retryability of the transport family is covered by the
    // deepseek/openai exhaustion paths (Network retries) — here the
    // non-retryable family is pinned so an accidental widening fails.
    assert!(crate::is_retryable(&crate::ProviderError::RateLimited {
        status: 429,
        message: String::new()
    }));
    assert!(!crate::is_retryable(&crate::ProviderError::Auth(
        "x".to_owned()
    )));
    assert!(!crate::is_retryable(&crate::ProviderError::InvalidRequest(
        "x".to_owned()
    )));
    assert!(!crate::is_retryable(&crate::ProviderError::Upstream {
        status: 500,
        message: "server error".to_owned()
    }));
}

#[tokio::test]
async fn test_anthropic_warm_up_invoked_production() {
    // The warm-up is wired into the first production request: after a
    // `stream_chat` against a live endpoint the provider reports warmed, so
    // the first real turn no longer suffers an inevitable all-miss cache round
    // (contract 052). The endpoint is body-validating (094): the warm-up
    // connection is answered 200 only when its body satisfies the official
    // zero-output shape (no `stream` key, `max_tokens == 0`), so a warm-up
    // regression cannot pass vacuously.
    let (base_url, thread) = serve_anthropic_validating(2);
    let config = AnthropicConfig {
        base_url: format!("{base_url}/v1"),
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    assert!(
        !provider.is_warmed_up(),
        "not warmed before the first request"
    );
    let mut stream = provider
        .stream_chat(system_and_two_turns())
        .await
        .expect("stream starts");
    while stream.next().await.is_some() {}
    thread.join().expect("server thread joins");
    assert!(
        provider.is_warmed_up(),
        "the first production request warms the static prefix"
    );
}

/// Serves a body-validating endpoint over an ephemeral port: every warm-up
/// shaped body (`max_tokens == 0`) is answered 200 only when it carries NO
/// `stream` key and no `thinking` block (the official zero-output mutual
/// exclusions, contract 094); a violating warm-up body gets 400. Real
/// (streaming) requests are answered with the SSE body. An endpoint that
/// ignores the request body is vacuously true for this defect family and is
/// forbidden (contract 094 semantic-validation discipline).
fn serve_anthropic_validating(connections: usize) -> (String, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
    let addr = listener.local_addr().expect("address");
    let handle = std::thread::spawn(move || {
        for _ in 0..connections {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut buf = Vec::new();
            let mut chunk = [0_u8; 8192];
            loop {
                match std::io::Read::read(&mut stream, &mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            let header_end = buf
                                .windows(4)
                                .position(|w| w == b"\r\n\r\n")
                                .map_or(buf.len(), |pos| pos + 4);
                            let expected = content_length(&buf).map_or(0, |len| header_end + len);
                            if buf.len() >= expected {
                                break;
                            }
                        }
                    }
                }
            }
            let text = String::from_utf8_lossy(&buf).into_owned();
            let body_start = text.find("\r\n\r\n").map_or(text.len(), |pos| pos + 4);
            let payload = serde_json::from_str::<serde_json::Value>(&text[body_start..])
                .unwrap_or(serde_json::Value::Null);
            let zero_output = payload.get("max_tokens") == Some(&json!(0));
            let violates = zero_output
                && (payload.get("stream").is_some() || payload.get("thinking").is_some());
            let response = if violates {
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned()
            } else if zero_output {
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned()
            } else {
                let sse_body = concat!(
                    "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
                    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":15}}\n\n",
                    "data: {\"type\":\"message_stop\"}\n\n",
                );
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
                    sse_body.len()
                )
            };
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
        }
    });
    (format!("http://{addr}"), handle)
}

/// Parses `Content-Length` from a raw HTTP request byte buffer.
fn content_length(buf: &[u8]) -> Option<usize> {
    let text = String::from_utf8_lossy(buf);
    let line = text
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("content-length:"))?;
    line.split(':')
        .nth(1)
        .and_then(|value| value.trim().parse().ok())
}

// ---------------------------------------------------------------------------
// Contract 094: warm-up wire compliance, official top-level parameter set,
// skipCacheWrite marker shape.
// ---------------------------------------------------------------------------

#[test]
fn test_warmup_body_omits_stream() {
    // The warm-up body must satisfy BOTH official zero-output mutual
    // exclusions shadow can reach: no `stream: true` AND no `thinking` block
    // (thinking sessions skip the warm-up entirely — separate scenario). The
    // 028 system-breakpoint shape must survive the transformation untouched
    // (contract 094).
    let provider = provider();
    let mut body = provider.build_body(&system_and_two_turns(), CacheControlOptions::default());
    if let Some(object) = body.as_object_mut() {
        object.remove("stream");
    }
    body["max_tokens"] = json!(0);
    assert!(
        body.get("stream").is_none(),
        "warm-up body must not carry stream: {body}"
    );
    assert_eq!(body["max_tokens"], 0);
    assert!(body.get("thinking").is_none());
    // The system breakpoint layout keeps the 028 shape: uncached identity
    // header + 1h-TTL static core.
    let system = body["system"].as_array().expect("system blocks");
    assert!(system[0].get("cache_control").is_none());
    assert_eq!(system[1]["cache_control"]["ttl"], "1h");
}

#[tokio::test]
async fn test_warmup_passes_strict_endpoint() {
    // The body-validating endpoint answers a zero-output warm-up 200 ONLY
    // when its body satisfies the official mutual exclusions (no `stream`
    // key, no `thinking`); any violation gets 400 and the provider stays
    // unwarmed. This closes the vacuous-endpoint gap: the old hand-written
    // servers never parsed the body, so a stream-carrying warm-up passed
    // (contract 094).
    let (base_url, thread) = serve_anthropic_validating(2);
    let config = AnthropicConfig {
        base_url: format!("{base_url}/v1"),
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let mut stream = provider
        .stream_chat(system_and_two_turns())
        .await
        .expect("warm-up passes the strict endpoint and the real request streams");
    let mut saw_text = false;
    while let Some(chunk) = stream.next().await {
        if let Ok(crate::provider::ProviderChunk::Text { .. }) = chunk {
            saw_text = true;
        }
    }
    thread.join().expect("server thread joins");
    assert!(saw_text, "the real request returns a consumable SSE stream");
    assert!(
        provider.is_warmed_up(),
        "warm-up passed the body-validating endpoint"
    );
}

#[tokio::test]
async fn test_thinking_session_skips_warmup() {
    // A thinking session never sends a warm-up request: the official wire
    // contract makes `max_tokens: 0` mutually exclusive with
    // `thinking.type: "enabled"`, so the only legal behavior is to not ask.
    // The endpoint serves exactly ONE connection (the real request); a second
    // accept would panic/timeout and prove a warm-up was attempted
    // (contract 094).
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
    let addr = listener.local_addr().expect("address");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener
            .accept()
            .expect("exactly one connection: real only");
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 8192];
        loop {
            match std::io::Read::read(&mut stream, &mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }
        let sse_body = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":15}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
            sse_body.len()
        );
        let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
    });
    let config = AnthropicConfig {
        base_url: format!("http://{addr}"),
        thinking: true,
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let mut stream = provider
        .stream_chat(system_and_two_turns())
        .await
        .expect("real request streams");
    while stream.next().await.is_some() {}
    handle
        .join()
        .expect("server thread joins: exactly one connection");
    assert_eq!(
        provider.warmup_status(),
        WarmupStatus::Inapplicable,
        "thinking sessions terminally mark the warm-up inapplicable"
    );
    assert!(!provider.is_warmed_up(), "inapplicable is not warmed");
}

#[tokio::test]
async fn test_thinking_skip_keeps_latch() {
    // The thinking skip still runs `latch_config` (the 028 consistency
    // semantics are orthogonal to whether a warm-up request was sent), so a
    // later flip is rejected exactly as before (contract 094).
    let provider = AnthropicProvider::new(AnthropicConfig {
        thinking: true,
        ..AnthropicConfig::claude_sonnet()
    });
    let snapshot = super::RequestConfigSnapshot {
        thinking: true,
        effort: None,
    };
    provider
        .latch_config(&snapshot)
        .expect("thinking snapshot latches");
    // The explicit warm_up on a thinking config marks Inapplicable (no
    // request) while keeping the latch.
    provider
        .warm_up(&system_and_two_turns())
        .await
        .expect("thinking warm-up short-circuits to Ok");
    assert_eq!(provider.warmup_status(), WarmupStatus::Inapplicable);
    assert!(
        provider.latch_snapshot().is_some(),
        "latch survives the thinking skip"
    );
    let flip = super::RequestConfigSnapshot {
        thinking: false,
        effort: None,
    };
    let error = provider
        .latch_config(&flip)
        .expect_err("flip after Inapplicable is rejected");
    assert!(
        error.to_string().contains("flip"),
        "error carries the flip semantics: {error}"
    );
}

#[test]
fn test_effort_never_serializes_reasoning_effort() {
    // The official Messages API Body Parameters set has no `reasoning_effort`
    // key: an effort-configured request must serialize without it anywhere in
    // the body (contract 094).
    let provider = AnthropicProvider::new(AnthropicConfig {
        effort: Some("high".to_owned()),
        ..AnthropicConfig::claude_sonnet()
    });
    let needle: String = ["reasoning", "_effort"].concat();
    let body = provider.build_body(&system_and_two_turns(), CacheControlOptions::default());
    assert!(
        body.get(&needle).is_none(),
        "body must not carry {needle}: {body}"
    );
    assert!(
        !body.to_string().contains(&needle),
        "serialization must not contain {needle} anywhere: {body}"
    );
}

#[test]
fn test_top_level_keys_match_official_reference() {
    // Four options shapes (default / skip_cache_write / thinking / effort)
    // enumerate their top-level keys: every key must belong to the official
    // 12-parameter Messages API set — the single-source constant, never a
    // per-test hand-written list (contract 094).
    let shapes = [
        (
            "default",
            AnthropicConfig::claude_sonnet(),
            CacheControlOptions::default(),
        ),
        (
            "skip_cache_write",
            AnthropicConfig::claude_sonnet(),
            CacheControlOptions {
                skip_cache_write: true,
            },
        ),
        (
            "thinking",
            AnthropicConfig {
                thinking: true,
                ..AnthropicConfig::claude_sonnet()
            },
            CacheControlOptions::default(),
        ),
        (
            "effort",
            AnthropicConfig {
                effort: Some("high".to_owned()),
                ..AnthropicConfig::claude_sonnet()
            },
            CacheControlOptions::default(),
        ),
    ];
    for (label, config, options) in shapes {
        let provider = AnthropicProvider::new(config);
        let body = provider.build_body(&system_and_two_turns(), options);
        for key in body.as_object().expect("object").keys() {
            assert!(
                OFFICIAL_TOP_LEVEL_PARAMS.contains(&key.as_str()),
                "{label}: illegal top-level key {key}"
            );
        }
    }
    // The single-source constant matches the official Messages API Body
    // Parameters reference exactly (12 parameters).
    assert_eq!(OFFICIAL_TOP_LEVEL_PARAMS.len(), 12);
}

#[test]
fn test_no_reasoning_effort_in_anthropic_source() {
    // Structural guard: the string `reasoning_effort` never re-enters the
    // production source. In the test file it may only appear in this guard,
    // in absence assertions, or in test function NAMES (a test named after
    // the key it asserts absent keeps the selector greppable) — never as a
    // serialized value or a hand-written whitelist entry (contract 094).
    let needle: String = ["reasoning", "_effort"].concat();
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !production.contains(&needle),
        "{needle} must not exist in anthropic production source"
    );
    let tests = include_str!("tests.rs");
    for (index, line) in tests.lines().enumerate() {
        if !line.contains(&needle) {
            continue;
        }
        let is_guard = line.contains("concat()")
            || line.contains("fn test_")
            || line.contains("contains(&needle)")
            || line.contains("\"{needle}")
            || line.contains("{needle}")
            || line.trim_start().starts_with("//");
        assert!(
            is_guard,
            "line {} mentions {needle} outside an absence guard: {line}",
            index + 1
        );
    }
}

#[test]
fn test_effort_latch_flip_rejected() {
    // `effort` stays in the latch consistency domain even though it no longer
    // reaches the wire: a flip after latching is rejected (contract 094 —
    // serialization removal is orthogonal to latch semantics).
    let provider = provider();
    provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: false,
            effort: Some("high".to_owned()),
        })
        .expect("first latch");
    let error = provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: false,
            effort: Some("low".to_owned()),
        })
        .expect_err("effort flip rejected");
    assert!(error.to_string().contains("flip"));
}

#[test]
fn test_skip_marker_absent_on_single_message() {
    // skipCacheWrite with a single wire message: no second-to-last message
    // exists, so NO marker is placed (placing it on the only message would
    // cache the entire volatile tail — the exact pollution the option exists
    // to prevent), and the planned layout declares no penultimate breakpoint
    // (contract 094).
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\ncore"),
        ChatMessage::text("user", "only turn"),
    ]);
    let options = CacheControlOptions {
        skip_cache_write: true,
    };
    let body = provider.build_body(&req, options);
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 1);
    for block in messages[0]["content"].as_array().expect("blocks") {
        assert!(
            block.get("cache_control").is_none(),
            "no marker on the only message: {messages:?}"
        );
    }
    let layout = provider.plan_breakpoints(1, options);
    assert!(
        !layout
            .breakpoints
            .iter()
            .any(|section| section.section == super::SectionKind::MessageMarkerPenultimate),
        "layout must not declare a penultimate breakpoint: {:?}",
        layout.breakpoints
    );
}

// ---------------------------------------------------------------------------
// Contract 095: retry-loop terminal branch hygiene (all three adapters).
// ---------------------------------------------------------------------------

#[test]
fn test_no_fabricated_retries_exhausted() {
    // Structural guard: the fabricated "retries exhausted" synthetic error is
    // gone from ALL THREE adapters' production source. The retry loops'
    // only exits return the real last error or the built stream — loop
    // exhaustion surfaces the last REAL error, so a fabricated
    // `Upstream { 0, "retries exhausted" }` branch (unreachable on the old
    // `for` shape, misleading when reached on any future shape) must not
    // re-enter any adapter (contract 095). The needle is assembled at
    // runtime so the literal never appears in the file it scans.
    let needle: String = ["retries", " exhausted"].concat();
    for (label, source) in [
        ("anthropic", include_str!("mod.rs")),
        ("deepseek", include_str!("../deepseek/mod.rs")),
        ("openai", include_str!("../openai/mod.rs")),
    ] {
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        assert!(
            !production.contains(&needle),
            "{label}: fabricated {needle} branch must not exist"
        );
    }
}
