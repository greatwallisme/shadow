//! Network proxy — the workspace single source (contract 234).
//!
//! Every shadow-owned outbound face resolves its proxy through this module:
//! the three provider adapters and the web tools hand [`ProxyPlan`] to
//! reqwest, while the synchronous single-source HTTP client
//! ([`crate::http`]) and the MCP SSE dial use the endpoint's wire helpers
//! directly. No consumer may parse a proxy URL or build a CONNECT/SOCKS5
//! packet on its own.
//!
//! # Selection law
//!
//! A proxy is used when (and only when) one was configured: `[proxy] url`
//! in `shadow.toml` beats the `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY`
//! environment variables. With neither, the plan is absent and every face
//! keeps its historical direct connection byte for byte. There is no
//! silent fallback: once a plan is selected, a failed proxy handshake is an
//! error naming the proxy — the request is never retried around it.
//!
//! # Credentials
//!
//! Three sources resolve into one URL shape before this module sees it:
//! inline `user:pass@`, `${VAR}` / `${VAR:-default}` expansion (the
//! protocol-level [`crate::env_expand`] single source), and a whole-string
//! `vault://` reference resolved by the config layer. Userinfo is
//! percent-decoded here. A username without a password is a configuration
//! error (never silently anonymous); an absent userinfo means no
//! authentication at all, which is the common corporate-proxy shape.

use std::fmt;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::env_expand::expand_env_vars;

/// The proxy schemes this module speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyScheme {
    /// Plaintext HTTP proxy (forward requests for `http`, CONNECT for `https`).
    Http,
    /// TLS-wrapped HTTP proxy (rare; the TLS hop terminates at the proxy).
    Https,
    /// SOCKS5 with LOCAL target-name resolution.
    Socks5,
    /// SOCKS5 with PROXY-side target-name resolution (`socks5h`).
    Socks5h,
}

impl ProxyScheme {
    /// The scheme default port (`80` / `443` / `1080` / `1080`).
    #[must_use]
    pub fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
            Self::Socks5 | Self::Socks5h => 1080,
        }
    }

    /// True when the scheme is a SOCKS5 variant.
    #[must_use]
    pub fn is_socks(self) -> bool {
        matches!(self, Self::Socks5 | Self::Socks5h)
    }

    /// The scheme text as configured.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
            Self::Socks5 => "socks5",
            Self::Socks5h => "socks5h",
        }
    }
}

/// Proxy authentication material. `Debug`/`Display` never expose the
/// password (the same discipline as `shadow_provider::Secret`).
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyCredentials {
    username: String,
    password: String,
}

impl ProxyCredentials {
    /// The username.
    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    /// The password.
    #[must_use]
    pub fn password(&self) -> &str {
        &self.password
    }

    /// The HTTP `Basic` header value (`Basic base64(user:pass)`).
    #[must_use]
    pub fn basic_authorization(&self) -> String {
        format!(
            "Basic {}",
            base64_encode(format!("{}:{}", self.username, self.password).as_bytes())
        )
    }
}

impl fmt::Debug for ProxyCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProxyCredentials(<redacted>)")
    }
}

impl fmt::Display for ProxyCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// A parsed proxy endpoint: scheme, connect host/port and optional
/// credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyEndpoint {
    scheme: ProxyScheme,
    host: String,
    port: u16,
    credentials: Option<ProxyCredentials>,
}

impl ProxyEndpoint {
    /// Parses a proxy URL.
    ///
    /// Accepted shapes: `scheme://[user[:pass]@]host[:port]`, where scheme is
    /// one of `http`, `https`, `socks5`, `socks5h`. A bare `host:port` (no
    /// scheme) is treated as `http://` — the conventional `*_PROXY`
    /// environment shape. Userinfo is percent-decoded.
    ///
    /// # Errors
    ///
    /// Returns a named error for an unsupported scheme, a missing host, an
    /// invalid port, or a username without a password (a configured
    /// username is an authentication intent, never a silent downgrade to
    /// anonymous), and for SOCKS5 credentials with an empty username or
    /// password (RFC 1929 requires both non-empty).
    pub fn parse(text: &str) -> Result<Self, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("proxy URL is empty".to_owned());
        }
        // Every diagnostic below names the URL with its userinfo redacted:
        // a malformed port must not echo the password (REQ-SHADOW-046's
        // "plaintext password appears zero times in error text").
        let redacted_url = redact_raw_url(trimmed);
        let (scheme, rest) = if let Some((scheme, rest)) = trimmed.split_once("://") {
            let scheme = match scheme.to_ascii_lowercase().as_str() {
                "http" => ProxyScheme::Http,
                "https" => ProxyScheme::Https,
                "socks5" => ProxyScheme::Socks5,
                "socks5h" => ProxyScheme::Socks5h,
                other => {
                    return Err(format!(
                        "proxy `{redacted_url}`: unsupported scheme `{other}` \
                         (supported: http, https, socks5, socks5h)"
                    ));
                }
            };
            (scheme, rest)
        } else {
            // `HTTP_PROXY=proxy.corp:8080` is the conventional shape; assume
            // the plaintext HTTP proxy scheme rather than rejecting it.
            (ProxyScheme::Http, trimmed)
        };
        // Strip a path/query if one was supplied; a proxy URL names an
        // authority, not a resource.
        let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest).trim();
        if authority.is_empty() {
            return Err(format!("proxy `{redacted_url}`: missing host"));
        }
        let (userinfo, authority) = match authority.rsplit_once('@') {
            Some((userinfo, authority)) => (Some(userinfo), authority),
            None => (None, authority),
        };
        // The emptiness check above covers the pre-userinfo text; `@` with
        // nothing after it leaves an empty authority (`http://u:p@`), which
        // must be refused HERE — otherwise the endpoint carries an empty
        // host into reqwest, whose proxy builder rejects it with a bare
        // "builder error" while the projection's `expect` panics.
        if authority.is_empty() {
            return Err(format!("proxy `{redacted_url}`: missing host"));
        }
        let credentials = match userinfo {
            None | Some("") => None,
            Some(userinfo) => {
                let (username, password) = match userinfo.split_once(':') {
                    Some((username, password)) => (username, Some(password)),
                    None => (userinfo, None),
                };
                let Some(password) = password else {
                    return Err(format!(
                        "proxy `{redacted_url}`: a username is set without a password \
                         (refusing to send an anonymous request)"
                    ));
                };
                let username = percent_decode(username);
                let password = percent_decode(password);
                if username.is_empty() && password.is_empty() {
                    None
                } else if username.is_empty() {
                    return Err(format!(
                        "proxy `{redacted_url}`: password set without a username"
                    ));
                } else if scheme.is_socks() && password.is_empty() {
                    // RFC 1929 carries a non-empty username AND password; an
                    // empty password would be written as a zero length that
                    // no compliant server accepts, so refuse at parse time.
                    return Err(format!(
                        "proxy `{redacted_url}`: socks5 credentials require a non-empty password"
                    ));
                } else if scheme.is_socks() && (username.len() > 255 || password.len() > 255) {
                    // RFC 1929 length fields are one byte. Refusing here keeps
                    // `socks5_auth_request` from truncating the length while
                    // writing the full credential (a desynchronized frame).
                    return Err(format!(
                        "proxy `{redacted_url}`: socks5 credentials exceed 255 bytes"
                    ));
                } else {
                    Some(ProxyCredentials { username, password })
                }
            }
        };
        let (host, port) = split_authority(authority, scheme, &redacted_url)?;
        Ok(Self {
            scheme,
            host,
            port,
            credentials,
        })
    }

    /// The scheme.
    #[must_use]
    pub fn scheme(&self) -> ProxyScheme {
        self.scheme
    }

    /// The proxy host (IPv6 literals carry no brackets).
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The proxy port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The credentials, when the endpoint authenticates.
    #[must_use]
    pub fn credentials(&self) -> Option<&ProxyCredentials> {
        self.credentials.as_ref()
    }

    /// The address form used in diagnostics and CONNECT authority: brackets
    /// restored for IPv6 literals, explicit port always present.
    #[must_use]
    pub fn authority(&self) -> String {
        authority_text(&self.host, self.port)
    }

    /// The always-safe rendering: scheme, redacted userinfo, authority.
    /// This is the ONLY string a log line, doctor report, or error may
    /// carry — `ProxyEndpoint`'s `Display` delegates here.
    #[must_use]
    pub fn redacted(&self) -> String {
        match &self.credentials {
            Some(_credentials) => format!(
                "{}://{}@{}",
                self.scheme.as_str(),
                crate::REDACTED,
                self.authority()
            ),
            None => format!("{}://{}", self.scheme.as_str(), self.authority()),
        }
    }

    /// Returns the URL form reqwest expects, WITH credentials embedded.
    ///
    /// This is the ONE place the cleartext userinfo is reconstructed; it
    /// must never reach a log, an error, or a config display (those use
    /// [`ProxyEndpoint::redacted`]). reqwest parses the userinfo and derives
    /// the Basic header itself.
    #[must_use]
    pub fn url_with_credentials(&self) -> String {
        match &self.credentials {
            Some(credentials) => format!(
                "{}://{}:{}@{}",
                self.scheme.as_str(),
                percent_encode_userinfo(credentials.username()),
                percent_encode_userinfo(credentials.password()),
                self.authority()
            ),
            None => format!("{}://{}", self.scheme.as_str(), self.authority()),
        }
    }

    /// The CONNECT request head for tunnelling to `target_authority`.
    #[must_use]
    pub fn connect_head(&self, target_authority: &str) -> String {
        let mut head =
            format!("CONNECT {target_authority} HTTP/1.1\r\nHost: {target_authority}\r\n");
        if let Some(credentials) = &self.credentials {
            head.push_str("Proxy-Authorization: ");
            head.push_str(&credentials.basic_authorization());
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        head
    }

    /// Validates a CONNECT response head (bytes up to and including the
    /// blank line). Only `2xx` establishes a tunnel; a `407` is named as an
    /// authentication refusal.
    ///
    /// # Errors
    ///
    /// Returns a named error for a malformed status line, a non-2xx status,
    /// or a 407 specifically.
    pub fn check_connect_response(&self, head: &[u8]) -> Result<(), String> {
        let text = String::from_utf8_lossy(head);
        let status = text
            .lines()
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| {
                format!(
                    "proxy {}: malformed CONNECT response `{}`",
                    self.redacted(),
                    text.lines().next().unwrap_or_default()
                )
            })?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        if status == 407 {
            return Err(format!(
                "proxy {}: CONNECT refused with 407 (proxy authentication required)",
                self.redacted()
            ));
        }
        Err(format!(
            "proxy {}: CONNECT refused with HTTP {status}",
            self.redacted()
        ))
    }

    /// The SOCKS5 greeting bytes (RFC 1928 §3): username/password when
    /// credentials are configured, no-auth otherwise.
    ///
    /// Credentials come FIRST on purpose: offering no-auth alongside them
    /// lets a proxy that supports both select no-auth, silently dropping the
    /// operator's credentials and any per-user policy attached to them.
    #[must_use]
    pub fn socks5_greeting(&self) -> Vec<u8> {
        if self.credentials.is_some() {
            vec![0x05, 0x01, 0x02]
        } else {
            vec![0x05, 0x01, 0x00]
        }
    }

    /// The RFC 1929 username/password sub-negotiation bytes.
    ///
    /// Length fields are one byte; [`ProxyEndpoint::parse`] refuses SOCKS5
    /// credentials longer than that, so the `try_from` cannot truncate here.
    #[must_use]
    pub fn socks5_auth_request(&self) -> Option<Vec<u8>> {
        self.credentials.as_ref().map(|credentials| {
            let mut packet =
                Vec::with_capacity(3 + credentials.username.len() + credentials.password.len());
            packet.push(0x01);
            packet.push(u8::try_from(credentials.username.len()).unwrap_or(u8::MAX));
            packet.extend_from_slice(credentials.username.as_bytes());
            packet.push(u8::try_from(credentials.password.len()).unwrap_or(u8::MAX));
            packet.extend_from_slice(credentials.password.as_bytes());
            packet
        })
    }

    /// Validates the two-byte method-selection reply.
    ///
    /// # Errors
    ///
    /// Returns a named error for a short/malformed reply, a version
    /// mismatch, `0xFF` (no acceptable method), or a method the endpoint
    /// cannot satisfy (`0x02` without credentials).
    pub fn check_socks5_method(&self, reply: &[u8]) -> Result<u8, String> {
        if reply.len() < 2 {
            return Err(format!(
                "proxy {}: short SOCKS5 method reply",
                self.redacted()
            ));
        }
        if reply[0] != 0x05 {
            return Err(format!(
                "proxy {}: unexpected SOCKS5 version {}",
                self.redacted(),
                reply[0]
            ));
        }
        match reply[1] {
            0x00 if self.credentials.is_none() => Ok(0x00),
            // The greeting offers ONLY user/pass when credentials are
            // configured, so a compliant server can never pick 0x00 here.
            // Accepting it would proceed unauthenticated — the silent
            // credential drop the greeting's shape exists to prevent.
            0x00 => Err(format!(
                "proxy {}: SOCKS5 server selected no-authentication but credentials are \
                 configured (the greeting offered only user/pass)",
                self.redacted()
            )),
            0x02 if self.credentials.is_some() => Ok(0x02),
            0x02 => Err(format!(
                "proxy {}: SOCKS5 server requires authentication but none is configured",
                self.redacted()
            )),
            0xFF => Err(format!(
                "proxy {}: SOCKS5 server accepted none of the offered methods",
                self.redacted()
            )),
            other => Err(format!(
                "proxy {}: unsupported SOCKS5 method {other:#04x}",
                self.redacted()
            )),
        }
    }

    /// Validates the RFC 1929 auth reply (`VER=1`, `STATUS=0`).
    ///
    /// # Errors
    ///
    /// Returns a named error for a short reply, a version mismatch, or a
    /// non-zero status.
    pub fn check_socks5_auth(&self, reply: &[u8]) -> Result<(), String> {
        if reply.len() < 2 {
            return Err(format!(
                "proxy {}: short SOCKS5 auth reply",
                self.redacted()
            ));
        }
        if reply[0] != 0x01 {
            return Err(format!(
                "proxy {}: unexpected SOCKS5 auth version {}",
                self.redacted(),
                reply[0]
            ));
        }
        if reply[1] != 0x00 {
            return Err(format!(
                "proxy {}: SOCKS5 authentication failed (status {})",
                self.redacted(),
                reply[1]
            ));
        }
        Ok(())
    }

    /// Builds the SOCKS5 CONNECT request. `resolved` is the locally resolved
    /// target address for `socks5://` (ignored for `socks5h://`, which sends
    /// the domain name). Exactly one of `resolved` / domain is emitted.
    ///
    /// # Errors
    ///
    /// Returns an error when a domain name exceeds the protocol's 255-byte
    /// length field.
    pub fn socks5_connect_request(
        &self,
        target_host: &str,
        target_port: u16,
        resolved: Option<IpAddr>,
    ) -> Result<Vec<u8>, String> {
        let mut packet = vec![0x05, 0x01, 0x00];
        // `socks5://` promises LOCAL resolution: falling back to a domain
        // name when resolution failed would silently leak the target name to
        // the proxy and contradict the scheme's contract.
        let send_domain = self.scheme == ProxyScheme::Socks5h;
        if send_domain {
            let host = target_host.trim_matches(['[', ']']);
            let length = u8::try_from(host.len()).map_err(|_error| {
                format!(
                    "proxy {}: SOCKS5 target name `{host}` exceeds 255 bytes",
                    self.redacted()
                )
            })?;
            packet.push(0x03);
            packet.push(length);
            packet.extend_from_slice(host.as_bytes());
        } else {
            let addr = resolved.ok_or_else(|| {
                format!(
                    "proxy {}: socks5 target `{target_host}` did not resolve locally \
                     (use socks5h:// to let the proxy resolve it)",
                    self.redacted()
                )
            })?;
            match addr {
                IpAddr::V4(addr) => {
                    packet.push(0x01);
                    packet.extend_from_slice(&addr.octets());
                }
                IpAddr::V6(addr) => {
                    packet.push(0x04);
                    packet.extend_from_slice(&addr.octets());
                }
            }
        }
        packet.extend_from_slice(&target_port.to_be_bytes());
        Ok(packet)
    }

    /// The total byte length of a SOCKS5 CONNECT reply, given its leading
    /// bytes. The fixed arms need the first four (`VER REP RSV ATYP`); the
    /// domain-name arm (`ATYP=3`) additionally needs the fifth byte, the
    /// name length. The caller therefore reads 4 bytes, then one more when
    /// `ATYP=3`, then this length.
    ///
    /// # Errors
    ///
    /// Returns an error for a short prefix or an unknown address type.
    pub fn socks5_reply_len(&self, prefix: &[u8]) -> Result<usize, String> {
        if prefix.len() < 4 {
            return Err(format!(
                "proxy {}: short SOCKS5 connect reply",
                self.redacted()
            ));
        }
        let address_len = match prefix[3] {
            0x01 => 4,
            0x04 => 16,
            0x03 => {
                let Some(length) = prefix.get(4) else {
                    return Err(format!(
                        "proxy {}: short SOCKS5 connect reply",
                        self.redacted()
                    ));
                };
                1 + usize::from(*length)
            }
            other => {
                return Err(format!(
                    "proxy {}: unsupported SOCKS5 address type {other:#04x}",
                    self.redacted()
                ));
            }
        };
        Ok(4 + address_len + 2)
    }

    /// Validates a complete SOCKS5 CONNECT reply.
    ///
    /// # Errors
    ///
    /// Returns a named error for a short reply, a version mismatch, or a
    /// non-zero reply code.
    pub fn check_socks5_connect(&self, reply: &[u8]) -> Result<(), String> {
        if reply.len() < 4 {
            return Err(format!(
                "proxy {}: short SOCKS5 connect reply",
                self.redacted()
            ));
        }
        if reply[0] != 0x05 {
            return Err(format!(
                "proxy {}: unexpected SOCKS5 version {} in connect reply",
                self.redacted(),
                reply[0]
            ));
        }
        if reply[1] != 0x00 {
            return Err(format!(
                "proxy {}: SOCKS5 connect failed (reply {:#04x})",
                self.redacted(),
                reply[1]
            ));
        }
        Ok(())
    }
}

/// Percent-encodes the userinfo characters that would otherwise change the
/// URL's structure (`@`, `:`, `/`, `?`, `#`, `%`) plus every byte outside the
/// unreserved set. Encoding non-ASCII bytes is required: the string is parsed
/// back by `url`/reqwest, which decodes UTF-8 percent escapes — emitting the
/// raw byte as a `char` would re-encode it as Latin-1 (`päss` -> `pÃ¤ss`).
fn percent_encode_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{byte:02X}"));
        }
    }
    out
}

/// Redacts the userinfo of a RAW (possibly unparsable) proxy URL for use in
/// diagnostics. Parsing may fail before an endpoint exists, but the error
/// still must not echo a password: everything between `://` and the last `@`
/// of the authority becomes [`crate::REDACTED`]. The cut applies to the
/// scheme-less shape too: `user:pass@host:port` (the conventional bare
/// `*_PROXY` form) is accepted by [`ProxyEndpoint::parse`], so its error
/// text carries the same credential and needs the same redaction.
fn redact_raw_url(text: &str) -> String {
    let (prefix, rest) = match text.split_once("://") {
        Some((scheme, rest)) => (format!("{scheme}://"), rest),
        None => (String::new(), text),
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    match authority.rsplit_once('@') {
        Some((_userinfo, host)) => {
            format!("{prefix}{}@{host}{tail}", crate::REDACTED)
        }
        None => text.to_owned(),
    }
}

impl fmt::Debug for ProxyEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

impl fmt::Display for ProxyEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.redacted())
    }
}

/// Where the selected proxy came from (the `shadow doctor` report face).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxySource {
    /// `[proxy] url` in `shadow.toml`.
    Config,
    /// `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY`.
    Env,
}

impl ProxySource {
    /// The stable lowercase label.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Env => "env",
        }
    }
}

/// The resolved proxy decision: per-scheme endpoints plus the exclusion set.
///
/// `http` and `https` targets may resolve to different endpoints only in the
/// environment-variable form (`HTTP_PROXY` vs `HTTPS_PROXY`); the config form
/// installs one endpoint for both.
#[derive(Debug, Clone)]
pub struct ProxyPlan {
    http: Option<ProxyEndpoint>,
    https: Option<ProxyEndpoint>,
    no_proxy: NoProxy,
    source: ProxySource,
}

impl ProxyPlan {
    /// Builds the plan from the config face and the environment.
    ///
    /// Precedence: a non-empty `config_url` wins outright and installs one
    /// endpoint for both schemes. Otherwise `HTTPS_PROXY` / `HTTP_PROXY` are
    /// consulted per target scheme, falling back to `ALL_PROXY`. Neither
    /// present yields `Ok(None)` — the caller stays direct.
    ///
    /// `${VAR}` expansion runs over the CONFIG value only (an environment
    /// value is already the operator's literal). A missing variable is an
    /// error, never an empty substitution.
    ///
    /// # Errors
    ///
    /// Returns a named error for a malformed URL, an unsupported scheme, a
    /// missing `${VAR}`, or a credential shape the endpoint refuses.
    pub fn build(
        config_url: Option<&str>,
        config_no_proxy: Option<&str>,
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Option<Self>, String> {
        let config_url = config_url.map(str::trim).filter(|url| !url.is_empty());
        if let Some(url) = config_url {
            let mut missing = Vec::new();
            let expanded = expand_env_vars(url, lookup, &mut missing);
            if let Some(error) = crate::env_expand::format_missing_variables(&mut missing) {
                return Err(format!("proxy.url: {error}"));
            }
            let endpoint =
                ProxyEndpoint::parse(&expanded).map_err(|error| format!("proxy.url: {error}"))?;
            let no_proxy_text = config_no_proxy
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned)
                .or_else(|| env_get_any(lookup, &["NO_PROXY", "no_proxy"]));
            return Ok(Some(Self {
                no_proxy: NoProxy::parse(no_proxy_text.as_deref()),
                http: Some(endpoint.clone()),
                https: Some(endpoint),
                source: ProxySource::Config,
            }));
        }
        let all = env_get_any(lookup, &["ALL_PROXY", "all_proxy"])
            .filter(|value| !value.trim().is_empty());
        let http = env_get_any(lookup, &["HTTP_PROXY", "http_proxy"])
            .filter(|value| !value.trim().is_empty())
            .or_else(|| all.clone());
        let https = env_get_any(lookup, &["HTTPS_PROXY", "https_proxy"])
            .filter(|value| !value.trim().is_empty())
            .or_else(|| all.clone());
        let parse = |text: &str, variable: &str| {
            ProxyEndpoint::parse(text).map_err(|error| format!("{variable}: {error}"))
        };
        let http = match http {
            Some(value) => Some(parse(&value, "HTTP_PROXY/ALL_PROXY")?),
            None => None,
        };
        let https = match https {
            Some(value) => Some(parse(&value, "HTTPS_PROXY/ALL_PROXY")?),
            None => None,
        };
        if http.is_none() && https.is_none() {
            return Ok(None);
        }
        let no_proxy_text = config_no_proxy
            .filter(|text| !text.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| env_get_any(lookup, &["NO_PROXY", "no_proxy"]));
        Ok(Some(Self {
            no_proxy: NoProxy::parse(no_proxy_text.as_deref()),
            http,
            https,
            source: ProxySource::Env,
        }))
    }

    /// The endpoint for a target scheme, when one applies.
    #[must_use]
    pub fn endpoint_for(&self, https_target: bool) -> Option<&ProxyEndpoint> {
        if https_target {
            self.https.as_ref()
        } else {
            self.http.as_ref()
        }
    }

    /// The endpoint to use for `host`, or `None` when the target is excluded
    /// (or no endpoint exists for its scheme).
    #[must_use]
    pub fn endpoint_for_target(&self, host: &str, https_target: bool) -> Option<&ProxyEndpoint> {
        if self.no_proxy.matches(host) {
            return None;
        }
        self.endpoint_for(https_target)
    }

    /// The source the plan was resolved from.
    #[must_use]
    pub fn source(&self) -> ProxySource {
        self.source
    }

    /// The `no_proxy` text reqwest should receive: the configured entries
    /// plus the built-in loopback family (reqwest does not add it on its own).
    #[must_use]
    pub fn reqwest_no_proxy(&self) -> String {
        let mut entries = vec![
            "localhost".to_owned(),
            "127.0.0.0/8".to_owned(),
            "::1".to_owned(),
        ];
        entries.extend(self.no_proxy.render_entries());
        entries.join(",")
    }

    /// The doctor-facing description: source plus a redacted endpoint. When
    /// both schemes resolve to the same endpoint, one entry is printed.
    #[must_use]
    pub fn report_line(&self) -> String {
        let describe = |endpoint: Option<&ProxyEndpoint>| {
            endpoint.map_or_else(|| "direct".to_owned(), ProxyEndpoint::redacted)
        };
        match (&self.http, &self.https) {
            (Some(http), Some(https)) if http == https => {
                format!(
                    "proxy: {} (source: {})",
                    http.redacted(),
                    self.source.as_str()
                )
            }
            (http, https) => format!(
                "proxy: http={} https={} (source: {})",
                describe(http.as_ref()),
                describe(https.as_ref()),
                self.source.as_str()
            ),
        }
    }

    /// The exclusion set (test-visible introspection).
    #[must_use]
    pub fn no_proxy(&self) -> &NoProxy {
        &self.no_proxy
    }
}

/// The `no_proxy` exclusion matcher. Loopback targets (`localhost`,
/// `127.0.0.0/8`, `::1`) are ALWAYS excluded — a local gateway or mock must
/// not be routed through a corporate proxy by default (user decision
/// 2026-10-18). Explicit entries only ever ADD exclusions.
#[derive(Debug, Clone, Default)]
pub struct NoProxy {
    rules: Vec<NoProxyRule>,
}

#[derive(Debug, Clone)]
enum NoProxyRule {
    /// `*` — every host is excluded.
    All,
    /// A domain with subdomain matching (`.corp` / `corp`).
    Domain(String),
    Ip(IpAddr),
    V4Net {
        base: u32,
        bits: u8,
    },
    V6Net {
        base: u128,
        bits: u8,
    },
}

impl NoProxy {
    /// Parses a comma-separated `no_proxy` value. Empty/`None` yields only
    /// the built-in loopback exclusions.
    ///
    /// A `no_proxy` entry that LOOKS like a network or a host-and-port
    /// (`192.168.0.0/33`, `example.com:8080`) but cannot be honored is
    /// skipped rather than silently reinterpreted as a domain literal: the
    /// fallback would store a rule that can never match, telling the operator
    /// their host is bypassed while it is still proxied.
    #[must_use]
    pub fn parse(text: Option<&str>) -> Self {
        let mut rules = Vec::new();
        for entry in text.unwrap_or_default().split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            if entry == "*" {
                rules.push(NoProxyRule::All);
                continue;
            }
            if let Some((address, bits)) = entry.split_once('/') {
                let parsed_bits = bits.trim().parse::<u8>().ok();
                match address.trim().parse::<IpAddr>() {
                    Ok(IpAddr::V4(v4)) => {
                        if let Some(bits) = parsed_bits
                            && bits <= 32
                        {
                            rules.push(NoProxyRule::V4Net {
                                base: u32::from(v4),
                                bits,
                            });
                        }
                        continue;
                    }
                    Ok(IpAddr::V6(v6)) => {
                        if let Some(bits) = parsed_bits
                            && bits <= 128
                        {
                            rules.push(NoProxyRule::V6Net {
                                base: u128::from(v6),
                                bits,
                            });
                        }
                        continue;
                    }
                    Err(_) => continue,
                }
            }
            let unbracketed = entry.trim_matches(['[', ']']);
            if let Ok(address) = unbracketed.parse::<IpAddr>() {
                rules.push(NoProxyRule::Ip(address));
                continue;
            }
            // A host-and-port entry (`example.com:8080`) is not a domain
            // rule: storing it as a literal never matches, so the host stays
            // proxied while the operator believes it is bypassed.
            if unbracketed.rsplit_once(':').is_some_and(|(host, port)| {
                !host.is_empty() && (port.is_empty() || port.chars().all(|c| c.is_ascii_digit()))
            }) {
                continue;
            }
            let domain = unbracketed
                .trim_start_matches("*.")
                .trim_start_matches('.')
                .to_ascii_lowercase();
            if !domain.is_empty() {
                rules.push(NoProxyRule::Domain(domain));
            }
        }
        Self { rules }
    }

    /// The rules as `no_proxy` text (used to seed reqwest's matcher, so the
    /// two faces cannot drift).
    #[must_use]
    pub fn render_entries(&self) -> Vec<String> {
        self.rules
            .iter()
            .map(|rule| match rule {
                NoProxyRule::All => "*".to_owned(),
                NoProxyRule::Domain(value) => value.clone(),
                NoProxyRule::Ip(address) => address.to_string(),
                NoProxyRule::V4Net { base, bits } => {
                    format!("{}/{}", std::net::Ipv4Addr::from(*base), bits)
                }
                NoProxyRule::V6Net { base, bits } => {
                    format!("{}/{}", std::net::Ipv6Addr::from(*base), bits)
                }
            })
            .collect()
    }

    /// True when `host` (bare, no brackets) must bypass the proxy.
    #[must_use]
    pub fn matches(&self, host: &str) -> bool {
        let host = host.trim_matches(['[', ']']);
        // Strip a trailing root dot before matching: `corp.example.` is the
        // DNS-legitimate absolute form of `corp.example` and must hit the
        // same rule, not silently fall through to the proxy.
        let lower = host.trim_end_matches('.').to_ascii_lowercase();
        if is_loopback(&lower) {
            return true;
        }
        // Normalize an IPv4-mapped IPv6 target to its V4 form so a
        // `no_proxy` IPv4 entry or CIDR matches it (and vice versa the
        // loopback family above already handled).
        let ip = lower.parse::<IpAddr>().ok().map(|address| {
            if let IpAddr::V6(v6) = address {
                v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4)
            } else {
                address
            }
        });
        for rule in &self.rules {
            let matched = match rule {
                NoProxyRule::All => true,
                NoProxyRule::Domain(domain) => {
                    lower == *domain || lower.ends_with(&format!(".{domain}"))
                }
                NoProxyRule::Ip(address) => ip == Some(*address),
                NoProxyRule::V4Net { base, bits } => match ip {
                    Some(IpAddr::V4(address)) => {
                        let mask = if *bits == 0 {
                            0
                        } else {
                            u32::MAX << (32 - u32::from(*bits))
                        };
                        (u32::from(address) & mask) == (*base & mask)
                    }
                    _ => false,
                },
                NoProxyRule::V6Net { base, bits } => match ip {
                    Some(IpAddr::V6(address)) => {
                        let mask = if *bits == 0 {
                            0
                        } else {
                            u128::MAX << (128 - u32::from(*bits))
                        };
                        (u128::from(address) & mask) == (*base & mask)
                    }
                    _ => false,
                },
            };
            if matched {
                return true;
            }
        }
        false
    }
}

/// True for the built-in loopback family. IPv4-mapped IPv6 addresses
/// (`::ffff:127.0.0.1`) are unwrapped first: `Ipv6Addr::is_loopback` is true
/// only for `::1`, so without this a loopback target written in mapped form
/// would be sent to the corporate proxy.
fn is_loopback(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => address.is_loopback(),
        Ok(IpAddr::V6(address)) => match address.to_ipv4_mapped() {
            Some(mapped) => mapped.is_loopback(),
            None => address.is_loopback(),
        },
        Err(_) => false,
    }
}

/// Reads a proxy environment variable trying several spellings in order.
fn env_get_any(lookup: &dyn Fn(&str) -> Option<String>, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| lookup(name))
}

/// Splits `host[:port]` with IPv6 bracket support.
fn split_authority(
    authority: &str,
    scheme: ProxyScheme,
    original: &str,
) -> Result<(String, u16), String> {
    if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((host, tail)) = bracketed.split_once(']') else {
            return Err(format!("proxy `{original}`: unterminated IPv6 literal"));
        };
        // Brackets are the IPv6-literal syntax; accepting any text inside
        // them (`[foo]`) would drop the brackets on output and produce a
        // malformed CONNECT authority.
        if host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(format!(
                "proxy `{original}`: `[{host}]` is not an IPv6 literal"
            ));
        }
        let port = match tail.strip_prefix(':') {
            Some(port) => parse_port(port, original)?,
            None if tail.is_empty() => scheme.default_port(),
            None => {
                return Err(format!(
                    "proxy `{original}`: malformed authority `{authority}`"
                ));
            }
        };
        return Ok((host.to_owned(), port));
    }
    if let Some((host, port)) = authority.rsplit_once(':') {
        check_host(host, original)?;
        return Ok((host.to_owned(), parse_port(port, original)?));
    }
    // The no-port arm also carries the empty-host case (`http://@`), where
    // the userinfo split left nothing behind.
    check_host(authority, original)?;
    Ok((authority.to_owned(), scheme.default_port()))
}

/// Rejects a host that would not survive the URL round-trip through
/// reqwest: an empty authority, whitespace, or a control character. The
/// projection builds a `reqwest::Proxy` from this host, and an invalid one
/// there is a builder error the projection cannot recover from.
///
/// The WHATWG forbidden domain code points are rejected too: the structural
/// splits (scheme, userinfo, path, port) already remove `/ ? # @`, but `%`,
/// a bare `]`, `\`, `^`, `|`, `<`, `>` or a stray `:` pass through them while
/// reqwest's URL parser still refuses the rebuilt URL — turning the
/// projection's "the parser accepted it" `expect` into a panic from
/// configuration. Refusing here keeps parse-time the single rejection point.
fn check_host(host: &str, original: &str) -> Result<(), String> {
    if host.is_empty() {
        return Err(format!("proxy `{original}`: missing host"));
    }
    if host
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || "#%/?<>@[\\]^|".contains(c))
    {
        return Err(format!(
            "proxy `{original}`: host contains a character the URL parser rejects"
        ));
    }
    // A colon means an UNBRACKETED IPv6 literal (the authority renderer
    // restores the brackets) — anything else with a colon is a second
    // port-ish segment the URL parser refuses.
    if host.contains(':') && host.parse::<std::net::Ipv6Addr>().is_err() {
        return Err(format!(
            "proxy `{original}`: host contains a character the URL parser rejects"
        ));
    }
    Ok(())
}

/// Parses a port, naming the URL on failure.
fn parse_port(port: &str, original: &str) -> Result<u16, String> {
    port.parse::<u16>()
        .map_err(|error| format!("proxy `{original}`: invalid port `{port}` ({error})"))
}

/// Renders `host:port`, restoring the IPv6 brackets.
fn authority_text(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Percent-decodes a userinfo component. Invalid escapes stay literal (a
/// malformed escape is not a credential re-interpretation hazard).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
        {
            out.push(high * 16 + low);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Hex digit value.
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Minimal base64 (standard alphabet, padded) for the HTTP `Basic` header.
fn base64_encode(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        let triple = (u32::from(first) << 16) | (u32::from(second) << 8) | u32::from(third);
        out.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// A connected socket (plain or TLS) the proxy dialer hands back.
pub(crate) trait ProxyStream: Read + Write {}
impl ProxyStream for TcpStream {}
impl ProxyStream for Box<dyn ProxyStream> {}
impl ProxyStream for rustls::StreamOwned<rustls::ClientConnection, Box<dyn ProxyStream>> {}

/// The dialed connection plus the request-line shape the caller must use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dialed {
    /// True when the HTTP request line must carry the absolute-form URI
    /// (plaintext HTTP target through a forward proxy).
    pub absolute_form: bool,
}

/// Opens a connection to `target`, tunnelling through `proxy` when one
/// applies.
///
/// A `None` proxy (or a target excluded by `no_proxy`) connects directly and,
/// for an https target, completes the TLS handshake — byte-identical to the
/// historical `http::request` path. A configured proxy never falls back:
/// every failure names the proxy endpoint.
///
/// # Errors
///
/// Returns a named error for connect failures (naming the proxy), CONNECT
/// refusals, SOCKS5 negotiation failures, and TLS handshake failures.
pub(crate) fn connect(
    proxy: Option<&ProxyEndpoint>,
    target: &ProxyTarget,
    timeout: Duration,
    url: &str,
) -> Result<(Box<dyn ProxyStream>, Dialed), String> {
    let Some(proxy) = proxy else {
        let stream = connect_tcp(&target.host, target.port, timeout, url)?;
        let stream: Box<dyn ProxyStream> = if target.https {
            tls_wrap(Box::new(stream), &target.host, url)?
        } else {
            Box::new(stream)
        };
        return Ok((
            stream,
            Dialed {
                absolute_form: false,
            },
        ));
    };
    let stream = connect_tcp(proxy.host(), proxy.port(), timeout, url)
        .map_err(|error| format!("proxy {}: {error}", proxy.redacted()))?;
    let mut stream: Box<dyn ProxyStream> = if proxy.scheme() == ProxyScheme::Https {
        tls_wrap(Box::new(stream), proxy.host(), url)
            .map_err(|error| format!("proxy {}: {error}", proxy.redacted()))?
    } else {
        Box::new(stream)
    };
    let absolute_form = match proxy.scheme() {
        ProxyScheme::Socks5 | ProxyScheme::Socks5h => {
            socks5_handshake_stream(proxy, &mut *stream, target)?;
            false
        }
        ProxyScheme::Http | ProxyScheme::Https => {
            if target.https {
                let head = proxy.connect_head(&target.authority);
                stream
                    .write_all(head.as_bytes())
                    .and_then(|()| stream.flush())
                    .map_err(|error| {
                        format!("proxy {}: CONNECT write failed: {error}", proxy.redacted())
                    })?;
                let response = read_head_stream(&mut *stream, timeout, url, proxy)?;
                proxy.check_connect_response(&response)?;
                false
            } else {
                // A plaintext HTTP target rides the proxy as a forward
                // request: no tunnel, absolute-form request line.
                true
            }
        }
    };
    let stream: Box<dyn ProxyStream> = if target.https {
        tls_wrap(stream, &target.host, url)?
    } else {
        stream
    };
    Ok((stream, Dialed { absolute_form }))
}

/// Connects a fresh TCP stream, trying each resolved address within the
/// deadline.
fn connect_tcp(host: &str, port: u16, timeout: Duration, url: &str) -> Result<TcpStream, String> {
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("{url}: resolve failed: {e}"))?;
    let deadline = Instant::now() + timeout;
    let mut last_error = None;
    for addr in addrs {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            last_error = Some("connect deadline elapsed".to_owned());
            break;
        }
        match TcpStream::connect_timeout(&addr, remaining) {
            Ok(sock) => {
                let _ = sock.set_read_timeout(Some(timeout));
                let _ = sock.set_write_timeout(Some(timeout));
                return Ok(sock);
            }
            Err(error) => last_error = Some(error.to_string()),
        }
    }
    Err(format!(
        "{url}: connect failed: {}",
        last_error.unwrap_or_else(|| "no address".to_owned())
    ))
}

/// Wraps a stream in TLS to `host`.
fn tls_wrap(
    stream: Box<dyn ProxyStream>,
    host: &str,
    url: &str,
) -> Result<Box<dyn ProxyStream>, String> {
    let name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|e| format!("{url}: invalid server name `{host}`: {e}"))?;
    let session = rustls::ClientConnection::new(Arc::clone(crate::http::tls_client_config()), name)
        .map_err(|e| format!("{url}: tls session failed: {e}"))?;
    let mut tls = rustls::StreamOwned::new(session, stream);
    tls.conn
        .complete_io(&mut tls.sock)
        .map_err(|e| format!("{url}: tls handshake failed: {e}"))?;
    Ok(Box::new(tls))
}

/// Resolves the first address for a host (the `socks5://` local-resolution
/// arm).
fn resolve_first(host: &str) -> Option<IpAddr> {
    (host, 0_u16)
        .to_socket_addrs()
        .ok()
        .and_then(|mut addrs| addrs.next())
        .map(|addr| addr.ip())
}

/// Performs the proxy tunnel negotiation ON a socket the caller already
/// opened — the async-caller face (the MCP SSE dial owns its `tokio`
/// `TcpStream` and its own TLS stack).
///
/// For HTTP/HTTPS proxies this writes `CONNECT` and validates the reply; for
/// SOCKS5 it runs the greeting/auth/CONNECT exchange. `target.authority`
/// names the tunnel destination. An `https://` proxy scheme is refused here:
/// the caller's socket is plain, and terminating the PROXY hop would need a
/// second TLS layer this face cannot build.
///
/// # Errors
///
/// Returns a named error for an `https://` proxy, a CONNECT refusal, a SOCKS5
/// negotiation failure, or a transport error on the socket.
pub fn negotiate_tunnel(
    proxy: &ProxyEndpoint,
    target: &ProxyTarget,
    stream: &mut (impl Read + Write),
    timeout: Duration,
    url: &str,
) -> Result<(), String> {
    match proxy.scheme() {
        ProxyScheme::Http => {
            let head = proxy.connect_head(&target.authority);
            stream
                .write_all(head.as_bytes())
                .and_then(|()| stream.flush())
                .map_err(|error| {
                    format!("proxy {}: CONNECT write failed: {error}", proxy.redacted())
                })?;
            let response = read_head_stream(stream, timeout, url, proxy)?;
            proxy.check_connect_response(&response)
        }
        ProxyScheme::Socks5 | ProxyScheme::Socks5h => {
            socks5_handshake_stream(proxy, stream, target)
        }
        ProxyScheme::Https => Err(format!(
            "proxy {}: an https:// proxy cannot tunnel a caller-owned plain socket",
            proxy.redacted()
        )),
    }
}

/// The generic bounded-head reader shared by the owned-stream and
/// caller-stream faces.
fn read_head_stream(
    stream: &mut (impl Read + Write + ?Sized),
    timeout: Duration,
    url: &str,
    proxy: &ProxyEndpoint,
) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + timeout;
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        if Instant::now() >= deadline {
            return Err(format!(
                "proxy {}: CONNECT response timed out",
                proxy.redacted()
            ));
        }
        match stream.read(&mut byte) {
            Ok(0) => {
                return Err(format!(
                    "proxy {}: connection closed before CONNECT response (for {url})",
                    proxy.redacted()
                ));
            }
            Ok(_) => {
                head.push(byte[0]);
                if head.len() > crate::http::MAX_HEAD_BYTES {
                    return Err(format!(
                        "proxy {}: CONNECT response head exceeded {} bytes",
                        proxy.redacted(),
                        crate::http::MAX_HEAD_BYTES
                    ));
                }
                if head.ends_with(b"\r\n\r\n") {
                    return Ok(head);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(format!(
                    "proxy {}: CONNECT response timed out",
                    proxy.redacted()
                ));
            }
            Err(error) => {
                return Err(format!(
                    "proxy {}: CONNECT read failed: {error}",
                    proxy.redacted()
                ));
            }
        }
    }
}

/// The generic SOCKS5 exchange (caller-owned stream).
fn socks5_handshake_stream(
    proxy: &ProxyEndpoint,
    stream: &mut (impl Read + Write + ?Sized),
    target: &ProxyTarget,
) -> Result<(), String> {
    let greeting = proxy.socks5_greeting();
    stream
        .write_all(&greeting)
        .and_then(|()| stream.flush())
        .map_err(|error| {
            format!(
                "proxy {}: SOCKS5 greeting failed: {error}",
                proxy.redacted()
            )
        })?;
    let mut method = [0_u8; 2];
    stream.read_exact(&mut method).map_err(|error| {
        format!(
            "proxy {}: SOCKS5 method reply failed: {error}",
            proxy.redacted()
        )
    })?;
    let selected = proxy.check_socks5_method(&method)?;
    if selected == 0x02
        && let Some(request) = proxy.socks5_auth_request()
    {
        stream
            .write_all(&request)
            .and_then(|()| stream.flush())
            .map_err(|error| {
                format!(
                    "proxy {}: SOCKS5 auth write failed: {error}",
                    proxy.redacted()
                )
            })?;
        let mut reply = [0_u8; 2];
        stream.read_exact(&mut reply).map_err(|error| {
            format!(
                "proxy {}: SOCKS5 auth reply failed: {error}",
                proxy.redacted()
            )
        })?;
        proxy.check_socks5_auth(&reply)?;
    }
    let resolved = if proxy.scheme() == ProxyScheme::Socks5 {
        resolve_first(&target.host)
    } else {
        None
    };
    let request = proxy.socks5_connect_request(&target.host, target.port, resolved)?;
    stream
        .write_all(&request)
        .and_then(|()| stream.flush())
        .map_err(|error| {
            format!(
                "proxy {}: SOCKS5 connect write failed: {error}",
                proxy.redacted()
            )
        })?;
    let mut prefix = [0_u8; 4];
    stream.read_exact(&mut prefix).map_err(|error| {
        format!(
            "proxy {}: SOCKS5 connect reply failed: {error}",
            proxy.redacted()
        )
    })?;
    if prefix[0] != 0x05 {
        return proxy.check_socks5_connect(&prefix);
    }
    if prefix[1] != 0x00 {
        return proxy.check_socks5_connect(&prefix);
    }
    // A domain-shaped BND.ADDR (`ATYP=3`) carries its length in a fifth
    // byte; the reply-length helper needs it. Reading it here is what makes
    // `socks5_reply_len` able to answer for that arm (the earlier code fed
    // it a 4-byte prefix and rejected every such reply as short).
    let mut head = prefix.to_vec();
    if prefix[3] == 0x03 {
        let mut length = [0_u8; 1];
        stream.read_exact(&mut length).map_err(|error| {
            format!(
                "proxy {}: SOCKS5 connect reply failed: {error}",
                proxy.redacted()
            )
        })?;
        head.push(length[0]);
    }
    let total = proxy.socks5_reply_len(&head)?;
    let mut rest = vec![0_u8; total.saturating_sub(head.len())];
    stream.read_exact(&mut rest).map_err(|error| {
        format!(
            "proxy {}: SOCKS5 connect reply failed: {error}",
            proxy.redacted()
        )
    })?;
    head.extend_from_slice(&rest);
    proxy.check_socks5_connect(&head)
}

/// The target description a caller needs before dialing (host + port +
/// authority + https flag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyTarget {
    /// Target host (IPv6 without brackets).
    pub host: String,
    /// Target port.
    pub port: u16,
    /// Target authority (`host:port`, IPv6 bracketed).
    pub authority: String,
    /// Whether the target speaks TLS.
    pub https: bool,
}

impl ProxyTarget {
    /// Builds a target from a parsed URL tuple.
    #[must_use]
    pub fn new(host: String, port: u16, authority: String, https: bool) -> Self {
        Self {
            host,
            port,
            authority,
            https,
        }
    }
}

/// The process-wide installed plan.
///
/// The proxy is a PROCESS policy (user decision 2026-10-18: one global
/// setting), installed once by the session assembly after `load_config`.
/// It is a shared cell rather than a field threaded through six crates so
/// the two hand-written faces (the synchronous HTTP client and the MCP SSE
/// dial) and the reqwest faces read the SAME decision; the same
/// `OnceLock`-amortized shape `tls_client_config` already uses.
static ACTIVE_PLAN: std::sync::OnceLock<std::sync::RwLock<Option<ProxyPlan>>> =
    std::sync::OnceLock::new();

/// Installs (or clears) the process-wide plan. The assembly calls this once
/// after config resolution; tests call it under their own serialization to
/// install/clear. A later call REPLACES the plan (the reload face never
/// changes it — `proxy.*` requires a restart).
pub fn install_plan(plan: Option<ProxyPlan>) {
    let slot = ACTIVE_PLAN.get_or_init(|| std::sync::RwLock::new(None));
    *crate::lock::write(slot) = plan;
}

/// The currently installed plan, if any.
#[must_use]
pub fn active_plan() -> Option<ProxyPlan> {
    let slot = ACTIVE_PLAN.get_or_init(|| std::sync::RwLock::new(None));
    crate::lock::read(slot).clone()
}

/// The endpoint that applies to `host` under the installed plan, or `None`
/// for a direct connection (no plan, excluded host, or no endpoint).
#[must_use]
pub fn active_endpoint(host: &str, https_target: bool) -> Option<ProxyEndpoint> {
    active_plan().and_then(|plan| plan.endpoint_for_target(host, https_target).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_proxy_default_ports() {
        for (url, port) in [
            ("http://p", 80),
            ("https://p", 443),
            ("socks5://p", 1080),
            ("socks5h://p", 1080),
            ("p:3128", 3128),
            ("http://[::1]", 80),
            ("http://[::1]:9000", 9000),
        ] {
            let endpoint = ProxyEndpoint::parse(url).unwrap_or_else(|e| panic!("{url}: {e}"));
            assert_eq!(endpoint.port(), port, "{url}");
        }
    }

    #[test]
    fn test_proxy_rejects_unsupported_scheme() {
        for url in ["ftp://p:1", "socks4://p:1", "http://", "http://p:notaport"] {
            assert!(
                ProxyEndpoint::parse(url).is_err(),
                "`{url}` must be refused"
            );
        }
    }

    #[test]
    fn test_proxy_userinfo_percent_decoded() {
        let endpoint = ProxyEndpoint::parse("http://u%40x:p%3Ass@proxy:8080").expect("parses");
        let credentials = endpoint.credentials().expect("credentials");
        assert_eq!(credentials.username(), "u@x");
        assert_eq!(credentials.password(), "p:ss");
        assert_eq!(
            credentials.basic_authorization(),
            format!("Basic {}", base64_encode(b"u@x:p:ss"))
        );
        assert_eq!(
            endpoint.redacted(),
            format!("http://{}@proxy:8080", crate::REDACTED)
        );
        assert!(!format!("{endpoint:?}").contains("p:ss"));
        assert!(!endpoint.redacted().contains("u%40x"));
    }

    #[test]
    fn test_proxy_without_credentials() {
        for url in ["http://proxy:8080", "socks5h://127.0.0.1:1080"] {
            let endpoint = ProxyEndpoint::parse(url).expect("parses");
            assert!(endpoint.credentials().is_none(), "{url}");
            assert_eq!(endpoint.redacted(), url);
        }
        assert_eq!(
            ProxyEndpoint::parse("http://proxy:8080")
                .expect("parses")
                .socks5_greeting(),
            vec![0x05, 0x01, 0x00]
        );
    }

    #[test]
    fn test_proxy_username_without_password_rejected() {
        let error = ProxyEndpoint::parse("http://user@proxy:8080").expect_err("refused");
        assert!(error.contains("without a password"), "{error}");
        let error = ProxyEndpoint::parse("socks5://user:pass@p:1080").expect("socks auth ok");
        assert_eq!(error.credentials().expect("creds").username(), "user");
    }

    #[test]
    fn test_proxy_socks5_empty_password_rejected() {
        let error = ProxyEndpoint::parse("socks5://user:@p:1080").expect_err("refused");
        assert!(error.contains("non-empty password"), "{error}");
    }

    #[test]
    fn test_proxy_env_expansion_and_missing_var() {
        let lookup = |name: &str| match name {
            "PROXY_USER" => Some("alice".to_owned()),
            "PROXY_PASS" => Some("s3cret".to_owned()),
            _ => None,
        };
        let plan = ProxyPlan::build(
            Some("http://${PROXY_USER}:${PROXY_PASS}@p:8080"),
            None,
            &lookup,
        )
        .expect("builds")
        .expect("configured");
        let endpoint = plan.endpoint_for(true).expect("endpoint");
        assert_eq!(endpoint.credentials().expect("creds").username(), "alice");
        let error = ProxyPlan::build(Some("http://${MISSING}@p:8080"), None, &lookup)
            .expect_err("missing var");
        assert!(error.contains("MISSING"), "{error}");
    }

    #[test]
    fn test_proxy_env_fallback_and_precedence() {
        let env = |name: &str| match name {
            "HTTPS_PROXY" => Some("http://secure:8443".to_owned()),
            "HTTP_PROXY" => Some("http://plain:8080".to_owned()),
            _ => None,
        };
        let plan = ProxyPlan::build(None, None, &env)
            .expect("builds")
            .expect("env");
        assert_eq!(plan.source(), ProxySource::Env);
        assert_eq!(plan.endpoint_for(true).expect("https").port(), 8443);
        assert_eq!(plan.endpoint_for(false).expect("http").port(), 8080);

        let all = |name: &str| match name {
            "ALL_PROXY" => Some("socks5h://127.0.0.1:7890".to_owned()),
            _ => None,
        };
        let plan = ProxyPlan::build(None, None, &all)
            .expect("builds")
            .expect("all");
        assert_eq!(
            plan.endpoint_for(true).expect("https").scheme(),
            ProxyScheme::Socks5h
        );

        let config = |name: &str| match name {
            "HTTPS_PROXY" => Some("http://env:1111".to_owned()),
            _ => None,
        };
        let plan = ProxyPlan::build(Some("http://config:2222"), None, &config)
            .expect("builds")
            .expect("config");
        assert_eq!(plan.source(), ProxySource::Config);
        assert_eq!(plan.endpoint_for(true).expect("https").port(), 2222);
    }

    #[test]
    fn test_proxy_absent_means_direct() {
        assert!(
            ProxyPlan::build(None, None, &|_| None)
                .expect("builds")
                .is_none()
        );
        assert!(
            ProxyPlan::build(Some("   "), None, &|_| None)
                .expect("builds")
                .is_none()
        );
    }

    #[test]
    fn test_no_proxy_matches_absolute_fqdn_with_trailing_dot() {
        // `corp.example.` (the DNS-legitimate absolute FQDN form, which
        // getaddrinfo accepts) must hit the same rule as `corp.example` —
        // the trailing root dot is normalized away before matching, not a
        // reason to fall through to the proxy.
        let no_proxy = NoProxy::parse(Some("corp.example"));
        assert!(no_proxy.matches("corp.example"), "relative form bypasses");
        assert!(
            no_proxy.matches("git.corp.example."),
            "absolute sub-domain FQDN bypasses"
        );
        assert!(
            !no_proxy.matches("corp.example.com."),
            "a different domain still proxies"
        );
    }

    #[test]
    fn test_no_proxy_and_loopback_bypass() {
        let no_proxy = NoProxy::parse(Some("localhost,10.0.0.0/8,.corp,::1,192.168.1.7"));
        for host in [
            "localhost",
            "127.0.0.1",
            "127.5.5.5",
            "::1",
            "a.corp",
            "corp",
            "10.2.3.4",
            "192.168.1.7",
        ] {
            assert!(no_proxy.matches(host), "{host} must bypass");
        }
        for host in [
            "example.com",
            "10.1.2.3.example",
            "192.168.1.8",
            "corp.example",
        ] {
            assert!(!no_proxy.matches(host), "{host} must proxy");
        }
    }

    #[test]
    fn test_no_proxy_empty_still_excludes_loopback() {
        let no_proxy = NoProxy::parse(None);
        assert!(no_proxy.matches("localhost"));
        assert!(no_proxy.matches("127.0.0.1"));
        assert!(no_proxy.matches("::1"));
        assert!(!no_proxy.matches("10.0.0.5"));
    }

    #[test]
    fn test_socks5_packets() {
        let endpoint = ProxyEndpoint::parse("socks5h://proxy:1080").expect("parses");
        let request = endpoint
            .socks5_connect_request("example.com", 443, None)
            .expect("request");
        assert_eq!(&request[..4], &[0x05, 0x01, 0x00, 0x03]);
        assert_eq!(request[4], 11);
        assert_eq!(&request[5..16], b"example.com");
        assert_eq!(&request[16..], &443_u16.to_be_bytes());

        let resolved = ProxyEndpoint::parse("socks5://proxy:1080").expect("parses");
        let request = resolved
            .socks5_connect_request("example.com", 80, Some("10.0.0.1".parse().expect("ip")))
            .expect("request");
        assert_eq!(&request[..4], &[0x05, 0x01, 0x00, 0x01]);
        assert_eq!(&request[4..8], &[10, 0, 0, 1]);

        let auth = ProxyEndpoint::parse("socks5://u:p@proxy:1080")
            .expect("parses")
            .socks5_auth_request()
            .expect("auth");
        assert_eq!(&auth[..3], &[0x01, 0x01, b'u']);
        assert_eq!(&auth[3..], &[0x01, b'p']);
    }

    #[test]
    fn test_socks5_reply_validation() {
        let endpoint = ProxyEndpoint::parse("socks5://p:1080").expect("parses");
        assert_eq!(endpoint.socks5_reply_len(&[5, 0, 0, 1]).expect("v4"), 10);
        assert_eq!(endpoint.socks5_reply_len(&[5, 0, 0, 4]).expect("v6"), 22);
        assert_eq!(
            endpoint.socks5_reply_len(&[5, 0, 0, 3, 5]).expect("domain"),
            12
        );
        endpoint
            .check_socks5_connect(&[5, 0, 0, 1])
            .expect("ok reply");
        endpoint
            .check_socks5_connect(&[5, 5, 0, 1])
            .expect_err("failed reply");
        endpoint
            .check_socks5_method(&[5, 0xff])
            .expect_err("no acceptable method");
        endpoint
            .check_socks5_method(&[5, 2])
            .expect_err("auth required, none configured");
        ProxyEndpoint::parse("socks5://u:p@p:1080")
            .expect("parses")
            .check_socks5_method(&[5, 2])
            .expect("auth method accepted");
    }

    #[test]
    fn test_proxy_errors_redact_userinfo() {
        // A malformed port or scheme must never echo the password
        // (REQ-SHADOW-046: plaintext password appears zero times).
        for url in [
            "http://alice:supersecret@proxy:99999",
            "ftp://alice:supersecret@proxy:1",
            "http://alice:supersecret@proxy:notaport",
            "http://alice:supersecret@",
        ] {
            let error = ProxyEndpoint::parse(url).expect_err("refused");
            assert!(
                !error.contains("supersecret"),
                "{url}: password leaked in `{error}`"
            );
            assert!(error.contains(crate::REDACTED), "{url}: `{error}`");
        }
    }

    #[test]
    fn test_proxy_rejects_empty_host() {
        // `http://u:p@` used to parse into an empty-host endpoint; reqwest's
        // proxy builder then rejected it and the projection panicked.
        for url in ["http://@", "http://u:p@", "http://[]:80"] {
            assert!(
                ProxyEndpoint::parse(url).is_err(),
                "`{url}` must be refused"
            );
        }
        ProxyEndpoint::parse("http://[foo]:80").expect_err("not an IPv6 literal");
    }

    #[test]
    fn test_userinfo_round_trips_non_ascii() {
        // The reqwest projection re-parses `url_with_credentials`; emitting
        // UTF-8 bytes as Latin-1 chars corrupted non-ASCII credentials.
        let endpoint =
            ProxyEndpoint::parse("http://us%C3%A4r:p%C3%A4ss@proxy:8080").expect("parses");
        assert_eq!(
            endpoint.credentials().expect("creds").password(),
            "p\u{e4}ss"
        );
        assert_eq!(
            endpoint.url_with_credentials(),
            "http://us%C3%A4r:p%C3%A4ss@proxy:8080"
        );
    }

    #[test]
    fn test_socks5_credential_length_is_refused_not_truncated() {
        let long = "x".repeat(256);
        let error = ProxyEndpoint::parse(&format!("socks5://user:{long}@p:1080"))
            .expect_err("RFC 1929 length field cannot carry it");
        assert!(error.contains("255 bytes"), "{error}");
    }

    #[test]
    fn test_socks5_offers_only_the_configured_method() {
        // Offering no-auth next to userpass lets a dual-method proxy choose
        // no-auth, silently dropping the operator's credentials.
        let authed = ProxyEndpoint::parse("socks5://u:p@p:1080").expect("parses");
        assert_eq!(authed.socks5_greeting(), vec![0x05, 0x01, 0x02]);
        let anonymous = ProxyEndpoint::parse("socks5://p:1080").expect("parses");
        assert_eq!(anonymous.socks5_greeting(), vec![0x05, 0x01, 0x00]);
    }

    #[test]
    fn test_socks5_connect_reply_version_checked() {
        let endpoint = ProxyEndpoint::parse("socks5://p:1080").expect("parses");
        let error = endpoint
            .check_socks5_connect(&[0x04, 0x00, 0x00, 0x01])
            .expect_err("wrong version");
        assert!(error.contains("unexpected SOCKS5 version"), "{error}");
        let error = endpoint
            .check_socks5_auth(&[0x09, 0x00])
            .expect_err("wrong auth version");
        assert!(error.contains("auth version"), "{error}");
    }

    #[test]
    fn test_socks5_local_resolution_failure_is_named() {
        // `socks5://` promises local resolution; silently sending the name
        // instead leaks the target to the proxy.
        let endpoint = ProxyEndpoint::parse("socks5://p:1080").expect("parses");
        let error = endpoint
            .socks5_connect_request("example.test", 80, None)
            .expect_err("no local address");
        assert!(error.contains("socks5h"), "{error}");
    }

    #[test]
    fn test_no_proxy_rejects_unhonorable_entries() {
        // A malformed network or a host:port entry must not degrade into a
        // domain literal that never matches.
        let no_proxy = NoProxy::parse(Some("192.168.0.0/33,example.com:8080,10.0.0.0/8"));
        assert!(no_proxy.matches("10.1.2.3"), "the valid CIDR still applies");
        assert_eq!(no_proxy.render_entries(), vec!["10.0.0.0/8".to_owned()]);
    }

    #[test]
    fn test_loopback_covers_ipv4_mapped_ipv6() {
        let no_proxy = NoProxy::parse(None);
        assert!(no_proxy.matches("::ffff:127.0.0.1"));
        assert!(no_proxy.matches("::ffff:127.5.5.5"));
    }

    #[test]
    fn test_connect_request_and_response() {
        let endpoint = ProxyEndpoint::parse("http://u:p@proxy:8080").expect("parses");
        let head = endpoint.connect_head("example.com:443");
        assert!(head.starts_with("CONNECT example.com:443 HTTP/1.1\r\n"));
        assert!(head.contains("Host: example.com:443\r\n"));
        assert!(head.contains("Proxy-Authorization: Basic "));
        endpoint
            .check_connect_response(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .expect("tunnel established");
        let error = endpoint
            .check_connect_response(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
            .expect_err("407");
        assert!(error.contains("407"), "{error}");
        assert!(!error.contains(":p@"));
    }

    #[test]
    fn test_report_line_redacts() {
        let plan = ProxyPlan::build(Some("http://u:secret@p:8080"), None, &|_| None)
            .expect("builds")
            .expect("plan");
        let line = plan.report_line();
        assert!(line.contains("source: config"), "{line}");
        assert!(!line.contains("secret"), "{line}");
        assert!(line.contains(crate::REDACTED), "{line}");
    }

    #[test]
    fn test_bare_url_userinfo_is_redacted_in_errors() {
        // The scheme-less `*_PROXY` shape (`user:pass@host:port`) carries the
        // same credentials as the `://` form; a parse error naming the URL
        // must not echo them (REQ-SHADOW-046).
        let error = ProxyEndpoint::parse("alice:supersecret@proxy:notaport").expect_err("refused");
        assert!(
            !error.contains("supersecret"),
            "password leaked in `{error}`"
        );
        assert!(error.contains(crate::REDACTED), "{error}");
        // The valid bare shape still parses with its credentials.
        let endpoint = ProxyEndpoint::parse("alice:supersecret@proxy:8080").expect("parses");
        assert_eq!(
            endpoint.credentials().expect("creds").password(),
            "supersecret"
        );
    }

    #[test]
    fn test_socks5_no_auth_reply_rejected_when_credentials_configured() {
        // The greeting offers ONLY user/pass when credentials exist, so a
        // 0x00 selection is a protocol violation; accepting it would drop
        // the operator's credentials silently.
        let endpoint = ProxyEndpoint::parse("socks5://u:p@p:1080").expect("parses");
        let error = endpoint
            .check_socks5_method(&[5, 0])
            .expect_err("no-auth with configured credentials is refused");
        assert!(error.contains("no-authentication"), "{error}");
        // Without credentials, 0x00 stays the expected path.
        ProxyEndpoint::parse("socks5://p:1080")
            .expect("parses")
            .check_socks5_method(&[5, 0])
            .expect("anonymous no-auth accepted");
    }

    #[test]
    fn test_host_rejects_what_reqwest_rejects() {
        // A host the protocol parser accepted but the URL parser refuses
        // turned the projection's `expect` into a panic-from-configuration.
        for url in ["http://%zz:8080", "http://a:b:8080", "http://ho]st:80"] {
            assert!(
                ProxyEndpoint::parse(url).is_err(),
                "`{url}` must be refused at parse time"
            );
        }
        // Unbracketed IPv6 stays accepted (the authority renderer brackets it).
        let endpoint = ProxyEndpoint::parse("http://::1:8080").expect("bare v6 parses");
        assert_eq!(endpoint.host(), "::1");
        assert_eq!(endpoint.authority(), "[::1]:8080");
    }
}
