//! Event projection / submission face of [`AgentLoop`] (contracts 149 / 155 /
//! 176 / 181 / 184 F3 / 187 F7).
//!
//! Split from the loop file by the C1 decomposition: this face owns the single
//! emission anchor (`emit_event`), the live-bus projection, the fan-in
//! publishers (`publish_ctx_snapshot` / `anchored_used_tokens`), the inject /
//! submit entries and the caller-side envelope constructor. Every production
//! event append passes through here; the turn and compaction faces are
//! consumers, not emitters.

use std::sync::Arc;

use shadow_protocol::{Event, EventKind, UserImagePart};
use shadow_provider::{ChatMessage, ContentPart};

use super::{AgentLoop, HookVerdict, LoopError, next_seq};

/// Which streamed block class an open delta run belongs to; text runs carry
/// the latest fragment index the continuation rule compares against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeltaClass {
    Reasoning,
    Text { tail: u32 },
}

/// The open delta run at the tail of the retained list (2026-10-21 memory
/// fix): the folded block's seq and class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OpenDelta {
    seq: u64,
    class: DeltaClass,
}

impl OpenDelta {
    /// The run a freshly pushed event opens: a delta opens one, anything
    /// else closes whatever was open.
    fn opened_by(event: &Event) -> Option<Self> {
        let class = match &event.kind {
            EventKind::ReasoningDelta { .. } => DeltaClass::Reasoning,
            EventKind::TextDelta { index, .. } => DeltaClass::Text { tail: *index },
            _ => return None,
        };
        Some(Self {
            seq: event.seq,
            class,
        })
    }
}

/// A synchronous observer of every event the emission anchor produces
/// (2026-10-21 memory fix): fragment-granular for streamed deltas, called in
/// emission order before the retained list absorbs the event.
#[derive(Clone)]
pub(crate) struct EventTap(Arc<dyn Fn(&Event) + Send + Sync>);

impl EventTap {
    /// Wraps an observer closure.
    pub(crate) fn new(observer: impl Fn(&Event) + Send + Sync + 'static) -> Self {
        Self(Arc::new(observer))
    }

    fn observe(&self, event: &Event) {
        (self.0)(event);
    }
}

impl std::fmt::Debug for EventTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EventTap")
    }
}

/// Whether `event` is a subagent's streamed text or reasoning — in either
/// form (a live fragment, or a folded block a harvest re-offers): the face
/// the parent never retains (2026-10-21 memory fix).
pub(crate) fn is_child_fragment(event: &Event) -> bool {
    event.origin.is_some()
        && matches!(
            event.kind,
            EventKind::TextDelta { .. }
                | EventKind::ReasoningDelta { .. }
                | EventKind::AssistantText { .. }
                | EventKind::ReasoningText { .. }
        )
}

/// Appends one streamed fragment to a folded delta block.
fn append_fragment(kind: &mut EventKind, fragment: &str) {
    if let EventKind::ReasoningDelta { text } | EventKind::TextDelta { text, .. } = kind {
        text.push_str(fragment);
    }
}

/// The loop's emission pipeline: every surface that records a turn's events
/// — the retained failure view, the producer mirror, the open-delta run, the
/// tap, the live bus, the control-plane queue and the live-forward ledger —
/// owned as ONE field whose state is private.
///
/// The fields used to sit flat on [`AgentLoop`], so any sibling `impl`
/// block could reach a bare field and break invariants that only hold
/// together: the mirror must absorb an event at the same position and in the
/// same order as the retained list, the open-delta run must describe the tail
/// both of them share, and the tap must observe the fragment BEFORE the fold
/// absorbs it. Collecting them leaves ONE writer ([`Self::emit`]), ONE turn
/// reset ([`Self::re_baseline`]) and ONE control-plane drain
/// ([`Self::drain_pending`]); the remaining methods are the read faces the
/// loop's frozen public API delegates to.
#[derive(Debug)]
pub(super) struct EventPlane {
    /// The events of the most recent FAILED turn, retained after a terminal
    /// error so callers can inspect the error event it produced.
    last_events: Vec<Event>,
    /// The producer-side mirror of the RUNNING turn's events (contract 213
    /// revision): written at the emit anchor, readable through a shared
    /// handle while the turn future holds `&mut self`. The broadcast bus
    /// loses events to a slow consumer (`Lagged`); this mirror never does,
    /// so the presentation layer's persistence can re-baseline from it after
    /// a lag instead of freezing until turn end.
    mirror: Arc<std::sync::RwLock<Vec<Event>>>,
    /// The open delta run at the tail of the retained list (2026-10-21
    /// memory fix): the folded block's seq plus the latest text fragment
    /// index. See [`Self::emit`].
    open_delta: Option<OpenDelta>,
    /// The emission tap (2026-10-21 memory fix): observes every event the
    /// anchor emits, fragment-granular, synchronously and in order. The
    /// subagent runtime installs one on each child loop to stream the
    /// child's records to the parent exactly once — replacing the 100ms
    /// mirror-scan relay, which re-offered a folded block on every tick.
    tap: Option<EventTap>,
    /// Control-plane events (steer instructions) emitted outside a turn and
    /// drained into the next turn's stream, so they are persisted and
    /// resumed (contract 044).
    pending: Vec<Event>,
    /// The live-forward dedup ledger (review fix 187-F7 / 188-F6): the
    /// record-identity fingerprint of every child record already delivered
    /// through this turn, insert-on-match. Cleared at each turn start —
    /// spawns never outlive the turn that spawned them, so by the time a new
    /// turn begins every delivery face for the previous turn's spawns has
    /// run and the keys are dead weight.
    live_forwarded: std::collections::HashSet<u64>,
    /// Live event bus (contract 149): every event a turn produces is
    /// broadcast here at the same instant it enters the turn's Vec, so
    /// presentation layers (interactive TUI) render deltas while the turn is
    /// still running instead of replaying `last_events` after completion.
    /// `send` failures (no subscriber / lagged receivers) are non-fatal by
    /// design — the Vec remains the single source of truth for persistence
    /// and post-turn consumers.
    bus: tokio::sync::broadcast::Sender<Event>,
}

impl EventPlane {
    /// The bus ring size (contract 149): the capacity every consumer's
    /// `Lagged` resync is measured against.
    const BUS_CAPACITY: usize = 256;

    /// A fresh pipeline for a new loop.
    pub(super) fn new() -> Self {
        Self {
            last_events: Vec::new(),
            mirror: Arc::new(std::sync::RwLock::new(Vec::new())),
            open_delta: None,
            tap: None,
            pending: Vec::new(),
            live_forwarded: std::collections::HashSet::new(),
            bus: tokio::sync::broadcast::channel(Self::BUS_CAPACITY).0,
        }
    }

    /// THE emission point (contract 149): appends `event` to the turn's Vec
    /// and broadcasts it on the live bus in the same motion — the single
    /// site every production event append goes through, so the tap, the
    /// retained list, the open-delta bookkeeping and the mirror observe ONE
    /// event in ONE order. The Vec stays the single source of truth for
    /// persistence and post-turn consumers; the broadcast is best-effort —
    /// a missing subscriber or a lagged receiver is not an error, and the
    /// send failure is intentionally discarded.
    ///
    /// Delta folding (2026-10-21 memory fix): a streamed fragment that
    /// continues the open block at the tail of the retained list is
    /// appended INTO that block (retained list and mirror alike) instead of
    /// becoming a new event, so retained memory scales with blocks, not
    /// tokens. The live bus still receives the raw fragment, stamped with
    /// the block's seq — every consumer's `seq <= cursor` dedup treats the
    /// fragments of one block as one positional event. Continuation mirrors
    /// `shadow_protocol::consolidate_deltas` exactly (same turn id, same
    /// class, text index repeating or following the tail), so the
    /// persistence projection of a folded list is byte-identical to the
    /// projection of the unfolded one.
    pub(super) fn emit(&mut self, events: &mut Vec<Event>, mut event: Event) {
        // REQ-SHADOW-047: the process-global event heartbeat — the
        // diagnostics detector's "hot AND stagnant" spin rule reads its
        // delta. One relaxed fetch-add in the single anchor covers every
        // mode with zero per-mode wiring.
        shadow_debug::bump_event_heartbeat();
        if let Some(tap) = self.tap.as_ref() {
            tap.observe(&event);
        }
        if let Some(open) = self.fold_target(events, &event) {
            event.seq = open.seq;
            self.fold_into_open_block(events, &event, open);
            let _unused = self.bus.send(event);
            return;
        }
        self.open_delta = OpenDelta::opened_by(&event);
        // The live-bus face renders the image SUMMARY (contract 181
        // revision: base64 never reaches the subscribers — TUI timeline, SDK
        // stream, serve WS — the session JSONL is the single on-disk image
        // face and keeps the verbatim payload through the Vec push below).
        let bus_event = Self::project_image_reference_for_bus(event.clone());
        let _unused = self.bus.send(bus_event);
        // The producer-side mirror (contract 213 revision): every emitted
        // event lands here no matter which consumer is listening — the bus
        // drops to a slow consumer, the mirror does not.
        let mirror_event = event.clone();
        events.push(event);
        self.record_mirror(mirror_event);
    }

    /// Starts a fresh turn (contract 213 revision; 2026-09-25 review revision
    /// AG-2b): the mirror drops the previous turn so it reflects exactly THIS
    /// one, the open-delta run that described the previous tail closes, and
    /// the live-forward ledger clears — its keys belong to spawns that cannot
    /// outlive the turn that made them, and insert-on-match plus this reset
    /// keeps the set bounded without remove-on-match's third-face
    /// re-delivery hole.
    pub(super) fn re_baseline(&mut self) {
        if let Ok(mut mirror) = self.mirror.write() {
            mirror.clear();
        }
        self.open_delta = None;
        self.live_forwarded.clear();
    }

    /// Drains the control-plane events (steer instructions) queued outside a
    /// turn, so the turn head emits them into its own stream and they
    /// persist and resume (contract 044).
    pub(super) fn drain_pending(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.pending)
    }

    /// Queues one control-plane event for the next turn's head (contract
    /// 044).
    pub(super) fn queue_pending(&mut self, event: Event) {
        self.pending.push(event);
    }

    /// Installs the emission tap (2026-10-21 memory fix): the subagent
    /// runtime attaches one per child loop so the child's records reach the
    /// parent exactly once, in emission order.
    pub(super) fn install_tap(&mut self, tap: EventTap) {
        self.tap = Some(tap);
    }

    /// Whether a child record is a streamed fragment — the face this plane
    /// delivers live-only, never into the parent's retained list.
    pub(super) fn is_fragment(event: &Event) -> bool {
        is_child_fragment(event)
    }

    /// Places one child's streamed fragment on the live bus alone
    /// (2026-10-21 memory fix): stamped with the parent's current tail seq,
    /// so no consumer cursor moves. The parent retained list, the mirror and
    /// the identity ledger never hold it — the child's own records are its
    /// transcript, written to the run log on the producer side.
    pub(super) fn forward_fragment(&self, mut event: Event, tail_seq: u64) {
        event.seq = tail_seq;
        let _unused = self.bus.send(event);
    }

    /// The drain-face dedup check (review fix 187-F7 / 188-F6; 2026-09-25
    /// revision AG-2b/AG-7): whether the record was already live-forwarded
    /// during a tool segment. Insert-on-match, matching the live face: an
    /// absent key is claimed AND the record delivered, a present key skips
    /// the record — a forwarded record is never delivered twice, and records
    /// the live faces never carried are delivered exactly here.
    ///
    /// A child's streamed text or reasoning is ALWAYS treated as delivered
    /// (2026-10-21): the live face carried it and the producer-side run log
    /// holds it, so a drain re-offer must not land it in the parent list.
    pub(super) fn already_forwarded(&mut self, event: &Event) -> bool {
        if is_child_fragment(event) {
            return true;
        }
        match shadow_protocol::subagent_record_key(event) {
            Some(key) => !self.live_forwarded.insert(key),
            None => false,
        }
    }

    /// The shared handle to the running turn's producer-side event mirror
    /// (contract 213 revision). Take it BEFORE the turn future borrows
    /// `&mut self`; read it after a broadcast `Lagged` to re-baseline the
    /// presentation layer's persistence.
    pub(super) fn mirror_handle(&self) -> Arc<std::sync::RwLock<Vec<Event>>> {
        Arc::clone(&self.mirror)
    }

    /// Subscribes to the live event bus (contract 149).
    pub(super) fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Event> {
        self.bus.subscribe()
    }

    /// The most recent FAILED turn's events (contract 068).
    pub(super) fn last_events(&self) -> &[Event] {
        &self.last_events
    }

    /// Retains a failed turn's events as the error-path view (contract 068):
    /// a successful turn leaves the previous failure in place.
    pub(super) fn retain_failed_turn(&mut self, events: &[Event]) {
        self.last_events.clear();
        self.last_events.extend_from_slice(events);
    }

    /// Projects one event's image tool-result reference down to its summary
    /// line for the live-bus face (contract 181 revision). The persistence
    /// Vec keeps the verbatim payload; every live subscriber (TUI, SDK,
    /// serve WS) sees only `display_text`.
    fn project_image_reference_for_bus(mut event: Event) -> Event {
        if let EventKind::ToolResult {
            reference: reference @ shadow_protocol::ToolResultRef::Image { .. },
            ..
        } = &mut event.kind
        {
            let summary = reference.display_text();
            *reference = shadow_protocol::ToolResultRef::Inline(summary);
        }
        event
    }

    /// Writes one emitted event into the shared mirror. A poisoned lock
    /// means another writer panicked mid-turn; the mirror is a recovery
    /// aid, so a lost snapshot degrades to the pre-lag behavior instead of
    /// poisoning the turn.
    fn record_mirror(&self, event: Event) {
        if let Ok(mut mirror) = self.mirror.write() {
            mirror.push(event);
        }
    }

    /// The open block `event` continues, when it continues one. The state
    /// is only trusted while the retained list's tail still IS the block it
    /// recorded (same seq, same class): any other push in between — even
    /// one that bypassed the anchor — makes the fragment open a new block.
    fn fold_target(&self, events: &[Event], event: &Event) -> Option<OpenDelta> {
        let open = self.open_delta?;
        let tail = events.last()?;
        if tail.seq != open.seq || tail.turn_id != event.turn_id || tail.origin != event.origin {
            return None;
        }
        let continues = match (&tail.kind, &event.kind, open.class) {
            (
                EventKind::ReasoningDelta { .. },
                EventKind::ReasoningDelta { .. },
                DeltaClass::Reasoning,
            ) => true,
            (
                EventKind::TextDelta { .. },
                EventKind::TextDelta { index, .. },
                DeltaClass::Text { tail },
            ) => *index == tail || tail.checked_add(1) == Some(*index),
            _ => false,
        };
        continues.then_some(open)
    }

    /// Appends a continuing fragment into the open block of the retained
    /// list and the mirror, and advances the text tail index.
    fn fold_into_open_block(&mut self, events: &mut [Event], event: &Event, open: OpenDelta) {
        let fragment = match &event.kind {
            EventKind::ReasoningDelta { text } | EventKind::TextDelta { text, .. } => text.as_str(),
            _ => return,
        };
        if let Some(block) = events.last_mut() {
            append_fragment(&mut block.kind, fragment);
        }
        if let Ok(mut mirror) = self.mirror.write()
            && let Some(block) = mirror.last_mut()
            && block.seq == open.seq
        {
            append_fragment(&mut block.kind, fragment);
        }
        if let (DeltaClass::Text { .. }, EventKind::TextDelta { index, .. }) =
            (open.class, &event.kind)
        {
            self.open_delta = Some(OpenDelta {
                seq: open.seq,
                class: DeltaClass::Text { tail: *index },
            });
        }
    }
}

/// The loop's debug emission handle: the ONE shape every core surface uses
/// to report a debug row.
///
/// It holds the `shadow-debug` sink the host installed (a `NullSink` by
/// default), so a row lands wherever the host pointed the sink — the project's
/// `events.jsonl`, the `/ws/debug` broadcast, or nothing at all. Rows never
/// enter the session event stream: the session JSONL is the conversation's
/// record, not a debug scratchpad, and a debug row in it would be replayed
/// into every resume.
///
/// [`Self::emit_with`] is the lazy shape: the closure that formats the message
/// runs ONLY when the sink emits traces, so a `silent` session pays one
/// virtual call per site and no allocation.
#[derive(Clone, Debug)]
pub struct DebugEmitter {
    sink: shadow_debug::SinkHandle,
}

impl DebugEmitter {
    /// Wraps the installed sink.
    #[must_use]
    pub fn new(sink: shadow_debug::SinkHandle) -> Self {
        Self { sink }
    }

    /// Whether the sink emits debug rows.
    #[must_use]
    pub fn armed(&self) -> bool {
        self.sink.is_armed()
    }

    /// The underlying sink, for a caller that needs to pass it further down.
    #[must_use]
    pub fn sink(&self) -> &shadow_debug::SinkHandle {
        &self.sink
    }

    /// Emits one already-formatted row.
    pub fn emit(&self, channel: shadow_protocol::DebugChannel, message: impl Into<String>) {
        let message = message.into();
        shadow_debug::emit_if_armed(&*self.sink, || {
            shadow_debug::DebugEvent::new(channel, message)
        });
    }

    /// Emits one row whose message is built lazily — the shape every hot path
    /// uses (a `silent` session never runs `build`).
    pub fn emit_with(
        &self,
        channel: shadow_protocol::DebugChannel,
        build: impl FnOnce() -> String,
    ) {
        shadow_debug::emit_if_armed(&*self.sink, || {
            shadow_debug::DebugEvent::new(channel, build())
        });
    }
}

impl AgentLoop {
    /// Appends `event` to the turn's Vec and broadcasts it on the live bus in
    /// the same motion (contract 149): the single emission site every
    /// production event append goes through. The Vec stays the single source
    /// of truth for persistence and post-turn consumers; the broadcast is
    /// best-effort — a missing subscriber or a lagged receiver is not an
    /// error, and the send failure is intentionally discarded.
    ///
    /// Contract-163 dispatch anchor: after the unchanged push, the event is
    /// dispatched to the hook channel through [`Self::dispatch_hooks`]. The
    /// returned value is the awaited `pre_tool_use` verdict — deny or
    /// rewrite (163 review fix F3); every other caller discards it. The
    /// observability dispatch is spawned AFTER the push so a hook can never
    /// reorder the stream.
    ///
    /// Zero-overhead bypass (contract 163 禁止做, mechanized by the 163
    /// review fix F9): with no hook runner installed the anchor adds no
    /// `EventKind` clone, no face lookup and no dispatch await over the
    /// pre-hook 149 shape. The kind feeds the hook dispatch, so it is
    /// cloned ONLY when a runner is present.
    pub(super) async fn emit_event(
        &mut self,
        events: &mut Vec<Event>,
        event: Event,
    ) -> HookVerdict {
        if self.hooks_installed() {
            // The kind feeds the hook dispatch; borrow it before the move.
            // No re-entrancy exists: the record kinds dispatch itself may
            // append (`hook_failed`, `hook_context_injected`) map to NO
            // hook face, so the nested `dispatch_hooks` returns before any
            // runner call — the direct call below needs no boxing.
            let kind = event.kind.clone();
            let turn_id = event.turn_id.clone();
            self.emit_event_unhooked(events, event);
            return self.dispatch_hooks(events, &kind, &turn_id).await;
        }
        self.emit_event_unhooked(events, event);
        HookVerdict::None
    }

    /// The emission anchor's single push body (contract 224 review F-1;
    /// shape single-sourced 2026-09-30c — `emit_event` delegates here, so the
    /// bus/push/mirror ritual has ONE body): never dispatches hooks. With a
    /// runner installed the anchor clones the kind/turn-id BEFORE delegating
    /// and dispatches AFTER the push; without one this is the whole anchor, so
    /// the unconfigured path still skips the kind/turn-id clones (contract 163
    /// zero-overhead bypass). Every kind the tail-injection family carries is
    /// either face-less by the `hook_face_for` table, or — the 224
    /// `UserPrompt` steering line — must NOT re-arm the 163
    /// `user_prompt_submit` face, which `submit_prompt` alone arms through the
    /// pending channel taken at the turn head.
    ///
    /// The push itself lives in [`EventPlane::emit`]: the tap, the retained
    /// list, the delta fold and the mirror are ONE pipeline owned by one
    /// field, so no sibling `impl` block can reach half of it.
    pub(super) fn emit_event_unhooked(&mut self, events: &mut Vec<Event>, event: Event) {
        self.events.emit(events, event);
    }

    /// The shared handle to the running turn's producer-side event mirror
    /// (contract 213 revision). Take it BEFORE the turn future borrows
    /// `&mut self`; read it after a broadcast `Lagged` to re-baseline the
    /// presentation layer's persistence.
    #[must_use]
    pub fn events_mirror(&self) -> Arc<std::sync::RwLock<Vec<Event>>> {
        self.events.mirror_handle()
    }

    /// Live-forwards one child record through the emit anchor (review fix
    /// 187-F7 / 188-F6; 2026-09-25 review revision AG-2b/AG-7): the dedup key
    /// is the record-identity fingerprint
    /// ([`shadow_protocol::subagent_record_key`]) — attribution + timestamp +
    /// payload, byte-identical across ALL THREE delivery faces (the in-turn
    /// streaming relay, the per-turn harvest re-offer AND the end-of-task
    /// drain). The former key rode the bare ts: not unique (two distinct
    /// same-ts records swallowed each other) and the ledger's remove-on-match
    /// let the THIRD face re-deliver what the first two had already exchanged.
    /// The ledger is now insert-on-match — first delivery wins and every
    /// re-offer, on any face, is consumed.
    ///
    /// A child's streamed fragment (2026-10-21 memory fix) is LIVE-ONLY on
    /// this face: [`EventPlane::forward_fragment`] puts it on the bus alone.
    pub(super) async fn forward_live_event(
        &mut self,
        events: &mut Vec<Event>,
        event: Event,
    ) -> HookVerdict {
        let tail_seq = events.last().map_or(0, |tail| tail.seq);
        if EventPlane::is_fragment(&event) {
            self.events.forward_fragment(event, tail_seq);
            return HookVerdict::None;
        }
        if self.events.already_forwarded(&event) {
            return HookVerdict::None;
        }
        // The record was NOT forwarded yet: `already_forwarded` claimed its
        // key, so this is its one delivery.
        let mut event = event;
        event.seq = next_seq(events);
        self.emit_event(events, event).await
    }

    /// The drain-face dedup check (review fix 187-F7 / 188-F6; 2026-09-25
    /// revision AG-2b/AG-7): whether the record was already live-forwarded
    /// during a tool segment, claiming its key when it was not.
    pub(super) fn already_live_forwarded(&mut self, event: &Event) -> bool {
        self.events.already_forwarded(event)
    }

    /// Re-emits a caller-owned event batch through the emit anchor (contract
    /// 184 F3): the manual compaction faces (`agent.compact` RPC, the TUI
    /// `/compact`) receive the round's `Compaction` events from
    /// [`Self::compact_session`] and pass them here so the `post_compact`
    /// hook face fires exactly as it does on the automatic rounds. Returns
    /// the events back — with hook-produced additions appended — so the
    /// caller's response keeps its wire shape. Live events only: persisting
    /// the caller's batch stays the caller's decision (contract 065).
    pub async fn emit_events_through_anchor(&mut self, events: &mut Vec<Event>, batch: Vec<Event>) {
        for event in batch {
            self.emit_event(events, event).await;
        }
    }

    /// Attempts to mutate a stored assistant message, enforcing the
    /// sent-message immutability boundary (contract 005 / 039).
    ///
    /// # Errors
    ///
    /// Returns [`ImmutabilityError::SentMessageImmutable`] when the message was
    /// already sent to the provider.
    pub fn try_mutate_message(
        &mut self,
        index: usize,
        content: String,
    ) -> Result<(), crate::context::ImmutabilityError> {
        let outcome = self.prefix.messages_mut().try_mutate(index, content);
        if outcome.is_ok() {
            self.publish_ctx_snapshot();
        }
        outcome
    }

    /// The events of the most recent turn. After a terminal error
    /// (provider / timeout / exhaustion) the error event a failed turn
    /// produced is retained here so callers can record or audit it.
    #[must_use]
    pub fn last_events(&self) -> &[Event] {
        self.events.last_events()
    }

    /// Injects a user message into the conversation.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty or whitespace-only payloads.
    pub fn inject(&mut self, message: &str) -> Result<(), LoopError> {
        if message.trim().is_empty() {
            return Err(LoopError::InvalidInject("message is empty".to_owned()));
        }
        self.prefix
            .messages_mut()
            .push(ChatMessage::text("user", message));
        self.publish_ctx_snapshot();
        Ok(())
    }

    /// Injects a `!` direct-exec replay (contract 141) into the live message
    /// store — the live-path mirror of `reconstruct_messages`' `BashExec`
    /// arm, so a resumed session replays byte-identically. NOT prompt
    /// submission: the text backfills context for an event that is already
    /// persisted, so the single-prompt-entry invariant (contract 076) is
    /// untouched — no `UserPrompt` event is produced and no store append
    /// happens here.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty or whitespace-only payloads.
    pub fn inject_replay(&mut self, replay: &str) -> Result<(), LoopError> {
        self.inject(replay)
    }

    /// Injects a recalled-memory reminder body (contract 160 revision) as a
    /// tail user message — the same replay category as
    /// [`Self::inject_replay`]: harness-generated content whose persisted
    /// `MemoryRecallInjected` event is the persistence source, never a
    /// prompt submission.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty or whitespace-only payloads.
    pub fn inject_memory_recall(&mut self, body: &str) -> Result<(), LoopError> {
        self.inject(body)
    }

    /// Recomputes and publishes the ctx snapshot from the current store.
    /// Called after every message-store structural change (appends, freezes,
    /// prunes, compaction replacements) so the pair never goes stale.
    ///
    /// Contract 181 revision (usage-anchored metering, the CC `tokens.ts`
    /// / codex `history.rs` / pi `compaction.ts` shared architecture): the
    /// SENT prefix meters at the provider's OWN usage report — the API
    /// prices images as vision tokens and the report is the ground truth —
    /// and only the UNSENT tail (this turn's live prompt, tool rounds not
    /// yet built into a request) falls back to the local estimate. The
    /// anchor updates with every usage chunk; a session without one (first
    /// turn before any request) estimates the whole store. Anchoring is
    /// what killed the 12x drift: a 436K-char image base64 estimated
    /// ~109K tokens against ~2179 actually charged (the reported bug).
    pub(super) fn publish_ctx_snapshot(&self) {
        let window = self.prefix.manager().budget().effective_window;
        // The collapse projection counts into the estimate (contract 200):
        // staged spans meter at their marker cost on the projected view.
        let used = self.projected_used_tokens();
        self.budget.publish_ctx(used, window);
    }

    /// Publishes the steady-state hit rate onto the atomic snapshot handle
    /// (2026-09-10 revision of contract 176): the diagnostics accumulator
    /// stays the single computation source, this is only its publication
    /// channel — the same discipline as `publish_ctx_snapshot` for the ctx
    /// estimate. Runs after every `cache_diagnostics.record` so the ticker
    /// sees the new rate within one 100ms tick of the usage chunk arriving.
    pub(super) fn publish_hit_rate_snapshot(&self) {
        self.budget.publish_hit_rate();
    }

    /// The projected-view usage total (contract 200 revision): THE single
    /// source for both the ctx% display and the auto-compaction trigger —
    /// two meterings for one number is the old dual-track drift. With a
    /// usage anchor the provider already priced the PROJECTED request face
    /// (`build_request` swaps staged spans for markers before sending), so
    /// the anchored total stands as-is; without one the total is a
    /// raw-store estimate that still prices span bodies, and the staged
    /// savings come off exactly once.
    pub(super) fn projected_used_tokens(&self) -> u64 {
        if self.compaction.usage_anchor().is_some() {
            // Contract 200 批3b修订 (third-party review C-14): the anchor
            // prices the staged face AS THE REQUEST SAW IT — a stage that
            // landed after that report is shed here exactly once (the
            // savings accrued since the pricing snapshot), so the stage
            // does not push the next trigger point up. Symmetric with the
            // no-anchor arm, which subtracts the full savings off the raw
            // estimate.
            self.anchored_used_tokens().saturating_sub(
                self.collapse_savings()
                    .saturating_sub(self.compaction.anchor_savings_baseline()),
            )
        } else {
            self.anchored_used_tokens()
                .saturating_sub(self.collapse_savings())
        }
    }

    /// The usage-anchored ctx total: the provider's own report for the
    /// covered prefix plus the local estimate of everything AFTER it, or the
    /// full local estimate when no anchor exists. The RAW metering face —
    /// [`Self::projected_used_tokens`] is what both the display and the
    /// trigger read (contract 181 + 200 revision).
    pub(super) fn anchored_used_tokens(&self) -> u64 {
        match self.compaction.usage_anchor() {
            Some((hit, miss, completion, covered_len)) => {
                // The provider priced everything UP TO its report (the
                // covered prefix, images included); everything AFTER it —
                // sent or not: post-report tool rounds, compaction restore
                // messages, the live prompt — estimates locally on top.
                let store = self.prefix.conversation();
                let start = covered_len.min(store.len());
                hit + miss
                    + completion
                    + crate::compaction::estimate_tokens_messages(&store[start..])
            }
            None => crate::compaction::estimate_tokens_messages(self.prefix.conversation()),
        }
    }

    /// Builds a caller-side parent-attributed [`Event`] envelope for a kind
    /// the agent loop itself produced — the single constructor for the
    /// post-turn / boundary / exit faces that assemble events outside
    /// `run_turn` (review fix 187-F14). The `turn_id` comes from the loop's
    /// own counter via [`Self::last_turn_id`], never from the tail of an
    /// event vec or a session file: those tails can hold child-attributed
    /// records whose `turn_id` is a `subagent_id`, so envelope attribution
    /// must not ride them. `origin` is `None` by construction — this is a
    /// parent-produced record, the same face as the 2253 boundary drain.
    ///
    /// `seq` is positional carry-along only (the envelope's in-memory face);
    /// the session store renumbers at the write boundary.
    #[must_use]
    pub fn parent_envelope(&self, seq: u64, kind: EventKind) -> Event {
        Event {
            seq,
            // 2026-09-25 review revision AG-9: stamps from the loop's OWN
            // injected clock, not a fresh `session_clock()` — the doc
            // promise "same clock as the loop's own events" only holds when
            // both ride `self.deps.clock()`, and an injected fixed clock would
            // otherwise see envelope timestamps jump to wall-clock time
            // (breaking same-turn ts monotonicity for run-log ordering,
            // attribution and deterministic replay assertions).
            ts: self.deps.now(),
            turn_id: self.last_turn_id(),
            kind,
            origin: None,
        }
    }

    /// Re-seeds the provider metering anchor from a resumed session's own
    /// usage reports (contract 181 revision).
    ///
    /// Without this the resumed loop prices the whole store with the LOCAL
    /// estimator, which under-reports: the recorded session `01a19636` read
    /// 942,952 locally against the provider's 995,510 — 52,558 tokens (5%)
    /// short. Every consumer of `projected_used_tokens` inherits that error
    /// (the ctx footer and the auto-compaction trigger both), so a resumed
    /// session would judge its headroom too generously at exactly the moment
    /// it cannot afford to.
    ///
    /// `covered_len` is the number of leading messages the report priced. A
    /// zero length covers nothing and is ignored rather than arming an anchor
    /// that prices an empty prefix.
    pub fn restore_usage_anchor(
        &mut self,
        hit: u64,
        miss: u64,
        completion: u64,
        covered_len: usize,
    ) {
        let covered_len = covered_len.min(self.prefix.conversation().len());
        if covered_len == 0 {
            return;
        }
        let savings = self.collapse_savings();
        self.compaction
            .set_usage_anchor((hit, miss, completion, covered_len), savings);
        self.publish_ctx_snapshot();
    }

    /// Restores stored conversation messages during session resume.
    ///
    /// Unlike [`Self::inject`], messages are inserted verbatim (role, content
    /// and optional tool parts), so a resumed session's wire prefix matches
    /// the original byte-for-byte and the continuation turn can hit the
    /// prompt cache (contract 036). The restored history is already-sent wire
    /// prefix, so it is frozen immediately: the 005 immutability boundary must
    /// hold after resume, or a resumed message could be mutated and break the
    /// stable prefix (contract 044).
    ///
    /// The restore is a conversation SWAP, not an append (178 revision
    /// 2026-09-23 review): the mid-session switch (192) and the rewind
    /// conversation arm (193) funnel a LIVE loop through here with the
    /// previous session's store, usage anchor, collapse spans and request
    /// memo still armed, so every conversation-derived surface drops with
    /// the replaced store — the same rule `clear_session` and the compaction
    /// rebuilds apply. On a fresh loop (boot resume, the memory/dream child
    /// loops) each drop is a no-op.
    pub fn restore_messages(&mut self, messages: Vec<ChatMessage>) {
        self.prefix.replace_store(messages);
        // Every conversation-derived surface drops with the replaced store
        // (contract 200 single finalization; 178 anchor rule) — the reset
        // arm of the shared tail; the loaded history owns its sent
        // discipline through `mark_sent` below.
        self.finish_store_replacement(false, true);
        self.prefix.messages_mut().mark_sent();
        self.publish_ctx_snapshot();
    }

    /// Builds the audit event recording that `text` entered the conversation,
    /// tagged with the upcoming turn id so it groups with the turn's events.
    /// `images` carries an upload's payloads verbatim (contract 181) — the
    /// ONLY persistence face for an uploaded image, replayed on resume.
    #[must_use]
    pub fn user_prompt_event(&self, text: &str, images: Vec<UserImagePart>) -> Event {
        self.user_prompt_event_with_display(text, String::new(), String::new(), images)
    }

    /// Builds a `UserPrompt` event with a separate operator-facing display
    /// text (what the operator actually typed, before harness-side expansion)
    /// and the IDE digest line the timeline renders under it
    /// (REQ-SHADOW-049-PILL). When either string is empty its field is skipped
    /// in serialization, so a plain prompt keeps the pre-existing byte shape.
    #[must_use]
    pub fn user_prompt_event_with_display(
        &self,
        text: &str,
        display_text: String,
        ide_summary: String,
        images: Vec<UserImagePart>,
    ) -> Event {
        Event {
            seq: 0,
            ts: self.deps.now(),
            turn_id: self.next_turn_id(),
            kind: EventKind::UserPrompt {
                text: text.to_owned(),
                display_text,
                ide_summary,
                images,
            },
            origin: None,
        }
    }

    /// The single prompt-submission entry (contract 076; REQ-SHADOW-054-EXPAND
    /// folded the three faces into one call): injects the message and returns
    /// the `UserPrompt` event that records it, tagged with the same turn id the
    /// next `run_turn` produces. A persisting caller (run / interactive) appends
    /// the returned event to its session store — the loop never touches
    /// persistence (core does not depend on rollout). `inject` keeps its raw
    /// semantics for non-persisting entries (rpc, subagent); this method is the
    /// type-level single entry for prompt submission, replacing the scattered
    /// inject+persist call-site convention.
    ///
    /// The four faces a submission can carry, all on this one call:
    ///
    /// * `text` — what the model receives (possibly an expansion product);
    /// * `display_text` — what the operator typed, rendered by the TUI instead
    ///   of the model text; empty degenerates to the plain form;
    /// * `ide_summary` — the one-line dim digest of the IDE selection this
    ///   submission carried (REQ-SHADOW-049-PILL), rendered under the operator's
    ///   words; empty for a submission with no IDE context, which keeps the
    ///   pre-existing serialized shape;
    /// * `images` — image parts forming ONE user message with the text (an
    ///   empty list is the text-only case).
    ///
    /// `expanded` arms the `user_prompt_expansion` hook face (contract 229).
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for empty or whitespace-only
    /// payloads with no images, and rejects images up front on a session whose
    /// provider is text-only. Every rejection happens BEFORE the message store
    /// is touched, so a refused submission never leaves a half-built user
    /// message behind.
    pub fn submit_prompt_parts(
        &mut self,
        text: &str,
        display_text: &str,
        ide_summary: &str,
        images: Vec<(String, String)>,
        expanded: bool,
    ) -> Result<Event, LoopError> {
        if images.is_empty() && text.trim().is_empty() {
            return Err(LoopError::InvalidInject("message is empty".to_owned()));
        }
        if !images.is_empty() && !self.tool_context().accepts_images() {
            return Err(LoopError::InvalidInject(
                "this model does not accept image inputs".to_owned(),
            ));
        }
        if images.is_empty() {
            self.inject(text)?;
        } else {
            let mut parts = vec![ContentPart::Text {
                text: text.to_owned(),
            }];
            parts.extend(images.iter().map(|(media_type, data)| {
                // Dimensions decode from the header when possible (contract 181
                // revision): the ctx estimator prices images at the vision
                // formula instead of the constant fallback.
                let (width, height) = crate::builtin::image::probe_dimensions(data);
                ContentPart::Image {
                    media_type: media_type.clone(),
                    data: data.clone(),
                    width,
                    height,
                }
            }));
            self.prefix
                .messages_mut()
                .push(ChatMessage::user_parts(parts));
            self.publish_ctx_snapshot();
        }
        // Contract 163 review fix F6: only a REAL submission arms the
        // `user_prompt_submit` hook face. `inject` / `inject_replay` / `steer`
        // push user-role messages without touching this field, so a bang-shell
        // replay or a steering instruction is never mistaken for the operator's
        // prompt. Taken (consumed) at the next turn's prompt face.
        self.hook_plane.hand_off_prompt(text);
        if expanded {
            self.hook_plane.arm_prompt_expansion();
        }
        let event_images = images
            .into_iter()
            .map(|(media_type, data_base64)| UserImagePart {
                media_type,
                data_base64,
            })
            .collect();
        Ok(self.user_prompt_event_with_display(
            text,
            display_text.to_owned(),
            ide_summary.to_owned(),
            event_images,
        ))
    }

    /// Submits a prompt that is the product of an expansion (contract 229,
    /// claude-code parity): a slash-command or MCP prompt expansion whose
    /// output IS this turn's operator input. Arms the
    /// `user_prompt_expansion` face beside the regular `user_prompt_submit`
    /// face — at the turn head the expansion face fires first, with the
    /// final (expanded) prompt as the message payload.
    ///
    /// `display_text` carries what the operator actually typed (e.g.
    /// `/commit fix the footer`) so the TUI can render the operator's
    /// line instead of the expanded body. Pass an empty string when the
    /// submitted text IS the operator's line (no expansion).
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] under the same conditions as
    /// [`Self::submit_prompt`].
    pub fn submit_prompt(&mut self, text: &str) -> Result<Event, LoopError> {
        self.submit_prompt_parts(text, "", "", Vec::new(), false)
    }

    /// Submits a prompt that is the product of an expansion (contract 229,
    /// claude-code parity): a slash-command or MCP prompt expansion whose
    /// output IS this turn's operator input. Arms the
    /// `user_prompt_expansion` face beside the regular `user_prompt_submit`
    /// face — at the turn head the expansion face fires first, with the
    /// final (expanded) prompt as the message payload.
    ///
    /// `display_text` carries what the operator actually typed (e.g.
    /// `/commit fix the footer`) so the TUI can render the operator's
    /// line instead of the expanded body. Pass an empty string when the
    /// submitted text IS the operator's line (no expansion).
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] under the same conditions as
    /// [`Self::submit_prompt`].
    pub fn submit_expanded_prompt(
        &mut self,
        text: &str,
        display_text: &str,
    ) -> Result<Event, LoopError> {
        self.submit_prompt_parts(text, display_text, "", Vec::new(), true)
    }

    /// Submits a prompt carrying image parts (contract 181) — the image
    /// upload entry (server/WebUI). The text and the images form ONE user
    /// message with a parts face; an empty image list degenerates to
    /// [`Self::submit_prompt`] exactly. A session whose provider does not
    /// accept images is rejected up front — no image ever enters history.
    ///
    /// # Errors
    ///
    /// Returns [`LoopError::InvalidInject`] for an empty text with no
    /// images, or when the provider is text-only.
    pub fn submit_prompt_with_images(
        &mut self,
        text: &str,
        images: Vec<(String, String)>,
    ) -> Result<Event, LoopError> {
        self.submit_prompt_parts(text, "", "", images, false)
    }
}
