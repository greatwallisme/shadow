//! `shadow-contract` — external contract stability (contract 034).
//!
//! After v1 the following surfaces are frozen and may only change through a
//! versioned migration (never silently). Each frozen surface carries a
//! named guard — the enforcement point a drift test fails at:
//! - CLI flags and command semantics — the live-vs-frozen clap gate in
//!   `shadow-cli` (`test_cli_contract_stable`)
//! - SDK type surface — the SDK conformance suite (the WIRE face, contract
//!   022) plus the frozen pub-surface structural guard (`shadow-sdk`
//!   `tests/sdk_surface.rs`, the Rust type face); this crate only registers
//!   changes
//! - session JSONL format — the migration chain and the pinned version
//!   assertions in this crate
//! - configuration schema — the features catalogue's unknown-key hard
//!   error (`shadow-config`) plus registration here
//! - permission flow semantics — the frozen-flow snapshot in
//!   `shadow-execpolicy`'s tests
//! - MCP configuration format — the frozen-vocabulary snapshot in
//!   `shadow-config`'s tests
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
pub use migration::{
    HeaderMigration, MigrationError, SessionMigration, StepKind, migrate_header, migrate_session,
    migrate_session_lines,
};
pub use upstream::{UpstreamBaseline, UpstreamChange, baseline, regression as upstream_regression};
pub use versioning::{
    BreakingChange, ChangeLog, MigrationStep, Surface, VersioningError, shipped_changelog,
};
