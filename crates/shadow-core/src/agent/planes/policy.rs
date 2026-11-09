//! Cluster G — the turn policy plane ([`TurnPolicy`]).
//!
//! Everything that answers "what is this turn still allowed to do": the
//! whole-turn wall clock, the reactive overflow-recovery arm and its three
//! one-shot gates, the mid-stream retry ladder and the stop-hook suppression
//! latch.
//!
//! The retry budget is the reason this cluster is a type rather than six
//! fields. Its two halves — the configured `budget` and the `remaining` this
//! dispatch round still holds — are only meaningful as `budget - remaining`
//! (that difference IS the attempt number the `StreamRetried` event reports),
//! and every round re-arms the pair together. Flattened, a caller could
//! re-arm one and read the other, and the attempt counter would silently
//! drift from the event's own `max_retries`. Here re-arming and spending are
//! single operations ([`TurnPolicy::arm_round`] / [`TurnPolicy::spend_attempt`])
//! and the attempt index is derived, never stored.

use std::time::Duration;

use super::super::{OnceGate, RecoveryGates};

/// The loop's turn policy state (cluster G).
#[derive(Debug)]
pub(crate) struct TurnPolicy {
    /// The opt-in whole-turn wall clock (shadow-143).
    turn_timeout: Option<Duration>,
    /// Whether the reactive overflow-recovery arm is installed (contract
    /// 198): the main loop's assembly turns it on, a subagent child never.
    reactive_recovery_enabled: bool,
    /// The overflow-recovery chain's per-turn gates (contract 198).
    recovery: RecoveryGates,
    /// The configured mid-stream retry budget (contract 216).
    stream_retry_budget: u32,
    /// What the CURRENT dispatch round still holds of that budget.
    stream_retry_remaining: u32,
    /// The stop-hook suppression latch (contract 198's death-spiral guard).
    suppress_stop_hooks: OnceGate,
    /// How many times this turn has already told the model its tool-call
    /// arguments were cut and asked it to resend smaller.
    ///
    /// Bounded by [`crate::agent::turn::TRUNCATION_RECOVERY_CAP`] for the same
    /// reason the stop-continuation chain is bounded: a model that keeps
    /// producing an over-large payload must not loop the phase loop forever,
    /// growing the store one frozen correction per pass. Reset at every turn
    /// head with the rest of the policy.
    truncation_recovery_used: usize,
}

impl TurnPolicy {
    /// A fresh policy: no wall clock, no recovery arm, the given default retry
    /// budget (already re-armed: nothing has been spent yet).
    pub(crate) fn new(stream_retry_budget: u32) -> Self {
        Self {
            turn_timeout: None,
            reactive_recovery_enabled: false,
            recovery: RecoveryGates::default(),
            stream_retry_budget,
            stream_retry_remaining: stream_retry_budget,
            truncation_recovery_used: 0,
            suppress_stop_hooks: OnceGate::default(),
        }
    }

    /// Installs the whole-turn wall clock (`with_turn_timeout`).
    pub(crate) fn set_turn_timeout(&mut self, timeout: Duration) {
        self.turn_timeout = Some(timeout);
    }

    /// The whole-turn wall clock (`None` when unbounded — shadow-143).
    pub(crate) fn turn_timeout(&self) -> Option<Duration> {
        self.turn_timeout
    }

    /// Installs the reactive recovery arm (`with_reactive_recovery`).
    pub(crate) fn install_reactive_recovery(&mut self) {
        self.reactive_recovery_enabled = true;
    }

    /// Whether the reactive recovery arm is installed (contract 198).
    pub(crate) fn reactive_recovery_enabled(&self) -> bool {
        self.reactive_recovery_enabled
    }

    /// The recovery gates, for the arms that spend them (contract 198).
    pub(crate) fn recovery(&mut self) -> &mut RecoveryGates {
        &mut self.recovery
    }

    /// Whether the media arm's request-view strip is installed for the rest
    /// of this turn (the read face `build_request` projects through).
    pub(crate) fn strips_images(&self) -> bool {
        self.recovery.strip_images.is_spent()
    }

    /// Re-arms every per-turn recovery budget and the stop-hook latch (the
    /// turn head, contract 198 / 229): one call, so the turn cannot start
    /// with half its one-shot gates still spent from the previous turn.
    pub(crate) fn arm_turn(&mut self) {
        self.recovery.arm_all();
        self.suppress_stop_hooks.arm();
    }

    /// Installs the configured retry budget (`with_stream_retry_budget`).
    pub(crate) fn set_stream_retry_budget(&mut self, budget: u32) {
        self.stream_retry_budget = budget;
    }

    /// The configured retry budget (contract 216).
    pub(crate) fn stream_retry_budget(&self) -> u32 {
        self.stream_retry_budget
    }

    /// Re-arms the round's retry budget (every dispatch round and every
    /// recovery re-dispatch, contract 216 revision).
    pub(crate) fn arm_round(&mut self) {
        self.stream_retry_remaining = self.stream_retry_budget;
    }

    /// Whether this round may still re-send.
    pub(crate) fn may_retry(&self) -> bool {
        self.stream_retry_remaining > 0
    }

    /// Whether the truncation-recovery arm may still fire this turn.
    ///
    /// Separate from `may_retry` on purpose: that budget is per ROUND and
    /// re-arms at every dispatch, while this one is per TURN and monotonic —
    /// it is what bounds a model that truncates its payload on every single
    /// round.
    pub(crate) fn may_recover_truncation(&self) -> bool {
        self.truncation_recovery_used < crate::agent::turn::TRUNCATION_RECOVERY_CAP
    }

    /// Spends one truncation recovery and returns the pass number the caller
    /// reports (`1` for the first correction).
    pub(crate) fn spend_truncation_recovery(&mut self) -> usize {
        self.truncation_recovery_used += 1;
        self.truncation_recovery_used
    }

    /// Spends one retry and returns the attempt number the `StreamRetried`
    /// event reports (`1` for the first re-send): derived from the spent
    /// budget, so the event's `attempt`/`max_retries` pair cannot disagree
    /// with the ladder that produced it.
    pub(crate) fn spend_attempt(&mut self) -> u32 {
        self.stream_retry_remaining -= 1;
        self.stream_retry_budget - self.stream_retry_remaining
    }

    /// Spends the stop-hook suppression latch (contract 198: the recovery
    /// chain exhausted).
    pub(crate) fn suppress_stop_hooks(&mut self) {
        self.suppress_stop_hooks.spend();
    }

    /// Re-arms the stop-hook latch (the finalization consumed it).
    pub(crate) fn arm_stop_hooks(&mut self) {
        self.suppress_stop_hooks.arm();
    }

    /// Whether the Stop / StopFailure faces must not dispatch this
    /// finalization (contract 198's death-spiral guard).
    pub(crate) fn stop_hooks_suppressed(&self) -> bool {
        self.suppress_stop_hooks.is_spent()
    }
}
