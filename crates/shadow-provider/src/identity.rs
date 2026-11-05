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
//! application points — both of them — so the three adapters cannot drift.

/// The prefix of the session-header value. The documented example is
/// `x-opencode-session: ses_...`; the shadow session id itself is a UUID v7.
pub const SESSION_ID_PREFIX: &str = "ses_";

/// The header value for one conversation.
#[must_use]
pub(crate) fn session_header_value(session_id: &str) -> String {
    format!("{SESSION_ID_PREFIX}{session_id}")
}

/// Installs the configured User-Agent on the shared client when (and only
/// when) one is configured: REQ-SHADOW-050 requires the header-sending face to
/// be single-source, so all three adapters call THIS instead of each writing
/// its own `builder.user_agent(...)` block. `None` leaves the client untouched,
/// which is the wire shape an unconfigured shadow always had.
pub(crate) fn apply_user_agent(
    builder: reqwest::ClientBuilder,
    user_agent: Option<&str>,
) -> reqwest::ClientBuilder {
    match user_agent {
        Some(user_agent) => builder.user_agent(user_agent),
        None => builder,
    }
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

#[cfg(test)]
mod tests {
    use super::{SESSION_ID_PREFIX, apply_session_header, apply_user_agent, session_header_value};

    #[test]
    fn test_session_header_value_uses_the_documented_shape() {
        assert_eq!(session_header_value("abc"), "ses_abc");
        assert!(session_header_value("abc").starts_with(SESSION_ID_PREFIX));
    }

    /// The headers one request builder would carry (client defaults merge at
    /// send time, so this reads the REQUEST-scope headers only).
    fn request_headers(header: Option<&str>, session: Option<&str>) -> Vec<(String, String)> {
        let client = apply_user_agent(reqwest::Client::builder(), None)
            .build()
            .expect("client builds");
        let request = apply_session_header(client.get("http://127.0.0.1:1/"), header, session)
            .build()
            .expect("request builds");
        request
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    String::from_utf8_lossy(value.as_bytes()).into_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn test_apply_user_agent_is_the_single_application_point() {
        // REQ-SHADOW-050 forbids three per-adapter copies of the User-Agent
        // block: the header-sending face must be one source. reqwest merges
        // client defaults only at SEND time, so the wire effect is proven by
        // each adapter's header test; what this guards is that no adapter
        // re-implements the application (a second copy is where the three
        // would drift apart).
        for (name, source) in [
            ("openai/mod.rs", include_str!("openai/mod.rs")),
            ("anthropic/mod.rs", include_str!("anthropic/mod.rs")),
            ("deepseek/mod.rs", include_str!("deepseek/mod.rs")),
        ] {
            assert!(
                source.contains("crate::identity::apply_user_agent(builder"),
                "{name} applies the User-Agent through the shared point"
            );
            assert!(
                !source.contains("builder.user_agent(")
                    && !source.contains(".user_agent(user_agent)"),
                "{name} must not keep its own User-Agent application"
            );
        }
    }

    #[test]
    fn test_apply_session_header_needs_both_halves() {
        // No session id means no header (never an invented id); a header name
        // without a session id is equally silent.
        assert!(
            !request_headers(Some("x-opencode-session"), None)
                .iter()
                .any(|(name, _)| name == "x-opencode-session")
        );
        assert!(
            !request_headers(None, Some("s1"))
                .iter()
                .any(|(name, _)| name == "x-opencode-session")
        );
        let both = request_headers(Some("x-opencode-session"), Some("s1"));
        assert!(
            both.iter()
                .any(|(name, value)| name == "x-opencode-session" && value == "ses_s1"),
            "{both:?}"
        );
    }
}
