//! Frozen CLI surface snapshot (contract 034).
//!
//! The v1 CLI surface — commands, their flags, and their semantics — is
//! captured once as [`cli_surface`]. The `contract_regression` check
//! compares a live surface against the frozen one and reports drift; any
//! intentional change must ship as a versioned breaking change (see
//! [`crate::versioning`]) plus an updated snapshot.

use serde::{Deserialize, Serialize};

/// One frozen CLI command with its flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliCommand {
    /// Command name (e.g. `run`, `rpc`, `serve`).
    pub name: String,
    /// Frozen flag spellings, sorted (e.g. `--json`, `--resume`).
    pub flags: Vec<String>,
}

/// The frozen CLI surface: every v1 command with its flags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CliContract {
    /// Contract schema version of the snapshot itself.
    pub snapshot_version: u32,
    /// Global flags accepted by every command.
    pub global_flags: Vec<String>,
    /// The frozen commands, in registration order for readability. The
    /// regression comparison is ORDER-INSENSITIVE: it matches commands by
    /// name (and each command's flags as a sorted set), so a reorder is
    /// not drift — only added/removed names and flag-set changes are.
    pub commands: Vec<CliCommand>,
}

/// The frozen CLI surface (contract 009 baseline, carried forward through
/// the additive ledger revisions: contract 029 `serve` + contract 134
/// `config --init` + contract 165 `audit` + contract 186 revision `mcp`
/// + contract 192 revision `resume` + contract 205 revision `minimal`
/// + contract 193 revision `gc` + contract 232 revision `--add-dir`
/// + the 2026-10-09 session-flag placement revision, in which the six
///   session-mode flags left the clap-global set and ride the
///   interactive/run/rpc/serve placements — the non-session subcommands
///   neither display nor accept them
/// + REQ-SHADOW-040 revision `vault`, the encrypted credential store
///   management command, nested actions like `mcp`
/// + the 2026-10-13 revision `audit --format` (HLD §2.4): the audit
///   export gains the `jsonl|csv` format selector — the csv arm is the
///   rollout summary, the jsonl arm the unchanged contract 165 record
///   projection
/// + the REQ-SHADOW-047 revision `stats` (runtime observability): the
///   metrics-log summary viewer with `--last` / `--session` filters
/// + the REQ-SHADOW-051 revision `serve --detach`: run the server outside
///   the controlling terminal and return after the child reports its URL).
///
/// Two version counters ride this face and they count DIFFERENT things
/// (review N-3, batch 4b): `snapshot_version` (13) versions THIS snapshot's
/// schema — it bumps whenever the captured flag/command set changes shape;
/// `Surface::Cli` in the shipped changelog versions the user-facing surface
/// (v11 = the REQ-SHADOW-047 `stats` revision). Neither derives from
/// the other; both are pinned by guards (the live-surface regression
/// here, the changelog chain in `tests/contract.rs`).
///
/// Sources: `crates/shadow-cli/src/lib.rs` (Command enum) — any change to
/// the enum's flags or semantics must bump the contract snapshot through a
/// versioned breaking change.
#[must_use]
pub fn cli_surface() -> CliContract {
    CliContract {
        snapshot_version: 17,
        // No clap globals remain: the six session-mode flags are
        // per-placement (the bare interactive top level plus the flattened
        // run/rpc/serve sets), so a subcommand's help lists exactly what
        // that subcommand accepts.
        global_flags: Vec::new(),
        commands: vec![
            CliCommand {
                name: "run".to_owned(),
                flags: vec![
                    "--add-dir".to_owned(),
                    "--continue".to_owned(),
                    "--debug".to_owned(),
                    "--fixture".to_owned(),
                    "--json".to_owned(),
                    "--minimal".to_owned(),
                    "--no-approve".to_owned(),
                    "--resume".to_owned(),
                    // REQ-SHADOW-056: the operator baseline sources.
                    "--system-prompt".to_owned(),
                    "--system-prompt-file".to_owned(),
                ],
            },
            CliCommand {
                name: "rpc".to_owned(),
                flags: vec![
                    "--debug".to_owned(),
                    "--minimal".to_owned(),
                    "--no-approve".to_owned(),
                    // REQ-SHADOW-056: the operator baseline sources.
                    "--system-prompt".to_owned(),
                    "--system-prompt-file".to_owned(),
                ],
            },
            CliCommand {
                name: "serve".to_owned(),
                // The serve face honors --add-dir / --minimal only:
                // --debug is contract-191 Forbidden, --resume/--continue
                // are never consumed (fresh sessions per connection) and
                // --no-approve is fixed at false (module docs) — none are
                // declared, so the help face lists exactly what serve
                // honors.
                flags: vec![
                    "--addr".to_owned(),
                    "--add-dir".to_owned(),
                    // REQ-SHADOW-051: `--detach` runs the server outside the
                    // controlling terminal (setsid / detached process group)
                    // and returns after the child reports its URL.
                    "--detach".to_owned(),
                    "--minimal".to_owned(),
                    // REQ-SHADOW-056: the operator baseline sources.
                    "--system-prompt".to_owned(),
                    "--system-prompt-file".to_owned(),
                ],
            },
            CliCommand {
                name: "config".to_owned(),
                flags: vec![
                    "--init".to_owned(),
                    // REQ-SHADOW-056: writes the baseline-prompt template.
                    "--init-prompt".to_owned(),
                ],
            },
            CliCommand {
                name: "doctor".to_owned(),
                flags: vec!["--dir".to_owned()],
            },
            CliCommand {
                // REQ-SHADOW-047: the metrics-log summary viewer.
                name: "stats".to_owned(),
                flags: vec![
                    "--last".to_owned(),
                    "--session".to_owned(),
                    "--dir".to_owned(),
                ],
            },
            CliCommand {
                name: "gc".to_owned(),
                flags: vec!["--dry-run".to_owned()],
            },
            CliCommand {
                name: "audit".to_owned(),
                flags: vec!["--format".to_owned(), "--out".to_owned()],
            },
            CliCommand {
                // The `mcp` sub-actions (add/refresh/list/remove) are a
                // nested clap subcommand group: the top-level command
                // carries no flags of its own (contract 186 revision).
                // `add`'s stdio command rides the trailing `-- <argv>`
                // positional (clap forbids trailing_var_arg on an
                // option), so its flags are `--url` / `--env` /
                // `--trusted` / `--connect-timeout-secs` / `--global`
                // only — the nested surface, not frozen here.
                name: "mcp".to_owned(),
                flags: Vec::new(),
            },
            CliCommand {
                // The `vault` sub-actions (set/get/list/remove/passwd/run)
                // are a nested clap subcommand group like `mcp`: the
                // top-level command carries no flags of its own (the
                // `--global` scope switch rides each action, the `run`
                // action's command rides the trailing `-- <argv>`
                // positional) — the nested surface, not frozen here.
                name: "vault".to_owned(),
                flags: Vec::new(),
            },
            CliCommand {
                // Contract 235: the `daemon` sub-actions (client/relay) are
                // a nested clap subcommand group: the top-level command
                // carries no flags of its own — the nested surface, not
                // frozen here.
                name: "daemon".to_owned(),
                flags: Vec::new(),
            },
        ],
    }
}

/// Result of one `contract_regression` comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegressionReport {
    /// True when the live surface matches the frozen snapshot.
    pub compatible: bool,
    /// Human-readable drift entries (empty when compatible).
    pub drift: Vec<String>,
}

/// Compares a live CLI surface against the frozen snapshot.
///
/// Drift is reported for commands added, removed, or whose flag sets
/// changed, and for global flag changes. Additions are drift too: a new
/// command or flag changes the semantics surface and must go through
/// versioned release.
#[must_use]
pub fn regression_report(frozen: &CliContract, live: &CliContract) -> RegressionReport {
    let mut drift = Vec::new();
    if frozen.snapshot_version != live.snapshot_version {
        drift.push(format!(
            "snapshot_version: frozen={} live={}",
            frozen.snapshot_version, live.snapshot_version
        ));
    }
    let mut frozen_globals = frozen.global_flags.clone();
    let mut live_globals = live.global_flags.clone();
    frozen_globals.sort();
    live_globals.sort();
    if frozen_globals != live_globals {
        drift.push(format!(
            "global flags changed: frozen={frozen_globals:?} live={live_globals:?}"
        ));
    }
    let frozen_names: Vec<&str> = frozen.commands.iter().map(|c| c.name.as_str()).collect();
    let live_names: Vec<&str> = live.commands.iter().map(|c| c.name.as_str()).collect();
    for name in &frozen_names {
        if !live_names.contains(name) {
            drift.push(format!("command removed: {name}"));
        }
    }
    for name in &live_names {
        if !frozen_names.contains(name) {
            drift.push(format!("command added: {name}"));
        }
    }
    for frozen_cmd in &frozen.commands {
        if let Some(live_cmd) = live.commands.iter().find(|c| c.name == frozen_cmd.name) {
            let mut f = frozen_cmd.flags.clone();
            let mut l = live_cmd.flags.clone();
            f.sort();
            l.sort();
            if f != l {
                drift.push(format!(
                    "flags changed for {}: frozen={f:?} live={l:?}",
                    frozen_cmd.name
                ));
            }
        }
    }
    RegressionReport {
        compatible: drift.is_empty(),
        drift,
    }
}
