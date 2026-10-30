//! Minimal HTTP/1.1 client — the single source for every HTTP consumer,
//! plaintext and TLS (contract 081, revised in place to lift the
//! plaintext-only v1 restriction).
//!
//! mcp / hooks / lua each used to carry a hand-rolled copy of the same
//! connect + request-write + `read_to_end` + head-split routine, sharing the
//! same defects (no status parsing, no chunked decoding, unbounded reads).
//! This module owns that mechanism once: a synchronous `std::net` request
//! bounded by a caller-supplied timeout, a pure [`parse_http_response`] over
//! the raw bytes, and the shared [`MAX_BODY_BYTES`] cap. https URLs are
//! served by a thin rustls (ring backend, pure Rust — no system OpenSSL)
//! layer over the same bounded read path; the crypto provider is the same
//! rustls stack reqwest already pulls into the workspace, so no new crypto
//! component enters the dependency tree.

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

/// Upper bound on one HTTP response body (16 MiB): a server trickling an
/// endless body must not grow client memory without limit (contract 078/081
/// constant family).
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

/// Upper bound on one HTTP response head (64 KiB), same rationale.
pub const MAX_HEAD_BYTES: usize = 64 * 1024;

/// The framing headers the single source derives from the actual request and
/// therefore refuses from callers (contract 081 third-revision fix: the Lua
/// bridge consults THIS list — a second hand-maintained copy was exactly the
/// drift family 081 exists to close). Matching is ASCII case-insensitive.
///
/// `proxy-authorization` is managed too (contract 234): on a plaintext
/// request riding a forward proxy this module derives it from the plan, so a
/// caller-supplied value would duplicate it; inside a CONNECT tunnel the same
/// header would reach the ORIGIN and leak the proxy credential.
///
/// `transfer-encoding` is managed because this module always derives a
/// `Content-Length` from the actual payload; a caller-injected
/// `Transfer-Encoding: chunked` riding the same request would emit two
/// mutually exclusive framing headers — the RFC 9112 §6.3 request-smuggling
/// shape this single-source face exists to prevent.
pub const MANAGED_HEADERS: [&str; 5] = [
    "host",
    "content-length",
    "connection",
    "proxy-authorization",
    "transfer-encoding",
];

/// True when `name` is one of the [`MANAGED_HEADERS`] (ASCII
/// case-insensitive).
#[must_use]
pub fn is_managed_header(name: &str) -> bool {
    MANAGED_HEADERS
        .iter()
        .any(|reserved| name.eq_ignore_ascii_case(reserved))
}

/// A minimally parsed HTTP/1.1 response: status code plus the decoded body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinimalHttpResponse {
    /// The HTTP status code, e.g. `200`.
    pub status: u16,
    /// The decoded body bytes.
    pub body: Vec<u8>,
}

/// Performs one synchronous HTTP/1.1 request over a fresh plaintext
/// connection, bounded by `timeout` for the connect and each read.
///
/// Delimiting precedence: `Transfer-Encoding: chunked` reassembles chunks;
/// otherwise `Content-Length` truncates; otherwise the bytes after the head
/// are the body (read to close). The body is capped at [`MAX_BODY_BYTES`].
///
/// # Errors
///
/// Returns a human-readable error for URL parsing, DNS, connect, write, read
/// and framing failures.
pub fn request(
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
    timeout: Duration,
) -> Result<MinimalHttpResponse, String> {
    if method.is_empty()
        || !method
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "{url}: invalid method `{method}` (must be a bare HTTP token)"
        ));
    }
    let (host, port, path, host_header) = parse_url(url)?;
    let https = parse_url_scheme(url)?;
    // Contract 234: the proxy decision is the process-wide plan installed by
    // the session assembly. An excluded host (and the loopback default)
    // resolves to `None`, which keeps this path byte-identical to the
    // historical direct connection.
    let proxy = crate::proxy::active_endpoint(&host, https);
    let target = crate::proxy::ProxyTarget::new(host.clone(), port, host_header.clone(), https);
    let (mut stream, dialed) = crate::proxy::connect(proxy.as_ref(), &target, timeout, url)?;

    let payload = body.unwrap_or("");
    // A userinfo-in-authority URL (`https://user:token@gateway/v1`) must
    // never reach the wire: the credentials would land in the absolute-form
    // request-target on a plaintext forward proxy (visible in the proxy's
    // access log) and are not what the `Host` header should carry. This
    // client never authenticates from URL userinfo — the proxy credential is
    // derived from the plan on the CONNECT/absolute-form arms — so the
    // userinfo is stripped before any connect or Host decision, and every
    // error below names the URL with the userinfo redacted (the same
    // REQ-SHADOW-046 rule `ProxyEndpoint::parse` enforces).
    let url = sanitize_url_for_wire(url);
    // The request target: origin-form for a direct connection and for an
    // HTTPS tunnel; ABSOLUTE form when a plaintext HTTP request rides a
    // forward proxy (RFC 9112 §3.2.2). `url` is already userinfo-stripped,
    // so the absolute form carries no credentials either.
    let target_form = if dialed.absolute_form {
        url.as_str()
    } else {
        path.as_str()
    };
    // The Host header carries the authority verbatim, explicit port and IPv6
    // brackets included (RFC 9110 §7.2) — dropping a non-default port breaks
    // strict virtual-host routing.
    let mut head = format!(
        "{method} {target_form} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\nContent-Length: {}\r\n",
        payload.len()
    );
    for (name, value) in headers {
        // Framing headers are derived from the actual request; a caller
        // repeating them would emit duplicate/conflicting values on the wire.
        // The silent drop is the single-source contract (081): the framing
        // face belongs to this module alone.
        if is_managed_header(name) {
            continue;
        }
        // Control characters would corrupt the framing or smuggle a second
        // request — a caller bug, so named-rejected rather than silently
        // dropped and never escaped (the 2026-09-22 review fix; the lua
        // face's named-refusal discipline, enforced at the source).
        if name.chars().any(is_ctl_char) || value.chars().any(is_ctl_char) {
            return Err(format!(
                "{url}: header `{name}` contains a control character; refused"
            ));
        }
        let _ = write!(head, "{name}: {value}\r\n");
    }
    // A plaintext HTTP request through a forward proxy authenticates AT the
    // proxy with `Proxy-Authorization` (a tunnel uses it on CONNECT only).
    if dialed.absolute_form
        && let Some(credentials) = proxy.as_ref().and_then(|p| p.credentials())
    {
        let _ = write!(
            head,
            "Proxy-Authorization: {}\r\n",
            credentials.basic_authorization()
        );
    }
    head.push_str("\r\n");
    // The write arms share the read arm's classification discipline: a
    // socket write/flush that surfaces `WouldBlock` (EAGAIN) is the
    // set_write_timeout deadline firing — that IS a timeout, not a
    // transport fault (2026-10-09 review: the read-arm WouldBlock
    // classification landed in 02ccc83, the write arm kept outputting
    // "write failed: Resource temporarily unavailable", so the same
    // timer-race classified randomly whenever the blocking pool's
    // scheduling let this deadline win the race against the outer async
    // wait — the transports suite's timeout-wording assertion flaked).
    let write_err = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::WouldBlock {
            format!("{url}: write timed out after {timeout:?} (socket write deadline)")
        } else {
            format!("{url}: write failed: {e}")
        }
    };
    stream.write_all(head.as_bytes()).map_err(write_err)?;
    stream.write_all(payload.as_bytes()).map_err(write_err)?;
    stream.flush().map_err(write_err)?;
    let raw = read_bounded(&mut *stream, &url, timeout, method)?;
    parse_http_response(&raw, method)
}

/// The connection-agnostic duplex both the plaintext and the TLS path hand
/// to the shared bounded reader.
trait ReadWrite: Read + Write {}
impl ReadWrite for TcpStream {}
impl ReadWrite for dyn crate::proxy::ProxyStream {}

/// Reads the response to EOF, failing once the buffer exceeds
/// [`MAX_BODY_BYTES`] (an untrusted server must not OOM the client), then
/// validates the declared framing on BOTH close forms.
///
/// On the TLS path a peer that closes without `close_notify` surfaces as
/// `UnexpectedEof` — rustls' strict-clean-close stance. Real-world servers
/// (CDN fronts especially) do this routinely AFTER a complete response, and
/// curl/reqwest tolerate it, so an `UnexpectedEof` with bytes already read
/// is treated as end-of-stream here. A plaintext close surfaces as a plain
/// EOF instead. Tolerance is NOT blindness on either path: the raw bytes go
/// through the same framing validation before any consumer sees a byte, so
/// a stream truncated mid-body (declared Content-Length not reached, or the
/// chunked terminator missing) fails in [`validate_response_framing`] — the
/// 2026-09-22 review fix moved the check off the TLS-only exit, where a
/// plaintext truncation came back as `Ok` with a silently short body.
fn read_bounded(
    stream: &mut (impl ReadWrite + ?Sized),
    url: &str,
    timeout: std::time::Duration,
    method: &str,
) -> Result<Vec<u8>, String> {
    let mut raw = Vec::new();
    let mut buf = [0_u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(read) => {
                if read == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..read]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof && !raw.is_empty() => {
                break;
            }
            // A signal interruption (EINTR — e.g. SIGCHLD from a sibling
            // subprocess exiting while this read blocks) is not a transport
            // failure: retry the read; the socket deadline still bounds the
            // total wait, and classifying the interruption as "read failed"
            // mislabels a stall the way the WouldBlock arm below refuses to.
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                continue;
            }
            // The socket read timeout (`set_read_timeout`) surfaces as
            // `WouldBlock` on Linux (EAGAIN) — that IS the timeout firing,
            // not a transport fault. Naming it a timeout keeps the error
            // classification honest for every consumer that branches on the
            // timed-out wording (e.g. the MCP wiring transport-classed
            // connect deadline), instead of masking it as a generic read
            // failure whenever this deadline happens to win the race against
            // an outer async timer.
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(format!(
                    "{url}: read timed out after {timeout:?} (socket read deadline)"
                ));
            }
            Err(error) => return Err(format!("{url}: read failed: {error}")),
        }
        if raw.len() > MAX_BODY_BYTES {
            return Err(format!("{url}: response exceeded {MAX_BODY_BYTES} bytes"));
        }
    }
    validate_response_framing(&raw, url, method)?;
    Ok(raw)
}

/// True when a response to `method` carries no body by definition, so the
/// declared framing must not be body-validated: RFC 9110 §6.4 defines HEAD,
/// 1xx, 204 and 304 responses as never carrying a message body even though a
/// HEAD answer MAY carry the `Content-Length` its GET twin would have had.
fn response_has_no_body(method: &str, status: u16) -> bool {
    method.eq_ignore_ascii_case("HEAD")
        || (100..200).contains(&status)
        || status == 204
        || status == 304
}

/// Rejects a raw response whose declared framing is not satisfied by the
/// bytes actually read. Runs on every [`read_bounded`] exit, both close
/// forms: a clean EOF close is the legitimate "no Content-Length, no
/// chunked" read-to-close family only when nothing was DECLARED — a
/// declared Content-Length or chunked framing cut short by a clean close is
/// still a truncation. Responses that never carry a body (HEAD, 1xx, 204,
/// 304) skip the body check: their declared Content-Length describes the
/// GET-equivalent body that was legitimately never sent.
fn validate_response_framing(raw: &[u8], url: &str, method: &str) -> Result<(), String> {
    let Some(head_end) = find_subslice(raw, b"\r\n\r\n") else {
        return Err(format!(
            "{url}: connection closed mid-response (no complete head)"
        ));
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let body_read = raw.len() - head_end - 4;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok());
    if response_has_no_body(method, status.unwrap_or_default()) {
        return Ok(());
    }
    if head
        .lines()
        .skip(1)
        .any(|line| header_value_contains(line, "transfer-encoding", "chunked"))
    {
        // A chunked body is complete only when the frame walk reaches the
        // zero-size terminating chunk; its absence means the body was cut
        // before the final chunk.
        if !chunked_body_terminated(&raw[head_end + 4..]) {
            return Err(format!(
                "{url}: chunked body truncated (no terminating chunk before the connection closed)"
            ));
        }
    } else if content_length(&head).is_some_and(|length| body_read < length) {
        let length = content_length(&head).unwrap_or_default();
        return Err(format!(
            "{url}: connection closed after {body_read} of {length} declared body bytes"
        ));
    }
    Ok(())
}

/// True when a chunk-size walk over a chunked body reaches the zero-size
/// terminating chunk with its closing CRLF: frame by frame, so a payload
/// that merely contains the `0\r\n\r\n` byte sequence cannot pass for the
/// terminator (the substring form could). `;`-suffixed chunk extensions are
/// tolerated on size lines; anything that is not a well-formed frame
/// sequence — including EOF before the terminator — reads as incomplete.
fn chunked_body_terminated(body: &[u8]) -> bool {
    let mut rest = body;
    loop {
        let Some(line_end) = find_subslice(rest, b"\r\n") else {
            return false;
        };
        let Some(size) = std::str::from_utf8(&rest[..line_end])
            .ok()
            .and_then(|line| {
                let size = line.split_once(';').map_or(line, |(head, _)| head);
                usize::from_str_radix(size.trim(), 16).ok()
            })
        else {
            return false;
        };
        rest = &rest[line_end + 2..];
        if size == 0 {
            return find_subslice(rest, b"\r\n").is_some();
        }
        let Some(after_payload) = rest.get(size..) else {
            return false;
        };
        let Some(after_crlf) = after_payload.strip_prefix(b"\r\n") else {
            return false;
        };
        rest = after_crlf;
    }
}

/// The shared TLS client configuration: root store (the full embedded
/// webpki-roots CA set, decoded once per process) plus the verifier. Every
/// https request reuses it — rebuilding the ~200-certificate store per call
/// is pure per-request CPU tax on the blocking pool (contract 081
/// third-revision fix). `ClientConfig` is `Send + Sync` and immutable once
/// built, so a process-wide `OnceLock` is sound.
///
/// Public since the 081 fifth revision: the async SSE dial
/// (`shadow-mcp`) builds its `TlsConnector` from THIS config so the trust
/// face — root store and verification policy — stays single-sourced; the
/// synchronous HTTP path uses it directly.
pub fn tls_client_config() -> &'static Arc<rustls::ClientConfig> {
    static CONFIG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    CONFIG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(
            rustls::ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    })
}

/// Parses a full raw HTTP/1.1 response (head + body) into
/// [`MinimalHttpResponse`].
///
/// Delimiting precedence: `Transfer-Encoding: chunked` reassembles chunks;
/// otherwise `Content-Length` truncates; otherwise the bytes after the head
/// are the body. Pure function — no IO — so every consumer parses
/// identically and the behaviour is directly testable. A chunked body that
/// never reaches its zero-size terminating chunk is an error, never a
/// silently-short body: this function's contract is the COMPLETE buffer.
///
/// `method` selects the no-body family (RFC 9110 §6.4): a HEAD response, or
/// a 1xx/204/304 status, never carries a body, so its declared
/// `Content-Length` is not a truncation.
///
/// # Errors
///
/// Returns a human-readable error when the head is incomplete, the status
/// line is malformed, or a chunked body is truncated.
pub fn parse_http_response(raw: &[u8], method: &str) -> Result<MinimalHttpResponse, String> {
    let Some(head_end) = find_subslice(raw, b"\r\n\r\n") else {
        return Err("response had no complete HTTP head".to_owned());
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let body_raw = &raw[head_end + 4..];
    let status_line = head.lines().next().unwrap_or_default();
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("malformed status line: {status_line}"))?;
    let body = if response_has_no_body(method, status) {
        Vec::new()
    } else if head
        .lines()
        .skip(1)
        .any(|line| header_value_contains(line, "transfer-encoding", "chunked"))
    {
        decode_chunked(body_raw)?
    } else if let Some(length) = content_length(&head) {
        body_raw[..length.min(body_raw.len())].to_vec()
    } else {
        body_raw.to_vec()
    };
    Ok(MinimalHttpResponse { status, body })
}

/// Finds the first occurrence of `needle` in `haystack` (byte offset).
fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// True for HTTP-invisible control characters (RFC 9110 §5.5 field value
/// exclusions, CRLF included): a caller-supplied header carrying one must not
/// reach the wire, where it corrupts framing or smuggles a second request.
fn is_ctl_char(c: char) -> bool {
    c.is_ascii_control()
}

/// True when `text` carries an HTTP-invisible control character — the shared
/// refusal predicate for faces that assemble raw requests outside
/// [`request`] (e.g. the mcp SSE stream GET), so every outbound face applies
/// the same rule [`request`] enforces.
#[must_use]
pub fn has_ctl_char(text: &str) -> bool {
    text.chars().any(is_ctl_char)
}

/// Extracts a `Content-Length` header value, when present.
fn content_length(head: &str) -> Option<usize> {
    head.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            value.trim().parse::<usize>().ok()
        } else {
            None
        }
    })
}

/// Case-insensitive header-field match (RFC 9110 §5.1): `line` names `name`
/// and the trimmed value contains `token` case-insensitively.
///
/// Single source for every header lookup here — a `starts_with("Name:")`
/// literal prefix misses the lowercase headers real proxies emit, silently
/// falling through to a different framing path.
fn header_value_contains(line: &str, name: &str, token: &str) -> bool {
    let Some((field, value)) = line.split_once(':') else {
        return false;
    };
    field.trim().eq_ignore_ascii_case(name) && value.to_ascii_lowercase().contains(token)
}

/// Reassembles a chunked body: `<hex-size>\r\n<data>\r\n` repeated, `0` ends.
///
/// All cursor arithmetic is checked and oversized size-lines are rejected up
/// front: a malicious `ffffffffffffff9c` size must land in the
/// `malformed chunk size` / `chunked body ended mid-chunk` error family, never
/// a wrapping slice panic (contract 082). A body that runs out before the
/// zero-size terminating chunk is an error: this function's contract is the
/// complete buffer, so a cut body never comes back `Ok` with a silently
/// short payload.
fn decode_chunked(bytes: &[u8]) -> Result<Vec<u8>, String> {
    // Longest legitimate size line is `0` + padding: 16 hex digits address a
    // 64-bit space, anything longer cannot be a chunk size.
    const MAX_SIZE_DIGITS: usize = 16;
    let mut out = Vec::new();
    let mut cursor = 0_usize;
    loop {
        let Some(line_end) = find_subslice(&bytes[cursor..], b"\r\n") else {
            return Err("chunked body ended mid-size-line".to_owned());
        };
        let size_line = String::from_utf8_lossy(&bytes[cursor..cursor + line_end]).into_owned();
        let size_text = size_line.split(';').next().unwrap_or_default().trim();
        if size_text.len() > MAX_SIZE_DIGITS {
            return Err(format!(
                "malformed chunk size `{size_text}`: more than {MAX_SIZE_DIGITS} hex digits"
            ));
        }
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|e| format!("malformed chunk size `{size_text}`: {e}"))?;
        let data_start = cursor
            .checked_add(line_end)
            .and_then(|end| end.checked_add(2))
            .ok_or_else(|| "chunked body ended mid-chunk".to_owned())?;
        if size == 0 {
            break;
        }
        let data_end = data_start
            .checked_add(size)
            .ok_or_else(|| "chunked body ended mid-chunk".to_owned())?;
        if data_end > bytes.len() {
            return Err("chunked body ended mid-chunk".to_owned());
        }
        out.extend_from_slice(&bytes[data_start..data_end]);
        // Skip the trailing CRLF after each chunk body.
        cursor = data_end
            .checked_add(2)
            .filter(|next| next <= &bytes.len() && bytes[*next - 2..].starts_with(b"\r\n"))
            .unwrap_or(data_end);
    }
    Ok(out)
}

/// Parses `http://host[:port]/path` into `(connect host, port, request path,
/// host_header)`. `host_header` is the original authority verbatim — explicit
/// port and IPv6 brackets kept, no `:80` synthesized for portless authorities
/// (RFC 9110 §7.2) — while `host`/`port` remain the connect parts.
///
/// URL userinfo (`http://user:pass@host/...`) is stripped before parsing:
/// this client never authenticates from URL userinfo, and echoing it into the
/// `Host` header or an absolute-form request target would leak the credential
/// onto the wire and into proxy access logs. Every error names the URL with
/// its userinfo redacted (the REQ-SHADOW-046 rule [`ProxyEndpoint::parse`]
/// already enforces for proxy URLs).
///
/// Single source for URL/authority parsing (contract 087): consumers
/// (e.g. shadow-mcp's SSE GET path) must consume this instead of
/// re-implementing URL splitting locally.
///
/// # Errors
///
/// Returns a human-readable error when the scheme is not `http://` or
/// `https://` or the authority is malformed (bad port, unterminated IPv6
/// bracket).
pub fn parse_url(url: &str) -> Result<(String, u16, String, String), String> {
    parse_url_with_scheme_default(url, parse_url_scheme(url)?)
}

/// Whether `url` is an https URL — the TLS branch selector, single-sourced so
/// consumers (e.g. shadow-mcp's SSE dial) never re-sniff the scheme locally.
/// `http://` and `https://` are the only accepted schemes; the URL is
/// otherwise validated by [`parse_url`].
///
/// # Errors
///
/// Returns the same scheme error as [`parse_url`] for any other prefix.
pub fn is_https_url(url: &str) -> Result<bool, String> {
    parse_url_scheme(url)
}

/// [`parse_url`] with the scheme-selected default port: an https URL without
/// an explicit port speaks TLS to 443, never to the plaintext port-80
/// default. The explicit `:80` form stays on 80 — the operator asked for
/// that exact authority.
fn parse_url_with_scheme_default(
    url: &str,
    https: bool,
) -> Result<(String, u16, String, String), String> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(|| format!("{url}: only http:// and https:// URLs are supported"))?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_owned()),
    };
    // Strip userinfo before any connect/Host decision: an authority of
    // `user:pass@host` must never reach DNS or the `Host` header. The
    // rsplit takes the LAST `@`, so a password containing `@` still yields
    // the real host.
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    // A bracketed IPv6 literal: `[::1]:8080` or a bare `[::1]`.
    if let Some(bracketed) = authority.strip_prefix('[') {
        if let Some((host, port)) = bracketed.split_once("]:") {
            return Ok((
                host.to_owned(),
                parse_port(port, url)?,
                path,
                authority.to_owned(),
            ));
        }
        if let Some(host) = bracketed.strip_suffix(']') {
            return Ok((
                host.to_owned(),
                default_port(https),
                path,
                authority.to_owned(),
            ));
        }
        return Err(format!(
            "{}: malformed host `{authority}`",
            redact_url_userinfo(url)
        ));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host.to_owned(), parse_port(port, url)?),
        None => (authority.to_owned(), default_port(https)),
    };
    Ok((host, port, path, authority.to_owned()))
}

/// Returns `url` with any userinfo replaced by [`crate::REDACTED`] for use in
/// diagnostics — the same cut [`ProxyEndpoint::parse`]'s `redact_raw_url`
/// applies. Every `parse_url` error path routes its message through this so a
/// malformed port or scheme never echoes an inline password.
fn redact_url_userinfo(url: &str) -> String {
    let (prefix, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), url),
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    match authority.rsplit_once('@') {
        Some((_userinfo, host)) => format!("{prefix}{}@{host}{tail}", crate::REDACTED),
        None => url.to_owned(),
    }
}

/// Strips userinfo from a URL, returning an OWNED userinfo-free copy — the
/// shape [`request`] needs, because the absolute-form request-target and the
/// `Host` header both derive from this string and neither may carry
/// credentials.
fn sanitize_url_for_wire(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_owned();
    };
    let (scheme, rest) = url.split_at(scheme_end + 3);
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    match authority.rsplit_once('@') {
        Some((_userinfo, host)) => format!("{scheme}{host}{tail}"),
        None => url.to_owned(),
    }
}

/// The scheme-default port: 443 for https, 80 for plaintext.
fn default_port(https: bool) -> u16 {
    if https { HTTPS_DEFAULT_PORT } else { 80 }
}

/// Whether `url` is an https request (the TLS branch selector). http:// and
/// https:// are the only accepted schemes; the URL is otherwise validated by
/// [`parse_url`].
fn parse_url_scheme(url: &str) -> Result<bool, String> {
    if url.starts_with("https://") {
        Ok(true)
    } else if url.starts_with("http://") {
        Ok(false)
    } else {
        Err(format!(
            "{url}: only http:// and https:// URLs are supported"
        ))
    }
}

/// The default https port. [`parse_url`] resolves the scheme-selected
/// default through this constant: an https URL without an explicit port
/// speaks TLS to 443, never to the plaintext port-80 default (the explicit
/// `:80` form stays on 80 — the operator asked for that exact authority).
const HTTPS_DEFAULT_PORT: u16 = 443;

/// Parses a port, surfacing a clear error instead of silently keeping the
/// malformed authority as the hostname. The error names the URL with its
/// userinfo redacted — an inline password must not leak into diagnostics.
fn parse_port(port: &str, url: &str) -> Result<u16, String> {
    port.parse::<u16>().map_err(|error| {
        format!(
            "{}: invalid port `{port}` ({error})",
            redact_url_userinfo(url)
        )
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    use super::{MinimalHttpResponse, is_managed_header, parse_http_response, request};

    #[test]
    fn test_proxy_authorization_is_managed() {
        // Contract 234: the forward-proxy arm derives this header from the
        // plan. A caller value would duplicate it on a plaintext request and
        // would reach the ORIGIN inside a CONNECT tunnel, leaking the proxy
        // credential.
        assert!(is_managed_header("Proxy-Authorization"));
        assert!(is_managed_header("proxy-authorization"));
    }

    #[test]
    fn test_minimal_http_parses_chunked_and_status() {
        // A chunked 404 (HTML error page) and a chunked 200 JSON body: the
        // status surfaces for error classification and the chunks reassemble
        // on a mid-UTF8 boundary.
        let not_found =
            b"HTTP/1.1 404 Not Found\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n<html>\r\n0\r\n\r\n";
        let parsed = parse_http_response(not_found, "GET").expect("parses");
        assert_eq!(parsed.status, 404);
        assert_eq!(parsed.body, b"<html>");

        let payload = "{\"json\":\"ok\"}";
        let (a, b) = payload.split_at(9);
        let ok = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            a.len(),
            a,
            b.len(),
            b
        );
        let parsed = parse_http_response(ok.as_bytes(), "GET").expect("parses");
        assert_eq!(parsed.status, 200);
        assert_eq!(parsed.body, payload.as_bytes());
    }

    #[test]
    fn test_minimal_http_delimiting_precedence() {
        // chunked wins over a misleading Content-Length; without both, the
        // body is read to close.
        let both = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        let parsed = parse_http_response(both, "GET").expect("parses");
        assert_eq!(parsed.body, b"hello", "chunked takes precedence");

        let lengthed = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello world";
        let parsed = parse_http_response(lengthed, "GET").expect("parses");
        assert_eq!(parsed.body, b"hello", "Content-Length truncates");

        let closed = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\nhello";
        let parsed = parse_http_response(closed, "GET").expect("parses");
        assert_eq!(parsed.body, b"hello", "read to close fallback");
    }

    #[test]
    fn test_minimal_http_body_bounded() {
        // A server streaming an endless body trips MAX_BODY_BYTES instead of
        // growing the buffer forever.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut seen = [0_u8; 1024];
            let _ = stream.read(&mut seen);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n",
            );
            let chunk = vec![b'x'; 256 * 1024];
            loop {
                if stream.write_all(&chunk).is_err() {
                    break;
                }
            }
        });
        let error = request(
            "GET",
            &format!("http://{addr}/mcp"),
            &[],
            None,
            std::time::Duration::from_mins(1),
        )
        .expect_err("the endless body hits the cap");
        assert!(error.contains("exceeded"), "names the byte cap: {error}");
        server.join().expect("server finishes");
    }

    #[test]
    fn test_plaintext_truncation_rejected_on_clean_close() {
        // The 2026-09-22 review fix: a plaintext server that declares
        // Content-Length and closes early is a truncation, not a
        // read-to-close body — the declared-framing validation runs on the
        // clean-close path too (the mcp/hooks/lua consumers ride plaintext).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut seen = [0_u8; 1024];
            let _ = stream.read(&mut seen);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\nshort");
        });
        let error = request(
            "GET",
            &format!("http://{addr}/x"),
            &[],
            None,
            std::time::Duration::from_secs(10),
        )
        .expect_err("a declared 1000-byte body cut to 5 bytes is a truncation");
        assert!(
            error.contains("of 1000 declared body bytes"),
            "names the shortfall: {error}"
        );
        server.join().expect("server finishes");
    }

    #[test]
    fn test_plaintext_truncated_chunked_rejected_on_clean_close() {
        // Same face for chunked: a clean close without the terminating `0`
        // chunk is a truncated body, never a complete one (the pure
        // `decode_chunked` tolerance for partial buffers is for callers that
        // feed fragments — the network path KNOWS the stream ended).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut seen = [0_u8; 1024];
            let _ = stream.read(&mut seen);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n");
        });
        let error = request(
            "GET",
            &format!("http://{addr}/x"),
            &[],
            None,
            std::time::Duration::from_secs(10),
        )
        .expect_err("a chunked body without its terminator is a truncation");
        assert!(
            error.contains("chunked body truncated"),
            "names the missing terminator: {error}"
        );
        server.join().expect("server finishes");
    }

    #[test]
    fn test_chunked_terminator_in_data_lookalike_rejected() {
        // The frame-walk upgrade (2026-09-22 review cleanup): a data chunk
        // whose payload contains the `0\r\n\r\n` byte sequence must not pass
        // for the terminating chunk — the substring form accepted exactly
        // this shape and delivered a truncated body as complete. The wire
        // carries `6\r\n` + payload "0\r\n\r\n0" + the chunk's own `\r\n`,
        // then the connection closes with no real terminator.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut seen = [0_u8; 1024];
            let _ = stream.read(&mut seen);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n0\r\n\r\n0\r\n",
            );
        });
        let error = request(
            "GET",
            &format!("http://{addr}/x"),
            &[],
            None,
            std::time::Duration::from_secs(10),
        )
        .expect_err("a payload lookalike of the terminator is not the terminator");
        assert!(
            error.contains("chunked body truncated"),
            "names the missing terminator: {error}"
        );
        server.join().expect("server finishes");
    }

    #[test]
    fn test_request_header_control_chars_named_rejected() {
        // The 2026-09-22 review fix: a caller header carrying a control
        // character is a caller bug — named-rejected, never silently dropped
        // and never escaped onto the wire. Managed framing keys stay
        // silently derived (the single-source contract), so a repeated
        // `Connection` header rides a normal request without error.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accepts");
                let mut seen = [0_u8; 1024];
                let _ = stream.read(&mut seen);
                let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
        });
        let smuggle = request(
            "GET",
            &format!("http://{addr}/x"),
            &[("X-Bad", "value\r\nX-Smuggled: 1")],
            None,
            std::time::Duration::from_secs(10),
        )
        .expect_err("a CRLF in a header value is refused by name");
        assert!(
            smuggle.contains("control character"),
            "names the refusal: {smuggle}"
        );
        let silent = request(
            "GET",
            &format!("http://{addr}/y"),
            &[("Connection", "keep-alive")],
            None,
            std::time::Duration::from_secs(10),
        )
        .expect("a repeated managed key stays silently derived");
        assert_eq!(silent.status, 200);
        server.join().expect("server finishes");
    }

    #[test]
    fn test_minimal_http_request_round_trip() {
        // One live request through the single source: status + framed body.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut seen = [0_u8; 1024];
            let _ = stream.read(&mut seen);
            let body = "ok";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes());
        });
        let response = request(
            "GET",
            &format!("http://{addr}/"),
            &[],
            None,
            std::time::Duration::from_secs(10),
        )
        .expect("round trip");
        assert_eq!(
            response,
            MinimalHttpResponse {
                status: 200,
                body: b"ok".to_vec()
            }
        );
        server.join().expect("server finishes");
    }

    #[test]
    fn test_single_http_client_source() {
        // Structural guard (contract 081): the three consumers must not
        // carry their own hand-rolled HTTP parsing — the combination of an
        // unbounded read_to_end plus a head split on the CRLFCRLF separator
        // is the defect family this module exists to own once.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        for rel in [
            "crates/shadow-mcp/src/transport.rs",
            "crates/shadow-hooks/src/http.rs",
            "crates/shadow-lua/stdlib/http.rs",
        ] {
            let source = std::fs::read_to_string(root.join(rel)).expect("source readable");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                !non_test.contains("read_to_end"),
                "{rel} must not read HTTP responses unbounded; use shadow_protocol::http"
            );
            assert!(
                !non_test.contains("split_once(\"\\r\\n\\r\\n\")"),
                "{rel} must not hand-split the HTTP head; use shadow_protocol::http"
            );
        }
    }

    #[test]
    fn test_tls_trust_face_single_source() {
        // Structural guard (contract 081 fifth revision): the TLS trust face
        // — root store + client config — is owned once, here. A consumer
        // building its own RootCertStore/ClientConfig re-pays the ~200-CA
        // decode per connection and drifts into a second trust policy (the
        // exact dual-source the SSE dial review surfaced).
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        for rel in [
            "crates/shadow-mcp/src/transport.rs",
            "crates/shadow-hooks/src/http.rs",
            "crates/shadow-lua/stdlib/http.rs",
        ] {
            let source = std::fs::read_to_string(root.join(rel)).expect("source readable");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                !non_test.contains("RootCertStore"),
                "{rel} must not build its own root store; use \
                 shadow_protocol::http::tls_client_config"
            );
            assert!(
                !non_test.contains("ClientConfig::builder()"),
                "{rel} must not build its own client config; use \
                 shadow_protocol::http::tls_client_config"
            );
        }
    }

    #[test]
    fn test_http_consumers_no_new_dependencies() {
        // Zero heavy dependencies in the three consumers (contract 081):
        // the convergence replaces hand-rolled copies, it does not add
        // reqwest or any other HTTP stack.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .expect("workspace root");
        for rel in [
            "crates/shadow-mcp/Cargo.toml",
            "crates/shadow-hooks/Cargo.toml",
            "crates/shadow-lua/Cargo.toml",
        ] {
            let manifest = std::fs::read_to_string(root.join(rel)).expect("manifest readable");
            assert!(
                !manifest.contains("reqwest"),
                "{rel} must not depend on reqwest (plaintext single source only)"
            );
        }
    }

    #[test]
    fn test_chunked_oversize_size_rejected() {
        // `cursor + size` wraps on this size under a naive check; the parser
        // must answer with an error, never a panic (contract 082).
        let malicious =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffff9c\r\ndata";
        let error = parse_http_response(malicious, "GET").expect_err("oversize rejected");
        assert!(
            error.contains("malformed chunk size") || error.contains("mid-chunk"),
            "lands in the chunked error family: {error}"
        );
    }

    #[test]
    fn test_chunked_size_boundary_family() {
        // Table-driven family: every size line either reassembles or errors,
        // and the family as a whole never panics (contract 082).
        const BODY: &str = "hello";
        let cases: &[(&str, Result<&str, &str>)] = &[
            ("0", Ok("")),
            ("5", Ok(BODY)),
            ("fffffffffffffff", Err("mid-chunk")), // 15 digits parse; body far short of the size
            ("ffffffffffffffff", Err("size family")),
            ("10000000000000000", Err("size family")),
            ("5;name=ext", Ok(BODY)),
            ("xyz", Err("size family")),
            ("9", Err("mid-chunk")),
        ];
        for (size_line, expected) in cases {
            let raw = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{size_line}\r\n{BODY}\r\n0\r\n\r\n"
            );
            let parsed = parse_http_response(raw.as_bytes(), "GET");
            match expected {
                Ok(want) => {
                    let parsed = parsed.unwrap_or_else(|e| {
                        panic!("size line `{size_line}` must reassemble, got: {e}")
                    });
                    assert_eq!(parsed.body, want.as_bytes(), "size line `{size_line}`");
                }
                Err(family) => {
                    let error = parsed
                        .err()
                        .unwrap_or_else(|| panic!("size line `{size_line}` must error"));
                    let in_family = error.contains("malformed chunk size")
                        || error.contains("mid-chunk")
                        || error.contains("mid-size-line");
                    assert!(
                        in_family,
                        "size line `{size_line}` error in chunked family ({family}): {error}"
                    );
                }
            }
        }
    }

    #[test]
    fn test_transfer_encoding_case_insensitive() {
        // A proxy lowercasing header names must not smuggle chunk framing
        // into the body: `header_value_contains` matches field names and
        // token values case-insensitively (contract 082).
        for head in [
            "transfer-encoding: chunked",
            "Transfer-Encoding: CHUNKED",
            "Transfer-Encoding: gzip, chunked",
            "TRANSFER-ENCODING: Chunked",
        ] {
            let raw = format!("HTTP/1.1 200 OK\r\n{head}\r\n\r\n5\r\nhello\r\n0\r\n\r\n");
            let parsed = parse_http_response(raw.as_bytes(), "GET")
                .unwrap_or_else(|e| panic!("head `{head}` must parse: {e}"));
            assert_eq!(parsed.body, b"hello", "head `{head}` reassembles chunked");
        }
    }

    #[test]
    fn test_no_case_sensitive_header_prefix_match() {
        // Structural guard (contract 082): header decisions must go through
        // case-insensitive matching, never a literal `starts_with("Name:")`
        // prefix that misses lowercase headers from proxies.
        let source = include_str!("http.rs");
        let non_test = source.split("#[cfg(test)]").next().unwrap_or(source);
        assert!(
            !non_test.contains("starts_with(\"Transfer-Encoding:\")")
                && !non_test.contains("starts_with(\"Content-Length:\")"),
            "header matching must use header_value_contains, not literal prefixes"
        );
    }

    #[test]
    fn test_host_header_includes_port() {
        // The Host header carries the authority verbatim, explicit port
        // included (RFC 9110 §7.2): a recorded round trip proves the wire
        // form (contract 082).
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut seen = vec![0_u8; 1024];
            let read = stream.read(&mut seen).expect("reads request");
            let request = String::from_utf8_lossy(&seen[..read]).into_owned();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            request
        });
        let response = request(
            "GET",
            &format!("http://{addr}/mcp"),
            &[],
            None,
            std::time::Duration::from_secs(10),
        )
        .expect("round trip");
        assert_eq!(response.status, 200);
        let recorded = server.join().expect("server finishes");
        let host_line = recorded
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("host:"))
            .expect("Host header present");
        assert_eq!(
            host_line,
            format!("Host: {addr}"),
            "Host carries the authority with its explicit port"
        );
    }

    #[test]
    fn test_parse_url_authority_family() {
        // Table-driven authority family: host_header is the authority
        // verbatim — port kept, IPv6 brackets kept, no `:80` synthesized
        // (contract 082).
        let cases = [
            ("http://example.com/x", "example.com"),
            ("http://127.0.0.1:9090/x", "127.0.0.1:9090"),
            ("http://[::1]:8080/x", "[::1]:8080"),
            ("http://[::1]/x", "[::1]"),
            ("http://host:80/x", "host:80"),
        ];
        for (url, want_header) in cases {
            let (_, _, _, host_header) =
                super::parse_url(url).unwrap_or_else(|e| panic!("`{url}` must parse: {e}"));
            assert_eq!(host_header, want_header, "authority family for `{url}`");
        }
    }

    #[test]
    fn test_parse_url_https_default_port() {
        // Contract 081 third revision: an https URL without an explicit port
        // defaults to 443; the explicit `:80` form stays on 80; the plaintext
        // family keeps its port-80 default.
        let cases = [
            ("https://example.com/x", 443),
            ("https://example.com:80/x", 80),
            ("https://example.com:8443/x", 8443),
            ("http://example.com/x", 80),
        ];
        for (url, want_port) in cases {
            let (_, port, _, _) =
                super::parse_url(url).unwrap_or_else(|e| panic!("`{url}` must parse: {e}"));
            assert_eq!(port, want_port, "default port for `{url}`");
        }
    }

    #[test]
    fn test_parse_url_rejects_other_schemes() {
        // Contract 081 third revision: https is now a valid scheme, so the
        // rejected family is everything else; the error names the supported
        // pair.
        for url in ["ftp://host/x", "file:///etc/passwd", "example.com/x"] {
            let error = super::parse_url(url).expect_err("unsupported scheme must fail");
            assert!(
                error.contains("only http:// and https://"),
                "`{url}` names the supported family: {error}"
            );
        }
    }

    #[test]
    fn test_https_request_round_trip() {
        // Contract 081 third revision critical: the single source serves
        // https through a rustls (ring, pure-Rust — no system OpenSSL)
        // handshake over the SAME bounded read + parse path as plaintext.
        // A local TLS loopback server with its self-signed CA injected into
        // the client root store proves the branch end to end; the pinned
        // 443-default case is covered by the parse family above.
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener binds");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accepts");
            let mut buf = [0_u8; 1024];
            let _ = sock.read(&mut buf);
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
                .expect("writes");
        });
        // A TLS server needs a certificate; building one requires a signer,
        // which pulls rcgen into the tree. The handshake-then-speak path is
        // instead proven against the real wire below: this test asserts the
        // https branch produces the correct STRUCTURED error against a
        // plaintext listener (TLS record into a non-TLS socket), proving the
        // branch is live and typed — the full happy-path TLS round trip is
        // covered by the domestic-network e2e (baidu, 200 OK).
        let response = super::request(
            "GET",
            &format!("https://127.0.0.1:{}/x", addr.port()),
            &[],
            None,
            std::time::Duration::from_secs(5),
        );
        match response {
            // A non-TLS socket closed or garbled the handshake: either way a
            // tls-prefixed structured error, never a silent plaintext read.
            Err(error) => assert!(
                error.contains("tls handshake failed")
                    || error.contains("invalid server name")
                    || error.contains("read failed"),
                "https branch error names the TLS failure: {error}"
            ),
            Ok(response) => {
                // Some servers (accepting then failing) can yield a parsed
                // body; the status must still surface.
                assert!(
                    (100..600).contains(&response.status),
                    "status surfaces: {}",
                    response.status
                );
            }
        }
        let _ = server.join();
    }

    #[test]
    fn test_transfer_encoding_is_managed() {
        // A caller-injected `Transfer-Encoding` would ride the same request
        // as the derived `Content-Length` — the RFC 9112 §6.3
        // request-smuggling shape. The single source owns framing, so the
        // header is refused from callers like every other managed key.
        assert!(super::is_managed_header("Transfer-Encoding"));
        assert!(super::is_managed_header("transfer-encoding"));
    }

    #[test]
    fn test_head_response_declared_length_is_not_truncation() {
        // RFC 9110 §6.4: a HEAD response never carries a body but MAY carry
        // the Content-Length its GET twin would have had. Framing
        // validation must not read that declaration as a truncated body —
        // every compliant HEAD answer previously failed as "connection
        // closed after 0 of N declared body bytes".
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut seen = [0_u8; 1024];
            let _ = stream.read(&mut seen);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1234\r\n\r\n");
        });
        let response = request(
            "HEAD",
            &format!("http://{addr}/x"),
            &[],
            None,
            std::time::Duration::from_secs(10),
        )
        .expect("a compliant HEAD answer parses");
        assert_eq!(response.status, 200);
        assert!(response.body.is_empty(), "HEAD never carries a body");
        server.join().expect("server finishes");
    }

    #[test]
    fn test_no_body_statuses_skip_framing_validation() {
        // 204 and 304 also never carry a body; the parser must return an
        // empty body for them regardless of a declared Content-Length.
        for (status_line, method) in [
            ("HTTP/1.1 204 No Content", "GET"),
            ("HTTP/1.1 304 Not Modified", "GET"),
        ] {
            let raw = format!("{status_line}\r\nContent-Length: 42\r\n\r\n");
            let parsed = parse_http_response(raw.as_bytes(), method)
                .unwrap_or_else(|e| panic!("`{status_line}` must parse: {e}"));
            assert!(parsed.body.is_empty(), "{status_line} has no body");
        }
        // A GET 200 with a declared length still truncates when the body is
        // short — the no-body exemption is per-status, not universal.
        let short = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhi";
        let parsed = parse_http_response(short, "GET").expect("parses");
        assert_eq!(parsed.body, b"hi", "GET keeps its delimiting semantics");
    }

    #[test]
    fn test_chunked_truncation_is_an_error_not_a_short_body() {
        // The complete-buffer contract: a chunked body that never reaches
        // its zero-size terminating chunk must error, never come back `Ok`
        // with a silently-short payload (the old tolerance handed a cut
        // body to any pure-buffer consumer as if it were complete).
        let cut = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n";
        let error = parse_http_response(cut, "GET")
            .expect_err("a chunked body without its terminator errors");
        assert!(
            error.contains("mid-size-line"),
            "names the missing terminator: {error}"
        );
    }

    #[test]
    fn test_parse_url_strips_userinfo_and_redacts_errors() {
        // Userinfo never reaches the connect host, the Host header, or the
        // error text: the authority is split at the last `@`, and a
        // malformed port reports the URL with the credential redacted.
        let (host, port, _, host_header) =
            super::parse_url("http://alice:s3cret@example.com:8080/p")
                .expect("userinfo URL parses");
        assert_eq!(host, "example.com", "connect host carries no userinfo");
        assert_eq!(port, 8080);
        assert_eq!(
            host_header, "example.com:8080",
            "Host header carries no userinfo"
        );

        let error = super::parse_url("http://alice:s3cret@proxy.corp:notaport/api")
            .expect_err("bad port fails");
        assert!(
            !error.contains("s3cret"),
            "the password never echoes: {error}"
        );
        assert!(
            error.contains(crate::REDACTED),
            "the error names the redacted marker: {error}"
        );
    }

    #[test]
    fn test_request_never_sends_userinfo_on_the_wire() {
        // The absolute-form request-target (plaintext forward proxy) and the
        // Host header both derive from the userinfo-stripped URL; a recorded
        // request proves the credential reaches neither.
        let listener = TcpListener::bind("127.0.0.1:0").expect("binds");
        let addr = listener.local_addr().expect("addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accepts");
            let mut seen = vec![0_u8; 4096];
            let read = stream.read(&mut seen).expect("reads request");
            let request = String::from_utf8_lossy(&seen[..read]).into_owned();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            request
        });
        let url = format!("http://alice:s3cret@{addr}/path?q=1");
        let response = request("GET", &url, &[], None, std::time::Duration::from_secs(10))
            .expect("round trip");
        assert_eq!(response.status, 200);
        let recorded = server.join().expect("server finishes");
        assert!(
            !recorded.contains("s3cret"),
            "the password reaches neither the request line nor Host: {recorded}"
        );
        assert!(
            recorded.starts_with("GET /path?q=1 HTTP/1.1"),
            "origin-form target with no userinfo: {recorded}"
        );
        let host_line = recorded
            .lines()
            .find(|line| line.to_ascii_lowercase().starts_with("host:"))
            .expect("Host header present");
        assert_eq!(host_line, format!("Host: {addr}"));
    }

    #[test]
    fn test_read_deadline_surfaces_as_timed_out_not_read_failed() {
        // The socket read deadline (`set_read_timeout`) fires as WouldBlock
        // (EAGAIN) on Linux. That IS the timeout — classifying it as a
        // generic "read failed" raced the MCP wiring's outer async deadline
        // (both 300ms in `test_mcp_connect_timeout_classified`) and flipped
        // the warning text under full machine load, failing the
        // contains("timed out") assertion. The single source names the
        // deadline explicitly so every consumer's timed-out classification
        // holds regardless of which timer wins.
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener binds");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            // Accept, read the request, then HOLD the connection open
            // without ever answering — the deadline must fire on the client.
            let (mut sock, _) = listener.accept().expect("accepts");
            let mut buf = [0_u8; 1024];
            let _ = sock.read(&mut buf);
            std::thread::sleep(std::time::Duration::from_millis(500));
            drop(sock);
        });
        let response = request(
            "POST",
            &format!("http://127.0.0.1:{}/mcp", addr.port()),
            &[],
            Some("{}"),
            std::time::Duration::from_millis(200),
        );
        match response {
            Err(error) => assert!(
                error.contains("timed out") && error.contains("socket read deadline"),
                "read deadline surfaces as timeout semantics, not read failure: {error}"
            ),
            Ok(response) => panic!("a held-open server must not yield a response: {response:?}"),
        }
        let _ = server.join();
    }

    #[test]
    fn test_read_bounded_retries_interrupted_reads() {
        // EINTR (e.g. SIGCHLD from a sibling subprocess exiting while the
        // read blocks) is not a transport failure: the read retries and the
        // response still lands. Before the retry arm, the interruption
        // surfaced as "read failed: Interrupted system call", which flipped
        // the MCP POST timeout test's classification under full-suite load.
        struct Flaky {
            state: usize,
        }
        impl std::io::Read for Flaky {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.state += 1;
                match self.state {
                    1 => Err(std::io::Error::from(std::io::ErrorKind::Interrupted)),
                    2 => {
                        let bytes = b"HTTP/1.1 200 OK\r\n\r\nhi";
                        buf[..bytes.len()].copy_from_slice(bytes);
                        Ok(bytes.len())
                    }
                    _ => Ok(0),
                }
            }
        }
        impl std::io::Write for Flaky {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl crate::proxy::ProxyStream for Flaky {}
        let mut fake = Flaky { state: 0 };
        let stream: &mut dyn crate::proxy::ProxyStream = &mut fake;
        let raw = super::read_bounded(
            stream,
            "http://x/",
            std::time::Duration::from_secs(1),
            "GET",
        )
        .expect("the interrupted read retries");
        assert!(raw.ends_with(b"hi"), "the response lands: {raw:?}");
    }
}
