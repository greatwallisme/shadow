//! Minimal async HTTP client for `http` hooks (contract 013).
//!
//! Deliberately small: hooks only need fire-and-collect semantics, and using
//! `std`/`tokio` sockets keeps the crate free of a full HTTP stack. The client
//! writes a framed request (Content-Length) and reads the response framed the
//! same way, honouring `Connection: close`.

use std::fmt::Write as _;
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

/// An HTTP response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    /// HTTP status line, e.g. `200 OK`.
    pub status: String,
    /// Response body bytes (UTF-8 lossy).
    pub body: String,
}

/// Sends an HTTP request to `url` with `method`, `headers` and optional `body`.
///
/// # Errors
///
/// Returns an error when the URL is malformed, the connection fails, or the
/// response is not framed with a readable body within `timeout`.
pub async fn request(
    url: &str,
    method: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    timeout: Duration,
) -> Result<HttpResponse, String> {
    let (host, port, path) = parse_url(url)?;
    let socket = TcpStream::connect((host.as_str(), port))
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    let mut stream = tokio::io::BufReader::new(socket);

    let payload = body.unwrap_or("");
    let mut request_head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nContent-Length: {}\r\n",
        payload.len()
    );
    for (name, value) in headers {
        // The framing headers are already set from the actual request; a hook
        // config repeating them would emit duplicate/conflicting values on the
        // wire (two Content-Lengths are rejected by RFC-compliant servers).
        let managed = ["host", "content-length", "connection"]
            .iter()
            .any(|reserved| name.eq_ignore_ascii_case(reserved));
        if managed {
            continue;
        }
        let _ = write!(request_head, "{name}: {value}\r\n");
    }
    request_head.push_str("\r\n");

    let framed = tokio::time::timeout(timeout, async {
        stream
            .write_all(request_head.as_bytes())
            .await
            .map_err(|e| format!("{url}: write failed: {e}"))?;
        stream
            .write_all(payload.as_bytes())
            .await
            .map_err(|e| format!("{url}: write failed: {e}"))?;
        stream
            .flush()
            .await
            .map_err(|e| format!("{url}: flush failed: {e}"))?;
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .await
            .map_err(|e| format!("{url}: read failed: {e}"))?;
        Ok::<_, String>(raw)
    })
    .await
    .map_err(|elapsed| format!("{url}: request timed out: {elapsed:?}"))??;

    let text = String::from_utf8_lossy(&framed);
    let (head, body_part) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("{url}: malformed HTTP response"))?;
    let status = head.lines().next().unwrap_or("0 Unknown").to_owned();
    Ok(HttpResponse {
        status,
        body: body_part.to_owned(),
    })
}

/// Parses `http://host[:port]/path` into connect parts, including bracketed
/// IPv6 literals. TLS is not attempted (hook endpoints are plaintext in v1).
fn parse_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("{url}: only http:// URLs are supported"))?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_owned()),
    };
    // A bracketed IPv6 literal: `[::1]:8080` or a bare `[::1]`.
    if let Some(bracketed) = authority.strip_prefix('[') {
        if let Some((host, port)) = bracketed.split_once("]:") {
            return Ok((host.to_owned(), parse_port(port, url)?, path));
        }
        if let Some(host) = bracketed.strip_suffix(']') {
            return Ok((host.to_owned(), 80, path));
        }
        return Err(format!("{url}: malformed host `{authority}`"));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(parse_port(port, url)?)),
        None => (authority, None),
    };
    Ok((host.to_owned(), port.unwrap_or(80), path))
}

/// Parses a port, surfacing a clear error instead of silently keeping the
/// malformed authority as the hostname.
fn parse_port(port: &str, url: &str) -> Result<u16, String> {
    port.parse::<u16>()
        .map_err(|error| format!("{url}: invalid port `{port}` ({error})"))
}
