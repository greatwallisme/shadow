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
pub mod debug;
pub mod deepseek;
pub mod effort;
pub mod error;
pub mod identity;
pub mod openai;
pub mod provider;
pub mod proxy;
pub mod reduce;
pub mod reliability;
pub mod sse_frame;
pub mod tool_args;

pub use backoff::{CircuitBreaker, ExponentialBackoff, is_retryable};
pub use capability::{CacheControlMethod, ProviderCapability, TtlPolicy, UsageFieldMapping};
pub use credential::{
    AuthFileStore, CredentialError, CredentialResolver, EnvCredential, SecretStore,
};
pub use debug::{DebugSink, report};
pub use effort::EffortLevel;
pub use error::ProviderError;
pub use openai::{OpenAIProvider, OpenAIProviderConfig};
pub use provider::{
    ChatMessage, ChatRequest, ContentPart, Provider, ProviderChunk, Streaming, ToolCall,
    ToolCallFunction,
};
pub use reduce::reduce_upstream_error;

use futures::StreamExt as _;

/// Default stream-idle window: a stream delivering no chunk within this
/// window is considered dead and ends with an error instead of stalling the
/// turn forever. Crate-level single source for every chat adapter (HLD §7
/// reliability-constant symmetry, contract 084); adapters with their own
/// policy override the default in their config, never by re-implementing the
/// wrapper.
///
/// 60s family-wide (contract 216 revision): reasoning models under gateway
/// load legitimately pause longer than the old 30s default mid-generation —
/// the 2026-09-20 Ark incident killed five healthy-but-stalled streams at
/// exactly the 30s mark. The recovery face for a stall is the core loop's
/// ONE re-dispatch (contract 216), not a shorter window: the window only
/// bounds how long a genuinely dead connection stays undetected.
pub const STREAM_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_mins(1);

/// The error message `with_idle_timeout` produces when a stream goes idle.
/// The core's error classification matches this EXACT value to tag the event
/// kind `timeout`, so the string is a cross-crate contract: both the producer
/// (this wrapper) and the consumer (shadow-core) reference this one symbol —
/// any rewrite necessarily changes the shared constant and trips both sides'
/// guard tests (contract 095).
pub const STREAM_IDLE_MESSAGE: &str = "stream idle timeout";

/// Ends the stream with an error when no chunk arrives within `idle`.
///
/// Shared wrapper for every adapter's `stream_chat` tail: a connection that
/// stays open but stops delivering bytes (proxy hang, half-dead upstream)
/// must surface as an error within `idle`, not stall the agent loop forever.
/// The error is the DeepSeek-established mapping (`Upstream` with the
/// [`STREAM_IDLE_MESSAGE`] family — a half-dead network is not a
/// synthesizable `reqwest::Error`), produced in this one place for all
/// three adapters (contract 084).
pub fn with_idle_timeout<S>(
    stream: S,
    idle: std::time::Duration,
) -> impl futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send
where
    S: futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send + 'static,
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
                        message: STREAM_IDLE_MESSAGE.to_owned(),
                    }),
                    (stream, idle, false),
                )),
            }
        },
    )
}

/// Records the breaker outcome when the RESPONSE BODY finishes, not when the
/// HTTP 200 arrives (2026-10-22 review fix).
///
/// The adapters used to call `record_success()` the instant `attempt_once`
/// yielded a 200 — before a single SSE frame was read. A gateway that answers
/// 200 and then resets the connection (or sends an error frame) therefore
/// reset the failure streak on every request, so the breaker never opened and
/// the "5 genuinely failed cycles" contract was unreachable for exactly the
/// outage shape it exists for. The core loop's mid-stream retry re-dispatches
/// through this same adapter, so nothing else counted the failure either.
///
/// Success is recorded only when the stream ends WITHOUT an error. A failed
/// body records a failure, but only for the classes that mean the upstream is
/// unhealthy ([`backoff::counts_toward_breaker`] — narrower than
/// [`is_retryable`], so a deterministic `length` cut never opens the circuit)
/// — a client-side defect must not open the circuit, the same discipline the
/// dispatch-time arms used.
///
/// It owns the breaker handle because the adapters' own record methods take
/// `&self` and cannot outlive the returned stream; the no-panic `if let Ok`
/// policy is the same shape those methods use.
pub fn with_breaker_outcome<S>(
    stream: S,
    breaker: std::sync::Arc<std::sync::Mutex<CircuitBreaker>>,
) -> impl futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send
where
    S: futures::Stream<Item = Result<ProviderChunk, ProviderError>> + Send + 'static,
{
    futures::stream::unfold(
        (Box::pin(stream), breaker, false),
        |(mut stream, breaker, seen_error)| async move {
            match stream.next().await {
                Some(Ok(chunk)) => Some((Ok(chunk), (stream, breaker, seen_error))),
                Some(Err(error)) => {
                    // Count the unhealthy classes once per stream; a later
                    // frame cannot retract it, and the flag stops a second
                    // count.
                    if !seen_error
                        && crate::backoff::counts_toward_breaker(&error)
                        && let Ok(mut guard) = breaker.lock()
                    {
                        guard.record_failure();
                    }
                    Some((Err(error), (stream, breaker, true)))
                }
                None => {
                    // Clean end of body: THIS is the success the breaker
                    // counts.
                    if !seen_error && let Ok(mut guard) = breaker.lock() {
                        guard.record_success();
                    }
                    None
                }
            }
        },
    )
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Shared structural-scan helpers for the adapter-family guards. Family
    //! membership is derived from CONTENT (any `src` file whose production
    //! section carries `impl Provider for`), so a future fourth adapter is
    //! guarded without registering it anywhere (review 2026-09-25 PR-4).

    use std::path::{Path, PathBuf};

    /// Every `.rs` file under the crate's `src/`, recursively.
    pub(crate) fn walk_src() -> Vec<PathBuf> {
        fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("dir readable") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    walk(&path, out);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    out.push(path);
                }
            }
        }
        let mut out = Vec::new();
        walk(
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")),
            &mut out,
        );
        out
    }

    /// `(path, production source)` for every adapter file: a source file whose
    /// non-test section contains `impl Provider for`.
    pub(crate) fn adapter_sources() -> Vec<(PathBuf, String)> {
        let mut out = Vec::new();
        for path in walk_src() {
            let source = std::fs::read_to_string(&path).expect("source readable");
            let production = source.split("#[cfg(test)]").next().unwrap_or(&source);
            if production.contains("impl Provider for") {
                out.push((path, production.to_owned()));
            }
        }
        out
    }

    /// The single Responses-API exclusion scan (contracts 004/021): the
    /// needle is assembled at runtime so the literal never appears in the
    /// scanned source.
    pub(crate) fn assert_no_responses_api() {
        let needle = ["/v1", "responses"].join("/");
        let mut hits = Vec::new();
        for path in walk_src() {
            let content = std::fs::read_to_string(&path).expect("source readable");
            if content.contains(&needle) {
                hits.push(path.display().to_string());
            }
        }
        assert!(hits.is_empty(), "Responses API referenced in {hits:?}");
    }
}

#[cfg(test)]
mod tests {
    use crate::provider::Provider;
    use futures::StreamExt;

    #[test]
    fn test_openai_stream_idle_timeout_default_216() {
        test_openai_stream_idle_timeout_default();
    }

    #[test]
    fn test_openai_stream_idle_timeout_default() {
        // The config default is the crate-level shared constant: three
        // adapters, one value (contract 084; review 2026-09-25 PR-6 removed
        // the anthropic second literal so all three re-export this source).
        let config = crate::openai::OpenAIProviderConfig::new("gpt-5");
        assert_eq!(config.stream_idle_timeout, crate::STREAM_IDLE_TIMEOUT);
        assert_eq!(
            crate::deepseek::DeepSeekConfig::new("m").stream_idle_timeout,
            crate::STREAM_IDLE_TIMEOUT
        );
        assert_eq!(
            crate::anthropic::AnthropicConfig::claude_sonnet().stream_idle_timeout,
            crate::STREAM_IDLE_TIMEOUT
        );
        // Structural: anthropic consumes the crate constant via re-export —
        // a local `pub const STREAM_IDLE_TIMEOUT` would be an untracked copy
        // that can drift while the family guards stay green.
        let anthropic_source = include_str!("anthropic/mod.rs");
        let production = anthropic_source
            .split("#[cfg(test)]")
            .next()
            .unwrap_or(anthropic_source);
        assert!(
            !production.contains("const STREAM_IDLE_TIMEOUT"),
            "anthropic must re-export the crate-level constant, not redefine it"
        );
    }

    #[tokio::test]
    async fn test_with_idle_timeout_uses_shared_constant() {
        // The idle error's message is a cross-crate contract (shadow-core
        // matches the exact value to classify the event kind): the produced
        // error must be byte-equal to the shared constant, and the literal
        // may exist ONLY at the constant definition — a second literal
        // anywhere in production source would be an untracked copy that can
        // drift (contract 095).
        use std::time::Duration;
        let hanging =
            futures::stream::pending::<Result<crate::ProviderChunk, crate::ProviderError>>();
        let mut wrapped = Box::pin(crate::with_idle_timeout(hanging, Duration::from_millis(50)));
        let error = wrapped
            .next()
            .await
            .expect("idle window produces the error")
            .expect_err("the item is the idle error");
        match error {
            crate::ProviderError::Upstream { status: 0, message } => {
                assert_eq!(
                    message,
                    crate::STREAM_IDLE_MESSAGE,
                    "idle message must be byte-equal to the shared constant"
                );
            }
            other => panic!("idle error stays in the Upstream family: {other:?}"),
        }
        // Structural: the literal exists exactly once in this file's
        // production source (the const definition).
        let source = include_str!("lib.rs");
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        let literal = ["stream", " idle", " timeout"].concat();
        let occurrences = production.matches(&literal).count();
        assert_eq!(
            occurrences, 1,
            "the idle message literal must exist only at the constant definition"
        );
    }

    /// Binds an ephemeral port and serves `connections` requests, each with
    /// response headers written and then the stream hanging forever (no body
    /// bytes): the connection stays open but delivers nothing. Each
    /// connection hangs on its own thread so concurrent requests (e.g. the
    /// Anthropic warm-up plus the real request) are served in parallel.
    fn serve_hanging_headers(connections: usize) -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("address");
        let handle = std::thread::spawn(move || {
            let mut handlers = Vec::new();
            for _ in 0..connections {
                let (mut stream, _) = listener.accept().expect("accepts");
                handlers.push(std::thread::spawn(move || {
                    let mut buf = [0_u8; 8192];
                    let _ = std::io::Read::read(&mut stream, &mut buf);
                    let _ = std::io::Write::write_all(
                        &mut stream,
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n",
                    );
                    // Hold the connection open without sending any body bytes.
                    std::thread::sleep(std::time::Duration::from_secs(10));
                }));
            }
            for handler in handlers {
                handler.join().expect("per-connection handler joins");
            }
        });
        (format!("http://{addr}"), handle)
    }

    /// Drives one provider against a hanging-headers endpoint and asserts the
    /// family invariants: the stream ends with an Upstream-family error
    /// carrying the `idle` semantics within the time budget.
    async fn assert_idle_ends_stream(
        provider: &dyn crate::provider::Provider,
        request: &crate::ChatRequest,
        budget: std::time::Duration,
        label: &str,
    ) {
        use std::time::Instant;
        let started = Instant::now();
        let mut stream = provider
            .stream_chat(request.clone())
            .await
            .unwrap_or_else(|e| panic!("{label} stream starts (headers arrived): {e}"));
        let mut error = None;
        while let Some(item) = stream.next().await {
            if let Err(e) = item {
                error = Some(e);
                break;
            }
        }
        assert!(
            started.elapsed() < budget,
            "{label} idle ends within the budget"
        );
        let error = error.unwrap_or_else(|| panic!("{label} stalled stream ends with an error"));
        assert!(
            matches!(error, crate::ProviderError::Upstream { .. }),
            "{label} idle error stays in the Upstream family (deepseek-established mapping): {error:?}"
        );
        assert!(
            error.to_string().contains("idle"),
            "{label} idle error carries the `idle` semantics: {error}"
        );
    }

    #[test]
    fn test_idle_timeout_family_95() {
        test_idle_timeout_family();
    }

    #[test]
    fn test_idle_timeout_family_91() {
        test_idle_timeout_family();
    }

    #[tokio::test]
    async fn test_idle_timeout_family() {
        // Family table (contract 084): every adapter's stream_chat tail goes
        // through the shared with_idle_timeout wrapper — a connection that
        // accepts the request, sends headers, then stops delivering bytes
        // must end the stream with an error within the configured window on
        // all three adapters, never stall the turn forever.
        use crate::credential::Secret;
        use std::time::Duration;

        let idle = Duration::from_millis(200);
        let budget = Duration::from_secs(2);
        let request = crate::ChatRequest {
            model: "m".to_owned(),
            messages: vec![crate::ChatMessage::text("user", "hi")],
            tools: None,
            max_tokens: None,
            stream: true,
            skip_cache_write: false,
            session_id: None,
        };

        // deepseek: one connection.
        let (base, handle) = serve_hanging_headers(1);
        let deepseek = crate::deepseek::DeepSeekProvider::with_credential(
            crate::deepseek::DeepSeekConfig {
                base_url: base,
                stream_idle_timeout: idle,
                ..crate::deepseek::DeepSeekConfig::new("deepseek-v4-flash")
            },
            Secret::new("k".to_owned()),
        );
        assert_idle_ends_stream(&deepseek, &request, budget, "deepseek").await;
        handle.join().expect("deepseek server joins");

        // openai: one connection.
        let (base, handle) = serve_hanging_headers(1);
        let openai = crate::openai::OpenAIProvider::with_credential(
            crate::openai::OpenAIProviderConfig::new("gpt-5")
                .base_url(base)
                .stream_idle_timeout(idle),
            Secret::new("k".to_owned()),
        );
        assert_idle_ends_stream(&openai, &request, budget, "openai").await;
        handle.join().expect("openai server joins");

        // anthropic: the first connection is the warm-up, the second is the
        // real request; both hang after headers.
        let (base, handle) = serve_hanging_headers(2);
        let anthropic = crate::anthropic::AnthropicProvider::with_credential(
            crate::anthropic::AnthropicConfig {
                base_url: base,
                stream_idle_timeout: idle,
                ..crate::anthropic::AnthropicConfig::claude_sonnet()
            },
            Secret::new("k".to_owned()),
        );
        assert_idle_ends_stream(&anthropic, &request, budget, "anthropic").await;
        handle.join().expect("anthropic server joins");
    }

    #[test]
    fn test_idle_timeout_family_guard_216() {
        test_idle_timeout_family_guard();
    }

    #[test]
    fn test_idle_timeout_family_guard() {
        // Structural guard (contract 084). The property is that the idle
        // wrapper is applied on the ONE dispatch path every adapter goes
        // through, NOT that each adapter file mentions it.
        //
        // The previous shape scanned each adapter's production source for the
        // substring `with_idle_timeout`, which is a tautology in the worst
        // way: it passed on a COMMENT above the client builder, in all three
        // adapters, while the real application lives here in `reliability.rs`.
        // Deleting that stale comment during an unrelated refactor turned the
        // guard red with the wrapper still correctly in place.
        //
        // Two facts, both about the dispatch path:
        // 1. the wrapper is applied in `reliability.rs`;
        // 2. no adapter hands back a stream without going through it — the
        //    dispatch path is the only caller of `parse_stream`.
        let reliability = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/reliability.rs"),
        )
        .expect("reliability source");
        let production = reliability
            .split("#[cfg(test)]")
            .next()
            .unwrap_or(&reliability);
        assert!(
            production.contains("with_idle_timeout(stream, adapter.stream_idle_timeout())"),
            "the dispatch path must wrap every adapter stream in the shared              idle wrapper (contract 084)"
        );
        for (path, production) in crate::test_support::adapter_sources() {
            assert!(
                !production.contains("crate::with_idle_timeout("),
                "{} applies the idle wrapper itself; the single dispatch path                  in reliability.rs owns that, so a second site can drift",
                path.display()
            );
        }
    }

    #[test]
    fn test_stream_read_timeout_backstop_exceeds_idle_window() {
        // Structural guard (contract 216): every adapter's reqwest client
        // derives the body read-gap backstop as `request_timeout +
        // stream_idle_timeout`, so the transport backstop can never fire at
        // or before the idle wrapper. A builder reverting to a bare
        // `read_timeout(config.request_timeout)` re-opens the race where the
        // 60s transport cap and the 60s idle window fire together and the
        // idle authority (contract 091) becomes config-dependent.
        let derivation = "read_timeout(config.request_timeout + config.stream_idle_timeout)";
        let mut missing = Vec::new();
        for (path, production) in crate::test_support::adapter_sources() {
            if !production.contains(derivation) {
                missing.push(path.display().to_string());
            }
        }
        assert!(
            missing.is_empty(),
            "adapters missing the idle-exceeding read backstop: {missing:?} — read_timeout must be request_timeout + stream_idle_timeout"
        );
    }

    #[test]
    fn test_no_responses_api() {
        // The Responses API transport (the vendor `responses` endpoint) is
        // excluded from shadow (contract 004 / REQ-SHADOW-007); the scan is
        // the ONE shared implementation (review 2026-09-25 PR-4).
        crate::test_support::assert_no_responses_api();
    }

    #[test]
    fn test_all_adapters_serialize_system_90() {
        test_all_adapters_serialize_system();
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
            skip_cache_write: false,
            session_id: None,
        };
        assert!(
            crate::deepseek::DeepSeekProvider::new(crate::deepseek::DeepSeekConfig::new(
                "deepseek-v4-flash"
            ))
            .build_body(&request)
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
        let body = anthropic.build_body(
            &request,
            crate::anthropic::CacheControlOptions::default(),
            anthropic.effort(),
        );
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
            skip_cache_write: false,
            session_id: None,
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
