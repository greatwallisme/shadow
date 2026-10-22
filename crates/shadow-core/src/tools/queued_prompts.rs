//! The host-side queued-prompt FIFO (contracts 223/224).
//!
//! Owned here — next to the [`crate::tools`] injection-source slot it feeds —
//! so every steering host (interactive TUI today, serve/rpc later) shares the
//! ONE queue type instead of re-deriving a second data source.

use std::collections::VecDeque;

/// Who produced one queued line (contracts 223/224/196).
///
/// The distinction is load-bearing, not cosmetic: an operator line is an
/// accepted SUBMISSION — it is recorded in the project prompt history, arms
/// the memory prose gate, shows in the queues preview and restores into the
/// editor on an interrupt. A harness body (a blocking hook rewake or a
/// detached-delegation completion, REQ-SHADOW-041) rides the same FIFO to
/// reach the provider as a tail user turn, but it is NOT something the
/// operator typed: recording it put multi-KB `<system-reminder>` blocks into
/// `history.jsonl`, where Up then recalled them into the input bar as if
/// they were prior prompts. It never previews and never restores into the
/// editor either — restoring one would hand the operator a wall of harness
/// prose to retype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueuedOrigin {
    /// A line the operator typed and submitted (Enter, or a host steer
    /// frame that carries genuine user text).
    User,
    /// A harness-generated body: a blocking hook rewake or a detached
    /// subagent completion. Delivered as a turn, never as prompt history.
    Harness,
}

/// One queued line plus its origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedPrompt {
    /// The line text, verbatim.
    pub text: String,
    /// Who produced it (see [`QueuedOrigin`]).
    pub origin: QueuedOrigin,
}

impl QueuedPrompt {
    /// True when this line is an accepted user submission.
    #[must_use]
    pub fn is_user(&self) -> bool {
        self.origin == QueuedOrigin::User
    }
}

/// The queued-prompt FIFO (contract 223): prompt lines submitted while a
/// turn runs. The single source for enqueue / drain / interrupt-restore —
/// AND the mid-turn injection (contract 224): the host hands the core loop
/// a clone of this handle, so both consumers read and write ONE queue and
/// no second data source can appear. Interior-shared (`Arc` + lock) because
/// the injection closure runs inside the core loop while the UI keeps its
/// own clone; a poisoned lock is recovered, never propagated (its interior
/// stays valid — same discipline as the session-id cell). The lines
/// themselves cross into the provider request by design — an injected line
/// rides it and persists as a `UserPrompt` event (contract 224). Only a
/// [`QueuedOrigin::User`] line additionally persists a prompt-history
/// record (contract 196) — a harness body must never surface in Up recall.
#[derive(Debug, Default, Clone)]
pub struct QueuedPrompts {
    lines: std::sync::Arc<std::sync::Mutex<VecDeque<QueuedPrompt>>>,
}

impl QueuedPrompts {
    /// The capacity cap: past it, enqueue refuses and the line stays in the
    /// editor (the operator sees the notice instead of a silent drop).
    pub const CAP: usize = 32;

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<QueuedPrompt>> {
        match self.lines.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// Enqueues one OPERATOR line at the tail; `false` when the cap is
    /// reached (the caller keeps the line in the editor and shows the
    /// notice). Harness bodies go through [`Self::push_harness`] instead.
    #[must_use]
    pub fn push(&self, line: String) -> bool {
        self.enqueue(line, QueuedOrigin::User)
    }

    /// Enqueues one HARNESS body (a blocking rewake notice or a delegation
    /// completion) at the tail. Same FIFO and the same cap — only the
    /// origin differs, which keeps it out of prompt history, out of the
    /// queues preview and out of the interrupt restore.
    #[must_use]
    pub fn push_harness(&self, body: String) -> bool {
        self.enqueue(body, QueuedOrigin::Harness)
    }

    fn enqueue(&self, text: String, origin: QueuedOrigin) -> bool {
        let mut lines = self.lock();
        if lines.len() >= Self::CAP {
            return false;
        }
        lines.push_back(QueuedPrompt { text, origin });
        true
    }

    /// Takes the head entry (the FIFO drain order).
    #[must_use]
    pub fn pop_first(&self) -> Option<QueuedPrompt> {
        self.lock().pop_front()
    }

    /// Joins the USER lines with newlines for the interrupt restore (the CC
    /// cancel shape: nothing the operator typed mid-turn is lost) and takes
    /// them out of the queue. Harness bodies are NOT restored — the editor
    /// is not a delivery surface for them, and handing the operator a
    /// multi-KB `<system-reminder>` block to retype was half of the
    /// 2026-10-22 report — but they are also not thrown away: they stay
    /// queued and are delivered on the next drain, the same deferral the
    /// rewake chain cap already uses. `None` when no operator line was
    /// queued (a harness-only queue restores nothing).
    #[must_use]
    pub fn restore_joined(&self) -> Option<String> {
        let mut lines = self.lock();
        if lines.is_empty() {
            return None;
        }
        let mut restored = Vec::new();
        let mut kept = VecDeque::with_capacity(lines.len());
        for entry in std::mem::take(&mut *lines) {
            if entry.is_user() {
                restored.push(entry.text);
            } else {
                kept.push_back(entry);
            }
        }
        *lines = kept;
        if restored.is_empty() {
            None
        } else {
            Some(restored.join("\n"))
        }
    }

    /// Takes the longest head run of entries `take` accepts and leaves the
    /// first refusal (with everything behind it) queued in FIFO order —
    /// the mid-turn injection stops at the first command line so the
    /// turn-end drain chain keeps its routing order (contract 224). The
    /// closure sees the [`QueuedPrompt`] so a host can weigh the origin
    /// (serve drains everything; the interactive face classifies by text).
    pub fn drain_while(&self, take: impl Fn(&QueuedPrompt) -> bool) -> Vec<QueuedPrompt> {
        let mut lines = self.lock();
        let mut taken = Vec::new();
        while lines.front().is_some_and(&take) {
            taken.extend(lines.pop_front());
        }
        taken
    }

    /// One locked snapshot of the preview face (contract 224 review F-6):
    /// the count and the newest line leave the SAME lock acquisition, so a
    /// core-side drain between two reads can never render a torn frame
    /// ("0 queued · steer now"). Only OPERATOR lines are counted or shown:
    /// the preview exists to tell the operator what they queued, and a
    /// multi-KB harness body would render as a wall of reminder prose.
    /// `None` when no operator line is queued.
    #[must_use]
    pub fn preview(&self) -> Option<(usize, String)> {
        let lines = self.lock();
        let mut count = 0;
        let mut latest = None;
        for entry in lines.iter().filter(|entry| entry.is_user()) {
            count += 1;
            latest = Some(entry.text.clone());
        }
        Some((count, latest?))
    }
}

#[cfg(test)]
mod tests {
    use super::{QueuedOrigin, QueuedPrompts};
    use crate::tools::QueuedPrompt;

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
        assert_eq!(
            queue.pop_first().map(|entry| entry.text).as_deref(),
            Some("first")
        );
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
        let taken = queue.drain_while(|entry| !entry.text.starts_with('/'));
        assert_eq!(
            taken
                .iter()
                .map(|entry| entry.text.as_str())
                .collect::<Vec<_>>(),
            vec!["fix it"],
            "only the head run drains"
        );
        assert_eq!(
            queue.preview().map(|(count, _)| count),
            Some(2),
            "the refusal and its tail stay queued"
        );
        assert_eq!(
            queue.pop_first().map(|entry| entry.text).as_deref(),
            Some("/status")
        );
        assert_eq!(
            queue.pop_first().map(|entry| entry.text).as_deref(),
            Some("more")
        );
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

    #[test]
    fn test_harness_bodies_never_preview_or_restore() {
        // The 2026-10-22 user report: a delegation completion body (a
        // multi-KB `<system-reminder>` block) rode the same FIFO as the
        // operator's lines, so it previewed below the input bar and — the
        // actual complaint — was restored into the editor on an interrupt
        // and recorded into `history.jsonl`, from where Up recalled it as if
        // it were a previous prompt. The origin tag keeps it out of the
        // preview and the restore; both stay on the operator's own lines.
        let queue = QueuedPrompts::default();
        assert!(
            queue.push_harness(
                "<system-reminder>\nContents of background delegation`x`: done\n</system-reminder>"
                    .to_owned()
            )
        );
        assert!(
            queue.preview().is_none(),
            "a harness-only queue previews nothing"
        );
        assert_eq!(
            queue.restore_joined(),
            None,
            "a harness body never lands in the editor"
        );
        assert!(
            queue.pop_first().is_some(),
            "the harness body stays queued for the next drain"
        );
        // Mixed queue: the preview and the restore see only operator lines.
        assert!(queue.push_harness("harness one".to_owned()));
        assert!(queue.push("typed".to_owned()));
        assert!(queue.push_harness("harness two".to_owned()));
        assert_eq!(
            queue.preview(),
            Some((1, "typed".to_owned())),
            "the harness bodies are neither counted nor shown"
        );
        assert_eq!(queue.restore_joined().as_deref(), Some("typed"));
        // The FIFO order itself is untouched: a drain sees every entry, in
        // arrival order, with its origin intact — the harness bodies the
        // restore left behind lead.
        let drained = queue.drain_while(|_| true);
        assert_eq!(
            drained
                .iter()
                .map(|entry| entry.text.as_str())
                .collect::<Vec<_>>(),
            vec!["harness one", "harness two"],
            "the restore leaves the harness bodies queued in arrival order"
        );
        assert!(
            drained
                .iter()
                .all(|entry| entry.origin == QueuedOrigin::Harness),
            "the drain carries the origin"
        );
        let queue = QueuedPrompts::default();
        assert!(queue.push_harness("body".to_owned()));
        assert!(queue.push("line".to_owned()));
        let drained = queue.drain_while(|_| true);
        assert_eq!(
            drained,
            vec![
                QueuedPrompt {
                    text: "body".to_owned(),
                    origin: QueuedOrigin::Harness,
                },
                QueuedPrompt {
                    text: "line".to_owned(),
                    origin: QueuedOrigin::User,
                },
            ],
            "the drain carries both origins in arrival order"
        );
    }
}
