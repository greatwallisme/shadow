//! The host-side queued-prompt FIFO (contracts 223/224).
//!
//! Owned here — next to the [`crate::tools`] injection-source slot it feeds —
//! so every steering host (interactive TUI today, serve/rpc later) shares the
//! ONE queue type instead of re-deriving a second data source.

use std::collections::VecDeque;

/// The queued-prompt FIFO (contract 223): prompt lines submitted while a
/// turn runs. The single source for enqueue / drain / interrupt-restore —
/// AND the mid-turn injection (contract 224): the host hands the core loop
/// a clone of this handle, so both consumers read and write ONE queue and
/// no second data source can appear. Interior-shared (`Arc` + lock) because
/// the injection closure runs inside the core loop while the UI keeps its
/// own clone; a poisoned lock is recovered, never propagated (its interior
/// stays valid — same discipline as the session-id cell). The lines
/// themselves cross into the provider request by design — an injected line
/// rides it and persists as a `UserPrompt` event plus a prompt-history
/// record (contract 224/196; the pre-224 "nothing reaches the wire"
/// wording retired as false, review F-7).
#[derive(Debug, Default, Clone)]
pub struct QueuedPrompts {
    lines: std::sync::Arc<std::sync::Mutex<VecDeque<String>>>,
}

impl QueuedPrompts {
    /// The capacity cap: past it, enqueue refuses and the line stays in the
    /// editor (the operator sees the notice instead of a silent drop).
    pub const CAP: usize = 32;

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<String>> {
        match self.lines.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Enqueues one line at the tail; `false` when the cap is reached (the
    /// caller keeps the line in the editor and shows the notice).
    #[must_use]
    pub fn push(&self, line: String) -> bool {
        let mut lines = self.lock();
        if lines.len() >= Self::CAP {
            return false;
        }
        lines.push_back(line);
        true
    }

    /// Takes the head line (the FIFO drain order).
    #[must_use]
    pub fn pop_first(&self) -> Option<String> {
        self.lock().pop_front()
    }

    /// Joins every line with newlines for the interrupt restore (the CC
    /// cancel shape: nothing typed mid-turn is lost) and empties the queue.
    #[must_use]
    pub fn restore_joined(&self) -> Option<String> {
        let mut lines = self.lock();
        if lines.is_empty() {
            None
        } else {
            let joined = Vec::from(std::mem::take(&mut *lines)).join("\n");
            Some(joined)
        }
    }

    /// Takes the longest head run of lines `take` accepts and leaves the
    /// first refusal (with everything behind it) queued in FIFO order —
    /// the mid-turn injection stops at the first command line so the
    /// turn-end drain chain keeps its routing order (contract 224).
    pub fn drain_while(&self, take: impl Fn(&str) -> bool) -> Vec<String> {
        let mut lines = self.lock();
        let mut taken = Vec::new();
        while lines.front().is_some_and(|head| take(head)) {
            taken.extend(lines.pop_front());
        }
        taken
    }

    /// One locked snapshot of the preview face (contract 224 review F-6):
    /// the count and the newest line leave the SAME lock acquisition, so a
    /// core-side drain between two reads can never render a torn frame
    /// ("0 queued · steer now"). `None` when the queue is empty.
    #[must_use]
    pub fn preview(&self) -> Option<(usize, String)> {
        let lines = self.lock();
        Some((lines.len(), lines.back().cloned()?))
    }
}

#[cfg(test)]
mod tests {
    use super::QueuedPrompts;

    #[test]
    fn test_queued_prompts_fifo_cap_restore() {
        // Contract 223 queue invariants: FIFO drain order, the interrupt
        // restore joins with newlines and empties, and the cap refuses
        // instead of silently dropping. Count and newest-line reads go
        // through the single-lock `preview` snapshot (224 review F-6; the
        // standalone `latest`/`len`/`is_empty` faces retired dead).
        let queue = QueuedPrompts::default();
        assert!(queue.preview().is_none());
        assert!(queue.push("first".to_owned()));
        assert!(queue.push("second".to_owned()));
        assert_eq!(queue.preview().map(|(count, _)| count), Some(2));
        assert_eq!(
            queue.preview().map(|(_, latest)| latest),
            Some("second".to_owned())
        );
        assert_eq!(queue.pop_first().as_deref(), Some("first"));
        assert!(queue.push("third".to_owned()));
        assert_eq!(
            queue.restore_joined().as_deref(),
            Some("second\nthird"),
            "restore joins in FIFO order"
        );
        assert!(queue.preview().is_none());
        assert_eq!(queue.restore_joined(), None, "restore on empty is None");
        for n in 0..QueuedPrompts::CAP {
            assert!(queue.push(n.to_string()), "fill to the cap");
        }
        assert!(!queue.push("over".to_owned()), "cap refuses the overflow");
        assert_eq!(
            queue.preview().map(|(count, _)| count),
            Some(QueuedPrompts::CAP)
        );
    }

    #[test]
    fn test_drain_while_stops_at_command_line() {
        // Contract 224: the injection drain takes the longest HEAD run of
        // acceptable lines and stops at the first refusal — the command
        // line and everything behind it stay queued in FIFO order for the
        // turn-end chain, and an empty queue drains to nothing.
        let queue = QueuedPrompts::default();
        assert!(queue.push("fix it".to_owned()));
        assert!(queue.push("/status".to_owned()));
        assert!(queue.push("more".to_owned()));
        let taken = queue.drain_while(|line| !line.starts_with('/'));
        assert_eq!(taken, vec!["fix it".to_owned()], "only the head run drains");
        assert_eq!(
            queue.preview().map(|(count, _)| count),
            Some(2),
            "the refusal and its tail stay queued"
        );
        assert_eq!(queue.pop_first().as_deref(), Some("/status"));
        assert_eq!(queue.pop_first().as_deref(), Some("more"));
        assert!(queue.preview().is_none());
        assert!(
            queue.drain_while(|_| true).is_empty(),
            "draining an empty queue is a no-op"
        );
    }

    #[test]
    fn test_queue_preview_snapshot_is_single_lock() {
        // Contract 224 review F-6: the preview snapshot pairs the count and
        // the newest line from ONE lock acquisition — the pair is always
        // consistent, and an empty queue previews nothing.
        let queue = QueuedPrompts::default();
        assert!(queue.preview().is_none(), "an empty queue previews nothing");
        assert!(queue.push("alpha".to_owned()));
        assert!(queue.push("beta".to_owned()));
        let (count, latest) = queue.preview().expect("non-empty snapshot");
        assert_eq!(count, 2);
        assert_eq!(latest, "beta");
    }
}
