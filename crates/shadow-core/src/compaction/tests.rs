//! Tests for cache-friendly compaction (contract 027).

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use shadow_provider::ChatMessage;

use super::{
    CompactionError, CompactionReason, CompactionStrategy, Compactor, FileState,
    SUMMARY_CAP_TOKENS, SummaryGenerator, TruncatingGenerator, compaction_events, estimate_tokens,
    estimate_tokens_messages, notify_compaction, session_summary_path, truncate_tokens,
};
use crate::agent::{FixedClock, SystemClock};
use crate::context::ContextBudget;
use crate::diagnostics::{CacheDiagnostics, TurnUsage};

fn compactor() -> Compactor {
    Compactor::new(ContextBudget::new(200_000), Arc::new(TruncatingGenerator))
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
        .compact(&messages, &FileState::default(), None)
        .await
        .expect("compaction succeeds");
    let events = compaction_events("turn-9", Utc::now(), &outcome, CompactionReason::Threshold);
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
    } = &events[0].kind
    {
        assert_eq!(reason, "threshold");
        assert_eq!(strategy, "full");
        assert!(*tokens_before > 0);
        assert!(*tokens_after < *tokens_before);
    }
}

fn compactor_budget_threshold() -> u64 {
    ContextBudget::new(200_000).autocompact_threshold
}

#[tokio::test]
async fn test_summary_cap_20k() {
    let compactor = compactor();
    let messages = long_conversation(200);
    let outcome = compactor
        .compact(&messages, &FileState::default(), None)
        .await
        .expect("compaction succeeds");
    // The rebuilt summary message respects the 20k token cap.
    let summary_tokens: u64 = outcome
        .messages
        .iter()
        .map(|message| estimate_tokens(message.content.as_deref().unwrap_or("")))
        .sum();
    assert!(
        summary_tokens <= SUMMARY_CAP_TOKENS + 100,
        "summary tokens {summary_tokens} exceed cap {SUMMARY_CAP_TOKENS}"
    );
}

#[tokio::test]
async fn test_session_memory_first() {
    let dir = std::env::temp_dir().join(format!("shadow-compact-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    // A disk summary preserving 5+ message lines: session-memory wins.
    let summary_path = session_summary_path(&dir);
    let summary = (0..8)
        .map(|i| format!("turn {i}: did something substantial"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&summary_path, &summary).expect("write summary");
    let compactor = compactor();
    let messages = long_conversation(5);
    let outcome = compactor
        .compact(&messages, &FileState::default(), Some(&summary_path))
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

    fn generate(
        &self,
        messages: &[ChatMessage],
        cap_tokens: u64,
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
    let generator = Arc::new(ForkFlaggedGenerator);
    assert!(generator.shares_parent_prefix());
    let compactor = Compactor::new(ContextBudget::new(200_000), generator);
    let messages = long_conversation(5);
    let outcome = compactor
        .compact(&messages, &FileState::default(), None)
        .await
        .expect("compaction succeeds");
    assert_eq!(outcome.strategy, CompactionStrategy::Full);
    // The generator's anti-pollution flag travels on the outcome so the
    // fork integration applies it to the one-shot provider request.
    assert!(outcome.skip_cache_write);
}

#[tokio::test]
async fn test_anti_pollution() {
    // A one-shot internal request (summary generation) must not pollute the
    // main cache namespace: the compaction summary enters the conversation as
    // a fresh system message; no provider request is issued for it here, and
    // the generator contract requires skip_cache_write on the wire (028
    // adapter places the marker accordingly).
    let compactor = compactor();
    let messages = long_conversation(3);
    let outcome = compactor
        .compact(&messages, &FileState::default(), None)
        .await
        .expect("compaction succeeds");
    // The summary is a single fresh system prefix, not appended tail state.
    assert_eq!(outcome.messages[0].role, "system");
    assert!(
        outcome.messages[0]
            .content
            .as_deref()
            .is_some_and(|content| content.starts_with("[compacted session summary]"))
    );
}

#[test]
fn test_notify_compaction_provider_switch_not_mislabeled() {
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
    notify_compaction(&mut diagnostics, &prefix_a);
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
fn test_notify_compaction_reset() {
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
    notify_compaction(&mut diagnostics, &fingerprint);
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
        .compact(&messages, &file_state, None)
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
    let messages = long_conversation(3);
    // Last assistant message far in the past: the time-based stage fires and
    // short-circuits the remaining stages.
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    assert_eq!(outcome.strategy, CompactionStrategy::Micro);
    assert!(outcome.tokens_after < outcome.tokens_before);
    // The kept tail is the LATEST exchange, never the stale prefix: the
    // leading system message and the most recent user/assistant pair survive
    // while the stale middle is dropped.
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .expect("user turn present");
    assert!(
        outcome
            .messages
            .iter()
            .any(|m| { m.role == "user" && m.content == last_user.content }),
        "the most recent user turn survives micro-compaction"
    );
    assert!(
        outcome.messages.iter().any(|m| m.role == "system"),
        "the system message survives micro-compaction"
    );
    // Recent assistant message: no micro-compaction fires.
    let fresh = Some(Utc::now());
    let none = compactor
        .micro_compact(&messages, fresh)
        .await
        .expect("micro compaction succeeds");
    assert!(none.is_none());
}

#[tokio::test]
async fn test_micro_compaction_never_orphans_tool_results() {
    // A tool exchange at the tail boundary: keeping the tool result while
    // dropping the assistant tool_calls message would send an orphaned tool
    // message to the provider (an API 400). The tail start advances past the
    // tool run so the pair survives together or is dropped together.
    let compactor = compactor();
    let messages = vec![
        ChatMessage::text("system", "You are shadow."),
        ChatMessage::text("user", "read the file"),
        ChatMessage::assistant_tool_calls(
            None,
            vec![shadow_provider::ToolCall {
                id: "call-1".to_owned(),
                r#type: "function".to_owned(),
                function: shadow_provider::ToolCallFunction {
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ),
        ChatMessage::tool_result("call-1", "file contents"),
        ChatMessage::text("assistant", "done reading"),
    ];
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    // No kept tool message may lack a preceding assistant tool_calls message.
    let mut saw_tool_announce = false;
    for message in &outcome.messages {
        match message.role.as_str() {
            "tool" => assert!(
                saw_tool_announce,
                "orphaned tool result survived: {:?}",
                outcome.messages
            ),
            "assistant" if message.tool_calls.is_some() => saw_tool_announce = true,
            _ => {}
        }
    }
}

#[tokio::test]
async fn test_micro_compaction_keeps_trailing_tool_run() {
    // The conversation ENDS with a tool run: [system, user, a(tool_calls),
    // t1, t2]. Walking forward past the tool messages would empty the tail
    // and delete the newest exchange; the tail start must instead move back
    // to the announcer so the whole exchange survives.
    let compactor = compactor();
    let calls = vec![shadow_provider::ToolCall {
        id: "call-1".to_owned(),
        r#type: "function".to_owned(),
        function: shadow_provider::ToolCallFunction {
            name: "read".to_owned(),
            arguments: "{}".to_owned(),
        },
    }];
    let messages = vec![
        ChatMessage::text("system", "You are shadow."),
        ChatMessage::text("user", "read both files"),
        ChatMessage::assistant_tool_calls(None, calls.clone()),
        ChatMessage::tool_result("call-1", "first file contents"),
        ChatMessage::text("assistant", "interim summary"),
        ChatMessage::assistant_tool_calls(None, calls),
        ChatMessage::tool_result("call-1", "second file contents"),
        ChatMessage::tool_result("call-1", "third file contents"),
    ];
    let stale = Some(Utc::now() - Duration::hours(2));
    let outcome = compactor
        .micro_compact(&messages, stale)
        .await
        .expect("micro compaction succeeds")
        .expect("time-based stage applies");
    // The latest exchange — announcer plus its whole tool run — survives.
    assert!(
        outcome
            .messages
            .iter()
            .any(|m| m.role == "assistant" && m.tool_calls.is_some()),
        "the assistant tool_calls announcer must survive: {:?}",
        outcome.messages
    );
    assert!(
        outcome
            .messages
            .iter()
            .any(|m| m.role == "tool" && m.content.as_deref() == Some("third file contents")),
        "the newest tool result must survive: {:?}",
        outcome.messages
    );
    // The stale middle (first user turn and first tool exchange) is dropped.
    assert!(
        !outcome
            .messages
            .iter()
            .any(|m| m.content.as_deref() == Some("read both files")),
        "the stale user turn must be dropped: {:?}",
        outcome.messages
    );
    // And no orphaned tool result can appear.
    let mut saw_tool_announce = false;
    for message in &outcome.messages {
        match message.role.as_str() {
            "tool" => assert!(
                saw_tool_announce,
                "orphaned tool result survived: {:?}",
                outcome.messages
            ),
            "assistant" if message.tool_calls.is_some() => saw_tool_announce = true,
            _ => {}
        }
    }
}

#[tokio::test]
async fn test_compaction_failure_fallback() {
    // Session memory below the preservation minimum falls back to full
    // compaction without an error.
    let dir = std::env::temp_dir().join(format!("shadow-compact-fb-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let summary_path = session_summary_path(&dir);
    std::fs::write(&summary_path, "thin summary\n").expect("write summary");
    let compactor = compactor();
    let messages = long_conversation(3);
    let outcome = compactor
        .compact(&messages, &FileState::default(), Some(&summary_path))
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
        .compact(&messages, &file_state, None)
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
fn test_default_context_window_single_source() {
    // Structural guard (contract 093): the 128_000 literal exists only as
    // DEFAULT_CONTEXT_WINDOW; both AgentLoop::new and
    // Compactor::default_truncating build from the constant.
    let agent = include_str!("../agent/mod.rs");
    let agent_production = agent.split("\n#[cfg(test)]").next().unwrap_or(agent);
    assert!(
        !agent_production.contains("128_000") && !agent_production.contains("128000"),
        "AgentLoop::new must reference DEFAULT_CONTEXT_WINDOW, not a literal"
    );
    let compaction = include_str!("mod.rs");
    let compaction_production = compaction
        .split("\n#[cfg(test)]")
        .next()
        .unwrap_or(compaction);
    assert!(
        !compaction_production.contains("128_000"),
        "default_truncating must reference DEFAULT_CONTEXT_WINDOW, not a literal"
    );
    // The context module defines the constant exactly once.
    let context = include_str!("../context/mod.rs");
    let definitions = context
        .lines()
        .filter(|line| line.contains("pub const DEFAULT_CONTEXT_WINDOW"))
        .count();
    assert_eq!(definitions, 1);
    assert_eq!(super::super::context::DEFAULT_CONTEXT_WINDOW, 128_000);
}

#[test]
fn test_budget_default_unchanged() {
    // The default budget's numeric shape is frozen: the 128K window minus
    // the 20K summary reservation minus the 13K autocompact guard (contract
    // 093 zero-regression on the 005/066 baseline).
    let budget = ContextBudget::new(crate::context::DEFAULT_CONTEXT_WINDOW);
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

#[test]
fn test_fixed_clock_determinism() {
    let base: DateTime<Utc> = "2026-08-14T00:00:00Z".parse().expect("timestamp");
    let clock = Arc::new(FixedClock::new(base));
    let compactor = Compactor::new(ContextBudget::new(200_000), Arc::new(TruncatingGenerator))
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
