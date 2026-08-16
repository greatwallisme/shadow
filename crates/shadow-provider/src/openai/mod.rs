//! OpenAI / OpenAI-compatible adapter (contract 021).
//!
//! Talks the OpenAI Chat Completions streaming API (`/chat/completions`); the
//! vendor `responses` transport is deliberately excluded (REQ-SHADOW-007).
//! Cache is controlled explicitly via `prompt_cache_key` (clamped to 64
//! characters) and `prompt_cache_retention` for 24h-retention models; cache
//! hits are read from `usage.prompt_tokens_details.cached_tokens`.
//!
//! Inference control maps shadow's Effort levels (`low`/`medium`/`high`/`max`),
//! `fast` mode and `thinking` to the provider's reasoning parameters. These are
//! session-latched settings: the request bytes change only when the caller
//! changes the latched value, so cache-break diagnostics can attribute the
//! change.

pub mod sse;

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::capability::ProviderCapability;
use crate::credential::{CredentialResolver, Secret};
use crate::error::ProviderError;
use crate::provider::{ChatRequest, Provider, Streaming};

/// Request timeout for a chat completion (shared reliability constant).
pub use crate::capability::REQUEST_TIMEOUT;
/// The `prompt_cache_key` length cap (contract 021).
pub const CACHE_KEY_MAX_CHARS: usize = 64;
/// Minimum cacheable prefix tokens for the exact full-auto cache (shared
/// reliability constant).
pub use crate::capability::MIN_CACHEABLE_TOKENS;

/// Shadow's reasoning effort levels (contract 021 inference control).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EffortLevel {
    Low,
    #[default]
    Medium,
    High,
    Max,
}

impl EffortLevel {
    /// The provider reasoning parameter value for this level.
    #[must_use]
    pub fn reasoning_effort(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }
}

impl FromStr for EffortLevel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "max" => Ok(Self::Max),
            other => Err(format!(
                "invalid effort level `{other}` (expected low/medium/high/max)"
            )),
        }
    }
}

/// OpenAI adapter configuration.
#[derive(Debug, Clone)]
pub struct OpenAIProviderConfig {
    /// Base URL of an OpenAI-compatible endpoint, e.g.
    /// `https://api.openai.com/v1`.
    pub base_url: String,
    /// The model name.
    pub model: String,
    /// API key resolved through env → auth file → keyring.
    pub api_key: Option<Secret>,
    /// Reasoning effort (session-latched).
    pub effort: EffortLevel,
    /// Fast mode (session-latched).
    pub fast: bool,
    /// Thinking mode (session-latched).
    pub thinking: bool,
    /// Per-request timeout.
    pub request_timeout: Duration,
}

impl OpenAIProviderConfig {
    /// Defaults for `model` against the public OpenAI endpoint.
    #[must_use]
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_owned(),
            model: model.into(),
            api_key: None,
            effort: EffortLevel::default(),
            fast: false,
            thinking: false,
            request_timeout: REQUEST_TIMEOUT,
        }
    }

    /// Overrides the base URL (tests / self-hosted compatible endpoints).
    #[must_use]
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Sets the reasoning effort (CLI value overrides the configured default).
    #[must_use]
    pub fn effort(mut self, effort: EffortLevel) -> Self {
        self.effort = effort;
        self
    }

    /// Enables fast mode.
    #[must_use]
    pub fn fast(mut self) -> Self {
        self.fast = true;
        self
    }

    /// Enables thinking.
    #[must_use]
    pub fn thinking(mut self) -> Self {
        self.thinking = true;
        self
    }
}

/// OpenAI / OpenAI-compatible chat provider.
#[derive(Debug)]
pub struct OpenAIProvider {
    config: Arc<OpenAIProviderConfig>,
    capability: ProviderCapability,
    client: reqwest::Client,
}

impl OpenAIProvider {
    /// Creates a provider from config.
    #[must_use]
    pub fn new(config: OpenAIProviderConfig) -> Self {
        // Connection establishment AND the wait for response headers are
        // bounded (a gateway that accepts the TCP connection but never sends
        // headers must fail at request_timeout, not stall the turn). The body
        // itself is not under a total deadline: a completion may legitimately
        // stream for minutes, and each read may take up to request_timeout,
        // so a flowing stream is never aborted mid-generation.
        let client = reqwest::Client::builder()
            .connect_timeout(config.request_timeout)
            .read_timeout(config.request_timeout)
            .build()
            .expect("reqwest client builds");
        Self {
            config: Arc::new(config),
            capability: ProviderCapability::openai(),
            client,
        }
    }

    /// Creates a provider with an explicitly resolved key.
    #[must_use]
    pub fn with_credential(config: OpenAIProviderConfig, api_key: Secret) -> Self {
        Self::new(OpenAIProviderConfig {
            api_key: Some(api_key),
            ..config
        })
    }

    /// Resolves a key through env → auth file → keyring and builds a provider.
    ///
    /// # Errors
    ///
    /// Returns an error when the resolution chain fails.
    pub fn from_resolver(
        config: OpenAIProviderConfig,
        resolver: &CredentialResolver,
    ) -> Result<Self, ProviderError> {
        let key = resolver
            .resolve()
            .map_err(|e| ProviderError::Auth(e.to_string()))?;
        Ok(Self::with_credential(config, key))
    }

    /// Builds the `/chat/completions` request body for one chat request.
    #[must_use]
    pub(crate) fn build_body(&self, request: &ChatRequest) -> Value {
        let mut body = json!({
            "model": request.model,
            "messages": request.messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if let Some(tools) = &request.tools {
            body["tools"] = json!(tools);
        }
        // The caller's output-token cap must reach the wire, or the endpoint
        // applies its (possibly unbounded) default budget instead.
        if let Some(max_tokens) = request.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        // Explicit cache control: exact full-auto cache prefix with a stable
        // key (clamped to 64 chars) and 24h retention for supporting models.
        body["prompt_cache_key"] = json!(cache_key(&request.model));
        body["prompt_cache_retention"] = json!("24h");
        // Reasoning control (session-latched; flipping it changes request bytes
        // so the cache-break diagnostics can attribute the flip). The default
        // level is omitted so endpoints without a `reasoning_effort` parameter
        // are not rejected, while an explicit level is still sent.
        if self.config.effort != EffortLevel::default() {
            body["reasoning_effort"] = json!(self.config.effort.reasoning_effort());
        }
        if self.config.fast {
            body["reasoning"] = json!({ "fast": true });
        }
        if self.config.thinking {
            body["thinking"] = json!({ "type": "enabled" });
        }
        body
    }

    /// Sends one request and maps the HTTP status to a provider error.
    async fn attempt_once(
        &self,
        request: &ChatRequest,
    ) -> Result<reqwest::Response, ProviderError> {
        let key = self
            .config
            .api_key
            .as_ref()
            .ok_or_else(|| ProviderError::Auth("no API key configured".to_owned()))?;
        // A trailing slash on the configured base URL must not produce a
        // double-slash path (`v1//chat/completions`) that strict endpoints
        // reject (contract 052).
        let url = format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        );
        let response = self
            .client
            .post(&url)
            .bearer_auth(key.expose())
            .json(&self.build_body(request))
            .send()
            .await
            .map_err(ProviderError::Network)?;
        match response.status().as_u16() {
            200 => Ok(response),
            401 => Err(ProviderError::Auth("invalid API key".to_owned())),
            429 | 503 => {
                let status = response.status().as_u16();
                let message = response.text().await.unwrap_or_default();
                Err(ProviderError::RateLimited { status, message })
            }
            status => {
                let message = response.text().await.unwrap_or_default();
                Err(ProviderError::Upstream { status, message })
            }
        }
    }
}

impl Provider for OpenAIProvider {
    fn capability(&self) -> &ProviderCapability {
        &self.capability
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn name(&self) -> &'static str {
        "openai"
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
        Box::pin(async move {
            let response = self.attempt_once(&request).await?;
            let bytes = response.bytes_stream();
            let sse = sse::parse_sse(bytes);
            let streaming: Streaming = Box::pin(sse);
            Ok(streaming)
        })
    }
}

/// Builds a stable, model-scoped `prompt_cache_key` clamped to 64 characters.
///
/// The clamp is char-boundary safe: truncating at a fixed byte index would
/// panic when the index lands inside a multi-byte UTF-8 character of a
/// config-supplied model name.
#[must_use]
pub fn cache_key(model: &str) -> String {
    let key = format!("shadow:{model}");
    match key.char_indices().nth(CACHE_KEY_MAX_CHARS) {
        Some((byte_index, _)) => key[..byte_index].to_owned(),
        None => key,
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use futures::StreamExt;

    use super::{EffortLevel, OpenAIProvider, OpenAIProviderConfig, cache_key};
    use crate::credential::{CredentialResolver, Secret};
    use crate::provider::{ChatMessage, ChatRequest, Provider, ProviderChunk};

    /// Reads a client request until the header terminator or EOF.
    fn read_request(stream: &mut TcpStream) -> Vec<u8> {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets timeout");
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return buf,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        return buf;
                    }
                    if buf.len() > 8192 {
                        return buf;
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return buf;
                }
                Err(_) => return buf,
            }
        }
    }

    /// Writes a well-framed HTTP/1.1 response and closes the connection.
    fn respond(stream: &mut TcpStream, status_line: &str, body: &str) {
        let response = format!(
            "{status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    }

    /// Serves a single SSE 200 response, returning the base URL.
    fn serve_sse(body: &'static str) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let _ = read_request(&mut stream);
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                body,
            );
        });
        (format!("http://{addr}"), handle)
    }

    /// Serves a single request and echoes the Authorization header back as the
    /// SSE body prefix, so the test can assert the resolved credential.
    fn serve_capturing_auth() -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let request = read_request(&mut stream);
            let text = String::from_utf8_lossy(&request);
            let auth = text
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("authorization:")
                        .map(|value| value.trim().to_owned())
                })
                .unwrap_or_default();
            let body = format!(
                "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{auth}\"}}}}]}}\n\n\
                 data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":10,\"prompt_tokens_details\":{{\"cached_tokens\":0}}}}}}\n\n\
                 data: [DONE]\n\n"
            );
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                &body,
            );
        });
        (format!("http://{addr}"), handle)
    }

    fn mock_request() -> ChatRequest {
        ChatRequest {
            model: "gpt-5".to_owned(),
            messages: vec![ChatMessage::text("user", "hi")],
            tools: None,
            max_tokens: None,
            stream: true,
        }
    }

    fn provider_at(base_url: String) -> OpenAIProvider {
        OpenAIProvider::with_credential(
            OpenAIProviderConfig::new("gpt-5")
                .base_url(base_url)
                .effort(EffortLevel::High),
            Secret::new("test-key".to_owned()),
        )
    }

    #[test]
    fn test_openai_no_responses_api() {
        // The Responses API transport is excluded from shadow (contract 021 /
        // REQ-SHADOW-007). The needle is assembled at runtime so the literal
        // never appears in the source it scans.
        let needle = ["/v1", "responses"].join("/");
        let src_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut hits = Vec::new();
        for entry in walk(src_dir) {
            let content = std::fs::read_to_string(&entry).expect("source readable");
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
    fn test_openai_capability_model() {
        let capability = crate::capability::ProviderCapability::openai();
        assert_eq!(
            capability.control_method,
            crate::capability::CacheControlMethod::Automatic
        );
        assert!(!capability.warm_up_supported);
        assert!(capability.min_cacheable_tokens >= 1024);
        assert_eq!(
            capability.usage_field_mapping.hit,
            "prompt_tokens_details.cached_tokens"
        );
    }

    #[test]
    fn test_prompt_cache_key_routing() {
        let provider = provider_at("http://127.0.0.1:1".to_owned());
        let body = provider.build_body(&mock_request());
        let key = body["prompt_cache_key"]
            .as_str()
            .expect("cache key present");
        assert!(key.len() <= super::CACHE_KEY_MAX_CHARS, "key clamped to 64");
        assert!(key.starts_with("shadow:"), "stable model-scoped key: {key}");
        assert_eq!(
            body["prompt_cache_retention"],
            serde_json::json!("24h"),
            "explicit 24h retention"
        );
        // Exact full-auto cache: the request also sets the include-usage stream
        // option so the hit metrics are measurable.
        assert_eq!(body["stream"], serde_json::json!(true));
    }

    #[test]
    fn test_usage_metric_mapping() {
        let body = concat!(
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3000,\"prompt_tokens_details\":{\"cached_tokens\":2500}}}\n\n",
            "data: [DONE]\n\n"
        );
        let (base_url, thread) = serve_sse(body);
        let provider = provider_at(base_url);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime builds");
        let usage = runtime.block_on(async {
            let mut stream = provider
                .stream_chat(mock_request())
                .await
                .expect("stream starts");
            let mut usage = None;
            while let Some(item) = stream.next().await {
                if let ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                } = item.expect("chunk ok")
                {
                    usage = Some((prompt_cache_hit_tokens, prompt_cache_miss_tokens));
                }
            }
            usage
        });
        assert_eq!(
            usage,
            Some((2500, 500)),
            "hit from cached_tokens, miss = prompt_tokens - cached"
        );
        thread.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_chat_completions_stream() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"prompt_tokens_details\":{\"cached_tokens\":6}}}\n\n",
            "data: [DONE]\n\n"
        );
        let (base_url, thread) = serve_sse(body);
        let provider = provider_at(base_url);
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts");
        let mut text = String::new();
        while let Some(item) = stream.next().await {
            if let ProviderChunk::Text { text: t } = item.expect("chunk ok") {
                text.push_str(&t);
            }
        }
        assert_eq!(text, "Hello world");
        thread.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_openai_compat_api_key_auth() {
        // Credential resolution order: env wins over auth file over keyring.
        // The resolver consults the injected env reader first and returns the
        // env value before any file/keyring source.
        let (base_url, thread) = serve_capturing_auth();
        let reader: crate::credential::EnvReader =
            std::sync::Arc::new(|_| Some("sk-env-resolved".to_owned()));
        let resolver = CredentialResolver::new("OPENAI_TEST_API_KEY", None).with_env_reader(reader);
        let provider = OpenAIProvider::from_resolver(
            OpenAIProviderConfig::new("gpt-5").base_url(base_url),
            &resolver,
        )
        .expect("key resolves");
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts");
        let mut text = String::new();
        while let Some(item) = stream.next().await {
            if let ProviderChunk::Text { text: t } = item.expect("chunk ok") {
                text.push_str(&t);
            }
        }
        // The mock echoes the Authorization header into the streamed text.
        assert!(
            text.contains("sk-env-resolved"),
            "resolved env credential sent as bearer: {text}"
        );
        thread.join().expect("server thread joins");
    }

    #[test]
    fn test_effort_level_mapping() {
        let provider = provider_at("http://127.0.0.1:1".to_owned());
        let body = provider.build_body(&mock_request());
        assert_eq!(body["reasoning_effort"], serde_json::json!("high"));
        // The default level is omitted from the wire so endpoints without a
        // `reasoning_effort` parameter are not rejected; an explicit level is
        // still sent (and flipping it still changes the request bytes).
        let default_provider = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5").base_url("http://127.0.0.1:1".to_owned()),
        );
        assert!(
            default_provider
                .build_body(&mock_request())
                .get("reasoning_effort")
                .is_none(),
            "the default effort is omitted from the request body"
        );
    }

    #[test]
    fn test_max_tokens_serialized() {
        let provider = provider_at("http://127.0.0.1:1".to_owned());
        let mut request = mock_request();
        assert!(
            provider.build_body(&request).get("max_tokens").is_none(),
            "absent cap is not serialized"
        );
        request.max_tokens = Some(200);
        assert_eq!(
            provider.build_body(&request)["max_tokens"],
            serde_json::json!(200),
            "a caller-specified cap reaches the wire"
        );
    }

    #[test]
    fn test_fast_mode_latch() {
        let fast = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5")
                .base_url("http://127.0.0.1:1".to_owned())
                .fast(),
        );
        let plain = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5").base_url("http://127.0.0.1:1".to_owned()),
        );
        let fast_bytes = fast.build_body(&mock_request());
        let plain_bytes = plain.build_body(&mock_request());
        assert_eq!(fast_bytes["reasoning"]["fast"], serde_json::json!(true));
        assert!(plain_bytes.get("reasoning").is_none());
        // The flip changes the request bytes, so cache-break attribution can
        // detect it.
        assert_ne!(fast_bytes, plain_bytes);
    }

    #[test]
    fn test_thinking_latch() {
        let thinking = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5")
                .base_url("http://127.0.0.1:1".to_owned())
                .thinking(),
        );
        let plain = OpenAIProvider::new(
            OpenAIProviderConfig::new("gpt-5").base_url("http://127.0.0.1:1".to_owned()),
        );
        let thinking_body = thinking.build_body(&mock_request());
        let plain_body = plain.build_body(&mock_request());
        assert_eq!(
            thinking_body["thinking"]["type"],
            serde_json::json!("enabled")
        );
        assert!(plain_body.get("thinking").is_none());
        assert_ne!(thinking_body, plain_body);
    }

    #[test]
    fn test_invalid_effort_rejected() {
        let error = "turbo"
            .parse::<EffortLevel>()
            .expect_err("invalid rejected");
        assert!(error.contains("invalid effort level"), "{error}");
        assert_eq!("high".parse::<EffortLevel>(), Ok(EffortLevel::High));
    }

    #[test]
    fn test_cache_key_clamped() {
        let long_model = "very-long-model-name-".repeat(8);
        let key = cache_key(&long_model);
        assert!(key.len() <= super::CACHE_KEY_MAX_CHARS);
    }
}
