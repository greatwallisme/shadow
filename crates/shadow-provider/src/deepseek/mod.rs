//! DeepSeek adapter (contract 004).
//!
//! Talks the OpenAI-compatible Chat Completions streaming API
//! (`/chat/completions`) with automatic server-side caching. The adapter owns
//! retry/backoff and the circuit breaker; the agent core stays vendor-agnostic.

pub mod backoff;
pub mod model_catalog;
pub mod sse;

use std::sync::Arc;
use std::time::Duration;

use futures::{Stream, StreamExt};
use serde_json::json;
use tokio::time::sleep;

use self::backoff::{CircuitBreaker, ExponentialBackoff};
use crate::capability::ProviderCapability;
use crate::credential::{AuthFileStore, Secret, SecretStore};
use crate::error::ProviderError;
use crate::provider::{ChatRequest, Provider, ProviderChunk, Streaming};

/// Request timeout for a chat completion (shared reliability constant, HLD §7).
pub use crate::capability::REQUEST_TIMEOUT;
/// Idle threshold after which a streaming response is considered dead (HLD §7).
pub const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// DeepSeek adapter configuration.
#[derive(Debug, Clone)]
pub struct DeepSeekConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<Secret>,
    /// Max retries for rate-limit / network errors (HLD §7: at most 3).
    pub max_retries: u32,
    pub request_timeout: Duration,
    pub stream_idle_timeout: Duration,
}

impl DeepSeekConfig {
    /// Defaults for `deepseek-v4-flash` against the public API.
    #[must_use]
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            base_url: "https://api.deepseek.com/v1".to_owned(),
            model: model.into(),
            api_key: None,
            max_retries: 3,
            request_timeout: REQUEST_TIMEOUT,
            stream_idle_timeout: STREAM_IDLE_TIMEOUT,
        }
    }

    /// Creates a config for the default flash model.
    #[must_use]
    pub fn deepseek_flash() -> Self {
        Self::new("deepseek-v4-flash")
    }
}

/// DeepSeek chat provider.
#[derive(Debug)]
pub struct DeepSeekProvider {
    config: Arc<DeepSeekConfig>,
    capability: ProviderCapability,
    client: reqwest::Client,
    breaker: std::sync::Mutex<CircuitBreaker>,
}

impl DeepSeekProvider {
    /// Creates a provider from config.
    #[must_use]
    pub fn new(config: DeepSeekConfig) -> Self {
        // Connection establishment AND the wait for response headers are
        // bounded; the body itself is not under a total deadline, so a flowing
        // stream is never aborted mid-generation (contract 045, same policy as
        // the OpenAI/Anthropic adapters).
        let client = reqwest::Client::builder()
            .connect_timeout(config.request_timeout)
            .read_timeout(config.request_timeout)
            .build()
            .expect("reqwest client builds");
        Self {
            config: Arc::new(config),
            capability: ProviderCapability::deepseek(),
            client,
            breaker: std::sync::Mutex::new(CircuitBreaker::new()),
        }
    }

    /// Creates a provider with an explicitly resolved key.
    #[must_use]
    pub fn with_credential(config: DeepSeekConfig, api_key: Secret) -> Self {
        Self::new(DeepSeekConfig {
            api_key: Some(api_key),
            ..config
        })
    }

    /// Reads the key from an auth file, if present.
    #[must_use]
    pub fn from_auth_file(config: DeepSeekConfig, auth_file: std::path::PathBuf) -> Self {
        let key = AuthFileStore::new(auth_file)
            .get("deepseek-api-key")
            .ok()
            .flatten();
        Self::new(DeepSeekConfig {
            api_key: key,
            ..config
        })
    }

    /// True when the circuit breaker is open.
    fn breaker_is_open(&self) -> bool {
        self.breaker.lock().map_or(true, |b| b.is_open())
    }

    /// Records a failure on the circuit breaker.
    fn record_failure(&self) {
        if let Ok(mut breaker) = self.breaker.lock() {
            breaker.record_failure();
        }
    }

    /// Records a success on the circuit breaker.
    fn record_success(&self) {
        if let Ok(mut breaker) = self.breaker.lock() {
            breaker.record_success();
        }
    }

    /// Sends one attempt and maps the HTTP status to a provider error.
    async fn attempt_once(
        &self,
        request: &ChatRequest,
    ) -> Result<reqwest::Response, ProviderError> {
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
        // applies its (possibly unbounded) default budget instead (contract
        // 045, matching the OpenAI adapter).
        if let Some(max_tokens) = request.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        let key = self
            .config
            .api_key
            .as_ref()
            .ok_or_else(|| ProviderError::Auth("no API key configured".to_owned()))?;
        let url = format!("{}/chat/completions", self.config.base_url);
        let response = self
            .client
            .post(&url)
            .bearer_auth(key.expose())
            .json(&body)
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

impl Provider for DeepSeekProvider {
    fn capability(&self) -> &ProviderCapability {
        &self.capability
    }

    fn model(&self) -> &str {
        &self.config.model
    }

    fn name(&self) -> &'static str {
        "deepseek"
    }

    fn stream_chat(
        &self,
        request: ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<Streaming, ProviderError>> {
        Box::pin(async move {
            if self.breaker_is_open() {
                return Err(ProviderError::CircuitOpen);
            }
            let mut backoff = ExponentialBackoff::new();
            let mut response = None;
            // HLD §7: at most `max_retries` total attempts (default 3), but
            // always at least one so `max_retries = 0` still dispatches and
            // surfaces the real provider error.
            let attempts = self.config.max_retries.max(1);
            for attempt in 0..attempts {
                // Re-check the breaker before every dispatch so an open breaker
                // stops even in-flight retry loops.
                if self.breaker_is_open() {
                    return Err(ProviderError::CircuitOpen);
                }
                match self.attempt_once(&request).await {
                    Ok(resp) => {
                        response = Some(resp);
                        break;
                    }
                    Err(e) if is_retryable(&e) && attempt + 1 < attempts => {
                        self.record_failure();
                        let wait = backoff.next_interval();
                        tracing::warn!(
                            provider = "deepseek",
                            attempt,
                            retry_in_ms = wait.as_millis(),
                            error = %e,
                            "retrying provider request"
                        );
                        sleep(wait).await;
                    }
                    Err(e) => {
                        // A 401/4xx auth error is not a capacity failure:
                        // recording it would open the circuit on a
                        // misconfigured key and hide the real auth error behind
                        // a misleading `CircuitOpen` (contract 045).
                        if !matches!(e, ProviderError::Auth(_)) {
                            self.record_failure();
                        }
                        return Err(e);
                    }
                }
            }
            let response = response.ok_or_else(|| ProviderError::Upstream {
                status: 0,
                message: "retries exhausted".to_owned(),
            })?;
            self.record_success();
            let bytes = response.bytes_stream();
            let sse = sse::parse_sse(bytes);
            let stream = with_idle_timeout(sse, self.config.stream_idle_timeout);
            let streaming: Streaming = Box::pin(stream);
            Ok(streaming)
        })
    }
}

fn is_retryable(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::RateLimited { .. } | ProviderError::Network(_)
    )
}

/// Ends the stream with an error when no chunk arrives within `idle`.
fn with_idle_timeout<S>(
    stream: S,
    idle: Duration,
) -> impl Stream<Item = Result<ProviderChunk, ProviderError>> + Send
where
    S: Stream<Item = Result<ProviderChunk, ProviderError>> + Send + 'static,
{
    let pinned = Box::pin(stream);
    futures::stream::unfold(
        (pinned, idle, true),
        |(mut stream, idle, running)| async move {
            if !running {
                return None;
            }
            match tokio::time::timeout(idle, stream.next()).await {
                Ok(Some(item)) => Some((item, (stream, idle, true))),
                Ok(None) => None,
                Err(_) => Some((
                    Err(ProviderError::Upstream {
                        status: 0,
                        message: "stream idle timeout".to_owned(),
                    }),
                    (stream, idle, false),
                )),
            }
        },
    )
}
#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use futures::StreamExt;

    use super::{DeepSeekConfig, DeepSeekProvider};
    use crate::provider::{ChatMessage, ChatRequest, Provider, ProviderChunk};

    /// Reads a client request until the header terminator or EOF.
    fn read_request(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return Ok(buf),
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        return Ok(buf);
                    }
                    if buf.len() > 8192 {
                        return Ok(buf);
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    return Ok(buf);
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Writes a well-framed HTTP/1.1 response and closes the connection.
    fn respond(stream: &mut TcpStream, status_line: &str, body: &str) {
        let response = format!(
            "{status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .expect("response writes");
    }

    /// Binds an ephemeral port and runs `handler` per accepted connection.
    fn serve(
        handler: impl Fn(&mut TcpStream) + Send + 'static,
    ) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            handler(&mut stream);
        });
        (format!("http://{addr}"), handle)
    }

    /// Serves a single SSE 200 response.
    fn serve_sse(body: &'static str) -> (String, std::thread::JoinHandle<()>) {
        serve(move |stream| {
            let _ = read_request(stream);
            respond(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                body,
            );
        })
    }

    fn mock_request() -> ChatRequest {
        ChatRequest {
            model: "deepseek-v4-flash".to_owned(),
            messages: vec![ChatMessage::text("user", "hi")],
            tools: None,
            max_tokens: None,
            stream: true,
        }
    }

    fn provider_at(base_url: String) -> DeepSeekProvider {
        let config = DeepSeekConfig {
            base_url,
            api_key: Some(super::Secret::new("test-key".to_owned())),
            ..DeepSeekConfig::new("deepseek-v4-flash")
        };
        DeepSeekProvider::new(config)
    }

    #[tokio::test]
    async fn test_deepseek_streaming_request() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_cache_hit_tokens\":10,\"prompt_cache_miss_tokens\":5}}\n\n",
            "data: [DONE]\n\n"
        );
        let (base_url, thread) = serve_sse(body);
        let provider = provider_at(base_url);
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts");
        let mut text = String::new();
        let mut usage = None;
        while let Some(item) = stream.next().await {
            match item.expect("chunk ok") {
                ProviderChunk::Text { text: t } => text.push_str(&t),
                ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                } => {
                    usage = Some((prompt_cache_hit_tokens, prompt_cache_miss_tokens));
                }
                ProviderChunk::ToolCall { .. } => {}
            }
        }
        assert_eq!(text, "Hello");
        assert_eq!(usage, Some((10, 5)));
        thread.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_401_auth_failure() {
        let (base_url, thread) = serve(|stream| {
            let _ = read_request(stream);
            respond(stream, "HTTP/1.1 401 Unauthorized", "");
        });
        let provider = provider_at(base_url);
        let Err(err) = provider.stream_chat(mock_request()).await else {
            panic!("401 must not produce a stream");
        };
        assert!(matches!(err, crate::error::ProviderError::Auth(_)));
        thread.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_auth_error_does_not_open_circuit() {
        // A stream of 401 auth errors must not trip the capacity circuit
        // breaker: recording them would open the circuit on a misconfigured
        // key and hide the real auth error behind a misleading CircuitOpen
        // (contract 045).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for _ in 0..6 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                respond(&mut stream, "HTTP/1.1 401 Unauthorized", "");
            }
        });
        let config = DeepSeekConfig {
            base_url: format!("http://{addr}"),
            api_key: Some(super::Secret::new("test-key".to_owned())),
            ..DeepSeekConfig::new("deepseek-v4-flash")
        };
        let provider = DeepSeekProvider::new(config);
        for _ in 0..6 {
            let Err(err) = provider.stream_chat(mock_request()).await else {
                panic!("401 must not produce a stream");
            };
            assert!(matches!(err, crate::error::ProviderError::Auth(_)));
        }
        handle.join().expect("server thread joins");
        assert!(
            !provider.breaker_is_open(),
            "repeated 401s do not open the capacity circuit"
        );
    }

    #[tokio::test]
    async fn test_max_retries_zero_still_attempts() {
        // max_retries = 0 must still make one attempt and surface the real
        // provider error instead of a synthetic "retries exhausted".
        let (base_url, thread) = serve(|stream| {
            let _ = read_request(stream);
            respond(stream, "HTTP/1.1 401 Unauthorized", "");
        });
        let config = DeepSeekConfig {
            base_url,
            api_key: Some(super::Secret::new("test-key".to_owned())),
            max_retries: 0,
            ..DeepSeekConfig::new("deepseek-v4-flash")
        };
        let provider = DeepSeekProvider::new(config);
        let Err(err) = provider.stream_chat(mock_request()).await else {
            panic!("401 must not produce a stream");
        };
        assert!(
            matches!(err, crate::error::ProviderError::Auth(_)),
            "real auth error surfaces, got {err}"
        );
        thread.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_429_exponential_backoff() {
        // First connection returns 429, second returns a successful SSE stream.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                if i == 0 {
                    respond(&mut stream, "HTTP/1.1 429 Too Many Requests", "");
                } else {
                    let body = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                        "data: {\"choices\":[],\"usage\":{\"prompt_cache_hit_tokens\":1,\"prompt_cache_miss_tokens\":2}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    respond(
                        &mut stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                        body,
                    );
                }
            }
        });
        let provider = provider_at(format!("http://{addr}"));
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts after retry");
        let mut text = String::new();
        while let Some(item) = stream.next().await {
            if let ProviderChunk::Text { text: t } = item.expect("chunk ok") {
                text.push_str(&t);
            }
        }
        assert_eq!(text, "ok", "second attempt succeeds");
        handle.join().expect("server thread joins");
    }

    #[tokio::test]
    async fn test_deepseek_request_carries_max_tokens() {
        // The caller's max_tokens must reach the wire (contract 045), or the
        // endpoint applies its own (possibly unbounded) default budget.
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
        let captured_clone = std::sync::Arc::clone(&captured);
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let request = read_request(&mut stream).expect("reads request");
            *captured_clone.lock().expect("lock") =
                Some(String::from_utf8_lossy(&request).into_owned());
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
            );
        });
        let config = DeepSeekConfig {
            base_url: format!("http://{addr}"),
            api_key: Some(super::Secret::new("test-key".to_owned())),
            ..DeepSeekConfig::new("deepseek-v4-flash")
        };
        let provider = DeepSeekProvider::new(config);
        let mut request = mock_request();
        request.max_tokens = Some(512);
        let mut stream = provider.stream_chat(request).await.expect("stream starts");
        while stream.next().await.is_some() {}
        handle.join().expect("server thread joins");
        let body = captured.lock().expect("lock").clone().expect("request captured");
        assert!(
            body.contains("\"max_tokens\":512"),
            "request body carries the caller's max_tokens: {body}"
        );
    }

    #[tokio::test]
    async fn test_deepseek_flowing_stream_not_aborted_by_total_timeout() {
        // A flowing stream whose inter-chunk gaps are all under the read
        // timeout must not be cut at the total request_timeout: the client is
        // built with connect+read timeouts, so a steady stream survives past
        // the old total-deadline behavior (contract 045).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let _ = read_request(&mut stream);
            // No Content-Length: reqwest reads until the connection closes.
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n")
                .expect("header writes");
            for i in 0..10 {
                let body = format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"content\":\"c{i}\"}}}}]}}\n\n"
                );
                stream.write_all(body.as_bytes()).expect("chunk writes");
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = stream.write_all(b"data: [DONE]\n\n");
        });
        let config = DeepSeekConfig {
            base_url: format!("http://{addr}"),
            api_key: Some(super::Secret::new("test-key".to_owned())),
            // Shorter than the ~500ms total stream: with a total timeout the
            // body would be aborted mid-stream; connect+read keeps it flowing.
            request_timeout: Duration::from_millis(300),
            ..DeepSeekConfig::new("deepseek-v4-flash")
        };
        let provider = DeepSeekProvider::new(config);
        let mut stream = provider.stream_chat(mock_request()).await.expect("stream starts");
        let mut texts = Vec::new();
        while let Some(item) = stream.next().await {
            if let ProviderChunk::Text { text } = item.expect("chunk ok") {
                texts.push(text);
            }
        }
        handle.join().expect("server thread joins");
        assert_eq!(
            texts.len(),
            10,
            "flowing stream survives past the old total timeout (got {texts:?})"
        );
    }
}
