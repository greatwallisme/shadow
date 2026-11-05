//! The automatic session-title generator (contract 192).
//!
//! One side-channel LLM request on the SAME provider handle the main loop
//! streams on (no second provider instance), sent with the anti-pollution
//! flag so it never leaves a cache tail in the main conversation's cache
//! namespace (the 027 discipline the compaction summary shares). The input
//! is the conversation TAIL only — a title describes where the session
//! went, not its every byte (the CC `sessionTitle.ts` shape: tail-capped
//! input, short title, `user` rename always wins afterwards).

use std::sync::Arc;

use futures::StreamExt;
use shadow_provider::{ChatMessage, ChatRequest, Provider, ProviderChunk, ProviderError};

use crate::prompt::texts::SESSION_TITLE_PROMPT;

/// The transcript-tail cap for a title request, in characters (the CC
/// parity shape): the input is the collapsed conversation tail only.
const TITLE_INPUT_TAIL_CHARS: usize = 1000;

/// The longest title the cleaner keeps: at most seven words (CC's
/// "3-7 words" instruction shape) and never past this hard character cap
/// (a pathological single-word run cannot produce a 10_000-char title).
const TITLE_MAX_WORDS: usize = 7;
const TITLE_MAX_CHARS: usize = 60;

/// Collapses the conversation into the title request's input: the text of
/// every message joined newest-weighted (the TAIL survives the cap), all
/// whitespace runs collapsed to single spaces. Hosts call this once per
/// generated title; the cap keeps the side request bounded regardless of
/// session length.
#[must_use]
pub fn conversation_tail_text(messages: &[ChatMessage]) -> String {
    let parts: Vec<String> = messages
        .iter()
        .map(ChatMessage::content_text)
        .filter(|text| !text.trim().is_empty())
        .collect();
    let mut joined = parts.join(" ");
    joined = shadow_sanitize::collapse_whitespace(&joined);
    // 2026-09-25 review revision AG-12: the text reads CHRONOLOGICALLY
    // (oldest first) — the former reverse-then-truncate fed the model a
    // backwards conversation, which only worked because nothing asserted
    // readability. The cap now slices from the HEAD (dropping the oldest
    // prefix) so the newest message still survives verbatim at the end —
    // the same tail-capped input contract 192 requires, in readable order.
    let chars = joined.chars().count();
    if chars > TITLE_INPUT_TAIL_CHARS {
        let skip = chars - TITLE_INPUT_TAIL_CHARS;
        joined.chars().skip(skip).collect()
    } else {
        joined
    }
}

/// Generates one session title with a one-shot request on `provider`
/// (contract 192): the instruction prompts for a 3-7 word plain-text
/// title; the cleaner normalizes the reply. `Err` carries the provider's
/// redacted error surface (the caller stays silent by contract — a failed
/// title generation must never surface as a session event or a notice).
///
/// `session_id` is the conversation identity the request reports
/// (REQ-SHADOW-050): the title is generated FOR a conversation, so it rides
/// the same routing identity as that conversation's own turns.
///
/// # Errors
///
/// Returns the provider error text when the request fails or the answer
/// cleans to nothing.
pub async fn generate_session_title(
    provider: Arc<dyn Provider>,
    tail: &str,
    session_id: Option<&str>,
) -> Result<String, String> {
    let request = ChatRequest {
        model: provider.model().to_owned(),
        messages: vec![
            ChatMessage::text("system", SESSION_TITLE_PROMPT),
            ChatMessage::text("user", tail.to_owned()),
        ],
        tools: None,
        max_tokens: None,
        stream: true,
        // Anti-pollution (contract 027 face, shared with the compaction
        // summary): a title request writes no cache tail in the main
        // conversation's cache namespace.
        skip_cache_write: true,
        session_id: session_id.map(str::to_owned),
    };
    let mut streaming = super::stream_with_param_tolerance(&provider, &request, |_| {})
        .await
        .map_err(|e| match e {
            ProviderError::Upstream { status, message } => format!("provider {status}: {message}"),
            other => other.to_string(),
        })?;
    let mut raw = String::new();
    while let Some(chunk) = streaming.as_mut().next().await {
        match chunk {
            Ok(ProviderChunk::Text { text }) => raw.push_str(&text),
            // Reasoning / tool urges / terminal usage carry no title text.
            Ok(
                ProviderChunk::Usage { .. }
                | ProviderChunk::Reasoning { .. }
                | ProviderChunk::ToolCall { .. },
            ) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    clean_title(&raw).ok_or_else(|| "title reply was empty".to_owned())
}

/// Normalizes a model reply into a display title (contract 192): JSON
/// `{"title": "..."}` wrappers unwrap first (CC parity — the model may
/// answer in JSON despite a plain-text instruction), then surrounding
/// quotes strip, whitespace collapses, the reply truncates to seven words
/// / 60 chars. `None` when nothing display-worthy survives.
#[must_use]
pub fn clean_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let unwrapped = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .and_then(|value| {
            value
                .get("title")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| trimmed.to_owned());
    let collapsed = shadow_sanitize::collapse_whitespace(&unwrapped);
    let mut cleaned: String = collapsed
        .split(' ')
        .take(TITLE_MAX_WORDS)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TITLE_MAX_CHARS)
        .collect();
    // Trim one trailing clause of quote pairs the word split kept alive.
    cleaned = cleaned
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`')
        .to_owned();
    let title = cleaned.trim().to_owned();
    if title.is_empty() { None } else { Some(title) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_conversation_tail_keeps_the_tail_under_the_cap() {
        let head = "x".repeat(900);
        let tail = "y".repeat(900);
        let messages = vec![
            ChatMessage::text("user", head),
            ChatMessage::text("assistant", tail),
        ];
        let tail_text = conversation_tail_text(&messages);
        assert_eq!(tail_text.chars().count(), 1000);
        // Chronological (2026-09-25 AG-12): the text reads oldest-first and
        // the cap slices the OLDEST head — the newest message survives
        // verbatim at the end.
        assert!(tail_text.ends_with(&"y".repeat(900)));
        assert!(tail_text.starts_with('x'));
        assert!(!tail_text.contains(&"x".repeat(300)), "the old head is cut");
    }

    #[test]
    fn test_clean_title_strips_json_quotes_and_caps_words() {
        assert_eq!(
            clean_title("{\"title\": \"Fix the login bug\"}").as_deref(),
            Some("Fix the login bug")
        );
        assert_eq!(
            clean_title("  \"Investigate flaky watcher debounce race and more and more words\" ")
                .as_deref(),
            Some("Investigate flaky watcher debounce race and more"),
            "seven words max"
        );
        assert!(clean_title("   ").is_none());
        assert!(clean_title("{\"title\": \"\"}").is_none());
    }

    /// A provider that records the request it received and answers with a
    /// fixed title — the capture face for the request-shape assertions.
    #[derive(Debug)]
    struct RecordingTitleProvider {
        requests: std::sync::Mutex<Vec<ChatRequest>>,
    }

    impl RecordingTitleProvider {
        fn new() -> Self {
            Self {
                requests: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl Provider for RecordingTitleProvider {
        fn capability(&self) -> &shadow_provider::ProviderCapability {
            static CAP: std::sync::OnceLock<shadow_provider::ProviderCapability> =
                std::sync::OnceLock::new();
            CAP.get_or_init(shadow_provider::ProviderCapability::deepseek)
        }

        fn model(&self) -> &'static str {
            "title-model"
        }

        fn name(&self) -> &'static str {
            "recording-title"
        }

        fn stream_chat(
            &self,
            request: ChatRequest,
        ) -> futures::future::BoxFuture<'_, Result<shadow_provider::Streaming, ProviderError>>
        {
            self.requests.lock().expect("requests").push(request);
            let chunks = vec![
                Ok(ProviderChunk::Text {
                    text: "Fix the watcher race".to_owned(),
                }),
                Ok(ProviderChunk::Usage {
                    prompt_cache_hit_tokens: 0,
                    prompt_cache_miss_tokens: 10,
                    completion_tokens: 4,
                }),
            ];
            Box::pin(async move {
                Ok(Box::pin(futures::stream::iter(chunks)) as shadow_provider::Streaming)
            })
        }
    }

    #[tokio::test]
    async fn test_title_request_carries_session_id() {
        // REQ-SHADOW-050 (operator decision: internal one-shot requests carry
        // the SAME conversation id): the title is generated FOR a
        // conversation, so it reports that conversation's routing identity.
        let provider = Arc::new(RecordingTitleProvider::new());
        let title = generate_session_title(
            Arc::clone(&provider) as Arc<dyn Provider>,
            "hello there",
            Some("sess-title"),
        )
        .await
        .expect("title generates");
        assert_eq!(title, "Fix the watcher race");
        let requests = provider.requests.lock().expect("requests");
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].session_id.as_deref(),
            Some("sess-title"),
            "the title request reports the conversation identity"
        );
        assert!(
            requests[0].skip_cache_write,
            "the anti-pollution flag is unchanged"
        );
    }

    #[tokio::test]
    async fn test_title_request_without_session_id_reports_none() {
        // No conversation wired: the request reports nothing rather than
        // inventing an identity the upstream would route on.
        let provider = Arc::new(RecordingTitleProvider::new());
        generate_session_title(Arc::clone(&provider) as Arc<dyn Provider>, "hello", None)
            .await
            .expect("title generates");
        let requests = provider.requests.lock().expect("requests");
        assert_eq!(requests[0].session_id, None);
    }
}
