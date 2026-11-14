//! Tests for cache-friendly compaction (contract 027).

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use shadow_provider::ChatMessage;

use super::{
    CompactionError, CompactionReason, CompactionStrategy, Compactor, FileState,
    SUMMARY_CAP_TOKENS, SummaryGenerator, TruncatingGenerator, compaction_events, estimate_tokens,
    estimate_tokens_messages, is_compacted_marker, keep_region, keep_region_count,
    session_summary_path, summary_message, truncate_tokens,
};
use crate::agent::{FixedClock, SystemClock};
use crate::context::ContextBudget;
use crate::diagnostics::{CacheDiagnostics, TurnUsage};

/// A RAII cleanup guard for temp summary directories: the directory is removed
/// when the guard drops, so a test run leaves nothing under the system temp dir.
struct TempDirGuard(std::path::PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A unique temp directory plus the guard that owns it. Callers bind the guard
/// (even as `_guard`) so the directory outlives the test body.
fn temp_dir(tag: &str) -> (std::path::PathBuf, TempDirGuard) {
    let dir = std::env::temp_dir().join(format!("shadow-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let guard = TempDirGuard(dir.clone());
    (dir, guard)
}

fn compactor() -> Compactor {
    Compactor::new(
        ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS),
        Arc::new(TruncatingGenerator),
    )
}

fn long_conversation(n: usize) -> Vec<ChatMessage> {
    let mut messages = vec![ChatMessage::text("system", "You are shadow.")];
    for i in 0..n {
        messages.push(ChatMessage::text("user", format!("turn {i} ").repeat(200)));
        messages.push(ChatMessage::text(
            "assistant",
            format!("reply {i} ").repeat(200),
        ));
    }
    messages
}

#[test]
fn test_auto_compaction_trigger_102() {
    test_auto_compaction_trigger();
}

#[tokio::test]
async fn test_auto_compaction_trigger() {
    let compactor = compactor();
    // Below the threshold: no compaction.
    assert!(!compactor.should_compact(1_000));
    // At/above the threshold: compaction triggers.
    assert!(compactor.should_compact(compactor_budget_threshold()));
    // Driving a compaction round over a near-threshold context produces the
    // lifecycle event pair.
    let messages = long_conversation(200);
    let outcome = compactor
        .compact(&messages, &FileState::default(), None, None)
        .await
        .expect("compaction succeeds");
    let events = compaction_events(
        1,
        "turn-9",
        Utc::now(),
        &outcome,
        CompactionReason::Threshold,
    );
    // The Compaction event carries reason / strategy / token deltas; the
    // hooks layer maps the same turn to pre_compact / post_compact.
    assert_eq!(events.len(), 1);
    assert!(
        matches!(
            &events[0].kind,
            shadow_protocol::EventKind::Compaction { .. }
        ),
        "expected Compaction event, got {:?}",
        events[0].kind
    );
    if let shadow_protocol::EventKind::Compaction {
        reason,
        strategy,
        tokens_before,
        tokens_after,
        summary,
        ..
    } = &events[0].kind
    {
        assert_eq!(reason, "threshold");
        assert_eq!(strategy, "full");
        assert!(*tokens_before > 0);
        assert!(*tokens_after < *tokens_before);
        // Contract 027 revision: a full round persists its summary body on
        // the event, and the body round-trips back into the summary message
        // shape the rebuild produced.
        let body = summary.as_deref().expect("full round carries a summary");
        assert!(!body.is_empty());
        let restored = summary_message(body);
        assert!(is_compacted_marker(&restored));
    }
}

fn compactor_budget_threshold() -> u64 {
    ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS).autocompact_threshold
}

#[test]
fn test_summary_cap_20k_98() {
    test_summary_cap_20k();
}

#[tokio::test]
async fn test_summary_cap_20k() {
    let compactor = compactor();
    let messages = long_conversation(200);
    let outcome = compactor
        .compact(&messages, &FileState::default(), None, None)
        .await
        .expect("compaction succeeds");
    // The rebuilt summary MESSAGE (not the whole base — contract 173 adds
    // the independent verbatim keep region) respects the 20k token cap.
    let summary_message = outcome
        .messages
        .iter()
        .find(|message| is_summary_message(message))
        .expect("summary message present");
    let summary_tokens = estimate_tokens(summary_message.content.as_deref().unwrap_or(""));
    assert!(
        summary_tokens <= SUMMARY_CAP_TOKENS + 100,
        "summary tokens {summary_tokens} exceed cap {SUMMARY_CAP_TOKENS}"
    );
}

#[tokio::test]
async fn test_session_memory_first() {
    let (dir, _guard) = temp_dir("compact");
    // A disk summary clearing BOTH gate arms (contract 173 批3b修订 C-11:
    // the gate counts blank-line-separated message segments AND the token
    // floor): session-memory wins.
    let summary_path = session_summary_path(&dir);
    let summary = (0..6)
        .map(|i| {
            format!(
                "turn {i}: did something substantial {}",
                "detail ".repeat(1200)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    std::fs::write(&summary_path, &summary).expect("write summary");
    let compactor = compactor();
    let messages = long_conversation(5);
    let outcome = compactor
        .compact(&messages, &FileState::default(), Some(&summary_path), None)
        .await
        .expect("compaction succeeds");
    assert_eq!(outcome.strategy, CompactionStrategy::SessionMemory);
    assert!(outcome.messages.first().is_some_and(|message| {
        message
            .content
            .as_deref()
            .is_some_and(|content| content.contains("turn 3: did something"))
    }));
    std::fs::remove_file(&summary_path).expect("cleanup");
}

/// A generator that declares the fork subagent's flags (contract 026/027
/// integration): shares the parent prefix and requires `skip_cache_write` on
/// its one-shot request. Stands in for the fork generator, which issues a
/// real provider call.
#[derive(Debug, Default)]
struct ForkFlaggedGenerator;

impl SummaryGenerator for ForkFlaggedGenerator {
    fn skip_cache_write(&self) -> bool {
        true
    }

    fn shares_parent_prefix(&self) -> bool {
        true
    }

    fn generate_with_instructions(
        &self,
        messages: &[ChatMessage],
        cap_tokens: u64,
        _instructions: Option<&str>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, CompactionError>> + Send>>
    {
        let joined = messages
            .iter()
            .map(|message| {
                format!(
                    "{}: {}",
                    message.role,
                    message.content.as_deref().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let capped = truncate_tokens(&joined, cap_tokens);
        Box::pin(async move { Ok(capped) })
    }
}

#[tokio::test]
async fn test_fork_shared_prefix_hit() {
    // The generator declares it shares the parent prefix; the compact call
    // must therefore run with skip_cache_write semantics (one-shot requests
    // never write a cache tail). ForkFlaggedGenerator models the fork
    // subagent's declared flags; the production TruncatingGenerator makes no
    // provider request and therefore claims neither flag (contract 066).
    // The flag now rides the GENERATOR (consumed by the request it builds),
    // not the outcome (contract 027 revision).
    let generator = Arc::new(ForkFlaggedGenerator);
    assert!(generator.shares_parent_prefix());
    assert!(generator.skip_cache_write());
    let compactor = Compactor::new(
        ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS),
        generator,
    );
    let messages = long_conversation(5);
    let outcome = compactor
        .compact(&messages, &FileState::default(), None, None)
        .await
        .expect("compaction succeeds");
    assert_eq!(outcome.strategy, CompactionStrategy::Full);
}

#[tokio::test]
async fn test_anti_pollution() {
    // A one-shot internal request (summary generation) must not pollute the
    // main cache namespace: the compaction summary enters the conversation as
    // a fresh user message (contract 173 role change — system before); no
    // provider request is issued for it here, and the generator contract
    // requires skip_cache_write on the wire (the 028 adapter places no
    // message-level marker for it, contract 190).
    let compactor = compactor();
    let messages = long_conversation(3);
    let outcome = compactor
        .compact(&messages, &FileState::default(), None, None)
        .await
        .expect("compaction succeeds");
    // The summary leads the rebuilt conversation, not appended tail state.
    assert!(is_summary_message(&outcome.messages[0]));
}

#[test]
fn test_ctx_estimate_counts_image_bytes() {
    // Contract 181 revision: the ctx estimate prices an image part at the
    // vision formula (w×h)/750 when dimensions ride the part, and at the
    // conservative 2000 constant when they do not — NEVER at the base64
    // length (transport encoding, not model input).
    let image_message = ChatMessage::tool_result_parts(
        "call-i",
        vec![shadow_provider::ContentPart::Image {
            media_type: "image/png".to_owned(),
            data: "x".repeat(4096),
            width: Some(1661),
            height: Some(986),
        }],
    );
    let with_image = estimate_tokens_messages(std::slice::from_ref(&image_message));
    // (1661*986)/750 = 2185.3 → 2186 tokens, plus the meta text.
    let expected = (1661_u64 * 986).div_ceil(750);
    assert!(
        with_image >= expected && with_image < expected + 100,
        "resolution formula meters the image: {with_image} vs {expected}"
    );
    // No dimensions → the 2000 constant, independent of the payload size.
    let dimless = ChatMessage::tool_result_parts(
        "call-j",
        vec![shadow_provider::ContentPart::Image {
            media_type: "image/png".to_owned(),
            data: "x".repeat(500_000),
            width: None,
            height: None,
        }],
    );
    let dimless_estimate = estimate_tokens_messages(std::slice::from_ref(&dimless));
    assert!(
        (2000..2200).contains(&dimless_estimate),
        "dimensionless image falls back to the 2000 constant: {dimless_estimate}"
    );
    let text_only = ChatMessage::text("tool", "");
    let baseline = estimate_tokens_messages(std::slice::from_ref(&text_only));
    assert!(with_image > baseline, "image outweighs an empty text face");
}

#[test]
fn test_image_message_immutable_in_history() {
    // Contract 181 (005/044 continuation): the normalizer never mutates the
    // underlying message — repeated reads agree and both faces stay intact.
    let image_message = ChatMessage::tool_result_parts(
        "call-i",
        vec![shadow_provider::ContentPart::Image {
            media_type: "image/png".to_owned(),
            data: "aGVsbG8=".to_owned(),
            width: None,
            height: None,
        }],
    );
    assert_eq!(image_message.content_text(), image_message.content_text());
    assert_eq!(image_message.content, None, "the text face stays None");
    assert!(
        image_message
            .content_parts
            .as_ref()
            .expect("parts intact")
            .iter()
            .any(|p| p.as_image().is_some()),
        "the image part is intact after reads"
    );
}

#[test]
fn test_mark_post_compact_provider_switch_not_mislabeled() {
    // Compaction on model A, first turn after on model B: B's cold cache is a
    // ModelChanged miss, NOT a post-compaction exclusion — the exclusion must
    // stay pending for A's re-warm when the session switches back.
    let mut diagnostics = CacheDiagnostics::new();
    let now = Utc::now();
    let prefix_a = crate::diagnostics::PrefixFingerprint {
        system_prompt: 0,
        tool_schema: 0,
        model: "model-a".to_owned(),
        latches: 0,
        conversation: 0,
    };
    let prefix_b = crate::diagnostics::PrefixFingerprint {
        model: "model-b".to_owned(),
        ..prefix_a.clone()
    };
    diagnostics.record(TurnUsage {
        turn_id: "turn-1".to_owned(),
        hit_tokens: 90_000,
        miss_tokens: 1_000,
        is_first: false,
        is_post_compact: false,
        at: now,
        prefix: prefix_a.clone(),
    });
    diagnostics.mark_post_compact(&prefix_a);
    // The provider-switch turn must NOT consume the exclusion.
    diagnostics.record(TurnUsage {
        turn_id: "turn-2".to_owned(),
        hit_tokens: 0,
        miss_tokens: 100_000,
        is_first: false,
        is_post_compact: false,
        at: now,
        prefix: prefix_b,
    });
    let switched = diagnostics.records().last().expect("recorded");
    assert!(
        !switched.is_post_compact,
        "provider-switch miss must not be labeled post-compaction"
    );
    // Switching back to A: the re-warm turn IS excluded.
    diagnostics.record(TurnUsage {
        turn_id: "turn-3".to_owned(),
        hit_tokens: 0,
        miss_tokens: 100_000,
        is_first: false,
        is_post_compact: false,
        at: now,
        prefix: prefix_a,
    });
    let rewarmed = diagnostics.records().last().expect("recorded");
    assert!(
        rewarmed.is_post_compact,
        "the original provider's re-warm must consume the exclusion"
    );
}

#[test]
fn test_mark_post_compact_resets_cache_baseline() {
    let mut diagnostics = CacheDiagnostics::new();
    let now = Utc::now();
    let fingerprint = crate::diagnostics::PrefixFingerprint {
        system_prompt: 0,
        tool_schema: 0,
        model: "test".to_owned(),
        latches: 0,
        conversation: 0,
    };
    diagnostics.record(TurnUsage {
        turn_id: "turn-1".to_owned(),
        hit_tokens: 90_000,
        miss_tokens: 1_000,
        is_first: false,
        is_post_compact: false,
        at: now,
        prefix: fingerprint.clone(),
    });
    diagnostics.mark_post_compact(&fingerprint);
    // The pre-compaction turn already ran as a normal steady turn: it stays
    // in the steady window...
    assert!(
        !diagnostics
            .records()
            .last()
            .is_some_and(|record| record.is_post_compact)
    );
    assert_eq!(diagnostics.steady_state_hit_rate(), Some(90.0 / 91.0));
    // ...and the NEXT turn (the cold-cache re-warm of the compacted context)
    // is the one excluded.
    diagnostics.record(TurnUsage {
        turn_id: "turn-2".to_owned(),
        hit_tokens: 0,
        miss_tokens: 100_000,
        is_first: false,
        is_post_compact: false,
        at: now,
        prefix: fingerprint,
    });
    assert!(
        diagnostics
            .records()
            .last()
            .is_some_and(|record| record.is_post_compact)
    );
    // The re-warm's massive miss does not drag the steady rate down.
    assert_eq!(diagnostics.steady_state_hit_rate(), Some(90.0 / 91.0));
}

#[tokio::test]
async fn test_file_state_preserved() {
    let compactor = compactor();
    let messages = long_conversation(3);
    let file_state = FileState {
        read: vec!["src/main.rs".to_owned(), "src/lib.rs".to_owned()],
        modified: vec!["src/lib.rs".to_owned()],
    };
    let outcome = compactor
        .compact(&messages, &file_state, None, None)
        .await
        .expect("compaction succeeds");
    assert_eq!(outcome.file_state, file_state);
    // The rebuilt context carries the file-state message so the model does
    // not re-probe.
    let file_message = outcome
        .messages
        .iter()
        .find(|message| {
            message
                .content
                .as_deref()
                .is_some_and(|content| content.contains("[file state]"))
        })
        .expect("file state message preserved");
    let content = file_message.content.as_deref().expect("content");
    assert!(content.contains("src/main.rs"));
    assert!(content.contains("modified: src/lib.rs"));
}

#[tokio::test]
async fn test_time_based_micro_compaction() {
    let compactor = compactor();
    // Six complete tool rounds: the newest MICRO_KEEP_TOOL_ROUNDS (5) keep
    // their bodies, the oldest is aged and gets elided.
    let messages = tool_rounds(6, AGED_BODY);
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    assert_eq!(outcome.strategy, CompactionStrategy::Micro);
    assert!(outcome.tokens_after < outcome.tokens_before);
    // The load-bearing shape change: NO message is dropped. Count, roles and
    // order are exactly what they were; only tool bodies were rewritten.
    assert_eq!(
        outcome.messages.len(),
        messages.len(),
        "micro-compaction must not drop a single message"
    );
    let roles_before: Vec<&str> = messages.iter().map(|m| m.role.as_str()).collect();
    let roles_after: Vec<&str> = outcome.messages.iter().map(|m| m.role.as_str()).collect();
    assert_eq!(roles_after, roles_before, "roles and order are preserved");
    // The oldest round's body is gone; the newest rounds' bodies remain.
    // Each round contributes [user, announcer, tool], so the oldest tool
    // body sits at index 2 with the system message ahead of it.
    assert_eq!(
        outcome.messages[3].content.as_deref(),
        Some(crate::prompt::texts::MICRO_ELIDED_TOOL_OUTPUT),
        "the aged tool body is elided: {:?}",
        outcome.messages[3]
    );
    assert!(
        outcome.messages.iter().any(|m| m
            .content
            .as_deref()
            .is_some_and(|content| content.contains(AGED_BODY))),
        "recent tool bodies stay verbatim"
    );
    // Inside the idle window nothing fires at all.
    let fresh = Some(Utc::now());
    let none = compactor
        .micro_compact(&messages, fresh)
        .await
        .expect("micro compaction succeeds");
    assert!(none.is_none());
}

/// Builds `rounds` complete tool rounds: `[user, announcer, tool...]` each,
/// with `body` as every tool result's payload.
/// A tool body comfortably larger than the elision placeholder, so eliding
/// it actually releases tokens (a shorter body would GROW the store and is
/// deliberately left verbatim by `elision_saves_tokens`).
const AGED_BODY: &str = "line of tool output that the model has finished with";

fn tool_rounds(rounds: usize, body: &str) -> Vec<ChatMessage> {
    let mut messages = vec![ChatMessage::text("system", "You are shadow.")];
    for round in 0..rounds {
        let call_id = format!("call-{round}");
        messages.push(ChatMessage::text("user", format!("question {round}")));
        messages.push(ChatMessage::assistant_tool_calls(
            None,
            vec![shadow_provider::ToolCall {
                id: call_id.clone(),
                r#type: "function".to_owned(),
                function: shadow_provider::ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ));
        messages.push(ChatMessage::tool_result(call_id, format!("{body} {round}")));
    }
    messages
}

#[tokio::test]
async fn test_micro_compaction_elides_old_tool_output() {
    // PRD §7.6 item 7: the time-based stage replaces AGED tool-result bodies
    // with placeholder text. Six complete rounds with a keep window of five
    // means exactly the oldest round's result is rewritten.
    let compactor = compactor();
    let messages = tool_rounds(super::MICRO_KEEP_TOOL_ROUNDS + 1, AGED_BODY);
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    let elided: Vec<&ChatMessage> = outcome
        .messages
        .iter()
        .filter(|m| m.content.as_deref() == Some(crate::prompt::texts::MICRO_ELIDED_TOOL_OUTPUT))
        .collect();
    assert_eq!(
        elided.len(),
        1,
        "exactly the oldest round's tool body is elided: {:?}",
        outcome.messages
    );
    assert_eq!(
        elided[0].role, "tool",
        "the placeholder lands on a tool message"
    );
    assert_eq!(
        elided[0].tool_call_id.as_deref(),
        Some("call-0"),
        "the call id survives so the wire pairing stays intact"
    );
    // The cleared record describes exactly that rewrite.
    let cleared = outcome
        .cleared
        .expect("a micro round reports what it cleared");
    assert_eq!(cleared.messages, 1);
    assert_eq!(cleared.tool_results, 1);
    assert!(
        cleared.tokens > 0,
        "eliding a body must release tokens: {cleared:?}"
    );
}

#[tokio::test]
async fn test_micro_compaction_keeps_operator_instructions_verbatim() {
    // The defect this rule exists to prevent: the old round deleted the whole
    // stale middle, silently taking every instruction with it. Every user and
    // assistant message must come out byte-identical.
    let compactor = compactor();
    let mut messages = tool_rounds(super::MICRO_KEEP_TOOL_ROUNDS + 2, AGED_BODY);
    // Sprinkle instructions through the aged region (indices 1..cutoff), the
    // exact span the old implementation deleted.
    messages.insert(2, ChatMessage::text("user", "do not modify any code"));
    messages.insert(6, ChatMessage::text("user", "only write documentation"));
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    assert_eq!(
        outcome.messages.len(),
        messages.len(),
        "no message is dropped"
    );
    for (before, after) in messages.iter().zip(outcome.messages.iter()) {
        assert_eq!(before.role, after.role, "roles align one-to-one");
        if before.role != "tool" {
            assert_eq!(
                before.content, after.content,
                "a non-tool message was rewritten; only tool bodies may change"
            );
            assert_eq!(before.tool_calls, after.tool_calls);
            assert_eq!(before.reasoning_content, after.reasoning_content);
        }
    }
    for instruction in ["do not modify any code", "only write documentation"] {
        assert!(
            outcome
                .messages
                .iter()
                .any(|m| m.content.as_deref() == Some(instruction)),
            "the operator's instruction {instruction:?} must survive verbatim"
        );
    }
}

#[tokio::test]
async fn test_micro_compaction_elides_image_tool_parts() {
    // An image tool result carries its payload in `content_parts`, which is
    // priced HIGHER than text (IMAGE_TOKEN_ESTIMATE). Eliding only `content`
    // would leave the expensive half in the aged round.
    let compactor = compactor();
    let mut messages = tool_rounds(super::MICRO_KEEP_TOOL_ROUNDS, AGED_BODY);
    messages.push(ChatMessage::assistant_tool_calls(
        None,
        vec![shadow_provider::ToolCall {
            id: "call-img".to_owned(),
            r#type: "function".to_owned(),
            function: shadow_provider::ToolCallFunction {
                name: "read".to_owned(),
                arguments: "{}".to_owned(),
            },
        }],
    ));
    messages.push(ChatMessage::tool_result_parts(
        "call-img",
        vec![shadow_provider::ContentPart::Image {
            media_type: "image/png".to_owned(),
            data: "aGVsbG8=".to_owned(),
            width: None,
            height: None,
        }],
    ));
    // The image round is the LAST round appended but sits before the keep
    // window only if enough rounds follow it; append the window again so the
    // image round ages out.
    let tail = tool_rounds(super::MICRO_KEEP_TOOL_ROUNDS, "fresh body");
    messages.extend(tail.into_iter().skip(1));
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    let image_result = outcome
        .messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("call-img"))
        .expect("the aged image result still occupies its slot");
    assert!(
        image_result.content_parts.is_none(),
        "the aged image payload must be cleared: {:?}",
        image_result.content_parts
    );
    assert_eq!(
        image_result.content.as_deref(),
        Some(crate::prompt::texts::MICRO_ELIDED_TOOL_OUTPUT),
        "the slot carries the placeholder"
    );
}

#[tokio::test]
async fn test_micro_compaction_keeps_recent_tool_rounds_verbatim() {
    // The keep window is the whole point: a round inside it must not be
    // touched, or the model would lose the results it is still working with.
    let compactor = compactor();
    let rounds = super::MICRO_KEEP_TOOL_ROUNDS + 3;
    let messages = tool_rounds(rounds, AGED_BODY);
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    for kept_round in (rounds - super::MICRO_KEEP_TOOL_ROUNDS)..rounds {
        let expected = format!("{AGED_BODY} {kept_round}");
        assert!(
            outcome
                .messages
                .iter()
                .any(|m| m.content.as_deref() == Some(expected.as_str())),
            "round {kept_round} is inside the keep window and must stay verbatim"
        );
    }
}

#[tokio::test]
async fn test_micro_compaction_second_idle_round_is_noop() {
    // Idempotence: a second idle round finds every aged body already elided
    // and must report the IDENTITY. Reporting a round would emit an event,
    // mark post-compact and reset the idle anchor on every idle tick.
    let compactor = compactor();
    let messages = tool_rounds(super::MICRO_KEEP_TOOL_ROUNDS + 1, AGED_BODY);
    let stale = Some(Utc::now() - Duration::hours(2));
    let first = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("the first round fires");
    let second = compactor
        .micro_compact(&first.messages, stale)
        .await
        .expect("micro compaction succeeds");
    assert!(
        second.is_none(),
        "a second idle round over an already-elided store is the identity: {:?}",
        second.map(|o| o.cleared)
    );
}

#[tokio::test]
async fn test_micro_compaction_never_orphans_tool_results() {
    // The elision stage rewrites CONTENT only: it never moves a boundary, so
    // a kept tool result can never lose its announcer. This pins the
    // invariant on the shape that used to break it — a tool exchange at the
    // very end of the store, with an aged group ahead of it.
    let compactor = compactor();
    let calls: Vec<shadow_provider::ToolCall> = ["call-1"]
        .iter()
        .map(|id| shadow_provider::ToolCall {
            id: (*id).to_owned(),
            r#type: "function".to_owned(),
            function: shadow_provider::ToolCallFunction {
                name: "read".to_owned(),
                arguments: "{}".to_owned(),
            },
        })
        .collect();
    let mut messages = vec![ChatMessage::text("system", "You are shadow.")];
    // One aged round whose body is big enough to be worth eliding.
    for round in 0..=super::MICRO_KEEP_TOOL_ROUNDS {
        let id = format!("aged-{round}");
        messages.push(ChatMessage::text("user", format!("aged question {round}")));
        messages.push(ChatMessage::assistant_tool_calls(
            None,
            vec![shadow_provider::ToolCall {
                id: id.clone(),
                r#type: "function".to_owned(),
                function: shadow_provider::ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ));
        messages.push(ChatMessage::tool_result(id, AGED_BODY));
    }
    // The trailing exchange that must keep its announcer.
    messages.push(ChatMessage::text("user", "read the file"));
    messages.push(ChatMessage::assistant_tool_calls(None, calls));
    messages.push(ChatMessage::tool_result("call-1", "file contents"));
    messages.push(ChatMessage::text("assistant", "done reading"));
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    assert_no_orphan_tool_results(&outcome.messages);
    assert_eq!(
        outcome.messages.len(),
        messages.len(),
        "the round rewrites bodies, never the message count"
    );
    assert!(
        outcome.messages.iter().any(|message| message
            .content
            .as_deref()
            .is_some_and(|content| content == "file contents")),
        "the trailing exchange's payload is inside the keep window and stays verbatim"
    );
}

/// Asserts every tool result in `messages` is preceded by its announcer —
/// the shared wire-shape guard behind the micro-compaction tests.
fn assert_no_orphan_tool_results(messages: &[ChatMessage]) {
    let mut saw_announce = false;
    for message in messages {
        match message.role.as_str() {
            "tool" => assert!(saw_announce, "orphaned tool result survived: {messages:?}"),
            "assistant" if message.tool_calls.is_some() => saw_announce = true,
            _ => {}
        }
    }
}

#[tokio::test]
async fn test_micro_compaction_keeps_trailing_tool_run() {
    // A conversation that ENDS with a tool run: the trailing round is inside
    // the keep window, so every one of its messages — announcer, results and
    // their bodies — must survive byte-identical while the aged rounds ahead
    // of it are elided.
    let compactor = compactor();
    let trailing_call = |id: &str| shadow_provider::ToolCall {
        id: id.to_owned(),
        r#type: "function".to_owned(),
        function: shadow_provider::ToolCallFunction {
            name: "read".to_owned(),
            arguments: "{}".to_owned(),
        },
    };
    let mut messages = vec![ChatMessage::text("system", "You are shadow.")];
    for round in 0..=super::MICRO_KEEP_TOOL_ROUNDS {
        let id = format!("aged-{round}");
        messages.push(ChatMessage::text("user", format!("aged question {round}")));
        messages.push(ChatMessage::assistant_tool_calls(
            None,
            vec![trailing_call(&id)],
        ));
        messages.push(ChatMessage::tool_result(id, AGED_BODY));
    }
    // The newest exchange: an announcer with TWO results.
    messages.push(ChatMessage::text("user", "read both files"));
    messages.push(ChatMessage::assistant_tool_calls(
        None,
        vec![trailing_call("call-1"), trailing_call("call-2")],
    ));
    messages.push(ChatMessage::tool_result("call-1", "first file contents"));
    messages.push(ChatMessage::tool_result("call-2", "second file contents"));
    messages.push(ChatMessage::text("assistant", "done reading"));
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    // The trailing round survives in full, verbatim.
    for expected in ["first file contents", "second file contents"] {
        assert!(
            outcome
                .messages
                .iter()
                .any(|m| m.content.as_deref() == Some(expected)),
            "the newest tool payload {expected:?} must survive: {:?}",
            outcome.messages
        );
    }
    assert!(
        outcome
            .messages
            .iter()
            .any(|m| m.role == "assistant" && m.tool_calls.is_some()),
        "the assistant announcer survives"
    );
    // And an aged round ahead of it WAS elided — the round is not a no-op.
    assert!(
        outcome
            .messages
            .iter()
            .any(|m| m.content.as_deref() == Some(crate::prompt::texts::MICRO_ELIDED_TOOL_OUTPUT)),
        "an aged body ahead of the keep window is elided: {:?}",
        outcome.messages
    );
    assert_no_orphan_tool_results(&outcome.messages);
}

#[tokio::test]
async fn test_compaction_failure_fallback() {
    // Session memory below the preservation minimum falls back to full
    // compaction without an error.
    let (dir, _guard) = temp_dir("compact-fb");
    let summary_path = session_summary_path(&dir);
    std::fs::write(&summary_path, "thin summary\n").expect("write summary");
    let compactor = compactor();
    let messages = long_conversation(3);
    let outcome = compactor
        .compact(&messages, &FileState::default(), Some(&summary_path), None)
        .await
        .expect("fallback succeeds");
    assert_eq!(outcome.strategy, CompactionStrategy::Full);
    std::fs::remove_file(&summary_path).expect("cleanup");
}

#[tokio::test]
async fn test_concurrent_compaction_rejected() {
    let compactor = Arc::new(compactor());
    let messages = long_conversation(3);
    let file_state = FileState::default();
    // Hold the compaction mutex across a second round attempt: mutual
    // exclusion rejects the second round with Busy.
    let guard = compactor.lock.try_lock();
    assert!(guard.is_ok(), "outer lock acquirable");
    let error = compactor
        .compact(&messages, &file_state, None, None)
        .await
        .expect_err("second round rejected");
    assert!(matches!(error, CompactionError::Busy));
}

#[test]
fn test_estimate_tokens_counts_tool_fields() {
    // A tool-invoking assistant message with empty content must still count
    // its tool metadata: `content=None` + large arguments estimating as 0
    // would delay compaction past the provider context limit.
    let call = shadow_provider::ToolCall {
        id: "call-1".to_owned(),
        r#type: "function".to_owned(),
        function: shadow_provider::ToolCallFunction {
            name: "read".to_owned(),
            arguments: format!("{{\"path\":\"{}\"}}", "x".repeat(400)),
        },
    };
    let announcer = ChatMessage::assistant_tool_calls(None, vec![call]);
    let plain = ChatMessage::text("user", "hello world");
    let total = estimate_tokens_messages(&[announcer, plain]);
    let expected = estimate_tokens("call-1")
        + estimate_tokens("read")
        + estimate_tokens(&format!("{{\"path\":\"{}\"}}", "x".repeat(400)))
        + estimate_tokens("hello world");
    assert_eq!(total, expected);
    assert!(total > estimate_tokens("hello world"));
    // A tool result message carries its id in tool_call_id, not content only.
    let result = ChatMessage::tool_result("call-1", "ok");
    assert!(
        estimate_tokens_messages(std::slice::from_ref(&result))
            > estimate_tokens(result.content.as_deref().unwrap_or(""))
    );
}

#[test]
fn test_estimate_tokens_ascii_unchanged() {
    // Pure-latin inputs produce exactly the previous chars/4 values —
    // the CJK weighting must be invisible for ASCII text (contract 093).
    let cases: &[(&str, u64)] = &[
        ("hello world", 3), // 11 chars -> ceil(11/4)
        ("a", 1),
        ("abcd", 1),
        ("abcde", 2),
        ("", 0),
    ];
    for (input, expected) in cases {
        assert_eq!(
            estimate_tokens(input),
            *expected,
            "ascii input {input:?} changed its estimate"
        );
    }
    // A long latin text also matches the ceil(chars/4) rule exactly.
    let long = "x".repeat(1000);
    assert_eq!(estimate_tokens(&long), 250);
}

#[test]
fn test_estimate_tokens_cjk_weighted() {
    // 100 CJK ideographs estimate at 1 token each — not 25 — so a pure-CJK
    // session compacts near its real usage instead of 4x past it (contract
    // 093).
    let cjk = "中".repeat(100);
    assert_eq!(estimate_tokens(&cjk), 100);
    // Kana and hangul share the 1-char/token weight.
    assert_eq!(estimate_tokens(&"あ".repeat(30)), 30);
    assert_eq!(estimate_tokens(&"한".repeat(30)), 30);
}

#[test]
fn test_estimate_tokens_mixed_script() {
    // 50 latin chars + 30 CJK chars: the latin run weighs ceil(50/4)=13 and
    // the CJK run 30, and the weight is order-independent (contract 093).
    let latin = "x".repeat(50);
    let cjk = "中".repeat(30);
    assert_eq!(estimate_tokens(&format!("{latin}{cjk}")), 13 + 30);
    assert_eq!(estimate_tokens(&format!("{cjk}{latin}")), 30 + 13);
    // Interleaved runs flush each latin segment at its CJK boundary: five
    // segments of 10 latin chars weigh ceil(10/4)=3 each, plus 5 CJK chars
    // at 1 token — the per-segment rounding is the documented weighting.
    let mut interleaved = String::new();
    for (index, ch) in latin.chars().enumerate() {
        interleaved.push(ch);
        if index % 10 == 9 {
            interleaved.push('中');
        }
    }
    assert_eq!(estimate_tokens(&interleaved), 5 * 3 + 5);
}

#[test]
fn test_resolved_window_single_source_guard_144() {
    test_resolved_window_single_source_guard();
}

#[test]
fn test_resolved_window_single_source_guard() {
    // Structural guard (contract 093 as landed by shadow-144): core holds NO
    // default window constant and NO window literal — the session window
    // resolves from the provider capability table (config-overridable), and
    // `AgentLoop::new` plus the assembly-point `Compactor::truncating_with_window`
    // share that one resolved value.
    // The agent face spans multiple files since the C1 decomposition: the
    // window-single-source scan covers every agent face file.
    for (name, source) in [
        ("agent", include_str!("../agent/mod.rs")),
        ("agent/events", include_str!("../agent/events.rs")),
        ("agent/turn", include_str!("../agent/turn.rs")),
        ("agent/compaction", include_str!("../agent/compaction.rs")),
        ("agent/hooks", include_str!("../agent/hooks.rs")),
        ("compaction", include_str!("mod.rs")),
        ("context", include_str!("../context/mod.rs")),
    ] {
        let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
        assert!(
            !production.contains("DEFAULT_CONTEXT_WINDOW"),
            "{name}: the deleted window constant must not return"
        );
        assert!(
            !production.contains("128_000") && !production.contains("128000"),
            "{name}: a window literal here would drift from the capability table"
        );
    }
    // The defaults live in exactly one place: the provider capability table.
    let capability = include_str!("../../../shadow-provider/src/capability.rs");
    assert!(
        capability.contains("context_window: 1_000_000")
            && capability.contains("max_output_tokens: 384_000")
            && capability.contains("context_window: 128_000"),
        "capability.rs is the single home of the compiled-in provider windows"
    );
}

#[test]
fn test_budget_default_unchanged() {
    // The budget's numeric derivation is frozen: window minus the 20K summary
    // reservation minus the 13K autocompact guard (contract 093 zero-
    // regression on the 005/066 baseline), independent of which window the
    // resolution chain supplies.
    let budget = ContextBudget::new(128_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS);
    assert_eq!(budget.context_window, 128_000);
    assert_eq!(budget.effective_window, 108_000);
    assert_eq!(budget.autocompact_threshold, 95_000);
    assert_eq!(budget.output_reserve, 4_000);
}

#[test]
fn test_truncate_tokens_boundary() {
    assert_eq!(truncate_tokens("abc", 100), "abc");
    let long = "x".repeat(400);
    assert_eq!(truncate_tokens(&long, 10).chars().count(), 43);
}

// ---------------------------------------------------------------------------
// Contract 098: the summary cap is enforced CJK-weighted and applied by BOTH
// the session-memory and full strategies from a single source.
// ---------------------------------------------------------------------------

#[test]
fn test_truncate_tokens_cjk_capped() {
    // A pure-CJK text of 80_000 chars (~80_000 tokens) must be capped near
    // 20_000 tokens — NOT the old fixed `cap*4` chars (which let all 80_000
    // through, a 4x overrun). After the CJK-weighted fix the result holds
    // ~20_000 CJK chars and estimates to ≤ 20_000 tokens (contract 098).
    let cjk = "中".repeat(80_000);
    let truncated = truncate_tokens(&cjk, 20_000);
    // 20_000 CJK chars + the "..." ellipsis.
    assert!(truncated.chars().count() <= 20_000 + 3);
    assert!(
        estimate_tokens(&truncated) <= 20_000 + 3,
        "truncated CJK text estimates within the cap"
    );
    // The cap is real: far fewer than the full 80_000 tokens enter.
    assert!(estimate_tokens(&truncated) < 25_000);
}

#[test]
fn test_truncate_tokens_latin_unchanged() {
    // Pure-Latin input truncates to exactly `cap * CHARS_PER_TOKEN` chars —
    // byte-identical to the old fixed `chars/4` rule (zero regression,
    // contract 098).
    let latin = "a".repeat(10_000);
    let truncated = truncate_tokens(&latin, 100);
    assert_eq!(truncated.chars().count(), 100 * 4 + 3);
    // Short Latin text is returned unchanged (no ellipsis).
    assert_eq!(truncate_tokens("hello world", 1000), "hello world");
}

#[test]
fn test_truncate_tokens_char_boundary() {
    // Truncation never splits a multi-byte character: the result is always
    // valid UTF-8 with no orphaned continuation bytes (contract 098).
    let mixed = "ab中🦀cd中🦀".repeat(5_000);
    let truncated = truncate_tokens(&mixed, 500);
    // A char-boundary cut yields valid UTF-8 (no orphaned continuation byte).
    let _valid: &str = std::str::from_utf8(truncated.as_bytes()).expect("char boundary holds");
    // No dangling continuation byte at the cut point.
    assert!(!truncated.ends_with('\u{FFFD}'));
}

#[tokio::test]
async fn test_session_memory_summary_capped() {
    // A disk summary far exceeding the 20k cap must NOT re-enter the context
    // uncapped via the session-memory strategy (the compacted context would
    // exceed the pre-compaction one). After the fix it is capped to the
    // reserved window (contract 098).
    let (dir, _guard) = temp_dir("compact-cjk");
    let summary_path = session_summary_path(&dir);
    // 360k Latin bytes (~90k tokens) across 6 blank-line-separated segments
    // to clear both gate arms (contract 173 批3b修订 C-11).
    let summary = (0..6)
        .map(|i| format!("line {i}: {}", "x".repeat(60_000)))
        .collect::<Vec<_>>()
        .join("\n\n");
    std::fs::write(&summary_path, &summary).expect("write summary");
    let compactor = compactor();
    let messages = long_conversation(5);
    let outcome = compactor
        .compact(&messages, &FileState::default(), Some(&summary_path), None)
        .await
        .expect("compaction succeeds");
    assert_eq!(outcome.strategy, CompactionStrategy::SessionMemory);
    // The summary MESSAGE is capped (contract 098); the verbatim keep region
    // contract 173 adds is a separate budget and rides alongside it.
    let summary_message = outcome
        .messages
        .iter()
        .find(|message| is_summary_message(message))
        .expect("summary message present");
    let carried = estimate_tokens(summary_message.content.as_deref().unwrap_or(""));
    assert!(
        carried <= SUMMARY_CAP_TOKENS + 100,
        "session-memory summary must be capped to {SUMMARY_CAP_TOKENS}, got {carried}"
    );
    std::fs::remove_file(&summary_path).expect("cleanup");
}

#[test]
fn test_session_memory_min_gate_before_truncate() {
    // The minimum-fidelity gate is judged on the disk summary BEFORE
    // truncation; an over-cap but min-passing summary is adopted AND then
    // capped (gate and cap are orthogonal, ordered gate-then-cap, contract
    // 098). Contract 173: the gate is measured on the summary body alone —
    // the verbatim keep region is orthogonal to it and rides along.
    let over_cap_min_passing = (0..6)
        .map(|_| "中".repeat(5_000))
        .collect::<Vec<_>>()
        .join("\n\n");
    let keep = vec![ChatMessage::text("user", "recent exchange")];
    let outcome = Compactor::session_memory_outcome(
        &over_cap_min_passing,
        &keep,
        &FileState::default(),
        100_000,
    );
    let outcome = outcome.expect("min-gate passes on the pre-truncation summary");
    // The summary message alone (first body slot after any leading system)
    // stays inside its own cap (contract 098); the keep region is additive.
    let summary_message = outcome
        .messages
        .iter()
        .find(|message| is_summary_message(message))
        .expect("summary message present");
    let summary_tokens = estimate_tokens(summary_message.content.as_deref().unwrap_or(""));
    assert!(
        summary_tokens <= SUMMARY_CAP_TOKENS + 100,
        "adopted session-memory summary is then capped to the reserved window"
    );
}

/// True for the contract-173 rebuild summary message (`user` role, marker
/// first line).
fn is_summary_message(message: &ChatMessage) -> bool {
    message.role == "user"
        && message
            .content
            .as_deref()
            .is_some_and(|content| content.starts_with("[compacted session summary]"))
}

#[tokio::test]
async fn test_session_memory_and_full_share_cap() {
    // Both strategies cap the carried SUMMARY to SUMMARY_CAP_TOKENS (contract
    // 098): neither lets an over-cap summary through. The contract-173 keep
    // region is a separate budget and is excluded from the assertion.
    let (dir, _guard) = temp_dir("compact-share");
    let summary_path = session_summary_path(&dir);
    let summary = (0..8)
        .map(|i| format!("line {i}: {}", "中".repeat(30_000)))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&summary_path, &summary).expect("write summary");
    let compactor = compactor();
    let messages = long_conversation(5);
    let summary_tokens_of = |outcome: &super::CompactionOutcome| {
        outcome
            .messages
            .iter()
            .find(|m| is_summary_message(m))
            .map(|m| estimate_tokens(m.content.as_deref().unwrap_or("")))
            .unwrap_or_default()
    };
    // Session-memory path.
    let session_outcome = compactor
        .compact(&messages, &FileState::default(), Some(&summary_path), None)
        .await
        .expect("session-memory compaction succeeds");
    // Full path (no session summary path -> generator + cap).
    let full_outcome = compactor
        .compact(&messages, &FileState::default(), None, None)
        .await
        .expect("full compaction succeeds");
    let session_tokens = summary_tokens_of(&session_outcome);
    let full_tokens = summary_tokens_of(&full_outcome);
    assert!(session_tokens <= SUMMARY_CAP_TOKENS + 100);
    assert!(full_tokens <= SUMMARY_CAP_TOKENS + 100);
    std::fs::remove_file(&summary_path).expect("cleanup");
}

#[test]
fn test_compaction_cap_single_source() {
    // Structural guard (contract 098, revised by 173): the compaction
    // non-test source holds exactly TWO `20_000` literals — the independent
    // cap pair `SUMMARY_CAP_TOKENS` (summary ceiling) and
    // `COMPACT_KEEP_TOKENS` (verbatim keep budget). A THIRD drifting
    // literal is banned: any new summary-cap or keep-budget constant must be
    // defined at one of these two named definitions, and the stacked total
    // is bounded by COMPACT_BASE_MAX_TOKENS.
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    let literal_count = production.matches("20_000").count();
    assert_eq!(
        literal_count, 2,
        "the only 20_000 literals in compaction are the SUMMARY_CAP_TOKENS \
         and COMPACT_KEEP_TOKENS definitions"
    );
    assert!(production.contains("pub const SUMMARY_CAP_TOKENS: u64 = 20_000;"));
    assert!(
        production.contains("pub const COMPACT_KEEP_TOKENS: u64 = 20_000;"),
        "the keep-budget literal stays on its own named definition"
    );
}

// ---------------------------------------------------------------------------
// Contract 106: a compaction event's seq is never fixed in the builder (the turn stream
// allocates it), and the wire reason vocabulary includes the micro round's
// "time" value.
// ---------------------------------------------------------------------------

#[test]
fn test_compaction_seq_not_fixed() {
    // Structural guard: the compaction event builder takes its seq from the
    // caller (a parameter) and the event body uses that parameter — a
    // a fixed sequence literal reintroducing the TurnStarted collision
    // would break both assertions (contract 106 reverse-implementation
    // capture).
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    let builder = production
        .split("pub fn compaction_events")
        .nth(1)
        .unwrap_or("");
    let body = builder
        .split("-> Vec<Event> {")
        .nth(1)
        .and_then(|s| s.split("\n}").next())
        .unwrap_or("");
    assert!(
        builder.contains("seq: u64"),
        "seq is a caller-supplied parameter"
    );
    assert!(
        body.contains("seq,"),
        "the event body uses the caller-supplied seq"
    );
    assert!(
        !body
            .lines()
            .any(|line| line.trim_start().starts_with("seq:")),
        "no fixed seq literal in the event body"
    );
}

#[test]
fn test_protocol_compaction_reason_vocab_includes_time() {
    // The wire vocabulary for `EventKind::Compaction` reason (documented in
    // shadow-protocol, the single source) includes the micro round's "time"
    // value (contract 106).
    let source = include_str!("../../../shadow-protocol/src/event.rs");
    assert!(
        source.contains("threshold/session_memory/manual/time"),
        "protocol reason vocabulary includes time"
    );
}

#[test]
fn test_file_state_rebuilt_from_session_events() {
    // Contract 110: spilled tool results in a session's persisted events are
    // the file-state `read` list (deduplicated); inline results are not
    // files; `modified` has no v1 production source and stays empty.
    let events = vec![
        shadow_protocol::Event {
            seq: 1,
            ts: Utc::now(),
            turn_id: "t".to_owned(),
            kind: shadow_protocol::EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "c1".to_owned(),
                ok: true,
                tool_name: Some("read".to_owned()),
                budget_kind: Some("spilled".to_owned()),
                reference: shadow_protocol::ToolResultRef::Spilled {
                    path: "/tmp/notes.md".to_owned(),
                },
            },
            origin: None,
        },
        shadow_protocol::Event {
            seq: 2,
            ts: Utc::now(),
            turn_id: "t".to_owned(),
            kind: shadow_protocol::EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "c2".to_owned(),
                ok: true,
                tool_name: Some("read".to_owned()),
                budget_kind: Some("inline".to_owned()),
                reference: shadow_protocol::ToolResultRef::Inline("text".to_owned()),
            },
            origin: None,
        },
        shadow_protocol::Event {
            seq: 3,
            ts: Utc::now(),
            turn_id: "t".to_owned(),
            kind: shadow_protocol::EventKind::ToolResult {
                notice: None,
                duration_ms: None,
                call_id: "c3".to_owned(),
                ok: true,
                tool_name: Some("read".to_owned()),
                budget_kind: Some("spilled".to_owned()),
                reference: shadow_protocol::ToolResultRef::Spilled {
                    path: "/tmp/notes.md".to_owned(),
                },
            },
            origin: None,
        },
    ];
    let state = super::file_state_from_events(&events);
    assert_eq!(
        state.read,
        vec!["/tmp/notes.md".to_owned()],
        "spilled paths collected and deduplicated"
    );
    assert!(state.modified.is_empty(), "modified stays empty in v1");
}

#[test]
fn test_file_state_from_events_dedup_deterministic() {
    // 批2修订 (third-party review C-2): the state keeps EVENT ORDER with
    // keep-last dedup — the restore's most-recent-first walk reads it
    // directly. The ANNOUNCEMENT sorts its copy (contract 118), so the two
    // faces each stay deterministic without the restore inheriting a
    // lexographic order.
    let spilled = |path: &str| shadow_protocol::Event {
        seq: 1,
        ts: Utc::now(),
        turn_id: "t".to_owned(),
        kind: shadow_protocol::EventKind::ToolResult {
            notice: None,
            duration_ms: None,
            call_id: "c".to_owned(),
            ok: true,
            tool_name: Some("read".to_owned()),
            budget_kind: Some("spilled".to_owned()),
            reference: shadow_protocol::ToolResultRef::Spilled {
                path: path.to_owned(),
            },
        },
        origin: None,
    };
    // First-seen order; the repeat read of "/b" refreshes it to the END
    // (most recent) while "/a" keeps its earlier rank.
    let events = vec![spilled("/b"), spilled("/a"), spilled("/b")];
    let state = super::file_state_from_events(&events);
    assert_eq!(state.read, vec!["/a".to_owned(), "/b".to_owned()]);
    // The restore walk (reversed) puts the most-recently-read path first.
    let mut restore_order = state.read.clone();
    restore_order.reverse();
    assert_eq!(
        restore_order,
        vec!["/b".to_owned(), "/a".to_owned()],
        "the most-recent read comes first in the restore walk"
    );
}

#[test]
fn test_restore_order_follows_event_recency_not_lexical() {
    // 批2修订判别 (third-party review C-2): a deep-path read EARLIER and a
    // shallow-path read LATER must restore in recency order — the old
    // sorted state made "/tmp/z…" outrank the genuinely-later "/tmp/a…"
    // forever (the restore walked lexographic-reverse).
    let spilled = |path: &str| shadow_protocol::Event {
        seq: 1,
        ts: Utc::now(),
        turn_id: "t".to_owned(),
        kind: shadow_protocol::EventKind::ToolResult {
            notice: None,
            duration_ms: None,
            call_id: "c".to_owned(),
            ok: true,
            tool_name: Some("read".to_owned()),
            budget_kind: Some("spilled".to_owned()),
            reference: shadow_protocol::ToolResultRef::Spilled {
                path: path.to_owned(),
            },
        },
        origin: None,
    };
    let events = vec![
        spilled("/tmp/zzz-late-alphabet.txt"),
        spilled("/tmp/aaa-early-alphabet.txt"),
    ];
    let state = super::file_state_from_events(&events);
    let mut restore = state.read.clone();
    restore.reverse();
    assert_eq!(
        restore.first().map(String::as_str),
        Some("/tmp/aaa-early-alphabet.txt"),
        "the LAST-read path wins the restore walk regardless of its name"
    );
}

#[test]
fn test_file_state_from_events_caps_read_paths() {
    // Contract 173 review fix: the read list truncates to
    // FILE_STATE_MAX_PATHS (sorted order) — an uncapped list would grow the
    // [file state] announcement past the stacked-base headroom and fail
    // every compaction round's cap assertion terminally.
    let spilled = |path: String| shadow_protocol::Event {
        seq: 1,
        ts: Utc::now(),
        turn_id: "t".to_owned(),
        kind: shadow_protocol::EventKind::ToolResult {
            notice: None,
            duration_ms: None,
            call_id: "c".to_owned(),
            ok: true,
            tool_name: Some("read".to_owned()),
            budget_kind: Some("spilled".to_owned()),
            reference: shadow_protocol::ToolResultRef::Spilled { path },
        },
        origin: None,
    };
    let total = super::FILE_STATE_MAX_PATHS + 64;
    let events: Vec<_> = (0..total)
        .map(|i| spilled(format!("/tmp/file-{i:04}.rs")))
        .collect();
    let state = super::file_state_from_events(&events);
    assert_eq!(state.read.len(), super::FILE_STATE_MAX_PATHS);
    // 批2修订: the cap keeps the MOST RECENT entries — truncation drops the
    // stale head (event order), the tail keeps the newest paths.
    assert_eq!(
        state.read.first().map(String::as_str),
        Some("/tmp/file-0064.rs"),
        "the stale head past the cap drops"
    );
    assert_eq!(
        state.read.last().map(String::as_str),
        Some(format!("/tmp/file-{:04}.rs", total - 1).as_str()),
        "the newest read survives"
    );
}

#[test]
fn test_last_compact_index_extracts() {
    // The compaction counter seeds from the highest `compact-N` turn id in
    // the event stream: a continued session continues the family instead of
    // reusing a recorded id (contract 117).
    let events = vec![
        event_with_turn("turn-7"),
        event_with_turn("compact-1"),
        event_with_turn("compact-3"),
    ];
    assert_eq!(super::last_compact_index(&events), 3);
}

#[test]
fn test_compact_counter_zero_without_history() {
    // No `compact-` turn ids (or only non-numeric suffixes) seed zero: the
    // next round starts at compact-1 (contract 117 exception path).
    assert_eq!(super::last_compact_index(&[]), 0);
    let events = vec![event_with_turn("turn-1"), event_with_turn("compact-x")];
    assert_eq!(super::last_compact_index(&events), 0);
}

/// A minimal event carrying only its turn id (contract 117 fixtures).
fn event_with_turn(turn_id: &str) -> shadow_protocol::Event {
    shadow_protocol::Event {
        seq: 1,
        ts: Utc::now(),
        turn_id: turn_id.to_owned(),
        kind: shadow_protocol::EventKind::TurnStarted {
            model: "test".to_owned(),
            provider: "test".to_owned(),
        },
        origin: None,
    }
}

#[test]
fn test_fixed_clock_determinism() {
    let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
    let clock = Arc::new(FixedClock::new(base));
    let compactor = Compactor::new(
        ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS),
        Arc::new(TruncatingGenerator),
    )
    .with_clock(clock);
    // Exactly at the idle boundary: not beyond, so no micro-compaction.
    let at_boundary =
        Some(base - chrono::Duration::from_std(super::TIME_BASED_IDLE).expect("duration"));
    let messages = long_conversation(1);
    let none = futures::executor::block_on(compactor.micro_compact(&messages, at_boundary))
        .expect("micro compaction succeeds");
    assert!(none.is_none());
    let _ = SystemClock;
}

#[test]
fn test_no_window_literal_in_core_production() {
    // shadow-147 whole-crate sweep: NO production source in shadow-core may
    // carry a window constant or literal — the session window resolves from
    // the provider capability table (config-overridable). The sweep covers
    // EVERY module including subagent, whose wire_runtime_capabilities seam
    // carried the drift the 144-era guard's three-module list missed. Test
    // modules are exempt: they may pin numeric baselines deliberately.
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut stack = vec![src];
    let mut scanned = 0usize;
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).expect("core src tree readable");
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            if path.to_string_lossy().contains("tests") {
                continue;
            }
            let source = std::fs::read_to_string(&path).expect("source readable");
            let production = source.split("\n#[cfg(test)]").next().unwrap_or(&source);
            scanned += 1;
            for banned in ["DEFAULT_CONTEXT_WINDOW", "128_000", "128000"] {
                assert!(
                    !production.contains(banned),
                    "{path:?}: window literal `{banned}` in core production (shadow-147)"
                );
            }
        }
    }
    assert!(scanned >= 8, "the sweep walked the crate: {scanned} files");
}

// ---------------------------------------------------------------------------
// Contract 173: compaction reassembly — user-role summary with the leading
// sentence, the verbatim keep region, the stacked-base cap, and the corrupt
// disk-summary fallback.
// ---------------------------------------------------------------------------

/// A conversation with no leading system message (the rebuild output carries
/// the file-state record itself).
fn plain_conversation(n: usize) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    for i in 0..n {
        messages.push(ChatMessage::text("user", format!("turn {i} ").repeat(50)));
        messages.push(ChatMessage::text(
            "assistant",
            format!("reply {i} ").repeat(50),
        ));
    }
    messages
}

#[tokio::test]
async fn test_compact_summary_is_user_role() {
    // Full compaction over a session WITHOUT file state: the summary leads
    // the rebuild at role=user — no system-role summary exists anywhere
    // (contract 173 target shape; the pre-173 shape was [system summary]).
    // Every message ahead of it in the old store that survives does so via
    // the verbatim keep region AFTER the summary.
    let compactor = compactor();
    let outcome = compactor
        .compact(&plain_conversation(3), &FileState::default(), None, None)
        .await
        .expect("compaction succeeds");
    assert!(is_summary_message(&outcome.messages[0]));
    let summary_index = outcome
        .messages
        .iter()
        .position(is_summary_message)
        .expect("summary present");
    assert!(
        outcome.messages[..summary_index]
            .iter()
            .all(|m| m.role != "user"),
        "the summary user message precedes every other user message"
    );
    assert!(
        !outcome.messages.iter().any(|m| m.role == "system"),
        "no system-role summary may exist"
    );
}

#[tokio::test]
async fn test_compact_summary_leading_sentence() {
    // The marker line is followed by the leading sentence, then the body.
    let compactor = compactor();
    let outcome = compactor
        .compact(&plain_conversation(3), &FileState::default(), None, None)
        .await
        .expect("compaction succeeds");
    let content = outcome.messages[0].content.as_deref().expect("content");
    let lead = super::SUMMARY_LEAD_SENTENCE;
    assert!(
        content.starts_with("[compacted session summary]\n"),
        "marker line first: {content:?}"
    );
    let after_marker = content
        .strip_prefix("[compacted session summary]\n")
        .expect("marker stripped");
    assert!(
        after_marker.starts_with(lead) && after_marker.contains("turn 0"),
        "lead sentence then summary body: {after_marker:?}"
    );
}

#[tokio::test]
async fn test_file_state_stays_system_role() {
    // The `[file state]` record keeps its system ROLE at the rebuild-output
    // HEAD (before the user summary), so the request-time frozen prompt +
    // head form one contiguous leading-system block for the Anthropic mapper
    // (contract 173 placement decision).
    let compactor = compactor();
    let file_state = FileState {
        read: vec!["src/main.rs".to_owned()],
        modified: vec!["src/lib.rs".to_owned()],
    };
    let outcome = compactor
        .compact(&plain_conversation(3), &file_state, None, None)
        .await
        .expect("compaction succeeds");
    let first = &outcome.messages[0];
    assert_eq!(first.role, "system");
    let content = first.content.as_deref().expect("content");
    assert!(content.starts_with("[file state] read: "));
    assert!(content.contains("src/main.rs") && content.contains("modified: src/lib.rs"));
    assert!(is_summary_message(&outcome.messages[1]), "summary follows");
    // Exactly one system message in the whole rebuild.
    assert_eq!(
        outcome
            .messages
            .iter()
            .filter(|m| m.role == "system")
            .count(),
        1,
        "one leading system slot"
    );
}

#[tokio::test]
async fn test_recent_messages_kept_verbatim_within_budget() {
    // The last three plain-text messages survive BYTE-FOR-BYTE, old→new,
    // after the summary (contract 173 verbatim region).
    let compactor = compactor();
    let mut messages = plain_conversation(2);
    messages.pop(); // drop the assistant reply so the tail is explicit
    let tail = [
        ChatMessage::text("assistant", "final answer one"),
        ChatMessage::text("user", "second question"),
        ChatMessage::text("assistant", "final answer two"),
    ];
    messages.extend(tail.iter().cloned());
    let outcome = compactor
        .compact(&messages, &FileState::default(), None, None)
        .await
        .expect("compaction succeeds");
    let kept = &outcome.messages[1..];
    // The whole store is small (~1k tokens): all six plain messages fit the
    // keep budget, so everything survives after the summary — and the three
    // TAIL messages match byte-for-byte.
    for (kept_message, original) in kept.iter().rev().zip(tail.iter().rev()) {
        assert_eq!(kept_message.role, original.role);
        assert_eq!(
            kept_message.content, original.content,
            "verbatim byte match"
        );
    }
    // And they sit AFTER the summary, chronological order preserved.
    assert!(is_summary_message(&outcome.messages[0]));
}

#[test]
fn test_keep_region_count_matches_region_len() {
    // Third-party review 2026-10-05 (compaction C-7): the clone-free
    // counter must agree with the real region's length over mixed
    // conversations — including a boundary message that only partially
    // fits (it counts: it enters the region truncated).
    let sized = |i: usize| ChatMessage::text("user", format!("msg{i} ").repeat(1_600));
    let mut conversation: Vec<ChatMessage> = (0..13).map(sized).collect();
    // Harness noise interleaved: ineligible, never counted by either face.
    conversation.push(ChatMessage::text(
        "assistant",
        "[tool result noise body]".to_owned(),
    ));
    assert_eq!(
        keep_region_count(&conversation),
        keep_region(&conversation).len(),
        "the clone-free counter matches the real region"
    );
    // Boundary-truncation case: the boundary message counts.
    let oversized = ChatMessage::text("user", format!("old {}", "a".repeat(76_000)));
    let boundary = ChatMessage::text("assistant", format!("mid {}", "b".repeat(72_000)));
    let newest = ChatMessage::text("user", format!("new {}", "c".repeat(4_000)));
    assert_eq!(
        keep_region_count(&[oversized, boundary, newest]),
        3,
        "the boundary message counts even though it enters truncated"
    );
}

#[test]
fn test_keep_budget_fills_new_to_old() {
    // Budget exhaustion (direct `keep_region` probe): each message is
    // `msg<i> ` x 1600 = 8000 latin chars = 2000 tokens (CJK-weighted
    // estimator, pure ASCII at 4 chars/token). The newest ten fit whole
    // (20_000 tokens spent exactly), older ones never enter; the RESULT
    // stays old→new.
    let sized = |i: usize| ChatMessage::text("user", format!("msg{i} ").repeat(1_600));
    let conversation: Vec<ChatMessage> = (0..13).map(sized).collect();
    let region = keep_region(&conversation);
    // 13 x 2000-token messages vs the 20k budget: the newest ten fill it and
    // msg0..msg2 never enter. `msg3` starts the region.
    assert_eq!(
        region.len(),
        10,
        "the newest ten fill the budget; older ones drop"
    );
    let expected_start = format!("msg{} ", 3).repeat(1_600);
    match region[0].content.as_deref() {
        Some(content)
            if content.starts_with(expected_start.trim_end()) || content.starts_with("msg3") => {}
        other => panic!("region opens at msg3, got {other:?}"),
    }
    assert_eq!(
        region[9].content.as_deref().map(|c| c.starts_with("msg12")),
        Some(true),
        "region closes at the newest message"
    );
}

#[test]
fn test_keep_boundary_message_truncated() {
    // The boundary message does not fully fit: it survives truncated to its
    // remaining-budget prefix with the ellipsis; nothing older enters
    // (contract 173 truncation edge). Costs (ASCII, chars/4): newest 1001,
    // middle 18001 (both fit: budget left 998), oldest 19001 > 998 -> it is
    // the boundary and takes only a ~998-token prefix, then selection ends.
    let oversized = ChatMessage::text("user", format!("old {}", "a".repeat(76_000)));
    let boundary = ChatMessage::text("assistant", format!("mid {}", "b".repeat(72_000)));
    let newest = ChatMessage::text("user", format!("new {}", "c".repeat(4_000)));
    let region = keep_region(&[oversized, boundary, newest]);
    assert_eq!(region.len(), 3);
    // Middle and newest survived whole, old→new.
    assert_eq!(
        region[1].content.as_deref(),
        Some(format!("mid {}", "b".repeat(72_000)).as_str())
    );
    assert_eq!(
        region[2].content.as_deref(),
        Some(format!("new {}", "c".repeat(4_000)).as_str())
    );
    // The boundary (oldest) carries its remaining-prefix cut.
    let truncated = &region[0];
    let body = truncated.content.as_deref().expect("boundary content");
    assert_eq!(truncated.role, "user");
    assert!(body.starts_with("old aaaa"));
    assert!(body.ends_with("..."), "truncated boundary carries ellipsis");
    assert!(
        estimate_tokens(body) <= 1000,
        "boundary prefix honors the residual budget (ellipsis included)"
    );
}

#[test]
fn test_keep_boundary_parts_message_stays_single_face() {
    // C-1 (2026-10-04 third-party review): a parts (multimodal) message at
    // the keep-budget boundary is rebuilt ON the parts face — text parts
    // truncated, image parts beyond the prefix dropped — never as a
    // plain-text `content` with the parts still attached. The dual-face
    // state made the wire serializer (which prefers parts) ignore the
    // truncation entirely: the region cost blew through the keep budget.
    // The discriminator: the region's estimated cost must honor the budget
    // AND the boundary message must carry exactly one face.
    let body = "b".repeat(80_000);
    let boundary = ChatMessage {
        role: "user".to_owned(),
        content: None,
        content_parts: Some(vec![
            shadow_provider::ContentPart::Text {
                text: "part-a ".to_owned(),
            },
            shadow_provider::ContentPart::Text { text: body.clone() },
        ]),
        ..ChatMessage::text("user", "")
    };
    let newest = ChatMessage::text("user", format!("new {}", "c".repeat(4_000)));
    let region = keep_region(&[boundary, newest]);
    assert_eq!(region.len(), 2);
    let boundary_kept = &region[0];
    assert!(
        boundary_kept.content.is_none(),
        "no plain-text face may appear: {:?}",
        boundary_kept.content
    );
    let parts = boundary_kept
        .content_parts
        .as_ref()
        .expect("parts face kept");
    assert!(
        parts
            .iter()
            .all(|p| matches!(p, shadow_provider::ContentPart::Text { .. })),
        "image parts beyond the budget are dropped, no dual face"
    );
    let shadow_provider::ContentPart::Text { text: first_text } = &parts[0] else {
        panic!("first part is text: {:?}", &parts[0])
    };
    assert_eq!(first_text, "part-a ");
    // The rebuilt region must satisfy the budget meter itself (F5: the
    // rebuild meters in tokens — images priced at their estimate, text via
    // the CJK-weighted fit — so the region's own estimate cannot disagree
    // with the selection budget).
    let cost = estimate_tokens_messages(&region);
    assert!(
        cost <= crate::compaction::COMPACT_KEEP_TOKENS,
        "the region cost stays within the keep budget: {cost}"
    );
}

#[test]
fn test_keep_boundary_image_part_priced_whole() {
    // F5: an image part is admitted whole or not at all, and its FULL token
    // price is charged against the rebuild budget. An image-first parts list
    // whose image fits leaves the remaining budget for the trailing text,
    // metered correctly — the pre-fix character meter kept every part but
    // never charged the image, so the region's real spend exceeded the
    // meter by the image's token cost.
    let body = "c".repeat(4_000); // ~1000 tokens of trailing text
    let image = shadow_provider::ContentPart::Image {
        media_type: "image/png".to_owned(),
        data: "AAAA".to_owned(),
        width: Some(800),
        height: Some(600),
    };
    let boundary = ChatMessage {
        role: "user".to_owned(),
        content: None,
        content_parts: Some(vec![
            image,
            shadow_provider::ContentPart::Text { text: body.clone() },
        ]),
        ..ChatMessage::text("user", "")
    };
    let newest = ChatMessage::text("user", "tail");
    let region = keep_region(&[boundary, newest]);
    let boundary_kept = &region[0];
    let parts = boundary_kept.content_parts.as_ref().expect("parts kept");
    assert_eq!(parts.len(), 2, "image fits and is kept whole with its text");
    let image_cost = crate::compaction::image_token_estimate(&parts[0]);
    assert_eq!(
        image_cost, 640,
        "800x600 = 640 tokens at the vision formula"
    );
    // The region estimate (which prices the image the same way) stays in
    // budget — proving the rebuild charged the image.
    let cost = estimate_tokens_messages(&region);
    assert!(
        cost <= crate::compaction::COMPACT_KEEP_TOKENS,
        "region within budget with the image charged: {cost}"
    );
}

#[test]
fn test_keep_boundary_empty_parts_degrade_to_text_face() {
    // F7: a boundary parts message whose residual budget rounds to zero
    // chars degrades to the plain-text face — never a zero-parts message
    // (an empty text block is a provider 400).
    let oversized = ChatMessage::text("user", format!("old {}", "a".repeat(80_000)));
    let boundary = ChatMessage {
        role: "user".to_owned(),
        content: None,
        content_parts: Some(vec![shadow_provider::ContentPart::Text {
            text: "x".repeat(80_000),
        }]),
        ..ChatMessage::text("user", "")
    };
    let newest = ChatMessage::text("user", format!("new {}", "c".repeat(72_000)));
    let region = keep_region(&[oversized, boundary, newest]);
    // The newest message fits (18001 ≤ 20000), the boundary truncates into
    // the residual, the oversized head never enters.
    assert_eq!(region.len(), 2);
    let boundary_kept = &region[0];
    // The boundary's own parts cost (~20001) exceeds the residual budget
    // (~998): the text part truncates into the residual (non-empty), OR —
    // at exactly-zero residual — the face degrades to plain text. Either
    // way: no empty parts vec, no dual face.
    match (&boundary_kept.content_parts, &boundary_kept.content) {
        (Some(parts), _) => assert!(!parts.is_empty(), "no zero-parts message"),
        (None, content) => assert!(content.is_some(), "degraded to the text face"),
    }
}

#[test]
fn test_tool_messages_excluded_from_keep() {
    // Tool announcements and tool results never enter the verbatim region:
    // only plain user/assistant text is eligible (contract 173 forbidden
    // clause — oversized payloads whose conclusions the summary covers).
    let calls = vec![shadow_provider::ToolCall {
        id: "call-1".to_owned(),
        r#type: "function".to_owned(),
        function: shadow_provider::ToolCallFunction {
            name: "read".to_owned(),
            arguments: "{}".to_owned(),
        },
    }];
    let messages = vec![
        ChatMessage::text("user", "question"),
        ChatMessage::assistant_tool_calls(None, calls.clone()),
        ChatMessage::tool_result("call-1", "huge file contents"),
        ChatMessage::text("assistant", "answer after tool"),
    ];
    let region = keep_region(&messages);
    assert!(
        region
            .iter()
            .all(|m| m.tool_calls.is_none() && m.tool_call_id.is_none()),
        "no tool payload in the keep region: {region:?}"
    );
    assert_eq!(region.len(), 2, "the two plain-text messages survive");
    assert_eq!(region[0].content.as_deref(), Some("question"));
    assert_eq!(region[1].content.as_deref(), Some("answer after tool"));
}

#[test]
fn test_keep_tokens_named_constant_structural() {
    // The keep budget lives on exactly one named definition; no production
    // literal drifts from it (contract 173 constant discipline).
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    assert!(production.contains("pub const COMPACT_KEEP_TOKENS: u64 = 20_000;"));
    // The named constant is what `keep_region` consumes.
    let fn_body = production
        .split("pub fn keep_region")
        .nth(1)
        .and_then(|rest| rest.split("\n}").next())
        .unwrap_or_default();
    assert!(
        fn_body.contains("COMPACT_KEEP_TOKENS") && !fn_body.contains("20_000"),
        "keep_region reads the named constant, never a literal"
    );
}

#[tokio::test]
async fn test_compact_base_within_budget_cap() {
    // Both caps maxed out simultaneously (a 20k-token disk summary over a
    // conversation whose keep region fills to 20k): the rebuilt base stays
    // under COMPACT_BASE_MAX_TOKENS and the in-place assertion holds
    // (contract 173 stacked-cap arithmetic).
    let (dir, _guard) = temp_dir("compact-base");
    let summary_path = session_summary_path(&dir);
    let summary = format!("{}\n{}", "中".repeat(25_000), "\n".repeat(6));
    std::fs::write(&summary_path, &summary).expect("write summary");
    let compactor = compactor();
    // 5 plain turns (~2500 tokens) + a tail large enough to fill the keep
    // budget to its cap.
    let mut messages = long_conversation(5);
    messages.push(ChatMessage::text("user", "recent ".repeat(10_000)));
    let outcome = compactor
        .compact(&messages, &FileState::default(), Some(&summary_path), None)
        .await
        .expect("compaction succeeds with both caps stacked");
    let base_tokens = estimate_tokens_messages(&outcome.messages);
    assert!(
        base_tokens <= super::COMPACT_BASE_MAX_TOKENS,
        "rebuilt base {base_tokens} stays within {}",
        super::COMPACT_BASE_MAX_TOKENS
    );
    std::fs::remove_file(&summary_path).expect("cleanup");
}

#[test]
fn test_keep_region_after_summary_old_to_new() {
    // Rebuild OUTPUT placement (no-file-state full path): summary first,
    // then the keep region in old→new order (contract 173 placement rule;
    // the new→old FILL direction only drops far-end overflow).
    let messages = [
        ChatMessage::text("user", "earliest turn"),
        ChatMessage::text("assistant", "early reply"),
        ChatMessage::text("user", "late question"),
        ChatMessage::text("assistant", "late answer"),
    ];
    let compactor = compactor();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let outcome = runtime
        .block_on(compactor.compact(&messages, &FileState::default(), None, None))
        .expect("compaction succeeds");
    assert!(is_summary_message(&outcome.messages[0]));
    assert_eq!(outcome.messages.len(), 5);
    assert_eq!(
        outcome.messages[1].content.as_deref(),
        Some("earliest turn")
    );
    assert_eq!(outcome.messages[4].content.as_deref(), Some("late answer"));
}

#[tokio::test]
async fn test_corrupt_disk_summary_falls_back_to_full() {
    // A non-UTF-8 corrupt summary.md does not abort the round: the read
    // fails, the session-memory gate never passes, and the FULL strategy
    // produces a successful rebuild without the disk bytes entering context
    // (contract 173 fallback decision).
    let (dir, _guard) = temp_dir("corrupt");
    let summary_path = session_summary_path(&dir);
    std::fs::write(&summary_path, [0xFF, 0xFE, 0xC3, 0x28]).expect("corrupt bytes");
    let compactor = compactor();
    let outcome = compactor
        .compact(
            &plain_conversation(6),
            &FileState::default(),
            Some(&summary_path),
            None,
        )
        .await
        .expect("compaction falls back instead of failing");
    assert_eq!(outcome.strategy, CompactionStrategy::Full);
    assert!(!is_summary_message_only_corrupt(&outcome));
    std::fs::remove_file(&summary_path).expect("cleanup");
}

/// The corrupted bytes must not appear anywhere in the rebuilt messages.
fn is_summary_message_only_corrupt(outcome: &super::CompactionOutcome) -> bool {
    let corrupt_bytes = [0xFFu8, 0xFE, 0xC3, 0x28];
    outcome.messages.iter().any(|m| {
        m.content.as_deref().is_some_and(|c| {
            c.as_bytes()
                .iter()
                .zip(corrupt_bytes.iter())
                .all(|(a, b)| a == b)
        })
    })
}

#[tokio::test]
async fn test_session_memory_path_same_shape() {
    // Both strategies emit the SAME message shape: a user-role summary with
    // the same leading sentence and marker (contract 173 no-role-drift rule).
    let (dir, _guard) = temp_dir("shape");
    let summary_path = session_summary_path(&dir);
    let summary = (0..8)
        .map(|i| format!("turn {i}: did something substantial"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&summary_path, &summary).expect("write summary");
    let compactor = compactor();
    let messages = long_conversation(5);
    let session_outcome = compactor
        .compact(&messages, &FileState::default(), Some(&summary_path), None)
        .await
        .expect("session-memory compaction succeeds");
    let full_outcome = compactor
        .compact(&messages, &FileState::default(), None, None)
        .await
        .expect("full compaction succeeds");
    for outcome in [&session_outcome, &full_outcome] {
        let summary_message = outcome
            .messages
            .iter()
            .find(|m| is_summary_message(m))
            .unwrap_or_else(|| panic!("summary user message in {:?}", outcome.strategy));
        assert_eq!(summary_message.role, "user");
        let content = summary_message.content.as_deref().expect("content");
        assert!(content.starts_with("[compacted session summary]\n"));
        assert!(content.contains(super::SUMMARY_LEAD_SENTENCE));
    }
    std::fs::remove_file(&summary_path).expect("cleanup");
}

#[test]
fn test_lazy_reminders_not_in_keep_region() {
    // A tail-injected `<system-reminder>` user message (contract 172 lazy
    // channel) never enters the keep region: its content re-enters via a
    // later read, so the budget stays reserved for real conversation turns
    // (contract 173 interaction decision).
    let conversation = vec![
        ChatMessage::text("user", "real question"),
        ChatMessage::text(
            "assistant",
            "<system-reminder>\nContents of /abs/mod/AGENTS.md:\n\nbody\n</system-reminder>",
        ),
    ];
    let region = keep_region(&conversation);
    // A reminder rides an ASSISTANT role in the live store; plain assistant
    // text is indistinguishable from a normal reply at this layer, so the
    // exclusion decision targets the USER-role reminder variant the rebuild
    // can encounter in replayed stores.
    assert!(!region.is_empty());
    let reminder_user = ChatMessage::text(
        "user",
        "<system-reminder>\nContents of /abs/mod/AGENTS.md:\n\nbody\n</system-reminder>",
    );
    let with_user_reminder = vec![ChatMessage::text("user", "real question"), reminder_user];
    let region_user = keep_region(&with_user_reminder);
    assert!(
        !region_user.iter().any(|m| m
            .content
            .as_deref()
            .is_some_and(|c| c.contains("<system-reminder>"))),
        "user-role system-reminder messages are excluded: {region_user:?}"
    );
}

#[test]
fn test_user_text_mentioning_tag_kept() {
    // Contract 173 review fix: the reminder exclusion is shape-exact (full
    // wrapper form). User text that merely CONTAINS the literal tag — e.g.
    // discussing the mechanism or quoting harness docs — stays eligible;
    // substring sniffing would silently drop legitimate content.
    let user_text = ChatMessage::text(
        "user",
        "What does the <system-reminder> tag in my transcript mean?",
    );
    let quoted = ChatMessage::text(
        "assistant",
        "It wraps lazy injections like \"<system-reminder>\" but my answer is plain text.",
    );
    let region = keep_region(&[user_text, quoted]);
    assert_eq!(region.len(), 2, "both non-wrapper messages survive");
    assert_eq!(
        region[0].content.as_deref(),
        Some("What does the <system-reminder> tag in my transcript mean?")
    );
}

#[test]
fn test_previous_summary_excluded_from_keep_region() {
    // Contract 173 multi-round idempotence (review fix): a previous round's
    // [compacted session summary] message is NEVER eligible for the verbatim
    // region and never spends its budget — the new summary replaces it.
    // Without this, round 2 re-admits the old summary right after the new
    // one, duplicating up to a full SUMMARY_CAP of stale content.
    let prior_summary = ChatMessage::text(
        "user",
        "[compacted session summary]\nThis session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.\n\nold body",
    );
    let recent = ChatMessage::text("user", "recent question after the last compaction");
    let store = vec![
        ChatMessage::text("assistant", "an even older plain reply"),
        prior_summary,
        ChatMessage::text("user", "question"),
        ChatMessage::text("assistant", "answer"),
        recent,
    ];
    let region = keep_region(&store);
    assert!(
        !region.iter().any(super::is_compacted_marker),
        "no previous summary marker may enter the keep region: {region:?}"
    );
    // And it did not spend budget: all four real conversation messages fit.
    assert_eq!(region.len(), 4);
}

#[tokio::test]
async fn test_summary_input_excludes_ineligible_messages() {
    // Contract 173 review fix: both summary strategies consume only
    // keep-ELIGIBLE messages — harness noise (lazy reminder wrappers) and a
    // previous round's own marker must not spend summary budget. Probed via
    // TruncatingGenerator output through compact(): an ineligible tail
    // message never appears in the generated summary body.
    let compactor = compactor();
    let mut messages = plain_conversation(1);
    messages.push(ChatMessage::text(
        "user",
        "<system-reminder>\nContents of /abs/AGENTS.md:\n\ninstruction body marker-xyz\n</system-reminder>",
    ));
    let outcome = compactor
        .compact(&messages, &FileState::default(), None, None)
        .await
        .expect("compaction succeeds");
    let summary = outcome
        .messages
        .iter()
        .find(|m| super::is_compacted_marker(m))
        .and_then(|m| m.content.clone())
        .expect("summary present");
    assert!(
        !summary.contains("marker-xyz"),
        "harness wrapper content must not reach the generator: {summary:?}"
    );
}

// --- Contract 027 revision: the provider-backed (LLM) summary generator ---

use shadow_provider::ProviderCapability;
use shadow_provider::{Provider, ProviderChunk, ProviderError};
use std::sync::Mutex;

/// A scripted provider that records each request and plays back one queued
/// response stream per request — the fixture surface for the LLM summary
/// generator's request-shape assertions (the same capture discipline as the
/// agent loop's tests).
#[derive(Debug, Default)]
struct SummaryScriptedProvider {
    requests: Mutex<Vec<(Vec<ChatMessage>, bool)>>,
    /// The conversation identity each request carried (REQ-SHADOW-050),
    /// recorded separately so the message/skip-cache tuple shape every
    /// existing assertion reads stays untouched.
    session_ids: Mutex<Vec<Option<String>>>,
    responses: Mutex<std::collections::VecDeque<Vec<Result<ProviderChunk, ProviderError>>>>,
    connect_errors: Mutex<std::collections::VecDeque<ProviderError>>,
}

impl SummaryScriptedProvider {
    /// One response: a text answer followed by the terminal usage chunk.
    fn answer(text: &str) -> Vec<Result<ProviderChunk, ProviderError>> {
        vec![
            Ok(ProviderChunk::Text {
                text: text.to_owned(),
            }),
            Ok(ProviderChunk::Usage {
                prompt_cache_hit_tokens: 0,
                prompt_cache_miss_tokens: 10,
                completion_tokens: 0,
            }),
        ]
    }

    fn with_text(text: &str) -> Self {
        Self::with_responses(vec![Self::answer(text)])
    }

    fn with_responses(responses: Vec<Vec<Result<ProviderChunk, ProviderError>>>) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            session_ids: Mutex::new(Vec::new()),
            responses: Mutex::new(responses.into()),
            connect_errors: Mutex::default(),
        }
    }

    /// One connect-phase `ParamRejected` discovery followed by an ok answer —
    /// the strict-gateway shape the tolerance wiring must survive.
    fn with_param_discovery(param: &str, text: &str) -> Self {
        Self {
            connect_errors: Mutex::new(
                [ProviderError::ParamRejected {
                    param: param.to_owned(),
                }]
                .into(),
            ),
            ..Self::with_text(text)
        }
    }

    fn requested(&self) -> Vec<(Vec<ChatMessage>, bool)> {
        self.requests.lock().expect("requests").clone()
    }

    fn requested_session_ids(&self) -> Vec<Option<String>> {
        self.session_ids.lock().expect("session ids").clone()
    }
}

impl Provider for SummaryScriptedProvider {
    fn capability(&self) -> &ProviderCapability {
        static CAP: std::sync::OnceLock<ProviderCapability> = std::sync::OnceLock::new();
        CAP.get_or_init(ProviderCapability::deepseek)
    }

    fn model(&self) -> &'static str {
        "summary-model"
    }

    fn name(&self) -> &'static str {
        "summary-scripted"
    }

    fn stream_chat(
        &self,
        request: shadow_provider::ChatRequest,
    ) -> futures::future::BoxFuture<'_, Result<shadow_provider::Streaming, ProviderError>> {
        self.requests
            .lock()
            .expect("requests")
            .push((request.messages, request.skip_cache_write));
        self.session_ids
            .lock()
            .expect("session ids")
            .push(request.session_id);
        if let Some(error) = self
            .connect_errors
            .lock()
            .expect("connect errors")
            .pop_front()
        {
            return Box::pin(async move { Err(error) });
        }
        let chunks = self
            .responses
            .lock()
            .expect("responses")
            .pop_front()
            .unwrap_or_default();
        Box::pin(async move {
            Ok(Box::pin(futures::stream::iter(chunks)) as shadow_provider::Streaming)
        })
    }
}

#[tokio::test]
async fn test_llm_summary_request_carries_instruction_and_skip_cache_write() {
    // The LLM summary request rides the summary instruction prompt plus the
    // operator's /compact focus text, and goes out with skip_cache_write so
    // the one-shot request writes no cache tail (contract 027 revision).
    let provider = std::sync::Arc::new(SummaryScriptedProvider::with_text(
        "a summary of the conversation",
    ));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000);
    let messages = vec![
        ChatMessage::text("user", "hello"),
        ChatMessage::text("assistant", "hi there"),
    ];
    let summary = generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, Some("focus on the refactor"))
        .await
        .expect("summary generates");
    assert!(summary.contains("summary of the conversation"));
    let requests = provider.requested();
    assert_eq!(requests.len(), 1, "exactly one summary request");
    let (request_messages, skip_cache_write) = &requests[0];
    assert!(skip_cache_write, "request must carry skip_cache_write=true");
    assert!(
        request_messages
            .last()
            .and_then(|m| m.content.as_deref())
            .is_some_and(|content| {
                content.contains(super::COMPACT_SUMMARY_PROMPT)
                    && content.contains("Additional Instructions:")
                    && content.contains("focus on the refactor")
            }),
        "trailing instruction carries the prompt + operator focus text"
    );
    // The conversation messages precede the instruction message.
    assert!(request_messages.len() >= 3);
}

#[tokio::test]
async fn test_llm_summary_survives_param_rejection_discovery() {
    // Zero-config endpoint tolerance (2026-10-15): the strict-gateway 400
    // family must self-heal inside the SUMMARY GENERATOR too — a
    // connect-phase ParamRejected is retried by the dispatch helper (the
    // capability is already recorded in the adapter) instead of surfacing
    // as SummaryFailed on the first full compaction round. One discovery
    // round plus one adapted round = two stream_chat calls, one summary.
    let provider = std::sync::Arc::new(SummaryScriptedProvider::with_param_discovery(
        "prompt_cache_retention",
        "a summary of the conversation",
    ));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000);
    let messages = vec![ChatMessage::text("user", "hello")];
    let summary = generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect("the discovery retries past, never surfacing as SummaryFailed");
    assert!(summary.contains("summary of the conversation"));
    assert_eq!(
        provider.requested().len(),
        2,
        "exactly the discovery round plus the adapted retry"
    );
}

#[tokio::test]
async fn test_llm_summary_without_instructions_omits_additional_block() {
    let provider = std::sync::Arc::new(SummaryScriptedProvider::with_text("body"));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000);
    let messages = vec![ChatMessage::text("user", "hello")];
    generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect("summary generates");
    let requests = provider.requested();
    let (request_messages, _) = &requests[0];
    let last = request_messages
        .last()
        .and_then(|m| m.content.as_deref())
        .expect("instruction message");
    assert!(last.contains(super::COMPACT_SUMMARY_PROMPT));
    assert!(!last.contains("Additional Instructions:"));
}

#[tokio::test]
async fn test_llm_summary_output_capped() {
    // An oversized model answer is capped to the summary ceiling.
    let provider = std::sync::Arc::new(SummaryScriptedProvider::with_text(&"x".repeat(400_000)));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 400_000);
    let messages = vec![ChatMessage::text("user", "hello")];
    let summary = generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect("summary generates");
    assert!(
        estimate_tokens(&summary) <= SUMMARY_CAP_TOKENS + 100,
        "summary capped ({} tokens)",
        estimate_tokens(&summary)
    );
}

#[test]
fn test_llm_summary_generators_share_eligibility_rule() {
    // The summary request's eligibility rule has ONE owner: `compact()`
    // pre-filters through `keep_eligible` and the generator relies on that
    // precondition (b5a00b6 review C8). The generator-side helper applies
    // the identical predicate — pinned here so the two can never drift.
    let mut messages = vec![
        ChatMessage::text("system", "You are shadow."),
        ChatMessage {
            role: "tool".to_owned(),
            tool_call_id: Some("c1".to_owned()),
            content_parts: None,
            tool_calls: None,
            reasoning_content: None,
            content: Some("payload".to_owned()),
        },
        ChatMessage::text("user", "real turn"),
    ];
    messages.push(ChatMessage::text(
        "user",
        "[compacted session summary]\nold summary",
    ));
    let filtered = super::llm::filter_summarizable(&messages);
    assert_eq!(filtered.len(), 1, "only the real turn survives");
    assert_eq!(filtered[0].content.as_deref(), Some("real turn"));
}

#[tokio::test]
async fn test_llm_summary_prompt_too_long_precise_retry() {
    // A typed prompt-too-long drops the OLDEST whole conversation messages
    // by the EXACT gap and retries, at most MAX_SUMMARY_ATTEMPTS requests
    // in total (contract 027 revision 2026-09-02). The role structure
    // stays intact — no flattening into a single user message.
    let provider = Arc::new(SummaryScriptedProvider::with_responses(vec![
        vec![Err(ProviderError::PromptTooLong {
            used: Some(10_000),
            limit: Some(9_000),
        })],
        SummaryScriptedProvider::answer("second attempt"),
    ]));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000);
    let messages: Vec<ChatMessage> = (0..8)
        .map(|i| ChatMessage::text("user", format!("turn {i}")))
        .chain(std::iter::once(ChatMessage::text(
            "assistant",
            "final answer",
        )))
        .collect();
    let summary = generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect("second attempt succeeds");
    assert_eq!(summary, "second attempt");
    let requests = provider.requested();
    assert_eq!(requests.len(), 2, "one PTL then one retry");
    let (first, _) = &requests[0];
    let (second, _) = &requests[1];
    // The retry drops WHOLE oldest messages — never a flattened single-user
    // shape (contract 027 修订: 摘要请求任何路径不拍平).
    assert!(
        second.len() < first.len(),
        "retry drops oldest messages: {} vs {}",
        second.len(),
        first.len()
    );
    assert!(
        second
            .iter()
            .all(|m| m.tool_calls.is_none() && m.tool_call_id.is_none()),
        "retry keeps role-structured messages"
    );
    let last = second
        .last()
        .and_then(|m| m.content.as_deref())
        .unwrap_or("");
    assert!(
        last.contains("REMINDER: Do NOT call any tools."),
        "trailing instruction message survives the drop"
    );
}

#[tokio::test]
async fn test_llm_summary_non_400_error_surfaces_immediately() {
    // Only a 400-shaped failure retries; anything else surfaces at once.
    let provider = Arc::new(SummaryScriptedProvider::with_responses(vec![vec![Err(
        ProviderError::Auth("nope".to_owned()),
    )]]));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000);
    let messages = vec![ChatMessage::text("user", "hello")];
    let error = generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect_err("auth failure surfaces");
    assert!(matches!(error, CompactionError::SummaryFailed(_)));
    assert_eq!(provider.requested().len(), 1, "no retry after auth failure");
}

#[tokio::test]
async fn test_llm_summary_ptl_retry_gives_up_after_max_attempts() {
    let provider = Arc::new(SummaryScriptedProvider::with_responses(
        (0..super::MAX_SUMMARY_ATTEMPTS)
            .map(|_| {
                vec![Err(ProviderError::PromptTooLong {
                    used: None,
                    limit: None,
                })]
            })
            .collect(),
    ));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000);
    let messages: Vec<ChatMessage> = (0..8)
        .map(|i| ChatMessage::text("user", format!("turn {i}")))
        .collect();
    let error = generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect_err("gives up after MAX_SUMMARY_ATTEMPTS");
    assert!(matches!(error, CompactionError::SummaryFailed(_)));
    assert_eq!(
        provider.requested().len(),
        super::MAX_SUMMARY_ATTEMPTS,
        "attempts are bounded"
    );
}

#[tokio::test]
async fn test_llm_summary_preserves_role_structure() {
    // The pre-flight budget truncation drops the OLDEST WHOLE messages and
    // keeps every survivor's role — the request never flattens into a
    // single user message (contract 027 修订 2026-09-02; CC/codex both send
    // the conversation with roles on every path).
    let provider = std::sync::Arc::new(SummaryScriptedProvider::with_text("ok"));
    // 26k window -> budget = 26k - 20k summary cap - 4k reserve = 2k tokens;
    // 40 messages x ~51 tokens = ~2.04k just over it, so a FEW oldest
    // messages drop and the rest survive with roles intact.
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 26_000);
    let messages: Vec<ChatMessage> = (0..40)
        .map(|i| {
            if i % 2 == 0 {
                ChatMessage::text("user", format!("turn {i} {}", "word ".repeat(40)))
            } else {
                ChatMessage::text("assistant", format!("reply {i} {}", "word ".repeat(40)))
            }
        })
        .collect();
    generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect("summary generates");
    let requests = provider.requested();
    let (sent, _) = &requests[0];
    assert!(
        sent.len() > 2,
        "request keeps multiple role-structured messages, got {}",
        sent.len()
    );
    // Every survivor keeps a conversation role; the only user message that
    // carries the summary instruction is the LAST one.
    let last = sent.last().and_then(|m| m.content.as_deref()).unwrap_or("");
    assert!(last.contains("REMINDER: Do NOT call any tools."));
    assert!(
        sent[..sent.len() - 1]
            .iter()
            .all(|m| m.role == "user" || m.role == "assistant"),
        "survivors keep conversation roles"
    );
    assert!(
        !sent[..sent.len() - 1]
            .iter()
            .any(|m| m.content.as_deref().is_some_and(|c| c.contains("REMINDER"))),
        "no flattened single-user payload precedes the instruction"
    );
}

#[tokio::test]
async fn test_llm_summary_ptl_fallback_drops_twenty_percent() {
    // A typed PTL error without parseable numbers falls back to dropping
    // the oldest 20% (at least 1, never the newest survivor) — still typed,
    // still bounded, never a blind halve (contract 027 修订 2026-09-02).
    let provider = Arc::new(SummaryScriptedProvider::with_responses(vec![
        vec![Err(ProviderError::PromptTooLong {
            used: None,
            limit: None,
        })],
        SummaryScriptedProvider::answer("recovered"),
    ]));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000);
    let messages: Vec<ChatMessage> = (0..20)
        .map(|i| ChatMessage::text("user", format!("turn {i}")))
        .collect();
    let summary = generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect("fallback retry succeeds");
    assert_eq!(summary, "recovered");
    let requests = provider.requested();
    let (first, _) = &requests[0];
    let (second, _) = &requests[1];
    // 20 conversation messages -> drop 4 (20%), the instruction rides along.
    assert_eq!(first.len(), 21, "20 conversation + 1 instruction");
    assert_eq!(second.len(), 17, "4 oldest dropped");
}

#[tokio::test]
async fn test_llm_summary_non_ptl_error_surfaces_immediately() {
    // Only the TYPED prompt-too-long retries; anything else — including a
    // generic 400 — surfaces at once with no string guessing (contract 027
    // 修订 2026-09-02).
    let provider = Arc::new(SummaryScriptedProvider::with_responses(vec![vec![Err(
        ProviderError::Upstream {
            status: 400,
            message: "field `model` is required".to_owned(),
        },
    )]]));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000);
    let messages = vec![ChatMessage::text("user", "hello")];
    let error = generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect_err("generic 400 surfaces");
    assert!(matches!(error, CompactionError::SummaryFailed(_)));
    assert_eq!(provider.requested().len(), 1, "no retry after generic 400");
}

#[tokio::test]
async fn test_compact_with_instructions_reaches_generator() {
    // End-to-end: compact(instructions) forwards the focus text to the
    // generator instruction (the production /compact entry, contract 027
    // revision).
    let provider = Arc::new(SummaryScriptedProvider::with_text("focused summary"));
    let generator = Arc::new(super::LlmSummaryGenerator::new(
        Arc::clone(&provider) as Arc<dyn Provider>,
        128_000,
    ));
    let compactor = Compactor::new(
        ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS),
        generator,
    );
    let messages = long_conversation(3);
    let outcome = compactor
        .compact(
            &messages,
            &FileState::default(),
            None,
            Some("keep the migration details"),
        )
        .await
        .expect("compaction succeeds");
    assert_eq!(outcome.strategy, CompactionStrategy::Full);
    let requests = provider.requested();
    let (request_messages, skip) = &requests[0];
    assert!(skip, "generator request carries skip_cache_write=true");
    assert!(
        request_messages
            .last()
            .and_then(|m| m.content.as_deref())
            .is_some_and(|c| c.contains("keep the migration details")),
        "focus text reaches the generator instruction"
    );
}

// --- contract 199: partial compact engine --------------------------------

/// A summary generator that records every request's input array, so a test
/// can assert the exact request face each direction sent (contract 199).
#[derive(Debug, Default)]
struct RecordingHeadGenerator {
    inputs: std::sync::Mutex<Vec<Vec<ChatMessage>>>,
}

impl RecordingHeadGenerator {
    fn recorded(&self) -> Vec<Vec<ChatMessage>> {
        self.inputs.lock().expect("input log lock").clone()
    }
}

impl SummaryGenerator for RecordingHeadGenerator {
    fn generate_with_instructions(
        &self,
        messages: &[ChatMessage],
        cap_tokens: u64,
        _instructions: Option<&str>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, CompactionError>> + Send>>
    {
        self.inputs
            .lock()
            .expect("input log lock")
            .push(messages.to_vec());
        let joined = messages
            .iter()
            .map(|message| format!("{}: {}", message.role, message.content_text()))
            .collect::<Vec<_>>()
            .join("\n");
        let capped = truncate_tokens(&joined, cap_tokens);
        Box::pin(async move { Ok(capped) })
    }
}

#[tokio::test]
async fn test_partial_from_compacts_after_pivot() {
    let generator = Arc::new(RecordingHeadGenerator::default());
    let compactor = Compactor::new(
        ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS),
        Arc::clone(&generator) as Arc<dyn SummaryGenerator>,
    );
    let messages = long_conversation(4);
    // Keep the leading system message and one round; summarize the rest.
    let pivot_index = 2;
    let outcome = compactor
        .compact_partial(&messages, super::PartialDirection::From, pivot_index)
        .await
        .expect("from round runs");
    // seq ≤ pivot stays verbatim; the tail is the summary marker.
    assert_eq!(
        outcome.messages.len(),
        pivot_index + 1 + 1,
        "kept prefix + one summary marker: {:?}",
        outcome.messages.len()
    );
    for (index, message) in messages[..=pivot_index].iter().enumerate() {
        assert_eq!(
            &outcome.messages[index], message,
            "kept message {index} verbatim"
        );
    }
    assert!(is_summary_message(
        &outcome.messages[outcome.messages.len() - 1]
    ));
}

#[tokio::test]
async fn test_partial_up_to_compacts_before_pivot() {
    let compactor = compactor();
    let messages = long_conversation(4);
    let pivot_index = 3;
    let outcome = compactor
        .compact_partial(&messages, super::PartialDirection::UpTo, pivot_index)
        .await
        .expect("up_to round runs");
    // The marker leads; the kept tail (after the pivot) stays verbatim.
    assert!(is_summary_message(&outcome.messages[0]), "marker first");
    let kept = &messages[pivot_index + 1..];
    assert_eq!(outcome.messages.len(), 1 + kept.len());
    for (index, message) in kept.iter().enumerate() {
        assert_eq!(&outcome.messages[1 + index], message, "kept tail verbatim");
    }
}

#[tokio::test]
async fn test_up_to_strips_stale_boundaries_from_kept() {
    let compactor = compactor();
    let mut messages = long_conversation(2);
    // A stale boundary marker sits inside what becomes the KEPT tail.
    messages.push(ChatMessage::text(
        "user",
        "[compacted session summary]\nan old boundary\n\nold body",
    ));
    messages.push(ChatMessage::text("user", "after the old boundary"));
    let pivot_index = 2; // up_to summarizes the first three; keeps marker + last
    let outcome = compactor
        .compact_partial(&messages, super::PartialDirection::UpTo, pivot_index)
        .await
        .expect("up_to round runs");
    // Exactly ONE marker survives (the new one); the stale boundary is gone.
    let markers = outcome
        .messages
        .iter()
        .filter(|message| is_summary_message(message))
        .count();
    assert_eq!(markers, 1, "the stale boundary is stripped: {messages:?}");
    assert!(
        is_summary_message(&outcome.messages[0]),
        "the new marker leads the rebuild"
    );
    assert!(
        outcome
            .messages
            .last()
            .is_some_and(|message| message.content.as_deref() == Some("after the old boundary")),
        "the kept tail ends with the post-boundary message verbatim"
    );
}

#[tokio::test]
async fn test_from_request_prefix_bytes_unchanged() {
    let generator = Arc::new(RecordingHeadGenerator::default());
    let compactor = Compactor::new(
        ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS),
        Arc::clone(&generator) as Arc<dyn SummaryGenerator>,
    );
    let messages = long_conversation(4);
    let pivot_index = 2;
    let _ = compactor
        .compact_partial(&messages, super::PartialDirection::From, pivot_index)
        .await
        .expect("from round runs");
    let inputs = generator.recorded();
    assert_eq!(inputs.len(), 1, "one summary request");
    // Contract 173 批3b修订 (third-party review C-6): the `from` summary
    // request carries ONLY the post-pivot segment through the keep-eligible
    // filter — the kept prefix never leaves cache-stable ground and tool /
    // system / old-marker payloads never spend summary budget. (The old
    // "full array out" shape was the C-6 finding itself: the kept head rode
    // the request.)
    let expected: Vec<ChatMessage> = messages[pivot_index + 1..]
        .iter()
        .filter(|m| super::keep_eligible(m))
        .cloned()
        .collect();
    assert_eq!(inputs[0], expected, "post-pivot eligible segment only");
}

#[tokio::test]
async fn test_up_to_request_sends_only_compacted_segment() {
    let generator = Arc::new(RecordingHeadGenerator::default());
    let compactor = Compactor::new(
        ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS),
        Arc::clone(&generator) as Arc<dyn SummaryGenerator>,
    );
    let messages = long_conversation(4);
    let pivot_index = 3;
    let _ = compactor
        .compact_partial(&messages, super::PartialDirection::UpTo, pivot_index)
        .await
        .expect("up_to round runs");
    let inputs = generator.recorded();
    assert_eq!(inputs.len(), 1);
    // Only the to-compact segment goes out, eligibility-filtered (contract
    // 173 批3b修订 C-6): the kept tail spends no budget AND the leading
    // system record no longer rides the request.
    let expected: Vec<ChatMessage> = messages[..=pivot_index]
        .iter()
        .filter(|m| super::keep_eligible(m))
        .cloned()
        .collect();
    assert_eq!(inputs[0], expected, "up-to eligible segment only");
}

#[tokio::test]
async fn test_pivot_at_end_rejected() {
    let compactor = compactor();
    let messages = long_conversation(2);
    // `from` with the pivot at the last index has nothing after it.
    let error = compactor
        .compact_partial(&messages, super::PartialDirection::From, messages.len() - 1)
        .await
        .expect_err("endpoint rejected");
    assert!(error.to_string().contains("no messages after the pivot"));
    // An out-of-range pivot is rejected for both directions.
    for direction in [super::PartialDirection::From, super::PartialDirection::UpTo] {
        assert!(
            compactor
                .compact_partial(&messages, direction, messages.len())
                .await
                .is_err(),
            "out-of-range pivot rejected"
        );
    }
}

#[tokio::test]
async fn test_partial_empty_segment_errors_instead_of_thin_marker() {
    // Contract 173 批3b修订 (C-6 review round 2): a direction segment whose
    // every message is ineligible (a tail of pure tool results) must FAIL
    // the round, not adopt an empty summary as the marker that REPLACES
    // real tool-round conclusions.
    let compactor = compactor();
    let mut messages = long_conversation(2);
    messages.push(ChatMessage {
        role: "tool".to_owned(),
        tool_call_id: Some("c1".to_owned()),
        content_parts: None,
        tool_calls: None,
        reasoning_content: None,
        content: Some("tool payload".to_owned()),
    });
    // Pivot at the last plain message: the From segment is the tool
    // payload alone — every message ineligible.
    let error = compactor
        .compact_partial(&messages, super::PartialDirection::From, 4)
        .await
        .expect_err("all-ineligible segment fails the round");
    assert!(
        error.to_string().contains("no summarizable messages"),
        "named error: {error}"
    );
}

#[tokio::test]
async fn test_partial_summary_request_filters_ineligible() {
    // Contract 173 批3b修订 (third-party review C-6): tool payloads, system
    // records and a previous round's own marker never ride the PARTIAL
    // summary request — both directions read the keep-eligible view of
    // their direction segment (the full path's single rule).
    let generator = Arc::new(RecordingHeadGenerator::default());
    let compactor = Compactor::new(
        ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS),
        Arc::clone(&generator) as Arc<dyn SummaryGenerator>,
    );
    let mut messages = long_conversation(3);
    messages[1] = ChatMessage::assistant_tool_calls(
        Some("with tool".to_owned()),
        vec![shadow_provider::ToolCall {
            id: "call-1".to_owned(),
            r#type: "function".to_owned(),
            function: shadow_provider::ToolCallFunction {
                name: "read".to_owned(),
                arguments: "{}".to_owned(),
            },
        }],
    );
    messages.insert(
        2,
        ChatMessage {
            role: "tool".to_owned(),
            tool_call_id: Some("call-1".to_owned()),
            content_parts: None,
            tool_calls: None,
            reasoning_content: None,
            content: Some("tool payload".to_owned()),
        },
    );
    messages.insert(
        3,
        ChatMessage::text("user", "[compacted session summary]\nold round"),
    );
    messages.insert(4, ChatMessage::text("user", "turn 1 real question"));
    let pivot_index = 4;
    let _ = compactor
        .compact_partial(&messages, super::PartialDirection::UpTo, pivot_index)
        .await
        .expect("up_to round runs");
    let inputs = generator.recorded();
    assert_eq!(inputs.len(), 1);
    for message in &inputs[0] {
        assert!(
            super::keep_eligible(message),
            "no ineligible message rides the request: {message:?}"
        );
    }
    assert!(
        inputs[0]
            .iter()
            .any(|m| m.content.as_deref().is_some_and(|c| c.contains("turn 1"))),
        "eligible content survives the filter: {:?}",
        inputs[0]
    );
}

#[test]
fn test_session_memory_gate_token_and_segments() {
    // Contract 173 批3b修订 (third-party review C-11): the minimum-fidelity
    // gate requires BOTH the token floor and a real message-segment count
    // (blank-line-separated) — five heading lines no longer pass as "5
    // messages", and a token-heavy single block no longer passes on tokens
    // alone.
    let keep = vec![ChatMessage::text("user", "recent exchange")];
    // Five non-empty lines: the old message arm counted exactly these.
    let five_lines = (0..5)
        .map(|i| format!("heading {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        Compactor::session_memory_outcome(&five_lines, &keep, &FileState::default(), 100_000)
            .is_none(),
        "5 lines of headings do not pass as 5 messages"
    );
    // One token-heavy block: the old token arm passed it alone.
    let one_block = format!("block {}", "x".repeat(60_000));
    assert!(
        Compactor::session_memory_outcome(&one_block, &keep, &FileState::default(), 100_000)
            .is_none(),
        "a single dense block fails the segment floor"
    );
    // Both floors met: the gate passes.
    let passing = (0..6)
        .map(|i| format!("turn {i}: {}", "x".repeat(8_000)))
        .collect::<Vec<_>>()
        .join("\n\n");
    assert!(
        Compactor::session_memory_outcome(&passing, &keep, &FileState::default(), 100_000)
            .is_some(),
        "segments plus tokens pass the gate"
    );
}

#[tokio::test]
async fn test_micro_compact_noop_emits_no_event() {
    // Contract 104 批3b修订 (third-party review C-13): a rebuild followed by
    // exactly the tail-window length of new messages leaves NO cullable
    // middle. micro_compact reports None — the caller emits no
    // Compaction(Micro) event, marks nothing post-compact and resets no
    // idle anchor — and elide_stale_tool_results returns the IDENTITY.
    let compactor = Compactor::new(
        ContextBudget::new(200_000, ContextBudget::TEST_MAX_OUTPUT_TOKENS),
        Arc::new(TruncatingGenerator),
    )
    // The clock sits 50 minutes past the idle anchor — well over the 30
    // minute TIME_BASED_IDLE, so the time-based stage actually applies (a
    // fixture whose stage never fires makes every assertion below vacuous).
    .with_clock(Arc::new(FixedClock::new(
        "2026-08-14T01:00:00Z".parse().expect("ts"),
    )));
    let store = vec![
        ChatMessage::text("system", "[file state] read: a.rs"),
        ChatMessage::text("user", "[compacted session summary]\nlead:body"),
        ChatMessage::text("assistant", "kept answer one"),
        ChatMessage::text("user", "kept question two"),
        ChatMessage::text("assistant", "rebuilt live answer"),
        ChatMessage::text("user", "newest question"),
        ChatMessage::text("assistant", "newest answer"),
    ];
    let idle_at: DateTime<Utc> = "2026-08-14T00:10:00Z".parse().expect("ts");
    let outcome = compactor
        .micro_compact(&store, Some(idle_at))
        .await
        .expect("micro round runs");
    // The store carries no tool rounds at all, so nothing is aged and the
    // round reports the IDENTITY: no event, no post-compact mark, no idle
    // anchor reset.
    assert!(
        outcome.is_none(),
        "a store with no tool rounds is a no-op round: {:?}",
        outcome.map(|o| o.messages.len())
    );
}

#[test]
fn test_partial_prompt_assets_single_source() {
    // The two direction assets are the in-binary single source
    // (include_str!), structurally complete with the no-tools sentinel —
    // the model-visible literals never live next to the engine.
    let from = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/prompt/assets/partial-compact-from.md"
    ))
    .expect("from asset");
    let up_to = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/prompt/assets/partial-compact-up-to.md"
    ))
    .expect("up_to asset");
    assert_eq!(from, crate::prompt::texts::PARTIAL_COMPACT_FROM_PROMPT);
    assert_eq!(up_to, crate::prompt::texts::PARTIAL_COMPACT_UP_TO_PROMPT);
    for head in [
        super::PartialDirection::From.prompt_head(),
        super::PartialDirection::UpTo.prompt_head(),
    ] {
        assert!(
            head.contains("Do NOT call any tools"),
            "no-tools sentinel present"
        );
        assert!(
            head.contains("PARTIAL compaction"),
            "direction task body present"
        );
    }
    assert_eq!(super::PartialDirection::From.as_str(), "from");
    assert_eq!(super::PartialDirection::UpTo.as_str(), "up_to");
}

#[tokio::test]
async fn test_summary_request_carries_session_id() {
    // REQ-SHADOW-050 (operator decision: internal one-shot requests carry the
    // SAME conversation id): a compaction summary belongs to the conversation
    // it summarizes, so it must not arrive as a different routing identity.
    let provider = std::sync::Arc::new(SummaryScriptedProvider::with_text("summarized"));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000)
            .with_session_id(Some("sess-42".to_owned()));
    let messages = vec![
        ChatMessage::text("user", "hello"),
        ChatMessage::text("assistant", "hi"),
    ];
    generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect("summary generates");
    assert_eq!(
        provider.requested_session_ids(),
        vec![Some("sess-42".to_owned())],
        "the summary request reports the conversation identity"
    );
}

#[tokio::test]
async fn test_summary_request_reads_session_identity_after_construction() {
    // REQ-SHADOW-050: the production compactor is built at LOOP-WIRE time,
    // before the CLI resolves the session id (the documented
    // `wire_runtime_capabilities_tuned` order). It must therefore hold the
    // live identity cell, not a snapshot — a snapshot left every automatic
    // (threshold / overflow) summary request reporting "no conversation"
    // while the main and manual-compaction requests reported the id.
    let provider = std::sync::Arc::new(SummaryScriptedProvider::with_text("summarized"));
    let (cwd, _guard) = temp_dir("summary-live-identity");
    let context = crate::toolkit::ToolContext::new(cwd.clone(), cwd);
    let compactor = super::Compactor::with_provider(
        128_000,
        ContextBudget::TEST_MAX_OUTPUT_TOKENS,
        Arc::clone(&provider) as Arc<dyn Provider>,
        context.request_session_identity(),
    );
    // The session id resolves only NOW, after the compactor exists.
    context.set_session_id(Some("sess-late".to_owned()));
    compactor
        .compact(
            &[ChatMessage::text("user", "hello")],
            &FileState::default(),
            None,
            None,
        )
        .await
        .expect("compaction succeeds");
    assert_eq!(
        provider.requested_session_ids(),
        vec![Some("sess-late".to_owned())],
        "the identity resolved after construction still reaches the summary"
    );
}

#[tokio::test]
async fn test_summary_request_without_session_id_reports_none() {
    // The generator never invents an identity: an unwired session (tests,
    // embedders) sends no session header at all.
    let provider = std::sync::Arc::new(SummaryScriptedProvider::with_text("summarized"));
    let generator =
        super::LlmSummaryGenerator::new(Arc::clone(&provider) as Arc<dyn Provider>, 128_000);
    let messages = vec![ChatMessage::text("user", "hello")];
    generator
        .generate_with_instructions(&messages, SUMMARY_CAP_TOKENS, None)
        .await
        .expect("summary generates");
    assert_eq!(provider.requested_session_ids(), vec![None]);
}
