//! `shadow.http` — minimal blocking HTTP client (contract 016, global tier).
//!
//! Uses a plain `std::net::TcpStream` so the synchronous Lua VM can call it
//! without a runtime. Only `http://` URLs are supported in v1; TLS is out of
//! scope for the script bridge.

use std::io::{Read as _, Write as _};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use mlua::{Lua, Table};

use crate::sandbox::SandboxError;

/// Installs the `shadow.http` module table.
pub(super) fn install(lua: &Lua, sandbox_timeout: Duration) -> Result<Table, SandboxError> {
    let http = lua.create_table()?;
    http.set(
        "get",
        lua.create_function(move |_lua, url: String| get_text(&url, sandbox_timeout))?,
    )?;
    Ok(http)
}

/// Fetches a URL over HTTP and returns the body text.
///
/// Both the TCP connect and every body read are bounded by `timeout` (the
/// sandbox deadline), because the instruction-hook watchdog cannot interrupt a
/// blocking native call — without this bound a blackholed host would stall the
/// Lua VM for the OS-default connect timeout, far past the configured limit.
fn get_text(url: &str, timeout: Duration) -> Result<String, mlua::Error> {
    let (host, port, path) = parse_url(url)?;
    let addrs = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| mlua::Error::RuntimeError(format!("{url}: resolve failed: {e}")))?;
    let mut last_error = None;
    let mut stream = None;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(sock) => {
                stream = Some(sock);
                break;
            }
            Err(e) => last_error = Some(e),
        }
    }
    let mut stream = stream.ok_or_else(|| {
        mlua::Error::RuntimeError(format!(
            "{url}: connect failed: {}",
            last_error.map_or_else(|| "no address".to_owned(), |e| e.to_string())
        ))
    })?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(mlua::Error::external)?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|e| mlua::Error::RuntimeError(format!("{url}: write failed: {e}")))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| mlua::Error::RuntimeError(format!("{url}: read failed: {e}")))?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let body = text
        .split_once("\r\n\r\n")
        .map_or(text.as_str(), |(_, body)| body);
    Ok(body.to_owned())
}

/// Parses `http://host[:port]/path`, including bracketed IPv6 literals.
fn parse_url(url: &str) -> Result<(String, u16, String), mlua::Error> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| mlua::Error::RuntimeError(format!("{url}: only http:// is supported")))?;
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
        return Err(mlua::Error::RuntimeError(format!(
            "{url}: malformed host `{authority}`"
        )));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(parse_port(port, url)?)),
        None => (authority, None),
    };
    Ok((host.to_owned(), port.unwrap_or(80), path))
}

/// Parses a port, surfacing a clear error instead of silently keeping the
/// malformed authority as the hostname.
fn parse_port(port: &str, url: &str) -> Result<u16, mlua::Error> {
    port.parse::<u16>().map_err(|error| {
        mlua::Error::RuntimeError(format!("{url}: invalid port `{port}` ({error})"))
    })
}
