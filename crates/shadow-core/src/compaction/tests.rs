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
fn test_resolved_window_single_source_guard() {
    // Structural guard (contract 093 as landed by shadow-144): core holds NO
    // default window constant and NO window literal — the session window
    // resolves from the provider capability table (config-overridable), and
    // `AgentLoop::new` plus the assembly-point `Compactor::truncating_with_window`
    // share that one resolved value.
    for (name, source) in [
        ("agent", include_str!("../agent/mod.rs")),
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
    let budget = ContextBudget::new(128_000);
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
    let dir = std::env::temp_dir().join(format!("shadow-compact-cjk-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let summary_path = session_summary_path(&dir);
    // 500k Latin bytes (~125k tokens), with 5+ lines to clear the min gate.
    let summary = (0..8)
        .map(|i| format!("line {i}: {}", "x".repeat(60_000)))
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
    let carried: u64 = outcome
        .messages
        .iter()
        .map(|message| estimate_tokens(message.content.as_deref().unwrap_or("")))
        .sum();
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
    // 098).
    let over_cap_min_passing = format!("{}\n{}", "中".repeat(30_000), "\n".repeat(6));
    let outcome =
        Compactor::session_memory_outcome(&over_cap_min_passing, &FileState::default(), 100_000);
    let outcome = outcome.expect("min-gate passes on the pre-truncation summary");
    let carried: u64 = outcome
        .messages
        .iter()
        .map(|message| estimate_tokens(message.content.as_deref().unwrap_or("")))
        .sum();
    assert!(
        carried <= SUMMARY_CAP_TOKENS + 100,
        "adopted session-memory summary is then capped to the reserved window"
    );
}

#[tokio::test]
async fn test_session_memory_and_full_share_cap() {
    // Both strategies cap the carried summary to SUMMARY_CAP_TOKENS (contract
    // 098): neither lets an over-cap summary through.
    let dir = std::env::temp_dir().join(format!("shadow-compact-share-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let summary_path = session_summary_path(&dir);
    let summary = (0..8)
        .map(|i| format!("line {i}: {}", "中".repeat(30_000)))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&summary_path, &summary).expect("write summary");
    let compactor = compactor();
    let messages = long_conversation(5);
    // Session-memory path.
    let session_outcome = compactor
        .compact(&messages, &FileState::default(), Some(&summary_path))
        .await
        .expect("session-memory compaction succeeds");
    let session_tokens: u64 = session_outcome
        .messages
        .iter()
        .map(|m| estimate_tokens(m.content.as_deref().unwrap_or("")))
        .sum();
    // Full path (no session summary path -> generator + cap).
    let full_outcome = compactor
        .compact(&messages, &FileState::default(), None)
        .await
        .expect("full compaction succeeds");
    let full_tokens: u64 = full_outcome
        .messages
        .iter()
        .map(|m| estimate_tokens(m.content.as_deref().unwrap_or("")))
        .sum();
    assert!(session_tokens <= SUMMARY_CAP_TOKENS + 100);
    assert!(full_tokens <= SUMMARY_CAP_TOKENS + 100);
    std::fs::remove_file(&summary_path).expect("cleanup");
}

#[test]
fn test_compaction_cap_single_source() {
    // Structural guard: the compaction non-test source holds exactly ONE
    // summary-cap definition — the `SUMMARY_CAP_TOKENS` constant. No second
    // independent `20_000` summary-cap literal may drift from it (contract
    // 098).
    let source = include_str!("mod.rs");
    let production = source.split("\n#[cfg(test)]").next().unwrap_or(source);
    let literal_count = production.matches("20_000").count();
    assert_eq!(
        literal_count, 1,
        "the only 20_000 in compaction is the SUMMARY_CAP_TOKENS definition"
    );
    assert!(production.contains("pub const SUMMARY_CAP_TOKENS: u64 = 20_000;"));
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
        !body.contains("seq:"),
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
                call_id: "c1".to_owned(),
                ok: true,
                budget_kind: Some("spilled".to_owned()),
                reference: shadow_protocol::ToolResultRef::Spilled {
                    path: "/tmp/notes.md".to_owned(),
                },
            },
        },
        shadow_protocol::Event {
            seq: 2,
            ts: Utc::now(),
            turn_id: "t".to_owned(),
            kind: shadow_protocol::EventKind::ToolResult {
                call_id: "c2".to_owned(),
                ok: true,
                budget_kind: Some("inline".to_owned()),
                reference: shadow_protocol::ToolResultRef::Inline("text".to_owned()),
            },
        },
        shadow_protocol::Event {
            seq: 3,
            ts: Utc::now(),
            turn_id: "t".to_owned(),
            kind: shadow_protocol::EventKind::ToolResult {
                call_id: "c3".to_owned(),
                ok: true,
                budget_kind: Some("spilled".to_owned()),
                reference: shadow_protocol::ToolResultRef::Spilled {
                    path: "/tmp/notes.md".to_owned(),
                },
            },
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
    // Dedup is O(n) and order-independent: any event order yields the same
    // sorted path list, so the announcement text is deterministic (contract
    // 118).
    let spilled = |path: &str| shadow_protocol::Event {
        seq: 1,
        ts: Utc::now(),
        turn_id: "t".to_owned(),
        kind: shadow_protocol::EventKind::ToolResult {
            call_id: "c".to_owned(),
            ok: true,
            budget_kind: Some("spilled".to_owned()),
            reference: shadow_protocol::ToolResultRef::Spilled {
                path: path.to_owned(),
            },
        },
    };
    let mut events = vec![spilled("/b"), spilled("/a"), spilled("/b")];
    let state = super::file_state_from_events(&events);
    assert_eq!(state.read, vec!["/a".to_owned(), "/b".to_owned()]);
    events.reverse();
    let reversed = super::file_state_from_events(&events);
    assert_eq!(
        state.read, reversed.read,
        "dedup result is order-independent"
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
    }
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
