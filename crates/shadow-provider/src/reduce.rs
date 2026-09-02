//! Typed reduction of upstream error payloads into [`ProviderError`]
//! (contract 004 修订 2026-09-02): the prompt-too-long family is recognized
//! ONCE here so the compaction layer consumes a typed variant instead of
//! string-matching vendor error text (the three vendors word the 400
//! differently — the recognition table lives in this one function).

use crate::error::ProviderError;

/// Reduces an upstream error status + body into the typed
/// [`ProviderError`]: `PromptTooLong { used, limit }` for a 400 whose body
/// matches a known prompt-too-long shape, `Upstream { status, message }`
/// otherwise. Vendor shapes recognized:
///
/// - DeepSeek / OpenAI-compatible: `"this model's maximum context length is
///   N tokens. However, you requested M tokens ..."` (N = model limit,
///   M = request total) or the `context_length_exceeded` error code.
/// - Anthropic: `"prompt is too long: N tokens > M maximum tokens"` (N =
///   request total, M = model limit).
///
/// `used` (the request total) and `limit` (the model maximum) are populated
/// from the parsed numbers when the vendor shape is recognizable, `None`
/// otherwise — a non-parsing PTL body still classifies as PTL so the
/// compaction retry can fall back to the percentage drop instead of failing
/// the round.
#[must_use]
pub fn reduce_upstream_error(status: u16, message: &str) -> ProviderError {
    if status == 400 && is_prompt_too_long(message) {
        let (used, limit) = parse_ptl_numbers(message);
        return ProviderError::PromptTooLong { used, limit };
    }
    ProviderError::Upstream {
        status,
        message: message.to_owned(),
    }
}

/// True when the error body matches any known prompt-too-long shape. The
/// anchors are specific enough that ordinary 400 bodies (invalid field, bad
/// JSON, unknown model) never classify as PTL.
fn is_prompt_too_long(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("prompt is too long")
        || lower.contains("context_length_exceeded")
        || lower.contains("maximum context length")
}

/// Parses `(used, limit)` from the recognizable shapes. The OpenAI family
/// puts the model limit first (`maximum context length is N tokens ...
/// you requested M`), the Anthropic family puts the request total first
/// (`too long: N tokens > M maximum`). A body that matches an anchor but
/// carries no parseable number after it (a truncated/proxied body ending at
/// the anchor) yields `None` for that side (b5a00b6 review C3).
fn parse_ptl_numbers(message: &str) -> (Option<u64>, Option<u64>) {
    // Anthropic shape: "prompt is too long: <used> tokens > <limit> maximum".
    if let Some(rest) = message
        .find("prompt is too long: ")
        .map(|idx| &message[idx + "prompt is too long: ".len()..])
    {
        let used = leading_number(rest.trim_start());
        let limit = rest
            .find(" tokens > ")
            .and_then(|idx| leading_number(rest[idx + " tokens > ".len()..].trim_start()));
        return (used, limit);
    }
    // OpenAI shape: "maximum context length is <limit> tokens. However, you
    // requested <used> tokens".
    if let Some(rest) = message
        .find("maximum context length is ")
        .map(|idx| &message[idx + "maximum context length is ".len()..])
    {
        let limit = leading_number(rest.trim_start());
        let used = rest
            .find("requested ")
            .and_then(|idx| leading_number(rest[idx + "requested ".len()..].trim_start()));
        return (used, limit);
    }
    (None, None)
}

/// The first all-digit run at the start of `text` (skipping any leading
/// non-digits) as a number; `None` when `text` is empty or carries no digit
/// (a truncated body ending at an anchor — b5a00b6 review C3: this side
/// used to `expect` on `None` and panic inside the provider error path).
fn leading_number(text: &str) -> Option<u64> {
    let start = text.find(|c: char| c.is_ascii_digit())?;
    let tail = &text[start..];
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_anthropic_ptl_shape_parses_used_and_limit() {
        // Anthropic's exact wording (provider/errors.rs of the CC reference
        // documents the same regex): `prompt is too long: N tokens > M
        // maximum tokens`.
        let error = reduce_upstream_error(
            400,
            "Your API request includes a prompt that is too long. Invalid request: \
             prompt is too long: 1783549 tokens > 200000 maximum tokens",
        );
        match error {
            ProviderError::PromptTooLong { used, limit } => {
                assert_eq!(used, Some(1_783_549));
                assert_eq!(limit, Some(200_000));
            }
            other => panic!("expected PromptTooLong, got {other:?}"),
        }
    }

    #[test]
    fn test_openai_ptl_shape_parses_used_and_limit() {
        let error = reduce_upstream_error(
            400,
            "This model's maximum context length is 127872 tokens. However, you \
             requested 130000 tokens (1000 in the messages, 129000 in the \
             completion). Please reduce the length of the messages or completion.",
        );
        match error {
            ProviderError::PromptTooLong { used, limit } => {
                assert_eq!(used, Some(130_000));
                assert_eq!(limit, Some(127_872));
            }
            other => panic!("expected PromptTooLong, got {other:?}"),
        }
    }

    #[test]
    fn test_context_length_exceeded_code_classifies_without_numbers() {
        let error = reduce_upstream_error(
            400,
            r#"{"error":{"message":"...","type":"invalid_request_error","code":"context_length_exceeded"}}"#,
        );
        match error {
            ProviderError::PromptTooLong {
                used: None,
                limit: None,
            } => {}
            other => panic!("expected unnumbered PromptTooLong, got {other:?}"),
        }
    }

    #[test]
    fn test_non_ptl_400_stays_upstream() {
        let error =
            reduce_upstream_error(400, r#"{"error":{"message":"field `model` is required"}}"#);
        match error {
            ProviderError::Upstream { status, message } => {
                assert_eq!(status, 400);
                assert!(message.contains("`model`"));
            }
            other => panic!("expected Upstream, got {other:?}"),
        }
    }

    #[test]
    fn test_non_400_never_classifies_ptl() {
        // A PTL-shaped body on a non-400 status must NOT classify as PTL —
        // only a real 400 rejection means the request never ran.
        let error = reduce_upstream_error(500, "internal: prompt is too long cache");
        assert!(matches!(error, ProviderError::Upstream { status: 500, .. }));
    }

    #[test]
    fn test_truncated_body_ending_at_anchor_does_not_panic() {
        // A truncated/proxied 400 body may end exactly at a recognition
        // anchor (b5a00b6 review C3): the reduction must surface an
        // unnumbered PTL (the 20% fallback path), never panic.
        for body in [
            "invalid request: prompt is too long: ",
            "This model's maximum context length is ",
            "prompt is too long: 12345 tokens > ",
        ] {
            match reduce_upstream_error(400, body) {
                ProviderError::PromptTooLong { used, limit } => {
                    // Whatever numbers exist are the ones before the
                    // truncation; the panic-free verdict is the point.
                    let _ = (used, limit);
                }
                other => panic!("truncated body must stay PTL, got {other:?}"),
            }
        }
        // The exact truncated Anthropic tail parses the surviving number.
        match reduce_upstream_error(400, "prompt is too long: 12345 tokens > ") {
            ProviderError::PromptTooLong {
                used: Some(12_345),
                limit: None,
            } => {}
            other => panic!("surviving number parsed, got {other:?}"),
        }
    }

    #[test]
    fn test_prompt_too_long_typed_error() {
        // Family table (contract 004 修订 2026-09-02): every vendor's
        // prompt-too-long 400 reduces to the TYPED variant — the compaction
        // layer consumes the type, never error text.
        type PtlRow<'a> = (&'a str, u16, &'a str, Option<u64>, Option<u64>);
        let table: [PtlRow; 4] = [
            (
                "anthropic",
                400,
                "invalid request: prompt is too long: 1783549 tokens > 200000 maximum tokens",
                Some(1_783_549),
                Some(200_000),
            ),
            (
                "openai",
                400,
                "This model's maximum context length is 127872 tokens. However, \
                 you requested 130000 tokens (1000 in the messages, 129000 in the \
                 completion). Please reduce the length of the messages or completion.",
                Some(130_000),
                Some(127_872),
            ),
            (
                "code-only",
                400,
                r#"{"error":{"code":"context_length_exceeded"}}"#,
                None,
                None,
            ),
            (
                "non-ptl-400",
                400,
                r#"{"error":{"message":"field `model` is required"}}"#,
                None,
                None,
            ),
        ];
        for (vendor, status, body, used, limit) in table {
            match reduce_upstream_error(status, body) {
                ProviderError::PromptTooLong {
                    used: got_used,
                    limit: got_limit,
                } => {
                    assert_eq!(
                        vendor,
                        if used.is_some()
                            || limit.is_some()
                            || body.contains("context_length_exceeded")
                        {
                            vendor
                        } else {
                            "non-ptl-400-must-not-reach-this-arm"
                        }
                    );
                    assert_eq!(got_used, used, "{vendor} used mismatch");
                    assert_eq!(got_limit, limit, "{vendor} limit mismatch");
                }
                ProviderError::Upstream {
                    status: got_status, ..
                } if vendor == "non-ptl-400" => {
                    assert_eq!(got_status, 400, "non-PTL 400 keeps its status");
                }
                other => panic!("{vendor}: unexpected reduction {other:?}"),
            }
        }
    }
}
