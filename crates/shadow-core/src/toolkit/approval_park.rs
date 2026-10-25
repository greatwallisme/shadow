//! The serve-hosted parked approval gate (contract 231): the transport
//! operator decides an ask through WS frames instead of an in-process
//! dialog, so the gate parks on a slot the session loop resolves — the
//! same [`super::park::ParkSlot`] FIFO discipline `DialogApprovalGate` (the
//! TUI) and [`super::ParkQuestionGate`] compose, with one hard difference:
//! every fallback arm resolves `Deny` (the contract-153 red line — a
//! cancelled turn, a stale ask or a vanished resolver must never silently
//! allow).
//!
//! Queue revision (2026-10-23): concurrent delegations can ask at the same
//! instant (the `task` tool runs children in parallel and every child
//! inherits the parent's gate), so asks queue FIFO instead of displacing one
//! another. The front is the ask advertised to the client; resolving it
//! promotes the next.

use futures::future::BoxFuture;

use super::{Approval, ApprovalGate};

/// One parked approval ask: what the operator is deciding on. The
/// session-state summary frame carries the same payload, so a reconnect
/// re-renders the pending card without a new wire vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParkedApproval {
    /// The permission classification (`command` / `path` / ...) — the
    /// `permission_request` frame's `permission_kind` field.
    pub permission_kind: String,
    /// The tool asking (`bash`, `write`, ...).
    pub tool: String,
    /// The evaluated command / operation text the operator approves.
    pub text: String,
}

/// The serve face's approval gate (contract 231): parks the ask and waits
/// for the session loop's resolve. The parked id is empty on purpose — the
/// approval face routes by the queue FRONT (the ask on screen), never by id
/// (the same shape the TUI gate parks with).
pub struct ParkApprovalGate {
    slot: super::park::ParkSlot<ParkedApproval, Approval>,
}

impl std::fmt::Debug for ParkApprovalGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The slot reports the observable parked-ness.
        f.debug_struct("ParkApprovalGate")
            .field("slot", &self.slot)
            .finish_non_exhaustive()
    }
}

impl Default for ParkApprovalGate {
    fn default() -> Self {
        Self::new()
    }
}

impl ParkApprovalGate {
    /// Creates an empty gate.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slot: super::park::ParkSlot::new(),
        }
    }

    /// Resolves the FRONT ask with the operator's decision. Returns the
    /// resolved ask's payload, or `None` when nothing live is parked — the
    /// caller (the session loop) turns that into the approval error frame
    /// instead of disturbing a concurrent ask. The next ask, if any, becomes
    /// the front and is advertised by the next session-state frame.
    pub fn resolve(&self, decision: Approval) -> Option<ParkedApproval> {
        self.slot.resolve(decision)
    }

    /// The fallback arm (contract 231): a cancelled turn or a dead last
    /// connection resolves EVERY pending ask as [`Approval::Deny`] — never a
    /// silent allow, never a wedge. Queue revision (2026-10-23): this used to
    /// resolve one ask; with a queue, leaving the rest parked would strand a
    /// delegation on a turn that is already gone, so the whole queue is
    /// drained. No-op when nothing is parked.
    pub fn deny_pending(&self) {
        while self.slot.resolve(Approval::Deny).is_some() {}
    }

    /// The session-state snapshot face: the front ask, if any, WITHOUT
    /// resolving it (the reconnect re-render reads this).
    #[must_use]
    pub fn pending(&self) -> Option<ParkedApproval> {
        self.slot.pending().map(|(_id, ask)| ask)
    }

    /// How many live asks are queued (the front included). The session-state
    /// frame surfaces this so a client knows answering will not end the
    /// queue.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.slot.pending_count()
    }
}

impl ApprovalGate for ParkApprovalGate {
    fn approve<'a>(
        &'a self,
        permission_kind: &'a str,
        tool: &'a str,
        text: &'a str,
    ) -> BoxFuture<'a, Approval> {
        Box::pin(async move {
            // ParkSlot owns the queue and liveness discipline: the ask joins
            // the BACK of the queue and keeps its place until resolved or
            // until its receiver is dropped (which resolves `Deny` — the 153
            // red line: a dead ask never allows).
            let rx = self.slot.park(
                "",
                ParkedApproval {
                    permission_kind: permission_kind.to_owned(),
                    tool: tool.to_owned(),
                    text: text.to_owned(),
                },
            );
            rx.await.unwrap_or(Approval::Deny)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use crate::toolkit::{Approval, ApprovalGate as _, ParkApprovalGate};

    const PERMISSION_KIND: &str = "command";
    const TOOL: &str = "bash";
    const ASK_TEXT: &str = "rm -rf build/";

    /// Parks through the trait face (the exact call shape the tools make).
    fn park(gate: &Arc<ParkApprovalGate>) -> tokio::task::JoinHandle<Approval> {
        let gate = Arc::clone(gate);
        tokio::spawn(async move { gate.approve(PERMISSION_KIND, TOOL, ASK_TEXT).await })
    }

    async fn settle_parked() {
        // The park runs through a spawned task; one scheduler beat lands it
        // in the slot before the resolve-side assertions.
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    #[tokio::test]
    async fn test_park_approval_gate_allow_roundtrip() {
        let gate = Arc::new(ParkApprovalGate::new());
        let parked = park(&gate);
        settle_parked().await;
        assert!(!parked.is_finished(), "the ask parks until resolved");
        let snapshot = gate.pending().expect("the snapshot face reads the park");
        assert_eq!(snapshot.tool, TOOL);
        assert_eq!(snapshot.text, ASK_TEXT);
        assert_eq!(snapshot.permission_kind, PERMISSION_KIND);
        let resolved = gate.resolve(Approval::Allow);
        assert_eq!(resolved.map(|ask| ask.text), Some(ASK_TEXT.to_owned()));
        assert_eq!(parked.await.expect("the park task joins"), Approval::Allow);
        assert_eq!(gate.pending(), None, "the slot emptied");
    }

    #[tokio::test]
    async fn test_park_approval_gate_deny_pending_fallback() {
        // The fallback arm (cancel / dead last connection): the parked
        // future observes Deny and the slot empties — never a wedge, never
        // an allow. A second call is a harmless no-op.
        let gate = Arc::new(ParkApprovalGate::new());
        let parked = park(&gate);
        settle_parked().await;
        gate.deny_pending();
        assert_eq!(parked.await.expect("the park task joins"), Approval::Deny);
        assert_eq!(gate.pending(), None);
        gate.deny_pending();
    }

    #[tokio::test]
    async fn test_park_approval_gate_concurrent_asks_queue_and_both_resolve() {
        // Queue revision (2026-10-23): two live asks — the shape two
        // concurrent `task` children produce, since every child inherits the
        // parent's gate — must BOTH be answered. The old single-slot shape
        // denied the first one silently, which is the defect this replaces.
        let gate = Arc::new(ParkApprovalGate::new());
        let first = park(&gate);
        settle_parked().await;
        let second = park(&gate);
        settle_parked().await;
        assert_eq!(gate.pending_count(), 2, "both asks are queued");
        assert_eq!(
            gate.pending().map(|ask| ask.text),
            Some(ASK_TEXT.to_owned()),
            "the front ask is what the operator is shown"
        );
        assert!(
            !first.is_finished() && !second.is_finished(),
            "neither ask was displaced or refused"
        );
        assert!(gate.resolve(Approval::Allow).is_some());
        assert_eq!(
            first.await.expect("the first park task joins"),
            Approval::Allow
        );
        assert_eq!(
            gate.pending_count(),
            1,
            "answering the front promotes the next ask"
        );
        assert!(gate.resolve(Approval::Allow).is_some());
        assert_eq!(
            second.await.expect("the second park task joins"),
            Approval::Allow,
            "the second ask gets its own decision — it inherits nothing"
        );
        assert_eq!(gate.pending(), None);
    }

    #[tokio::test]
    async fn test_deny_pending_drains_the_whole_queue() {
        // The fallback arm must not leave a queued ask stranded on a turn
        // that is already gone: every pending ask denies, none is allowed.
        let gate = Arc::new(ParkApprovalGate::new());
        let first = park(&gate);
        settle_parked().await;
        let second = park(&gate);
        settle_parked().await;
        assert_eq!(gate.pending_count(), 2);
        gate.deny_pending();
        assert_eq!(first.await.expect("joins"), Approval::Deny);
        assert_eq!(second.await.expect("joins"), Approval::Deny);
        assert_eq!(gate.pending(), None, "the queue is fully drained");
    }

    #[tokio::test]
    async fn test_dead_asker_does_not_block_the_queue() {
        // A dropped receiver (a cancelled delegation) leaves no obstacle: its
        // entry is pruned and the next asker is served from the front.
        let gate = Arc::new(ParkApprovalGate::new());
        let dead = park(&gate);
        settle_parked().await;
        dead.abort();
        let _dead_joined = dead.await;
        let live = park(&gate);
        settle_parked().await;
        assert_eq!(gate.pending_count(), 1, "only the live ask counts");
        assert!(gate.resolve(Approval::Allow).is_some());
        assert_eq!(live.await.expect("joins"), Approval::Allow);
    }

    #[test]
    fn test_park_approval_gate_resolve_when_empty_is_none() {
        // An approval frame with nothing parked resolves nothing — the
        // session loop maps None to the approval error frame.
        let gate = ParkApprovalGate::new();
        assert_eq!(gate.resolve(Approval::Allow), None);
        assert_eq!(gate.pending(), None);
    }
}
