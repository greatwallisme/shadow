//! `shadow.http` — the script-facing HTTP bridge (contract 016, global tier,
//! revised to expose the full method/header/body surface the single source
//! already owns).
//!
//! The HTTP mechanism itself lives in the workspace single source
//! `shadow_protocol::http` (contract 081): status parsing, chunked decoding,
//! the bounded read and the https (rustls, no system OpenSSL) branch are
//! shared with the mcp and hooks consumers.

use std::time::Duration;

use mlua::{Lua, LuaSerdeExt, Table, Value};
use serde_json::Value as Json;

use crate::sandbox::SandboxError;

/// The header keys a script may set: the single source's managed-framing
/// list consulted directly (contract 081 third-revision fix — a second
/// hand-maintained copy was the exact drift family 081 closes). Host,
/// Content-Length and Connection are derived from the actual request by the
/// single source, so a script repeating them would silently conflict on the
/// wire — rejected up front with a named error instead.
fn is_forbidden_header(name: &str) -> bool {
    shadow_protocol::http::is_managed_header(name)
}

/// Installs the `shadow.http` module table.
pub(super) fn install(lua: &Lua, sandbox_timeout: Duration) -> Result<Table, SandboxError> {
    let http = lua.create_table()?;
    http.set("get", {
        let timeout = sandbox_timeout;
        lua.create_function(move |lua, (url, headers): (String, Option<Value>)| {
            let headers = header_pairs(lua, headers)?;
            request_text("GET", &url, &headers, None, timeout)
        })?
    })?;
    http.set("post", {
        let timeout = sandbox_timeout;
        lua.create_function(
            move |lua, (url, body, headers): (String, Option<String>, Option<Value>)| {
                let headers = header_pairs(lua, headers)?;
                request_text("POST", &url, &headers, body.as_deref(), timeout)
            },
        )?
    })?;
    http.set("request", {
        let timeout = sandbox_timeout;
        lua.create_function(
                move |lua,
                      (method, url, body, headers): (
                    String,
                    String,
                    Option<String>,
                    Option<Value>,
                )| {
                    let headers = header_pairs(lua, headers)?;
                    request_text(&method, &url, &headers, body.as_deref(), timeout)
                },
            )?
    })?;
    Ok(http)
}

/// Normalizes the optional Lua headers table into single-source pairs. The
/// table must map strings to strings; framing keys managed by the single
/// source are rejected by name.
fn header_pairs(lua: &Lua, headers: Option<Value>) -> Result<Vec<(String, String)>, mlua::Error> {
    let Some(value) = headers else {
        return Ok(Vec::new());
    };
    if !matches!(value, Value::Table(_)) {
        return Err(mlua::Error::RuntimeError(
            "http headers must be a table of string keys and string values".to_owned(),
        ));
    }
    let json: Json = lua.from_value(value).map_err(mlua::Error::external)?;
    let serde_json::Value::Object(map) = json else {
        return Err(mlua::Error::RuntimeError(
            "http headers must be a table of string keys and string values".to_owned(),
        ));
    };
    let mut pairs = Vec::new();
    for (name, value) in &map {
        let Some(text) = value.as_str() else {
            return Err(mlua::Error::RuntimeError(format!(
                "http header `{name}` must map to a string"
            )));
        };
        if is_forbidden_header(name) {
            return Err(mlua::Error::RuntimeError(format!(
                "http header `{name}` is set by shadow itself and cannot be overridden"
            )));
        }
        if text.chars().any(char::is_control) {
            return Err(mlua::Error::RuntimeError(format!(
                "http header `{name}` value contains control characters"
            )));
        }
        pairs.push((name.clone(), text.to_owned()));
    }
    Ok(pairs)
}

/// Performs one request and returns the body text; a non-2xx status is an
/// error carrying the status code, never a body (the standing lua-bridge
/// contract). The connect and every read are bounded by the sandbox timeout
/// (the instruction-hook watchdog cannot interrupt a blocking native call —
/// without this bound a blackholed host would stall the Lua VM for the
/// OS-default connect timeout, far past the configured limit).
fn request_text(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&str>,
    timeout: Duration,
) -> Result<String, mlua::Error> {
    let to_runtime = |message: String| mlua::Error::RuntimeError(format!("{url}: {message}"));
    let borrowed: Vec<(&str, &str)> = headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let response = shadow_protocol::http::request(method, url, &borrowed, body, timeout)
        .map_err(to_runtime)?;
    if !(200..300).contains(&response.status) {
        return Err(mlua::Error::RuntimeError(format!(
            "{url}: HTTP status {}",
            response.status
        )));
    }
    Ok(String::from_utf8_lossy(&response.body).into_owned())
}
