//! Minimal HTTP client for `http` hooks (contract 013).
//!
//! The HTTP mechanism lives in the workspace single source
//! `shadow_protocol::http` (contract 081): status parsing, chunked decoding
//! and the bounded read are shared with the mcp and lua consumers. This
//! module keeps only the hooks-facing shape — the `HttpResponse` alias and a
//! timeout-bounded async wrapper around the synchronous single source.

use std::time::Duration;

/// An HTTP response: status code and decoded body, from the shared
/// `MinimalHttpResponse` shape.
pub use shadow_protocol::http::MinimalHttpResponse as HttpResponse;

/// Sends an HTTP request to `url` with `method`, `headers` and optional body.
///
/// # Errors
///
/// Returns an error when the URL is malformed, the connection fails, or the
/// response is not delivered within `timeout`.
pub async fn request(
    url: &str,
    method: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    let owned_url = url.to_owned();
    let owned_method = method.to_owned();
    let owned_headers = headers.to_vec();
    let owned_body = body.map(str::to_owned);
    // The single source is synchronous (it serves the plain-std Lua VM too);
    // run it on the blocking pool so the async runtime is not stalled, with
    // the caller's timeout enforced inside the blocking call.
    tokio::task::spawn_blocking(move || {
        let header_refs: Vec<(&str, &str)> = owned_headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        shadow_protocol::http::request(
            &owned_method,
            &owned_url,
            &header_refs,
            owned_body.as_deref(),
            timeout,
        )
    })
    .await
    .map_err(|e| format!("{url}: blocking task failed: {e}"))?
}
