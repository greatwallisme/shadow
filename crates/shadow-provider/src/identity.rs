//! Client-identity request headers (REQ-SHADOW-050).
//!
//! OpenCode Go asks callers to introduce themselves with their own
//! `User-Agent` and to send a stable `x-opencode-session` value per
//! conversation. The User-Agent is a client-level property installed on the
//! reqwest client; the session header is per REQUEST because `serve` shares
//! one provider across concurrent sessions, so a client-level header would
//! merge every conversation into one routing identity.
//!
//! The header name and the User-Agent text come from `shadow.toml`; this
//! module owns only the wire shape (`ses_<shadow session id>`) and the
//! application point so the three adapters cannot drift.

/// The prefix of the session-header value. The documented example is
/// `x-opencode-session: ses_...`; the shadow session id itself is a UUID v7.
pub const SESSION_ID_PREFIX: &str = "ses_";

/// The header value for one conversation.
#[must_use]
pub(crate) fn session_header_value(session_id: &str) -> String {
    format!("{SESSION_ID_PREFIX}{session_id}")
}

/// Adds the configured session header to one dispatch when BOTH the config
/// header name and the request's session id are present. No session id means
/// no header: a one-shot path without a conversation must not invent a
/// throwaway id (that would defeat routing stability).
pub(crate) fn apply_session_header(
    request: reqwest::RequestBuilder,
    header: Option<&str>,
    session_id: Option<&str>,
) -> reqwest::RequestBuilder {
    match (header, session_id) {
        (Some(header), Some(session_id)) => {
            request.header(header, session_header_value(session_id))
        }
        _ => request,
    }
}
