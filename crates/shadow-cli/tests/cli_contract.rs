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
            // The top-level session flags are NOT clap globals anymore
            // (2026-10-09 placement revision), but clap still reports the
            // inherited top-level args on each subcommand object; only an
            // arg that is `global` propagates for real. Filter to what the
            // subcommand's own help actually displays: global args plus
            // args declared on (or flattened into) the subcommand itself.
            .filter(|arg| arg.is_global_set() || arg.get_id() != &clap::Id::from("session"))
            .filter_map(|arg| arg.get_long())
            .map(|long| format!("--{long}"))
            .collect();
        commands.push(CliCommand { name, flags });
    }
    let global_flags = command
        .get_arguments()
        .filter(|arg| arg.is_global_set())
        .filter_map(|arg| arg.get_long())
        .map(|long| format!("--{long}"))
        .collect();
    shadow_contract::CliContract {
        // v14 (contract 235): the `daemon` command joins (client/relay
        // nested subcommand group, no top-level flags); kept in lockstep
        // with `shadow_contract::cli_surface`.
        snapshot_version: 15,
        global_flags,
        commands,
    }
}

/// Contract 034 freeze gate (lifecycle selector `test_cli_contract_stable`):
/// the frozen snapshot must match the LIVE clap surface. Comparing the
/// snapshot to itself would be a tautology — this is the enforcement the
/// contract's 完成条件 actually promises.
#[test]
fn test_cli_contract_stable_134() {
    test_cli_contract_stable();
}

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

#[test]
fn test_cli_contract_snapshot_places_session_flags() {
    // Contract 232 + the 2026-10-09 placement revision: the frozen CLI
    // surface is at snapshot v12 (the 2026-10-13 `audit --format` flag
    // joined, after the 2026-10-11 `vault` command), where the session-mode
    // flags (including `--add-dir`) are NO longer clap globals — they ride
    // the interactive/run/rpc/serve placements, so `shadow gc --help` no
    // longer advertises switches gc refuses at dispatch (user report
    // 2026-10-09). The regression face (test_cli_contract_stable) compares
    // the LIVE clap surface against this snapshot, so the placement cannot
    // drift back unnoticed.
    let snapshot = shadow_contract::cli_surface();
    assert_eq!(snapshot.snapshot_version, 15);
    assert!(
        snapshot.global_flags.is_empty(),
        "no clap globals remain: {:?}",
        snapshot.global_flags
    );
    let run = snapshot
        .commands
        .iter()
        .find(|command| command.name == "run")
        .expect("run frozen");
    for flag in ["--add-dir", "--resume", "--minimal", "--debug"] {
        assert!(
            run.flags.contains(&flag.to_owned()),
            "run carries {flag}: {:?}",
            run.flags
        );
    }
    let gc = snapshot
        .commands
        .iter()
        .find(|command| command.name == "gc")
        .expect("gc frozen");
    assert_eq!(gc.flags, vec!["--dry-run".to_owned()]);
}
