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
        // v17 (REQ-SHADOW-056): the operator baseline sources
        // (`--system-prompt` / `--system-prompt-file`) join run / rpc /
        // serve, and `config --init-prompt` joins config; kept in lockstep
        // with `shadow_contract::cli_surface`.
        snapshot_version: 17,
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
    assert_eq!(snapshot.snapshot_version, 17);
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
    for flag in [
        "--add-dir",
        "--resume",
        "--minimal",
        "--debug",
        "--system-prompt",
        "--system-prompt-file",
    ] {
        assert!(
            run.flags.contains(&flag.to_owned()),
            "run carries {flag}: {:?}",
            run.flags
        );
    }
    let serve = snapshot
        .commands
        .iter()
        .find(|command| command.name == "serve")
        .expect("serve frozen");
    assert!(
        serve.flags.contains(&"--detach".to_owned()),
        "serve carries --detach: {:?}",
        serve.flags
    );
    let gc = snapshot
        .commands
        .iter()
        .find(|command| command.name == "gc")
        .expect("gc frozen");
    assert_eq!(gc.flags, vec!["--dry-run".to_owned()]);
}

/// Every user-facing string in the clap tree: the command `about` /
/// `long_about`, each argument's `help` / `long_help`, and the same faces on
/// every nested subcommand. Enumerating the tree (instead of matching the
/// source text) is what makes this a real gate: a field doc comment is help
/// text the moment clap derives it.
fn help_strings(command: &clap::Command, out: &mut Vec<(String, String)>) {
    let path = command.get_name().to_owned();
    for (label, text) in [
        ("about", command.get_about()),
        ("long_about", command.get_long_about()),
    ] {
        if let Some(text) = text {
            out.push((format!("{path}.{label}"), text.to_string()));
        }
    }
    for arg in command.get_arguments() {
        for (label, text) in [("help", arg.get_help()), ("long_help", arg.get_long_help())] {
            if let Some(text) = text {
                out.push((format!("{path}.{}.{label}", arg.get_id()), text.to_string()));
            }
        }
    }
    for sub in command.get_subcommands() {
        help_strings(sub, out);
    }
}

#[test]
fn test_cli_help_carries_no_internal_contract_jargon() {
    // Operator report 2026-11-06: `shadow --help` printed "contract 029",
    // "contract 193 cleanup, 2026-10-03", "(batch 4c2, third-party review
    // NEW-7)" and similar internal bookkeeping. Contract ids, batch names,
    // review tags and dates belong in code comments; a user reading help has
    // no use for them (and cannot act on them). This gate refuses a
    // regression at the string level, whichever field it is attached to.
    let command = Cli::command();
    let mut strings = Vec::new();
    help_strings(&command, &mut strings);
    assert!(
        !strings.is_empty(),
        "the walk found no help strings — the gate would be vacuous"
    );
    let jargon = [
        "contract",
        "CONTRACT",
        "REQ-SHADOW",
        "third-party review",
        "batch ",
        "批[",
        "2026-",
        "2025-",
        "合约",
        "契约",
        "评审",
        "批次",
        "§",
        "PRD",
        "HLD",
        "specs/",
        "knowledge/",
        "crates/shadow-",
    ];
    let offenders: Vec<(String, &str, String)> = strings
        .iter()
        .filter_map(|(path, text)| {
            jargon
                .iter()
                .find(|needle| text.contains(**needle))
                .map(|needle| (path.clone(), *needle, text.clone()))
        })
        .collect();
    assert!(
        offenders.is_empty(),
        "help text carries internal bookkeeping (move it to a code comment): {offenders:#?}"
    );
}
