//! `shadow.http` — minimal blocking HTTP client (contract 016, global tier).
//!
//! Uses a plain `std::net::TcpStream` so the synchronous Lua VM can call it
//! without a runtime. Only `http://` URLs are supported in v1; TLS is out of
//! scope for the script bridge.

use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::time::Duration;

use mlua::{Lua, Table};

use crate::sandbox::SandboxError;

/// Installs the `shadow.http` module table.
pub(super) fn install(lua: &Lua) -> Result<Table, SandboxError> {
    let http = lua.create_table()?;
    http.set(
        "get",
        lua.create_function(|_lua, url: String| get_text(&url))?,
    )?;
    Ok(http)
}

/// Fetches a URL over HTTP and returns the body text.
fn get_text(url: &str) -> Result<String, mlua::Error> {
    let (host, port, path) = parse_url(url)?;
    let mut stream = TcpStream::connect((host.as_str(), port))
        .map_err(|e| mlua::Error::RuntimeError(format!("{url}: {e}")))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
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

/// Parses `http://host[:port]/path`.
fn parse_url(url: &str) -> Result<(String, u16, String), mlua::Error> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| mlua::Error::RuntimeError(format!("{url}: only http:// is supported")))?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_owned()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => match port.parse::<u16>() {
            Ok(port) => (host.to_owned(), port),
            Err(_) => (authority.to_owned(), 80),
        },
        None => (authority.to_owned(), 80),
    };
    Ok((host, port, path))
}
