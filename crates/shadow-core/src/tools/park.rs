//! The single-slot park discipline shared by operator-facing gates
//! (contract 189 review fix, finding Q1).
//!
//! Every gate that parks a tool future on a human decision — the approval
//! dialog gate (`DialogApprovalGate`) and the question dialog gate
//! (`ParkQuestionGate`) — needs the SAME timing discipline, previously
//! maintained as two line-by-line isomorphic implementations:
//!
//! - one slot: the orchestrator's serial barrier means at most one live
//!   park at any instant;
//! - a stale occupant (a dropped future's never-resolved slot) is declined
//!   by the replacement — its receiver observes the send, a newer orphan
//!   observes a dropped sender and resolves to the same decline value;
//! - the park callback fires only AFTER the slot exists (the same critical
//!   section from the face's viewpoint);
//! - a dropped resolver (turn death, session teardown) resolves to the
//!   decline value: the ask is refused when nobody can answer it anymore.
//!
//! This module is that discipline, once. Gates compose it and own only
//! their payload type, decline value and notification channel.

/// The single-slot park primitive: `P` is the parked payload (the approval
/// text, the question payload), `O` the resolution outcome (the verdict, the
/// question outcome).
pub struct ParkSlot<P, O> {
    slot: std::sync::Mutex<Option<Parked<P, O>>>,
}

/// One parked ask: the resolution channel, its correlation id and payload.
pub struct Parked<P, O> {
    /// The park's correlation id (the `ToolCall` call_id for questions; the
    /// approval face parks with the empty id — it routes by the open dialog,
    /// never by id).
    pub id: String,
    /// The parked payload, returned to the resolver.
    pub payload: P,
    sender: tokio::sync::oneshot::Sender<O>,
}

/// The result of an id-matched resolve (the rpc / serve faces): the
/// operator-facing reason text is face-specific, so the gate maps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParkResolve {
    /// The id matched and the park was resolved.
    Matched,
    /// A park exists under a different id (an unknown or stale id must not
    /// disturb it).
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
    /// Creates an empty slot.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slot: std::sync::Mutex::new(None),
        }
    }

    /// Parks a new ask under `id`, replacing (and declining with
    /// `stale_outcome`) any stale occupant — the defensive replace
    /// discipline: the serial-barrier invariant means the slot is free, so a
    /// leftover park belongs to a dead future. Returns the resolution
    /// receiver; a dropped sender on await is the caller's decline value.
    pub fn park(
        &self,
        id: &str,
        payload: P,
        stale_outcome: O,
    ) -> tokio::sync::oneshot::Receiver<O> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(stale) = slot.replace(Parked {
            id: id.to_owned(),
            payload,
            sender: tx,
        }) {
            let _unused = stale.sender.send(stale_outcome);
        }
        rx
    }

    /// Resolves whatever is parked, whatever its id (the dialog faces: the
    /// open dialog is the single routing source). Returns the resolved
    /// park's payload, or `None` when nothing was parked.
    pub fn resolve(&self, outcome: O) -> Option<P> {
        let taken = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        taken.map(|parked| {
            let _unused = parked.sender.send(outcome);
            parked.payload
        })
    }

    /// Resolves the park only when its id matches (the rpc / serve faces):
    /// an unknown or stale id must not disturb a different in-flight park.
    pub fn resolve_id(&self, id: &str, outcome: O) -> ParkResolve {
        let mut slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match slot.as_ref() {
            Some(parked) if parked.id == id => {
                let parked = slot.take().expect("slot checked above");
                let _unused = parked.sender.send(outcome);
                ParkResolve::Matched
            }
            Some(parked) => ParkResolve::Mismatch {
                parked: parked.id.clone(),
            },
            None => ParkResolve::Empty,
        }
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
            let mut slot = self
                .slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match slot.as_ref() {
                Some(parked) if parked.id == id => slot.take(),
                Some(parked) => {
                    return ParkResolve::Mismatch {
                        parked: parked.id.clone(),
                    };
                }
                None => return ParkResolve::Empty,
            }
        };
        let Some(parked) = taken else {
            return ParkResolve::Empty;
        };
        let outcome = build(&parked.payload);
        let _unused = parked.sender.send(outcome);
        ParkResolve::Matched
    }

    /// Whether nothing is parked (the dialog-slot synchronization checks).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none()
    }

    /// The snapshot face (contract 231): the parked ask's correlation id
    /// and payload, if any, WITHOUT resolving it — the serve session-state
    /// summary reads this to describe a pending ask to a reconnecting
    /// client. Requires `P: Clone`.
    #[must_use]
    pub fn pending(&self) -> Option<(String, P)>
    where
        P: Clone,
    {
        let slot = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        slot.as_ref()
            .map(|parked| (parked.id.clone(), parked.payload.clone()))
    }
}

impl<P, O> std::fmt::Debug for ParkSlot<P, O> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The channel state has no meaningful debug face; the parked-ness is
        // the observable truth.
        let parked = self
            .slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        f.debug_struct("ParkSlot")
            .field("parked", &parked)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::{ParkResolve, ParkSlot};

    fn decline() -> &'static str {
        "declined"
    }

    #[tokio::test]
    async fn test_park_slot_resolve_roundtrip() {
        // Park under an id, resolve by the dialog face: the payload comes
        // back and the receiver observes the outcome.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let mut rx = slot.park("call-1", "payload", decline());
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
    async fn test_park_slot_stale_replace_declines() {
        // A second park declines the stale occupant with the decline value
        // and proceeds; the stale receiver observes the decline, the live
        // one resolves normally.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let stale_rx = slot.park("call-1", "stale", decline());
        let live_rx = slot.park("call-2", "live", decline());
        assert_eq!(stale_rx.await, Ok("declined"), "the stale park declines");
        assert_eq!(slot.resolve_id("call-2", "answered"), ParkResolve::Matched);
        assert_eq!(live_rx.await, Ok("answered"));
    }

    #[tokio::test]
    async fn test_park_slot_dropped_resolver_declines() {
        // The resolver side goes away (turn death): the awaiter's own
        // `rx.await.unwrap_or(decline)` arm is the decline path (exercised
        // by the gate tests). From the SLOT's side a dropped receiver is
        // merely a dead channel: a late resolve still TAKES the park (the
        // send lands nowhere) and empties the slot — no ghost park survives
        // to swallow a later id-matched resolve.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let rx = slot.park("call-1", "payload", decline());
        drop(rx);
        assert_eq!(
            slot.resolve("late"),
            Some("payload"),
            "a late resolve still takes the dead park"
        );
        assert!(slot.is_empty());
        assert_eq!(
            slot.resolve_id("call-1", "late"),
            super::ParkResolve::Empty,
            "no ghost park survives the dead receiver"
        );
    }

    #[test]
    fn test_park_slot_resolve_id_mismatch_leaves_park() {
        // An unknown or stale id must not disturb the in-flight park.
        let slot: ParkSlot<&'static str, &'static str> = ParkSlot::new();
        let _rx = slot.park("call-a", "payload", decline());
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
            "the matched resolve emptied the slot"
        );
    }
    #[tokio::test]
    async fn test_resolve_id_with_runs_build_outside_the_lock() {
        // Batch 4c2 (third-party review N-6): the caller's closure ran
        // UNDER the slot lock — a build calling back into the slot
        // (`pending()` here) self-deadlocked. The entry is taken out
        // first: inside the build the slot reads empty, and the call
        // returns instead of hanging.
        let slot: ParkSlot<String, String> = ParkSlot::new();
        slot.park("call-1", "payload".to_owned(), "stale".to_owned());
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
}
