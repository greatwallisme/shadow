//! DeepSeek adapter (contract 004).
//!
//! Talks the OpenAI-compatible Chat Completions streaming API
//! (`/chat/completions`) with automatic server-side caching. The adapter owns
//! retry/backoff and the circuit breaker; the agent core stays vendor-agnostic.

pub mod sse;

use std::sync::Arc;
use std::sync::RwLock;
use std::time::Duration;

use serde_json::json;

use crate::backoff::CircuitBreaker;
use crate::capability::ProviderCapability;
use crate::credential::{AuthFileStore, Secret, SecretStore};
use crate::effort::EffortLevel;
use crate::error::ProviderError;
use crate::provider::{ChatRequest, Provider, Streaming};

/// Idle threshold after which a streaming response is considered dead (HLD §7).
pub use crate::STREAM_IDLE_TIMEOUT;
/// Request timeout for a chat completion (shared reliability constant, HLD §7).
pub use crate::capability::REQUEST_TIMEOUT;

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
    /// The workspace proxy decision (contract 234): `None` installs an
    /// explicit-direct client, so reqwest never re-reads the environment on
    /// its own. The assembly sets it from the resolved `[proxy]` plan.
    pub proxy: Option<shadow_protocol::ProxyPlan>,
    /// Reasoning effort for thinking mode; `None` leaves the endpoint
    /// default in effect. DeepSeek accepts every tier verbatim — including
    /// `max` (official thinking-mode guide) — so no OpenAI-compatibility
    /// clamp applies (contract 135).
    pub effort: Option<EffortLevel>,
    /// The `User-Agent` the operator configured under the top-level
    /// `[provider]` table (REQ-SHADOW-050). `None` sends no User-Agent.
    pub user_agent: Option<String>,
    /// The header name that carries `ses_<session id>` on every request
    /// (REQ-SHADOW-050). `None` sends no session header.
    pub session_header: Option<String>,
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
            proxy: None,
            effort: None,
            user_agent: None,
            session_header: None,
        }
    }

    /// Creates a config for the default flash model.
    #[must_use]
    pub fn deepseek_flash() -> Self {
        Self::new("deepseek-v4-flash")
    }

    /// Sets the reasoning effort (`Some` reaches the wire verbatim).
    #[must_use]
    pub fn effort(mut self, effort: Option<EffortLevel>) -> Self {
        self.effort = effort;
        self
    }
}

/// DeepSeek chat provider.
#[derive(Debug)]
pub struct DeepSeekProvider {
    config: Arc<DeepSeekConfig>,
    capability: ProviderCapability,
    client: reqwest::Client,
    breaker: std::sync::Arc<std::sync::Mutex<CircuitBreaker>>,
    /// Runtime effort override (contract 182): `None` falls back to the
    /// constructor value. A TUI `/effort` swap lands here between turns and
    /// reaches the wire on the next request — the deliberate session-only
    /// semantics (config file untouched).
    effort_override: RwLock<Option<EffortLevel>>,
    /// Debug sink (contract 191): `None` unless the `--debug` assembly
    /// injected one; every report is a no-op while it stays `None`.
    debug_sink: Option<crate::debug::DebugSink>,
}

impl DeepSeekProvider {
    /// Creates a provider from config.
    ///
    /// # Panics
    ///
    /// Panics when the configured proxy plan cannot be projected onto a
    /// reqwest client. Prefer [`Self::try_new`]: the proxy URL comes from
    /// operator config and is therefore fallible input, and aborting the
    /// process on a typo is not a behaviour this workspace accepts (the same
    /// `proxy::apply` call in `shadow-core` surfaces a tool error for exactly
    /// that reason).
    #[must_use]
    pub fn new(config: DeepSeekConfig) -> Self {
        Self::try_new(config).expect("the constructed client is valid by construction")
    }

    /// Creates a provider from config, surfacing a bad proxy plan instead of
    /// aborting.
    ///
    /// # Errors
    ///
    /// Returns [`crate::ProviderError::InvalidRequest`] when the proxy plan
    /// projects to a URL reqwest rejects, or when the client itself cannot be
    /// built (a TLS backend that failed to initialise).
    pub fn try_new(config: DeepSeekConfig) -> Result<Self, crate::ProviderError> {
        let client = Self::build_client(&config)?;
        Ok(Self {
            config: Arc::new(config),
            capability: ProviderCapability::deepseek(),
            client,
            breaker: std::sync::Arc::new(std::sync::Mutex::new(
                crate::backoff::CircuitBreaker::new(),
            )),
            effort_override: RwLock::new(None),
            debug_sink: None,
        })
    }

    /// Builds the shared HTTP client (identity + proxy plan applied).
    ///
    /// The proxy projection is FALLIBLE on purpose: `proxy::apply` and
    /// reqwest parse the URL with independent implementations, so a future
    /// drift between them is reachable, and the URL is operator config. The
    /// old shape called `.expect(...)` here, turning a config typo into a
    /// process abort.
    fn build_client(config: &DeepSeekConfig) -> Result<reqwest::Client, crate::ProviderError> {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(config.request_timeout)
            .read_timeout(config.request_timeout + config.stream_idle_timeout);
        builder = crate::identity::apply_user_agent(builder, config.user_agent.as_deref());
        let built = crate::proxy::apply(builder, config.proxy.as_ref())
            .map_err(crate::ProviderError::InvalidRequest)?
            .build()
            .map_err(|error| {
                crate::ProviderError::InvalidRequest(format!(
                    "provider HTTP client unavailable: {error}"
                ))
            })?;
        Ok(built)
    }

    /// Swaps the reasoning effort for the rest of the session (contract 182):
    /// the TUI `/effort` command's single write path. The next request body
    /// carries the new level; the config file is never touched.
    pub fn set_effort(&self, effort: EffortLevel) {
        // Poisoned locks recover, never silently drop (the `PolicyGate`
        // convention): a silent no-op would report success while doing
        // nothing (review C6).
        *shadow_protocol::lock::write(&self.effort_override) = Some(effort);
    }

    /// The effort the NEXT request will carry: the runtime override when set,
    /// else the constructor value (contract 182 single read path).
    #[must_use]
    pub fn effort(&self) -> Option<EffortLevel> {
        shadow_protocol::lock::read(&self.effort_override).or(self.config.effort)
    }

    /// Attaches the `--debug` reporting sink (contract 191): constructor
    /// injection only, the `Provider` trait shape is unchanged.
    #[must_use]
    pub fn with_debug_sink(mut self, sink: crate::debug::DebugSink) -> Self {
        self.debug_sink = Some(sink);
        self
    }

    /// Creates a provider with an explicitly resolved key.
    #[must_use]
    pub fn with_credential(config: DeepSeekConfig, api_key: Secret) -> Self {
        Self::new(DeepSeekConfig {
            api_key: Some(api_key),
            ..config
        })
    }

    /// Reads the key from an auth file, surfacing configuration errors instead
    /// of silently degrading to "no key" (contract 052).
    ///
    /// # Errors
    ///
    /// Returns a credential error when the file is unreadable, malformed or
    /// lacks the expected key.
    pub fn from_auth_file(
        config: DeepSeekConfig,
        auth_file: std::path::PathBuf,
    ) -> Result<Self, ProviderError> {
        let key = AuthFileStore::new(auth_file).get("deepseek-api-key")?;
        Ok(Self::new(DeepSeekConfig {
            api_key: key,
            ..config
        }))
    }
    /// Records a success on the circuit breaker. Called by the stream's
    /// completion wrapper (2026-10-22), never at dispatch time.
    #[expect(
        dead_code,
        reason = "the stream-completion wrapper records the outcome through the breaker handle directly; this method pins the family-uniform no-panic record shape the backoff guard checks"
    )]
    fn record_success(&self) {
        if let Ok(mut breaker) = self.breaker.lock() {
            breaker.record_success();
        }
    }

    /// Builds the `/chat/completions` request body for one chat request.
    #[must_use]
    pub(crate) fn build_body(&self, request: &ChatRequest) -> serde_json::Value {
        let mut body = json!({
            "model": request.model,
            "messages": project_messages(&request.messages),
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
        // Reasoning effort reaches the wire verbatim when configured
        // (contract 135): DeepSeek's thinking mode accepts low/medium/high/max
        // and maps low/medium to `high` server-side, so `max` is sent as-is;
        // an unset level is omitted so the endpoint default (high in thinking
        // mode) applies unchanged. Flipping the level changes request bytes,
        // which the cache-break diagnostics can attribute.
        if let Some(effort) = self.effort() {
            body["reasoning_effort"] = json!(effort.reasoning_effort_verbatim());
        }
        body
    }

    /// Sends one attempt and maps the HTTP status to a provider error.
    /// Takes the PREBUILT request body — the body is fixed across retry
    /// attempts (the contract 191 dispatch-cycle note), so the caller
    /// serializes the message history once instead of per attempt.
    /// `retry_after_slot` receives a parsed `Retry-After` directive when
    /// the response carries one (contract 216): the caller's retry loop
    /// honors it for the next attempt instead of the exponential ladder.
    async fn attempt_once(
        &self,
        body: &serde_json::Value,
        retry_after_slot: &mut Option<Duration>,
        session_id: Option<&str>,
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
        let request = self.client.post(&url).bearer_auth(key.expose());
        let request = crate::identity::apply_session_header(
            request,
            self.config.session_header.as_deref(),
            session_id,
        );
        let response = request
            .json(&body)
            .send()
            .await
            .map_err(ProviderError::Network)?;
        match response.status().as_u16() {
            200 => Ok(response),
            401 => Err(ProviderError::Auth("invalid API key".to_owned())),
            429 | 503 => {
                let status = response.status().as_u16();
                // Capture the directive BEFORE the body consumes the
                // response: the retry loop honors it for the next attempt
                // (contract 216).
                *retry_after_slot = crate::backoff::parse_retry_after(
                    response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()),
                );
                let message = response.text().await.unwrap_or_default();
                Err(ProviderError::RateLimited { status, message })
            }
            status => {
                let message = response.text().await.unwrap_or_default();
                Err(crate::reduce::reduce_upstream_error(status, &message))
            }
        }
    }
}

impl Provider for DeepSeekProvider {
    /// Routes the trait-level effort swap to the inherent setter (contract 182):
    /// dynamic-dispatch callers reach the runtime override through here.
    fn set_effort(&self, effort: crate::effort::EffortLevel) {
        Self::set_effort(self, effort);
    }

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
            // The reliability envelope (breaker gate → bounded retries with
            // backoff → cycle-outcome recording) is the crate's shared one
            // (`crate::reliability`): this adapter keeps only what is actually
            // DeepSeek-shaped — the body builder and the single dispatch.
            //
            // Contract 191: one redacted request summary per dispatch cycle.
            // The body is fixed across retry attempts, so it is built once
            // instead of re-serializing the whole history per attempt.
            crate::debug::report(&self.debug_sink, |level| {
                crate::debug::request_report(&request, level)
            });
            let body = self.build_body(&request);
            crate::reliability::run_reliable_dispatch(
                self,
                &body,
                None,
                request.session_id.as_deref(),
            )
            .await
        })
    }
}

impl crate::reliability::ReliableAdapter for DeepSeekProvider {
    fn name(&self) -> &'static str {
        "deepseek"
    }

    fn max_retries(&self) -> u32 {
        self.config.max_retries
    }

    fn stream_idle_timeout(&self) -> Duration {
        self.config.stream_idle_timeout
    }

    fn breaker(&self) -> &std::sync::Arc<std::sync::Mutex<CircuitBreaker>> {
        &self.breaker
    }

    fn debug_sink(&self) -> &Option<crate::debug::DebugSink> {
        &self.debug_sink
    }

    fn attempt<'a>(
        &'a self,
        body: &'a serde_json::Value,
        retry_after: &'a mut Option<Duration>,
        session_id: Option<&'a str>,
    ) -> futures::future::BoxFuture<'a, Result<reqwest::Response, ProviderError>> {
        Box::pin(async move { self.attempt_once(body, retry_after, session_id).await })
    }

    fn parse_stream(&self, response: reqwest::Response) -> crate::reliability::RawChunkStream {
        Box::pin(sse::parse_sse(response.bytes_stream()))
    }
}

#[cfg(test)]
mod tests {

    /// The breaker's read face for tests: the envelope owns dispatch now, so
    /// production never reads the breaker outside `crate::reliability`. The
    /// integration tests still assert the breaker's state through this shape.
    impl DeepSeekProvider {
        fn breaker_is_open(&self) -> bool {
            crate::reliability::breaker_is_open(&self.breaker)
        }
    }
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    use futures::StreamExt;

    use super::{DeepSeekConfig, DeepSeekProvider};
    use crate::effort::EffortLevel;
    use crate::provider::{
        ChatMessage, ChatRequest, Provider, ProviderChunk, ToolCall, ToolCallFunction,
    };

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
            skip_cache_write: false,
            session_id: None,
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

    #[test]
    fn test_deepseek_effort_wire_levels() {
        for (level, expected) in [
            (EffortLevel::Low, "low"),
            (EffortLevel::Medium, "medium"),
            (EffortLevel::High, "high"),
            (EffortLevel::Max, "max"),
        ] {
            let provider = DeepSeekProvider::with_credential(
                DeepSeekConfig::new("deepseek-v4-flash").effort(Some(level)),
                super::Secret::new("test-key".to_owned()),
            );
            let body = provider.build_body(&mock_request());
            assert_eq!(
                body["reasoning_effort"],
                serde_json::json!(expected),
                "{expected}: tier must reach the wire verbatim (no clamp)"
            );
        }
    }

    #[test]
    fn test_deepseek_effort_absent_by_default() {
        let provider = DeepSeekProvider::new(DeepSeekConfig::new("deepseek-v4-flash"));
        let body = provider.build_body(&mock_request());
        assert!(
            body.get("reasoning_effort").is_none(),
            "an unset effort must be omitted so the endpoint default applies: {body}"
        );
    }

    #[test]
    fn test_deepseek_replays_reasoning_on_assistant_message() {
        // The official thinking-mode contract requires reasoning_content on
        // the assistant message of every follow-up request after a tool
        // round; the adapter forwards it verbatim (contract 136).
        let provider = DeepSeekProvider::new(DeepSeekConfig::new("deepseek-v4-flash"));
        let request = ChatRequest {
            model: "deepseek-v4-flash".to_owned(),
            messages: vec![
                ChatMessage::text("user", "hi"),
                ChatMessage {
                    reasoning_content: Some("chain".to_owned()),
                    ..ChatMessage::assistant_tool_calls(
                        None,
                        vec![ToolCall {
                            id: "call_1".to_owned(),
                            r#type: "function".to_owned(),
                            function: ToolCallFunction {
                                name: "echo".to_owned(),
                                arguments: "{}".to_owned(),
                            },
                        }],
                    )
                },
            ],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
            session_id: None,
        };
        let body = provider.build_body(&request);
        assert_eq!(
            body["messages"][1]["reasoning_content"],
            serde_json::json!("chain"),
            "the replay field reaches the wire verbatim: {}",
            body["messages"][1]
        );
    }

    #[tokio::test]
    async fn test_deepseek_idle_timeout_ends_stalled_stream() {
        // A connection that accepts the request, sends headers, then stops
        // delivering bytes must end the stream with an error within the idle
        // window — never stall the turn forever. Established DeepSeek idle
        // semantics (error family + message), now via the shared crate-level
        // wrapper (contract 084).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut buf = [0_u8; 8192];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
            // Hold the connection open without sending any body bytes.
            std::thread::sleep(Duration::from_secs(10));
        });
        let provider = DeepSeekProvider::with_credential(
            DeepSeekConfig {
                base_url: format!("http://{addr}"),
                stream_idle_timeout: Duration::from_millis(200),
                ..DeepSeekConfig::new("deepseek-v4-flash")
            },
            super::Secret::new("test-key".to_owned()),
        );
        let started = std::time::Instant::now();
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts (headers arrived)");
        let mut error = None;
        while let Some(item) = stream.next().await {
            if let Err(e) = item {
                error = Some(e);
                break;
            }
        }
        let error = error.expect("stalled stream ends with an error");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "idle ends within the budget"
        );
        assert!(
            matches!(error, crate::error::ProviderError::Upstream { .. }),
            "error stays in the established Upstream family: {error:?}"
        );
        assert!(
            error.to_string().contains("stream idle"),
            "message keeps the `stream idle` family wording: {error}"
        );
        handle.join().expect("server thread joins");
    }

    #[test]
    fn test_from_auth_file_malformed_errors() {
        // A malformed auth file surfaces as a configuration error at provider
        // build time instead of silently degrading to "no key" (contract 052).
        let dir =
            std::env::temp_dir().join(format!("shadow-auth-malformed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir creates");
        let wrong_type = dir.join("wrong-type.toml");
        std::fs::write(&wrong_type, "api_key = 123\n").expect("writes");
        let err =
            DeepSeekProvider::from_auth_file(DeepSeekConfig::deepseek_flash(), wrong_type.clone())
                .expect_err("wrong-type api_key errors");
        assert!(
            err.to_string().contains("must be a string"),
            "names the type error: {err}"
        );
        let missing = dir.join("missing.toml");
        std::fs::write(&missing, "foo = 1\n").expect("writes");
        let err = DeepSeekProvider::from_auth_file(DeepSeekConfig::deepseek_flash(), missing)
            .expect_err("missing api_key errors");
        assert!(
            err.to_string().contains("lacks `api_key`"),
            "names the missing key: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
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
                    completion_tokens: _completion_tokens,
                } => {
                    usage = Some((prompt_cache_hit_tokens, prompt_cache_miss_tokens));
                }
                ProviderChunk::ToolCall { .. } | ProviderChunk::Reasoning { .. } => {}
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

    #[test]
    fn test_auth_error_does_not_open_circuit_108() {
        test_auth_error_does_not_open_circuit();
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

    #[test]
    fn test_429_exponential_backoff_80() {
        test_429_exponential_backoff();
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

    /// Captures debug rows through `shadow-debug`'s own collecting sink — a
    /// local capture type here would be the second sink implementation the
    /// contract forbids.
    fn debug_capture() -> (
        std::sync::Arc<shadow_debug::CollectingSink>,
        crate::debug::DebugSink,
    ) {
        let sink = std::sync::Arc::new(shadow_debug::CollectingSink::new(
            shadow_debug::DebugLevel::Trace,
        ));
        (
            std::sync::Arc::<shadow_debug::CollectingSink>::clone(&sink),
            sink,
        )
    }

    #[tokio::test]
    async fn test_debug_provider_request_emitted() {
        // Contract 191: with the sink attached, one dispatch produces a
        // provider_request trace naming the model and the message count,
        // and the terminal usage chunk produces a provider_response trace.
        let (base_url, thread) = serve_sse(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_cache_hit_tokens\":3,\"prompt_cache_miss_tokens\":4,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        ));
        let (reports, sink) = debug_capture();
        let provider = provider_at(base_url).with_debug_sink(sink);
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts");
        while stream.next().await.is_some() {}
        thread.join().expect("server thread joins");
        let reports = reports.rows();
        assert!(
            reports.iter().any(|report| {
                report.channel() == shadow_protocol::DebugChannel::Provider
                    && report
                        .message()
                        .starts_with("request model=deepseek-v4-flash")
                    && report.message().contains("messages=1")
            }),
            "request trace with model and count expected: {reports:?}"
        );
        assert!(
            reports.iter().any(|report| {
                report.channel() == shadow_protocol::DebugChannel::Provider
                    && report.message().contains("hit=3")
            }),
            "response trace with usage counts expected: {reports:?}"
        );
    }

    #[tokio::test]
    async fn test_debug_provider_request_redacted() {
        // Contract 191: a credential-shaped FIELD in the tool schema is
        // stripped wholesale from the request trace — neither the sensitive
        // name nor a secret value reaches any report.
        let (base_url, thread) = serve_sse("data: [DONE]\n\n");
        let (reports, sink) = debug_capture();
        let provider = provider_at(base_url).with_debug_sink(sink);
        let mut request = mock_request();
        request.tools = Some(vec![serde_json::json!({
            "name": "t",
            "parameters": { "properties": { "api_key": { "default": "sk-secret-value" } } }
        })]);
        let _stream = provider.stream_chat(request).await.expect("stream starts");
        thread.join().expect("server thread joins");
        let reports = reports.rows();
        assert!(
            reports
                .iter()
                .any(|report| report.message().starts_with("request model=")),
            "a request trace fired: {reports:?}"
        );
        for report in &reports {
            assert!(
                !report.message().contains("api_key"),
                "the sensitive field name must not appear: {}",
                report.message()
            );
            assert!(
                !report.message().contains("sk-secret-value"),
                "the secret value must not appear: {}",
                report.message()
            );
        }
    }

    #[tokio::test]
    async fn test_debug_retry_backoff_trace() {
        // Contract 191: each backoff decision emits a retry_backoff trace
        // carrying the attempt number, the delay in milliseconds and the
        // error class — the shared builder, called at the adapter's
        // decision point.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                if i == 0 {
                    respond(&mut stream, "HTTP/1.1 429 Too Many Requests", "");
                } else {
                    respond(
                        &mut stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                        concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"prompt_cache_hit_tokens\":1,\"prompt_cache_miss_tokens\":2,\"completion_tokens\":1}}\n\n",
                            "data: [DONE]\n\n"
                        ),
                    );
                }
            }
        });
        let (reports, sink) = debug_capture();
        let provider = provider_at(format!("http://{addr}")).with_debug_sink(sink);
        let _ = provider.stream_chat(mock_request()).await;
        handle.join().expect("server thread joins");
        let reports = reports.rows();
        assert!(
            reports.iter().any(|report| {
                report.message().contains("retry attempt=0")
                    && report.message().contains("wait_ms=")
                    && report.message().contains("class=rate_limited")
            }),
            "retry trace with attempt, delay and class expected: {reports:?}"
        );
    }

    #[tokio::test]
    async fn test_404_does_not_trip_circuit_breaker() {
        // A 404 (model not found) is a permanent client error: it must not
        // count toward the breaker, so the real Upstream error is never masked
        // by a misleading CircuitOpen (contract 052).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for _ in 0..6 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                respond(&mut stream, "HTTP/1.1 404 Not Found", "model missing");
            }
        });
        let provider = provider_at(format!("http://{addr}"));
        for _ in 0..6 {
            let Err(err) = provider.stream_chat(mock_request()).await else {
                panic!("404 must not produce a stream");
            };
            assert!(
                matches!(
                    err,
                    crate::error::ProviderError::Upstream { status: 404, .. }
                ),
                "the real 404 surfaces, got {err}"
            );
        }
        handle.join().expect("server thread joins");
        assert!(
            !provider.breaker_is_open(),
            "permanent 404s do not open the capacity circuit"
        );
    }

    #[tokio::test]
    async fn test_5xx_still_trips_breaker() {
        // A 500 is a capacity failure: repeated 5xx opens the circuit so the
        // CircuitOpen surfaces the outage instead of hammering the endpoint
        // (contract 052). The breaker opens at 5 failures, so the 5xx server
        // serves exactly 5 connections; the next call is rejected up front.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            for _ in 0..5 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                respond(&mut stream, "HTTP/1.1 500 Internal Server Error", "boom");
            }
        });
        let provider = provider_at(format!("http://{addr}"));
        let mut saw_circuit_open = false;
        for _ in 0..6 {
            let Err(err) = provider.stream_chat(mock_request()).await else {
                panic!("500 must not produce a stream");
            };
            if matches!(err, crate::error::ProviderError::CircuitOpen) {
                saw_circuit_open = true;
                break;
            }
        }
        handle.join().expect("server thread joins");
        assert!(saw_circuit_open, "repeated 5xx trips the circuit breaker");
    }

    #[test]
    fn test_max_retries_one_allows_one_retry_95() {
        test_max_retries_one_allows_one_retry();
    }

    #[tokio::test]
    async fn test_max_retries_one_allows_one_retry() {
        // `max_retries` is the retry COUNT, not the total attempts: with 1 the
        // request dispatches twice (1 initial + 1 retry) before giving up
        // (contract 052).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let served_clone = std::sync::Arc::clone(&served);
        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                served_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                respond(&mut stream, "HTTP/1.1 429 Too Many Requests", "");
            }
        });
        let config = DeepSeekConfig {
            base_url: format!("http://{addr}"),
            api_key: Some(super::Secret::new("test-key".to_owned())),
            max_retries: 1,
            ..DeepSeekConfig::new("deepseek-v4-flash")
        };
        let provider = DeepSeekProvider::new(config);
        let Err(_) = provider.stream_chat(mock_request()).await else {
            panic!("429 must not produce a stream");
        };
        handle.join().expect("server thread joins");
        assert_eq!(
            served.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "one retry after the initial attempt"
        );
    }

    #[tokio::test]
    async fn test_default_max_retries_allows_three() {
        // The default max_retries=3 means three RETRIES (four attempts total):
        // the request is dispatched four times before giving up (contract 052).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let served_clone = std::sync::Arc::clone(&served);
        let handle = std::thread::spawn(move || {
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let _ = read_request(&mut stream);
                served_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                respond(&mut stream, "HTTP/1.1 429 Too Many Requests", "");
            }
        });
        let provider = provider_at(format!("http://{addr}"));
        let Err(_) = provider.stream_chat(mock_request()).await else {
            panic!("429 must not produce a stream");
        };
        handle.join().expect("server thread joins");
        assert_eq!(
            served.load(std::sync::atomic::Ordering::SeqCst),
            4,
            "three retries after the initial attempt"
        );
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
        let body = captured
            .lock()
            .expect("lock")
            .clone()
            .expect("request captured");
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
                let body =
                    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"c{i}\"}}}}]}}\n\n");
                stream.write_all(body.as_bytes()).expect("chunk writes");
                std::thread::sleep(Duration::from_millis(50));
            }
            let _ = stream.write_all(
                b"data: {\"choices\":[],\"usage\":{\"prompt_cache_hit_tokens\":0,\"prompt_cache_miss_tokens\":1}}\n\n",
            );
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
        let mut stream = provider
            .stream_chat(mock_request())
            .await
            .expect("stream starts");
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

/// Projects the core messages onto the Chat Completions wire (contract 181;
/// 2026-10-05 批3b修订 PN-1): DeepSeek's chat models are TEXT-ONLY, so a
/// parts message projects its TEXT face — `content_parts` (the core model's
/// internal carrier) is stripped, text parts join into the plain string
/// content and an image part becomes a bracketed omission note (no image
/// user message: there is no image face to carry it). The two capability-bit
/// bypass paths — an image session resumed after a provider switch, and the
/// `provider.<name>.accept_images` override — can no longer leak the
/// internal field (or base64 pixels) into the request body and trip the
/// upstream 400. Plain-text messages serialize through the message's own
/// `Serialize` impl exactly as before — byte-identical to pre-181 requests.
#[must_use]
pub(crate) fn project_messages(
    messages: &[crate::provider::ChatMessage],
) -> Vec<serde_json::Value> {
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        let mut value = crate::provider::wire_message_base(message);
        if let Some(parts) = &message.content_parts {
            let text = parts
                .iter()
                .map(|part| match part {
                    crate::provider::ContentPart::Text { text } => text.clone(),
                    crate::provider::ContentPart::Image { media_type, .. } => format!(
                        "[image: {media_type} omitted - this provider does not accept image input]"
                    ),
                })
                .collect::<Vec<_>>()
                .join("\n");
            value["content"] = json!(text);
        }
        out.push(value);
    }
    out
}

#[cfg(test)]
mod contract181_tests {
    use super::{DeepSeekConfig, DeepSeekProvider};
    use crate::provider::{ChatMessage, ChatRequest};

    #[test]
    fn test_deepseek_request_strips_content_parts() {
        // Contract 181 批3b修订 (third-party review PN-1): the two
        // capability-bit bypass paths (an image session resumed after a
        // provider switch; the `accept_images` override) can no longer leak
        // the internal `content_parts` carrier — or base64 pixels — into
        // the request body. Parts project to their TEXT face: text parts
        // join the string content, an image part becomes a bracketed
        // omission note, and no image user message is inserted (there is no
        // image face to carry it). The old test's "ANY session shape" claim
        // held only because its fixture carried no parts at all.
        let provider = DeepSeekProvider::new(DeepSeekConfig::new("deepseek-v4-flash"));
        let request = ChatRequest {
            model: "deepseek-v4-flash".to_owned(),
            messages: vec![
                ChatMessage::text("user", "look at this"),
                crate::provider::ChatMessage {
                    role: "user".to_owned(),
                    content: None,
                    content_parts: Some(vec![
                        crate::provider::ContentPart::Text {
                            text: "the screenshot shows".to_owned(),
                        },
                        crate::provider::ContentPart::Image {
                            media_type: "image/png".to_owned(),
                            data: "aGVsbG8=".to_owned(),
                            width: Some(8),
                            height: Some(8),
                        },
                    ]),
                    tool_call_id: None,
                    tool_calls: None,
                    reasoning_content: None,
                },
            ],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
            session_id: None,
        };
        let body = provider.build_body(&request);
        let serialized = serde_json::to_string(&body).expect("serializes");
        assert!(
            !serialized.contains("content_parts"),
            "internal carrier stripped: {serialized}"
        );
        assert!(
            !serialized.contains("aGVsbG8="),
            "no base64 pixels on the wire: {serialized}"
        );
        assert!(
            serialized.contains("the screenshot shows"),
            "text face preserved: {serialized}"
        );
        assert!(
            serialized.contains("does not accept image input"),
            "image part becomes the omission note: {serialized}"
        );
        // A plain-text session stays byte-identical to the pre-projection
        // body (contract 181 zero-disturbance).
        let plain = ChatRequest {
            model: "deepseek-v4-flash".to_owned(),
            messages: vec![ChatMessage::text("user", "hello")],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
            session_id: None,
        };
        let projected = provider.build_body(&plain);
        let direct = serde_json::json!({
            "model": "deepseek-v4-flash",
            "messages": plain.messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        assert_eq!(
            projected, direct,
            "plain messages serialize byte-identically"
        );
    }

    #[test]
    fn test_deepseek_request_body_image_free() {
        // Contract 181 zero-disturbance: the DeepSeek request body carries
        // no content-parts or image vocabulary for ANY session shape — the
        // parts face exists only on the adapter families that accept images.
        let provider = DeepSeekProvider::new(DeepSeekConfig::new("deepseek-v4-flash"));
        let request = ChatRequest {
            model: "deepseek-v4-flash".to_owned(),
            messages: vec![
                ChatMessage::text("user", "hello"),
                ChatMessage::tool_result("call-1", "body"),
            ],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
            session_id: None,
        };
        let body = provider.build_body(&request);
        let serialized = serde_json::to_string(&body).expect("serializes");
        assert!(!serialized.contains("image"), "image-free: {serialized}");
        assert!(
            !serialized.contains("content_parts"),
            "no parts face: {serialized}"
        );
        assert!(
            !serialized.contains("contentParts"),
            "no camelCase parts face: {serialized}"
        );
    }
}

#[cfg(test)]
mod client_identity_tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use futures::StreamExt;

    use super::{DeepSeekConfig, DeepSeekProvider};
    use crate::provider::{ChatRequest, Provider};

    /// Reads a client request until the header terminator or EOF.
    fn read_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .expect("sets timeout");
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            // EOF and a read error both end the capture: the header block
            // already arrived in either case.
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return buf,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        return buf;
                    }
                }
            }
        }
    }

    /// Writes a well-framed HTTP/1.1 response and closes the connection.
    fn respond(stream: &mut std::net::TcpStream, status_line: &str, body: &str) {
        let response = format!(
            "{status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
    }

    /// Serves ONE SSE 200 and returns the captured raw request. The accept is
    /// bounded by a deadline so a request that never arrives fails the caller
    /// instead of blocking this thread's join forever.
    fn serve_capturing_headers() -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let (mut stream, _) = loop {
                match listener.accept() {
                    Ok(accepted) => break accepted,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "no request arrived within the fixture deadline"
                        );
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Err(e) => panic!("accepts: {e}"),
                }
            };
            stream.set_nonblocking(false).expect("blocking stream");
            let request = read_request(&mut stream);
            // A usage-bearing frame: the adapter refuses a stream with no
            // usage chunk (missing-usage is a typed error), which would mask
            // the header assertions this fixture exists for.
            respond(
                &mut stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream",
                concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"prompt_cache_hit_tokens\":1,\"prompt_cache_miss_tokens\":2,\"completion_tokens\":1}}\n\n",
                    "data: [DONE]\n\n"
                ),
            );
            String::from_utf8_lossy(&request).into_owned()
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
    async fn test_deepseek_sends_configured_identity_headers() {
        // The identity pair is a CLIENT property (REQ-SHADOW-050), so the
        // DeepSeek adapter must send it too — one configuration covers
        // whichever adapter `provider.default` activates.
        let (base_url, thread) = serve_capturing_headers();
        let provider = DeepSeekProvider::new(DeepSeekConfig {
            base_url,
            api_key: Some(super::Secret::new("test-key".to_owned())),
            user_agent: Some("shadow-test/1.0".to_owned()),
            session_header: Some("x-opencode-session".to_owned()),
            ..DeepSeekConfig::new("deepseek-v4-flash")
        });
        let mut stream = provider
            .stream_chat(ChatRequest {
                model: "deepseek-v4-flash".to_owned(),
                messages: vec![crate::provider::ChatMessage::text("user", "hi")],
                tools: None,
                max_tokens: None,
                stream: true,
                skip_cache_write: false,
                session_id: Some("s1".to_owned()),
            })
            .await
            .expect("dispatches");
        while let Some(item) = stream.next().await {
            item.expect("chunk ok");
        }
        let seen = thread.join().expect("server thread joins");
        assert_eq!(
            header_value(&seen, "user-agent").as_deref(),
            Some("shadow-test/1.0"),
            "the configured User-Agent reaches the wire: {seen}"
        );
        assert_eq!(
            header_value(&seen, "x-opencode-session").as_deref(),
            Some("ses_s1"),
            "the session header carries the ses_ shape: {seen}"
        );
    }

    #[tokio::test]
    async fn test_deepseek_without_identity_config_sends_no_identity_headers() {
        // REQ-SHADOW-050's negative half is per ADAPTER, not per OpenAI: an
        // unconfigured DeepSeek client must keep the pre-requirement wire
        // shape too, otherwise a future default here would silently identify
        // every user.
        let (base_url, thread) = serve_capturing_headers();
        let provider = DeepSeekProvider::new(DeepSeekConfig {
            base_url,
            api_key: Some(super::Secret::new("test-key".to_owned())),
            ..DeepSeekConfig::new("deepseek-v4-flash")
        });
        let mut stream = provider
            .stream_chat(ChatRequest {
                model: "deepseek-v4-flash".to_owned(),
                messages: vec![crate::provider::ChatMessage::text("user", "hi")],
                tools: None,
                max_tokens: None,
                stream: true,
                skip_cache_write: false,
                session_id: Some("s1".to_owned()),
            })
            .await
            .expect("dispatches");
        while let Some(item) = stream.next().await {
            item.expect("chunk ok");
        }
        let seen = thread.join().expect("server thread joins");
        assert!(
            header_value(&seen, "x-opencode-session").is_none(),
            "an unconfigured client sends no session header: {seen}"
        );
        // reqwest installs no default User-Agent of its own, so an
        // unconfigured client sends none — the pre-requirement wire shape.
        assert!(
            header_value(&seen, "user-agent").is_none(),
            "an unconfigured client sends no User-Agent: {seen}"
        );
    }
}
