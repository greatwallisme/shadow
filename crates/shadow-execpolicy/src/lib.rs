//! `shadow-execpolicy` — three-layer permission model (contract 007).
//!
//! Layers, evaluated in order:
//! 1. Explicit rules (`.rules`): command-prefix `allow` / `deny` and network
//!    endpoint rules.
//! 2. Heuristic classification: `safe` / `dangerous` / `unknown`.
//! 3. Approval policy (`never` / `ask` / `granular`).
//!
//! Dangerous operations default to `ask`; a user approval may amend the
//! in-session allowlist so the same command prefix is not asked again.

pub mod model;
pub mod rules;
pub mod security;

pub use model::{
    ApprovalPolicy, Classification, Decision, NoApprove, PermissionKind, PermissionModel,
    PermissionVerdict, apply_no_approve,
};
pub use rules::{NetworkRule, RuleFile};
pub use security::{SecurityKey, SecurityKeyPolicy};
