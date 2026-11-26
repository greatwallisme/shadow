//! Turn execution face of [`AgentLoop`] (contracts 002 / 007 / 044 / 091 /
//! 112 / 115 / 172 / 174; the permission-gating integration consumes the
//! execpolicy model — review CTX-17, batch 4b, the old head named 052).
//!
//! Split from the loop file by the C1 decomposition: this face owns the turn
//! state machine — the boundary-ordered driver `run_turn`, the provider/tool
//! iteration (`drive_turn` / `run_provider_phase` / `execute_tool_calls`),
//! the wire-request construction and fingerprinting, the lazy-instruction
//! and todo-reminder channels, and the error-classification single source.

use std::sync::Arc;

use futures::StreamExt;

/// Resolves once the given cancel signal fires (contract 197).
///
/// Zero-poll: the signal carries a level flag AND a wake-up edge, so an
/// already-cancelled signal resolves on the first read and a parked waiter is
/// woken by `notify_waiters` the moment a cancel lands.
///
/// It used to poll `AtomicBool` every 20 ms. A flag alone cannot wake anyone,
/// so every cancel-aware await — the provider connect race, the tool segment,
/// the retry backoff, six compaction arms — armed a repeating timer for the
/// whole time it was parked. On the single-core CPU budget that is pure idle
/// wake-ups, and it still left up to 20 ms of latency on the cancel itself.
/// Shared by the provider phase's connect race and the compaction staging
/// request (the same hung-endpoint class, the 2026-10-15 review closure).
pub(crate) async fn wait_cancelled(signal: crate::agent::CancelSignal) {
    signal.cancelled().await;
}

/// How long the cancelled tool segment lets the in-flight batch unwind
/// before its future is dropped (contract 197 fix round). Covers the
/// approval-park unwind (the gate resolves within a poll tick once
/// `cancel_all_deny` fires) and a call whose outcome landed mid-join —
/// both then surface REAL outcomes instead of being dropped with the
/// future. Bounded so the interrupt stays imperceptible next to the ~1s
/// teardown budget; a longer window would delay the kill_on_drop teardown
/// of a wedged child.
const CANCEL_UNWIND_GRACE: std::time::Duration = std::time::Duration::from_millis(120);

/// Stream-side suppressor for harness-authored assistant lines echoed back as
/// model text (production defect 2026-11-02, sessions 01a18cca / 01a194cb).
///
/// Two faces fabricate an assistant turn: the alternation sentinel
/// (`ALTERNATION_GAP_FILLER`) and the failure placeholder
/// (`[assistant error: <class>]`). Both sit right above the operator's prompt,
/// and the model sometimes re-emitted such a line verbatim as its own reply.
/// The echo was a legal pure-text reply, so it was stored as a genuine
/// assistant turn and joined the frozen prefix; from then on every round
/// re-emitted it (`completion_tokens=33`, no work) until the conversation was
/// abandoned.
///
/// The guard holds back leading text that could still become one of the
/// candidates until it diverges; an exact whole-reply echo is dropped
/// entirely, so neither the message store, the timeline, nor the session log
/// ever carries it. A real reply that merely STARTS with a candidate loses
/// only that leading line.
struct HarnessEchoGuard {
    /// Every harness-authored assistant line the store currently carries —
    /// the candidate set a verbatim echo is matched against. Closed and tiny:
    /// one sentinel plus one tag per failure class actually present.
    candidates: Vec<String>,
    /// Received but not yet emitted: while it is a prefix of a candidate it
    /// may still turn out to be a whole-reply echo.
    pending: String,
    /// Set once the reply diverged from every candidate; later chunks pass
    /// straight through.
    decided: bool,
}

impl HarnessEchoGuard {
    fn new(candidates: Vec<String>) -> Self {
        Self {
            candidates,
            pending: String::new(),
            decided: false,
        }
    }

    /// Feeds one text chunk, returning the text to emit now (empty while the
    /// probe is still undecided).
    fn feed(&mut self, chunk: &str) -> String {
        if self.decided {
            return chunk.to_owned();
        }
        self.pending.push_str(chunk);
        // The decision is taken on the trimmed lead; the buffered bytes are
        // only consumed once that decision is known (a still-plausible prefix
        // keeps buffering, a divergence flushes what was held back).
        let trimmed = self.pending.trim_start();
        if self
            .candidates
            .iter()
            .any(|candidate| candidate.starts_with(trimmed))
        {
            return String::new();
        }
        // Longest match wins so a candidate that is a prefix of another can
        // never leave its own tail behind.
        let stripped = self
            .candidates
            .iter()
            .filter(|candidate| trimmed.starts_with(candidate.as_str()))
            .max_by_key(|candidate| candidate.len())
            .map(|candidate| trimmed[candidate.len()..].trim_start().to_owned());
        self.decided = true;
        let buffered = std::mem::take(&mut self.pending);
        stripped.unwrap_or(buffered)
    }

    /// Flushes the tail at stream end: an exact echo is dropped, whereas a
    /// partial prefix (the stream stopped mid-line) is a real truncated
    /// reply and passes through unchanged.
    fn finish(&mut self) -> String {
        if self.decided {
            return String::new();
        }
        self.decided = true;
        let buffered = std::mem::take(&mut self.pending);
        let trimmed = buffered.trim_start();
        if self.candidates.iter().any(|candidate| candidate == trimmed) {
            String::new()
        } else {
            buffered
        }
    }
}

/// Whether `message` is an assistant turn the HARNESS authored: the
/// alternation sentinel (contract 112) or a failure placeholder (contract
/// 099), whatever its vintage. Both are plain text with no tool calls (every
/// adapter serializes them as a legal assistant turn) and both are produced
/// from a fixed harness template, so the model can echo one back verbatim —
/// this predicate feeds the echo guard's candidate set.
///
/// The failure face matches the TAG **and** the closing bracket, never the
/// tag alone: placeholders frozen before the line was narrowed to the error
/// class carry the provider's free-form body (which can be anything), while a
/// model reply that merely QUOTES the tag at its start keeps its own text
/// after the bracket and is real content, not an echo.
fn is_harness_authored_assistant(message: &ChatMessage) -> bool {
    message.role == "assistant"
        && message.tool_calls.is_none()
        && message.content.as_deref().is_some_and(|text| {
            text == AgentLoop::ALTERNATION_GAP_FILLER
                || (text.starts_with(AgentLoop::FAILURE_PLACEHOLDER_PREFIX) && text.ends_with(']'))
        })
}

/// Every harness-authored assistant line the store currently carries — the
/// echo guard's candidate set. An empty result means the session never
/// fabricated an assistant turn, so the guard stays disarmed and streaming
/// pays no buffering.
fn harness_authored_assistant_lines(messages: &[ChatMessage]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for message in messages.iter().filter(|m| is_harness_authored_assistant(m)) {
        let text = message.content.as_deref().unwrap_or_default();
        if !lines.iter().any(|line| line == text) {
            lines.push(text.to_owned());
        }
    }
    lines
}

/// Whether `message` is the alternation sentinel and nothing else — the ONE
/// harness line the request face drops.
///
/// The sentinel exists only to keep the STORE alternating (contract 112): a
/// `[user, user]` run that straddles the frozen boundary cannot be merged
/// without rewriting frozen bytes, so a filler is inserted instead. It carries
/// no information about the conversation, and the model reads it as content —
/// the 2026-11-02 defect proved that by echoing it back.
///
/// The failure placeholder is normalized rather than dropped: contract 099
/// exists so the model learns the previous attempt failed, so the line stays on
/// the wire with only its class (`without_legacy_failure_bodies`). Legality is
/// unaffected either way — the adapters merge adjacent plain user turns
/// themselves.
fn is_alternation_sentinel(message: &ChatMessage) -> bool {
    message.role == "assistant"
        && message.tool_calls.is_none()
        && message.content.as_deref() == Some(AgentLoop::ALTERNATION_GAP_FILLER)
}

/// Drops the alternation sentinel from the REQUEST face (production defect
/// 2026-11-02, sessions 01a18cca / 01a194cb — the model copied the sentence
/// into its own reply, and the copy then replayed forever).
///
/// Its store-side job is the alternation invariant, which the wire does not
/// need: the Anthropic mapping merges adjacent plain user turns into one
/// message and the OpenAI-compatible endpoints accept consecutive user turns.
/// The projection is a pure function of the store, so the prefix stays stable
/// across turns — one cold prefix where a legacy session's sentinels first
/// disappear.
fn without_alternation_sentinels(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    messages
        .into_iter()
        .filter(|message| !is_alternation_sentinel(message))
        .collect()
}

/// The class-only form of a LEGACY failure placeholder, or `None` when the
/// message is not one.
///
/// The placeholder used to embed the provider's free-form body, which contract
/// 005 then froze into every later request. That body is external data
/// (contract 033) and unbounded, so a session written before the producer was
/// narrowed keeps carrying third-party bytes into the model context forever.
/// The body cannot be recovered into its class and the class vocabulary has a
/// documented catch-all, so a legacy line collapses to it: the model still
/// learns that the previous attempt failed (what contract 099 needs) without
/// reading the gateway's body. Canonical lines — the only shape the current
/// producer emits — pass through untouched.
pub(super) fn projected_failure_placeholder(text: &str) -> Option<String> {
    let class = text
        .strip_prefix(AgentLoop::FAILURE_PLACEHOLDER_PREFIX)?
        .strip_suffix(']')?;
    let canonical =
        !class.is_empty() && class.chars().all(|ch| ch.is_ascii_lowercase() || ch == '_');
    (!canonical).then(|| {
        format!(
            "{}{}]",
            AgentLoop::FAILURE_PLACEHOLDER_PREFIX,
            AgentLoop::FAILURE_CLASS_FALLBACK
        )
    })
}

/// Applies [`projected_failure_placeholder`] to the REQUEST face. Pure and
/// gated by the caller on the store actually carrying a placeholder, so a
/// session that never failed pays nothing.
fn without_legacy_failure_bodies(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    messages
        .into_iter()
        .map(|mut message| {
            if message.role == "assistant"
                && message.tool_calls.is_none()
                && let Some(canonical) = message
                    .content
                    .as_deref()
                    .and_then(projected_failure_placeholder)
            {
                message.content = Some(canonical);
            }
            message
        })
        .collect()
}

/// Contract 229: the per-turn consecutive stop-block cap. A stop hook may
/// force continuation at most this many times within one turn; the next
/// blocked verdict is recorded as a warning and the turn completes.
/// Claude-code has no cap — a hook could pin the loop forever — and shadow
/// refuses that failure mode by construction.
pub(super) const STOP_CONTINUATION_CAP: usize = 5;

/// How many times one turn may answer a cut tool-argument payload with a
/// "resend smaller" correction.
///
/// The truncation-recovery arm keeps the turn alive instead of failing it, so
/// it needs the same kind of bound `STOP_CONTINUATION_CAP` gives the hook
/// continuation chain: a model that keeps producing an over-large payload
/// would otherwise loop the phase loop forever, appending one frozen
/// correction message per pass. Three matches the stream-retry budget: enough
/// for a model that needs to split a batch twice, far short of a spin.
pub(super) const TRUNCATION_RECOVERY_CAP: usize = 3;

/// Builds the interrupted round's outcome list (contract 197): a call whose
/// real outcome the witness captured keeps it; every UNCOMPLETED announced
/// call gets the failed placeholder — the provider wire never sees an
/// assistant_tool_calls message with missing results, the session log
/// carries the interruption as the uncompleted calls' outcome, and a call
/// that actually finished keeps its real result (never mislabeled).
///
/// Review fix TS-1 (contracts 006/197): the assembled vector passes through
/// the orchestrator's `apply_salvage_budget` — the witness deliberately
/// stores PRE-degradation outcomes, so without this the salvage path would
/// inject the batch's full unbudgeted text (a 20×45K batch = 900K chars,
/// 4.5× the aggregate cap) across 006's absolute-limit red line. Degrading
/// the TAIL beyond the cap keeps the head's real results intact: "keep real
/// outcomes" and the budget discipline hold together, not as alternatives.
fn interrupted_outcomes(
    orchestrator: &crate::toolkit::ToolOrchestrator,
    tool_calls: &[ToolCallRequest],
    salvaged: Vec<crate::toolkit::ToolCallOutcome>,
) -> Vec<crate::toolkit::ToolCallOutcome> {
    let salvaged: std::collections::HashMap<String, crate::toolkit::ToolCallOutcome> = salvaged
        .into_iter()
        .map(|outcome| (outcome.call_id.clone(), outcome))
        .collect();
    // The budget applies to the WITNESSED results only, in announced order
    // (review fix TS-1 + V-2): a never-started call's "interrupted by user"
    // placeholder is a fixed ~20-char string — it neither consumes the
    // aggregate cap nor may be degraded into a budget failure by the real
    // results ahead of it. Contract 197 pins that label for uncompleted
    // calls; degrading it would misreport an operator cancellation as a
    // tool failure on resume.
    let budgeted: std::collections::HashMap<String, crate::toolkit::ToolCallOutcome> = orchestrator
        .apply_salvage_budget(
            tool_calls
                .iter()
                .filter_map(|call| salvaged.get(&call.call_id).cloned())
                .collect(),
        )
        .into_iter()
        .map(|outcome| (outcome.call_id.clone(), outcome))
        .collect();
    tool_calls
        .iter()
        .map(|call| {
            budgeted.get(&call.call_id).cloned().unwrap_or_else(|| {
                crate::toolkit::ToolCallOutcome {
                    notice: None,
                    call_id: call.call_id.clone(),
                    ok: false,
                    reference: shadow_protocol::ToolResultRef::Inline(
                        "interrupted by user".to_owned(),
                    ),
                    budget_kind: "inline".to_owned(),
                    result_chars: None,
                    refused_by_gate: false,
                    duration: None,
                    lua_report: None,
                    ssh_warnings: Vec::new(),
                }
            })
        })
        .collect()
}

use crate::toolkit::{RecordedActivation, ToolCallRequest};
use shadow_execpolicy::Decision;
use shadow_protocol::{Event, EventKind, TurnUsageReport};
use shadow_provider::{
    ChatMessage, ChatRequest, ProviderChunk, ProviderError, ToolCall, ToolCallFunction,
};

use super::{
    AgentLoop, HookVerdict, LoopError, PrefixFingerprint, ProviderPhase, RequestCache, next_seq,
};
use crate::diagnostics::TurnUsage;
use chrono::Utc;

use crate::builtin::tasks::{TaskStore, task_snapshots};
use crate::prompt::texts::TASK_REMINDER_LEAD_SENTENCE;

/// The todo idle-counter transition (contract 174 revision, 2026-11-08): a
/// successful touch resets to zero; an untouched request round advances the
/// count. The unit is the provider request head, not the user turn — a
/// shadow turn can carry an unbounded number of rounds. Free function so the
/// unit test pins it directly at the named-constant level.
pub(super) fn rounds_since_todo_touch_next(current: u32, touched: bool) -> u32 {
    if touched {
        0
    } else {
        current.saturating_add(1)
    }
}

/// How many times one turn may re-send a provider request after a
/// mid-stream idle kill (contract 216). The structure mirrors codex's
/// stream-retry layer (`DEFAULT_STREAM_MAX_RETRIES = 5` guarding the
/// sampling loop) and CC's `withRetry` budget; shadow takes 3 because every
/// mid-stream retry re-generates the whole completion, and the exhaustion
/// path must stay unit-testable against the real backoff ladder
/// (500ms + 1s + 2s). Dispatch-level failures (429 / 503 / network at
/// request time) keep their own adapter retry budget — this is the
/// stream-phase twin, not a replacement.
pub(super) const STREAM_RETRY_BUDGET: u32 = 3;

/// True when a provider stream-phase failure is transient (contract 216):
/// the idle kill, a mid-stream transport error, a 5xx, or a tool-call
/// argument payload CUT mid-stream — the same transport+server family
/// codex's `is_retryable` lets the stream loop re-send. Everything else
/// fails the turn through the ordinary error face: 4xx / auth / in-band 200
/// error bodies are the upstream refusing the request (a re-send repeats the
/// refusal), and the typed overflow families have their own recovery chains.
///
/// [`ProviderError::TruncatedToolArguments`] belongs here because the wire
/// stopped, not the model: replaying the byte-identical request can produce a
/// complete payload. Its sibling [`ProviderError::BadFrame`] does NOT — a
/// completed-but-malformed tool call is the model's own output, so a replay
/// reproduces it (see `shadow_provider::tool_args` for the split).
///
/// [`ProviderError::MissingUsage`] belongs here for the same reason as the
/// truncation cut: the stream STOPPED SHORT of a frame the adapter was told to
/// require. The model's reply is not implicated, so a replay can complete the
/// stream. The 2026-11-15 field report is the shape this arm exists to
/// prevent: a delegated finder ran 2270 s / 38 rounds / 60 tool calls and was
/// killed at its verification step by a missing usage frame, discarding the
/// entire run although a replay was free to try.
fn is_transient_stream_error(error: &ProviderError) -> bool {
    match error {
        ProviderError::Upstream { status: 0, message } => {
            message == shadow_provider::STREAM_IDLE_MESSAGE
        }
        ProviderError::Upstream { status, .. } => (500..=599).contains(status),
        // A cut tool-argument payload rides the same transport family: the
        // wire stopped, not the model.
        ProviderError::Network(_)
        | ProviderError::TruncatedToolArguments { .. }
        | ProviderError::MissingUsage => true,
        _ => false,
    }
}

/// Emits one `DebugTrace` event into the timeline.
///
/// `DebugTrace` is the non-terminal diagnostic channel: the TUI renders it as
/// a trace line, `--debug` surfaces it, and `hook_face_for` maps it to NO hook
/// face — so a recovery that keeps the turn alive never fires an operator's
/// `StopFailure` hook and never paints a red error.
fn debug_trace_event(
    turn_id: &str,
    ts: chrono::DateTime<chrono::Utc>,
    seq: u64,
    category: &str,
    message: String,
) -> Event {
    Event {
        seq,
        ts,
        turn_id: turn_id.to_owned(),
        kind: EventKind::DebugTrace {
            category: category.to_owned(),
            message,
        },
        origin: None,
    }
}

/// The classified error kind for one failed turn (contract 044/091
/// vocabulary, single source): `timeout` for a stream-idle deadline, the
/// whole-turn timeout reports as `interrupted` (matching the cancellation
/// convention), `empty` for an empty success (contract 054's
/// `LoopError::EmptyResponse`, upholding the 037 no-empty-success
/// discipline), everything else `provider`. Both the in-stream `Error`
/// event and the
/// `TurnCompleted` terminal marker classify through THIS function so the
/// two faces of one failure can never drift.
pub(super) fn classify_loop_error(error: &LoopError) -> String {
    match error {
        LoopError::Provider(ProviderError::Upstream { status: 0, message })
            if message == shadow_provider::STREAM_IDLE_MESSAGE =>
        {
            "timeout".to_owned()
        }
        // Cancellation and the whole-turn deadline share the interruption
        // convention (contract 095).
        LoopError::Cancelled | LoopError::TimedOut => "interrupted".to_owned(),
        LoopError::EmptyResponse => "empty".to_owned(),
        // The reactive recovery chain exhausted (contract 198): the free
        // failure string is the wire vocabulary — no TurnCompleted shape
        // change.
        LoopError::ContextOverflow => "context_overflow".to_owned(),
        _ => "provider".to_owned(),
    }
}

/// The media-strip request-view projection of ONE message (contract 198):
/// every image content part leaves the request face, replaced by the
/// placeholder constant when a message carried nothing else. A message
/// without image parts passes through untouched — the common case pays no
/// allocation beyond the iteration.
fn strip_image_parts_view(mut message: ChatMessage) -> ChatMessage {
    let Some(parts) = message.content_parts.take() else {
        return message;
    };
    if !parts
        .iter()
        .any(|part| matches!(part, shadow_provider::ContentPart::Image { .. }))
    {
        message.content_parts = Some(parts);
        return message;
    }
    let kept: Vec<shadow_provider::ContentPart> = parts
        .into_iter()
        .filter(|part| matches!(part, shadow_provider::ContentPart::Text { .. }))
        .collect();
    message.content_parts = Some(if kept.is_empty() {
        vec![shadow_provider::ContentPart::Text {
            text: crate::prompt::texts::COMPACTION_IMAGE_STRIP_PLACEHOLDER.to_owned(),
        }]
    } else {
        kept
    });
    message
}

/// The live channel's next record, or a future that never resolves when
/// there is no channel (the select arm's neutral element, review fix
/// 187-F7): a `None` return means the channel closed and the caller stops
/// polling it for the rest of the segment.
fn live_next(
    live: Option<&mut tokio::sync::mpsc::Receiver<Event>>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Event>> + Send + '_>> {
    match live {
        Some(receiver) => Box::pin(async move { receiver.recv().await }),
        None => Box::pin(std::future::pending()),
    }
}

/// Resolves a tool argument path (absolute verbatim, relative joined onto
/// the session cwd) — the single tool-layer form (contract 172 review fix
/// F5): the lazy trigger check judges the exact path the `read` tool
/// actually read, so it shares the tool layer's own resolver instead of a
/// re-typed copy that could drift.
pub(super) fn resolve_tool_path(cwd: &std::path::Path, raw: &str) -> std::path::PathBuf {
    crate::builtin::resolve_path(cwd, raw)
}

impl AgentLoop {
    /// One message's contribution to the conversation digest: role, text
    /// content and tool-call id fold independently, so a rewrite changes
    /// at least one while pure appends leave every existing message's
    /// digest byte-identical. Cheap byte hashing — no serialization on
    /// this per-turn path.
    ///
    /// (A previous edit left `run_turn`'s doc comment and its
    /// `too_many_lines` allow spliced above this leaf function: the doc
    /// described a turn driver that is not here, and the allow suppressed the
    /// lint for a thirty-line digest instead of for `run_turn` — which carries
    /// its own `expect`. Both now sit where they belong.)
    fn conversation_message_digest(message: &shadow_provider::ChatMessage) -> u64 {
        let mut digest = shadow_protocol::fnv1a(message.role.as_bytes());
        if let Some(content) = &message.content {
            digest ^= shadow_protocol::fnv1a(content.as_bytes()).rotate_left(17);
        }
        if let Some(id) = &message.tool_call_id {
            digest ^= shadow_protocol::fnv1a(id.as_bytes()).rotate_left(31);
        }
        digest
    }

    /// Re-anchors the sticky conversation node (contract 190 批3b修订,
    /// DIAG-1 review round 2): `anchor` names the stable prefix length and
    /// its digest. When the CURRENT stable prefix still folds to the
    /// anchored hash at the anchored length, the store has only appended —
    /// the node stays untouched. Anything else (a content rewrite, a
    /// shortened store, first contact) re-derives the node from the whole
    /// current stable prefix. Returns `(anchor_len, anchor_hash, node)`.
    fn reanchor_conversation(
        messages: &[shadow_provider::ChatMessage],
        anchor: (usize, u64),
        node: u64,
    ) -> (usize, u64, u64) {
        let candidate = messages.len().saturating_sub(1);
        if candidate == 0 {
            return (0, 0, 0);
        }
        let mut digest = 0_u64;
        let mut at_anchor: Option<u64> = None;
        for (index, message) in messages.iter().take(candidate).enumerate() {
            digest = digest.rotate_left(5) ^ Self::conversation_message_digest(message);
            if index + 1 == anchor.0 {
                at_anchor = Some(digest);
            }
        }
        if at_anchor == Some(anchor.1) {
            return (anchor.0, anchor.1, node);
        }
        (candidate, digest, digest)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "run_turn is the turn state machine: the boundary sequence (prune/alternation → sticky conversation anchor → per-turn resets → control-plane drains → head injections → provider loop) is the contract's ordering skeleton; splitting it would hide the sequence the turn contracts pin"
    )]
    pub async fn run_turn(&mut self) -> Result<Vec<Event>, LoopError> {
        // The emission pipeline restarts with the turn (contract 213
        // revision; 2026-09-25 review revision AG-2b): the mirror reflects
        // exactly THIS turn's emitted events, the open-delta run of the
        // previous tail closes, and the live-forward ledger clears — every
        // spawn completes within the turn that owns it, so its keys are dead
        // weight by the time a new turn begins.
        self.events.re_baseline();
        if self.is_cancelled() {
            return Err(LoopError::Cancelled);
        }
        // REQ-SHADOW-DEBUG (loop channel): one row per turn. The row is built
        // only when the session emits traces, so the default session pays one
        // virtual call at each boundary and nothing else.
        let turn_started = std::time::Instant::now();
        // A tool-execution segment dropped by a previous turn's timeout leaves
        // an unsent `assistant_tool_calls` message with no matching tool
        // results; pruning it keeps the next request well-formed instead of
        // sending tool calls with no tool messages (contract 005, the
        // unsent-orphan prune). The prune
        // can leave two user turns adjacent (`[user q1, user q2]`), a shape
        // the Anthropic Messages API rejects (`roles must alternate`, 400):
        // re-establish role alternation before anything else reads the store
        // (contract 112).
        // 2026-09-25 review revision AG-5: the prune reports its removed
        // ORIGINAL indices so the staged collapse spans shift with the
        // store — coordinates are maintained at every mutation, not just
        // rebuilds (who reshapes the store maintains the coordinates).
        let pruned = self.prefix.messages_mut().prune_orphaned_tool_calls();
        self.compaction.collapse_mut().shift_after_removals(&pruned);
        self.ensure_role_alternation();
        // Contract 190 批3b修订 (third-party review DIAG-1, user verdict =
        // stable tail; review round 2 redesign): re-anchor the STICKY
        // conversation node. A matching anchor hash at the anchored length
        // proves the stable prefix only APPENDED and the node stays, so
        // the TTL / idle / server-side causes stay reachable across real
        // turns (whose replies differ); a mismatch or a shorter prefix is
        // a history rewrite — the node re-derives and
        // ConversationChanged fires.
        let (anchor_len, anchor_hash, node) = Self::reanchor_conversation(
            self.prefix.conversation(),
            {
                let (len, hash, _) = self.compaction.conversation_anchor();
                (len, hash)
            },
            self.compaction.conversation_node(),
        );
        self.compaction
            .set_conversation_anchor(anchor_len, anchor_hash, node);
        self.publish_ctx_snapshot();
        // The request memo is per-turn: a new turn starts from a full build so
        // no tail from the previous turn leaks into this request (contract
        // 068).
        self.budget.drop_request_cache();
        // Reactive recovery budgets are per-turn (contract 198): the strip
        // projection too — a later turn re-applies it on demand if the
        // overflow recurs. The mid-stream idle re-dispatch budget is NOT
        // reset here: it re-arms per dispatch round in `drive_turn`
        // (contract 216 revision).
        self.policy.arm_turn();
        // Contract 229 review fix: the subagent feedback cap is per turn, and
        // the reset sits HERE (before the head drain) — not in `drive_turn` —
        // because a head-drain injection must count toward the cap, and
        // `drive_turn`'s head is reached only after this point.
        self.reminders.arm_turn();
        self.compaction.arm_collapse_drain();
        self.compaction.clear_collapse_failures();
        let turn_id = self.budget.advance_turn();
        let mut events = Vec::new();
        // Drain control-plane events (steer) queued outside the turn, tagged
        // with this turn's id and seq so they are persisted and resumed
        // (contract 044).
        for mut event in self.events.drain_pending() {
            event.seq = next_seq(&events);
            event.turn_id.clone_from(&turn_id);
            self.emit_event(&mut events, event).await;
        }

        // Contract 184 F4: background hook failures queued since the last
        // boundary join the stream here, with the same envelope treatment —
        // observable, persisted, never silently lost. The same drain covers
        // F7: an `agent`-form HOOK spawns its subagent outside the tool
        // phase, so its lifecycle events would sit in the runner's sink
        // until some later `task` call drained them — a boundary drain gives
        // them a deterministic path into the session log.
        self.drain_pending_hook_events(&mut events, &turn_id).await;
        // Contract 187 attribution: seq is assigned, turn_id is NOT
        // overwritten — the child's lifecycle events group under their own
        // subagent_id with origin records riding along. Events already
        // live-forwarded during a tool segment are skipped (review fix
        // 187-F7): the forwarded set is the single dedup face, so a record
        // reaches the stream exactly once whichever face delivered it.
        if let Some(runner) = self.deps.context().subagent() {
            for mut event in runner.drain_events() {
                if self.already_live_forwarded(&event) {
                    continue;
                }
                event.seq = next_seq(&events);
                let verdict = self.emit_event(&mut events, event).await;
                // Contract 229 review fix: the head face consumes the verdict
                // too. At the turn head no tool_result messages are pending,
                // so the injection is immediately order-safe (the 172/174
                // tail shape — consecutive user messages are an accepted
                // face here).
                if let HookVerdict::Feedback { text: reason, .. } = verdict {
                    self.inject_subagent_feedback(&reason, &mut events, &turn_id);
                }
            }
        }
        // The prompt face (contract 163): the `UserPrompt` event itself was
        // produced by `submit_prompt` OUTSIDE the loop (the caller persists
        // it), so it never flows through the emit anchor. The hook fires
        // here instead — the point where the prompt enters the turn — with
        // the same dispatch arm and the same fire-and-forget semantics. A
        // prompt-form hook (contract 184 F6 revision) INJECTS additional
        // context after the submitted prompt (claude-code parity: the
        // stdout never replaces the prompt text); the injection rides the
        // 172/174 tail-reminder channel, so the text face, the parts face
        // and the resumed replay all carry the same conversation.
        if let Some(prompt) = self.take_pending_prompt_hook_text() {
            // Contract 229: an expanded submission (MCP prompt / slash
            // command) fires the expansion face FIRST, with the final
            // prompt as the message payload; a plain submission never
            // arms the flag, so it never fires the face.
            if self.take_pending_prompt_expansion() && self.hooks_installed() {
                let context = shadow_hooks::HookContext {
                    payload: shadow_hooks::EventPayload::Text(prompt.clone()),
                    ..self.hook_identity_context(self.deps.context().cwd().get())
                };
                // AWAITED, not background: the expansion face is ordered
                // before the submit face deterministically (the spec pins
                // the order), and the run is bounded by the hook timeout.
                let _unused = self
                    .fire_face_awaited(
                        super::hooks::HookFace::UserPromptExpansion,
                        context,
                        &mut events,
                        &turn_id,
                    )
                    .await;
            }
            let prompt_kind = EventKind::UserPrompt {
                text: prompt,
                display_text: String::new(),
                // This synthetic kind exists only to dispatch hooks against
                // the prompt face; the real submission (with its IDE digest)
                // was already recorded by `submit_prompt_parts`.
                ide_summary: String::new(),
                images: Vec::new(),
            };
            if self.hooks_installed()
                && let HookVerdict::ContextInjected { kind, content } = self
                    .dispatch_hooks(&mut events, &prompt_kind, &turn_id)
                    .await
            {
                // The injected body rides the tail-reminder channel AFTER
                // the submitted prompt (172/174 same append face): the
                // message store gains one user message, the session list
                // one persisted record — both faces replay identically on
                // resume. The submitted prompt text is untouched.
                self.emit_tail_injection(&mut events, &turn_id, content, kind);
            }
        }
        // (core-agent N5, third-party review 2026-10-05): the capture that
        // used to feed TurnStarted's ts moved to the event itself — the
        // stale-notice injections between the old capture and the event
        // made the same turn's ts non-monotonic under a system clock.
        // Contract 180 (2026-09-23 revision): the post-dream stale notices
        // the background dream task parked drain at the turn head — each
        // rides the tail-reminder channel (system-reminder wrap, the
        // 174/204 append face: tail-append growth keeps the cache-prefix
        // law intact) with its persisted announcement event.
        let notices = self.reminders.take_memory_notices();
        for notice in notices {
            let body = format!(
                "{open}{inner}{close}",
                open = shadow_instructions::REMINDER_OPEN,
                inner = notice.inner,
                close = shadow_instructions::REMINDER_CLOSE
            );
            let kind = EventKind::MemoryStaleReminder {
                topics: notice.topics,
                content: body.clone(),
            };
            self.emit_tail_injection(&mut events, &turn_id, body, kind);
        }
        let started = Event {
            seq: next_seq(&events),
            // Sampled NOW, not the `now` captured before the stale-notice
            // injections above (third-party review 2026-10-05, core-agent
            // N5): those injections run between the capture and this event,
            // so under a system clock the stale notice's ts could land AFTER
            // TurnStarted's — the same turn's records non-monotonic. seq
            // stays the identity; ts just must not walk backwards.
            ts: self.deps.now(),
            turn_id: turn_id.clone(),
            kind: EventKind::TurnStarted {
                model: self.deps.provider().model().to_owned(),
                provider: self.deps.provider().name().to_owned(),
            },
            origin: None,
        };
        self.emit_event(&mut events, started).await;

        // Production compaction drivers (contract 102): time-based
        // micro-compaction runs FIRST and short-circuits the auto-compaction
        // threshold. Both are best-effort — a Busy mutex or a summary failure
        // skips the trigger and never aborts the turn. A triggered round
        // replaces the session messages and marks the next recorded turn as
        // post-compaction (excluded from the steady-state cache window).
        // Each turn gets its own mid-turn compaction budget (the gate below
        // runs once per provider phase).
        self.compaction.reset_mid_turn_rounds();
        self.compact_for_turn(&mut events).await;

        // Lazy instruction channel (contract 172): the turn's first provider
        // request is assembled AFTER this injection so the collected
        // reminders ride the tail of the message flow the request builds.
        self.inject_lazy_instructions(&turn_id, &mut events).await;

        // The task tail reminder intentionally does NOT run here: a shadow
        // turn is one user prompt plus an unbounded provider/tool loop
        // (median 34 requests, measured), so a turn-boundary sample never
        // reaches its window in the sessions that need it. The boundary
        // runs at every request head inside `drive_turn` instead (contract
        // 174, 2026-11-08 revision) — the first loop iteration subsumes the
        // old turn-head arm.

        let turn_started_at = std::time::Instant::now();
        let outcome = match self.policy.turn_timeout() {
            // Opt-in whole-turn wall clock (shadow-143); `None` leaves the
            // turn bounded by the provider layer's idle wrapper alone.
            Some(limit) => {
                tokio::time::timeout(limit, self.drive_turn(&turn_id, &mut events)).await
            }
            None => Ok(self.drive_turn(&turn_id, &mut events).await),
        };
        // Turn terminal marker (shadow-162 review fix): every turn — success
        // or failure — ends with one `TurnCompleted` event as the wire-visible
        // boundary, so streaming consumers key end-of-turn on this event
        // instead of guessing from frame shapes (`text_delta` is not
        // terminal: a narrating turn emits text before tool phases). The
        // usage report rides along when the provider reported one this turn;
        // the classified failure kind rides along when it failed.
        let (failure_kind, result) = match outcome {
            // Contract 200: the turn-boundary staging runs at the turn's
            // successful close — synchronous, one small request, no
            // background task. It sits INSIDE the same whole-turn wall clock
            // as the provider phases (contract 038): a stalled staging
            // request ends the turn TimedOut like any other phase, it never
            // extends the turn past the configured limit.
            Ok(Ok(())) => {
                // Contract 200 批2修订 (third-party review C-4): the
                // staging budget is the turn clock's REMAINDER — the whole
                // wall clock already spent by the provider phases above.
                // The old form handed staging a FRESH full `limit`, so a
                // turn could legitimately run ~2× the configured ceiling.
                let staged = if let Some(limit) = self.policy.turn_timeout() {
                    let elapsed = turn_started_at.elapsed();
                    match limit.checked_sub(elapsed) {
                        Some(remaining) => {
                            tokio::time::timeout(remaining, self.collapse_stage_at_boundary())
                                .await
                                .is_ok()
                        }
                        None => false,
                    }
                } else {
                    self.collapse_stage_at_boundary().await;
                    true
                };
                if staged {
                    (None, Ok(()))
                } else {
                    (Some("interrupted".to_owned()), Err(LoopError::TimedOut))
                }
            }
            Ok(Err(error)) => (Some(classify_loop_error(&error)), Err(error)),
            Err(_elapsed) => (Some("interrupted".to_owned()), Err(LoopError::TimedOut)),
        };
        let turn_completed = Event {
            seq: next_seq(&events),
            ts: self.deps.now(),
            turn_id: turn_id.clone(),
            kind: EventKind::TurnCompleted {
                usage: self
                    .budget
                    .take_turn_usage()
                    .map(|(hit, miss, completion)| TurnUsageReport {
                        prompt_cache_hit_tokens: hit,
                        prompt_cache_miss_tokens: miss,
                        completion_tokens: completion,
                    }),
                failure: failure_kind.clone(),
            },
            origin: None,
        };
        self.emit_event(&mut events, turn_completed).await;
        // The Stop/StopFailure suppression is consumed by exactly this
        // finalization (contract 198): every later event dispatches hooks
        // normally again.
        self.policy.arm_stop_hooks();
        // Contract 184 F1: the stop face ran AWAITED inside that emit (its
        // hooks are the turn tail), so any background hook failures queued
        // mid-turn are drained now — the boundary after the awaited stop —
        // keeping the persistence promise before the turn's events return.
        self.drain_pending_hook_events(&mut events, &turn_id).await;
        // The timeout arm's classified error event must still enter the
        // stream (the in-flight provider phase was dropped by the deadline —
        // contract 038/091): emit it before the failure is returned so the
        // `TurnCompleted.failure` class and the retained error event agree.
        if let Err(LoopError::TimedOut) = &result {
            let timeout_event = Event {
                seq: next_seq(&events),
                ts: self.deps.now(),
                turn_id: turn_id.clone(),
                kind: EventKind::Error {
                    kind: "interrupted".to_owned(),
                    message: "turn timed out".to_owned(),
                },
                origin: None,
            };
            self.emit_event(&mut events, timeout_event).await;
        }
        // Turn-end driver of the auto-clear sweep (contract 174 revision):
        // the reminder boundary is pure-read, so the dwell clear lives here
        // at every turn end (success or failure alike); a cleared list
        // publishes the EMPTY snapshot event, so the display folds the
        // clear instead of trailing the store.
        self.turn_end_task_sweep(&turn_id, &mut events).await;
        // last_events is the error-path view only: a failed turn's terminal
        // events (including the error event) are retained for callers to
        // record or audit; a successful turn does not grow it, so the retained
        // view stays the most recent failure (contract 068).
        if result.is_err() {
            self.events.retain_failed_turn(&events);
        }
        let elapsed_ms = u64::try_from(turn_started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let outcome = failure_kind.clone().unwrap_or_else(|| "ok".to_owned());
        let event_count = events.len();
        let debug = self.debug_emitter();
        debug.emit_with(shadow_protocol::DebugChannel::Loop, || {
            format!("turn outcome={outcome} duration_ms={elapsed_ms} events={event_count}")
        });
        result.map(|()| events)
    }

    /// Injects an assistant error placeholder message after a failed turn so
    /// the NEXT user message never lands adjacent to the previous user message
    /// (`[user, user]`). The Anthropic Messages API rejects consecutive
    /// same-role turns (`roles must alternate`, 400), so a failed provider
    /// round must still leave an assistant turn above the next injection
    /// (contract 099 — matching the reference harness's
    /// `createAssistantAPIErrorMessage`). The message is a PLAIN text block
    /// (no tool calls) so every adapter serializes it as a legal assistant
    /// turn, and it is marked sent so it joins the next request's wire prefix
    /// (contract 005 immutability).
    ///
    /// The line carries the closed error CLASS only, never the provider's
    /// free-form message: that message is external data (contract 033) and
    /// unbounded (a gateway 502 body is whatever the gateway sent), and this
    /// message is frozen into the prefix forever — embedding the body would
    /// bypass the sanitize/boundary pipeline and freeze third-party bytes into
    /// every later request. The class is still enough for the model to know
    /// the previous attempt failed; the operator reads the details in the
    /// timeline's `Error` event.
    pub(super) fn inject_assistant_failure_placeholder(&mut self, error: &LoopError) {
        let placeholder = format!(
            "{}{}]",
            Self::FAILURE_PLACEHOLDER_PREFIX,
            classify_loop_error(error)
        );
        // The dedup is ROLE-based, not content-based (contract 107): the
        // placeholder's job is to keep the next user injection from landing
        // adjacent to a user message — when the tail is ANY assistant message
        // that job is already done, and appending would manufacture a
        // `[assistant, assistant]` adjacency (a 400 on the Messages API).
        // Content matching alone would stack a second assistant after a
        // trailing assistant_tool_calls announcement or a plain-text reply.
        let tail_is_assistant = self
            .prefix
            .conversation()
            .last()
            .is_some_and(|message| message.role == "assistant");
        if tail_is_assistant {
            return;
        }
        self.prefix
            .messages_mut()
            .push(ChatMessage::text("assistant", placeholder));
        self.prefix.messages_mut().mark_sent();
        self.publish_ctx_snapshot();
    }

    /// The alternation gap-filler text (contract 112): a plain assistant
    /// text message re-establishing role alternation when a prune leaves two
    /// user turns adjacent. Plain text (no tool calls) so every adapter
    /// serializes it as a legal assistant turn — the same shape contract 099
    /// uses for its failure message. The wording carries codex's
    /// `TurnAborted::INTERRUPTED_GUIDANCE` semantics (turn_aborted.rs:9) so
    /// the model reads real context, not an opaque label.
    pub(super) const ALTERNATION_GAP_FILLER: &str = "(The previous turn was interrupted on purpose; its tool calls may have partially executed.)";

    /// Leading tag of the assistant failure placeholder (contract 099). Kept a
    /// constant so the shape recognizer (`is_harness_authored_assistant`) and
    /// the producer cannot drift; the tag is followed by the closed error
    /// class and `]`, never by provider text.
    pub(super) const FAILURE_PLACEHOLDER_PREFIX: &str = "[assistant error: ";

    /// The class a legacy free-form placeholder projects to: it says only
    /// "the previous attempt failed", which is all contract 099 needs. The
    /// value equals `classify_loop_error`'s catch-all arm by construction
    /// (`test_legacy_placeholder_projects_to_the_classifier_fallback` pins
    /// the pair) — that arm keeps its literal because a structural guard
    /// reads it, so this constant cannot be spelled from it.
    pub(super) const FAILURE_CLASS_FALLBACK: &str = "provider";

    /// Whether `message` is a plain-text user turn: no tool carrier, no
    /// parts face, and real text. Only these can be MERGED into one user
    /// message by the alternation repair — anything richer keeps the
    /// assistant gap-filler (the one shape every adapter serializes).
    fn plain_text_user(message: &ChatMessage) -> bool {
        message.role == "user"
            && message.content_parts.is_none()
            && message.tool_calls.is_none()
            && message.tool_call_id.is_none()
            && message.content.is_some()
    }

    /// The inclusive end of a maximal run of adjacent plain-text user turns
    /// starting at `start`, when the run sits ABOVE the sent boundary.
    /// `None` when the run is a single message (nothing to merge) or when
    /// it touches frozen bytes — a merge rewrites the surviving message, so
    /// it must never touch the stable prefix (contract 005).
    ///
    /// Why merging exists (production defect 2026-11-02, sessions
    /// 01a18cca / 01a194cb): the tail-append reminder channels (memory
    /// recall 160, lazy 172, steer, hook context) legitimately leave a user
    /// turn above the operator's fresh prompt. The old repair put a
    /// FABRICATED assistant message between the two; the model sometimes
    /// echoed that sentence as its own reply, the echo was stored as a
    /// genuine assistant turn, and from then on every round of every turn
    /// re-emitted the same sentence (completion_tokens=33, empty turns)
    /// until the conversation was abandoned. Merging preserves every byte
    /// the model needed while never fabricating conversation content.
    fn mergeable_user_run(messages: &[ChatMessage], start: usize, sent: usize) -> Option<usize> {
        if start < sent || !Self::plain_text_user(&messages[start]) {
            return None;
        }
        let mut end = start;
        while end + 1 < messages.len()
            && end + 1 >= sent
            && Self::plain_text_user(&messages[end + 1])
        {
            end += 1;
        }
        (end > start).then_some(end)
    }

    /// Merges the plain-text user run `start..=end` into ONE user turn, in
    /// content order with the blank-line separator the tail-append channels
    /// already use between blocks. The first member's metadata (no tool
    /// carrier, no parts face) is the merged message's shape by
    /// construction.
    fn merge_user_run(messages: &[ChatMessage], start: usize, end: usize) -> ChatMessage {
        let mut merged = messages[start].clone();
        let mut text = merged.content.take().unwrap_or_default();
        for member in &messages[start + 1..=end] {
            let part = member.content.as_deref().unwrap_or_default();
            if !text.is_empty() && !part.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(part);
        }
        merged.content = Some(text);
        merged
    }

    /// Re-establishes role alternation after the orphan prune (contract 112):
    /// a timeout-dropped tool segment can leave the store ending
    /// `[user q1, user q2]`, and the prune removes the orphan WITHOUT
    /// restoring the alternation the Anthropic Messages API requires.
    /// A `[user, user]` run above the sent boundary is MERGED into one user
    /// turn (no fabricated assistant content — see `mergeable_user_run`);
    /// a run that touches the frozen prefix gets an assistant gap-filler
    /// instead. An `[assistant, assistant]` run drops every later member that
    /// is unsent (timeout remnants whose tool calls the prune already
    /// cleared — the first assistant anchors the turn, so no content is
    /// lost). The sent boundary moves with the repair: a gap-filler inserted
    /// below the boundary joins the frozen prefix while the live unsent
    /// prompt stays unsent, so a compaction round still preserves it
    /// (contract 104).
    pub(super) fn ensure_role_alternation(&mut self) {
        // The repair is rare: scan the BORROW first so the common
        // (alternating) store never pays a full deep copy — the copy is only
        // made when a same-role pair actually exists (contract 112; a
        // per-turn unconditional clone would re-introduce the R8-confirmed
        // full-store copy class).
        let sent = self.prefix.messages().sent_count();
        let needs_repair = self.prefix.conversation().windows(2).any(|pair| {
            let role = pair[0].role.as_str();
            matches!(role, "user" | "assistant") && pair[0].role == pair[1].role
        });
        if !needs_repair {
            return;
        }
        let original = self.prefix.conversation().to_vec();
        // 2026-09-25 review revision AG-5: staged collapse spans are message
        // INDICES, so the rebuild must report where every survivor landed —
        // the map relocates each span past the fillers/culls below it
        // (spans live in the sent region and only unsent members are culled,
        // so every covered message survives). Who reshapes the store
        // maintains the coordinates. 2026-09-26 review fix (AG-5 cost): the
        // map is only built when the store actually stages spans — the
        // overwhelmingly common span-free session pays neither the O(n)
        // allocation nor the per-survivor writes.
        let need_span_map = self.compaction.collapse().has_spans();
        let mut orig_to_new: Vec<Option<usize>> = if need_span_map {
            vec![None; original.len()]
        } else {
            Vec::new()
        };
        let mut rebuilt = Vec::with_capacity(original.len() + 1);
        let mut new_sent = 0usize;
        let mut index = 0usize;
        while index < original.len() {
            let is_same_role_pair = index + 1 < original.len()
                && matches!(original[index].role.as_str(), "user" | "assistant")
                && original[index].role == original[index + 1].role;
            if is_same_role_pair && original[index].role == "user" {
                // A `[user, user]` run ABOVE the sent boundary is MERGED
                // into one user turn: both members are unsent harness tails
                // plus the live prompt, and a fabricated assistant turn here
                // handed the model a sentence it echoed back (see
                // `mergeable_user_run`). Content order is preserved.
                if let Some(end) = Self::mergeable_user_run(&original, index, sent) {
                    let merged = Self::merge_user_run(&original, index, end);
                    rebuilt.push(merged);
                    if need_span_map {
                        for slot in &mut orig_to_new[index..=end] {
                            *slot = Some(rebuilt.len() - 1);
                        }
                    }
                    index = end + 1;
                    continue;
                }
                // A pair that touches the sent boundary cannot be merged
                // without rewriting frozen bytes. It gets the assistant
                // gap-filler between the two turns: the first member joins
                // the frozen prefix while the live prompt stays unsent.
                // Inserting a filler breaks the run, so longer
                // `[user, user, ...]` chains converge pair by pair.
                rebuilt.push(original[index].clone());
                if need_span_map {
                    orig_to_new[index] = Some(rebuilt.len() - 1);
                }
                if index < sent {
                    new_sent += 1;
                }
                rebuilt.push(ChatMessage::text(
                    "assistant",
                    AgentLoop::ALTERNATION_GAP_FILLER,
                ));
                if index < sent {
                    new_sent += 1;
                }
                index += 1;
                continue;
            }
            if is_same_role_pair && original[index].role == "assistant" {
                // An `[assistant, assistant, ...]` run: the first member
                // anchors the turn; every later member that is unsent is a
                // timeout remnant (the prune already cleared its calls) and
                // is culled so the run CONVERGES to one assistant — the
                // request always alternates, for any run length (contract
                // 112). Members below the sent boundary are frozen and stay
                // untouched.
                rebuilt.push(original[index].clone());
                if need_span_map {
                    orig_to_new[index] = Some(rebuilt.len() - 1);
                }
                if index < sent {
                    new_sent += 1;
                }
                while index + 1 < original.len()
                    && original[index + 1].role == "assistant"
                    && index + 1 >= sent
                {
                    index += 1;
                }
                index += 1;
                continue;
            }
            rebuilt.push(original[index].clone());
            if need_span_map {
                orig_to_new[index] = Some(rebuilt.len() - 1);
            }
            if index < sent {
                new_sent += 1;
            }
            index += 1;
        }
        // 2026-09-25 review revision AG-5: relocate the staged spans through
        // the survivor map BEFORE the rebuilt store is committed, so the
        // next request view projects the markers over the right messages.
        if need_span_map {
            self.compaction
                .collapse_mut()
                .remap_after_rebuild(&orig_to_new);
        }
        self.prefix.replace_store(rebuilt);
        self.prefix.messages_mut().mark_prefix_sent(new_sent);
        // The repair shifted the conversation under the usage anchor's
        // covered boundary (contract 181 revision): a gap-filler inserted
        // below it moves already-priced messages right, so slicing the tail
        // at the old index would re-estimate a message the report already
        // covered. Drop the anchor — the rebuilt store estimates in full
        // until the next usage report re-anchors (the same rule as the
        // compaction rebuild points).
        self.compaction.drop_pricing();
        self.publish_ctx_snapshot();
    }

    /// Drives the provider/tool iterations of one turn. There is NO
    /// tool-round ceiling: the loop runs until the model stops requesting
    /// tools, exactly like the reference harnesses (pi/codex/claude-code
    /// have no per-turn round cap — shadow-143). The physical runaway bound
    /// is the context window + auto-compaction. The sole stream-idle
    /// authority is the provider layer's `with_idle_timeout` wrapper
    /// (contract 091): a hanging request surfaces as the provider's idle
    /// error through the phase stream, and core is bounded only by the
    /// caller's OPT-IN whole-turn timeout (which drops this future — the
    /// `TimedOut` error never flows through the phase error handling below,
    /// contract 095).
    #[expect(
        clippy::too_many_lines,
        reason = "the driver reads as one boundary-ordered script; the 198 recovery arm lives beside the error face it reuses, and splitting it would hide the ordering the turn contract pins"
    )]
    async fn drive_turn(
        &mut self,
        turn_id: &str,
        events: &mut Vec<Event>,
    ) -> Result<(), LoopError> {
        // Contract 229: the consecutive stop-block count is per turn.
        self.reminders.arm_stop_continuations();
        let mut text_index = 0u32;
        // The cancel handle for the retry backoff sleep (contract 216): the
        // stream poll already races the flag; the sleep must too.
        let cancel_signal = self.cancel.signal();
        // Set when a reactive recovery arm fired (contract 198): the FIRST
        // provider phase that succeeds afterwards proves the chain worked
        // and resets the auto breaker (same reset a successful auto round
        // applies).
        let mut recovery_pending_success = false;
        // Mid-turn queued-prompt injection gate (contract 224): the FIRST
        // iteration assembles the turn's own opening request — no tool
        // results exist to react to, and the 223 turn-end drain chain owns
        // that arrival path. The flag arms AT THE TOOL-RESULT JOIN (right
        // after `execute_tool_calls`, review F-4) — the phase essence, not
        // an iteration count — so any future loop-body arm that skips tool
        // execution can never flip it: the loop head reads the CC snapshot
        // point, query.ts:1654-1696, only when tool results just landed.
        let mut after_tool_results = false;
        loop {
            if self.is_cancelled() {
                return Err(LoopError::Cancelled);
            }
            // The mid-stream retry budget and its backoff ladder re-arm at
            // EVERY dispatch round (contract 216 revision): codex declares
            // its `ResponsesStreamRetryState` inside the per-sampling-step
            // function, so a round that burned reconnects never taxes the
            // next round — the old per-turn budget surfaced a later stall
            // as "attempt 3/3" and failed the turn one stall early.
            self.policy.arm_round();
            let mut retry_backoff = shadow_provider::ExponentialBackoff::new();
            // LSP diagnostics injection (contract 204, D2 定夺默认开;
            // 2026-09-17 修订): drained before EVERY provider request —
            // the first loop iteration subsumes the old turn-boundary arm,
            // and every later iteration gives the model the findings from
            // the previous tool round's edits in the very next request (CC
            // parity) instead of holding them until the turn ends. Tail
            // append only: the block rides the message tail and the
            // existing messages never change (cache-prefix law); the
            // injection is persisted as one `LspDiagnosticsInjected` event
            // so resume/rebuild replays it byte-for-byte. The subagent
            // context never carries `lsp_diagnostics` (the child builder
            // skips the field), so the 仅主循环 gate is structural: a
            // child turn reads `None` here and pays one branch.
            self.lsp_diagnostics_before_request(turn_id, events);
            // Memory recall (contract 160, 2026-11-03 revision): taken at
            // every request head so a selection that settled during the
            // previous round trip rides THIS one. Sync try-take — a running
            // selector costs the request nothing.
            self.recall_before_request(turn_id, events);
            // Freshness scan (contract 225): externally changed tracked
            // files inject AFTER the diagnostics block — the tail order the
            // model reads is [LSP findings, file-change notices, queued
            // operator text], the operator's words still last before the
            // request (2026-09-30b: the head comment claimed the opposite
            // order and lied against the wire).
            self.changed_files_before_request(turn_id, events).await;
            // Task tail reminder (contract 174 revision, 2026-11-08): one
            // `<system-reminder>` user message rides the conversation tail
            // after ten request rounds without a successful task mutation
            // and with open work on the session list. It runs HERE, at every
            // request head, because a shadow turn is one user prompt plus an
            // unbounded provider/tool loop — a turn-boundary sample could
            // never reach its window inside the long turns where the list
            // goes stale (the same defect class 5a3329b fixed for recall).
            // The counter gate runs before any disk access; the store is
            // read only when the window opens. Contract 206: the reminder
            // rides the BUILT-IN task-tool face — name presence alone would
            // let an extension tool named TaskCreate arm the boundary while
            // its idle rounds never touch the built-in's store file, so the
            // reminder would fire with no tool to act on.
            if self.deps.registry().is_builtin("TaskCreate") {
                self.task_reminder_boundary(turn_id, events).await;
            }
            // Mid-turn queued-prompt injection (contract 224): queued prompt
            // lines join THIS turn's next request as tail user messages,
            // after the LSP block so the operator's text stays the last
            // thing before the request. Drain-once: the source empties what
            // it returns, so provider retries and the 198 recovery chain
            // re-read the appended messages instead of re-draining.
            if after_tool_results {
                self.queued_prompts_before_request(turn_id, events);
            }
            // The MID-TURN compaction gate (auto-compaction-trigger rule):
            // assessed before EVERY provider request, because this turn's own
            // growth is unbounded — a response may spend the model's whole
            // output ceiling and the tool loop has no round cap (shadow-143).
            // Waiting for the next turn head is what lets a single turn walk
            // past the hard window and kill the session: measured on session
            // `01a19636`, turn-6 entered at 950,113 tokens (96.6% of the
            // effective window) and ended at 995,510 with work still running.
            self.compact_before_round(events).await;
            let phase = loop {
                match self
                    .run_provider_phase(turn_id, events, &mut text_index)
                    .await
                {
                    Ok(phase) => break phase,
                    Err(LoopError::Cancelled) => return Err(LoopError::Cancelled),
                    Err(error @ LoopError::Provider(_))
                        if self.policy.reactive_recovery_enabled()
                            && Self::is_typed_context_overflow(&error) =>
                    {
                        // Reactive overflow recovery (contract 198): one
                        // chain step per typed overflow. `true` — an arm
                        // fired, the provider phase re-dispatches; `false` —
                        // exhausted: finalize through the SAME error face
                        // below (Error event + placeholder) with the
                        // Stop/StopFailure hook faces suppressed (the
                        // death-spiral guard, CC query.ts:1143-1147).
                        if self.recover_from_overflow(events, &error).await {
                            // The chain's re-dispatch is a NEW request: it
                            // re-arms the stream budget and ladder like any
                            // round head (contract 216 revision).
                            self.policy.arm_round();
                            retry_backoff = shadow_provider::ExponentialBackoff::new();
                            recovery_pending_success = true;
                            continue;
                        }
                        self.policy.suppress_stop_hooks();
                        let kind = classify_loop_error(&LoopError::ContextOverflow);
                        self.emit_event(
                            events,
                            Event {
                                seq: next_seq(events),
                                ts: self.deps.now(),
                                turn_id: turn_id.to_owned(),
                                kind: EventKind::Error {
                                    kind,
                                    message: error.to_string(),
                                },
                                origin: None,
                            },
                        )
                        .await;
                        self.inject_assistant_failure_placeholder(&LoopError::ContextOverflow);
                        return Err(LoopError::ContextOverflow);
                    }
                    Err(LoopError::Provider(ref error))
                        if self.policy.may_retry() && is_transient_stream_error(error) =>
                    {
                        // Mid-stream retry (contract 216), the codex
                        // `responses_retry.rs` structure: a transient
                        // stream-phase failure (the idle kill, a transport
                        // drop, a 5xx) means the SAME request is rebuilt
                        // from the message store (byte-identical, warm
                        // cache prefix) and re-sent after bounded backoff —
                        // the dispatch-level adapter retry loop's missing
                        // stream-phase twin. The stalled attempt's partial
                        // text stays in the timeline; the `StreamRetried`
                        // face (codex's "Reconnecting... n/max"
                        // WarningEvent) closes the open blocks so the
                        // regenerated stream renders as a fresh one. Budget
                        // exhaustion and every non-transient class fall
                        // through to the ordinary error face below.
                        let attempt = self.policy.spend_attempt();
                        let wait = retry_backoff.next_interval();
                        // codex order: surface the reconnect face FIRST, then
                        // sleep — the user sees the retry before the wait,
                        // never a silent gap. The sleep races the cancel
                        // flag (contract 197 shape): an interrupt during the
                        // backoff aborts instead of waiting it out.
                        tracing::warn!(
                            name: "turn.stream_retry",
                            turn_id,
                            attempt,
                            retry_in_ms = wait.as_millis(),
                            "transient provider stream failure; reconnecting"
                        );
                        self.emit_event(
                            events,
                            Event {
                                seq: next_seq(events),
                                ts: self.deps.now(),
                                turn_id: turn_id.to_owned(),
                                kind: EventKind::StreamRetried {
                                    attempt,
                                    max_retries: self.policy.stream_retry_budget(),
                                },
                                origin: None,
                            },
                        )
                        .await;
                        tokio::select! {
                            biased;
                            () = wait_cancelled(cancel_signal.clone()) => {
                                return Err(LoopError::Cancelled);
                            }
                            () = tokio::time::sleep(wait) => {}
                        }
                    }
                    // Retry budget exhausted on a CUT tool-argument payload:
                    // do not kill the turn. The model never saw why its call
                    // vanished, so give it the one piece of information that
                    // lets it act — its JSON arguments were cut mid-stream and
                    // it should resend with a smaller payload. Without this
                    // arm the turn dies and the model has no second chance
                    // (the failure mode that lost a review finder's whole
                    // batch when its 6915-character `report_findings` payload
                    // was truncated).
                    //
                    // Only the truncation class reaches here: `BadFrame` (the
                    // model's own malformed output) still fails the turn
                    // through the ordinary arm, because telling the model to
                    // "resend smaller" would not fix invalid JSON.
                    Err(LoopError::Provider(
                        truncated @ ProviderError::TruncatedToolArguments { .. },
                    )) if self.policy.may_recover_truncation() => {
                        let pass = self.policy.spend_truncation_recovery();
                        let detail = truncated.to_string();
                        let class = classify_loop_error(&LoopError::Provider(truncated));
                        // The operator needs to SEE the cut, but an `Error`
                        // event is the terminal-failure vocabulary: the TUI
                        // renders it red and `hook_face_for` maps it to
                        // `StopFailure`, so an operator hook would fire on a
                        // turn that then recovered. A `DebugTrace` carries the
                        // same diagnostic into the timeline and `--debug`
                        // without claiming the turn died.
                        let trace = debug_trace_event(
                            turn_id,
                            self.deps.now(),
                            next_seq(events),
                            shadow_protocol::DEBUG_CATEGORY_PROVIDER_REQUEST,
                            format!(
                                "tool-argument truncation recovered (attempt \
                                 {pass}/{TRUNCATION_RECOVERY_CAP}): {detail}"
                            ),
                        );
                        self.emit_event(events, trace).await;
                        // Re-arm the round budget before the re-dispatch: this
                        // request is a GENUINE new dispatch (contract 216
                        // revision re-arms at every dispatch round), so a
                        // following idle-timeout must still be re-sendable.
                        // The overflow arm above does the same.
                        self.policy.arm_round();
                        // Reuse the failure-placeholder shape so the echo
                        // guard recognizes it (contract 099/107: role-based
                        // dedup below, and the `]`-terminated form the
                        // recognizer matches). The instruction rides AFTER the
                        // closed tag, inside the same message.
                        let correction = format!(
                            "{}{}] The tool call's JSON arguments were cut mid-stream, so the \
                             call never reached the tool. Resend the same call with a smaller \
                             payload (split a large batch into several calls); a fully-formed \
                             JSON payload will go through.",
                            Self::FAILURE_PLACEHOLDER_PREFIX,
                            class,
                        );
                        // Role-based dedup, the exact rule
                        // `inject_assistant_failure_placeholder` follows: two
                        // consecutive corrections would manufacture an
                        // `[assistant, assistant]` adjacency that
                        // `ensure_role_alternation` can never cull (it only
                        // repairs UNSENT members, and `mark_sent` freezes
                        // these). The first correction already carries the
                        // instruction, and the model reads it in the request
                        // either way, so a repeat is unnecessary.
                        let tail_is_assistant = self
                            .prefix
                            .conversation()
                            .last()
                            .is_some_and(|message| message.role == "assistant");
                        if !tail_is_assistant {
                            self.prefix
                                .messages_mut()
                                .push(ChatMessage::text("assistant", correction));
                            self.prefix.messages_mut().mark_sent();
                        }
                        self.publish_ctx_snapshot();
                        // Fall through to re-dispatch: this arm is the inner
                        // loop's last statement, so the next iteration is the
                        // re-send itself (the same shape the overflow arm
                        // above reaches by returning `true`). The round's
                        // retry budget was re-armed, so the re-send carries a
                        // full stream-retry budget of its own.
                    }
                    Err(error) => {
                        // A stream/provider failure surfaces as an error event
                        // instead of an empty success (contract 037): the partial
                        // turn records what failed and why. Classification goes
                        // through the single source (shadow-162 review fix), so
                        // this event and the turn's `TurnCompleted` marker carry
                        // the same class by construction.
                        let kind = classify_loop_error(&error);
                        self.emit_event(
                            events,
                            Event {
                                seq: next_seq(events),
                                ts: self.deps.now(),
                                turn_id: turn_id.to_owned(),
                                kind: EventKind::Error {
                                    kind,
                                    message: error.to_string(),
                                },
                                origin: None,
                            },
                        )
                        .await;
                        // Keep role alternation: inject an assistant error
                        // placeholder so the next user injection never produces a
                        // `[user, user]` adjacency (contract 099). Cancelled and
                        // whole-turn-TimedOut do NOT reach here (the former returns
                        // above; the latter drops this future), so only genuine
                        // provider/empty-response failures inject.
                        self.inject_assistant_failure_placeholder(&error);
                        return Err(error);
                    }
                }
            };
            if recovery_pending_success {
                self.compaction.reset_auto_compact_failures();
                self.compaction.rearm_breaker();
            }
            if phase.tool_calls.is_empty() {
                // Pure-text turn: persist the assistant reply for multi-turn
                // context, then freeze it (contract 005 immutability).
                if let Some(text) = phase.assistant_text {
                    self.prefix
                        .messages_mut()
                        .push(ChatMessage::text("assistant", text));
                    // The usage anchor already priced this reply inside
                    // `completion` (contract 181 revision): when the message
                    // lands exactly at the covered boundary, the boundary
                    // moves past it — estimating it again would double-count.
                    if phase.covers_reply {
                        let store_len = self.prefix.conversation().len();
                        self.compaction.extend_usage_anchor(store_len);
                    }
                    self.prefix.messages_mut().mark_sent();
                    self.publish_ctx_snapshot();
                    // Track the assistant timestamp for the time-based
                    // micro-compaction idle check (contract 102).
                    self.last_assistant_at = Some(self.deps.now());
                }
                // Contract 229: the stop face runs AWAITED at the pure-text
                // completion exit — BEFORE the turn can finalize. A blocked
                // verdict injects the announced reason as a continuation and
                // re-enters the provider loop (claude-code loop semantics),
                // bounded by `STOP_CONTINUATION_CAP` per turn.
                let continuation = if self.hooks_installed() {
                    let context = self.hook_identity_context(self.deps.context().cwd().get());
                    match self
                        .fire_face_awaited(super::hooks::HookFace::Stop, context, events, turn_id)
                        .await
                    {
                        HookVerdict::StopContinuation { reason }
                            if self.reminders.note_stop_continuation() =>
                        {
                            Some(reason)
                        }
                        HookVerdict::StopContinuation { .. } => {
                            // Cap reached: force the completion with an
                            // observable warning — a hook cannot pin the
                            // loop forever on its own.
                            let cap_event = Event {
                                seq: next_seq(events),
                                ts: self.deps.now(),
                                turn_id: turn_id.to_owned(),
                                kind: EventKind::HookFailed {
                                    hook: "stop-continuation-cap".to_owned(),
                                    event: "stop".to_owned(),
                                    reason: format!(
                                        "continuation cap {STOP_CONTINUATION_CAP} reached; the turn completes"
                                    ),
                                },
                                origin: None,
                            };
                            self.emit_event_unhooked(events, cap_event);
                            None
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                if let Some(reason) = continuation {
                    self.inject_hook_continuation("stop", &reason, events, turn_id);
                    // The loop re-enters the provider: the continuation is
                    // the last tail message the next request reads.
                    continue;
                }
                return Ok(());
            }
            // Assistant message announcing the tool invocations must precede the
            // tool-result messages (OpenAI-compatible tool-call contract).
            let assistant_tool_calls = phase
                .tool_calls
                .iter()
                .map(|call| ToolCall {
                    id: call.call_id.clone(),
                    r#type: "function".to_owned(),
                    function: ToolCallFunction {
                        name: call.tool_name.clone(),
                        arguments: call.arguments.to_string(),
                    },
                })
                .collect();
            let mut assistant_message =
                ChatMessage::assistant_tool_calls(phase.assistant_text, assistant_tool_calls);
            // DeepSeek thinking mode requires the chain of thought on every
            // follow-up request after a tool round (contract 136); the
            // capability flag — never the vendor name — decides whether the
            // field is attached at all.
            if self.deps.provider().capability().reasoning_replay && !phase.reasoning.is_empty() {
                assistant_message.reasoning_content = Some(phase.reasoning);
            }
            self.prefix.messages_mut().push(assistant_message);
            // Same covered-face rule as the pure-text branch (contract 181
            // revision): the tool-call announcement is the reply whose tokens
            // the usage anchor's `completion` already priced, so it joins the
            // covered face when it lands at the boundary index.
            if phase.covers_reply {
                let store_len = self.prefix.conversation().len();
                self.compaction.extend_usage_anchor(store_len);
            }
            self.publish_ctx_snapshot();
            // Freeze AFTER the tool results are backfilled: freezing before
            // execution would leave a frozen `assistant_tool_calls` message
            // with zero tool messages if the whole-turn timeout drops the
            // execution segment, and the next request would send tool calls
            // with no matching tool results (provider 400, permanent — contract
            // 044).
            // A round-terminating call is the harness-side completion
            // condition (2026-10-20): a delegation whose reporting tool
            // SUCCEEDED has delivered its product, so the loop ends here
            // instead of re-entering the provider. This is the shadow
            // equivalent of Claude Code's `ReportFindings` being the
            // finder's terminal tool call — a state the executor can check,
            // not the model's own judgement that it has searched enough.
            // Unarmed by default (`round_terminating_tools` is empty), so a
            // normal loop keeps shadow-143's no-ceiling semantics.
            let terminating = phase
                .tool_calls
                .iter()
                .any(|call| self.terminates_round(&call.tool_name));
            let delivered = phase
                .tool_calls
                .iter()
                .filter(|call| self.terminates_round(&call.tool_name))
                .map(|call| call.call_id.clone())
                .collect::<Vec<_>>();
            let before_tool_results = events
                .iter()
                .filter(|event| matches!(&event.kind, EventKind::ToolResult { .. }))
                .count();
            self.execute_tool_calls(turn_id, phase.tool_calls, events)
                .await?;
            if terminating
                && events
                    .iter()
                    .skip(before_tool_results)
                    .any(|event| match &event.kind {
                        EventKind::ToolResult {
                            call_id, ok: true, ..
                        } => delivered.iter().any(|id| id == call_id),
                        _ => false,
                    })
            {
                // The deliverable status is carried by the tool result the
                // parent reads back; the loop stops without an extra
                // continuation message.
                return Ok(());
            }
            // The 224 injection gate arms here — tool results just joined
            // the message list (the CC snapshot point), not at the loop
            // head by iteration count (review F-4).
            after_tool_results = true;
            self.prefix.messages_mut().mark_sent();
            self.publish_ctx_snapshot();
            // Track the assistant timestamp for the time-based micro-compaction
            // idle check (contract 102).
            self.last_assistant_at = Some(self.deps.now());
        }
    }

    /// Streams one provider request and collects text deltas and tool calls.
    /// Emits one operator-facing `provider_adapted` record per collected
    /// discovery (zero-config endpoint tolerance, 2026-10-15). Runs on EVERY
    /// connect exit path — success, cancel, failure: the capability ledger
    /// learning is permanent, so a record skipped here is a wire-shape
    /// change with no operator, audit, or timeline trace, ever.
    async fn emit_provider_adapted(
        &mut self,
        events: &mut Vec<Event>,
        turn_id: &str,
        adapted: &[(String, String)],
    ) {
        for (param, model) in adapted {
            self.emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.deps.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::ProviderAdapted {
                        param: param.clone(),
                        model: model.clone(),
                    },
                    origin: None,
                },
            )
            .await;
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the provider phase streams reasoning/text/usage/tool-call chunks through one ordered match per contract 002/149; extracting arms would hide the chunk-ordering the emission contract pins"
    )]
    async fn run_provider_phase(
        &mut self,
        turn_id: &str,
        events: &mut Vec<Event>,
        text_index: &mut u32,
    ) -> Result<ProviderPhase, LoopError> {
        // The connect await's terminal shape. Resolved to a value instead of
        // returning from the select arms: the discovery records must emit on
        // EVERY exit path — the capability ledger learning is permanent
        // (process lifetime), so a cancelled or failed connect still owes
        // the operator-facing record for the wire change that actually
        // happened. A leading item, above every statement: the pedantic lint
        // forbids items after statements.
        enum ConnectOutcome {
            Stream(shadow_provider::Streaming),
            Cancelled,
            Failed(shadow_provider::ProviderError),
        }
        let schema_bytes = self.schema_bytes();
        let request = self.build_request(&schema_bytes);
        // REQ-SHADOW-DEBUG (context channel): what the next request is made
        // of. The message and tool counts are the two numbers that explain a
        // prefix change; the body itself belongs to the provider's own row.
        let message_count = request.messages.len();
        let tool_count = request.tools.as_ref().map_or(0, Vec::len);
        let schema_len = schema_bytes.len();
        let model_name = request.model.clone();
        self.debug_emitter()
            .emit_with(shadow_protocol::DebugChannel::Context, || {
                format!(
                    "request model={model_name} messages={message_count} \
                     tools={tool_count} schema_bytes={schema_len}"
                )
            });
        // Contract 197 2026-10-14 revision (operator field report): the
        // CONNECT await must race the cancel flag too. The chunk loop below
        // already races it per chunk, but `stream_chat` covers DNS, TCP, TLS,
        // request upload and response headers — when the provider endpoint is
        // unreachable, that await is the ONLY pending future, the flag sat
        // unobserved until the OS-level connect error surfaced, and the
        // operator's Esc read as dead. The race makes the interrupt land
        // while the connection attempt is still in flight.
        let cancel_signal = self.cancel.signal();
        // Zero-config endpoint tolerance (2026-10-15): a strict gateway's
        // param-rejection discovery is retried immediately inside the helper
        // (no retry budget spent); every discovery is COLLECTED here and the
        // operator-facing `provider_adapted` record emits below, before the
        // regenerated stream's first delta reaches the timeline.
        let mut adapted: Vec<(String, String)> = Vec::new();
        // The connect resolves to an outcome instead of returning from the
        // arms (see `ConnectOutcome` above).
        let outcome = tokio::select! {
            biased;
            () = wait_cancelled(cancel_signal.clone()) => ConnectOutcome::Cancelled,
            stream = super::stream_with_param_tolerance(self.deps.provider(), &request, |param| {
                adapted.push((param.to_owned(), request.model.clone()));
            }) => match stream {
                Ok(stream) => ConnectOutcome::Stream(stream),
                Err(error) => ConnectOutcome::Failed(error),
            },
        };
        self.emit_provider_adapted(events, turn_id, &adapted).await;
        let mut stream = Box::pin(match outcome {
            ConnectOutcome::Stream(stream) => stream,
            ConnectOutcome::Cancelled => return Err(LoopError::Cancelled),
            ConnectOutcome::Failed(error) => return Err(error.into()),
        });
        let mut tool_calls = Vec::new();
        let mut assistant_text = String::new();
        let mut reasoning_text = String::new();
        // True once this phase's usage chunk anchored the ctx total (contract
        // 181 revision): the reply this phase streams is INSIDE `completion`,
        // so the assistant message it becomes must join the anchor's covered
        // face instead of being estimated a second time in the tail.
        let mut phase_covers_reply = false;
        // Production defect 2026-11-02: harness-authored assistant lines used
        // to be echoed back as pure-text replies and then replayed forever
        // (see `HarnessEchoGuard`). The suppressor only arms when the store
        // actually carries one — a session that never fabricated an assistant
        // turn pays one cheap scan and no buffering.
        let harness_lines = harness_authored_assistant_lines(self.prefix.conversation());
        let mut echo_guard =
            (!harness_lines.is_empty()).then(|| HarnessEchoGuard::new(harness_lines));
        loop {
            if self.is_cancelled() {
                return Err(LoopError::Cancelled);
            }
            // No outer idle timeout here: the sole idle authority is the
            // provider layer's `with_idle_timeout` wrapper (contract 091), so
            // an adapter-configured window (Anthropic's 60s) is never clamped
            // by a shorter core default. A hung stream surfaces as the
            // provider's idle error through `Some(Err(..))` below.
            //
            // Contract 197: the wait races the cancel flag, so an interrupt
            // during a silent stretch (long reasoning, a stalled network)
            // aborts within the poll interval instead of waiting for the
            // next chunk to make the checkpoint fire.
            let next = tokio::select! {
                biased;
                () = wait_cancelled(cancel_signal.clone()) => {
                    return Err(LoopError::Cancelled);
                }
                next = stream.next() => next,
            };
            match next {
                Some(Ok(ProviderChunk::Text { text })) => {
                    let text = match echo_guard.as_mut() {
                        Some(guard) => guard.feed(&text),
                        None => text,
                    };
                    if text.is_empty() {
                        continue;
                    }
                    self.emit_event(
                        events,
                        Event {
                            seq: next_seq(events),
                            ts: self.deps.now(),
                            turn_id: turn_id.to_owned(),
                            kind: EventKind::TextDelta {
                                index: *text_index,
                                text: text.clone(),
                            },
                            origin: None,
                        },
                    )
                    .await;
                    *text_index += 1;
                    assistant_text.push_str(&text);
                }
                Some(Ok(ProviderChunk::ToolCall {
                    call_id,
                    tool_name,
                    arguments,
                })) => {
                    tool_calls.push(ToolCallRequest {
                        call_id,
                        tool_name,
                        arguments,
                        original_order: tool_calls.len(),
                    });
                }
                Some(Ok(ProviderChunk::Reasoning { text })) => {
                    // Chain-of-thought capture (contract 136): accumulated
                    // for replay on the assistant tool-call message; never
                    // merged into visible text. The delta is ALSO persisted
                    // as an event (contract 137) so a resumed session can
                    // rebuild the replay field, and the TUI renders it as a
                    // dim timeline block (137 decision change, contract 140
                    // wrap parity) while the invariant above still holds.
                    self.emit_event(
                        events,
                        Event {
                            seq: next_seq(events),
                            ts: self.deps.now(),
                            turn_id: turn_id.to_owned(),
                            kind: EventKind::ReasoningDelta { text: text.clone() },
                            origin: None,
                        },
                    )
                    .await;
                    reasoning_text.push_str(&text);
                }
                Some(Ok(ProviderChunk::Usage {
                    prompt_cache_hit_tokens,
                    prompt_cache_miss_tokens,
                    completion_tokens,
                })) => {
                    // Record the provider's terminal usage chunk (contract
                    // 020): the steady-state hit rate and break attribution
                    // are computed from these turns. A turn is "first" when no
                    // prior usage was ever recorded — a turn that failed before
                    // its usage frame must not exempt a later cold-cache miss
                    // from the steady window (contract 020; review CTX-17).
                    //
                    // DIAG-9 (batch 4c2, third-party review) pins the
                    // multi-phase semantics: a turn's SECOND provider phase
                    // (a tool round) records `is_first = false` and enters
                    // the steady window. That is the pinned meaning, not an
                    // oversight — the phase-2 request's prefix genuinely
                    // carries phase 1's conversation, so the provider-side
                    // warmth it reports is real prefix reuse, the same
                    // quantity the steady rate measures. Statically
                    // undecidable beyond that: whether a provider
                    // re-prices the intra-turn head is provider-specific,
                    // and the window's job is to mirror reported usage.
                    let is_first = self.budget.cache_diagnostics().is_empty();
                    let prefix = self.prefix_fingerprint(&schema_bytes);
                    let usage = TurnUsage {
                        turn_id: turn_id.to_owned(),
                        hit_tokens: prompt_cache_hit_tokens,
                        miss_tokens: prompt_cache_miss_tokens,
                        is_first,
                        is_post_compact: false,
                        at: self.deps.now(),
                        prefix: prefix.clone(),
                    };
                    // `record` returns the settled post-compaction flag and
                    // the break alert THIS record raised (captured against
                    // the pre-fold window): a pending exclusion flips the
                    // flag on this very record before it lands, and the
                    // event reads the outcome so the wire carries exactly
                    // what the in-memory window holds (contract 190). Every
                    // other field lands verbatim — the anchor reads its own
                    // locals (the DIAG-6 whole-record clone is gone).
                    let outcome = self.budget.cache_diagnostics_mut().record(usage);
                    let settled_post_compact = outcome.settled_post_compact;
                    // The new steady-state rate reaches the ticker within
                    // one tick of the usage chunk (2026-09-10 revision of
                    // contract 176): the footer no longer freezes the hit
                    // readout until the turn completes.
                    self.publish_hit_rate_snapshot();
                    // The same numbers ride the event stream (contract 150):
                    // one emission point, shared by the live bus, the JSONL
                    // and the diagnostics record — the footer's token flow
                    // is provider truth, never a local estimate. The
                    // contract-190 diagnostic fields mirror the recorded
                    // usage so a resume rebuilds the exact window.
                    let usage_event = Event {
                        seq: next_seq(events),
                        ts: self.deps.now(),
                        turn_id: turn_id.to_owned(),
                        kind: EventKind::TurnUsage {
                            prompt_cache_hit_tokens,
                            prompt_cache_miss_tokens,
                            completion_tokens,
                            is_first,
                            is_post_compact: settled_post_compact,
                            // The window and the wire share the one
                            // protocol-defined fingerprint shape (190
                            // review fix F2): the same fingerprint value
                            // the record was built from.
                            prefix,
                        },
                        origin: None,
                    };
                    self.emit_event(events, usage_event).await;
                    // The break alert rides the same anchor (contract 190):
                    // a detected break reaches every event subscriber — TUI
                    // timeline, rpc, serve — instead of dying inside the
                    // diagnostics accumulator. `cause` carries the rendered
                    // attribution label (the single string source in core);
                    // the wire never mirrors the enum. The alert arrives
                    // pre-captured from `record` (computed BEFORE the window
                    // folded onto the post-break tail, so the attribution
                    // baseline survives the fold); only a record that
                    // PARTICIPATES in detection can raise one (190 review
                    // fix): an excluded row (the first turn, or the
                    // post-compaction re-warm) never enters the steady
                    // window, so it can never re-fire a stale alert.
                    if let Some(alert) = outcome.break_alert {
                        self.emit_event(
                            events,
                            Event {
                                seq: next_seq(events),
                                ts: self.deps.now(),
                                turn_id: turn_id.to_owned(),
                                kind: EventKind::CacheBreakAlert {
                                    from_hit_rate: alert.from_hit_rate,
                                    to_hit_rate: alert.to_hit_rate,
                                    drop_tokens: alert.drop_tokens,
                                    cause: alert.cause.label().to_owned(),
                                },
                                origin: None,
                            },
                        )
                        .await;
                    }
                    // Capture for the turn's `TurnCompleted` terminal event
                    // (shadow-162 review fix): the boundary carries the same
                    // provider-truth numbers so consumers need no separate
                    // usage-frame hunt.
                    self.budget.record_turn_usage((
                        prompt_cache_hit_tokens,
                        prompt_cache_miss_tokens,
                        completion_tokens,
                    ));
                    // The durable ctx anchor (contract 181 revision):
                    // retained across turns — this report prices the whole
                    // covered prefix, images included, so the snapshot never
                    // re-estimates what the provider already metered. The
                    // covered face is the store AS THE REQUEST SAW IT:
                    // `build_request` sends the WHOLE store (sent or not),
                    // and no push happens between build and chunk arrival,
                    // so the current store length IS the request face —
                    // `sent_count` would under-cover by the unsent tail
                    // (the first phase's live prompt is unsent yet priced).
                    // Contract 200 批3b修订 (C-14): the request just priced
                    // the CURRENT staged face — snapshot the savings so a
                    // stage landing after this report (turn end) is shed
                    // from the projected view exactly once, instead of the
                    // anchor carrying staged spans at their full pre-stage
                    // size until the next report. Anchor and baseline are
                    // set in ONE call so they cannot disagree.
                    let covered_len = self.prefix.conversation().len();
                    let savings = self.collapse_savings();
                    self.compaction.set_usage_anchor(
                        (
                            prompt_cache_hit_tokens,
                            prompt_cache_miss_tokens,
                            completion_tokens,
                            covered_len,
                        ),
                        savings,
                    );
                    // The anchor's covered face (contract 181 revision):
                    // `completion` IS the reply now streaming in — the
                    // assistant message that lands next in history must NOT
                    // estimate a second time. Phase end re-anchors: this
                    // flag tells the caller to shift the covered boundary
                    // past that message when it arrives at the current
                    // boundary index.
                    phase_covers_reply = true;
                }
                Some(Err(error)) => return Err(LoopError::Provider(error)),
                None => break,
            }
        }
        // The echo guard's undecided tail: an exact whole-reply echo of a
        // harness line is dropped here (nothing reached the store or the
        // timeline); a truncated real reply passes through unchanged.
        let tail = echo_guard
            .as_mut()
            .map_or_else(String::new, HarnessEchoGuard::finish);
        if !tail.is_empty() {
            self.emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.deps.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::TextDelta {
                        index: *text_index,
                        text: tail.clone(),
                    },
                    origin: None,
                },
            )
            .await;
            *text_index += 1;
            assistant_text.push_str(&tail);
        }
        // A stream that produced neither text nor tool calls is an empty
        // success the caller must not mistake for a real reply (contract
        // 054 `LoopError::EmptyResponse`; the 037 no-empty-success
        // discipline):
        // it surfaces as a distinguishable error plus an Error event, never
        // as `Ok(())`.
        if tool_calls.is_empty() && assistant_text.is_empty() {
            return Err(LoopError::EmptyResponse);
        }
        Ok(ProviderPhase {
            tool_calls,
            assistant_text: (!assistant_text.is_empty()).then_some(assistant_text),
            reasoning: reasoning_text,
            covers_reply: phase_covers_reply,
        })
    }

    /// Executes collected tool calls and backfills `tool_call` / `tool_result`
    /// events plus the tool messages for the next provider request.
    /// Decision backfill (contract 153): an ask-gated call resolves to
    /// Granted when it ran, Denied when it was refused. Refusal is the
    /// structured `refused_by_gate` flag (the tool failed with
    /// `PermissionRequired` and never ran) — an executed-but-failed call
    /// (non-zero exit, timeout) stays Granted: its failure is already
    /// recorded by the `tool_result` event with the real output, and a
    /// false "denied by approval" here both mislabels the audit trail and
    /// blames the operator for a command failure they approved (the field
    /// report behind contract 169's follow-up).
    pub(super) async fn backfill_ask_decision(
        &mut self,
        asked_calls: &std::collections::HashSet<(String, String)>,
        outcome: &crate::toolkit::ToolCallOutcome,
        turn_id: &str,
        events: &mut Vec<Event>,
    ) {
        let Some((_, tool)) = asked_calls.iter().find(|(id, _)| *id == outcome.call_id) else {
            return;
        };
        let decision = if outcome.refused_by_gate {
            EventKind::PermissionDenied {
                permission_kind: "shell".to_owned(),
                tool: tool.clone(),
                reason: "denied by approval".to_owned(),
            }
        } else {
            EventKind::PermissionGranted {
                permission_kind: "shell".to_owned(),
                tool: tool.clone(),
            }
        };
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.deps.now(),
                turn_id: turn_id.to_owned(),
                kind: decision,
                origin: None,
            },
        )
        .await;
    }

    /// Backfills the hook-denied calls' results (contract 163): the
    /// messages store needs one tool message per announced call — the
    /// provider wire contract — and the model reads WHO refused and why.
    /// The refusal is ALSO a ToolResult event: the wire-visible outcome the
    /// TUI/audit/serve consumers render, in the original call order.
    pub(super) async fn backfill_hook_denials(
        &mut self,
        hook_denials: &mut std::collections::HashMap<String, String>,
        tool_calls: &[ToolCallRequest],
        turn_id: &str,
        events: &mut Vec<Event>,
    ) {
        if hook_denials.is_empty() {
            return;
        }
        let mut denied_results: Vec<(usize, String, Option<String>, bool, String)> = Vec::new();
        for (call_id, reason) in hook_denials.iter() {
            // Contract 033 / 229 review fix: the reason is hook-script
            // output (not operator text) — the same trusted-content cleaner
            // the stop/subagent_stop/post_tool_use injection paths run. The
            // 229 reason-priority change (denial_reason prefers the
            // announcement's reason) made this the one remaining unsanitized
            // hook-text entry into the model context and the wire.
            let cleaned = shadow_sanitize::sanitize_trusted_content(reason);
            let text = format!("tool denied: {cleaned}");
            if let Some(call) = tool_calls.iter().find(|call| &call.call_id == call_id) {
                denied_results.push((
                    call.original_order,
                    call_id.clone(),
                    Some(call.tool_name.clone()),
                    false,
                    text,
                ));
            }
        }
        // Contract 064 批2修订 (third-party review N3): the events emit in
        // `original_order`. The tool_result MESSAGES must land in the same
        // order — the old HashMap-iteration message order forked the live
        // prefix from the resume-rebuilt prefix whenever a denied call sat
        // after a surviving one in the announcement order. The messages push
        // here (before the survivors execute), matching the event emission
        // position of the denials. The sort sits BEFORE both loops: the
        // source vec is built from a HashMap iteration (per-process random
        // order), so leaving the order to the consumers would make the
        // event stream itself nondeterministic (批2 review F1).
        denied_results.sort_by_key(|(order, _, _, _, _)| *order);

        for (_, call_id, _, _, text) in &denied_results {
            self.prefix
                .messages_mut()
                .push(ChatMessage::tool_result(call_id.clone(), text.clone()));
        }
        for (_, call_id, tool_name, ok, text) in denied_results {
            self.emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.deps.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::ToolResult {
                        call_id,
                        ok,
                        tool_name,
                        budget_kind: Some("error".to_owned()),
                        reference: shadow_protocol::ToolResultRef::Inline(text),
                        duration_ms: None,
                        notice: None,
                    },
                    origin: None,
                },
            )
            .await;
        }
    }

    /// Emits the call's ToolCall event and returns the hook verdict when
    /// it carries a decision (deny or rewrite); `None` after a plain
    /// emission (no hooks configured, no face, or Continue).
    pub(super) async fn emit_call_with_verdict(
        &mut self,
        turn_id: &str,
        call: &ToolCallRequest,
        events: &mut Vec<Event>,
    ) -> Option<HookVerdict> {
        let verdict = self
            .emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.deps.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::ToolCall {
                        call_id: call.call_id.clone(),
                        tool_name: call.tool_name.clone(),
                        arguments: call.arguments.clone(),
                    },
                    origin: None,
                },
            )
            .await;
        match verdict {
            HookVerdict::Deny(_)
            | HookVerdict::ContextInjected { .. }
            // Contract 229 review fix (dead-arm discipline): the Feedback /
            // StopContinuation arms are TOTALITY, not reachability — the
            // decision matrix gives pre_tool_use no feedback lever
            // (`allowed_decisions`, pinned by
            // test_pre_tool_anchor_verdicts_stay_matrix_gated) and the stop
            // face fires only at the completion exit. The arms stay so a
            // future matrix widening cannot silently drop a verdict here.
            | HookVerdict::Feedback { .. }
            | HookVerdict::StopContinuation { .. } => Some(verdict),
            // The rewrite is wire-visible (163 review fix F3): the
            // rewritten arguments ride a follow-up ToolCall event with the
            // SAME call id, so every consumer sees the input the tool will
            // actually execute.
            HookVerdict::Rewrite(input) => {
                self.emit_event(
                    events,
                    Event {
                        seq: next_seq(events),
                        ts: self.deps.now(),
                        turn_id: turn_id.to_owned(),
                        kind: EventKind::ToolCall {
                            call_id: call.call_id.clone(),
                            tool_name: call.tool_name.clone(),
                            arguments: input.clone(),
                        },
                        origin: None,
                    },
                )
                .await;
                Some(HookVerdict::Rewrite(input))
            }
            HookVerdict::None => None,
        }
    }

    /// Emits one call's ToolCall event through the hook anchor and applies
    /// the returned decision-face verdict (contract 163): a deny records
    /// the veto, a rewrite re-emits the call wire-visibly with the
    /// rewritten arguments (F3) and records the input for execution.
    #[expect(
        clippy::too_many_lines,
        reason = "the round keeps gate/ask/backfill/execution in one ordered sequence per contract 153; extracting arms would hide the event ordering the contract pins"
    )]
    async fn execute_tool_calls(
        &mut self,
        turn_id: &str,
        tool_calls: Vec<ToolCallRequest>,
        events: &mut Vec<Event>,
    ) -> Result<(), LoopError> {
        // Ask-gated call ids this round (contract 153): their results
        // backfill a PermissionGranted (approved) or PermissionDenied
        // (refused) decision event so the session log carries the verdict.
        let mut asked_calls: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        // The pre-tool-use hook deny verdicts per call id (contract 163):
        // the ToolCall emission above IS the hook anchor — its awaited
        // pre_tool_use face may veto the call. A denied call never reaches
        // the orchestrator; its outcome is backfilled below as an error
        // naming the hook.
        let mut hook_denials: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        // The rewrite verdicts per call id (163 review fix F3): a rewritten
        // call is executed with the announced input, applied to the request
        // the orchestrator receives below.
        let mut hook_rewrites: std::collections::HashMap<String, serde_json::Value> =
            std::collections::HashMap::new();
        for call in &tool_calls {
            match self.emit_call_with_verdict(turn_id, call, events).await {
                Some(HookVerdict::Deny(reason)) => {
                    hook_denials.insert(call.call_id.clone(), reason);
                    continue;
                }
                Some(HookVerdict::Rewrite(input)) => {
                    hook_rewrites.insert(call.call_id.clone(), input);
                }
                _ => {}
            }
            // Permission decisions are observable (contract 007 / 035): a
            // bash / ssh call that needs approval — or is denied — records its
            // decision event before the tool runs, so the session log carries
            // the request even though the call is blocked. The tool still
            // enforces the same gate as the execution backstop.
            if self.emit_permission_events(turn_id, events, call).await {
                asked_calls.insert((call.call_id.clone(), call.tool_name.clone()));
            }
            // Contract 234 (supersedes 217): skill activation RECORDING — the
            // input that will actually execute (a hook rewrite wins over the
            // announced arguments, so the record tracks the EXECUTED read,
            // both ways) targeting a discovered skill's SKILL.md source path.
            // Observation only: nothing here narrows, denies or reorders a
            // call, and any number of skills may be active at once. A
            // hook-vetoed call never reaches here: the model did not read
            // anything.
            let executed = hook_rewrites.get(&call.call_id).unwrap_or(&call.arguments);
            if call.tool_name == "read"
                && let Some(path) = executed.get("path").and_then(serde_json::Value::as_str)
            {
                // The guard stays inside this expression: the owned record
                // comes out, the borrow does not cross the emission await.
                let recorded = self
                    .deps
                    .context()
                    .skill_activations()
                    .get()
                    .and_then(|record| {
                        let mut state = shadow_protocol::lock::lock(record);
                        state.record_by_model_read(path, &self.deps.context().cwd().get())
                    });
                // The record destructures by value: the event takes the
                // fields without a second copy of each.
                if let Some(RecordedActivation {
                    name,
                    allowed_tools,
                }) = recorded
                {
                    self.emit_event(
                        events,
                        Event {
                            seq: next_seq(events),
                            ts: self.deps.now(),
                            turn_id: turn_id.to_owned(),
                            kind: EventKind::SkillActivated {
                                skill: name,
                                source: "read".to_owned(),
                                allowed_tools,
                            },
                            origin: None,
                        },
                    )
                    .await;
                }
            }
        }
        self.backfill_hook_denials(&mut hook_denials, &tool_calls, turn_id, events)
            .await;
        let mut tool_calls: Vec<ToolCallRequest> = if hook_denials.is_empty() {
            tool_calls
        } else {
            // The survivors are re-slotted 0..n (review fix V-1):
            // `original_order` is the orchestrator's outcome-vector slot
            // (review fix TS-6), and the announced indices of the denied
            // calls die with them — a kept announced index would make
            // validate_slots refuse a perfectly valid call as an invalid
            // slot, turning a hook denial against one call into failures
            // for every call announced after it.
            tool_calls
                .into_iter()
                .filter(|call| !hook_denials.contains_key(&call.call_id))
                .enumerate()
                .map(|(original_order, mut call)| {
                    call.original_order = original_order;
                    call
                })
                .collect()
        };
        if !hook_rewrites.is_empty() {
            for call in &mut tool_calls {
                if let Some(input) = hook_rewrites.get(&call.call_id) {
                    call.arguments = input.clone();
                }
            }
        }
        // The orchestrator only needs the ask-eligible call IDS; extract them
        // from the (id, tool) record set.
        let asked_ids: std::collections::HashSet<String> =
            asked_calls.iter().map(|(id, _)| id.clone()).collect();
        // Live forwarding (contract 187, review fix 187-F7 / 188-F6): the
        // segment takes the subagent runner's live receiver BEFORE the tools
        // run, then select-loops over the running tools and the receiver —
        // each child record is forwarded through the `emit_event` anchor
        // (bus + hooks + session vec) WHILE the tools are still running.
        // The forwarded ids go into the emission plane's ledger; the drains below skip
        // exactly those events, so every child record is emitted once no
        // matter which face delivered it. A runner without a channel (test
        // doubles, the hook bridge) returns `None` and the drain stays the
        // only face — the pre-187 shape.
        // Contract 229 review fix: the completion face gates on the
        // TRANSITION — snapshot the targeted tasks' statuses BEFORE any call
        // executes (None when no TaskUpdate can reach completed: zero store
        // reads on the common path).
        let pre_task_statuses = self.snapshot_task_statuses(&tool_calls).await;
        // Contract 229 review fix: subagent_stop feedback verdicts are
        // collected from EVERY delivery face (the live-relay arms below, the
        // interrupt salvage tail, the batch-tail drain) and injected AFTER
        // `emit_outcome_results` — the injection is a user message and must
        // never land between the assistant tool_calls message and the batch's
        // tool_result messages (provider pairing, contract 044's no-orphan
        // rule at the wire level).
        let mut deferred_subagent_feedback: Vec<String> = Vec::new();
        let live_receiver = self
            .deps
            .context()
            .subagent()
            .and_then(|runner| runner.take_live_receiver());
        let orchestrator = Arc::clone(self.deps.orchestrator());
        // Contract 197 fix round: the per-call completion witness — the
        // orchestrator clones every outcome into it the moment it resolves,
        // so an interrupt can salvage the calls that finished even though
        // the batch future itself is dropped (kill_on_drop teardown stays).
        let tool_witness: Arc<crate::toolkit::CompletionWitness> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        // Contract 219: the per-call start channel. The orchestrator sends a
        // call id the moment that call actually begins running; the select
        // loop below drains it into `tool_call_started` events while the
        // batch is still in flight. The sender moves into the orchestrator,
        // so the channel closes exactly when the batch ends.
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        // Contract 236: the per-call END channel — the symmetric boundary.
        // The orchestrator sends a record the moment one call's execution
        // wrap returns, which in any multi-call batch is long before that
        // call's tool_result (results are emitted only after the whole batch
        // resolves). Without this, a card whose call already returned kept
        // counting until its siblings finished.
        let (finished_tx, mut finished_rx) =
            tokio::sync::mpsc::unbounded_channel::<crate::toolkit::ToolFinishRecord>();
        let tool_future = orchestrator.execute_asked_witnessed(
            Arc::clone(self.deps.context()),
            tool_calls.clone(),
            &asked_ids,
            Arc::clone(&tool_witness),
            Some(started_tx),
            Some(finished_tx),
        );
        tokio::pin!(tool_future);
        let mut live = live_receiver;
        let cancel_signal = self.cancel.signal();
        let interrupted;
        let outcomes: Option<Vec<crate::toolkit::ToolCallOutcome>>;
        loop {
            tokio::select! {
                biased;
                maybe_event = live_next(live.as_mut()) => {
                    match maybe_event {
                        Some(event) => {
                            let verdict = self.forward_live_event(events, event).await;
                            if let HookVerdict::Feedback { text: reason, .. } = verdict {
                                deferred_subagent_feedback.push(reason);
                            }
                        }
                        None => {
                            // The channel closed: this segment's senders are
                            // done (or the receiver was never replaced) —
                            // stop polling it so the select parks on the
                            // tools alone.
                            live = None;
                        }
                    }
                }
                // Contract 197: the tool segment races the cancel flag. On
                // interrupt the batch gets ONE bounded unwind grace: a parked
                // approval resolves through the gate the moment
                // `cancel_all_deny` fires, and a call may sit mid-join — the
                // grace lets both surface as REAL outcomes (a real Deny
                // decision, a real result) instead of being dropped. Past the
                // grace the future is DROPPED — a bash child dies with it
                // (kill_on_drop) — the witness-separated completions are
                // salvaged below, and every remaining announced call is
                // backfilled so the assistant_tool_calls message keeps its
                // paired tool_result messages (contract 044's no-orphan rule).
                () = wait_cancelled(cancel_signal.clone()) => {
                    let grace = tokio::time::sleep(CANCEL_UNWIND_GRACE);
                    tokio::pin!(grace);
                    tokio::select! {
                        outcome = &mut tool_future => {
                            // The batch won the grace race: a real completion,
                            // so the two exit drains run exactly like the
                            // normal completion arm — the live tail, then any
                            // starts that raced it (contract 219), land ahead
                            // of the ToolResult events below (2026-09-22
                            // review fix: this face used to drop both, losing
                            // executed calls' start records).
                            if let Some(mut receiver) = live.take() {
                                while let Ok(event) = receiver.try_recv() {
                                    let verdict =
                                        self.forward_live_event(events, event).await;
                                    if let HookVerdict::Feedback { text: reason, .. } = verdict {
                                        deferred_subagent_feedback.push(reason);
                                    }
                                }
                            }
                            while let Ok(call_id) = started_rx.try_recv() {
                                self.emit_tool_started(&call_id, &tool_calls, turn_id, events)
                                    .await;
                            }
                            while let Ok(finished) = finished_rx.try_recv() {
                                self.emit_tool_finished(&finished, &tool_calls, turn_id, events)
                                    .await;
                            }
                            interrupted = false;
                            outcomes = Some(outcome);
                        }
                        () = &mut grace => {
                            interrupted = true;
                            outcomes = None;
                        }
                    }
                    break;
                }
                // Contract 219: a call that actually began running announces
                // itself the moment it starts — the queued/running boundary
                // every consumer reads. The arm sits BELOW the cancel arm so
                // an interrupt wins the race; both exit faces drain the tail
                // through `try_recv` so no start lands after its result.
                Some(call_id) = started_rx.recv() => {
                    self.emit_tool_started(&call_id, &tool_calls, turn_id, events)
                        .await;
                }
                // Contract 236: a call's execution wrap returned — announce
                // it right away so a running card's clock stops at its real
                // end instead of at the batch's. Same placement discipline as
                // the start arm: below the cancel arm, and the completion
                // face drains the tail through `try_recv`.
                Some(finished) = finished_rx.recv() => {
                    self.emit_tool_finished(&finished, &tool_calls, turn_id, events)
                        .await;
                }
                outcome = &mut tool_future => {
                    // Drain any records that raced the completion before
                    // surfacing the outcomes: they are already on the bus
                    // through the arm above; only the session vec order
                    // needs them before the ToolResult events.
                    if let Some(mut receiver) = live.take() {
                        while let Ok(event) = receiver.try_recv() {
                            let verdict = self.forward_live_event(events, event).await;
                            if let HookVerdict::Feedback { text: reason, .. } = verdict {
                                deferred_subagent_feedback.push(reason);
                            }
                        }
                    }
                    // Contract 219: starts that raced the batch completion
                    // drain here, ahead of the ToolResult events below.
                    while let Ok(call_id) = started_rx.try_recv() {
                        self.emit_tool_started(&call_id, &tool_calls, turn_id, events)
                            .await;
                    }
                    // Contract 236: the racing end boundaries drain in the
                    // same place and for the same reason — every finish must
                    // land before its result, or a replay would see a stopped
                    // clock after the resolved card.
                    while let Ok(finished) = finished_rx.try_recv() {
                        self.emit_tool_finished(&finished, &tool_calls, turn_id, events)
                            .await;
                    }
                    interrupted = false;
                    outcomes = Some(outcome);
                    break;
                }
            }
        }
        let Some(outcomes) = outcomes else {
            debug_assert!(
                interrupted,
                "the loop only exits None through the cancel arm"
            );
            // The salvage face (contract 197 fix round). Faces first: the
            // child records that raced the interrupt drain exactly like the
            // completion arm above — live receiver tail, then the runner's
            // queue — so the session vec carries them before the
            // ToolResult events.
            if let Some(mut receiver) = live.take() {
                while let Ok(event) = receiver.try_recv() {
                    let verdict = self.forward_live_event(events, event).await;
                    if let HookVerdict::Feedback { text: reason, .. } = verdict {
                        deferred_subagent_feedback.push(reason);
                    }
                }
            }
            if let Some(runner) = self.deps.context().subagent() {
                for mut event in runner.drain_events() {
                    if self.already_live_forwarded(&event) {
                        continue;
                    }
                    event.seq = next_seq(events);
                    let verdict = self.emit_event(events, event).await;
                    if let HookVerdict::Feedback { text: reason, .. } = verdict {
                        deferred_subagent_feedback.push(reason);
                    }
                }
            }
            // Contract 219: calls that started before the interrupt keep
            // their honest start records; the never-started ones stay
            // silent — the queued face is exactly the absence of a record.
            while let Ok(call_id) = started_rx.try_recv() {
                self.emit_tool_started(&call_id, &tool_calls, turn_id, events)
                    .await;
            }
            // Contract 236: calls that finished before the interrupt keep
            // their honest end boundary too — the salvage vector below keeps
            // their REAL results, so the clock that stopped is the truth.
            while let Ok(finished) = finished_rx.try_recv() {
                self.emit_tool_finished(&finished, &tool_calls, turn_id, events)
                    .await;
            }
            // Completed calls keep their REAL results (witness-cloned at
            // resolution); only the uncompleted ones backfill as
            // "interrupted by user". The messages leave through the same
            // single emission source as the normal face.
            let salvaged = match tool_witness.lock() {
                Ok(mut slot) => std::mem::take(&mut *slot),
                Err(_) => Vec::new(),
            };
            let outcomes = interrupted_outcomes(self.deps.orchestrator(), &tool_calls, salvaged);
            self.emit_outcome_results(&tool_calls, &asked_calls, turn_id, events, &outcomes)
                .await;
            // Contract 229 (review fix): feedbacks collected from the salvage
            // arms inject here too — same after-outcomes ordering, same cap.
            for reason in &deferred_subagent_feedback {
                self.inject_subagent_feedback(reason, events, turn_id);
            }
            self.prefix.messages_mut().mark_sent();
            self.publish_ctx_snapshot();
            return Err(LoopError::Cancelled);
        };
        // Lazy instruction channel triggers (contract 172): every successful
        // `read` of a file in a strict subdirectory of the cwd arms the next
        // turn's tail injection. Recorded here — after the outcome knows
        // `ok` — so a failed read never arms anything. Only the `read` tool
        // triggers (v1 narrowing; grep/glob/edit do not).
        self.record_lazy_channel_activity(&tool_calls, &outcomes);
        // Task touch (contract 174 revision): any successful TaskCreate /
        // TaskUpdate resets the reminder's idle counter and publishes the
        // full snapshot for the display fold. A failed action (usage error /
        // unknown id) never counts nor emits — the model did not actually
        // reach its list. Read-only faces (TaskList / TaskGet) touch
        // nothing. Multiple mutations in one turn collapse to ONE snapshot
        // event carrying the final state.
        let mut task_mutation = false;
        // Per-name built-in gate (contract 174 revision): the family
        // registers as a unit, but the registry allows an extension to
        // replace a SINGLE name — a replaced name's ok outcomes are its
        // own, not task-list mutations, so the gate runs on each call's
        // own name instead of one family sentinel (the same face the
        // reminder boundary and the turn-end sweep carry). A no-op update
        // still touches and sweeps here: the model demonstrably engaged
        // the list (the reminder window resets) and the turn-end clear
        // duty rides this emitter.
        for (call, outcome) in tool_calls.iter().zip(outcomes.iter()) {
            if !outcome.ok {
                continue;
            }
            let task_id = call
                .arguments
                .get("task_id")
                .and_then(serde_json::Value::as_str);
            let builtin_mutation = match call.tool_name.as_str() {
                "TaskCreate" => self.deps.registry().is_builtin("TaskCreate"),
                "TaskUpdate" => self.deps.registry().is_builtin("TaskUpdate"),
                _ => false,
            };
            if builtin_mutation {
                task_mutation = true;
                self.record_todo_touch();
            }
            // Contract 229: the task faces fire on the built-in mutation
            // arms only — an extension tool sharing the name never fires
            // them (the 206 boundary discipline), and only a `TaskUpdate`
            // that reached `completed` counts as a completion.
            if builtin_mutation && self.hooks_installed() {
                let context = shadow_hooks::HookContext {
                    payload: shadow_hooks::EventPayload::tool(Some(call.tool_name.clone())),
                    ..self.hook_identity_context(self.deps.context().cwd().get())
                };
                match call.tool_name.as_str() {
                    "TaskCreate" => {
                        self.fire_face_background(super::hooks::HookFace::TaskCreated, context);
                    }
                    "TaskUpdate"
                        if call
                            .arguments
                            .get("status")
                            .and_then(serde_json::Value::as_str)
                            == Some("completed") =>
                    {
                        // Contract 229 review fix: the face fires on the
                        // STATUS TRANSITION, not the request arguments — an
                        // idempotent re-update of an already-completed task
                        // stays silent (downstream automation consumes the
                        // event as a completion).
                        let already_completed = task_id.is_some_and(|id| {
                            pre_task_statuses.as_ref().is_some_and(|statuses| {
                                statuses.get(id) == Some(&"completed".to_owned())
                            })
                        });
                        if !already_completed {
                            self.fire_face_background(
                                super::hooks::HookFace::TaskCompleted,
                                context,
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
        // Contract 229: post_tool_batch fires ONCE per resolved batch, after
        // every call settled and before the next model request assembles.
        if !tool_calls.is_empty() && self.hooks_installed() {
            let names = tool_calls
                .iter()
                .map(|call| call.tool_name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let context = shadow_hooks::HookContext {
                payload: shadow_hooks::EventPayload::Text(names),
                ..self.hook_identity_context(self.deps.context().cwd().get())
            };
            self.fire_face_background(super::hooks::HookFace::PostToolBatch, context);
        }
        if task_mutation {
            self.emit_todo_updated(turn_id, events).await;
        }
        // A `task` tool invocation completed a nested spawn: surface the
        // child's lifecycle events (subagent_start / subagent_stop / child
        // errors) into the parent turn's stream so the session log records
        // them (contract 026). Without this drain the events would sit in the
        // runner, never reaching the JSONL.
        // Contract 187 attribution: the child keeps its subagent_id as
        // turn_id AND carries the origin record — the drain-era overwrite
        // (which collapsed attribution to positional inference) is gone.
        // Only seq is assigned here: the parent stream stays globally
        // ordered while per-event attribution survives intact. Records the
        // select loop already live-forwarded (review fix 187-F7) are
        // skipped through the same set — one emission per child record.
        if let Some(runner) = self.deps.context().subagent() {
            for mut event in runner.drain_events() {
                if self.already_live_forwarded(&event) {
                    continue;
                }
                event.seq = next_seq(events);
                let verdict = self.emit_event(events, event).await;
                // Contract 229 (review fix): a blocked subagent_stop feeds the
                // parent a feedback injection — the child is gone, so nothing
                // is resurrected; the parent can re-delegate from the reason.
                // The reason is COLLECTED here, not injected: the tool_result
                // messages for this batch are pushed by emit_outcome_results
                // below, and a user message between the assistant tool_calls
                // message and them breaks provider pairing (400).
                if let HookVerdict::Feedback { text: reason, .. } = verdict {
                    deferred_subagent_feedback.push(reason);
                }
            }
        }
        self.emit_outcome_results(&tool_calls, &asked_calls, turn_id, events, &outcomes)
            .await;
        // Contract 229 (review fix): the collected feedbacks inject HERE —
        // after the tool_result messages — under the per-turn cap.
        for reason in &deferred_subagent_feedback {
            self.inject_subagent_feedback(reason, events, turn_id);
        }
        Ok(())
    }

    /// Emits one `tool_call_started` record (contract 219). The tool name
    /// rides along (hook-matcher parity with the other tool faces); the
    /// envelope `ts` is the start instant itself, taken here at drain time —
    /// the record's ARRIVAL order is the truth the consumers read, and the
    /// batch's wall-clock cost face lives on the paired `tool_result`'s
    /// `duration_ms`, measured inside the execution wrap.
    async fn emit_tool_started(
        &mut self,
        call_id: &str,
        tool_calls: &[ToolCallRequest],
        turn_id: &str,
        events: &mut Vec<Event>,
    ) {
        let tool_name = tool_calls
            .iter()
            .find(|call| call.call_id == call_id)
            .map(|call| call.tool_name.clone())
            .unwrap_or_default();
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.deps.now(),
                turn_id: turn_id.to_owned(),
                kind: EventKind::ToolCallStarted {
                    call_id: call_id.to_owned(),
                    tool_name,
                },
                origin: None,
            },
        )
        .await;
    }

    /// Emits one `tool_call_finished` record (contract 236): the end boundary
    /// symmetric to [`Self::emit_tool_started`]. Fired the moment one call's
    /// execution wrap returns — for a batch that is usually long before the
    /// call's `tool_result`, because results wait for every sibling.
    ///
    /// `duration_ms` is the orchestrator's own measurement, i.e. the SAME
    /// number the paired result will carry. A panic backfill carries `None`
    /// and emits nothing: no measurement exists, and such a card's clock is
    /// retired by the turn-end archival anyway.
    async fn emit_tool_finished(
        &mut self,
        finished: &crate::toolkit::ToolFinishRecord,
        tool_calls: &[ToolCallRequest],
        turn_id: &str,
        events: &mut Vec<Event>,
    ) {
        let Some(duration_ms) = finished.duration_ms else {
            return;
        };
        let tool_name = tool_calls
            .iter()
            .find(|call| call.call_id == finished.call_id)
            .map(|call| call.tool_name.clone())
            .unwrap_or_default();
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.deps.now(),
                turn_id: turn_id.to_owned(),
                kind: EventKind::ToolCallFinished {
                    call_id: finished.call_id.clone(),
                    tool_name,
                    ok: finished.ok,
                    duration_ms,
                },
                origin: None,
            },
        )
        .await;
    }

    /// Emits one ToolResult event plus its paired tool_result message per
    /// outcome, and rides the ask decision along (contract 153/044). The
    /// single message-shaping source shared by the normal completion face
    /// and the interrupt salvage face — spill paths and image parts never
    /// diverge between the two.
    /// The pre-batch task statuses for the completion-face transition gate
    /// (contract 229 review fix): `None` when no builtin `TaskUpdate` in the
    /// batch can reach `completed` — zero store reads on the common path.
    async fn snapshot_task_statuses(
        &self,
        tool_calls: &[ToolCallRequest],
    ) -> Option<std::collections::HashMap<String, String>> {
        if !self.hooks_installed() || !self.deps.registry().is_builtin("TaskUpdate") {
            return None;
        }
        let ids: Vec<String> = tool_calls
            .iter()
            .filter(|call| call.tool_name == "TaskUpdate")
            .filter_map(|call| {
                call.arguments
                    .get("task_id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .collect();
        if ids.is_empty() {
            return None;
        }
        let session_id = self.session_id_snapshot()?;
        let path = TaskStore::path(self.deps.context().task_root(), &session_id);
        let store = tokio::task::spawn_blocking(move || TaskStore::load(&path))
            .await
            .ok()?
            .ok()?;
        Some(
            store
                .tasks
                .into_iter()
                .filter(|task| ids.contains(&task.id))
                .map(|task| (task.id, task.status.as_str().to_owned()))
                .collect(),
        )
    }

    // One emission walk per outcome batch (result event, feedback capture,
    // ask backfill, lua report, skill denial, message assembly) — splitting
    // it would scatter the ordering the 229 feedback attachment depends on.
    #[allow(
        clippy::too_many_lines,
        reason = "the per-outcome emission order IS the contract; helpers would hide it"
    )]
    async fn emit_outcome_results(
        &mut self,
        tool_calls: &[ToolCallRequest],
        asked_calls: &std::collections::HashSet<(String, String)>,
        turn_id: &str,
        events: &mut Vec<Event>,
        outcomes: &[crate::toolkit::ToolCallOutcome],
    ) {
        // Contract 064 批2修订: post_tool_use feedback records collect here
        // and float after the batch's last ToolResult (third-party review
        // N1 — an interleaved record splits the reconstructed tool-run
        // adjacency on resume). Each carries the verdict's OWN label: the
        // record is what the timeline names, so the plugin attribution must
        // travel with it rather than be re-derived (or, as before, replaced
        // by the event name) at the emission site.
        let mut feedback_records: Vec<(String, String)> = Vec::new();
        for outcome in outcomes {
            let tool_name = tool_calls
                .iter()
                .find(|call| call.call_id == outcome.call_id)
                .map(|call| call.tool_name.clone());
            let verdict = self
                .emit_event(
                    events,
                    Event {
                        seq: next_seq(events),
                        ts: self.deps.now(),
                        turn_id: turn_id.to_owned(),
                        kind: EventKind::ToolResult {
                            call_id: outcome.call_id.clone(),
                            ok: outcome.ok,
                            tool_name,
                            budget_kind: Some(outcome.budget_kind.clone()),
                            reference: outcome.reference.clone(),
                            duration_ms: outcome
                                .duration
                                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
                            notice: outcome.notice.clone(),
                        },
                        origin: None,
                    },
                )
                .await;
            // Contract 229: a post_tool_use hook's feedback attaches to the
            // model-visible tool result — sanitized, reminder-wrapped, and
            // APPENDED (claude-code additionalContext parity: never a
            // replacement of the real output).
            let hook_feedback = match verdict {
                HookVerdict::Feedback { label, text } => {
                    let cleaned = shadow_sanitize::sanitize_trusted_content(&text);
                    let wrapped = format!(
                        "{}hook feedback from {label} hook:{}{}",
                        shadow_instructions::REMINDER_OPEN,
                        cleaned,
                        shadow_instructions::REMINDER_CLOSE,
                    );
                    // Contract 229 review fix: the attachment PERSISTS — a
                    // `HookContextInjected` record rides the stream, so the
                    // session JSONL and the audit carry what the hook said
                    // and the resume replay reconstructs the feedback (as the
                    // tail-injection family's user face; the live shape stays
                    // the tool-attached one — the recorded divergence). Zero
                    // wire change: the event kind exists since v10.
                    //
                    // The record's `hook` carries the VERDICT's own label
                    // (`feedback_attribution`), never the event name: the
                    // timeline prints this field as the plugin that spoke, and
                    // a hardcoded `post_tool_use` there named the one thing
                    // the row already shows while leaving every plugin on the
                    // event indistinguishable.
                    //
                    // Contract 064 批2修订 (third-party review N1): the
                    // record floats to the END of the batch instead of
                    // interleaving here — a record emitted between the
                    // batch's ToolResult events replays on resume as a user
                    // message BETWEEN two tool messages, which cuts the
                    // assistant's remaining calls behind the pairing
                    // invariant's take_while("tool") adjacency. Live wire
                    // bytes unchanged (the feedback still rides the tool
                    // result body it belongs to; the record's position only
                    // feeds the resume/audit replay face).
                    feedback_records.push((label, wrapped.clone()));
                    Some(wrapped)
                }
                _ => None,
            };
            self.backfill_ask_decision(asked_calls, outcome, turn_id, events)
                .await;
            // Contract 227: the Lua sandbox run report rides the outcome —
            // pure telemetry the model never receives (the operator/audit
            // face reads the run's wall/CPU/memory/error shape). Live-only:
            // a resumed session reconstructs no reports.
            if let Some(report) = &outcome.lua_report {
                self.emit_event(
                    events,
                    Event {
                        seq: next_seq(events),
                        ts: self.deps.now(),
                        turn_id: turn_id.to_owned(),
                        kind: EventKind::LuaRunReport {
                            tool: report.tool.clone(),
                            call_id: report.call_id.clone(),
                            ok: report.ok,
                            wall_ms: report.wall_ms,
                            cpu_ms: report.cpu_ms,
                            memory_bytes: report.memory_bytes,
                            error_kind: report.error_kind.clone(),
                            error: report.error.clone(),
                            terminal_output: report.terminal_output.clone(),
                        },
                        origin: None,
                    },
                )
                .await;
            }
            // Contract 120 (SS-1): the ssh dial's host-key warnings ride the
            // outcome — each becomes an `ssh_host_key` error event with the
            // turn loop's event coordinates (the warnings are data, the
            // event shape lives in `shadow_ssh::ssh_warning_event`'s kind
            // spelling). Live-only like the Lua report: a resumed session
            // reconstructs no dials.
            if !outcome.ssh_warnings.is_empty() {
                for warning in &outcome.ssh_warnings {
                    self.emit_event(
                        events,
                        Event {
                            seq: next_seq(events),
                            ts: self.deps.now(),
                            turn_id: turn_id.to_owned(),
                            kind: EventKind::Error {
                                kind: "ssh_host_key".to_owned(),
                                message: warning.clone(),
                            },
                            origin: None,
                        },
                    )
                    .await;
                }
            }
            // Spilled results carry their file:// path so the model can follow
            // up; image results become a structured tool message whose parts
            // face carries the meta text AND the base64 (contract 181
            // revision) — the adapter layer owns the per-vendor wire
            // projection.
            let message = match &outcome.reference {
                shadow_protocol::ToolResultRef::Image {
                    media_type,
                    data,
                    text,
                    width,
                    height,
                    ..
                } => {
                    let mut parts = Vec::new();
                    if !text.is_empty() {
                        parts.push(shadow_provider::ContentPart::Text { text: text.clone() });
                    } else if let Some(feedback) = &hook_feedback {
                        parts.push(shadow_provider::ContentPart::Text {
                            text: feedback.clone(),
                        });
                    }
                    parts.push(shadow_provider::ContentPart::Image {
                        media_type: media_type.clone(),
                        data: data.clone(),
                        // The dimensions the protocol reference carried ride
                        // into history (contract 181 revision): (w×h)/750
                        // pricing now reaches the read path, not only uploads.
                        width: *width,
                        height: *height,
                    });
                    if !text.is_empty()
                        && let Some(feedback) = &hook_feedback
                        && let Some(shadow_provider::ContentPart::Text { text: part }) =
                            parts.first_mut()
                    {
                        part.push_str("\n\n");
                        part.push_str(feedback);
                    }
                    ChatMessage::tool_result_parts(outcome.call_id.clone(), parts)
                }
                other => {
                    let base = other.display_text();
                    ChatMessage::tool_result(
                        outcome.call_id.clone(),
                        match &hook_feedback {
                            Some(feedback) => format!("{base}\n\n{feedback}"),
                            None => base,
                        },
                    )
                }
            };
            self.prefix.messages_mut().push(message);
            // Contract 179 批2修订 (third-party review C-5, user decision):
            // the spill point REGISTERS the path — a `Spilled` reference
            // means the result body lives in a file the model may re-open
            // after compaction, so the path joins `file_state.read` right
            // here where it is already in hand (O(1), dedup via the slot's
            // set semantics; no turn-end rescan, no compact-time rebuild).
            // This is what makes the 179 post-compact restore reachable for
            // fresh sessions — the state no longer stays frozen at the
            // resume-assembly snapshot.
            if let shadow_protocol::ToolResultRef::Spilled { path } = &outcome.reference {
                // The registration keeps the ENCODED URL — the restore read
                // side decodes through the same `file_url_path` single
                // source (`uri.rs`), so percent-encoded project paths
                // (spaces, `#`, `%`) stay readable. Stripping the scheme
                // here would leave a half-decoded string that neither face
                // can read (批2 review F2).
                let file_path = path.to_owned();
                if !self.compaction.file_state().read.contains(&file_path) {
                    self.compaction.file_state_mut().read.push(file_path);
                }
            }
        }
        // The batch's feedback records float here, AFTER every ToolResult
        // event: the resume reconstruction replays each record as a tail
        // user message after the run's tool messages (the live assembly
        // order), never between two tool messages (contract 064 批2修订,
        // third-party review N1).
        for (label, record) in feedback_records {
            self.emit_event_unhooked(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.deps.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::HookContextInjected {
                        // `hook` is the plugin attribution the timeline names;
                        // `event` stays the LIFECYCLE event the hook was
                        // attached to (its documented meaning — the audit
                        // projection prints `… {hook} on {event}`). These
                        // records are emitted from `emit_outcome_results`, whose
                        // feedback verdicts come from `post_tool_use`, so the
                        // event name is fixed here.
                        hook: label,
                        event: "post_tool_use".to_owned(),
                        content: record,
                    },
                    origin: None,
                },
            );
        }
    }

    /// Arms lazy channel inputs from one tool round's outcomes (contract
    /// 172): a SUCCESSFUL `read` whose resolved path sits in a strict
    /// subdirectory of the cwd triggers the next turn's collection, and a
    /// successful `write`/`edit` marks its containing directory as
    /// model-written for the session — instruction files there never
    /// inject (the break-the-chain rule: external content must not
    /// re-enter through the high-trust reminder frame after the model
    /// itself was talked into writing it). Both faces canonicalize before
    /// judgment (review fix F2): a `..`-laden or symlinked path resolves
    /// to its OS-truth before `starts_with` runs, so neither gate can be
    /// fooled lexically. A target that fails to canonicalize is skipped
    /// (vanished mid-turn): no trigger, no note. The trigger set is
    /// consumed by the NEXT turn's [`Self::inject_lazy_instructions`].
    fn record_lazy_channel_activity(
        &self,
        calls: &[ToolCallRequest],
        outcomes: &[crate::toolkit::ToolCallOutcome],
    ) {
        let Some(tracker) = self.reminders.lazy().cloned() else {
            return;
        };
        let Ok(mut tracker) = tracker.lock() else {
            return;
        };
        // The canonical cwd: `context.cwd` is trusted assembly input, but
        // the chain walk compares paths byte-wise, so both sides of the
        // comparison go through the same canonicalization (159 discipline).
        let Ok(cwd) = std::fs::canonicalize(self.deps.context().cwd().get()) else {
            return;
        };
        for call in calls {
            if call.tool_name != "read" {
                continue;
            }
            let Some(ok) = outcomes
                .iter()
                .find(|outcome| outcome.call_id == call.call_id)
                .map(|outcome| outcome.ok)
            else {
                continue;
            };
            if !ok {
                continue;
            }
            let Some(raw) = call.arguments.get("path").and_then(|v| v.as_str()) else {
                continue;
            };
            let resolved = resolve_tool_path(&cwd, raw);
            // Canonicalize AFTER joining: `..` segments and symlinks in the
            // RAW argument resolve to the OS-truth path the read hit, and
            // an unresolvable target (deleted between read and record) is
            // not a trigger (review F2).
            let Ok(canonical) = std::fs::canonicalize(&resolved) else {
                continue;
            };
            if shadow_instructions::LazyTracker::should_trigger(&cwd, &canonical) {
                tracker.trigger(canonical);
            }
        }
        for call in calls {
            if call.tool_name != "write" && call.tool_name != "edit" {
                continue;
            }
            let Some(ok) = outcomes
                .iter()
                .find(|outcome| outcome.call_id == call.call_id)
                .map(|outcome| outcome.ok)
            else {
                continue;
            };
            if !ok {
                continue;
            }
            let Some(raw) = call.arguments.get("path").and_then(|v| v.as_str()) else {
                continue;
            };
            let resolved = resolve_tool_path(&cwd, raw);
            let Ok(canonical) = std::fs::canonicalize(&resolved) else {
                continue;
            };
            tracker.note_written(&canonical);
        }
    }

    /// Consumes the armed lazy triggers and appends the collected
    /// instruction files as tail `<system-reminder>` user messages
    /// (contract 172). Runs at the START of a turn, BEFORE the first
    /// provider phase builds its request — the reminders ride the tail of
    /// the message flow, the system prefix and the already-sent
    /// conversation bytes are untouched (the zero-prefix-mutation channel).
    /// Every injection emits a [`EventKind::LazyInstructionInjected`] event
    /// and every skip a [`EventKind::LazyInstructionSkipped`] event (review
    /// fix F3/F4): without the injection events a resumed session silently
    /// drops the reminders and its previously-sent prefix bytes change;
    /// without the skip events an over-cap or unreadable instruction file
    /// is invisible to the operator. The collection itself (read_dir +
    /// file reads up to the chain caps) runs on the blocking pool — the
    /// 227 discipline the `read` tool itself follows (review fix F7;
    /// pointer corrected from 052, review CTX-17 batch 4b).
    async fn inject_lazy_instructions(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        let Some(tracker) = self.reminders.lazy().cloned() else {
            return;
        };
        let cwd = self.deps.context().cwd().get();
        // The chain collection is filesystem I/O (read_dir + reads): off
        // the async worker (contract 227's spawn_blocking discipline). The
        // tracker lock is taken INSIDE the blocking closure — a
        // `std::sync::MutexGuard` must not cross an await — and is safe to
        // hold there: the tracker is only ever locked from this loop's own
        // turn boundaries (never from another task).
        let (docs, denials) = tokio::task::spawn_blocking(move || {
            let Ok(mut tracker) = tracker.lock() else {
                return (Vec::new(), Vec::new());
            };
            let docs = tracker.collect(&cwd);
            (docs, tracker.take_denials())
        })
        .await
        .unwrap_or_default();
        // Skips surface as events (cap 10 per turn, the 160 denial-surface
        // shape): a skip the operator never sees is a skip the contract
        // did not pin. Batch 4c2 (NI-6): the denial arrives as a structured
        // (reason, path) pair — `path` carries the bare path and `reason`
        // the kind, so consumers never have to parse a human sentence out
        // of a path field.
        for (reason, path) in denials.iter().take(10) {
            self.emit_event(
                events,
                Event {
                    seq: next_seq(events),
                    ts: self.deps.now(),
                    turn_id: turn_id.to_owned(),
                    kind: EventKind::LazyInstructionSkipped {
                        path: path.clone(),
                        reason: reason.clone(),
                    },
                    origin: None,
                },
            )
            .await;
        }
        for doc in docs {
            let body = shadow_instructions::LazyTracker::reminder_message(&doc);
            let kind = EventKind::LazyInstructionInjected {
                path: doc.path.display().to_string(),
                content: body.clone(),
            };
            // The ritual's canonical order (review round #10): push →
            // snapshot → emit. The seq is drawn from `events` either way,
            // so normalizing the old emit-first order changes nothing on
            // the wire.
            self.emit_tail_injection(events, turn_id, body, kind);
        }
    }

    /// Clears the lazy instruction dedup set (contract 172): a compaction
    /// round drops the tail-injected reminders from the conversation, so
    /// the set must drop with them — a post-compaction re-read re-injects
    /// the file exactly once (CC's accepted trade).
    pub(super) fn clear_lazy_injected(&self) {
        if let Some(tracker) = self.reminders.lazy()
            && let Ok(mut tracker) = tracker.lock()
        {
            tracker.clear_injected();
        }
    }

    /// Records successful task mutations in the just-finished tool round
    /// (contract 174 revision, 2026-11-08): a successful TaskCreate /
    /// TaskUpdate resets the idle counter at the next request head. The flag
    /// is a per-round accumulator; [`Self::task_reminder_boundary`]'s drain
    /// is its only consumer.
    fn record_todo_touch(&mut self) {
        self.reminders.note_todo_touch();
    }

    /// Runs the request-head task reminder (contract 174 revision,
    /// 2026-11-08): config gate, touch-drain, threshold check,
    /// reminder-interval floor and tail injection with its announcement
    /// event. The store read runs OFF the async worker (contract 227's
    /// spawn_blocking discipline, the same face as the lazy-instruction
    /// chain collection above); the counter arithmetic gates first so a
    /// below-threshold round never touches disk.
    ///
    /// This face is PURE READ (contract 174 reminder-boundary rule): the
    /// harness side here never passed a permission gate, so it must not
    /// write the session store — the auto-clear sweep lives on the
    /// contract's other two drivers, the post-mutation emitter and the
    /// turn-end arm, both of which are write-allowed faces.
    async fn task_reminder_boundary(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        // The counter arithmetic runs before any filesystem access, and its
        // verdict gates the store read too: a disabled switch, a
        // below-threshold window or a touched round returns here without
        // touching the disk — the read below exists only to feed the
        // injection. ONE window gates the injection (contract 174 revision,
        // 2026-09-25 cleanup): firing a reminder resets the same window, so
        // two reminders are always >= threshold apart — the interval floor
        // is implied by the touch window, and the old second counter was a
        // dead gate.
        let (touched, idle_rounds) = self.reminders.drain_todo_touch();
        let reminder_allowed = self.reminders.task_reminder_enabled()
            && !touched
            && idle_rounds >= crate::builtin::TODO_REMINDER_AFTER_ROUNDS;
        if !reminder_allowed {
            return;
        }
        let Some(session_id) = self.session_id_snapshot() else {
            return;
        };
        // The charset guard the write faces carry (contract 174 revision,
        // same single source): a crafted id never names a store this
        // session owns, so the pure read refuses it too — zero disk read,
        // zero injection, nothing rides a traversal path into the model
        // context or the audit projection.
        if !TaskStore::valid_session_id(&session_id) {
            return;
        }
        // The store root is the session anchor (contract 230 review fix).
        let cwd = self.deps.context().task_root().clone();
        // The pure store read: a corrupt file reads as empty, zero writes.
        let items = tokio::task::spawn_blocking(move || {
            TaskStore::load(&TaskStore::path(&cwd, &session_id))
                .map(|file| task_snapshots(&file))
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        self.inject_task_reminder_with_items(turn_id, &items, events);
    }

    /// The snapshot-consuming half of the boundary: applies the open-work
    /// gate and, when it holds, emits the one reminder (contract 174
    /// revision). Both windows restart after a fired reminder.
    fn inject_task_reminder_with_items(
        &mut self,
        turn_id: &str,
        items: &[shadow_protocol::TaskSnapshot],
        events: &mut Vec<Event>,
    ) {
        if items.is_empty()
            || items
                .iter()
                .all(shadow_protocol::TaskSnapshot::is_completed)
        {
            return;
        }
        let list = items
            .iter()
            .map(|t| crate::builtin::render_task_fields(&t.id, &t.status, &t.subject))
            .collect::<Vec<_>>()
            .join("\n");
        let body = format!(
            "{open}{heading}{lead}\n\n{list_lead_in}\n\n{list}{close}",
            open = shadow_instructions::REMINDER_OPEN,
            heading = "tasks:\n\n",
            lead = TASK_REMINDER_LEAD_SENTENCE,
            list_lead_in = crate::prompt::texts::TASK_LIST_LEAD_IN,
            list = list,
            close = shadow_instructions::REMINDER_CLOSE
        );
        let kind = EventKind::TodoReminderInjected {
            content: body.clone(),
        };
        self.emit_tail_injection(events, turn_id, body, kind);
        // The window restarts after a fired reminder (no-stacking rule;
        // this same reset is what keeps two reminders >= threshold apart —
        // the interval floor rides this window).
        self.reminders.reset_reminder_window();
    }

    /// Publishes the full task snapshot after a successful mutation
    /// (contract 174 revision, 2026-09-24): a projection-only
    /// `TodoUpdated` event — display surfaces fold state from it, the
    /// model context never sees it. The POST-MUTATION sweep driver rides
    /// the same disk hop (contract 174: sweep runs after task operations):
    /// a list all-completed past the dwell clears here, and the published
    /// snapshot is the cleared one — the display collapses with the store,
    /// never trailing it. This face is write-allowed: the call passed the
    /// tool pipeline's permission orchestration. No session identity, no
    /// event, no write.
    async fn emit_todo_updated(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        // The built-in sentinel inlined (contract 174 revision): the sole
        // caller gates today, but a second call site must not arm the
        // publish face without the family present — the same face the
        // boundary and turn-end arms carry ("TaskCreate" is the family
        // anchor: all four register together).
        if !self.deps.registry().is_builtin("TaskCreate") {
            return;
        }
        // The store root is the session anchor (contract 230 review fix).
        let cwd = self.deps.context().task_root().clone();
        let Some(session_id) = self.session_id_snapshot() else {
            return;
        };
        if !TaskStore::valid_session_id(&session_id) {
            return;
        }
        let swept = tokio::task::spawn_blocking(move || {
            TaskStore::sweep(&TaskStore::path(&cwd, &session_id), Utc::now())
                .map(|(_, file)| task_snapshots(&file))
        })
        .await;
        // A failed sweep must not fold into an EMPTY snapshot: an empty list
        // tells the display the work is gone when the store may still hold
        // open tasks. Skip the publish — the next successful mutation
        // republishes the truth; the turn-end arm only ever publishes the
        // cleared-empty case, it does not carry a republish duty (contract
        // 174 revision).
        let Ok(Ok(tasks)) = swept else {
            return;
        };
        let seq = next_seq(events);
        self.emit_event(
            events,
            Event {
                seq,
                ts: self.deps.now(),
                turn_id: turn_id.to_owned(),
                kind: EventKind::TodoUpdated { tasks },
                origin: None,
            },
        )
        .await;
    }

    /// Turn-end driver of the auto-clear sweep (contract 174 revision):
    /// when the whole list has sat completed past [`TASK_CLEAR_DWELL`],
    /// the store clears here — a write-allowed harness face (the session
    /// close/turn-end arms are the contract's sanctioned writers) — and
    /// the EMPTY `TodoUpdated` snapshot is emitted so display surfaces
    /// collapse with the store instead of rendering a cleared list.
    /// Mirrors the boundary's gates: no built-in task tool, no session
    /// identity — no sweep.
    async fn turn_end_task_sweep(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        if !self.deps.registry().is_builtin("TaskCreate") {
            return;
        }
        // The store root is the session anchor (contract 230 review fix).
        let cwd = self.deps.context().task_root().clone();
        let Some(session_id) = self.session_id_snapshot() else {
            return;
        };
        if !TaskStore::valid_session_id(&session_id) {
            return;
        }
        let cleared = tokio::task::spawn_blocking(move || {
            TaskStore::sweep(&TaskStore::path(&cwd, &session_id), Utc::now())
                .is_ok_and(|(cleared, _)| cleared)
        })
        .await
        .unwrap_or(false);
        if !cleared {
            return;
        }
        let seq = next_seq(events);
        self.emit_event(
            events,
            Event {
                seq,
                ts: self.deps.now(),
                turn_id: turn_id.to_owned(),
                kind: EventKind::TodoUpdated { tasks: Vec::new() },
                origin: None,
            },
        )
        .await;
    }

    /// Runs the pre-request LSP diagnostics injection (contract 204, D2
    /// 定夺默认开; 2026-09-17 修订): the drained `<new-diagnostics>` block
    /// rides the tail-reminder channel (system-reminder wrap, same append
    /// face as 172/174) with its persisted announcement event. Called once
    /// per provider request from [`Self::drive_turn`]'s loop head — the
    /// turn-start arm keeps the old boundary timing, the mid-turn arms are
    /// the CC-parity gain. Drain-once semantics keep retries byte-stable:
    /// a rebuilt request re-reads the already-appended message instead of
    /// re-draining an emptied buffer.
    fn lsp_diagnostics_before_request(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        if let Some(source) = self.deps.context().lsp_diagnostics()
            && let Some(round) = source.drain_diagnostics_block()
        {
            let body = format!(
                "{open}{block}{close}",
                open = shadow_instructions::REMINDER_OPEN,
                block = round.content,
                close = shadow_instructions::REMINDER_CLOSE
            );
            let kind = EventKind::LspDiagnosticsInjected {
                server: round.servers,
                content: body.clone(),
                summary: round.summary,
                preview: round.preview,
            };
            self.emit_tail_injection(events, turn_id, body, kind);
        }
    }

    /// Memory recall at the request head (contract 160, 2026-11-03 revision).
    ///
    /// The selector starts at prompt submission; its payload lands here, on
    /// the first request assembled after it settles. The take is SYNC and
    /// non-blocking: a running selector costs this request nothing, and the
    /// payload simply rides a later one. Before this revision the payload was
    /// held until the turn ended and injected for the NEXT turn — which meant
    /// a long turn (median 34 provider requests, max 755) never saw it at all.
    ///
    /// `try_take` already decided the surfaced-set filter and the session
    /// byte ceiling against the live message list, so an injection here is
    /// final: no second gate, no dedup at another face.
    fn recall_before_request(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        let Some(source) = self.deps.context().recall().cloned() else {
            return;
        };
        let Some(injection) = source.try_take(self.prefix.conversation()) else {
            return;
        };
        let kind = EventKind::MemoryRecallInjected {
            topics: injection.stems,
            content: injection.body.clone(),
        };
        self.emit_tail_injection(events, turn_id, injection.body, kind);
    }

    /// Runs the request-assembly freshness scan (contract 225): tracked
    /// files whose disk moved past the model's read surface as CC-parity
    /// notices — one `FileChangeNotice` event per changed file, telling
    /// the model the change was intentional (never revert it silently)
    /// and carrying the line-numbered change snippet when the entry
    /// retained full text. Drain-once: the scan refreshes each entry to
    /// the new disk state, so a notice never repeats on the next request
    /// and provider retries re-read appended messages instead of
    /// re-scanning. The scan does blocking stat/read I/O, so it rides the
    /// blocking pool; a join failure skips the round (fail-open — the
    /// next edit's mtime gate still refuses a blind write). The event
    /// rides the NO-HOOK emission face like the whole tail-injection
    /// family: the 163 `user_prompt_submit` hook stays armed only through
    /// `submit_prompt`.
    async fn changed_files_before_request(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        let Some(tracker) = self.deps.context().read_state().cloned() else {
            return;
        };
        // An empty ledger has nothing to scan: skip the blocking-pool hop
        // entirely (the 2026-09-30b review fix — fresh sessions and
        // short-lived children paid one dispatch per request head).
        if tracker.is_empty() {
            return;
        }
        let changed = tokio::task::spawn_blocking(move || tracker.scan_changes())
            .await
            .unwrap_or_default();
        for file in changed {
            let body = format!(
                "{open}{block}{close}",
                open = shadow_instructions::REMINDER_OPEN,
                block = file.notice,
                close = shadow_instructions::REMINDER_CLOSE
            );
            let kind = EventKind::FileChangeNotice {
                path: file.path.display().to_string(),
                content: body.clone(),
            };
            self.emit_tail_injection(events, turn_id, body, kind);
            // Contract 229: the file_changed face rides each notice — one
            // fire per externally changed file the scan surfaced.
            if self.hooks_installed() {
                let context = shadow_hooks::HookContext {
                    payload: shadow_hooks::EventPayload::Text(file.path.display().to_string()),
                    ..self.hook_identity_context(self.deps.context().cwd().get())
                };
                self.fire_face_background(super::hooks::HookFace::FileChanged, context);
            }
        }
    }

    /// Runs the pre-request queued-prompt injection (contract 224): lines
    /// the operator queued mid-turn (contract 223) join THIS turn's next
    /// request as tail user messages — the CC steering shape, one
    /// `UserPrompt` event per line so every face (timeline, session JSONL,
    /// resume replay, audit) treats them like any submitted prompt. The
    /// hook face stays zero BY EMISSION (review F-1): the event rides the
    /// no-hook face, so `user_prompt_submit` keeps arming only through
    /// `submit_prompt`'s pending channel. The host decides WHAT may inject
    /// through the source closure; core appends whatever it returns.
    fn queued_prompts_before_request(&mut self, turn_id: &str, events: &mut Vec<Event>) {
        let Some(source) = self.deps.context().queued_prompt_source().get() else {
            return;
        };
        for line in source() {
            let kind = EventKind::UserPrompt {
                text: line.clone(),
                display_text: String::new(),
                // Queued mid-turn lines are delivered through this tail
                // channel; they carry no IDE digest (the digest belongs to
                // the submission that is about to run, not the steering line).
                ide_summary: String::new(),
                images: Vec::new(),
            };
            self.emit_tail_injection(events, turn_id, line, kind);
        }
    }

    /// The tail-reminder injection ritual (single source for the
    /// 172/174/184-hook/204/224 family, review round #10): the body lands
    /// as ONE tail user message, the ctx snapshot republishes, and the
    /// announcement event is emitted — always in this order, so the
    /// message store and the session log stay in lockstep and every
    /// injection replays byte-for-byte on resume. The event rides the
    /// NO-HOOK emission face (review F-1): the family's kinds are either
    /// face-less records or, for the 224 steering line, must not re-arm
    /// the 163 `user_prompt_submit` face that `submit_prompt` alone arms.
    /// Callers build the body (system-reminder wrap or pre-shaped hook
    /// content) and the event kind (which usually carries a clone of the
    /// body).
    fn emit_tail_injection(
        &mut self,
        events: &mut Vec<Event>,
        turn_id: &str,
        body: String,
        kind: EventKind,
    ) {
        self.prefix
            .messages_mut()
            .push(ChatMessage::text("user", body));
        self.publish_ctx_snapshot();
        let seq = next_seq(events);
        self.emit_event_unhooked(
            events,
            Event {
                seq,
                ts: self.deps.now(),
                turn_id: turn_id.to_owned(),
                kind,
                origin: None,
            },
        );
    }

    /// Contract 229: the shared hook-continuation injection — the stop
    /// continuation and the subagent_stop parent feedback ride the SAME
    /// sanitized, reminder-wrapped tail face (`HookContextInjected`). A
    /// hook script's output is not operator text: the trusted-content
    /// cleaner runs before the wrap (033 discipline, prompt-arm parity).
    /// Contract 229 review fix: one parent-facing subagent feedback
    /// injection, bounded by [`STOP_CONTINUATION_CAP`] per turn — a batch of
    /// many blocked children must not balloon the parent context linearly.
    /// The cap warns exactly ONCE (the first dropped injection records it;
    /// the rest stay silent), mirroring the stop-continuation cap's
    /// observable-warning discipline.
    pub(super) fn inject_subagent_feedback(
        &mut self,
        reason: &str,
        events: &mut Vec<Event>,
        turn_id: &str,
    ) {
        // The cap warns exactly once: `Err(true)` is the FIRST dropped
        // injection (the warning shot was still available), so the
        // observable warning lands then and the rest stay silent.
        match self.reminders.admit_subagent_feedback() {
            Ok(()) => {}
            Err(first_drop) => {
                if first_drop {
                    let cap_event = Event {
                        seq: next_seq(events),
                        ts: self.deps.now(),
                        turn_id: turn_id.to_owned(),
                        kind: EventKind::HookFailed {
                            hook: "subagent-feedback-cap".to_owned(),
                            event: "subagent_stop".to_owned(),
                            reason: format!(
                                "feedback cap {STOP_CONTINUATION_CAP} reached; further parent injections are dropped this turn"
                            ),
                        },
                        origin: None,
                    };
                    self.emit_event_unhooked(events, cap_event);
                }
                return;
            }
        }
        self.inject_hook_continuation("subagent_stop", reason, events, turn_id);
    }

    pub(super) fn inject_hook_continuation(
        &mut self,
        label: &str,
        reason: &str,
        events: &mut Vec<Event>,
        turn_id: &str,
    ) {
        let cleaned = shadow_sanitize::sanitize_trusted_content(reason);
        let wrapped = format!(
            "{}hook context from {label} hook:{}{}",
            shadow_instructions::REMINDER_OPEN,
            cleaned,
            shadow_instructions::REMINDER_CLOSE,
        );
        let kind = EventKind::HookContextInjected {
            hook: label.to_owned(),
            event: label.to_owned(),
            content: wrapped.clone(),
        };
        self.emit_tail_injection(events, turn_id, wrapped, kind);
    }

    /// Re-seeds the lazy instruction dedup set after a session resume
    /// (contract 172 review fix F3): the persisted
    /// [`EventKind::LazyInstructionInjected`] events after the LAST
    /// `Compaction` record every path the live session still had injected
    /// (a compaction round cleared the set, so pre-compaction injections
    /// are no longer dedup-relevant). Without this, the resumed session's
    /// first read of an already-injected directory injects a duplicate
    /// reminder.
    pub fn seed_lazy_injected_from_events(&self, events: &[Event]) {
        let Some(tracker) = self.reminders.lazy() else {
            return;
        };
        // Only injections after the last compaction round count: the set
        // the live session held at exit is exactly those (compaction
        // clears it; everything injected since is still in it).
        let after_last_compaction = events
            .iter()
            .rev()
            .take_while(|event| !matches!(event.kind, EventKind::Compaction { .. }))
            .collect::<Vec<_>>();
        let Ok(mut tracker) = tracker.lock() else {
            return;
        };
        tracker.seed_injected(
            after_last_compaction
                .iter()
                .rev()
                .filter_map(|event| match &event.kind {
                    EventKind::LazyInstructionInjected { path, .. } => Some(path.as_str()),
                    _ => None,
                })
                .map(std::path::Path::new),
        );
    }

    /// Emits a permission decision event for a gated call (bash / ssh) whose
    /// operation would require approval or is denied (contract 035 / 124).
    /// Allow decisions emit no event; the tool itself remains the execution
    /// backstop. The event carries the evaluated operation text so the TUI
    /// dialog can show exactly what the operator is asked to approve
    /// (contract 153 / 169).
    async fn emit_permission_events(
        &mut self,
        turn_id: &str,
        events: &mut Vec<Event>,
        call: &ToolCallRequest,
    ) -> bool {
        let Some(gate) = self.deps.context().permission() else {
            return false;
        };
        let (tool, text) = match call.tool_name.as_str() {
            "bash" => (
                "bash",
                call.arguments
                    .get("command")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
            ),
            "ssh" => ("ssh", crate::builtin::ssh_evaluation_text(&call.arguments)),
            _ => return false,
        };
        let Some(text) = text else {
            return false;
        };
        let verdict = gate.evaluate(&text);
        let kind = match verdict.decision {
            Decision::Ask => {
                crate::builtin::permission_event(verdict.permission_kind(), tool, "ask", &text)
            }
            Decision::Deny => crate::builtin::permission_denied_event(
                verdict.permission_kind(),
                tool,
                "denied by execution policy",
            ),
            Decision::Allow => return false,
        };
        let asked = matches!(kind, EventKind::PermissionRequest { .. });
        // REQ-SHADOW-DEBUG (gating channel): a decision the operator has to
        // make — or that policy refuses — is a decision point, so it reports
        // one row. `Allow` stays silent (the tool is the execution backstop).
        let decision = if asked { "ask" } else { "deny" };
        let permission_kind = verdict.permission_kind();
        let tool_name = tool.to_owned();
        self.debug_emitter()
            .emit_with(shadow_protocol::DebugChannel::Gating, || {
                format!("gate tool={tool_name} decision={decision} kind={permission_kind}")
            });
        self.emit_event(
            events,
            Event {
                seq: next_seq(events),
                ts: self.deps.now(),
                turn_id: turn_id.to_owned(),
                kind,
                origin: None,
            },
        )
        .await;
        // Contract 229: the harness is about to park waiting for the
        // operator — the notification face fires once per ask.
        if asked && self.hooks_installed() {
            let context = shadow_hooks::HookContext {
                payload: shadow_hooks::EventPayload::Notification { text: text.clone() },
                ..self.hook_identity_context(self.deps.context().cwd().get())
            };
            self.fire_face_background(super::hooks::HookFace::Notification, context);
        }
        asked
    }

    /// Builds the next provider request from conversation state and the cached
    /// tool schema. The tool table is parsed back from the single
    /// [`PrefixLedger`] cache, so the request never re-serializes the schema
    /// independently (contract 039).
    pub(super) fn build_request(&mut self, schema_bytes: &[u8]) -> ChatRequest {
        // The frozen system prompt opens the request as a system message, so
        // the bytes the provider sees match the bytes `prefix_fingerprint`
        // hashes (contract 051; review CTX-17, batch 4b). The OpenAI-compatible adapters carry it as a
        // `role: "system"` message; the Anthropic adapter splits the leading
        // system message into its identity header and cached core.
        //
        // Per-turn memoization (contract 068/076): the first phase builds the
        // full request (system prompt at index 0) and caches the prefix as a
        // single [`Arc`]; later phases of the same turn borrow that prefix and
        // append only the messages the store gained since (tool backfill /
        // assistant text) — byte-identical to a full rebuild, without re-copying
        // the whole prefix or re-materializing the system prompt every phase
        // (contract 076 removes the per-phase `Vec::clone` of the prefix).
        let store = self.prefix.conversation();
        let revision = self.prefix.messages().revision();
        let messages = if let Some(cache) = self.budget.request_cache()
            && cache.revision == revision
            && cache.included_count <= store.len()
        {
            let mut messages =
                Vec::with_capacity(cache.messages.len() + (store.len() - cache.included_count));
            messages.extend_from_slice(&cache.messages);
            messages.extend_from_slice(&store[cache.included_count..]);
            messages
        } else {
            let mut messages = store.to_vec();
            if let Some(prompt) = self.prefix.manager().system_prompt() {
                messages.insert(0, ChatMessage::text("system", prompt));
            }
            self.budget.set_request_cache(RequestCache {
                revision,
                included_count: store.len(),
                messages: Arc::from(messages.clone()),
            });
            messages
        };
        // Media-strip request-view projection (contract 198): the recovery
        // arm's strip replaces every image content part with a text
        // placeholder for THIS request face only. The cache keeps the
        // unprojected build, the message store keeps the images — a later
        // turn re-applies the strip on demand if the overflow recurs.
        let messages = if self.policy.strips_images() {
            messages.into_iter().map(strip_image_parts_view).collect()
        } else {
            messages
        };
        // Context-collapse request-view projection (contract 200): staged
        // spans become single marker messages on THIS request face only —
        // the store, the timeline and the rollout never change. The offset
        // accounts for the system prompt the full build inserted at index 0.
        let messages = if self.compaction.collapse().has_spans() {
            let offset = usize::from(self.prefix.manager().system_prompt().is_some());
            crate::compaction::collapse::project_collapse_view(
                messages,
                self.compaction.collapse().spans(),
                offset,
            )
        } else {
            messages
        };
        // Alternation-sentinel request-view projection (production defect
        // 2026-11-02): the fabricated filler never rides the wire. The store
        // keeps it for its alternation invariant; the adapters re-establish
        // legality themselves (the Anthropic mapping merges adjacent plain
        // user turns, OpenAI-compatible endpoints accept them). Gated on the
        // store actually carrying one, so a healthy session pays a single
        // scan and no copy.
        //
        // LAST, after every index-bearing projection: a collapsed span is a
        // store index, so dropping messages before this point would shift
        // `project_collapse_view`'s ranges and let the marker cut a tool
        // round in half (a dangling announcement, sticky provider 400). The
        // drops only ever remove whole plain-text messages, so they cannot
        // break the tool-pair adjacency the collapse view established.
        let messages = if store.iter().any(is_alternation_sentinel) {
            without_alternation_sentinels(messages)
        } else {
            messages
        };
        // Legacy failure-placeholder projection (production defect
        // 2026-11-02): placeholders written before the producer was narrowed
        // embed the provider's free-form body, and contract 005 froze that
        // body into every later request — external data (033) the sanitize
        // pipeline never saw. The line itself STAYS (contract 099: the model
        // must know the previous attempt failed); only its body collapses to
        // the class catch-all. Gated on the store carrying one.
        let messages = if store.iter().any(|message| {
            message.role == "assistant"
                && message
                    .content
                    .as_deref()
                    .is_some_and(|text| projected_failure_placeholder(text).is_some())
        }) {
            without_legacy_failure_bodies(messages)
        } else {
            messages
        };
        ChatRequest {
            model: self.deps.provider().model().to_owned(),
            messages,
            tools: Some(self.tools_from_schema(schema_bytes)),
            // The session output ceiling override (`[provider.<name>]
            // max_output_tokens` — shadow-144). `None` keeps the field off
            // the wire (endpoint default); Anthropic resolves its required
            // field from the capability table instead.
            max_tokens: self.budget.max_output_tokens(),
            stream: true,
            skip_cache_write: self.deps.skip_cache_write(),
            // The conversation identity the provider adapters put into the
            // configured session header (REQ-SHADOW-050).
            session_id: self.deps.context().request_session_id_snapshot(),
        }
    }

    /// The serialized tool table, computed once per session through the
    /// [`PrefixLedger`] schema cache (contract 039). A toolset change
    /// produces different bytes and the context manager invalidates its cached
    /// entry.
    pub(super) fn schema_bytes(&self) -> Vec<u8> {
        self.prefix.schema_bytes(|| {
            let raw = self.deps.registry().schema_json();
            self.prefix.manager().tool_schema(&raw)
        })
    }

    /// Parses the cached schema bytes back into the tool table sent on the
    /// wire (byte-identical to `registry.schema()`), falling back to a fresh
    /// serialization if the cache is ever unparsable.
    fn tools_from_schema(&self, schema_bytes: &[u8]) -> Vec<serde_json::Value> {
        serde_json::from_slice(schema_bytes).unwrap_or_else(|_| self.deps.registry().schema())
    }

    /// The reload face's warm-up request (contract 228): the live system
    /// prompt and the FULL serialized tool table — the stable prefix real
    /// turns reuse (the Anthropic cache order is tools → system → messages)
    /// — closed by a synthetic trailing user message, which the 094 warm-up
    /// truncation requires (`messages` must end on a user turn). A
    /// system-only request would deterministically hit the provider's
    /// no-legal-prefix zero-dispatch arm and never reach the wire, and a
    /// tools-less one would warm a prefix no real turn shares.
    #[must_use]
    pub fn warm_up_request(&self) -> shadow_provider::ChatRequest {
        let mut messages = Vec::new();
        if let Some(prompt) = self.prefix.manager().system_prompt() {
            messages.push(shadow_provider::ChatMessage::text("system", prompt));
        }
        messages.push(shadow_provider::ChatMessage::text("user", "warm-up"));
        shadow_provider::ChatRequest {
            model: self.deps.provider().model().to_owned(),
            messages,
            tools: Some(self.tools_from_schema(&self.schema_bytes())),
            max_tokens: None,
            stream: false,
            skip_cache_write: false,
            session_id: self.deps.context().request_session_id_snapshot(),
        }
    }

    /// Fingerprints the wire prefix this turn's request extends, built from
    /// the same [`PrefixLedger`] prefix the request serializes (system
    /// prompt + current date + tool schema). The fingerprint and the wire
    /// prefix therefore share one implementation instead of two drifting
    /// copies (contract 039 / 005). Each section is hashed independently so a
    /// change can be attributed to its section: `system_prompt` covers only
    /// the prompt bytes (not the schema), and `conversation` covers the
    /// turn-boundary tail — history drift (resume / steer / compact /
    /// rewind rewrites) moves it, pure appends do not (contract 051; 190
    /// 批3b修订 stable tail).
    pub(super) fn prefix_fingerprint(&self, schema_bytes: &[u8]) -> PrefixFingerprint {
        let system_prompt = self
            .prefix
            .manager()
            .system_prompt()
            .map_or(0, |prompt| shadow_protocol::fnv1a(prompt.as_bytes()));
        PrefixFingerprint {
            system_prompt,
            tool_schema: shadow_protocol::fnv1a(schema_bytes),
            model: self.deps.provider().model().to_owned(),
            latches: self.prefix.manager().latches_hash(),
            conversation: self.compaction.conversation_node(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{interrupted_outcomes, is_transient_stream_error};
    use crate::toolkit::{ToolCallOutcome, ToolCallRequest, ToolOrchestrator, ToolRegistry};
    use shadow_protocol::ToolResultRef;
    use shadow_provider::ProviderError;
    use std::sync::Arc;

    #[test]
    fn test_truncated_tool_arguments_enters_the_stream_retry_face() {
        // A tool-argument payload cut by the wire is retryable: replaying the
        // byte-identical request can complete it. Its BadFrame sibling is the
        // model's own bad output, so a replay reproduces it.
        assert!(
            is_transient_stream_error(&ProviderError::TruncatedToolArguments {
                tool: "report_findings".to_owned(),
                finish_reason: "<absent>".to_owned(),
                detail: "expected `,` or `}`".to_owned(),
            }),
            "a cut tool-argument payload must reach the stream retry arm"
        );
        assert!(
            !is_transient_stream_error(&ProviderError::BadFrame(
                "tool `x` arguments are not valid JSON".to_owned()
            )),
            "a completed-but-malformed call must NOT be retried"
        );
    }

    #[test]
    fn test_missing_usage_enters_the_stream_retry_face() {
        // 2026-11-15 field report: a stream that ended without its required
        // usage frame killed a 38-round delegation whose reply was otherwise
        // complete. The wire stopped, not the model, so a replay can complete
        // the stream — this arm must stay wired. Its provider-side
        // `is_retryable` sibling is not enough: the stream loop consults THIS
        // predicate, and a deletion here would leave every core test green.
        assert!(
            is_transient_stream_error(&ProviderError::MissingUsage),
            "a dropped usage frame must reach the stream retry arm"
        );
    }

    #[test]
    fn test_interrupt_salvage_respects_aggregate_budget_197() {
        test_interrupt_salvage_respects_aggregate_budget();
    }

    #[test]
    fn test_interrupt_salvage_respects_aggregate_budget() {
        // Review fix TS-1 (contracts 006/197): the salvage vector the turn
        // assembles after an interrupt passes the SAME aggregate cap as the
        // regular backfill. 20 salvaged calls x 45K chars = 900K chars
        // unbudgeted (4.5x the 200K cap) before the fix; after it, the head
        // keeps its REAL result and the tail degrades — never mislabeled as
        // "interrupted", never past the cap.
        let orchestrator = ToolOrchestrator::new(
            Arc::new(ToolRegistry::new()),
            crate::toolkit::ResultLimits::default(),
        );
        let calls: Vec<ToolCallRequest> = (0..20)
            .map(|n| ToolCallRequest {
                call_id: format!("call-{n}"),
                tool_name: "read".to_owned(),
                arguments: serde_json::Value::Null,
                original_order: n,
            })
            .collect();
        let salvaged: Vec<ToolCallOutcome> = (0..20)
            .map(|n| ToolCallOutcome {
                notice: None,
                call_id: format!("call-{n}"),
                ok: true,
                reference: ToolResultRef::Inline("x".repeat(45_000)),
                budget_kind: "inline".to_owned(),
                result_chars: Some(45_000),
                refused_by_gate: false,
                duration: None,
                lua_report: None,
                ssh_warnings: Vec::new(),
            })
            .collect();
        let outcomes = interrupted_outcomes(&orchestrator, &calls, salvaged);
        assert_eq!(outcomes.len(), 20, "every announced call keeps its outcome");
        let kept = outcomes.iter().filter(|o| o.ok).count();
        assert_eq!(
            kept, 4,
            "4x45K = 180K fits the 200K cap; the 5th entry crosses it and degrades"
        );
        let total: usize = outcomes
            .iter()
            .filter_map(|o| match &o.reference {
                ToolResultRef::Inline(text) => Some(text.chars().count()),
                ToolResultRef::Spilled { .. } | ToolResultRef::Image { .. } => None,
            })
            .sum();
        assert!(
            total <= 200_000,
            "salvage injection stays inside the aggregate cap (measured {total})"
        );
        assert!(
            outcomes[4].budget_kind == "aggregate_degraded" && !outcomes[4].ok,
            "the tail degrades exactly like the regular path"
        );
        assert!(
            outcomes[0].ok && outcomes[0].result_chars == Some(45_000),
            "the head keeps its real (witnessed) result"
        );
        // Review fix V-2 (mixed shape): never-started calls keep their
        // honest "interrupted by user" label — the placeholder neither
        // consumes the cap nor degrades when the real results ahead of it
        // exhaust it (contract 197 pins that label for uncompleted calls).
        let calls: Vec<ToolCallRequest> = (0..20)
            .map(|n| ToolCallRequest {
                call_id: format!("mixed-{n}"),
                tool_name: "read".to_owned(),
                arguments: serde_json::Value::Null,
                original_order: n,
            })
            .collect();
        let salvaged: Vec<ToolCallOutcome> = (0..5)
            .map(|n| ToolCallOutcome {
                notice: None,
                call_id: format!("mixed-{n}"),
                ok: true,
                reference: ToolResultRef::Inline("x".repeat(45_000)),
                budget_kind: "inline".to_owned(),
                result_chars: Some(45_000),
                refused_by_gate: false,
                duration: None,
                lua_report: None,
                ssh_warnings: Vec::new(),
            })
            .collect();
        let outcomes = interrupted_outcomes(&orchestrator, &calls, salvaged);
        assert_eq!(outcomes.len(), 20, "every announced call keeps its outcome");
        // 4x45K fit the cap; the 5th real result degrades past it.
        assert!(outcomes[0].ok && outcomes[3].ok, "the head stays real");
        assert!(
            outcomes[4].budget_kind == "aggregate_degraded" && !outcomes[4].ok,
            "the cap still bites the real tail"
        );
        for outcome in &outcomes[5..] {
            assert!(
                !outcome.ok
                    && outcome.budget_kind == "inline"
                    && outcome
                        .reference
                        .as_inline()
                        .is_some_and(|t| t.contains("interrupted by user")),
                "uncompleted calls keep the 197 label, degraded kind was {}",
                outcome.budget_kind
            );
        }
    }
}
