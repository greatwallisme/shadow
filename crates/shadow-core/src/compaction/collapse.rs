//! Context collapse (contract 200): aged complete tool-round groups are
//! summarized ahead of need (staged at turn boundaries, in memory only) and
//! projected out of the request view; a REAL overflow drains the staged
//! spans into the storage in one local commit before the reactive recovery
//! arm may compact the whole session. The engine mirrors CC's interface
//! semantics (read-time projection + staged spans + overflow drain); the
//! CC engine itself is not visible in either source tree, so the internals
//! here are shadow's own design (`doc/compaction-enhancement-plan.md` §2).

use shadow_provider::ChatMessage;

use crate::prompt::texts::COLLAPSE_MARKER;

/// How many requests one span summary may use (contract 200): three
/// consecutive failures stop staging for the turn — the same burst shape
/// the 027 summary generation uses, feeding the LOCAL breaker instead of
/// burning provider calls every boundary.
pub const COLLAPSE_MAX_SUMMARY_ATTEMPTS: usize = 3;

/// Consecutive span-summary failures that stop staging (contract 200):
/// independent of the 027 global auto-compaction breaker, never counted
/// into it. One success clears the streak.
pub const COLLAPSE_STAGE_FAILURE_LIMIT: u32 = 3;

/// Completed turn groups that must follow a span before it counts as aged
/// (contract 200): fresh work stays verbatim; only superseded history
/// collapses.
pub const COLLAPSE_AGE_ROUNDS: usize = 2;

/// The staging summary's output cap (contract 200: `fit_tokens` 5k).
pub const COLLAPSE_SUMMARY_CAP_TOKENS: u64 = 5_000;

/// The staging threshold's DEFAULT derivation: this share of the
/// auto-compaction threshold (contract 200 — derived through
/// [`crate::context::ContextBudget`], never a scattered literal).
pub const COLLAPSE_STAGE_THRESHOLD_RATIO: u64 = 70;

/// One staged span: a message range in the live store plus the summary that
/// projects over it. The live store is never persisted (contract 200), so
/// the range is the loop's own message coordinate — memory-only state that
/// dies with the process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollapseSpan {
    /// The half-open message range `[start, end)` this span covers.
    pub seq_range: (usize, usize),
    /// The staged summary body.
    pub summary: String,
    /// The token estimate this span's marker saves over its body, computed
    /// ONCE at stage time. Every later metering sums these constants —
    /// re-tokenizing the span body on each publication would pay an
    /// O(context) scan per store mutation (contract 200 revision).
    pub savings: u64,
}

/// The per-loop collapse store (contract 200): in-memory, never written to
/// the rollout — a restart loses every span and the 027 auto-compaction
/// remains the pressure fallback.
#[derive(Debug, Default)]
pub struct CollapseStore {
    spans: Vec<CollapseSpan>,
}

impl CollapseStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stages one span.
    pub fn stage(&mut self, span: CollapseSpan) {
        self.spans.push(span);
    }

    /// The staged spans, oldest first.
    #[must_use]
    pub fn spans(&self) -> &[CollapseSpan] {
        &self.spans
    }

    /// True when at least one span is staged.
    #[must_use]
    pub fn has_spans(&self) -> bool {
        !self.spans.is_empty()
    }

    /// Drops every span (a compaction rebuild invalidates the coordinates).
    pub fn clear(&mut self) {
        self.spans.clear();
    }

    /// Remaps span coordinates through a store rebuild's orig→new index map
    /// (2026-09-25 review revision AG-5): staged spans live entirely in the
    /// sent region (complete, aged rounds only), so every covered message
    /// survives a role-alternation rebuild — the map relocates each
    /// boundary past the fillers inserted below it. A span whose start lost
    /// its mapping (defensive: a rebuild that dropped covered content) is
    /// dropped entirely rather than left pointing at the wrong range.
    pub fn remap_after_rebuild(&mut self, orig_to_new: &[Option<usize>]) {
        self.spans.retain_mut(|span| {
            let (start, end) = span.seq_range;
            let Some(new_start) = orig_to_new.get(start).copied().flatten() else {
                return false;
            };
            let last = end.min(orig_to_new.len()).saturating_sub(1);
            let Some(new_last) = orig_to_new[..=last].iter().rev().find_map(|m| *m) else {
                return false;
            };
            span.seq_range = (new_start, new_last + 1);
            true
        });
    }

    /// Shifts span coordinates after in-place removals (2026-09-25 review
    /// revision AG-5): `removed` holds the ascending ORIGINAL indices the
    /// prune deleted; a boundary moves left by the number of removals below
    /// it. A span lives in the sent region and the prune only drops unsent
    /// orphans, so no removed index ever falls inside a span — the two
    /// boundary shifts stay consistent.
    pub fn shift_after_removals(&mut self, removed: &[usize]) {
        if removed.is_empty() {
            return;
        }
        for span in &mut self.spans {
            let (start, end) = span.seq_range;
            let below_start = removed.partition_point(|&r| r < start);
            let below_end = removed.partition_point(|&r| r < end);
            span.seq_range = (start - below_start, end - below_end);
        }
    }
}

/// The complete-turn-group boundaries of a conversation: a group STARTS at
/// an `assistant_tool_calls` announcement and ENDS after the last of its
/// tool results. Returns `(start, end_exclusive)` pairs, oldest first. An
/// announcement whose results never all landed (a dangling segment) closes
/// no group — contract 200: spans never contain an unclosed call.
#[must_use]
pub fn complete_round_groups(messages: &[ChatMessage]) -> Vec<(usize, usize)> {
    let mut groups = Vec::new();
    let mut index = 0usize;
    while index < messages.len() {
        let Some(calls) = messages[index].tool_calls.as_ref() else {
            index += 1;
            continue;
        };
        // Collect the results that answer every call, contiguous from the
        // announcement.
        let mut ids: std::collections::HashSet<&str> =
            calls.iter().map(|call| call.id.as_str()).collect();
        let mut end = index + 1;
        while end < messages.len() && !ids.is_empty() {
            match messages[end].tool_call_id.as_deref() {
                Some(id) if ids.remove(id) => end += 1,
                // A non-tool message (or a result for a foreign call) ends
                // the group scan: the announcement's round never completed.
                _ => break,
            }
        }
        if ids.is_empty() {
            groups.push((index, end));
            index = end;
        } else {
            // Incomplete round: no group closes here.
            index += 1;
        }
    }
    groups
}

/// The span candidates of one conversation (contract 200): maximal runs of
/// complete tool-round groups that are AGED (at least
/// [`COLLAPSE_AGE_ROUNDS`] further complete groups follow) and that never
/// reach into the recent keep region. Empty runs never form: messages
/// between groups break a run.
#[must_use]
pub fn collapse_span_candidates(messages: &[ChatMessage]) -> Vec<(usize, usize)> {
    let groups = complete_round_groups(messages);
    if groups.len() <= COLLAPSE_AGE_ROUNDS {
        return Vec::new();
    }
    // The keep region is selected from the tail; its OLDEST member sits at
    // `len - kept_len` or later, so a span ending at or below that index can
    // never overlap a kept message (the conservative boundary).
    let keep_start = messages
        .len()
        .saturating_sub(crate::compaction::keep_region_count(messages));
    let mut candidates = Vec::new();
    // Only the AGED groups stage: the newest COLLAPSE_AGE_ROUNDS groups stay
    // verbatim whatever their size.
    let staged = &groups[..groups.len() - COLLAPSE_AGE_ROUNDS];
    let mut index = 0usize;
    while index < staged.len() {
        let (start, mut end) = staged[index];
        while index + 1 < staged.len() && staged[index + 1].0 == end {
            end = staged[index + 1].1;
            index += 1;
        }
        if end <= keep_start {
            candidates.push((start, end));
        }
        index += 1;
    }
    candidates
}

/// The coordinate clamp shared by every span consumer (2026-09-26 review
/// fix, AG-3 defense arm single-source): a span whose start points past the
/// current store is stale — skipped with a diagnostic, never a panic — and
/// a span whose end overhangs a shortened store is clamped to the length.
/// The coordinate protocol (remap on in-place mutation, clear on rebuild)
/// makes a stale span unreachable in normal operation, so hitting the skip
/// means a missed mutation report: coordinate invalidation must be
/// observable, never fatal to the turn. The request-view projection and
/// the drain face both consume this one helper so the policy cannot fork
/// between the two faces again.
pub(crate) fn clamp_span_range(seq_range: (usize, usize), len: usize) -> Option<(usize, usize)> {
    let (start, end) = seq_range;
    if start >= len {
        tracing::warn!(
            start,
            end,
            len,
            "collapse span coordinates out of range; skipping stale span"
        );
        return None;
    }
    Some((start, end.min(len)))
}

/// The request-view projection of the staged spans over one message vec
/// (contract 200): every span's range — shifted by `offset` request-level
/// leading messages such as the system prompt — is replaced by a single
/// user-role marker message. Pure function over the REQUEST face; the
/// caller's storage is never touched.
#[must_use]
pub fn project_collapse_view(
    messages: Vec<ChatMessage>,
    spans: &[CollapseSpan],
    offset: usize,
) -> Vec<ChatMessage> {
    if spans.is_empty() {
        return messages;
    }
    let mut projected = Vec::with_capacity(messages.len());
    let mut cursor = 0usize;
    for span in spans {
        let (offset_start, offset_end) = (
            span.seq_range.0.saturating_add(offset),
            span.seq_range.1.saturating_add(offset),
        );
        let Some((start, end)) = clamp_span_range((offset_start, offset_end), messages.len())
        else {
            continue;
        };
        if start > cursor {
            projected.extend_from_slice(&messages[cursor..start]);
        }
        projected.push(ChatMessage::text(
            "user",
            format!("{}\n{}", COLLAPSE_MARKER, span.summary),
        ));
        cursor = end.max(cursor);
    }
    if cursor < messages.len() {
        projected.extend_from_slice(&messages[cursor..]);
    }
    projected
}

/// The token-savings estimate of the projection (contract 200): the sum of
/// each span's STAGED savings — what its body cost minus what its marker
/// costs, cached on the span at stage time so no metering call re-reads or
/// re-tokenizes the store.
#[must_use]
pub fn collapse_estimate_adjustment(spans: &[CollapseSpan]) -> u64 {
    spans.iter().map(|span| span.savings).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_round(id: &str, body: &str) -> Vec<ChatMessage> {
        vec![
            ChatMessage::assistant_tool_calls(
                Some(format!("working {id}")),
                vec![shadow_provider::ToolCall {
                    id: id.to_owned(),
                    r#type: "function".to_owned(),
                    function: shadow_provider::ToolCallFunction {
                        name: "bash".to_owned(),
                        arguments: format!("{{\"command\":\"echo {id}\"}}"),
                    },
                }],
            ),
            ChatMessage::tool_result(id, format!("{body} output")),
        ]
    }

    fn aged_conversation(rounds: usize) -> Vec<ChatMessage> {
        let mut messages = vec![ChatMessage::text("user", "start")];
        for index in 0..rounds {
            messages.extend(tool_round(&format!("c{index}"), "ran"));
        }
        messages.push(ChatMessage::text("user", "latest"));
        messages
    }

    #[test]
    fn test_span_eligibility_requires_completed_rounds_and_age() {
        // An INCOMPLETE round (a dangling announcement) closes no group and
        // enters no span; an un-aged trailing round (fewer than
        // COLLAPSE_AGE_ROUNDS groups after it) stays out too.
        let mut messages = vec![ChatMessage::text("user", "start")];
        messages.extend(tool_round("a", "ok"));
        // Dangling announcement with NO result: never a span.
        messages.push(ChatMessage::assistant_tool_calls(
            Some("dangling".to_owned()),
            vec![shadow_provider::ToolCall {
                id: "d".to_owned(),
                r#type: "function".to_owned(),
                function: shadow_provider::ToolCallFunction {
                    name: "bash".to_owned(),
                    arguments: "{}".to_owned(),
                },
            }],
        ));
        assert!(
            collapse_span_candidates(&messages).is_empty(),
            "incomplete rounds and un-aged tails never stage"
        );
        // Age it: two MORE complete rounds after the first.
        messages.extend(tool_round("b", "ok"));
        messages.extend(tool_round("c", "ok"));
        messages.push(ChatMessage::text("user", "latest"));
        let candidates = collapse_span_candidates(&messages);
        assert_eq!(candidates, vec![(1, 3)], "the complete aged group stages");
    }

    #[test]
    fn test_spans_never_cross_recent_keep_region() {
        // Plain messages BETWEEN the rounds sit in the keep region; the
        // conservative boundary (keep region length counted from the tail)
        // excludes any candidate reaching past it — the second round's span
        // would cross kept messages, so only the first run stages.
        let mut messages = vec![ChatMessage::text("user", "start")];
        messages.extend(tool_round("a", "ok"));
        for index in 0..5 {
            messages.push(ChatMessage::text("user", format!("tail filler {index}")));
        }
        messages.extend(tool_round("b", "ok"));
        messages.extend(tool_round("c", "ok"));
        messages.extend(tool_round("d", "ok"));
        messages.push(ChatMessage::text("user", "latest"));
        let candidates = collapse_span_candidates(&messages);
        let keep_start = messages
            .len()
            .saturating_sub(crate::compaction::keep_region_count(&messages));
        for (start, end) in &candidates {
            assert!(
                *end <= keep_start,
                "no span crosses the keep region: candidate ({start},{end}) vs keep_start {keep_start}"
            );
        }
        assert!(
            !candidates.iter().any(|(start, _)| *start > keep_start),
            "a run overlapping the keep region is dropped: {candidates:?}"
        );
    }

    #[test]
    fn test_collapse_projection_shapes_the_request_view() {
        let conversation = aged_conversation(4);
        let spans = vec![CollapseSpan {
            seq_range: (1, 3),
            summary: "the work".to_owned(),
            savings: 12,
        }];
        let projected = project_collapse_view(conversation.clone(), &spans, 0);
        // The request face: the span range becomes ONE marker message.
        assert_eq!(projected.len(), conversation.len() - 2 + 1);
        assert!(
            projected[1].content.as_deref().is_some_and(|content| {
                content.starts_with("[collapsed context]") && content.contains("the work")
            }),
            "the marker leads with the constant"
        );
        // The messages OUTSIDE the span survive verbatim, in order — the
        // projection is a request-view transform, so the kept faces are the
        // input's own bytes. (The storage-untouched face is pinned by the
        // loop-level `test_collapse_projection_leaves_storage_untouched`.)
        assert_eq!(projected[0], conversation[0]);
        assert_eq!(projected[2], conversation[3]);
        assert_eq!(projected[3], conversation[4]);
    }
}
