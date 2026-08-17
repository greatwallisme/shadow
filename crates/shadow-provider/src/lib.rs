//! `shadow-provider` — provider capability model and LLM adapters.
//!
//! The agent core depends only on the [`Provider`] trait and
//! [`ProviderCapability`]; it never branches on vendor specifics. The first
//! adapter is DeepSeek (contract 004); OpenAI-compatible and Anthropic adapters
//! follow in contracts 021 / 028.
//!
//! # Capability-driven caching
//!
//! Each adapter declares how its upstream caches prompts (`automatic` vs
//! `explicit`) so the core can decide whether to emit cache-control markers and
//! how to read `usage` fields for hit/miss accounting.

pub mod anthropic;
pub mod backoff;
pub mod capability;
pub mod chat_completions_sse;
pub mod credential;
pub mod deepseek;
pub mod error;
pub mod openai;
pub mod provider;
pub mod sse_frame;

pub use backoff::{CircuitBreaker, ExponentialBackoff};
pub use capability::{CacheControlMethod, ProviderCapability, TtlPolicy, UsageFieldMapping};
pub use credential::{
    AuthFileStore, CredentialError, CredentialResolver, EnvCredential, SecretStore,
};
pub use error::ProviderError;
pub use openai::{EffortLevel, OpenAIProvider, OpenAIProviderConfig};
pub use provider::{
    ChatMessage, ChatRequest, Provider, ProviderChunk, Streaming, ToolCall, ToolCallFunction,
};

#[cfg(test)]
mod tests {
    use crate::provider::Provider;
    use futures::StreamExt;

    #[test]
    fn test_no_responses_api() {
        // The Responses API transport (the vendor `responses` endpoint) is excluded
        // from shadow (contract 004 / REQ-SHADOW-007).
        let src_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut hits = Vec::new();
        for entry in walk(src_dir) {
            let content = std::fs::read_to_string(&entry).expect("source readable");
            let needle = ["v1", "responses"].join("/");
            if content.contains(&needle) {
                hits.push(entry.display().to_string());
            }
        }
        assert!(hits.is_empty(), "Responses API referenced in {hits:?}");
    }

    fn walk(dir: &str) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).expect("dir readable") {
            let entry = entry.expect("entry");
            let path = entry.path();
            if path.is_dir() {
                out.extend(walk(&path.to_string_lossy()));
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
        out
    }

    #[test]
    fn test_all_adapters_serialize_system() {
        // A system-first message reaches the wire on every adapter: none may
        // silently drop the system prompt (contract 052). The deepseek/openai
        // adapters carry it as a `role: "system"` message; anthropic maps the
        // leading system message into its `system` blocks.
        let request = crate::ChatRequest {
            model: "m".to_owned(),
            messages: vec![
                crate::ChatMessage::text("system", "You are shadow.\nCore instructions here."),
                crate::ChatMessage::text("user", "hi"),
                crate::ChatMessage::text("user", "again"),
            ],
            tools: None,
            max_tokens: None,
            stream: true,
        };
        assert!(
            crate::deepseek::DeepSeekProvider::build_body(&request)
                .to_string()
                .contains("Core instructions here."),
            "deepseek carries the system prompt in messages"
        );
        let openai =
            crate::openai::OpenAIProvider::new(crate::openai::OpenAIProviderConfig::new("gpt-5"));
        assert!(
            openai
                .build_body(&request)
                .to_string()
                .contains("Core instructions here."),
            "openai carries the system prompt in messages"
        );
        let anthropic = crate::anthropic::AnthropicProvider::new(
            crate::anthropic::AnthropicConfig::claude_sonnet(),
        );
        let body = anthropic.build_body(&request, crate::anthropic::CacheControlOptions::default());
        assert!(
            body["system"]
                .to_string()
                .contains("Core instructions here."),
            "anthropic maps the leading system message into system blocks"
        );
    }

    /// A basic chat request used by adapter-level wiring tests.
    fn request() -> crate::ChatRequest {
        crate::ChatRequest {
            model: "m".to_owned(),
            messages: vec![crate::ChatMessage::text("user", "hi")],
            tools: None,
            max_tokens: None,
            stream: true,
        }
    }

    /// Binds an ephemeral port and records the request line of `connections`
    /// incoming requests, answering each with a minimal SSE 200.
    fn capture_request_paths(
        connections: usize,
    ) -> (
        String,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let lines_clone = std::sync::Arc::clone(&lines);
        let handle = std::thread::spawn(move || {
            for _ in 0..connections {
                let (mut stream, _) = listener.accept().expect("accepts");
                let mut buf = [0u8; 8192];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = request.lines().next().unwrap_or("").to_owned();
                lines_clone.lock().expect("lock").push(line);
                let body = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"prompt_tokens_details\":{\"cached_tokens\":5}}}\n\ndata: [DONE]\n\n";
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
            }
        });
        (format!("http://{addr}"), lines, handle)
    }

    #[tokio::test]
    async fn test_all_adapters_base_url_normalized() {
        // A trailing slash on the configured base_url must not double up on
        // the path segment (`v1//chat/completions`) on any adapter — strict
        // endpoints reject the double slash (contract 052).
        let (base, lines, handle) = capture_request_paths(4);
        let base = format!("{base}/v1/");

        let deepseek = crate::deepseek::DeepSeekProvider::with_credential(
            crate::deepseek::DeepSeekConfig {
                base_url: base.clone(),
                ..crate::deepseek::DeepSeekConfig::new("deepseek-v4-flash")
            },
            crate::credential::Secret::new("k".to_owned()),
        );
        let mut stream = deepseek
            .stream_chat(request())
            .await
            .expect("deepseek stream starts");
        while stream.next().await.is_some() {}

        let openai = crate::openai::OpenAIProvider::with_credential(
            crate::openai::OpenAIProviderConfig::new("gpt-5").base_url(base.clone()),
            crate::credential::Secret::new("k".to_owned()),
        );
        let mut stream = openai
            .stream_chat(request())
            .await
            .expect("openai stream starts");
        while stream.next().await.is_some() {}

        let anthropic = crate::anthropic::AnthropicProvider::with_credential(
            crate::anthropic::AnthropicConfig {
                base_url: base.clone(),
                ..crate::anthropic::AnthropicConfig::claude_sonnet()
            },
            crate::credential::Secret::new("k".to_owned()),
        );
        // The first anthropic request warms the prefix (contract 052), then
        // the real request follows; both hit the same normalized path.
        let mut stream = anthropic
            .stream_chat(request())
            .await
            .expect("anthropic stream starts");
        while stream.next().await.is_some() {}

        handle.join().expect("server joins");
        let lines = lines.lock().expect("lock");
        assert!(
            lines.iter().all(|line| !line.contains("//")),
            "no double slash on any adapter path: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|line| line.contains("/v1/chat/completions")),
            "deepseek/openai reach /v1/chat/completions: {lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("/v1/messages")),
            "anthropic reaches /v1/messages: {lines:?}"
        );
    }
}
