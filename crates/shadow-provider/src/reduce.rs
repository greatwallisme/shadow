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
    // The payload-oversize family (contract 198): a 413 transport rejection
    // or a 400 media-size refusal types as RequestTooLarge so the main
    // loop's recovery arm can strip image parts and retry — a different
    // recovery than the token-gap compaction the PTL variant above feeds.
    // Only anchored bodies type (same discipline as the PTL anchors:
    // ordinary 400 bodies never classify); a 413 with an unrecognized body
    // stays a plain Upstream error.
    if matches!(status, 400 | 413)
        && (is_request_too_large(message) || is_media_size_error(message))
    {
        return ProviderError::RequestTooLarge {
            status,
            message: message.to_owned(),
        };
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

/// True when the error body matches a transport-oversize shape. The anchors
/// cover Anthropic's typed `request_too_large` (the official 413 error
/// type) and the generic gateway wordings a 413 body carries. Specific
/// enough that an unrelated 4xx body never classifies.
fn is_request_too_large(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("request_too_large")
        || lower.contains("request too large")
        || lower.contains("request entity too large")
        || lower.contains("payload too large")
}

/// True when a body is a media-size rejection: an image or PDF that exceeds
/// a per-item limit. Strip-retry territory — removing the image parts can
/// fix the request, token compaction cannot. The anchors are the
/// claude-code `isMediaSizeError` set (provider/src/errors.ts), kept
/// conjunction-guarded so ordinary bodies mentioning an image never
/// classify.
fn is_media_size_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    (lower.contains("image exceeds") && lower.contains("maximum"))
        || (lower.contains("image dimensions exceed") && lower.contains("many-image"))
        || (lower.contains("maximum of") && lower.contains("pdf pages"))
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

    #[test]
    fn test_request_too_large_typed_reduction() {
        // Family table (contract 198): the payload-oversize family types as
        // RequestTooLarge on 400/413 bodies carrying an oversize or
        // media-size anchor, across the three vendor families; anything
        // else keeps its plain Upstream shape.
        type Row<'a> = (&'a str, u16, &'a str);
        let typed: [Row; 4] = [
            // Anthropic 413: the official typed error body.
            (
                "anthropic-413",
                413,
                r#"{"type":"error","error":{"type":"request_too_large","message":"Request exceeds the maximum allowed number of bytes"}}"#,
            ),
            // OpenAI gateway oversize: the generic 413 wording.
            (
                "openai-413",
                413,
                "Request too large: your payload exceeds the maximum request size",
            ),
            // Anthropic media-size on 400: the image cap the strip-retry
            // recovery fixes (claude-code errors.ts same anchor).
            (
                "anthropic-image-400",
                400,
                "image exceeds 5 MB maximum: 5316852 bytes > 5242880 bytes",
            ),
            // Third vendor, same-shape 400 media wording (many-image
            // dimension cap).
            (
                "many-image-400",
                400,
                "image dimensions exceed 2000 pixels for many-image requests",
            ),
        ];
        for (vendor, status, body) in typed {
            match reduce_upstream_error(status, body) {
                ProviderError::RequestTooLarge {
                    status: got_status, ..
                } => assert_eq!(got_status, status, "{vendor} status mismatch"),
                other => panic!("{vendor}: expected RequestTooLarge, got {other:?}"),
            }
        }
        // Non-conforming inputs stay exactly as they were.
        let plain: [Row; 4] = [
            ("unanchored-413", 413, r#"{"error":"gateway exploded"}"#),
            (
                "non-4xx-anchored",
                500,
                "upstream says: request too large today",
            ),
            (
                "plain-400",
                400,
                r#"{"error":{"message":"field `model` is required"}}"#,
            ),
            ("image-mention-400", 400, "invalid image media_type field"),
        ];
        for (vendor, status, body) in plain {
            match reduce_upstream_error(status, body) {
                ProviderError::Upstream {
                    status: got_status, ..
                } => assert_eq!(got_status, status, "{vendor} status mismatch"),
                other => panic!("{vendor}: expected plain Upstream, got {other:?}"),
            }
        }
    }

    #[test]
    fn test_ptl_takes_precedence_over_oversize_anchors() {
        // A PTL body that happens to mention a size cap still reduces to the
        // typed PromptTooLong (the compaction layer owns the token gap): the
        // oversize family only catches bodies the PTL anchors reject.
        match reduce_upstream_error(
            400,
            "prompt is too long: 5 tokens > 4 maximum (payload too large)",
        ) {
            ProviderError::PromptTooLong { .. } => {}
            other => panic!("expected PromptTooLong, got {other:?}"),
        }
    }
}
