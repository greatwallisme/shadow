//! `shadow-contract` — external contract stability (contract 034).
//!
//! After v1 the following surfaces are frozen and may only change through a
//! versioned migration (never silently):
//! - CLI flags and command semantics
//! - SDK type surface
//! - session JSONL format
//! - configuration schema
//! - permission flow semantics
//! - MCP configuration format
//!
//! This crate provides:
//! - [`cli`] — the frozen CLI surface snapshot and the
//!   `contract_regression` comparison (fails when the live surface drifts
//!   from the frozen snapshot),
//! - [`versioning`] — breaking-change registration: every breaking change
//!   carries a version number and a migration path,
//! - [`migration`] — session JSONL migration on load (old `version` →
//!   current, events preserved; unknown future versions rejected),
//! - [`upstream`] — provider upstream compatibility baseline: pinned
//!   provider API versions mapped to owner modules, with a regression
//!   check that fails on drift.

pub mod cli;
pub mod migration;
pub mod upstream;
pub mod versioning;

pub use cli::{CliCommand, CliContract, cli_surface, regression_report};
pub use migration::{migrate_header, migrate_session_lines};
pub use upstream::{UpstreamBaseline, UpstreamChange, baseline, regression as upstream_regression};
pub use versioning::{
    BreakingChange, ChangeLog, MigrationStep, Surface, VersioningError, shipped_changelog,
};
