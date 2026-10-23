//! The FIFO park discipline shared by operator-facing gates (contract 189
//! review fix, finding Q1; queue revision 2026-10-23).
//!
//! Every gate that parks a tool future on a human decision — the approval
//! dialog gate (`DialogApprovalGate`), the serve approval gate
//! (`ParkApprovalGate`) and the question dialog gate
//! (`ParkQuestionGate`) — needs the SAME timing discipline, previously
//! maintained as line-by-line isomorphic implementations. This module is
//! that discipline, once. Gates compose it and own only their payload type,
//! decline value and notification channel.
//!
//! ## Why a QUEUE, not a single slot
//!
//! The original shape was one slot, justified by "the orchestrator's serial
//! barrier means at most one ask can be parked at any instant". That premise
//! is false for the `task` tool, which is `is_concurrency_safe = true` and
//! deliberately runs its children in parallel segments (contract 188). Two
//! concurrent delegations each inherit the parent's approval gate
//! (`child_context_for` clones the same `Arc`), so two live children can ask
//! at the same instant — and under a single slot the second park REPLACED
//! the first and denied it, silently refusing a delegation the operator
//! never saw.
//!
//! Denying the newcomer is equally wrong: a parked ask must wait unbounded
//! (contract 153), and a model that receives `denied by approval` responds by
//! retrying or by routing around the gate, burning tokens against a decision
//! nobody made. The only correct semantic is FIFO: everyone who asks waits
//! their turn, the operator answers one at a time.
//!
//! ## Liveness is `sender.is_closed()`, not occupancy
//!
//! "A leftover park belongs to a dead future" was the single slot's
//! justification for replacing whatever it found. The real question — is the
//! asker still waiting? — has an exact answer: the parked entry holds the
//! sending half of a oneshot, and [`tokio::sync::oneshot::Sender::is_closed`]
//! is true exactly when the receiving half was dropped (the delegated future
//! died, the turn was torn down, the child was cancelled). So:
//!
//! - a DEAD entry (closed sender) is pruned silently — nobody is waiting on
//!   it, so it needs no outcome value at all;
//! - a LIVE entry (open sender) is honoured and keeps its place in line, even
//!   across a turn boundary.
//!
//! That distinction is what lets a detached child survive its parent turn: the
//! turn ending no longer implies the ask died.

use std::collections::VecDeque;

/// One parked ask: the resolution channel, its correlation id and payload.
pub struct Parked<P, O> {
    /// The park's correlation id (the `ToolCall` call_id for questions; the
    /// approval faces park with the empty id — they route by the dialog
    /// head, never by id).
    pub id: String,
    /// The parked payload, returned to the resolver.
    pub payload: P,
    sender: tokio::sync::oneshot::Sender<O>,
}

/// The FIFO park primitive: `P` is the parked payload (the approval dialog
/// data, the question payload), `O` the resolution outcome (the verdict, the
/// question outcome). The FRONT of the queue is the ask the operator is
/// currently being shown.
pub struct ParkSlot<P, O> {
    queue: std::sync::Mutex<VecDeque<Parked<P, O>>>,
}

/// The result of an id-matched resolve (the rpc / serve faces): the
/// operator-facing reason text is face-specific, so the gate maps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParkResolve {
    /// The id matched and the park was resolved.
    Matched,
    /// A park exists under a different id (an unknown or stale id must not
    /// disturb it). Carries the FRONT id — the ask the operator is looking
    /// at, which is the one an unknown id must not displace.
    Mismatch { parked: String },
    /// Nothing is parked.
    Empty,
}

impl<P, O> std::fmt::Debug for Parked<P, O> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The channel half has no meaningful debug face; the id is the
        // observable correlation truth.
        f.debug_struct("Parked")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl<P, O> Default for ParkSlot<P, O> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P, O> ParkSlot<P, O> {
    /// Creates an empty queue.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            queue: std::sync::Mutex::new(VecDeque::new()),
        }
    }

    /// Drops every entry whose asker is gone (dropped receiver). Dropping a
    /// CLOSED sender is unobservable to anyone — the one rule that makes
    /// pruning safe, and the reason a dead entry needs no outcome value.
    fn prune_dead(queue: &mut VecDeque<Parked<P, O>>) {
        queue.retain(|entry| !entry.sender.is_closed());
    }

    /// Appends a new ask under `id` at the BACK of the queue. The ask keeps
    /// its place until resolved or until its receiver is dropped — a live
    /// park is never displaced by a later one. Returns the resolution
    /// receiver; a dropped sender on await is the caller's decline value.
    pub fn park(&self, id: &str, payload: P) -> tokio::sync::oneshot::Receiver<O> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::prune_dead(&mut queue);
        queue.push_back(Parked {
            id: id.to_owned(),
            payload,
            sender: tx,
        });
        rx
    }

    /// Resolves the FRONT live ask, whatever its id (the dialog faces: the
    /// displayed ask is the single routing source). Returns the resolved
    /// ask's payload, or `None` when nothing live is parked — the caller
    /// then clears its dialog, because the queue and the display move
    /// together.
    pub fn resolve(&self, outcome: O) -> Option<P> {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::prune_dead(&mut queue);
        let parked = queue.pop_front()?;
        let _unused = parked.sender.send(outcome);
        Some(parked.payload)
    }

    /// Resolves the live ask carrying `id` (the rpc / serve faces): an
    /// unknown or stale id must not disturb a different in-flight ask.
    ///
    /// A matched id is resolved IN PLACE — it need not be at the front, so a
    /// transport client answering out of order (its own dialogue tagged with
    /// a call id) settles its own ask without stealing another's turn.
    pub fn resolve_id(&self, id: &str, outcome: O) -> ParkResolve {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::prune_dead(&mut queue);
        let Some(index) = queue.iter().position(|entry| entry.id == id) else {
            return match queue.front() {
                Some(head) => ParkResolve::Mismatch {
                    parked: head.id.clone(),
                },
                None => ParkResolve::Empty,
            };
        };
        let Some(parked) = queue.remove(index) else {
            return ParkResolve::Empty;
        };
        let _unused = parked.sender.send(outcome);
        ParkResolve::Matched
    }

    /// Id-matched resolve with the outcome BUILT from the parked payload
    /// under the same lock (the raw-answer faces): the build reads the
    /// parked ask's own payload — assembly and take are atomic, so a
    /// concurrent resolver cannot slip between them.
    pub fn resolve_id_with(&self, id: &str, build: impl FnOnce(&P) -> O) -> ParkResolve {
        // N-6 second half (batch 4c2, third-party review): the caller's
        // closure ran UNDER the slot lock — a build touching the same slot
        // (or any lock ordered before it) self-deadlocked. The entry is
        // taken out under the lock, the guard DROPPED, and only then does
        // the closure run and the outcome send.
        let taken = {
            let mut queue = self
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::prune_dead(&mut queue);
            match queue.iter().position(|entry| entry.id == id) {
                Some(index) => queue.remove(index),
                None => {
                    return match queue.front() {
                        Some(head) => ParkResolve::Mismatch {
                            parked: head.id.clone(),
                        },
                        None => ParkResolve::Empty,
                    };
                }
            }
        };
        let Some(parked) = taken else {
            return ParkResolve::Empty;
        };
        let outcome = build(&parked.payload);
        let _unused = parked.sender.send(outcome);
        ParkResolve::Matched
    }

    /// Drops every ask whose asker is gone, leaving live ones queued. This is
    /// the turn-boundary cleanup (contract 153): a new turn must not inherit
    /// a DEAD predecessor's park — but a live detached child's ask survives
    /// its parent turn by design (2026-10-23 queue revision).
    pub fn prune(&self) {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::prune_dead(&mut queue);
    }

    /// Whether no LIVE ask is parked (the dialog-slot synchronization
    /// checks). Dead entries do not count — a dropped future leaves no park
    /// behind.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::prune_dead(&mut queue);
        queue.is_empty()
    }

    /// The snapshot face (contract 231): the FRONT ask's correlation id and
    /// payload, if any, WITHOUT resolving it — the serve session-state
    /// summary reads this to describe the pending ask to a reconnecting
    /// client, and the dialog faces render from it. Requires `P: Clone`.
    #[must_use]
    pub fn pending(&self) -> Option<(String, P)>
    where
        P: Clone,
    {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::prune_dead(&mut queue);
        queue
            .front()
            .map(|entry| (entry.id.clone(), entry.payload.clone()))
    }

    /// How many LIVE asks are queued, the front included. `1` is the
    /// ordinary case (one ask on screen, nobody behind it); `>1` is what the
    /// approval pane surfaces as `1/N` so the operator knows answering will
    /// not end the queue (2026-10-23 queue revision).
    #[must_use]
    pub fn pending_count(&self) -> usize {
        let mut queue = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::prune_dead(&mut queue);
        queue.len()
    }
}

impl<P, O> std::fmt::Debug for ParkSlot<P, O> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The channel state has no meaningful debug face; the live depth is
        // the observable truth.
        let pending = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|entry| !entry.sender.is_closed())
            .count();
        f.debug_struct("ParkSlot")
            .field("pending", &pending)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::{ParkResolve, ParkSlot};

    #[tokio::test]
    async fn test_park_slot_resolve_roundtrip() {
        // Park under an id, resolve by the dialog face: the payload comes
        // back and the receiver observes the outcome.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let mut rx = slot.park("call-1", "payload");
        assert!(
            futures::FutureExt::now_or_never(&mut rx).is_none(),
            "the ask parks"
        );
        let payload = slot.resolve("answered");
        assert_eq!(payload, Some("payload"), "resolve returns the payload");
        assert_eq!(rx.await, Ok("answered"));
        assert!(slot.is_empty());
    }

    #[tokio::test]
    async fn test_park_slot_two_live_askers_queue_fifo() {
        // 2026-10-23 queue revision: two LIVE askers both wait. The first is
        // answered first, the second keeps its place — neither is displaced
        // or refused (a `denied by approval` here would teach the model to
        // retry or route around the gate).
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let mut first = slot.park("call-1", "first");
        let mut second = slot.park("call-2", "second");
        assert_eq!(slot.pending_count(), 2, "both live askers are queued");
        assert!(
            futures::FutureExt::now_or_never(&mut first).is_none(),
            "the first asker is still waiting"
        );
        assert!(
            futures::FutureExt::now_or_never(&mut second).is_none(),
            "the second asker is still waiting — it was not displaced"
        );
        assert_eq!(
            slot.pending().map(|(_id, payload)| payload),
            Some("first"),
            "the front is the ask the operator is shown first"
        );
        assert_eq!(slot.resolve("answered-first"), Some("first"));
        assert_eq!(first.await, Ok("answered-first"));
        assert_eq!(
            slot.pending().map(|(_id, payload)| payload),
            Some("second"),
            "the second ask is promoted to the front, not resolved"
        );
        assert_eq!(slot.resolve("answered-second"), Some("second"));
        assert_eq!(second.await, Ok("answered-second"));
        assert!(slot.is_empty());
    }

    #[tokio::test]
    async fn test_park_slot_park_survives_its_parent_turn() {
        // The liveness rule: `prune` (the turn-boundary cleanup) must keep a
        // LIVE ask — that is exactly the detached-child case, where the ask
        // outlives the turn that spawned it. Only a dropped receiver is
        // pruned.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let live = slot.park("detached", "payload");
        slot.prune();
        assert_eq!(slot.pending_count(), 1, "a live ask survives the boundary");
        assert_eq!(slot.resolve("answered"), Some("payload"));
        assert_eq!(live.await, Ok("answered"));
    }

    #[tokio::test]
    async fn test_park_slot_dead_asker_is_pruned_without_an_outcome() {
        // A park whose receiver was dropped (the delegated future died) is
        // dead weight: it must not hold the front, must not block a later
        // asker, and needs no outcome send at all.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let dead = slot.park("call-1", "dead");
        drop(dead);
        assert!(
            slot.is_empty(),
            "the dead park does not count as a live ask"
        );
        assert_eq!(slot.pending(), None);
        let live = slot.park("call-2", "live");
        assert_eq!(
            slot.pending().map(|(id, _payload)| id),
            Some("call-2".to_owned()),
            "the live asker is served, not the dead one"
        );
        assert_eq!(slot.resolve("answered"), Some("live"));
        assert_eq!(live.await, Ok("answered"));
    }

    #[tokio::test]
    async fn test_park_slot_resolve_id_settles_out_of_order() {
        // The transport faces answer by call id: a client that answers the
        // SECOND ask first settles its own ask and leaves the first one
        // parked — neither steals the other's decision.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let mut first = slot.park("call-1", "first");
        let second = slot.park("call-2", "second");
        assert_eq!(
            slot.resolve_id("call-2", "answered-second"),
            ParkResolve::Matched
        );
        assert_eq!(second.await, Ok("answered-second"));
        assert!(
            futures::FutureExt::now_or_never(&mut first).is_none(),
            "the untouched ask is still parked"
        );
        assert_eq!(
            slot.pending().map(|(id, _payload)| id),
            Some("call-1".to_owned())
        );
        assert_eq!(slot.resolve("answered-first"), Some("first"));
        assert_eq!(first.await, Ok("answered-first"));
    }

    #[test]
    fn test_park_slot_resolve_id_mismatch_leaves_park() {
        // An unknown or stale id must not disturb any in-flight park.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let _rx = slot.park("call-a", "payload");
        assert_eq!(
            slot.resolve_id("call-b", "answered"),
            ParkResolve::Mismatch {
                parked: "call-a".to_owned()
            }
        );
        assert_eq!(
            slot.resolve_id("call-c", "answered"),
            ParkResolve::Mismatch {
                parked: "call-a".to_owned()
            },
            "the mismatch resolve did not take the park"
        );
        assert!(!slot.is_empty());
        assert_eq!(slot.resolve_id("call-a", "answered"), ParkResolve::Matched);
        assert_eq!(
            slot.resolve_id("call-a", "answered"),
            ParkResolve::Empty,
            "the matched resolve emptied the queue"
        );
    }

    #[tokio::test]
    async fn test_resolve_id_with_runs_build_outside_the_lock() {
        // Batch 4c2 (third-party review N-6): the caller's closure ran
        // UNDER the slot lock — a build calling back into the slot
        // (`pending()` here) self-deadlocked. The entry is taken out
        // first: inside the build the queue reads empty, and the call
        // returns instead of hanging.
        let slot: ParkSlot<String, String> = ParkSlot::new();
        let _rx = slot.park("call-1", "payload".to_owned());
        let resolved = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    slot.resolve_id_with("call-1", |payload| {
                        assert_eq!(payload, "payload");
                        assert!(
                            slot.pending().is_none(),
                            "the entry is already taken when the build runs"
                        );
                        "resolved".to_owned()
                    })
                })
                .join()
                .expect("no deadlock: the build runs outside the slot lock")
        });
        assert_eq!(resolved, ParkResolve::Matched);
    }

    #[test]
    fn test_pending_count_counts_only_live_askers() {
        // The depth the approval pane surfaces: dead entries never inflate
        // it, or the operator would see a phantom queue behind the one ask
        // they are deciding.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let dead = slot.park("call-1", "dead");
        drop(dead);
        let _a = slot.park("call-2", "a");
        let _b = slot.park("call-3", "b");
        assert_eq!(slot.pending_count(), 2);
    }
}
