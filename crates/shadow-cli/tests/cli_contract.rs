//! Contract 034: the frozen CLI snapshot must match the LIVE clap surface.
//!
//! The `shadow-contract` snapshot is only meaningful when compared against
//! the real command registry — comparing it to itself would be a tautology.
//! This test extracts the live surface from `clap::CommandFactory` and runs
//! the contract regression against it.

use clap::CommandFactory;
use shadow_cli::Cli;
use shadow_contract::{CliCommand, cli_surface, regression_report};

/// Extracts the live CLI surface from the clap command tree.
fn live_surface() -> shadow_contract::CliContract {
    let command = Cli::command();
    let mut commands = Vec::new();
    for sub in command.get_subcommands() {
        let name = sub.get_name().to_owned();
        if name == "help" {
            continue;
        }
        let flags = sub
            .get_arguments()
            .filter_map(|arg| arg.get_long())
            .map(|long| format!("--{long}"))
            .collect();
        commands.push(CliCommand { name, flags });
    }
    let global_flags = command
        .get_arguments()
        .filter_map(|arg| arg.get_long())
        .map(|long| format!("--{long}"))
        .collect();
    shadow_contract::CliContract {
        // v5 (contract 192 revision): `--resume` becomes value-optional
        // (bare flag opens the interactive picker) and `--continue` joins
        // the global flags; kept in lockstep with
        // `shadow_contract::cli_surface`.
        snapshot_version: 5,
        global_flags,
        commands,
    }
}

/// Contract 034 freeze gate (lifecycle selector `test_cli_contract_stable`):
/// the frozen snapshot must match the LIVE clap surface. Comparing the
/// snapshot to itself would be a tautology — this is the enforcement the
/// contract's 完成条件 actually promises.
#[test]
fn test_cli_contract_stable() {
    let frozen = cli_surface();
    let live = live_surface();
    let report = regression_report(&frozen, &live);
    assert!(
        report.compatible,
        "live CLI drifted from the frozen contract: {:?}",
        report.drift
    );
}
