//! Cluster H — the injection-and-reminder plane ([`Reminders`]).
//!
//! Everything that decides "what gets appended to the conversation tail on
//! top of the model's own turn": the queued post-dream notices, the lazy
//! module-instruction tracker, the task-reminder switch and the turn's
//! bounded-injection gates.
//!
//! The injection caps are the reason this cluster is one plane. Three of them
//! ([`InjectionGates::stop_continuation_count`],
//! [`InjectionGates::subagent_feedback_count`] and the exactly-one-warning
//! latch) share a single discipline: "count up to a cap, and make the cap's
//! arrival observable exactly once". Flattened, each face re-derived that
//! discipline and one of them was free to count past the cap without warning.
//! The methods here are the only way to advance a counter, so the pairing of
//! count and warning cannot be forgotten ([`Reminders::note_stop_continuation`]
//! and [`Reminders::admit_subagent_feedback`] return whether the cap was
//! reached for the first time).

use std::sync::Arc;

use shadow_instructions::LazyTracker;

use super::super::InjectionGates;
use super::super::turn::{STOP_CONTINUATION_CAP, rounds_since_todo_touch_next};

/// The loop's reminder-and-injection state (cluster H).
#[derive(Debug)]
pub(crate) struct Reminders {
    /// Post-dream stale notices parked by the background dream task
    /// (contract 180), drained at the next turn head.
    pending_notices: std::sync::Mutex<Vec<crate::memory::MemoryStaleNotice>>,
    /// The lazy module-level instruction channel (contract 172); `None`
    /// disables it entirely (the untrusted-project gate).
    lazy: Option<Arc<std::sync::Mutex<LazyTracker>>>,
    /// Whether the request-head task reminder is enabled (contract 174
    /// revision, 2026-11-08); default on, set once at assembly.
    task_reminder_enabled: bool,
    /// The turn's bounded-injection gates (contracts 174 / 229).
    injection: InjectionGates,
}

impl Reminders {
    /// A fresh plane: nothing parked, no lazy channel (an untrusted project
    /// arms none), the reminder on, every gate armed.
    pub(crate) fn new() -> Self {
        Self {
            pending_notices: std::sync::Mutex::new(Vec::new()),
            lazy: None,
            task_reminder_enabled: true,
            injection: InjectionGates::default(),
        }
    }

    /// Parks one post-dream stale notice (contract 180).
    pub(crate) fn queue_memory_notice(&self, notice: crate::memory::MemoryStaleNotice) {
        shadow_protocol::lock::lock(&self.pending_notices).push(notice);
    }

    /// Takes every parked notice, leaving the queue empty (the turn-head
    /// drain).
    pub(crate) fn take_memory_notices(&self) -> Vec<crate::memory::MemoryStaleNotice> {
        std::mem::take(&mut *shadow_protocol::lock::lock(&self.pending_notices))
    }

    /// Arms the lazy instruction channel (contract 172). The assembly calls
    /// this ONLY for trusted projects.
    pub(crate) fn install_lazy(&mut self, tracker: Arc<std::sync::Mutex<LazyTracker>>) {
        self.lazy = Some(tracker);
    }

    /// The lazy tracker, when this session is trusted enough to hold one.
    pub(crate) fn lazy(&self) -> Option<&Arc<std::sync::Mutex<LazyTracker>>> {
        self.lazy.as_ref()
    }

    /// Enables or disables the request-head task reminder (contract 174
    /// revision, 2026-11-08).
    pub(crate) fn set_task_reminder_enabled(&mut self, enabled: bool) {
        self.task_reminder_enabled = enabled;
    }

    /// Whether the request-head task reminder is enabled.
    pub(crate) fn task_reminder_enabled(&self) -> bool {
        self.task_reminder_enabled
    }

    /// Re-arms the per-turn injection faces (contract 229 review fix).
    pub(crate) fn arm_turn(&mut self) {
        self.injection.arm_turn();
    }

    /// Records one successful task mutation in the just-finished tool round
    /// (contract 174 revision, 2026-11-08).
    pub(crate) fn note_todo_touch(&mut self) {
        self.injection.todo_touched = true;
    }

    /// Drains the touch accumulator and folds it into the idle counter,
    /// returning the pair the reminder boundary gates on:
    /// `(touched_this_round, idle_rounds_after_folding)`.
    pub(crate) fn drain_todo_touch(&mut self) -> (bool, u32) {
        let touched = std::mem::take(&mut self.injection.todo_touched);
        self.injection.rounds_since_todo_touch =
            rounds_since_todo_touch_next(self.injection.rounds_since_todo_touch, touched);
        (touched, self.injection.rounds_since_todo_touch)
    }

    /// Restarts the reminder window after a fired reminder (contract 174's
    /// no-stacking rule).
    pub(crate) fn reset_reminder_window(&mut self) {
        self.injection.rounds_since_todo_touch = 0;
    }

    /// Resets the consecutive stop-block count (contract 229: per dispatch
    /// round).
    pub(crate) fn arm_stop_continuations(&mut self) {
        self.injection.stop_continuation_count = 0;
    }

    /// Counts one more stop-block continuation, returning whether the cap
    /// still admits it. A `false` return means the caller must force the
    /// completion instead of injecting again — the count can never exceed
    /// the cap.
    pub(crate) fn note_stop_continuation(&mut self) -> bool {
        if self.injection.stop_continuation_count >= STOP_CONTINUATION_CAP {
            return false;
        }
        self.injection.stop_continuation_count += 1;
        true
    }

    /// Admits one parent-facing subagent feedback injection. `Err(true)` means
    /// the cap is reached AND this is the first drop (the caller emits the one
    /// observable warning), `Err(false)` a later silent drop, `Ok` an admitted
    /// injection. The warning latch is taken inside, so the "count up to the
    /// cap, warn exactly once" pairing cannot be re-derived wrongly.
    pub(crate) fn admit_subagent_feedback(&mut self) -> Result<(), bool> {
        if self.injection.subagent_feedback_count >= STOP_CONTINUATION_CAP {
            return Err(self.injection.subagent_feedback_cap_warned.take());
        }
        self.injection.subagent_feedback_count += 1;
        Ok(())
    }
}
