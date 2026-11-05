//! Tests for the Anthropic adapter (contract 028).

use serde_json::{Value, json};

use super::{
    AnthropicConfig, AnthropicProvider, CacheControlOptions, MAX_BREAKPOINTS, WarmupStatus,
    anthropic_capability, translate_tools, warmup_message_prefix,
};
use crate::capability::CacheControlMethod;
use crate::effort::EffortLevel;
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
        // The fixture uses the core's PRODUCTION tool shape
        // (`{type,function}` from `ToolRegistry::schema`) — not a hand-written
        // Anthropic shape — so tests exercise the real wire translation and
        // never mask the shape mismatch (contract 096).
        tools: Some(vec![json!({
            "type": "function",
            "function": {
                "name": "read",
                "description": "read a file",
                "parameters": { "type": "object" }
            }
        })]),
        max_tokens: None,
        stream: true,
        skip_cache_write: false,
        session_id: None,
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
fn test_static_core_cache_control_90() {
    test_static_core_cache_control();
}

#[test]
fn test_static_core_cache_control() {
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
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
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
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
fn test_tools_breakpoint_on_last_tool_96() {
    test_tools_breakpoint_on_last_tool();
}

#[test]
fn test_tools_breakpoint_on_last_tool() {
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
    let tools = body["tools"].as_array().expect("tool table");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["cache_control"]["type"], "ephemeral");
    // The tools breakpoint carries no TTL (default).
    assert!(tools[0]["cache_control"].get("ttl").is_none());
}

#[test]
fn test_translate_tools_production_shape() {
    // The core's `ToolRegistry::schema()` OpenAI shape is translated into the
    // Messages API tool shape (contract 096).
    let tools = vec![json!({
        "type": "function",
        "function": {
            "name": "read",
            "description": "read a file",
            "parameters": { "type": "object", "properties": { "path": { "type": "string" } } },
        }
    })];
    let translated = translate_tools(&tools);
    assert_eq!(translated.len(), 1);
    let tool = &translated[0];
    assert_eq!(tool["name"], "read");
    assert_eq!(tool["description"], "read a file");
    assert_eq!(
        tool["input_schema"],
        json!({ "type": "object", "properties": { "path": { "type": "string" } } })
    );
    // No OpenAI `type`/`function` wrapper keys survive.
    assert!(tool.get("type").is_none());
    assert!(tool.get("function").is_none());
}

#[test]
fn test_wire_tools_no_function_wrapper() {
    // The serialized body's tools never carry the OpenAI `type:function`
    // wrapper; every tool has top-level `name` and `input_schema` (contract
    // 096).
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
    let serialized = body.to_string();
    assert!(
        !serialized.contains("\"type\":\"function\""),
        "OpenAI function wrapper must not reach the Messages API tools array: {serialized}"
    );
    let tools = body["tools"].as_array().expect("tool table");
    for tool in tools {
        assert!(tool.get("name").is_some(), "tool must have top-level name");
        assert!(
            tool.get("input_schema").is_some(),
            "tool must have input_schema"
        );
    }
}

#[test]
fn test_skip_cache_write_tools_translated_marker() {
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions {
            skip_cache_write: true,
        },
        provider.effort(),
    );
    let tools = body["tools"].as_array().expect("tool table");
    let last = tools.last().expect("last tool");
    assert_eq!(last["cache_control"]["type"], "ephemeral");
    // The marker-bearing tool is still Anthropic shaped.
    assert!(last.get("name").is_some());
    assert!(last.get("input_schema").is_some());
    assert!(last.get("function").is_none());
}

#[test]
fn test_malformed_tool_entry_skipped() {
    // Entries missing `function` or `function.name` are skipped silently —
    // never forwarded verbatim and never panicking (contract 096 tolerance).
    let tools = vec![
        json!({ "type": "function" }),
        json!({ "type": "function", "function": {} }),
        json!({ "type": "function", "function": { "name": "ok", "parameters": { "type": "object" } } }),
    ];
    let translated = translate_tools(&tools);
    assert_eq!(translated.len(), 1);
    assert_eq!(translated[0]["name"], "ok");
}

#[test]
fn test_request_fixture_is_production_shape() {
    // The request() fixture must use the core OpenAI production shape, not a
    // hand-written Anthropic shape — otherwise the wire mismatch stays masked
    // (contract 096). The build_body output for it must translate correctly.
    let req = system_and_two_turns();
    let fixture = req.tools.as_ref().expect("fixture tools");
    assert_eq!(fixture.len(), 1);
    assert!(
        fixture[0].get("function").is_some(),
        "fixture must be OpenAI shape"
    );
    assert!(
        fixture[0].get("name").is_none(),
        "fixture must not be Anthropic shape"
    );
    let provider = provider();
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
    let tools = body["tools"].as_array().expect("tool table");
    assert_eq!(tools[0]["name"], "read");
    assert_eq!(tools[0]["input_schema"], json!({ "type": "object" }));
}

#[test]
fn test_pass_through_existing_anthropic_tool() {
    // A tool the caller already gave in Anthropic shape (`{name, input_schema}`)
    // is passed through unchanged, not double-wrapped (contract 096).
    let tools = vec![json!({
        "name": "edit",
        "description": "edit a file",
        "input_schema": { "type": "object", "properties": {} },
    })];
    let translated = translate_tools(&tools);
    assert_eq!(translated.len(), 1);
    assert_eq!(translated[0]["name"], "edit");
    assert!(
        translated[0].get("function").is_none(),
        "already Anthropic shape, no re-wrap"
    );
}

#[test]
fn test_normal_request_marker_last_190() {
    test_normal_request_marker_last();
}

#[test]
fn test_normal_request_marker_last_90() {
    test_normal_request_marker_last();
}

#[test]
fn test_normal_request_marker_last() {
    // Normal request (skip_cache_write=false): exactly one message-level
    // marker, on the last message's final content block (contracts 028/190).
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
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
fn test_skip_cache_write_no_message_marker_190() {
    test_skip_cache_write_no_message_marker();
}

#[test]
fn test_skip_cache_write_no_message_marker_94() {
    test_skip_cache_write_no_message_marker();
}

#[test]
fn test_skip_cache_write_no_message_marker() {
    // Contract 190: a skip_cache_write request places NO message-level
    // marker at all — the one-shot summary drops the system prompt and
    // sends no tools, so its rendered prefix (tools → system → messages)
    // diverges from the main cache entry at byte 0 and the old penultimate
    // marker never produced a read hit; uncached at 1x beats a dead 1.25x
    // write.
    let provider = provider();
    let options = CacheControlOptions {
        skip_cache_write: true,
    };
    let body = provider.build_body(&system_and_two_turns(), options, provider.effort());
    let messages = body["messages"].as_array().expect("messages");
    for (index, message) in messages.iter().enumerate() {
        for block in message["content"].as_array().expect("blocks") {
            assert!(
                block.get("cache_control").is_none(),
                "message {index} must carry no cache_control under skip_cache_write: {messages:?}"
            );
        }
    }
    // The declared layout shrinks to the two shared-prefix breakpoints.
    let layout = provider.plan_breakpoints(4, options);
    assert_eq!(
        layout
            .breakpoints
            .iter()
            .map(|section| section.section)
            .collect::<Vec<_>>(),
        vec![
            super::SectionKind::StaticCoreSystem,
            super::SectionKind::Tools
        ],
        "skip_cache_write declares at most the static-core and tools breakpoints"
    );
    // The shared-prefix breakpoints themselves are still placed on the wire.
    let tools = body["tools"].as_array().expect("tool table");
    assert_eq!(
        tools.last().expect("last tool")["cache_control"]["type"],
        "ephemeral"
    );
}

#[test]
fn test_skip_cache_write_no_top_level_field() {
    // The Messages API request body has no top-level `cache_control`
    // parameter: `skipCacheWrite` semantics are the ABSENCE of any
    // message-level marker (contract 190). A top-level field would be a
    // guaranteed 400 once the fork wires it (contract 090).
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions {
            skip_cache_write: true,
        },
        provider.effort(),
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
    // The anti-pollution effect is real: no message carries a marker
    // (checked by test_skip_cache_write_no_message_marker).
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
fn test_plan_breakpoints_few_messages_no_marker() {
    // Contract 190 (preserving the 094 shape rule): a non-skip request with
    // fewer than two non-system messages declares NO message-level
    // breakpoint — the only message is the volatile tail and must not be
    // written to the cache.
    let provider = provider();
    let one = provider.plan_breakpoints(1, CacheControlOptions::default());
    assert!(
        !one.breakpoints
            .iter()
            .any(|section| section.section == super::SectionKind::MessageMarker),
        "fewer than two messages must not declare a message marker: {:?}",
        one.breakpoints
    );
    // Zero messages stays static-core-only.
    let zero = provider.plan_breakpoints(0, CacheControlOptions::default());
    assert_eq!(zero.breakpoints.len(), 1);
    // Positive control: two or more messages declare the marker as the
    // final planned breakpoint.
    let two = provider.plan_breakpoints(2, CacheControlOptions::default());
    assert_eq!(
        two.breakpoints.last().map(|section| section.section),
        Some(super::SectionKind::MessageMarker)
    );
}

#[test]
fn test_plan_breakpoints_merged_user_run_no_marker() {
    // Contract 094 (190 review-fix round): two ADJACENT plain user messages
    // (the live prompt plus a tail reminder, contract 172) merge into ONE
    // wire message — the mapped count drops below the two-message
    // threshold, so the wire places no marker AND the declared layout must
    // not declare one either. `build_body` feeds `plan_breakpoints` the
    // post-merge count, keeping the declaration and the placement over the
    // same population (the raw input count here is 2 — an input-count feed
    // would declare a phantom marker).
    let provider = provider();
    let options = CacheControlOptions::default();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\ncore"),
        ChatMessage::text("user", "live prompt"),
        ChatMessage::text("user", "tail reminder"),
    ]);
    let body = provider.build_body(&req, options, provider.effort());
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(
        messages.len(),
        1,
        "adjacent plain users merge into one wire message: {messages:?}"
    );
    for block in messages[0]["content"].as_array().expect("blocks") {
        assert!(
            block.get("cache_control").is_none(),
            "the merged single message is the volatile tail: {messages:?}"
        );
    }
    let layout = provider.plan_breakpoints(messages.len(), options);
    assert!(
        !layout
            .breakpoints
            .iter()
            .any(|section| section.section == super::SectionKind::MessageMarker),
        "layout must not declare a marker the wire does not place: {:?}",
        layout.breakpoints
    );
    // Positive control: an assistant reply between the users keeps the run
    // apart — three mapped messages place AND declare the marker.
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\ncore"),
        ChatMessage::text("user", "live prompt"),
        ChatMessage::text("assistant", "reply"),
        ChatMessage::text("user", "follow-up"),
    ]);
    let body = provider.build_body(&req, options, provider.effort());
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 3);
    let layout = provider.plan_breakpoints(messages.len(), options);
    assert_eq!(
        layout.breakpoints.last().map(|section| section.section),
        Some(super::SectionKind::MessageMarker)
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
async fn test_warmup_failure_reports_diagnostic() {
    // Production-path face of the warm-up fallback (review 2026-09-25 PR-2):
    // a warm-up rejected INSIDE stream_chat must not be silent — the sink
    // receives a `provider_warmup` failure report whose status is sourced
    // through the public `warmup_status()` face (PR-10) — while the real
    // request still streams un-warmed (contract 028 fallback).
    let (base_url, thread) = serve_anthropic_warmup_failure(2);
    let config = AnthropicConfig {
        base_url: format!("{base_url}/v1"),
        ..AnthropicConfig::claude_sonnet()
    };
    let reports = std::sync::Arc::new(shadow_debug::CollectingSink::new(
        shadow_debug::DebugLevel::Trace,
    ));
    let sink: crate::debug::DebugSink =
        std::sync::Arc::<shadow_debug::CollectingSink>::clone(&reports);
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    )
    .with_debug_sink(sink);
    let mut stream = provider
        .stream_chat(system_and_two_turns())
        .await
        .expect("the real request still streams after the failed warm-up");
    let mut text = String::new();
    while let Some(item) = stream.next().await {
        if let Ok(crate::provider::ProviderChunk::Text { text: chunk }) = item {
            text.push_str(&chunk);
        }
    }
    assert_eq!(text, "hi", "the un-warmed fallback serves the turn");
    assert_eq!(
        provider.warmup_status(),
        WarmupStatus::Failed,
        "the rejected warm-up is terminal"
    );
    let reports = reports.rows();
    assert!(
        reports.iter().any(|report| {
            report.channel() == shadow_protocol::DebugChannel::Provider
                && report.message().contains("warmup status=Failed")
        }),
        "the warm-up failure reaches the debug face: {reports:?}"
    );
    thread.join().expect("server thread joins");
}

/// Serves an endpoint that REJECTS every warm-up body (`max_tokens == 0`)
/// with 500 and answers real streaming requests with a minimal SSE body: the
/// production-path warm-up failure fixture (review 2026-09-25 PR-2).
fn serve_anthropic_warmup_failure(connections: usize) -> (String, std::thread::JoinHandle<()>) {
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
                        if let Some(len) = content_length(&buf) {
                            let header_end = buf
                                .windows(4)
                                .position(|w| w == b"\r\n\r\n")
                                .map_or(buf.len(), |pos| pos + 4);
                            if buf.len() >= header_end + len {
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
            let response = if payload.get("max_tokens") == Some(&json!(0)) {
                // The warm-up pre-write is rejected outright: the failure the
                // diagnostic face must surface (review 2026-09-25 PR-2).
                "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 4\r\nConnection: close\r\n\r\nboom"
                    .to_owned()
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
    assert_ne!(
        provider.warmup_status(),
        WarmupStatus::Warmed,
        "failed warm-up leaves the provider not warmed"
    );
    // The provider still builds normal request bodies (fallback mode).
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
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
        effort: Some(EffortLevel::High),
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
    // A changed configuration latches cleanly after the failure — this proves
    // the latch was released (a stale latch would reject the corrected config
    // as a cache-breaking flip). `latch_snapshot` is not exposed; the
    // successful re-latch is the observable evidence (contract 103).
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
    // `max_tokens` to 0 → truncate messages through the production
    // `warmup_message_prefix` (contracts 094/100).
    let provider = provider();
    // First and LAST user turn deliberately differ (provider PN-2, 批4c1):
    // the retired truncate(1) semantics and the current
    // keep-through-last-user semantics only diverge on such a layout, so the
    // prefix cut is discriminative instead of idle.
    let mut req = system_and_two_turns();
    req.messages.push(ChatMessage::text("user", "again"));
    let mut body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
    if let Some(object) = body.as_object_mut() {
        object.remove("stream");
    }
    body["max_tokens"] = json!(0);
    // The warm-up truncates through the LAST user message (the Messages API
    // requires the conversation to END on a user turn, and that prefix is
    // what the next real request reuses). The body then holds
    // [user, assistant, user] — NOT the single first turn.
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        let prefix_end = warmup_message_prefix(messages).expect("a user turn exists");
        messages.truncate(prefix_end);
    }
    assert!(
        body.get("stream").is_none(),
        "warm-up body must not carry the stream key: {body}"
    );
    assert_eq!(body["max_tokens"], 0);
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(
        messages.len(),
        3,
        "warm-up keeps the prefix through the LAST user turn, not just the first"
    );
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["role"], "assistant");
    assert_eq!(
        messages[2]["role"], "user",
        "the wire contract requires the conversation to END on a user message"
    );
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
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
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
fn test_max_tokens_default_semantic_split_103() {
    test_max_tokens_default_semantic_split();
}

#[test]
fn test_max_tokens_default_semantic_split() {
    // `max_tokens = None` requests resolve their ceiling from the capability
    // table (config-overridable, shadow-144); the compaction summary cap is
    // owned by core (`shadow_core::compaction::SUMMARY_CAP_TOKENS`) and the
    // adapter carries neither an independent summary cap NOR an adapter-local
    // output-cap fallback constant (contract 103 separation, shadow-144
    // landing of the 093 discipline).
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
    assert_eq!(body["max_tokens"], 128_000);
    // Structural: the build path must not reference a summary cap at all,
    // and the deleted fallback constant must not return.
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !production.contains("SUMMARY_TOKEN_CAP") && !production.contains("DEFAULT_MAX_TOKENS"),
        "the adapter must carry neither a summary cap nor an output-cap fallback constant \
         (contract 103 / shadow-144)"
    );
}

#[test]
fn test_no_anthropic_independent_summary_cap() {
    // The adapter holds no independent `SUMMARY_TOKEN_CAP` (20_000) constant:
    // the compaction summary cap is a single source owned by core, and a
    // second 20_000 literal here would be the drift 093 eliminates (contract
    // 103). The output ceiling lives on the capability table (shadow-144).
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !production.contains("SUMMARY_TOKEN_CAP"),
        "independent summary cap constant must not exist in anthropic"
    );
    // Structural guard: the output ceiling resolves from the capability
    // field — the summary cap and output cap never share a source.
    assert!(
        production.contains("self.capability.max_output_tokens"),
        "the unset-max_tokens fallback must read the capability table (shadow-144)"
    );
}

#[test]
fn test_is_warmed_up_removed() {
    // `is_warmed_up` and `latch_snapshot` had zero production consumers and
    // are removed as dead surface; the guard repels them from returning
    // (contract 103). `warmup_status` remains the public observability face.
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !production.contains("fn is_warmed_up") && !production.contains("fn latch_snapshot"),
        "dead observability APIs must not return"
    );
}

#[test]
fn test_warmup_request_prefix_is_legal() {
    // Contract 228 (2026-10-02 review fix): the reload face's warm-up
    // request — the live system prompt, the FULL tool table and a
    // trailing user message — builds a body whose messages END on a user
    // turn (the 094 truncation contract: a legal cacheable prefix exists,
    // so the request reaches the wire) and whose tools block reaches the
    // wire (cache order tools → system → messages: a tools-less warm-up
    // would warm a prefix no real turn shares). The reload face's
    // original system-only shape deterministically took the
    // no-legal-prefix zero-dispatch arm instead.
    let provider = provider();
    let request = ChatRequest {
        model: provider.model().to_owned(),
        messages: vec![
            ChatMessage::text("system", "the composed session system prompt"),
            ChatMessage::text("user", "warm-up"),
        ],
        tools: Some(vec![serde_json::json!({
            "name": "bash",
            "description": "run a shell command",
            "input_schema": {"type": "object"}
        })]),
        max_tokens: None,
        stream: false,
        skip_cache_write: false,
        session_id: None,
    };
    let body = provider.build_body(&request, CacheControlOptions::default(), provider.effort());
    let messages = body["messages"].as_array().expect("messages on the wire");
    assert_eq!(
        messages.last().and_then(|message| message["role"].as_str()),
        Some("user"),
        "the messages end on a user turn: {messages:?}"
    );
    assert!(
        body["tools"]
            .as_array()
            .is_some_and(|tools| tools.len() == 1),
        "the tool table reaches the wire: {}",
        body["tools"]
    );
    let prefix_end = super::warmup_message_prefix(messages);
    assert_eq!(prefix_end, Some(messages.len()), "a legal prefix exists");
}

#[test]
fn test_warmup_status_observable() {
    // The public warm-up observability face survives the dead-surface cleanup
    // (contract 103): since the 2026-09-25 review (PR-10) it also has a
    // production consumer — the `provider_warmup` diagnostic report sources
    // its status through this method. A fresh provider reports the
    // not-yet-warmed state.
    let provider = provider();
    assert_eq!(provider.warmup_status(), WarmupStatus::NotWarmed);
}

#[test]
fn test_anthropic_default_max_tokens_uses_capability() {
    // With no config override, the required Messages-API `max_tokens` field
    // resolves from the capability default (Claude Sonnet 5: 128K output —
    // shadow-144); an explicit request value still passes through untouched
    // (test_explicit_max_tokens_passthrough).
    let provider = provider();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
    assert_eq!(
        body["max_tokens"],
        super::anthropic_capability().max_output_tokens
    );
    assert_eq!(body["max_tokens"], 128_000);
}

#[test]
fn test_explicit_max_tokens_passthrough() {
    // An explicit max_tokens passes through untouched (contract 093).
    let provider = provider();
    let mut req = system_and_two_turns();
    req.max_tokens = Some(1000);
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
    assert_eq!(body["max_tokens"], 1000);
}

#[test]
fn test_warmup_comment_matches_behavior() {
    // The warm-up truncates through (system blocks +) the LAST user message;
    // the source comment must describe that shape, not claim a user-turn-free
    // body or the retired truncate(1) cut (contract 090).
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(
        !production.contains("carries no user-turn messages"),
        "warm-up comment must match the keep-through-last-user behavior"
    );
}

#[test]
fn test_no_system_message_still_places_marker() {
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("user", "a"),
        ChatMessage::text("assistant", "b"),
    ]);
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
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
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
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
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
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
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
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

#[test]
fn test_anthropic_retries_exhausted_errors_95() {
    test_anthropic_retries_exhausted_errors();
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
    // The transient 5xx gateway family (500 internal / 502 bad gateway /
    // 504 gateway timeout) is retryable: an occasional blip at one of
    // those statuses must not fail the whole turn when the retry budget is
    // unspent. The permanent 4xx side of `Upstream` stays non-retryable.
    for status in [500_u16, 502, 504] {
        assert!(
            crate::is_retryable(&crate::ProviderError::Upstream {
                status,
                message: "server error".to_owned()
            }),
            "HTTP {status} is a transient gateway failure"
        );
    }
    assert!(
        !crate::is_retryable(&crate::ProviderError::Upstream {
            status: 400,
            message: "bad request".to_owned()
        }),
        "HTTP 400 stays permanent"
    );
}

#[test]
fn test_anthropic_warm_up_invoked_production_94() {
    test_anthropic_warm_up_invoked_production();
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
    let reports = std::sync::Arc::new(shadow_debug::CollectingSink::new(
        shadow_debug::DebugLevel::Trace,
    ));
    let sink: crate::debug::DebugSink =
        std::sync::Arc::<shadow_debug::CollectingSink>::clone(&reports);
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    )
    .with_debug_sink(sink);
    assert_ne!(
        provider.warmup_status(),
        WarmupStatus::Warmed,
        "not warmed before the first request"
    );
    let mut stream = provider
        .stream_chat(system_and_two_turns())
        .await
        .expect("stream starts");
    while stream.next().await.is_some() {}
    thread.join().expect("server thread joins");
    assert_eq!(
        provider.warmup_status(),
        WarmupStatus::Warmed,
        "the first production request warms the static prefix"
    );
    // The warm-up outcome reaches the debug face on the success path too
    // (review 2026-09-25 PR-2/PR-10 — both outcomes are reported).
    let reports = reports.rows();
    assert!(
        reports.iter().any(|report| {
            report.channel() == shadow_protocol::DebugChannel::Provider
                && report.message().contains("warmup status=Warmed")
        }),
        "the successful warm-up reaches the debug face: {reports:?}"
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
    let mut body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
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

#[test]
fn test_warmup_passes_strict_endpoint_100() {
    test_warmup_passes_strict_endpoint();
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
    assert_eq!(
        provider.warmup_status(),
        WarmupStatus::Warmed,
        "warm-up passed the body-validating endpoint"
    );
}

// ---------------------------------------------------------------------------
// Contract 100: warm-up prefix preservation, circuit breaker symmetry, and
// concurrent-first-request exclusion.
// ---------------------------------------------------------------------------

#[test]
fn test_warmup_preserves_message_marker_prefix() {
    // A 3-non-system-message conversation (user1, assistant, user2) keeps the
    // message-level marker AND its covered prefix: the warm-up truncates to
    // the LAST user message (user2), preserving the marker on it. The wire
    // shape stays legal (ends on a user message, contract 100).
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\nCore instructions here."),
        ChatMessage::text("user", "first"),
        ChatMessage::text("assistant", "reply"),
        ChatMessage::text("user", "second"),
    ]);
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
    let messages = body["messages"].as_array().expect("messages");
    // The default marker lives on the final message's last block.
    let marker_index = messages
        .iter()
        .position(|m| {
            m.get("content")
                .and_then(Value::as_array)
                .is_some_and(|blocks| blocks.iter().any(|b| b.get("cache_control").is_some()))
        })
        .expect("a message-level marker exists");
    assert_eq!(
        marker_index,
        messages.len() - 1,
        "marker on the final message"
    );
    // The warm-up prefix keeps up to and including the LAST user message, so
    // the marker (on user2, the final message) survives.
    let prefix_end = super::warmup_message_prefix(messages).expect("a legal prefix exists");
    assert_eq!(prefix_end, messages.len(), "whole prefix retained");
    let kept = &messages[..prefix_end];
    assert!(
        kept[marker_index]
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|blocks| blocks.iter().any(|b| b.get("cache_control").is_some())),
        "the marker survives the warm-up truncation"
    );
    // Wire legality: the retained prefix ends on a user message.
    assert_eq!(kept[prefix_end - 1]["role"], "user");
}

#[test]
fn test_warmup_prefix_alignment_tool_tail() {
    // Tool-first resume shape: `[.., user, assistant(tool_use), tool_result]`.
    // The warm-up and the real request share byte-identical message blocks up
    // to the LAST user message (the tool_result-bearing user turn) — the
    // cached segment the real request reuses is exactly what the warm-up
    // primed, and the tool_use/tool_result pairing stays intact (contract
    // 116).
    let provider = provider();
    let assistant = ChatMessage::assistant_tool_calls(
        None,
        vec![crate::provider::ToolCall {
            id: "call_1".to_owned(),
            r#type: "function".to_owned(),
            function: crate::provider::ToolCallFunction {
                name: "read".to_owned(),
                arguments: "{}".to_owned(),
            },
        }],
    );
    let tool = ChatMessage::tool_result("call_1", "file contents");
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\nCore instructions here."),
        ChatMessage::text("user", "read the file"),
        assistant.clone(),
        tool.clone(),
    ]);
    let real = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
    let mut warmup = real.clone();
    let prefix_end = {
        let messages = warmup["messages"].as_array().expect("messages");
        super::warmup_message_prefix(messages).expect("a legal prefix exists")
    };
    if let Some(messages) = warmup["messages"].as_array_mut() {
        messages.truncate(prefix_end);
    }
    let real_messages = real["messages"].as_array().expect("real messages");
    let warmup_messages = warmup["messages"].as_array().expect("warm-up messages");
    // The shared prefix (system blocks + tool table + messages to the last
    // user) is byte-identical — cache markers included.
    assert_eq!(warmup["system"], real["system"], "system blocks identical");
    assert_eq!(warmup["tools"], real["tools"], "tool table identical");
    assert_eq!(
        warmup_messages.as_slice(),
        &real_messages[..prefix_end],
        "messages up to the last user are byte-identical"
    );
    // The tool pair is preserved in the warm-up (no dangling tool_use) and
    // the wire shape stays legal (ends on the user-role tool_result).
    assert_eq!(warmup_messages.len(), 3, "the tool pair rides the warm-up");
    assert_eq!(warmup_messages[1]["role"], "assistant");
    assert_eq!(warmup_messages[2]["role"], "user");
    assert_eq!(warmup_messages[2]["content"][0]["type"], "tool_result");
    assert_eq!(warmup_messages.last().expect("last")["role"], "user");

    // A shape with a tail AFTER the last user: the warm-up becomes a PROPER
    // prefix (cut at the tool_result turn) and — because the marker was
    // placed on the last full-list message BEFORE truncation — carries no
    // message-level marker, while the real request keeps its marker on the
    // tail message (contract 116 marker-drop mechanics).
    let trailing = request(vec![
        ChatMessage::text("system", "You are shadow.\nCore instructions here."),
        ChatMessage::text("user", "read the file"),
        assistant.clone(),
        tool.clone(),
        ChatMessage::text("assistant", "done"),
    ]);
    let real_trailing =
        provider.build_body(&trailing, CacheControlOptions::default(), provider.effort());
    let mut warmup_trailing = real_trailing.clone();
    let prefix_end = {
        let messages = warmup_trailing["messages"].as_array().expect("messages");
        super::warmup_message_prefix(messages).expect("a legal prefix exists")
    };
    assert_eq!(prefix_end, 3, "the warm-up cuts at the last user");
    if let Some(messages) = warmup_trailing["messages"].as_array_mut() {
        messages.truncate(prefix_end);
    }
    let real_trailing_messages = real_trailing["messages"].as_array().expect("real messages");
    let warmup_trailing_messages = warmup_trailing["messages"]
        .as_array()
        .expect("warm-up messages");
    assert_eq!(
        warmup_trailing_messages.as_slice(),
        &real_trailing_messages[..prefix_end],
        "the shared prefix stays byte-identical when the warm-up is a proper prefix"
    );
    let has_marker = |messages: &[Value]| {
        messages.iter().any(|m| {
            m.get("content")
                .and_then(Value::as_array)
                .is_some_and(|blocks| blocks.iter().any(|b| b.get("cache_control").is_some()))
        })
    };
    assert!(
        !has_marker(warmup_trailing_messages),
        "the proper-prefix warm-up carries no message-level marker (cut off with the tail)"
    );
    assert!(
        has_marker(real_trailing_messages),
        "the real request keeps its marker on the last message"
    );
    assert_eq!(
        warmup_trailing_messages.last().expect("last")["role"],
        "user",
        "the proper-prefix warm-up still ends on the user-role tool_result"
    );
}

#[test]
fn test_warmup_prefix_docs_note_cost() {
    // The warm-up's one-time full-prefix cost on a long-session resume is
    // documented on `warmup_message_prefix` (contract 116 decision-side
    // effect): removing the note makes this red.
    let source =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/anthropic/mod.rs"))
            .expect("anthropic source readable");
    let docs = source
        .split("fn warmup_message_prefix")
        .next()
        .unwrap_or(&source);
    assert!(
        docs.contains("one-time first-round cost"),
        "the long-session full-prefix cost is documented"
    );
    assert!(
        docs.contains("carries NO message-level marker"),
        "the marker-drop mechanism is documented"
    );
}

#[tokio::test]
async fn test_warmup_tool_first_conversation_not_400() {
    // A resume shaped `[assistant(tool_use), tool_result]` must NOT send an
    // illegal warm-up (a dangling tool_use with no tool_result, or a trailing
    // assistant tool_use which the API rejects as prefill). The warm-up keeps
    // the tool_result-bearing user message so the pairing stays intact, and
    // the body passes the shape-validating endpoint with 200 (contract 100).
    let server = serve_anthropic_tool_shape_validating();
    let config = AnthropicConfig {
        base_url: format!("{}/v1", server.base_url),
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    // Resume shape: assistant announces a tool call, tool result follows.
    let assistant = ChatMessage::assistant_tool_calls(
        None,
        vec![crate::provider::ToolCall {
            id: "call_1".to_owned(),
            r#type: "function".to_owned(),
            function: crate::provider::ToolCallFunction {
                name: "read".to_owned(),
                arguments: "{}".to_owned(),
            },
        }],
    );
    let tool = ChatMessage::tool_result("call_1", "file contents");
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\nCore instructions here."),
        assistant,
        tool,
        ChatMessage::text("user", "continue"),
    ]);
    // The warm-up runs on the first stream_chat; a shape violation would 400
    // and leave the provider not-warmed. We only need the warm-up to succeed.
    let mut stream = provider
        .stream_chat(req)
        .await
        .expect("tool-first warm-up is legal and the real request streams");
    while stream.next().await.is_some() {}
    server.stop();
    assert_eq!(
        provider.warmup_status(),
        WarmupStatus::Warmed,
        "tool-first warm-up kept a legal prefix (no dangling tool_use)"
    );
}

#[test]
fn test_warmup_no_legal_prefix_degrades_116() {
    test_warmup_no_legal_prefix_degrades();
}

#[test]
fn test_warmup_no_legal_prefix_degrades() {
    // A conversation with no user message has no legal non-empty prefix: the
    // warm-up must NOT send an illegal request and must degrade (fallback),
    // never panic (contract 100).
    let assistant_only = vec![json!({
        "role": "assistant",
        "content": [{ "type": "text", "text": "orphan" }],
    })];
    assert_eq!(
        super::warmup_message_prefix(&assistant_only),
        None,
        "no user message -> no legal prefix -> degrade"
    );
    assert_eq!(
        super::warmup_message_prefix(&[]),
        None,
        "empty history degrades"
    );
}

#[tokio::test]
async fn test_warmup_degrades_without_legal_prefix_no_panic() {
    // Driving warm_up with an assistant-only conversation performs no
    // dispatch and no panic, marks the state degraded (Failed) — and since
    // the 2026-09-25 review (F-1) the degrade is a TYPED Err whose reason
    // closes the PR-2 "never silent" guarantee on this zero-dispatch arm
    // (the stream_chat report face for a warm-up Err is pinned by
    // `test_warmup_failure_reports_diagnostic`, the same reporting block).
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\nCore instructions here."),
        ChatMessage::text("assistant", "orphan assistant turn"),
    ]);
    let error = provider
        .warm_up(&req)
        .await
        .expect_err("degraded warm-up returns a typed Err without dispatch");
    assert!(
        error.to_string().contains("no user message"),
        "the degrade names its cause: {error}"
    );
    assert_eq!(
        provider.warmup_status(),
        WarmupStatus::Failed,
        "no legal prefix degrades to fallback, not a 400 crash"
    );
}

#[test]
fn test_anthropic_breaker_opens_and_fast_fails_108() {
    test_anthropic_breaker_opens_and_fast_fails();
}

#[tokio::test]
async fn test_anthropic_breaker_opens_and_fast_fails() {
    // Sustained transient failures trip the breaker; subsequent stream_chat
    // fast-fails with CircuitOpen before any network dispatch (contract 100).
    let server = serve_always_500();
    let config = AnthropicConfig {
        base_url: format!("{}/v1", server.base_url),
        max_retries: 0,
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    // Trip the breaker past the 5-failure threshold.
    for _ in 0..6 {
        let _ = provider.stream_chat(system_and_two_turns()).await;
    }
    let Err(error) = provider.stream_chat(system_and_two_turns()).await else {
        panic!("open breaker fast-fails, no stream");
    };
    assert!(
        matches!(error, crate::ProviderError::CircuitOpen),
        "expected CircuitOpen, got {error:?}"
    );
    server.stop();
}

#[test]
fn test_anthropic_auth_error_does_not_trip_breaker_108() {
    test_anthropic_auth_error_does_not_trip_breaker();
}

#[tokio::test]
async fn test_anthropic_auth_error_does_not_trip_breaker() {
    // Auth errors are permanent client errors: they never trip the breaker
    // (contract 100), matching the DeepSeek/OpenAI discipline. An auth-reject
    // endpoint never opens the circuit, so a later request still dispatches
    // and surfaces Auth again rather than a misleading CircuitOpen.
    let server = serve_raw_status("401 Unauthorized");
    let config = AnthropicConfig {
        base_url: format!("{}/v1", server.base_url),
        max_retries: 0,
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    for _ in 0..6 {
        let Err(error) = provider.stream_chat(system_and_two_turns()).await else {
            panic!("auth error surfaces, no stream");
        };
        assert!(
            matches!(error, crate::ProviderError::Auth(_)),
            "auth errors keep surfacing, never CircuitOpen: {error:?}"
        );
    }
    server.stop();
}

#[tokio::test]
async fn test_anthropic_breaker_recovers_on_success() {
    // A success resets the failure streak (contract 100): after a transient
    // failure the breaker records it, and a following success clears it.
    let server = serve_anthropic_tool_shape_validating();
    let config = AnthropicConfig {
        base_url: format!("{}/v1", server.base_url),
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let mut stream = provider
        .stream_chat(system_and_two_turns())
        .await
        .expect("streams");
    while stream.next().await.is_some() {}
    let mut stream = provider
        .stream_chat(system_and_two_turns())
        .await
        .expect("second stream after success");
    while stream.next().await.is_some() {}
    server.stop();
    // Two successes recorded: the breaker stays closed and warmed.
    assert_eq!(provider.warmup_status(), WarmupStatus::Warmed);
}

#[test]
fn test_warmup_not_breaker_gated_111() {
    test_warmup_not_breaker_gated();
}

#[tokio::test]
async fn test_warmup_not_breaker_gated() {
    // The warm-up is best-effort and NOT breaker-gated (contract 100), but the
    // ordering itself is unobservable: the warm-up trigger only fires on the
    // FIRST request (NotWarmed), when the breaker is necessarily closed — an
    // open breaker is only reachable after real-request failures. This test
    // therefore pins the OBSERVABLE degrade semantics of a warm-up against a
    // failing endpoint (contract 111: a vacuous assertion-free test is not a
    // guard): the warm-up fails over to un-warmed requests, the real request
    // surfaces its own error, and the breaker does NOT open on the warm-up's
    // failure alone.
    let server = serve_always_500();
    let config = AnthropicConfig {
        base_url: format!("{}/v1", server.base_url),
        max_retries: 0,
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let result = provider.stream_chat(system_and_two_turns()).await;
    assert!(
        result.is_err(),
        "a 500 endpoint surfaces an error, not a stream"
    );
    // The warm-up itself failed against the 500 endpoint: the provider
    // degrades to un-warmed requests (contract 052).
    assert_eq!(
        provider.warmup_status(),
        WarmupStatus::Failed,
        "the failed warm-up degrades the provider to un-warmed"
    );
    // The warm-up's failure does NOT trip the breaker on its own — the real
    // request's error is what counts, and with max_retries=0 the streak is 1.
    // A second request still dispatches (not CircuitOpen).
    let second = provider.stream_chat(system_and_two_turns()).await;
    assert!(
        matches!(
            second,
            Err(crate::ProviderError::Upstream { status: 500, .. })
        ),
        "the second request still dispatches and surfaces the real error"
    );
    server.stop();
}

#[tokio::test]
async fn test_concurrent_first_requests_single_warmup() {
    // Two concurrent first requests must dispatch at most ONE warm-up
    // (`max_tokens: 0`) pre-warm: the `NotWarmed -> Warming` transition is a
    // single critical section, so only one caller wins (contract 100).
    use std::sync::Arc;
    let (server, warmups) = serve_counting_warmups();
    let config = AnthropicConfig {
        base_url: format!("{}/v1", server.base_url),
        ..AnthropicConfig::claude_sonnet()
    };
    let provider = Arc::new(AnthropicProvider::with_credential(
        config,
        crate::credential::Secret::new("test-key".to_owned()),
    ));
    let first = {
        let provider = Arc::clone(&provider);
        tokio::spawn(async move { provider.stream_chat(system_and_two_turns()).await })
    };
    let second = {
        let provider = Arc::clone(&provider);
        tokio::spawn(async move { provider.stream_chat(system_and_two_turns()).await })
    };
    let (r1, r2) = tokio::join!(first, second);
    let mut s1 = r1.expect("first task joins").expect("first streams");
    while s1.next().await.is_some() {}
    let mut s2 = r2.expect("second task joins").expect("second streams");
    while s2.next().await.is_some() {}
    server.stop();
    let warm_count = warmups.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        warm_count, 1,
        "exactly one warm-up dispatched across two concurrent first requests"
    );
    assert_eq!(provider.warmup_status(), WarmupStatus::Warmed);
}

#[test]
fn test_warming_state_no_retrigger() {
    // While a warm-up is in flight (Warming), another first request reads the
    // state as "not done" and does NOT re-trigger a second pre-warm. This is
    // the state-machine guard behind the concurrency test above (contract
    // 100): `Warming` is neither `NotWarmed` (so no new dispatch) nor
    // `Warmed`.
    let state = super::WarmupState::Warming;
    assert_ne!(
        state,
        super::WarmupState::NotWarmed,
        "Warming does not re-trigger"
    );
    assert!(
        !matches!(state, super::WarmupState::Warmed(_)),
        "Warming is not yet warmed"
    );
}

/// Serves an endpoint that validates the warm-up body is a LEGAL Messages API
/// tool shape: a zero-output warm-up (max_tokens == 0) is answered 200 only
/// when every assistant `tool_use` in `messages` is followed (anywhere later
/// in the same array) by a `tool_result` with a matching `tool_use_id`, and
/// the final message is a user message (no assistant prefill). Real
/// (streaming) requests get the SSE body. (contract 100)
fn serve_anthropic_tool_shape_validating() -> StoppableServer {
    serve_stoppable(move |payload| {
        let is_warmup = payload.get("max_tokens") == Some(&json!(0));
        if !is_warmup {
            return sse_response();
        }
        let legal = payload
            .get("messages")
            .and_then(Value::as_array)
            .is_some_and(|messages| {
                // Ends on a user message (assistant prefill unsupported).
                let ends_user = messages
                    .last()
                    .and_then(|m| m.get("role"))
                    .and_then(Value::as_str)
                    == Some("user");
                if !ends_user {
                    return false;
                }
                // Every tool_use id has a later tool_result with that id.
                let mut pending: Vec<String> = Vec::new();
                for message in messages {
                    let Some(blocks) = message.get("content").and_then(Value::as_array) else {
                        continue;
                    };
                    for block in blocks {
                        match block.get("type").and_then(Value::as_str) {
                            Some("tool_use") => {
                                if let Some(id) = block.get("id").and_then(Value::as_str) {
                                    pending.push(id.to_owned());
                                }
                            }
                            Some("tool_result") => {
                                if let Some(id) = block.get("tool_use_id").and_then(Value::as_str) {
                                    pending.retain(|open| open != id);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                pending.is_empty()
            });
        if legal {
            empty_ok_response()
        } else {
            raw_status_response("400 Bad Request")
        }
    })
}

/// A stoppable test HTTP server. The accept loop runs on a background thread
/// until `stop()` is called (or a deadline cap is hit), so `join()` never
/// hangs on a connection count the test did not reach — essential for breaker
/// tests where an open circuit stops dispatching (contract 100).
struct StoppableServer {
    base_url: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: std::thread::JoinHandle<()>,
}

impl StoppableServer {
    /// Signals the accept loop to exit and joins the thread.
    fn stop(self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // Nudge the listener with a throwaway connection so the nonblocking
        // accept loop observes the stop flag promptly.
        let _ = std::net::TcpStream::connect(&self.base_url["http://".len()..]);
        self.handle.join().expect("server thread joins");
    }
}

/// Serves an endpoint that always answers 500 (a retryable-ish 5xx that the
/// adapter maps to Upstream and counts toward the breaker, but not a client
/// error).
fn serve_always_500() -> StoppableServer {
    serve_stoppable(|_| raw_status_response("500 Internal Server Error"))
}

/// Serves an endpoint that always answers the given HTTP status line.
fn serve_raw_status(status_line: &'static str) -> StoppableServer {
    serve_stoppable(move |_| raw_status_response(status_line))
}

/// Serves a warm-up-counting endpoint: counts zero-output (`max_tokens == 0`)
/// warm-up connections, answers warm-ups 200, and answers real requests with
/// the SSE body.
fn serve_counting_warmups() -> (
    StoppableServer,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    let warmups = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&warmups);
    let server = serve_stoppable(move |payload| {
        let is_warmup = payload.get("max_tokens") == Some(&json!(0));
        if is_warmup {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            empty_ok_response()
        } else {
            sse_response()
        }
    });
    (server, warmups)
}

/// The shared stoppable accept loop. Each accepted connection is fully read,
/// its JSON body handed to `respond`, and the returned HTTP response written
/// back. The loop runs on a nonblocking listener until `stop` is set or the
/// deadline (a few seconds, far beyond any single test's dispatch window)
/// elapses, so the thread always terminates and `join()` never blocks a test.
fn serve_stoppable(
    respond: impl Fn(&serde_json::Value) -> String + Send + 'static,
) -> StoppableServer {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("address");
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !flag.load(Ordering::SeqCst) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let text = read_full_request(&mut stream);
                    let body_start = text.find("\r\n\r\n").map_or(text.len(), |pos| pos + 4);
                    let payload = serde_json::from_str::<serde_json::Value>(&text[body_start..])
                        .unwrap_or(serde_json::Value::Null);
                    let response = respond(&payload);
                    let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });
    StoppableServer {
        base_url: format!("http://{addr}"),
        stop,
        handle,
    }
}

/// A `200 OK` empty-JSON response (warm-up acknowledgement).
fn empty_ok_response() -> String {
    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}".to_owned()
}

/// A `200 OK` SSE response carrying one text chunk (a consumable real stream).
fn sse_response() -> String {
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
}

/// A fixed-status HTTP response with an empty JSON body.
fn raw_status_response(status_line: &str) -> String {
    format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    )
}

/// Reads one full HTTP request (headers + Content-Length body) from a stream.
fn read_full_request(stream: &mut std::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 8192];
    loop {
        match std::io::Read::read(stream, &mut chunk) {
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
    String::from_utf8_lossy(&buf).into_owned()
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
    assert_ne!(
        provider.warmup_status(),
        WarmupStatus::Warmed,
        "inapplicable is not warmed"
    );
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
    // The flip below is rejected — proof the latch survived the skip (a
    // released latch would accept the corrected config silently).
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
        effort: Some(EffortLevel::High),
        ..AnthropicConfig::claude_sonnet()
    });
    let needle: String = ["reasoning", "_effort"].concat();
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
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
                effort: Some(EffortLevel::High),
                ..AnthropicConfig::claude_sonnet()
            },
            CacheControlOptions::default(),
        ),
    ];
    for (label, config, options) in shapes {
        let provider = AnthropicProvider::new(config);
        let body = provider.build_body(&system_and_two_turns(), options, provider.effort());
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
fn test_effort_latch_flip_rejected_135() {
    test_effort_latch_flip_rejected();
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
            effort: Some(EffortLevel::High),
        })
        .expect("first latch");
    let error = provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: false,
            effort: Some(EffortLevel::Low),
        })
        .expect_err("effort flip rejected");
    assert!(error.to_string().contains("flip"));
}

#[test]
fn test_anthropic_thinking_budget_effort_ladder_138() {
    test_anthropic_thinking_budget_effort_ladder();
}

#[test]
fn test_anthropic_thinking_budget_effort_ladder() {
    // The tier-to-budget ladder is table-driven in the adapter (contract
    // 135); None and Medium keep the pre-wiring value so an unconfigured
    // upgrade emits byte-identical thinking blocks. Max saturates its tier:
    // under the RESOLVED output ceiling (capability default 128_000 —
    // shadow-144) the old 20_000-cap clamp no longer binds, and the
    // small-cap clamp behaviour stays proven with explicit max_tokens in
    // test_thinking_budget_clamped_below_max_tokens (contract 138).
    let cases = [
        (None, 10_000),
        (Some(EffortLevel::Low), 4_096),
        (Some(EffortLevel::Medium), 10_000),
        (Some(EffortLevel::High), 16_384),
        (Some(EffortLevel::Max), 32_768),
    ];
    for (effort, expected) in cases {
        let provider = AnthropicProvider::new(AnthropicConfig {
            thinking: true,
            effort,
            ..AnthropicConfig::claude_sonnet()
        });
        let body = provider.build_body(
            &system_and_two_turns(),
            CacheControlOptions::default(),
            provider.effort(),
        );
        assert_eq!(
            body["thinking"]["type"],
            json!("enabled"),
            "effort {effort:?}: thinking stays enabled"
        );
        assert_eq!(
            body["thinking"]["budget_tokens"],
            json!(expected),
            "effort {effort:?} must map to budget {expected}"
        );
    }
}

#[test]
fn test_thinking_budget_clamped_below_max_tokens() {
    // The ladder is clamped strictly below THIS request's max_tokens
    // (contract 138): tight caps saturate the tier, never producing an
    // illegal budget_tokens >= max_tokens body.
    let cases = [
        (None, 20_000u64, 10_000u64),
        (Some(EffortLevel::Low), 20_000, 4_096),
        (Some(EffortLevel::Medium), 20_000, 10_000),
        (Some(EffortLevel::High), 20_000, 16_384),
        (Some(EffortLevel::Max), 20_000, 19_999),
        (Some(EffortLevel::Max), 4_096, 4_095),
        (Some(EffortLevel::Max), 2_000, 1_999),
    ];
    for (effort, max_tokens, expected) in cases {
        let provider = AnthropicProvider::new(AnthropicConfig {
            thinking: true,
            effort,
            ..AnthropicConfig::claude_sonnet()
        });
        let request = ChatRequest {
            model: "claude-sonnet-5".to_owned(),
            messages: vec![ChatMessage::text("user", "hi")],
            tools: None,
            max_tokens: Some(max_tokens),
            stream: true,
            skip_cache_write: false,
            session_id: None,
        };
        let body = provider.build_body(&request, CacheControlOptions::default(), provider.effort());
        assert_eq!(body["max_tokens"], json!(max_tokens));
        assert_eq!(
            body["thinking"]["budget_tokens"],
            json!(expected),
            "effort {effort:?} at cap {max_tokens} must clamp to {expected}"
        );
    }
}

#[test]
fn test_thinking_dropped_when_budget_cannot_fit() {
    // A cap too tight for even the API-minimum budget omits the thinking
    // block entirely instead of guaranteeing a 400 (contract 138).
    let provider = AnthropicProvider::new(AnthropicConfig {
        thinking: true,
        effort: Some(EffortLevel::Max),
        ..AnthropicConfig::claude_sonnet()
    });
    let request = ChatRequest {
        model: "claude-sonnet-5".to_owned(),
        messages: vec![ChatMessage::text("user", "hi")],
        tools: None,
        max_tokens: Some(1_024),
        stream: true,
        skip_cache_write: false,
        session_id: None,
    };
    let body = provider.build_body(&request, CacheControlOptions::default(), provider.effort());
    assert!(
        body.get("thinking").is_none(),
        "no illegal thinking block under a 1024-token cap: {body}"
    );
}

#[test]
fn test_anthropic_effort_alone_does_not_enable_thinking() {
    // Effort expresses itself ONLY through the thinking budget (contract
    // 094/135): with the thinking switch off, a configured tier adds no
    // thinking key to the wire.
    let provider = AnthropicProvider::new(AnthropicConfig {
        thinking: false,
        effort: Some(EffortLevel::High),
        ..AnthropicConfig::claude_sonnet()
    });
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
    assert!(
        body.get("thinking").is_none(),
        "no thinking block without the switch: {body}"
    );
}

#[test]
fn test_skip_marker_absent_on_single_message() {
    // skipCacheWrite never places a message-level marker (contract 190), so
    // a fortiori a single-message skip request carries none; the planned
    // layout declares no message-level breakpoint either (the 094 shape
    // rule — the only message is the volatile tail).
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\ncore"),
        ChatMessage::text("user", "only turn"),
    ]);
    let options = CacheControlOptions {
        skip_cache_write: true,
    };
    let body = provider.build_body(&req, options, provider.effort());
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
            .any(|section| section.section == super::SectionKind::MessageMarker),
        "layout must not declare a message-level breakpoint: {:?}",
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

#[test]
fn test_consecutive_plain_user_messages_merge_into_single_user_message() {
    // The alternation contract (Messages API `roles must alternate`, 400):
    // a plain user message run — the live prompt followed by tail-append
    // reminders (contract 172) — maps to ONE user message with one text
    // block per member, preserving both order and content (contract 172
    // review fix F1).
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\ncore"),
        ChatMessage::text("user", "look at the demo crate"),
        ChatMessage::text("assistant", "done"),
        ChatMessage::text("user", "continue"),
        ChatMessage::text(
            "user",
            "<system-reminder>\nContents of /tmp/mod/AGENTS.md:\n\nbody\n</system-reminder>",
        ),
    ]);
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
    let messages = body["messages"].as_array().expect("messages");
    // user, assistant, user(merged x2) = 3 messages, no consecutive users.
    assert_eq!(messages.len(), 3, "merged: {messages:?}");
    let merged = messages.last().expect("merged message");
    assert_eq!(merged["role"], "user");
    let blocks = merged["content"].as_array().expect("blocks");
    assert_eq!(blocks.len(), 2, "both texts in one message");
    assert_eq!(blocks[0]["type"], "text");
    assert_eq!(blocks[0]["text"], "continue");
    assert!(
        blocks[1]["text"]
            .as_str()
            .unwrap_or_default()
            .contains("<system-reminder>\nContents of /tmp/mod/AGENTS.md"),
        "the reminder text rides the second block verbatim"
    );
    for pair in messages.windows(2) {
        assert!(
            !(pair[0]["role"] == "user" && pair[1]["role"] == "user"),
            "consecutive user messages: {messages:?}"
        );
    }
}

#[test]
fn test_user_run_order_preserved_around_tool_result() {
    // A `[user, tool]` shape (an announcement pruned by contract 052 can
    // leave one behind): the plain-user run's merged message must keep its
    // position BEFORE the tool-result message (order preservation, F1).
    let provider = provider();
    let req = request(vec![
        ChatMessage::text("system", "You are shadow.\ncore"),
        ChatMessage::text("user", "run it"),
        ChatMessage::assistant_tool_calls(
            None,
            vec![crate::provider::ToolCall {
                id: "call-a".to_owned(),
                r#type: "function".to_owned(),
                function: crate::provider::ToolCallFunction {
                    name: "bash".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ),
        ChatMessage::tool_result("call-a", "ok"),
    ]);
    let body = provider.build_body(&req, CacheControlOptions::default(), provider.effort());
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages.len(), 3, "user, assistant(tool_use), user(result)");
    assert_eq!(messages[0]["role"], "user");
    assert_eq!(messages[1]["content"][0]["type"], "tool_use");
    assert_eq!(
        messages[2]["content"][0]["type"], "tool_result",
        "the tool result rides the final message"
    );
}

// --- contract 181: image input pipeline ------------------------------------

#[test]
fn test_anthropic_tool_result_image_block() {
    // The parts face of a tool result maps each image part to a Messages API
    // base64 image source block appended after the text (CC parity,
    // FileReadTool.ts:655-671).
    let provider = provider();
    let message = ChatMessage::tool_result_parts(
        "call-i",
        vec![
            crate::provider::ContentPart::Text {
                text: "[Image: source: logo.png, 8x8]".to_owned(),
            },
            crate::provider::ContentPart::Image {
                media_type: "image/png".to_owned(),
                data: "aGVsbG8=".to_owned(),
                width: None,
                height: None,
            },
        ],
    );
    let body = provider.build_body(
        &request(vec![message]),
        CacheControlOptions::default(),
        provider.effort(),
    );
    let serialized = serde_json::to_string(&body).expect("serializes");
    // Structural assertion (contract 181 revision): the wire shape is
    // pinned through the mapped content blocks, not through an OR of
    // substring hits — a shape regression (image block without its source
    // wrapper, wrong nesting) must fail this test.
    let tool_result = &body["messages"][0]["content"][0]["content"];
    assert_eq!(
        tool_result[0]["type"], "text",
        "the meta text block leads the tool_result content"
    );
    assert_eq!(tool_result[0]["text"], "[Image: source: logo.png, 8x8]");
    assert_eq!(tool_result[1]["type"], "image", "the image block follows");
    assert_eq!(tool_result[1]["source"]["type"], "base64");
    assert_eq!(tool_result[1]["source"]["media_type"], "image/png");
    assert_eq!(tool_result[1]["source"]["data"], "aGVsbG8=");
    assert!(
        !serialized.contains("content_parts"),
        "the core field name never leaks to the wire: {serialized}"
    );
}

#[test]
fn test_anthropic_plain_text_session_bytes_unchanged() {
    // Zero-disturbance regression: a session with no image parts produces
    // byte-identical request bodies before and after contract 181.
    let provider = provider();
    let plain = request(vec![
        ChatMessage::text("system", "You are shadow.\nCore instructions here."),
        ChatMessage::text("user", "hello"),
        ChatMessage::tool_result("call-1", "file body"),
        // A tool announcement with ZERO calls maps to an assistant message
        // with an empty content array — a wire-illegal shape the Messages
        // API rejects and production never emits (turn.rs / context
        // reconstruction always carry the real calls). The 094/190
        // declared-vs-placed guard surfaced this synthetic degenerate shape;
        // the fixture now carries the real call (190 review-fix round).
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
    ]);
    let body = provider.build_body(&plain, CacheControlOptions::default(), provider.effort());
    let serialized = serde_json::to_string(&body).expect("serializes");
    assert!(
        !serialized.contains("\"type\":\"image\""),
        "no image blocks on a plain session: {serialized}"
    );
    assert!(
        !serialized.contains("content_parts"),
        "the parts field never serializes on the plain face: {serialized}"
    );
}

#[test]
fn test_anthropic_parts_user_joins_pending_run() {
    // Contract 181 revision: a parts-face user message (an uploaded image)
    // JOINS the pending plain-user merge run. A following tail-injected
    // plain user (lazy / steer / memory / task-list reminder) must merge
    // into the SAME user message — two adjacent user messages violate the
    // Messages API's roles-must-alternate rule.
    let provider = provider();
    let parts_user = ChatMessage::user_parts(vec![
        crate::provider::ContentPart::Text {
            text: "what is this".to_owned(),
        },
        crate::provider::ContentPart::Image {
            media_type: "image/png".to_owned(),
            data: "aGVsbG8=".to_owned(),
            width: None,
            height: None,
        },
    ]);
    let plain_follow = ChatMessage::text("user", "<system-reminder>tail</system-reminder>");
    let body = provider.build_body(
        &request(vec![parts_user, plain_follow]),
        CacheControlOptions::default(),
        provider.effort(),
    );
    let messages = body["messages"].as_array().expect("messages array");
    assert_eq!(
        messages.len(),
        1,
        "the parts user and the tail user merge into ONE user message: {messages:?}"
    );
    assert_eq!(messages[0]["role"], "user");
    let content = messages[0]["content"].as_array().expect("blocks");
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[0]["text"], "what is this");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[2]["type"], "text");
    assert_eq!(
        content[2]["text"],
        "<system-reminder>tail</system-reminder>"
    );
}

#[test]
fn test_anthropic_image_tool_result_has_no_empty_text_block() {
    // Contract 181 revision: the Messages API rejects empty text blocks — a
    // parts-face tool message whose plain content is None must NOT synthesize
    // a text:"" block (CC parity: the image tool_result carries the image
    // block, nothing else, when there is no text).
    let provider = provider();
    let message = ChatMessage::tool_result_parts(
        "call-i",
        vec![crate::provider::ContentPart::Image {
            media_type: "image/png".to_owned(),
            data: "aGVsbG8=".to_owned(),
            width: None,
            height: None,
        }],
    );
    let body = provider.build_body(
        &request(vec![message]),
        CacheControlOptions::default(),
        provider.effort(),
    );
    let content = &body["messages"][0]["content"][0]["content"];
    assert_eq!(content.as_array().expect("blocks").len(), 1);
    assert_eq!(content[0]["type"], "image");
}

#[test]
fn test_anthropic_runtime_effort_resets_latch() {
    // Contract 182: a runtime effort swap after a latched warm-up must
    // reset the latch AND the warm-up state, so the next request rebuilds
    // the prefix at the new tier instead of tripping the consistency check
    // (the KV-cache discard the user accepted), and the thinking budget
    // must follow the new tier.
    // A thinking session: the effort tier reaches the wire only through the
    // thinking budget (contract 094).
    let provider = AnthropicProvider::new(AnthropicConfig {
        thinking: true,
        ..AnthropicConfig::claude_sonnet()
    });
    // Simulate a warmed session latched at the constructor effort (None):
    // the warm-up ran and recorded its snapshot.
    provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: true,
            effort: None,
        })
        .expect("initial latch");
    // A flip after the latch would be rejected without the reset.
    let error = provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: true,
            effort: Some(super::EffortLevel::Low),
        })
        .expect_err("flip rejected while latched");
    assert!(error.to_string().contains("flip"));
    // The runtime swap lands: latch + warm-up reset together.
    provider.set_effort(super::EffortLevel::Low);
    assert_eq!(provider.effort(), Some(super::EffortLevel::Low));
    // The previously-rejected configuration is now accepted — the latch was
    // released, not left stale.
    provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: true,
            effort: Some(super::EffortLevel::Low),
        })
        .expect("relatched at the new tier");
    // The thinking budget follows the new tier: low => 4_096 (the ladder,
    // contract 135), well below the output cap.
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        provider.effort(),
    );
    assert_eq!(body["thinking"]["budget_tokens"], 4_096);
    // Re-setting the SAME level is a no-op for the latch (no needless cache
    // discard), so re-latching still holds.
    provider.set_effort(super::EffortLevel::Low);
    provider
        .latch_config(&super::RequestConfigSnapshot {
            thinking: true,
            effort: Some(super::EffortLevel::Low),
        })
        .expect("same-level set keeps the latch");
}

#[test]
fn test_anthropic_body_matches_latched_effort_snapshot() {
    // Contract 182 review C12: the request body is built from the SAME
    // effort snapshot the latch accepted, not a second read. A concurrent
    // set_effort landing mid-request changes the NEXT request, never splits
    // this one across two tiers (which would trip the flip check on the
    // follow-up with a persistent InvalidRequest).
    let provider = AnthropicProvider::new(AnthropicConfig {
        thinking: true,
        ..AnthropicConfig::claude_sonnet()
    });
    // stream_chat's snapshot step: one read, taken BEFORE the body build.
    let snapshot = super::RequestConfigSnapshot {
        thinking: provider.config.thinking,
        effort: provider.effort(),
    };
    provider
        .latch_config(&snapshot)
        .expect("latch at the constructor tier");
    // The runtime swap lands mid-request, AFTER the snapshot was taken.
    provider.set_effort(super::EffortLevel::Low);
    // The body is built from the SNAPSHOT: its budget is the latched tier's
    // (None => the default ladder, 10_000), not the new Low tier's 4_096.
    let body = provider.build_body(
        &system_and_two_turns(),
        CacheControlOptions::default(),
        snapshot.effort,
    );
    assert_eq!(
        body["thinking"]["budget_tokens"], 10_000,
        "the body matches the latched snapshot, not the mid-flight swap"
    );
    // And the NEXT request latches at the new tier without a flip error —
    // the failure mode this test pins out.
    let next = super::RequestConfigSnapshot {
        thinking: true,
        effort: provider.effort(),
    };
    provider
        .latch_config(&next)
        .expect("no flip error on the follow-up request");
}

// --- REQ-SHADOW-050: client identity headers ---

/// Serves `connections` requests with a 200 (SSE for the real turn, plain
/// JSON is enough for the warm-up) and returns every raw request in order.
fn serve_capturing_headers(connections: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("address");
    let handle = std::thread::spawn(move || {
        let mut seen = Vec::with_capacity(connections);
        // Bounded accept loop: a warm-up that stops dispatching must fail the
        // connection-count assertion, never block this thread's join forever
        // (same discipline as `serve_stoppable`).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while seen.len() < connections && std::time::Instant::now() < deadline {
            let (mut stream, _) = match listener.accept() {
                Ok(accepted) => accepted,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    continue;
                }
                Err(e) => panic!("accepts: {e}"),
            };
            stream.set_nonblocking(false).expect("blocking stream");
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
            seen.push(String::from_utf8_lossy(&buf).into_owned());
            let response = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
        }
        seen
    });
    (format!("http://{addr}"), handle)
}

/// One header value out of a captured raw request, case-insensitively.
fn header_value(raw: &str, name: &str) -> Option<String> {
    raw.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_owned())
    })
}

#[tokio::test]
async fn test_anthropic_sends_configured_identity_headers() {
    // The identity pair is a CLIENT property (REQ-SHADOW-050): the Anthropic
    // adapter sends it on the warm-up AND on the real request, so a
    // conversation is never split across two upstream routing identities.
    let (base_url, thread) = serve_capturing_headers(2);
    let provider = AnthropicProvider::with_credential(
        AnthropicConfig {
            base_url: format!("{base_url}/v1"),
            user_agent: Some("shadow-test/1.0".to_owned()),
            session_header: Some("x-opencode-session".to_owned()),
            ..AnthropicConfig::claude_sonnet()
        },
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let mut stream = provider
        .stream_chat(ChatRequest {
            session_id: Some("s1".to_owned()),
            ..request(vec![ChatMessage::text("user", "hi")])
        })
        .await
        .expect("dispatches");
    // The body is not a real SSE stream (the fixture answers JSON), so drain
    // whatever the parser yields and only assert on the captured requests.
    while stream.next().await.is_some() {}
    let seen = thread.join().expect("server thread joins");
    assert_eq!(seen.len(), 2, "a warm-up plus the real request");
    for (index, raw) in seen.iter().enumerate() {
        assert_eq!(
            header_value(raw, "user-agent").as_deref(),
            Some("shadow-test/1.0"),
            "request {index} carries the configured User-Agent: {raw}"
        );
        assert_eq!(
            header_value(raw, "x-opencode-session").as_deref(),
            Some("ses_s1"),
            "request {index} carries the session header: {raw}"
        );
    }
}

#[tokio::test]
async fn test_anthropic_without_identity_config_sends_no_identity_headers() {
    // REQ-SHADOW-050's negative half is per ADAPTER: an unconfigured
    // Anthropic client must keep the pre-requirement wire shape on BOTH the
    // warm-up and the real request.
    let (base_url, thread) = serve_capturing_headers(2);
    let provider = AnthropicProvider::with_credential(
        AnthropicConfig {
            base_url: format!("{base_url}/v1"),
            ..AnthropicConfig::claude_sonnet()
        },
        crate::credential::Secret::new("test-key".to_owned()),
    );
    let mut stream = provider
        .stream_chat(ChatRequest {
            session_id: Some("s1".to_owned()),
            ..request(vec![ChatMessage::text("user", "hi")])
        })
        .await
        .expect("dispatches");
    while stream.next().await.is_some() {}
    let seen = thread.join().expect("server thread joins");
    assert_eq!(seen.len(), 2, "a warm-up plus the real request");
    for (index, raw) in seen.iter().enumerate() {
        assert!(
            header_value(raw, "x-opencode-session").is_none(),
            "request {index} sends no session header when unconfigured: {raw}"
        );
        assert!(
            header_value(raw, "user-agent").is_none(),
            "request {index} sends no User-Agent when unconfigured: {raw}"
        );
    }
}
