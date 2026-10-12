//! `shadow.http` — the script-facing HTTP bridge (contract 016, global tier,
//! revised to expose the full method/header/body surface the single source
//! already owns).
//!
//! The HTTP mechanism itself lives in the workspace single source
//! `shadow_protocol::http` (contract 081): status parsing, chunked decoding,
//! the bounded read and the https (rustls, no system OpenSSL) branch are
//! shared with the mcp and hooks consumers.

use std::time::Duration;

use mlua::{Lua, Table, Value};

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
        lua.create_function(move |_lua, (url, headers): (String, Option<Value>)| {
            let headers = header_pairs(headers)?;
            request_text("GET", &url, &headers, None, timeout)
        })?
    })?;
    http.set("post", {
        let timeout = sandbox_timeout;
        lua.create_function(
            move |_lua, (url, body, headers): (String, Option<String>, Option<Value>)| {
                let headers = header_pairs(headers)?;
                request_text("POST", &url, &headers, body.as_deref(), timeout)
            },
        )?
    })?;
    http.set("request", {
        let timeout = sandbox_timeout;
        lua.create_function(
                move |_lua,
                      (method, url, body, headers): (
                    String,
                    String,
                    Option<String>,
                    Option<Value>,
                )| {
                    let headers = header_pairs(headers)?;
                    request_text(&method, &url, &headers, body.as_deref(), timeout)
                },
            )?
    })?;
    Ok(http)
}

/// Normalizes the optional Lua headers table into single-source pairs. An
/// ABSENT argument (`None` — mlua maps a missing trailing arg to nil) means
/// "no headers", NOT a shape error: the header-less call forms
/// (`shadow.http.get(url)`, `post(url, body)`, `request(m, u, b)`) predate
/// this module's revision and 081 pins the lua face as additive-only
/// (contract 227 review fix). Only a PRESENT non-table value is rejected. The
/// table must map strings to strings; framing keys managed by the single
/// source are rejected by name.
///
/// Traversed with mlua's own table iterator (contract 227): the previous
/// JSON round-trip conflated integer keys with their stringified forms
/// (`{[10]="x"}` arriving as the same pair as `{["10"]="x"}`) and array-ified
/// contiguous integer tables before the shape check could reject them — the
/// key type is now inspected directly on the Lua face.
fn header_pairs(headers: Option<Value>) -> Result<Vec<(String, String)>, mlua::Error> {
    let Some(headers) = headers else {
        return Ok(Vec::new());
    };
    let Value::Table(table) = headers else {
        return Err(mlua::Error::RuntimeError(
            "http headers must be a table of string keys and string values".to_owned(),
        ));
    };
    let mut pairs = Vec::new();
    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair.map_err(mlua::Error::external)?;
        let Value::String(name) = key else {
            return Err(mlua::Error::RuntimeError(format!(
                "http header keys must be strings (got {})",
                key.type_name()
            )));
        };
        let name = name.to_string_lossy();
        // A `shadow.vault` secret is a whitelisted sink value: the header
        // face extracts the resolved value HERE — the only point outside
        // the vault module where the plaintext leaves the opaque handle
        // (REQ-SHADOW-040-LUA).
        let text: String = match &value {
            Value::UserData(user_data) => {
                let secret = user_data.borrow::<super::vault::OpaqueSecret>()?;
                secret.sink_value().to_owned()
            }
            Value::String(text) => text.to_string_lossy(),
            other => {
                return Err(mlua::Error::RuntimeError(format!(
                    "http header `{name}` must map to a string or a shadow.vault secret (got {})",
                    other.type_name()
                )));
            }
        };
        if is_forbidden_header(&name) {
            return Err(mlua::Error::RuntimeError(format!(
                "http header `{name}` is set by shadow itself and cannot be overridden"
            )));
        }
        if text.chars().any(char::is_control) {
            return Err(mlua::Error::RuntimeError(format!(
                "http header `{name}` value contains control characters"
            )));
        }
        pairs.push((name, text));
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
    // The single source prefixes its transport errors with the URL itself;
    // only its parse family (a garbage server response) arrives without one.
    // Prefix EXACTLY ONCE — stacking a second copy produced
    // `http://…: http://…: read failed` (contract 227 review fix).
    let prefix = format!("{url}: ");
    let to_runtime = |message: String| {
        let text = if message.starts_with(&prefix) {
            message
        } else {
            format!("{prefix}{message}")
        };
        mlua::Error::RuntimeError(text)
    };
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
