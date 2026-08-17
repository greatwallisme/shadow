//! `shadow.http` — minimal HTTP client (contract 016, global tier).
//!
//! The HTTP mechanism itself lives in the workspace single source
//! `shadow_protocol::http` (contract 081): status parsing, chunked decoding
//! and the bounded read are shared with the mcp and hooks consumers. Only
//! `http://` URLs are supported in v1; TLS is out of scope for the script
//! bridge.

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
/// The connect and every read are bounded by the sandbox timeout (the
/// instruction-hook watchdog cannot interrupt a blocking native call —
/// without this bound a blackholed host would stall the Lua VM for the
/// OS-default connect timeout, far past the configured limit). A non-2xx
/// status is an error, not a body.
fn get_text(url: &str, timeout: Duration) -> Result<String, mlua::Error> {
    let to_runtime = |message: String| mlua::Error::RuntimeError(format!("{url}: {message}"));
    let response =
        shadow_protocol::http::request("GET", url, &[], None, timeout).map_err(to_runtime)?;
    if !(200..300).contains(&response.status) {
        return Err(mlua::Error::RuntimeError(format!(
            "{url}: HTTP status {}",
            response.status
        )));
    }
    Ok(String::from_utf8_lossy(&response.body).into_owned())
}
