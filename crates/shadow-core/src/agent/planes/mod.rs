//! The `AgentLoop` state planes (B14): one module per ownership cluster.
//!
//! Each plane owns its cluster's fields privately and exposes exactly the
//! operations its callers need, so the invariants that span a cluster's
//! fields cannot be broken by a sibling `impl AgentLoop` block reaching a
//! bare field. The loop itself keeps one field per plane (plus the two
//! single-value planes), which is what makes the clustering legible: the
//! struct declares the loop's *shape*, the planes declare what each part
//! guarantees.

mod budget;
mod compaction_state;
mod deps;
mod policy;
mod prefix;
mod reminders;

pub(crate) use self::budget::BudgetState;
pub(crate) use self::compaction_state::CompactionState;
pub(crate) use self::deps::Deps;
pub(crate) use self::policy::TurnPolicy;
pub(crate) use self::prefix::PrefixState;
pub(crate) use self::reminders::Reminders;
