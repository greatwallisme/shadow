//! The serve-hosted parked approval gate (contract 231): the transport
//! operator decides an ask through WS frames instead of an in-process
//! dialog, so the gate parks on a slot the session loop resolves — the
//! same [`super::park::ParkSlot`] discipline `DialogApprovalGate` (the
//! TUI) and [`super::ParkQuestionGate`] compose, with one hard difference:
//! every fallback arm resolves `Deny` (the contract-153 red line — a
//! cancelled turn, a stale ask or a vanished resolver must never silently
//! allow).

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
/// approval face routes by the open ask (the single-flight invariant means
/// at most one), never by id (the same shape the TUI gate parks with).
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

    /// Resolves whatever is parked with the operator's decision. Returns
    /// the resolved ask's payload, or `None` when nothing is parked — the
    /// caller (the session loop) turns that into the approval error frame
    /// instead of disturbing a concurrent ask.
    pub fn resolve(&self, decision: Approval) -> Option<ParkedApproval> {
        self.slot.resolve(decision)
    }

    /// The fallback arm (contract 231): a cancelled turn or a dead last
    /// connection resolves the pending ask as [`Approval::Deny`] — never a
    /// silent allow, never a wedge. No-op when nothing is parked.
    pub fn deny_pending(&self) {
        let _resolved = self.slot.resolve(Approval::Deny);
    }

    /// The session-state snapshot face: the parked ask, if any, WITHOUT
    /// resolving it (the reconnect re-render reads this).
    #[must_use]
    pub fn pending(&self) -> Option<ParkedApproval> {
        self.slot.pending().map(|(_id, ask)| ask)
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
            // ParkSlot owns the stale-replace and dropped-resolver
            // discipline, declining with `Deny` on both (the 153 red line:
            // a dead ask never allows).
            let rx = self.slot.park(
                "",
                ParkedApproval {
                    permission_kind: permission_kind.to_owned(),
                    tool: tool.to_owned(),
                    text: text.to_owned(),
                },
                Approval::Deny,
            );
            rx.await.unwrap_or(Approval::Deny)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use crate::tools::{Approval, ApprovalGate as _, ParkApprovalGate};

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
    async fn test_park_approval_gate_stale_replace_denies() {
        // A second park declines the stale occupant with Deny (the
        // ParkSlot discipline composed with the gate's decline value) and
        // proceeds; the operator's resolve answers the live ask.
        let gate = Arc::new(ParkApprovalGate::new());
        let stale = park(&gate);
        settle_parked().await;
        let live = park(&gate);
        assert_eq!(
            stale.await.expect("the stale park task joins"),
            Approval::Deny,
            "the stale ask denies"
        );
        settle_parked().await;
        gate.resolve(Approval::Allow);
        assert_eq!(
            live.await.expect("the live park task joins"),
            Approval::Allow
        );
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
