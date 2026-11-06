//! `shadow` binary library surface (contract 009).
//!
//! Three modes share one agent core and event model:
//! - `shadow` (bare) — interactive TUI
//! - `shadow run "<prompt>" [--json]` — one-shot headless
//! - `shadow rpc` — JSON-RPC 2.0 over stdio
//! - `shadow serve --addr` — remote control server (contract 029)
//!
//! stdout keeps data; progress and interactive output go to stderr.

mod add_dir;
mod assembly;
mod cd;
mod completion;
pub mod diag;
pub mod editing;
pub mod history;
pub mod interactive;
pub mod mcp_cmd;
mod project_lock;
pub(crate) mod reload;
pub mod rpc;
pub mod run;
pub mod serve;
mod serve_detach;
mod vault_cmd;

use std::io::Write as _;
use std::process::ExitCode;
use std::sync::Arc;

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use shadow_protocol::StartupProfile;

/// Wires the turn-end memory arms to one session face (contract 160/180,
/// 97afaf5 review F6): the dream arm's gate inputs (sessions directory +
/// current session id) and the lifecycle sink in ONE call, so no entry
/// point can half-wire the face — `serve` skipped both setters and its
/// arm stayed permanently inert ("no sessions dir wired") with the spawned
/// arms' events never persisting. The sink appends the arms' events into
/// the session file and, when `live` is present, forwards them to the
/// running loop (the interactive banner face). `run` passes `None`
/// (headless), `interactive` its mpsc feed, `serve` `None` (the Web UI's
/// live face is the transport stream; persistence is this sink).
pub(crate) fn wire_memory_session(
    recaller: &shadow_core::memory::MemoryRecaller,
    store: &shadow_rollout::SessionStore,
    session_id: Option<String>,
    live: Option<tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
) {
    recaller.set_session_sources(Some(store.sessions_dir()), session_id.clone());
    if let Some(session_id) = session_id {
        let sink_store = store.clone();
        recaller.set_memory_event_sink(Arc::new(move |events| {
            if let Some(live) = live.as_ref() {
                for event in events {
                    let _ = live.send(event.clone());
                }
            }
            let _ = sink_store.append_batch(&session_id, events);
        }));
    }
}

/// Re-points the memory wiring at the session the loop just switched to
/// (contract 160 revision, the H-2 fix): `/clear`, `/compact` and
/// `/resume` move the active pointer, and the recaller's session-count
/// inputs and lifecycle-event sink must follow it — the boot wiring alone
/// left both captured on the startup session, so turn-end lifecycle events
/// kept landing in the switched-away file (invisible to resume replay)
/// while the count gate treated the LIVE session as new input. `live` is
/// the SAME sender the boot sink forwards to — the TUI feed stays one
/// channel across switches. A missing store or recaller is a no-op; a
/// missing session id disarms the sink (a stale closure would keep
/// writing the switched-away file).
pub(crate) fn rewire_memory_session(
    recaller: Option<&shadow_core::memory::MemoryRecaller>,
    store: Option<&shadow_rollout::SessionStore>,
    session_id: Option<&str>,
    live: Option<&tokio::sync::mpsc::UnboundedSender<shadow_protocol::Event>>,
) {
    let (Some(recaller), Some(store)) = (recaller, store) else {
        return;
    };
    recaller.set_session_sources(Some(store.sessions_dir()), session_id.map(str::to_owned));
    let Some(session_id) = session_id else {
        recaller.set_memory_event_sink(Arc::new(|_: &[shadow_protocol::Event]| {}));
        return;
    };
    let sink_store = store.clone();
    let live = live.cloned();
    let session_id = session_id.to_owned();
    recaller.set_memory_event_sink(Arc::new(move |events| {
        if let Some(live) = live.as_ref() {
            for event in events {
                let _ = live.send(event.clone());
            }
        }
        let _ = sink_store.append_batch(&session_id, events);
    }));
}

/// The full session-mode flag set (contract 192/032/191/205/232): the six
/// operator switches the bare-interactive and run modes consume. They are
/// NOT clap globals (user decision 2026-10-09): a global flag displays on
/// every subcommand's help and parses everywhere, which made
/// `shadow gc --help` advertise switches gc refuses at dispatch. Each mode
/// carries exactly the flags it honors — rpc and serve flatten their own
/// subsets ([`RpcFlags`] / [`ServeFlags`]) — and the non-session
/// subcommands (config/doctor/gc/audit/mcp) neither display nor accept
/// them: an unknown flag is a native clap usage error, and a top-level
/// placement still reaches the dispatch refusal face
/// (`reject_unsupported_flags`).
#[expect(
    clippy::struct_excessive_bools,
    reason = "the session switches ARE the flag set (contract 192/032/191/205/232): resume / continue / no-approve / debug / minimal are five independent operator decisions, and grouping the bools into a masked enum would hide the one-to-one clap mapping"
)]
#[derive(Debug, Clone, Default, clap::Args)]
pub struct SessionFlags {
    /// Resume an existing session by id or title. Without a value,
    /// interactive mode opens the session picker at startup; `run` requires
    /// a value. A word directly after the flag is taken as the id/title —
    /// even a subcommand name — so use `--resume=<id>` past a subcommand and
    /// the bare flag when you want the picker.
    #[arg(long, num_args = 0..=1)]
    #[allow(
        clippy::option_option,
        reason = "the tri-state IS the contract-192 grammar: absent / bare flag (the picker) / flag with an id-or-title value — clap's num_args(0..=1) cannot express it in fewer states"
    )]
    pub resume: Option<Option<String>>,

    /// Resume the most recent resumable session in this project.
    #[arg(short = 'c', long = "continue")]
    pub continue_session: bool,

    /// Never auto-approve: intercept every operation that would require
    /// approval.
    #[arg(long)]
    pub no_approve: bool,

    /// Emit redacted debug traces (provider request/response summaries,
    /// retry decisions, config reloads, per-turn cache usage) onto the live
    /// event stream: dim rows in the TUI, stderr for `run`, `agent.debug`
    /// notifications for `rpc`. Session modes only; `serve` refuses it.
    #[arg(long)]
    pub debug: bool,

    /// Record the minimal startup profile on the session (`SHADOW_MINIMAL=1`
    /// does the same). Resume follows the profile recorded in the session;
    /// this flag only shapes new sessions. The profile is shown on the TUI
    /// status bar and the serve Web UI, and it narrows new-session discovery,
    /// prompts and tools.
    #[arg(long)]
    pub minimal: bool,

    /// Join a directory to the session's additional working directories.
    /// Repeatable; persisted per session and restored on resume. The set
    /// adds sandbox mounts, an additional instruction layer and a skills
    /// discovery root. `rpc` refuses it; `serve` accepts it for its remote
    /// sessions.
    #[arg(long = "add-dir", value_name = "DIRECTORY")]
    pub add_dir: Vec<String>,
}

impl SessionFlags {
    /// The contract-192 selection fold over THIS placement's resume flags:
    /// both at once is a usage error, a bare `--resume` is Picker
    /// (interactive only). The placement fold in `dispatch` combines this
    /// with the subcommand placement through [`folded_selection`].
    #[must_use]
    pub(crate) fn selection(&self) -> ResumeSelection {
        match (self.continue_session, &self.resume) {
            (true, _) => ResumeSelection::Continue,
            (false, Some(Some(id))) => ResumeSelection::Id(id.clone()),
            (false, Some(None)) => ResumeSelection::Picker,
            (false, None) => ResumeSelection::Fresh,
        }
    }

    /// Folds this set into the dispatch-facing switch record.
    #[must_use]
    pub(crate) fn switches(&self) -> GlobalSwitches {
        GlobalSwitches {
            resume_present: self.resume.is_some(),
            continue_present: self.continue_session,
            no_approve: self.no_approve,
            debug: self.debug,
            minimal: self.minimal,
            add_dirs: self.add_dir.clone(),
        }
    }
}

/// The two-placement resume/continue fold (contract 192, cross-placement
/// revision 2026-10-09): the top-level selection and the subcommand's own
/// flags must not DISAGREE silently. Same-placement conflicts already error
/// inside `SessionFlags::selection`; this face refuses the remaining shape
/// — a top-level `--resume=<id>` overridden by `run --continue` (or the
/// mirror `--continue` overridden by an id) — with the same "choose one"
/// usage error. `None` = refuse; `Some` = the winning selection.
fn folded_selection(
    top: &ResumeSelection,
    sub_resume: Option<&Option<String>>,
    sub_continue: bool,
) -> Option<ResumeSelection> {
    match (sub_continue, sub_resume.map(Option::as_deref)) {
        (true, Some(_)) => None,
        (true, None) => {
            // The subcommand's own `--continue` WINS as Continue: a
            // conflicting top-level id (or the picker) is the silent-drop
            // defect the 2026-10-09 review confirmed — refuse it; a
            // top-level Continue or Fresh folds with it.
            match top {
                ResumeSelection::Fresh | ResumeSelection::Continue => {
                    Some(ResumeSelection::Continue)
                }
                _ => None,
            }
        }
        (false, Some(Some(id))) => match top {
            ResumeSelection::Id(previous) if previous == id => Some(top.clone()),
            ResumeSelection::Fresh => Some(ResumeSelection::Id((*id).to_owned())),
            _ => None,
        },
        (false, Some(None)) => {
            // A subcommand bare `--resume` IS the picker selection: the
            // downstream run-mode face refuses it (the picker is
            // interactive-only). Returning it verbatim — NOT `top` — is
            // what keeps that refusal reachable when the top level is
            // Fresh (2026-10-09 review: `Some(Fresh)` here let
            // `run --resume --fixture x` silently run a fresh session,
            // exit 0 instead of the usage refusal). A top-level Continue
            // or Id alongside it is a cross-placement conflict.
            match top {
                ResumeSelection::Continue | ResumeSelection::Id(_) => None,
                _ => Some(ResumeSelection::Picker),
            }
        }
        (false, None) => Some(top.clone()),
    }
}

/// The two-placement bool/vec OR fold shared by the run and serve arms —
/// the ONE minimal-profile fold (`fold_startup_profile` reads the
/// environment at the dispatch entry; the subcommand flag ORs into the
/// pre-computed profile instead of re-reading the variable).
fn folded_profile(startup_profile: StartupProfile, sub_minimal: bool) -> StartupProfile {
    if sub_minimal {
        StartupProfile::Minimal
    } else {
        startup_profile
    }
}

/// The two-placement additional-dirs merge (contract 232): top-level first,
/// then the subcommand's own set, in command-line order.
fn merged_dirs(top: &[String], sub: &[String]) -> Vec<String> {
    let mut dirs = top.to_vec();
    dirs.extend(sub.iter().cloned());
    dirs
}

/// The rpc-mode flag subset (contract 048): `--resume` / `--continue` /
/// `--add-dir` are refused (a stdio programmatic session has no picker,
/// no resume face and the `/cd` discipline), so they are not even declared
/// here — the help face lists exactly what rpc honors.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct RpcFlags {
    /// Never auto-approve: intercept every operation that would require
    /// approval.
    #[arg(long)]
    pub no_approve: bool,

    /// Emit redacted debug traces onto the live event stream as
    /// `agent.debug` notifications.
    #[arg(long)]
    pub debug: bool,

    /// Record the minimal startup profile on the session.
    #[arg(long)]
    pub minimal: bool,
}

/// The serve-mode flag subset (contract 191 Forbidden + the serve face's
/// own shape): `--debug` is refused (the remote session's log face stays
/// on its own config surface, never the session event channel),
/// `--resume` / `--continue` are not declared (serve::run never consumes a
/// resume selection — a remote server runs fresh sessions per
/// connection), and `--no-approve` is not declared either (the serve
/// permission model is fixed at `no_approve = false`, module docs). The
/// declared flags are the ones the serve face honors.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct ServeFlags {
    /// Record the minimal startup profile for every remote session.
    #[arg(long)]
    pub minimal: bool,

    /// Join a directory to the remote sessions' additional working
    /// directories.
    #[arg(long = "add-dir", value_name = "DIRECTORY")]
    pub add_dir: Vec<String>,

    /// Run the server in the background: detach from the controlling
    /// terminal, append output to `.shadow/serve.log`, print the
    /// copy-pasteable URL, and return. The server keeps serving after the
    /// shell / SSH session closes; stop it with SIGTERM (or the pid printed
    /// alongside the URL).
    #[arg(long)]
    pub detach: bool,
}

/// shadow — a lightweight agent harness.
#[derive(Debug, Parser)]
#[command(name = "shadow", version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// The session-mode switches: honored by the interactive / run / rpc /
    /// serve modes, refused (and absent from the help) on the
    /// non-session subcommands.
    #[command(flatten)]
    session: SessionFlags,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run a one-shot headless prompt.
    Run {
        /// The prompt to execute.
        prompt: String,
        /// Emit a structured JSON report on stdout.
        #[arg(long)]
        json: bool,
        /// Replay a recorded transcript fixture instead of calling a provider.
        #[arg(long)]
        fixture: Option<String>,
        /// The session-mode switches this mode consumes.
        #[command(flatten)]
        flags: SessionFlags,
    },
    /// Serve JSON-RPC 2.0 over stdio.
    Rpc {
        /// The rpc-mode flag subset (contract 048).
        #[command(flatten)]
        flags: RpcFlags,
    },
    /// Serve the remote control server (WebSocket + Web UI).
    Serve {
        /// Listen address (`127.0.0.1:0` picks an ephemeral port).
        #[arg(long, default_value = "127.0.0.1:8917")]
        addr: std::net::SocketAddr,
        /// The serve-mode flag subset (contract 191 Forbidden).
        #[command(flatten)]
        flags: ServeFlags,
    },
    /// Show the effective configuration (secrets redacted).
    Config {
        /// Write a commented sample `shadow.toml` to the current directory
        /// (an existing file is never overwritten).
        #[arg(long)]
        init: bool,
    },
    /// Run environment / configuration health checks.
    Doctor {
        /// The debug artifact root to inspect (defaults to the project's
        /// `.shadow/debug`).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Offline symbolization for a diagnostics bundle's captured stack.
        /// Release artifacts are stripped, so a bundle records
        /// `module+0xoffset` coordinates; this resolves them against a build
        /// that carries line tables.
        ///
        /// Build the matching artifact with:
        /// `cargo build --profile symbolized -p shadow-cli`
        #[command(subcommand)]
        action: Option<DoctorCommand>,
    },
    /// Print resource-usage summaries from the project's debug metrics logs.
    Stats {
        /// Show only the N most recent metrics files.
        #[arg(long)]
        last: Option<usize>,
        /// Restrict to one session id.
        // The clap id is distinct from the field name: `session` is the id the
        // live-surface guard reserves for the inherited top-level session-flag
        // group.
        #[arg(long = "session", id = "stats_session")]
        session: Option<String>,
        /// The debug artifact root to read (defaults to the project's
        /// `.shadow/debug`).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Sweep the current project's expired sessions and orphaned
    /// checkpoint blobs.
    Gc {
        /// Report what would be removed without deleting anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Export a stored session's sanitized audit projection.
    Audit {
        /// The session id to export.
        session_id: String,
        /// Write the audit file here instead of the default directory.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        /// Audit export format: `jsonl` (the record projection, the
        /// default) or `csv` (the seq,type,turn_id summary).
        #[arg(long)]
        format: Option<String>,
    },
    /// Manage MCP servers: configure, catalog and inspect without starting a
    /// session — a server added here is
    /// handshaken immediately, its tool catalog persisted, and the next
    /// `shadow` startup rides the full advertised table from turn one.
    Mcp {
        /// The subcommand: add / refresh / list / remove.
        #[command(subcommand)]
        action: McpAction,
    },
    /// Manage the encrypted credential vault: entries live in one
    /// passphrase-protected store per scope (user with `--global`, project
    /// by default) and every value stays local to this machine.
    Vault {
        /// The subcommand: set / get / list / remove / passwd / run.
        #[command(subcommand)]
        action: VaultAction,
    },
    /// Daemon mode: relay an intranet shadow to external browsers.
    Daemon {
        /// The subcommand: client / relay.
        #[command(subcommand)]
        action: DaemonAction,
    },
}

/// `shadow daemon`'s sub-actions.
#[derive(Debug, Subcommand)]
pub enum DaemonAction {
    /// Run the intranet daemon client (connects out to a relay).
    Client {
        /// Relay server address (host:port). Overrides the `[daemon]`
        /// `relay_addr` config value.
        #[arg(long)]
        relay: Option<String>,
        /// Local shadow-server port to forward tunnel traffic to. Overrides
        /// the `[daemon]` `local_port` config value.
        #[arg(long)]
        local_port: Option<u16>,
    },
    /// Run the public relay server.
    Relay {
        /// Two comma-separated bind addresses: tunnel,webui.
        #[arg(long)]
        bind: String,
        /// Path to the relay allow-list file.
        #[arg(long)]
        allow: PathBuf,
    },
}

/// `shadow doctor`'s optional sub-actions.
#[derive(Debug, Subcommand)]
pub enum DoctorCommand {
    /// Resolve a bundle's captured-stack offsets into function names and lines.
    ///
    /// Bundles record `module+0xoffset` (release artifacts are stripped), so
    /// resolution needs the build that produced them WITH line tables:
    /// `cargo build --profile symbolized -p shadow-cli`.
    Symbols {
        /// The incident bundle directory (its `crash.txt` is read). Defaults to
        /// the most recent bundle under the project's `.shadow/debug/incidents/`.
        #[arg(long)]
        bundle: Option<PathBuf>,
        /// The artifact to resolve against. Defaults to each frame's own
        /// recorded module path.
        #[arg(long)]
        binary: Option<PathBuf>,
        /// The debug artifact root the default bundle search uses (defaults to
        /// the project's `.shadow/debug`).
        #[arg(long)]
        dir: Option<PathBuf>,
    },
}

/// The `shadow vault` sub-actions: `--global` selects the per-user store,
/// the default scope is the per-project store. Secrets are entered with
/// echo disabled and never printed; `run` injects values as child-process
/// environment variables only.
#[derive(Debug, Subcommand)]
pub enum VaultAction {
    /// Write one entry (the value is read with echo disabled).
    Set {
        /// The entry name.
        name: String,
        /// Write to the per-user store instead of the project's.
        #[arg(long)]
        global: bool,
    },
    /// Show one entry's metadata (name, scope, length) — never the value.
    Get {
        /// The entry name.
        name: String,
        /// Read from the per-user store instead of the project's.
        #[arg(long)]
        global: bool,
    },
    /// List entry metadata lines (`scope name length`).
    List {
        /// List only the per-user store (default: both stores).
        #[arg(long)]
        global: bool,
    },
    /// Remove one entry.
    Remove {
        /// The entry name.
        name: String,
        /// Remove from the per-user store instead of the project's.
        #[arg(long)]
        global: bool,
    },
    /// Rotate the store passphrase (re-encrypts every entry).
    Passwd {
        /// Rotate the per-user store instead of the project's.
        #[arg(long)]
        global: bool,
    },
    /// Run a command with vault entries injected as environment variables.
    /// Each `--env` spec is `NAME` (an entry in the selected scope) or
    /// `VAR=vault://scope/name` (an aliased explicit-scope reference); the
    /// command itself rides the trailing `-- <argv>`.
    Run {
        /// Entry specs to inject, `NAME` or `VAR=vault://scope/name`.
        #[arg(long = "env")]
        env_specs: Vec<String>,
        /// The command to run, after `--`.
        #[arg(last = true)]
        command: Vec<String>,
        /// Resolve bare `NAME` specs against the per-user store.
        #[arg(long)]
        global: bool,
    },
}

/// The `shadow mcp` sub-actions (contract 186 revision).
#[derive(Debug, Subcommand)]
pub enum McpAction {
    /// Declare a server, verify its handshake, and persist its tool
    /// catalog — the next session sees its tools from the first request.
    ///
    /// The stdio command is everything after `--` (clap forbids
    /// trailing_var_arg on an option): `shadow mcp add docs -- npx -y
    /// @org/server`. Exactly one of `-- <argv>` / `--url` is required.
    Add {
        /// The server name (as it appears in `[mcp.servers.<name>]`).
        name: String,
        /// The stdio command + args, after `--` (e.g. `-- npx -y @org/server`).
        #[arg(last = true)]
        command: Option<Vec<String>>,
        /// The remote endpoint URL (`http(s)://` or `sse://`).
        #[arg(long)]
        url: Option<String>,
        /// Extra environment for the stdio child, `KEY=VALUE` form.
        #[arg(long = "env")]
        env_vars: Vec<String>,
        /// Pass tool output through unsanitized (default: sanitized).
        #[arg(long)]
        trusted: bool,
        /// The handshake timeout in seconds.
        #[arg(long, default_value_t = 10)]
        connect_timeout_secs: u64,
        /// Write to the GLOBAL config layer instead of the project's.
        #[arg(long)]
        global: bool,
    },
    /// Re-handshake one (or all) declared server(s) and refresh the
    /// persisted catalog — use after a server upgrade changes its tools.
    Refresh {
        /// The server name; omitted means every declared server.
        name: Option<String>,
    },
    /// List the persisted catalog entries with their tool counts.
    List,
    /// Remove a server's declaration (project layer) and catalog entry.
    Remove {
        /// The server name to remove.
        name: String,
    },
}

/// Writes a data line to stdout.
pub fn out(line: impl std::fmt::Display) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{line}");
}

/// Writes a progress / diagnostic line to stderr.
pub fn err_out(line: impl std::fmt::Display) {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{line}");
}

/// The global switch flags, grouped (contract 192): ONE struct rides the
/// refusal guard instead of four positional bools — the guard reads which
/// flags are present, and the struct is built once per dispatch.
#[expect(
    clippy::struct_excessive_bools,
    reason = "the four switches ARE the CLI's global flag set; grouping them is the point — un-grouping them back into positional bools trips fn_params_excessive_bools instead"
)]
#[derive(Debug, Default)]
struct GlobalSwitches {
    resume_present: bool,
    continue_present: bool,
    no_approve: bool,
    debug: bool,
    minimal: bool,
    add_dirs: Vec<String>,
}

/// The resolved session-start selection (contract 192): the `--resume` /
/// `--continue` grammar folded into one value every entry mode consumes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeSelection {
    /// No resume flag: a fresh session.
    Fresh,
    /// `--continue`: the most recent resumable session in this project.
    Continue,
    /// `--resume <id|title>`: resume that exact session.
    Id(String),
    /// Bare `--resume`: interactive opens the picker (run refuses it).
    Picker,
}

impl ResumeSelection {
    /// True for the selections that name an EXISTING session (the run
    /// mode's resolve_session honors exactly these two).
    #[must_use]
    pub fn resumes_existing(&self) -> bool {
        matches!(self, Self::Continue | Self::Id(_))
    }
}

/// Rejects the global trust-overriding flags on the commands that cannot
/// honor them (contract 032 / 048 review fix F17: ONE guard function — the
/// per-command copy-paste blocks had already drifted, rpc rejecting only
/// `--resume`). Returns the classified exit code when a flag must be
/// refused. `mode` names the command in the diagnostic.
fn reject_unsupported_flags(
    switches: &GlobalSwitches,
    mode: &str,
    flags: &[&str],
) -> Option<ExitCode> {
    let refused: Vec<&str> = flags
        .iter()
        .copied()
        .filter(|flag| match *flag {
            "--resume" => switches.resume_present,
            "--continue" => switches.continue_present,
            "--no-approve" => switches.no_approve,
            "--debug" => switches.debug,
            "--minimal" => switches.minimal,
            "--add-dir" => !switches.add_dirs.is_empty(),
            _ => false,
        })
        .collect();
    if refused.is_empty() {
        return None;
    }
    err_out(format!(
        "shadow: {} {} not supported in {mode} mode",
        refused.join(" / "),
        if refused.len() == 1 { "is" } else { "are" }
    ));
    Some(ExitCode::from(2))
}

/// The dispatch-facing flag reads fold ONE placement: the top-level
/// `session` field. The flattened subcommand copies exist so the help face
/// per subcommand is honest (and so `shadow run --debug` parses), but clap
/// cannot merge two occurrences of the same flag into one struct here —
/// the subcommand arm reads its own `flags` directly, and the top-level
/// record drives the refusal faces (`reject_unsupported_flags`) that
/// guard the non-session subcommands.
/// Folds the two minimal switches into the startup profile (contract 205):
/// the `--minimal` flag and `SHADOW_MINIMAL=1` OR together. The dispatch
/// entry is the ONLY site that reads the variable — no assembly point ever
/// re-checks the environment (the structural no-scattered-env discipline).
/// The contract names the exact trigger value `1`; every other value
/// (including `0`) folds to Full.
#[must_use]
pub fn fold_startup_profile(flag: bool, env_value: Option<&str>) -> StartupProfile {
    if flag || env_value == Some("1") {
        StartupProfile::Minimal
    } else {
        StartupProfile::Full
    }
}

/// Dispatches one parsed invocation. The binary `main` delegates here so
/// integration tests can drive the same dispatch path.
/// The commands that honor neither global trust flag. `--minimal` joins
/// them (205 review F9): a minimal profile is meaningless on the
/// non-session faces, and the --debug precedent refuses it loudly instead
/// of silently ignoring the switch.
const NO_FLAGS: &[&str] = &[
    "--resume",
    "--continue",
    "--no-approve",
    "--minimal",
    "--add-dir",
];
/// serve additionally refuses --debug (contract 191: no session event
/// channel on the remote face). `--minimal` is NOT here: a serve instance
/// runs every remote session under its startup profile (contract 205).
const NO_FLAGS_DEBUG: &[&str] = &["--resume", "--continue", "--no-approve", "--debug"];

#[allow(
    clippy::too_many_lines,
    reason = "one flat match over the subcommands: every arm is the same guard-then-delegate pair, and splitting the arms would scatter the dispatch table"
)]
pub async fn dispatch(cli: Cli) -> ExitCode {
    // The two-placement flag set folds per-arm: the top-level `session`
    // (bare interactive, or before the subcommand token) ORs into the
    // subcommand's own flattened set, which is authoritative for the flags
    // it declares. The shared fold helpers below (`folded_selection`,
    // `folded_profile`, `merged_dirs`) are that fold.
    let top = &cli.session;
    // The non-session arms still read the TOP-LEVEL record: a session flag
    // before a non-session subcommand parses there, and the dispatch
    // refusal face (not clap) names it.
    let top_switches = top.switches();
    // The startup profile folds ONCE here (contract 205): the flag OR the
    // environment — and no assembly point re-reads the variable.
    let startup_profile =
        fold_startup_profile(top.minimal, std::env::var("SHADOW_MINIMAL").ok().as_deref());
    // The contract-192 selection folds the two resume flags once: both at
    // once is a usage error, a bare `--resume` is Picker (interactive
    // only). Only the interactive placements (bare and run) declare
    // --resume/--continue.
    let selection = top.selection();
    match cli.command {
        None => {
            // Boxed (2026-10-20): the turn driver's future grew past
            // clippy's 16 KiB `large_futures` threshold, and this match arm
            // holds it on the main task's stack. Boxing moves the driver to
            // the heap without changing its behaviour.
            Box::pin(interactive::run(
                selection,
                top.no_approve,
                top.debug,
                startup_profile,
                top.add_dir.clone(),
            ))
            .await
        }
        Some(Command::Run {
            prompt,
            json,
            fixture,
            flags,
        }) => {
            // The placement fold goes through the same helpers as serve: a
            // cross-placement --resume/--continue conflict is a usage
            // error, and the picker is an interactive surface (contract
            // 192) — a bare `--resume` in headless run mode is a usage
            // error reported through the same single reporter as every run
            // pre-turn failure (contract 052/009): `--json` emits
            // `{"ok":false,...}` on stdout, never a bare stderr-only exit.
            let Some(selection) =
                folded_selection(&selection, flags.resume.as_ref(), flags.continue_session)
            else {
                return run::fail(
                    json,
                    "--resume and --continue conflict across placements (choose one)",
                    2,
                );
            };
            if selection == ResumeSelection::Picker {
                return run::fail(
                    json,
                    "--resume requires a value in run mode (the picker is interactive-only)",
                    2,
                );
            }
            run::run(
                prompt,
                json,
                fixture,
                selection,
                top.no_approve || flags.no_approve,
                top.debug || flags.debug,
                folded_profile(startup_profile, flags.minimal),
                merged_dirs(&top.add_dir, &flags.add_dir),
            )
            .await
        }
        Some(Command::Rpc { flags }) => {
            // rpc accepts --no-approve / --debug / --minimal (its own
            // flattened subset); --resume / --continue / --add-dir are
            // refused (contract 048) — a subcommand placement cannot carry
            // them (not declared), so this refusal face is the top-level
            // placement's guard.
            if let Some(code) = reject_unsupported_flags(
                &top_switches,
                "rpc",
                &["--resume", "--continue", "--add-dir"],
            ) {
                return code;
            }
            rpc::run(
                top.no_approve || flags.no_approve,
                top.debug || flags.debug,
                folded_profile(startup_profile, flags.minimal),
            )
            .await
        }
        Some(Command::Serve { addr, flags }) => {
            // --debug is refused on serve (contract 191 Forbidden): the
            // remote session's log face stays on its own config surface,
            // never the session event channel. Its subcommand placement
            // cannot carry it (not declared), so this refusal face is the
            // top-level placement's guard.
            if let Some(code) = reject_unsupported_flags(&top_switches, "serve", NO_FLAGS_DEBUG) {
                return code;
            }
            serve::run(
                addr,
                folded_profile(startup_profile, flags.minimal),
                merged_dirs(&top.add_dir, &flags.add_dir),
                flags.detach,
            )
            .await
        }
        Some(Command::Config { init }) => {
            if let Some(code) = reject_unsupported_flags(&top_switches, "config", NO_FLAGS) {
                return code;
            }
            config_cmd(init)
        }
        Some(Command::Doctor { dir, action }) => {
            if let Some(code) = reject_unsupported_flags(&top_switches, "doctor", NO_FLAGS) {
                return code;
            }
            match action {
                None => doctor_cmd(dir.as_deref()),
                Some(DoctorCommand::Symbols {
                    bundle,
                    binary,
                    dir,
                }) => diag::symbols_cmd(bundle.as_deref(), binary.as_deref(), dir.as_deref()),
            }
        }
        Some(Command::Stats { last, session, dir }) => {
            if let Some(code) = reject_unsupported_flags(&top_switches, "stats", NO_FLAGS) {
                return code;
            }
            diag::stats_cmd(last, session.as_deref(), dir.as_deref())
        }
        Some(Command::Gc { dry_run }) => {
            if let Some(code) = reject_unsupported_flags(&top_switches, "gc", NO_FLAGS) {
                return code;
            }
            gc_cmd(dry_run)
        }
        Some(Command::Audit {
            session_id,
            out,
            format,
        }) => {
            if let Some(code) = reject_unsupported_flags(&top_switches, "audit", NO_FLAGS) {
                return code;
            }
            audit_cmd(&session_id, out, format.as_deref())
        }
        Some(Command::Mcp { action }) => {
            if let Some(code) = reject_unsupported_flags(&top_switches, "mcp", NO_FLAGS) {
                return code;
            }
            mcp_cmd(action).await
        }
        Some(Command::Vault { action }) => {
            if let Some(code) = reject_unsupported_flags(&top_switches, "vault", NO_FLAGS) {
                return code;
            }
            vault_cmd::run(action)
        }
        Some(Command::Daemon { action }) => {
            if let Some(code) = reject_unsupported_flags(&top_switches, "daemon", NO_FLAGS) {
                return code;
            }
            daemon_cmd(action).await
        }
    }
}

/// The `shadow daemon` entry (contract 235): `client` connects out to a
/// relay and forwards tunnel traffic to the local shadow-server port;
/// `relay` binds two ports and routes browser traffic to registered
/// tunnels. See `crates/shadow-daemon/src/{client,relay}.rs`.
async fn daemon_cmd(action: DaemonAction) -> ExitCode {
    match action {
        DaemonAction::Client { relay, local_port } => {
            let project_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let identity = match shadow_daemon::key::DaemonIdentity::load_or_generate(&project_dir)
            {
                Ok(id) => id,
                Err(e) => {
                    err_out(format!("daemon client: key error: {e}"));
                    return ExitCode::FAILURE;
                }
            };
            out(format!(
                "daemon client: public key {}",
                identity.public_key_hex()
            ));
            out(format!(
                "daemon client: fingerprint {}",
                identity.fingerprint()
            ));
            // Resolve the relay address and local port: an explicit CLI flag
            // wins; otherwise the `[daemon]` config section (a security key,
            // so only trusted layers may set it) supplies the value.
            let config = match crate::run::load_config() {
                Ok(c) => c,
                Err(e) => {
                    err_out(format!("daemon client: config error: {e}"));
                    return ExitCode::FAILURE;
                }
            };
            let relay_addr = match relay {
                Some(ref addr) => addr.clone(),
                None => {
                    if let Some(addr) = config.get_str("daemon.relay_addr") {
                        addr.to_owned()
                    } else {
                        err_out(
                            "daemon client: no relay address (set --relay or [daemon] relay_addr)",
                        );
                        return ExitCode::FAILURE;
                    }
                }
            };
            let relay_source = if relay.is_some() {
                "--relay"
            } else {
                "[daemon]"
            };
            out(format!(
                "daemon client: relay {relay_addr} (from {relay_source})"
            ));
            let local_port = match local_port {
                Some(p) => p,
                None => match config.get("daemon.local_port") {
                    Some(toml::Value::Integer(v)) if *v > 0 && *v <= u16::MAX as i64 => *v as u16,
                    Some(_) => {
                        err_out("daemon client: [daemon] local_port must be a positive integer");
                        return ExitCode::FAILURE;
                    }
                    None => 8081,
                },
            };
            let (_tx, rx) = tokio::sync::watch::channel(false);
            match shadow_daemon::client::run_client(&relay_addr, local_port, &identity, rx).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    err_out(format!("daemon client: {e}"));
                    ExitCode::FAILURE
                }
            }
        }
        DaemonAction::Relay { bind, allow } => {
            let bind = match shadow_daemon::relay::parse_bind_addrs(&bind) {
                Ok(b) => b,
                Err(e) => {
                    err_out(format!("daemon relay: {e}"));
                    return ExitCode::FAILURE;
                }
            };
            let (_tx, rx) = tokio::sync::watch::channel(false);
            match shadow_daemon::relay::run_relay(bind, &allow, rx).await {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    err_out(format!("daemon relay: {e}"));
                    ExitCode::FAILURE
                }
            }
        }
    }
}

/// The `shadow mcp` entry (contract 186 revision): add verifies the
/// handshake and persists the catalog before the declaration lands;
/// refresh re-runs that face for declared servers; list and remove are
/// catalog-housekeeping faces. Async because dispatch already runs inside
/// the process runtime — a nested `Runtime::new()` would panic here. See
/// `crates/shadow-cli/src/mcp_cmd.rs`.
async fn mcp_cmd(action: McpAction) -> ExitCode {
    crate::mcp_cmd::run(action).await
}

/// One pass of the gc rules over one store (contract 193 cleanup,
/// 2026-10-03): sessions first, then the blob sweep against the
/// post-session-sweep mark — blobs only a swept session referenced go with
/// it. Both faces carry the retention constants recorded in contract 193.
#[derive(Debug)]
pub(crate) struct GcOutcome {
    /// The expired-session sweep report.
    pub sessions: shadow_rollout::SessionSweepReport,
    /// The orphan-blob sweep report over the project pool.
    pub blobs: shadow_core::filehistory::SweepReport,
}

impl GcOutcome {
    /// The one-line human report (`shadow gc`'s stdout face).
    #[must_use]
    pub fn report_line(&self, dry_run: bool) -> String {
        let verb = if dry_run { "would prune" } else { "pruned" };
        // FH-11 (batch 4c2, third-party review): the two phases' skips and
        // the crash-residue counts report SEPARATELY — one merged number
        // cannot tell a session-side failure from a blob-side one, and the
        // new staging-residue face stays observable on the same line.
        // The retention tail (user decision 2026-10-09) states the two
        // windows by their constants: a big `.shadow` tree with a zero
        // count is the CORRECT reading (everything inside the windows),
        // and the line now says so instead of inviting a "gc is broken"
        // misread. The unit words ("days" / "h") are pinned to the
        // constants' own documented units by
        // `test_gc_report_tail_units_match_constants` — retuning a window
        // to a different unit must move BOTH.
        format!(
            "gc: {verb} {} sessions ({} bytes) and {} blobs ({} bytes); {} skipped ({} session, {} blob); {} staging residue removed; sessions expire after {} days, orphan blobs after {} h",
            self.sessions.deleted.len(),
            self.sessions.bytes,
            self.blobs.deleted.len(),
            self.blobs.bytes,
            self.sessions.skipped + self.blobs.skipped,
            self.sessions.skipped,
            self.blobs.skipped,
            self.sessions.residue_removed + self.blobs.residue_removed,
            shadow_rollout::SESSION_RETENTION_DAYS,
            shadow_core::filehistory::BLOB_ORPHAN_GRACE_HOURS,
        )
    }
}

/// Runs the gc rules (sessions retention sweep → mark → blob sweep) against
/// `active`-aware store state. `commit` false makes both faces report-only
/// (the gc `--dry-run` shape).
pub(crate) fn run_gc_pass(
    store: &shadow_rollout::SessionStore,
    active: Option<&str>,
    commit: bool,
) -> GcOutcome {
    let now = std::time::SystemTime::now();
    let sessions = store.sweep_expired_sessions(
        std::time::Duration::from_secs(shadow_rollout::SESSION_RETENTION_SECS),
        now,
        active,
        commit,
    );
    // The pool root rides the store's own layout fact (2026-10-03 review
    // F-15): `project_root()` is the single place that knows
    // `<project>/.shadow`, so the CLI never re-derives it.
    let project_root = store.project_root().to_path_buf();
    let engine = shadow_core::filehistory::FileHistory::new(
        shadow_config::file_history_dir(&project_root),
        project_root,
    );
    // Dry-run parity (2026-10-03 review F-3): the mark reads the POST-sweep
    // session set in BOTH faces — sessions the sweep deleted (or would
    // delete) are excluded from the mark, so their blobs report as
    // reclaimable exactly when the wet run would reclaim them.
    let skip: std::collections::HashSet<String> = sessions.deleted.iter().cloned().collect();
    // The mark build is a full session scan; a pool with no blob-shaped
    // entry can never delete anything, so it skips the scan entirely
    // (2026-10-03 review F-11).
    let mut blobs = shadow_core::filehistory::SweepReport::default();
    let gate = engine.sweep_gate();
    if gate.has_candidates {
        let mark = store.checkpoint_referenced_hashes(&skip, gate.oldest_mtime);
        blobs = engine.sweep(
            &mark,
            now,
            std::time::Duration::from_secs(shadow_core::filehistory::BLOB_ORPHAN_GRACE_SECS),
            shadow_core::filehistory::BLOB_POOL_SOFT_CAP_BYTES,
            commit,
        );
    }
    GcOutcome { sessions, blobs }
}

/// The startup auto-sweep (contract 193 cleanup): every session-bearing
/// face calls this right before its session opens, with the resumed id (if
/// any) exempt. Silent by design — `shadow gc` is the reporting face.
pub(crate) fn startup_gc_sweep(store: &shadow_rollout::SessionStore, active: Option<&str>) {
    let _unused = run_gc_pass(store, active, true);
}

/// The `shadow gc` entry (contract 193 cleanup): runs the same rules the
/// startup auto-sweep executes, on demand, and reports the outcome. A
/// missing store or pool directory is a zero-count success, never an
/// error; `--dry-run` reports the identical counts while deleting nothing.
fn gc_cmd(dry_run: bool) -> ExitCode {
    let store = crate::run::session_store();
    let outcome = run_gc_pass(&store, None, !dry_run);
    out(outcome.report_line(dry_run));
    ExitCode::SUCCESS
}

/// Builds the shared permission model for this invocation, applying the
/// `--no-approve` session override, the configured `permissions.mode` and the
/// explicit `.rules` layer (contract 032 / 035 / 042).
///
/// `mode = "never"` intercepts would-ask commands as denials (equivalent to
/// `--no-approve`), `mode = "allow"` auto-approves classified commands, and
/// the default `ask` keeps the layered approval flow. `rules` carries the
/// explicit `allow` / `deny` / network rules loaded from `shadow.rules`.
#[must_use]
pub fn permission_model(
    no_approve: bool,
    mode: &str,
    rules: shadow_execpolicy::rules::RuleFile,
) -> shadow_execpolicy::PermissionModel {
    let (policy, never) = approval_policy_for_mode(mode);
    let mut model = shadow_execpolicy::PermissionModel::new(policy, rules);
    model.set_no_approve(no_approve || never);
    model
}

/// The mode-string → decision-layer mapping, the single source shared by the
/// startup assembly and the runtime shift+tab cycle (contract 182). `allow`
/// auto-approves would-ask operations (the `Never` approval policy);
/// `never` denies them outright (ask + the no-approve override); anything
/// else is the asking default.
#[must_use]
pub fn approval_policy_for_mode(mode: &str) -> (shadow_execpolicy::ApprovalPolicy, bool) {
    match mode {
        "allow" => (shadow_execpolicy::ApprovalPolicy::Never, false),
        "never" => (shadow_execpolicy::ApprovalPolicy::Ask, true),
        _ => (shadow_execpolicy::ApprovalPolicy::Ask, false),
    }
}

/// Resolves the configured rules-file list (contract 139): the
/// `permissions.rules_files` string array when configured, else the
/// historical single `shadow.rules`. A non-array value, an empty list, or a
/// non-string entry is a configuration error — silently ignoring any of
/// them would weaken the policy.
fn rules_files_from_config(config: Option<&shadow_config::Config>) -> Result<Vec<String>, String> {
    let Some(value) = config.and_then(|c| c.get("permissions.rules_files")) else {
        return Ok(vec!["shadow.rules".to_owned()]);
    };
    let Some(items) = value.as_array() else {
        return Err("invalid `permissions.rules_files`: expected an array of strings".to_owned());
    };
    if items.is_empty() {
        return Err("invalid `permissions.rules_files`: must not be empty".to_owned());
    }
    items
        .iter()
        .map(|item| {
            item.as_str().map(str::to_owned).ok_or_else(|| {
                "invalid `permissions.rules_files`: entries must be strings".to_owned()
            })
        })
        .collect()
}

/// Loads the explicit `.rules` layer (contract 042 / 139): the files named by
/// `permissions.rules_files` (default `["shadow.rules"]`), each resolved
/// against `cwd` and merged in order into one [`RuleFile`]. A present-but-
/// unreadable / malformed rules file is an error: silently ignoring deny
/// rules would weaken the policy. The unconfigured default file stays
/// optional (historical behavior); an EXPLICITLY configured file that is
/// missing is a configuration error.
///
/// Contract 042 批2修订 (third-party review N2, user decision: tightening
/// only): when the project is UNTRUSTED, `allow` rules from the project
/// layer are stripped — an `allow` entry RELAXES the policy, so an hostile
/// repository could otherwise self-authorize destructive or network
/// commands by shipping a `shadow.rules`. Only tightening rules (`deny`,
/// `network`) survive. The stripped entries are returned alongside so the
/// caller's violation accounting can surface the fact.
///
/// # Errors
///
/// Returns an error when a configured file is missing, cannot be read, or
/// cannot be parsed, or when `permissions.rules_files` is malformed.
/// [`load_rules`] with the trust gate explicit, returning the stripped
/// `allow` entries for violation accounting. `trusted = true` loads the
/// layer verbatim.
///
/// # Errors
///
/// Same faces as [`load_rules`].
pub(crate) fn load_rules_gated(
    cwd: &std::path::Path,
    config: Option<&shadow_config::Config>,
    trusted: bool,
) -> Result<(shadow_execpolicy::rules::RuleFile, Vec<(String, String)>), String> {
    let configured = config
        .and_then(|c| c.get("permissions.rules_files"))
        .is_some();
    let mut merged = shadow_execpolicy::rules::RuleFile::default();
    let mut stripped_allows: Vec<(String, String)> = Vec::new();
    for name in rules_files_from_config(config)? {
        let path = cwd.join(&name);
        if !path.exists() {
            if configured {
                return Err(format!("rules file {} does not exist", path.display()));
            }
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let parsed: shadow_execpolicy::rules::RuleFile =
            toml::from_str(&text).map_err(|e| format!("invalid {}: {e}", path.display()))?;
        if trusted {
            merged.allow.extend(parsed.allow);
        } else {
            for entry in parsed.allow {
                stripped_allows.push((name.clone(), entry));
            }
        }
        merged.deny.extend(parsed.deny);
        merged.network.extend(parsed.network);
    }
    Ok((merged, stripped_allows))
}

/// Whether the current project is trusted (`projectTrust`, contract 042).
///
/// `run` / `rpc` wire [`shadow_config::ConfigLoader::with_project_trust`] from
/// this determination. The operator (never the project file) decides trust via
/// the `SHADOW_TRUST_PROJECT` environment variable; the default is untrusted,
/// which keeps untrusted project instructions stripped.
#[must_use]
pub fn project_trusted_from_env(env: &dyn shadow_config::EnvSource) -> bool {
    env.get("SHADOW_TRUST_PROJECT").is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Builds the sandbox gate from the effective configuration (contract 032
/// tool-execution routing).
///
/// `sandbox.enabled = false` (the default) yields no gate: tools run as
/// plain local subprocesses (`local_direct`). An enabled sandbox resolves
/// its mode from `sandbox.mode` (`local_direct` | `bubblewrap` | `container`)
/// with `sandbox.writable` / `sandbox.readonly` mounts and `sandbox.image`
/// for container mode; initialization failure is surfaced explicitly — the
/// sandbox never silently degrades to an unsafe mode.
pub(crate) async fn sandbox_gate(
    config: Option<&shadow_config::Config>,
    additional_dirs: shadow_core::toolkit::AdditionalDirsSlot,
    debug_sink: shadow_debug::SinkHandle,
) -> Result<Option<std::sync::Arc<dyn shadow_core::toolkit::SandboxGate>>, String> {
    let Some(config) = config else {
        return Ok(None);
    };
    if !config.sandbox_enabled() {
        return Ok(None);
    }
    let mode_str = config.get_str("sandbox.mode").unwrap_or("local_direct");
    let mode = match mode_str {
        "local_direct" => shadow_sandbox::Mode::LocalDirect,
        "bubblewrap" => shadow_sandbox::Mode::Bubblewrap,
        "container" => shadow_sandbox::Mode::Container,
        other => {
            return Err(format!(
                "sandbox.mode `{other}` is not one of local_direct | bubblewrap | container"
            ));
        }
    };
    let sandbox_config = shadow_sandbox::SandboxConfig {
        mode,
        writable: config
            .get_string_array("sandbox.writable")
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect(),
        readonly: config
            .get_string_array("sandbox.readonly")
            .into_iter()
            .map(std::path::PathBuf::from)
            .collect(),
        image: config.get_str("sandbox.image").map(str::to_owned),
    };
    // REQ-SHADOW-DEBUG: the sandbox reports one row per run (mode + wall
    // time); it takes the session sink at construction (channel B).
    let sandbox = shadow_sandbox::Sandbox::init(sandbox_config)
        .await
        .map_err(|e| e.to_string())?
        .with_debug_sink(debug_sink);
    // The gate holds the SAME additional-dirs slot the session context
    // will hold (2026-10-03 review F-8: one source — a slot join is the
    // boundary extension, no paired second write). The slot is created by
    // the entry point and threaded to both, so the compiler forces the
    // sharing at every assembly.
    Ok(Some(std::sync::Arc::new(
        shadow_sandbox::CoreSandboxGate::new(sandbox, additional_dirs),
    )))
}

/// The commented sample written by `shadow config --init` (contract 134):
/// the single source for the generated file. It carries only keys with a
/// wired consumer and MUST stay loadable by `ConfigLoader` without a
/// security violation — credential keys (`api_key_env` / `auth_file` /
/// `keyring` / `api_key`) are security keys the project layer may never set,
/// so they appear only as comments pointing at the global / `.shadow.local`
/// layers. The round-trip test pins both properties. Operator-facing
/// policy: the template carries NO contract identifiers — per-key wiring
/// provenance lives in the implementation ledger (doc/dev-plan.md).
const SAMPLE_CONFIG: &str = r#"# shadow.toml —— 本项目的 shadow 配置，由 `shadow config --init` 生成，可随意修改。
#
# == 配置从哪里来 ==
# shadow 启动时按固定顺序读取六层配置并合并，排在前面的会被后面的覆盖：
#   1. 出厂默认值（编译在程序里）
#   2. 管理策略文件：路径由环境变量 SHADOW_POLICY_FILE 指定（企业统一管控才用得到）
#   3. 全局配置：Linux/macOS 在 ~/.shadow/shadow.toml；Windows 在
#      %USERPROFILE%\.shadow\shadow.toml。对你机器上所有项目生效
#   4. 项目配置：就是本文件，随 git 提交，对团队所有人生效
#   5. 个人私有配置：在本文件旁边建一个隐藏目录 .shadow.local（名字以点开头，
#      平时不显示），里面放一个同样格式的 shadow.toml。密钥等私密配置放这里；
#      shadow 不会自动忽略它，请自行把 .shadow.local/ 加进项目的 .gitignore
#   6. 环境变量：SHADOW_* 开头的变量，优先级最高
#
# == 哪些键不许写进本文件 ==
# 凡是能改变安全行为的键，下文都标注了「安全键」。因为本文件要进 git、全团队可见，
# 安全键写在这里不会生效，加载时会直接剥掉。它们只能写在第 3 层全局配置或第 5 层
# .shadow.local/shadow.toml 里；注意 .shadow.local 里的安全键还要求本项目受信
# （见下面 [project] 段的说明）。

[project]
# 项目名，展示用。
name = "my-project"
# shadow 默认不信任任何项目：设置环境变量 SHADOW_TRUST_PROJECT=1 才算受信。
# 不受信时有三样东西不生效：本项目的 AGENTS.md / CLAUDE.md 不注入给模型、
# 项目里的敏感内容不读取、.shadow.local 里的安全键不生效。受信后三样才打开。

[include]
# 想把配置拆成多个文件时，在这里列出要引入的 toml 文件。路径相对本文件所在目录，
# 不允许绝对路径、也不允许 .. 跳出项目目录，最多嵌套四层；数组里排后的覆盖排前的。
# 被引入文件的格式和本文件完全一样，例如 team.toml 的内容可以是：
#   [sandbox]
#   enabled = true
# files = ["team.toml"]

[provider]
# 默认使用哪家模型厂商：deepseek / openai / anthropic 三选一，写别的会启动报错。
default = "deepseek"
# ---- 客户端自我介绍（可选，两家以上共用） ----
# 有些模型服务要求调用方在 HTTP 头上表明自己是谁（例如 OpenCode Go 要求
# 客户端使用自己的 User-Agent，而不是通用 SDK 的名字），并给每个对话一个
# 稳定会话 ID 以便它复用 prompt cache。这两个键是客户端属性，写在本段对
# 三家厂商一起生效；不写就什么都不发（保持原来的请求形状）。
# User-Agent 原文，例如 "shadow/0.10.0"。
# user_agent = "shadow/0.10.0"
# 承载会话 ID 的头名，值自动为 ses_<本会话 id>。OpenCode Go 用
# x-opencode-session；重试与标题/压缩摘要等内部请求都带同一个值。
# 注意：本段是顶层 [provider]，写进 [provider.deepseek] 这类厂商段不生效
# （启动会报错指路）；content-length / host / authorization 这类 shadow 自己
# 会设置的头名也不允许，同样在启动期报错。
# session_header = "x-opencode-session"

[provider.deepseek]
# 这个厂商用的模型名。
model = "deepseek-v4-flash"
# 服务地址，默认官方 API。base_url 是安全键：项目层 shadow.toml 写了会被
# 剥离（启动时有 warning）；要改地址请写进下方 .shadow.local 层（见
# 「方式二」），或全局/受信本地层。
# base_url = "https://api.deepseek.com/v1"
# ---- 模型的两个容量参数（不写就用 shadow 内置的官方默认值）----
# 上下文窗口（token 数）。shadow 按它决定什么时候自动压缩会话。内置默认值
# 取自各厂商公开规格：DeepSeek 为 1000000（即 1M），OpenAI 兼容端点为
# 128000，Anthropic 为 1000000。你用的模型或网关和默认值不符时才需要改，
# 例如给 DeepSeek 配一个更保守的窗口：
# context_window = 500000
# 单次回复最多生成多少 token（输出上限）。注意这条与上一条不同：不写时
# DeepSeek/OpenAI 兼容端点根本不会发送这个参数、由服务端用自己的默认值；
# Anthropic 的接口必填这个字段，不写时用其内置默认值 128000。想自己钳住
# 输出长度时才写，例如：
# max_output_tokens = 65536
# 注意：Anthropic 按各模型自身的输出上限校验这个字段，内置默认值 128000
# 只对 Claude Sonnet 5 一类大输出上限的模型安全；你的模型上限更小（例如
# Haiku 档只有 8192）时必须显式设置，否则每个请求都会被整批拒绝。
# ---- 重试次数（不写就用默认值 3）----
# 「派发层」重试：连接失败、429 / 503 这类瞬时错误时，首次请求之后最多
# 再补发几次。0 表示不补发，但仍会发一次、把真实错误报出来。
# max_retries = 3
# 「流中段」重试：响应流已开始后被空闲看门狗掐断 / 传输中断 / 5xx 时的
# 重连预算。每轮请求各自享有完整预算——上一轮用掉多少不影响下一轮；
# 界面上 "reconnecting (attempt n/max)" 的 max 就是它。同一预算也传给
# task 派生的子代理与记忆子代理（子代理不再回落到内置值 3）。
# stream_max_retries = 3
# ---- API 密钥怎么配 ----
# 方式一（最省事）：什么都不写，直接设环境变量再启动：
#   export DEEPSEEK_API_KEY=sk-xxx   # openai 用 OPENAI_API_KEY；anthropic 用 ANTHROPIC_API_KEY
# 方式二：写进 .shadow.local/shadow.toml。注意它是完整配置文件，段头不能省：
#   [provider.deepseek]
#   api_key = "sk-xxx"
#   base_url = "https://gateway.example.com/api/v3"   # 自建网关/代理时才改
#   model = "deepseek-v4-flash"
#   且启动前需 export SHADOW_TRUST_PROJECT=1：密钥是安全键，项目不受信时
#   本地层里的它会被忽略（启动时会看到对应的 warning 提示）。
# 方式三：想用别的环境变量名，就在上面位置改成 api_key_env = "MY_DEEPSEEK_KEY"；
#   一旦写了，该变量就必须已设置，否则启动报错。
# 方式四：api_key_env 不方便时用 auth_file = "creds.toml"。只有这种凭证文件
#   才是「一行式」裸键格式——文件内容就一行：api_key = "sk-xxx"

# 想换厂商：改上面的 default，并取消对应段的注释。OpenAI 兼容端点要补
# base_url 时同样只在 .shadow.local/全局层写（安全键，项目层会被剥离）。
# [provider.openai]
# base_url = "https://api.openai.com/v1"   # 默认即此地址，接第三方兼容服务时改
# model = "gpt-5"

# [provider.anthropic]
# base_url = "https://api.anthropic.com"   # 默认即此地址
# model = "claude-sonnet-5"

[effort]
# 思考深度四档：low / medium / high / max。medium 即默认值，不写效果相同。
default = "medium"
# 同一个档位在各家的传法不同：
# - DeepSeek 与 OpenAI 兼容端点转成 reasoning_effort 参数；DeepSeek 四档全支持，
#   OpenAI 官方没有 max 这一档，选了会被降成 high
# - Anthropic 没有 reasoning_effort，改为按档位设定 thinking.budget_tokens 预算

# ---- 整轮回答的最长时限（可选，默认不限）----
# shadow 默认不给一轮回答设总时限：一轮要跑多久由模型和工具自己决定，
# 卡死的网络请求另有流空闲超时兜底。想强制「一轮最多 N 秒」时，取消下面
# 两行注释（注意必须连 [agent] 段头一起放开，否则键会落进上面 [effort] 段、
# 静默不生效）；写 0 等于不限。
# [agent]
# turn_timeout_secs = 1800
# subagent_turn_timeout_secs = 600  # 单个 task 子代理的回合时限（0=显式不限）

# ---- 子代理并发与嵌套深度----
# [agents]
# subagent_concurrency = 4          # 同时运行的 task 子代理上限（正整数）
# max_depth = 1                     # 嵌套深度上限：1 = 子代理不能再派生孙代理（默认）

# ---- 附加工作目录（把其他目录放进工具可触达面）----
# [workspace]
# additional_directories = ["/home/me/shared-lib"]   # 与 --add-dir flag 同效；
#   注意：这是安全键，项目层写了会被剥离，只能放全局或 .shadow.local 层；
#   运行中也可以用 /add-dir 斜杠命令临时追加

# ---- 自动压缩的档位----
# [compaction]
# collapse_model = "deepseek-v4-flash"   # 压缩摘要用的模型（不写沿用会话模型）
# collapse_stage_tokens = 70000          # 压缩分阶段启动阈值（token）

# ---- 任务列表提醒开关----
# [todo]
# reminder_enabled = true           # 回合末提醒未完成任务（默认开；false 关闭）


# ---- 网络代理（安全键，只能放全局配置或 .shadow.local）----
# 需要代理才能连模型或访问网页时配置。不写这里也没关系：设置了
# HTTP_PROXY / HTTPS_PROXY / ALL_PROXY 环境变量同样生效。
# 选择规则：配置了 [proxy] url 就用它；否则用环境变量；两者都没有就直连。
# 代理连不上会直接报错，不会悄悄改走直连（避免绕过公司出口策略）。
# 本机回环（localhost / 127.0.0.1 / ::1）默认直连，不会被送进代理。
# 协议：http:// https:// socks5:// socks5h://
#   socks5  = 本地解析域名后再交给代理
#   socks5h = 域名交给代理解析（Clash 的 7890 端口两种都支持）
# 凭据三种写法：
#   url = "http://user:pass@proxy.corp:8080"          直接写
#   url = "http://${PROXY_USER}:${PROXY_PASS}@proxy:8080"   取环境变量
#   url = "vault://user/proxy-url"                    存进 vault（整串引用）
# 没有密码的代理直接写 "http://proxy.corp:8080" 即可。
# 代理只影响 shadow 自己；bash / MCP / LSP / hooks 子进程不会继承。
# [proxy]
# url = "http://proxy.corp:8080"
# no_proxy = "localhost,127.0.0.1,.corp"   # 可选；不写沿用 NO_PROXY 环境变量

# ---- 工具执行的审批（安全键，只能放全局配置或 .shadow.local）----
# 注意：取消注释时必须连下面的段头 [permissions] 一起放开，
# 否则这些键会落进上面的 [effort] 段、静默不生效：
# [permissions]
# mode = "ask"                     # allow 放行一切不再询问；ask 危险命令先征求同意（默认）；never 全部拒绝
# 追加的权限规则文件，相对启动 shadow 时所在的目录；当前目录下的 shadow.rules
# 存在时即使不配这里也会自动读它。规则文件是 toml，内容例如：
#   allow = ["git status", "cargo test"]
#   deny = ["rm -rf"]
# rules_files = ["my.rules"]
# 其余安全键还有：permissions.autoMode、tools.bash.command_prefix、audit.*、sandbox.force

# ---- 沙箱（安全键，只能放全局配置 ~/.shadow/shadow.toml 或受信的 .shadow.local）----
# 这一整段是安全键：项目目录下的 shadow.toml 写 [sandbox] 会被剥离并记一条
# violation（未受信项目不能关掉操作员开的隔离）。要启用沙箱，把下面的配置
# 放进你的全局 shadow.toml。
# [sandbox]
# 是否把命令执行关进沙箱。注意：只把 enabled 改成 true 还不够隔离——
# 不写 mode 时等价于 local_direct（命令照样直接跑）。要真隔离需同时指定：
#   mode = "bubblewrap"   用系统的 bwrap 工具做进程与文件系统隔离
#   mode = "container"    跑进容器镜像（必须配 image）
# v1 仅支持 Linux。
# enabled = false
# writable / readonly 列出沙箱内允许访问的目录，必须写绝对路径
# （bwrap 模式遇到相对路径会启动报错）。沙箱里只有列出的这些路径能碰，
# 访问之外的路径会被拦截。例子：
# mode = "bubblewrap"
# writable = ["/home/me/code/my-project"]
# readonly = ["/opt/datasets"]
# bubblewrap 模式无需（也不应）把 /usr /lib 等系统目录写进 readonly：
# shadow 会自动以只读方式挂载这些目录（/usr /bin /sbin /lib /lib64 里
# 存在的），工具二进制开箱可用且宿主系统在沙箱内不可改。readonly 只用于
# 追加你自己的数据目录。
# image = ""                       # 仅 container 模式需要，例如 "docker.io/library/alpine:3"

# ---- 网页搜索（安全键，只能放全局配置或 .shadow.local）----
# 配了密钥才会启用 web_search 工具；不配则模型看不到它。web_fetch 抓网页
# 不需要密钥、恒可用。两家供应商二选一：Tavily（海外）或博查 Bocha（国内）。
# 本节三个键（api_key/api_key_env/base_url）都是安全键：base_url 决定密钥
# 发往哪个端点，与密钥同级防护，项目层 shadow.toml 写了会被忽略。
# [web.search]
# provider = "tavily"              # tavily | bocha；两家都配密钥时必填，只配一家可省
# [web.search.tavily]
# api_key_env = "TAVILY_API_KEY"   # 密钥环境变量名（推荐，优先于明文）
# api_key = "tvly-xxx"             # 或明文密钥（不推荐，须放 .shadow.local 或全局层）
# base_url = "https://api.tavily.com/search"   # 自建网关/代理时才改
# [web.search.bocha]
# api_key_env = "BOCHA_API_KEY"
# api_key = "sk-xxx"
# base_url = "https://api.bochaai.com/v1/web-search"   # 备用域名 api.bocha.cn

# ---- 遥测与崩溃上报（安全键，只能放全局配置或 .shadow.local）----
# 两项默认全关（零遥测是默认行为，不需要你做任何事）。
# [telemetry]
# enabled = false                  # 用量遥测
# crash_reports = false            # 崩溃报告

# ---- 调试（发射 + 采样/检测/incident，全部本地文件，零外发）----
# 一张表管全部调试面。产物落在项目下 .shadow/debug/（events.jsonl / metrics /
# incidents / logs），项目目录不可写时不落盘、提示一次、进程照常运行。
# 档位：off 全关；silent 机制装配但一行不发（默认）；trace 每个决策点一行；
# verbose 再加物理载荷摘要。headless 的 `--debug` 只能把档位抬到 trace。
# `shadow stats` 读 metrics，`shadow doctor` 看 incident，SIGUSR2 手动抓 incident，
# panic 自动落 crash bundle。TUI 时间线不渲染任何调试行：用 /debug 面板。
# [debug]
# enabled = true                 # 采样/检测机制总开关
# level = "silent"               # off / silent / trace / verbose
# dir = ".shadow/debug"          # 产物根（相对项目根；绝对路径原样使用）
# sample_interval_ms = 1000      # 采样间隔
# stall_cpu_milli_pct = 50000    # 自旋判定：单核占用阈值（千分比，50000=半核）
# stall_secs = 10                # 自旋判定：持续秒数
# cpu_sustained_secs = 30        # 持续高 CPU 告警：平均窗口秒数（阈值同上，不要求事件停滞）
# rss_growth_mb_per_min = 50     # 内存增长告警斜率
# loop_lag_ms = 500              # 事件循环卡顿告警阈值
# incidents_keep = 20            # incident 保留数
# metrics_keep_days = 7          # metrics 文件保留天数
# ring_samples = 1800            # 采样环容量（1s 节拍下 30 分钟）
# ring_logs = 2048               # 日志环行数（incident bundle 携带）
# capture_stacks = true          # 告警时抓热线程栈（未武装时捕获拒绝发送）

# ---- 跨会话记忆（十三键默认全部生效，注释形态即默认值）----
# 记忆是纯 markdown：MEMORY.md 索引常驻系统提示词，主题文件由模型 read 消费；
# 回合结束自动 fork 一个受限子代理（只许读项目与只读检索、只许写记忆目录）
# 沉淀新记忆；/dream 手动收敛、/remember 手动补充。全部键可写在任意配置层。
# [memory]
# enabled = true                   # 总开关：false 时无记忆层、无自动抽取
# auto_extract = true              # 回合末自动抽取开关（false = 只保留手动 /remember）
# extract_every_n_turns = 1        # 每 N 个回合才派生一次抽取（正整数，0/负数启动报错）
# extract_max_turns = 5            # 抽取子代理的回合帽（正整数）
# extract_drain_timeout_secs = 60  # 退出前等待在飞抽取收尾的上限秒数（正整数）
# auto_dream_on_exit = false       # 会话退出时自动跑一次 /dream LLM 反思收敛
# dream_max_turns = 30             # dream 反思子代理的回合帽（正整数）
# dream_timeout_secs = 120         # 退出臂 dream 反思的超时上限秒数（正整数）
# auto_extract_noninteractive = false  # 非交互面（run/rpc/serve）自动臂开关：
#                                  # 默认关——开了才在一次性/远端会话跑回合末
#                                  # 抽取与 dream 尝试（交互面不受此键影响）
# auto_dream_on_turn_end = true    # 回合末 dream 尝试臂（默认开；跑前过下面三门）
# dream_min_hours = 4              # 距上次整并至少 N 小时才允许 dream（正整数）
# dream_min_sessions = 2           # 上次整并后至少 N 个新会话才允许 dream（正整数）
# dream_scan_throttle_secs = 600   # 两次门扫描尝试的最小间隔秒数（正整数）

# ---- MCP 服务器（把外部 MCP 服务器的工具接进会话工具表）----
# 每个 [mcp.servers.<name>] 段声明一台服务器，两形二选一：
#   stdio 形：command（必填）+ args（字符串数组）+ env（"KEY=VALUE" 字符串数组）
#   remote 形：url（必填），scheme 选传输 —— http(s):// 走 streamable HTTP，
#              sse:// 走 SSE（明文），sse+tls:// 走 SSE（TLS 加密）
# 可选键：trusted = true 时工具输出直通（默认 false，输出经数据边界清洗）；
#         connect_timeout_secs = 10（默认 10，严格正整数，握手超时上限）
# 单台服务器连接失败只产生一条启动警告，不影响其余服务器与会话建立。
# 启动速度提示：多台服务器并发握手（上限 4）；交互模式下后台接线、首屏
# 不等它们就绪。用 npx 时建议省去 `@latest` 后缀——每次启动强制查询
# npm registry 需 2~3 秒，固定版本从本地缓存启动最快。
# [mcp.servers.docs]
# command = "npx"
# args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
# env = ["NODE_ENV=production"]
# [mcp.servers.remote]
# url = "http://127.0.0.1:8080/mcp"
# trusted = false
# connect_timeout_secs = 10


# ---- LSP 服务器（把语言智能接进会话——定义/引用/悬停/符号/调用层级）----
# 每个 [lsp.servers.<name>] 段声明一台语言服务器（用户自装自配二进制）：
#   command（必填，argv[0]）+ args（字符串数组）+ env（"KEY=VALUE" 字符串数组）
#   extension_to_language（必填，至少一项：扩展名 → languageId，扩展名小写、前导点可省）
# 可选键（注释形态即默认值）：diagnostics = true（编辑后诊断是否进上下文）；
#   startup_timeout_secs = 30（握手超时，正整数）；restart_on_crash = true（崩溃自动重启）；
#   max_restarts = 3（崩溃重启预算，超限置永久错误，非负整数）；
#   shutdown_timeout_secs = 10（优雅停止超时后强杀，正整数）；
#   initialization_options / settings（表透传，键名大小写原样下发 server）
# [lsp] 顶层键：max_open_documents = 50（文档 LRU 上限，驱逐最旧补发 didClose）
# 惰性启动：会话启动只建路由表不 spawn；首个命中路由的文件访问才启动对应服务器。
# 同扩展名多台声明时首注册者胜出；单台启动失败不影响其余服务器与会话建立。
# 零 [lsp] 配置时 lsp 工具不出现在工具表。
# [lsp]
# max_open_documents = 50
# [lsp.servers.rust]
# command = "rust-analyzer"
# [lsp.servers.rust.extension_to_language]
# rs = "rust"
# [lsp.servers.rust.settings]
# "rust-analyzer" = { check = { command = "clippy" } }
# [lsp.servers.go]
# command = "gopls"
# diagnostics = false
# [lsp.servers.go.extension_to_language]
# go = "go"

# ---- 生命周期钩子（把外部命令/服务接进回合事件流）----
# 每个 [hooks.<event>] 段把一个钩子挂到一个生命周期事件上（每事件一个段）；
# 可配置的事件名 = 词汇表全集 23 个（历次扩表后的现行词汇，
# 单源 HookEvent::all()——下方列出与词汇表逐字一致，结构守卫钉住）：
# session_start / session_end / user_prompt_submit / user_prompt_expansion
# / pre_tool_use / post_tool_use / post_tool_use_failure / post_tool_batch
# / permission_request / permission_denied / pre_compact / post_compact
# / subagent_start / subagent_stop / stop / stop_failure / config_change
# / notification / task_created / task_completed / file_changed / cwd_changed
# / dir_added。
# 其中 config_change 的 auto face 刻意不进配置面（保持程序
# 化面）；全部 23 个名字均可配置，无「配置即报错」的名字（该
# 分类面已退役）。
# 命令形态四选一（同一段写多个形态时按 command > prompt > http > agent 取一，
# 不报错；prompt 形式仅支持 user_prompt_submit，其 stdout 作为附加上下文注入在
# 原 prompt 之后，永不替换提交原文）：
#   command = "<shell 命令行>"        —— 经平台 shell 执行；上下文 JSON 写入 stdin
#   [hooks.<event>.http]              —— 发一个 HTTP 请求
#   url = "https://audit.example/hook"
#   method = "POST"                   # 可选，默认 GET
#   [hooks.<event>.http.headers]      # 可选
#   Authorization = "Bearer xxx"
#   prompt = "<shell 命令行>"         —— stdout 注入为原 prompt 之后的附加上下文
#   [hooks.<event>.agent]             —— 派生一个命名子代理
#   name = "reviewer"
#   prompt = "检查这次改动"
# 可选键：matcher = "bash*"（工具/命令通配，只对携带工具名的事件生效：
#         pre_tool_use / post_tool_use / post_tool_use_failure /
#         permission_request / permission_denied）；
#         timeout_ms = 5000（默认 5000，严格正整数）；
#         failure_policy = "continue"（默认）或 "block"（钩子失败即否决操作）；
#         on_timeout = "pass"（默认）或 "block"（钩子超时即否决操作）
# 决策：pre_tool_use 钩子输出 {"decision":"blocked"} 否决该工具调用，
#       输出 {"decision":"rewrite","input":{...}} 以改写后的参数执行该调用
#       （缺 input 不算改写，按原参数执行），拒绝/改写原因含钩子名；其余事件
#       只执行与留痕，不产生否决。公告前提：决策 JSON 必须占据 stdout 全部
#       内容（一个 JSON 对象），其余输出一律走 stderr——stdout 前置了任何
#       其他输出，决策即被静默丢弃并记录警告。
# 安全：hooks.<event>.command 与 hooks.<event>.prompt 同为宿主执行的 shell
#       行（同走平台 shell），都属安全键，项目层 shadow.toml 不可设置——只能
#       写在全局配置或受信 .shadow.local 层；其余键项目层可配。
# [hooks.pre_tool_use]
# command = "python3 ~/.shadow/hooks/guard.py"
# matcher = "bash*"
# timeout_ms = 3000
# mode = "async"                   # 可选：sync（默认，派发流等待）| async（后台执行）| asyncrewake（后台+完成通告，blocking 完成唤起 agent）
# name = "guard"                   # 可选：这条 hook 的操作者可见名字。同一事件在
#                                  # 多层/多个 lua 插件上各挂一条时（都很常见），
#                                  # 不命名则时间线与 /status 只能显示 "config"，
#                                  # 无法区分是哪条在跑；命名后显示为 "guard"。
# [hooks.user_prompt_submit.http]
# url = "https://audit.example/prompt"
# method = "POST"

# ---- 实验开关（布尔键，键名必须在内建旗标目录里）----
# 写 true 把对应实验功能打开（不写即默认值，全部默认关；也接受 "true" 这类
# 布尔字符串）。内建目录：experimental_lua（写错键名会在启动报错并列出全
# 部可用名）。当前只有 experimental_lua 一个消费者：与 [lua] enabled 一起
# 双闸控制用户 Lua 工具脚本加载。
# [flags]
# experimental_lua = true

# ---- checkpointing（文件备份与 /rewind 回退）----
# false 关闭每回合文件快照与写前备份（零 blob 落盘、会话无 file_checkpoint
# 事件），/rewind 报告不可用。不写即默认开。
# [features]
# checkpointing = false

# ---- 用户 Lua 工具脚本（双闸实验通道）----
# enabled 与 [flags] experimental_lua 两个开关都打开时，启动期扫描项目目录
# .shadow/lua/ 下每个直接子目录：一个子目录即一个模块，入口固定为
# <子目录>/init.lua，每模块一个独立 Lua 虚拟机，该模块目录是它的文件与
# require 主根——兄弟模块目录不在任何根序列内，跨模块依赖结构性不可能，
# 删除子目录即完整移除该模块（增删改以目录为单位，无需排查脚本间依赖）。
# 模块内部用 require("lib.util") 从本模块目录的子目录装载自己的模块
# （点分名映射子目录路径，模块与入口同虚拟机执行、同受沙箱钳制）。
# 顶层散置的 *.lua 不再装载，逐个出具名迁移警告。经
# shadow.register_tool("名字", "描述", 参数表, 函数) 声明的工具会进会话
# 工具表（与内建工具同名会被拒绝并警告，内建永远优先）；脚本里的
# shadow.terminal.write 输出会被收集成启动诊断，不会写进终端或协议流。
# 任一模块报错只警告并跳过该模块，不影响会话；enabled = false 或目录不
# 存在时零开销。注意：脚本是可执行内容，只在项目受信时生效（同 AGENTS.md
# 的信任门控；不受信时会给出跳过警告与 SHADOW_TRUST_PROJECT=1 提示）。
# 同一双闸还控制全局插件目录 ~/.shadow/lua/（操作者自己的目录，不受项目
# 信任门控，脚本额外获得 shadow.process / shadow.http 特权模块，布局同
# 一规则）；项目与全局注册同名工具时项目脚本胜出并警告点名著覆盖的全局
# 工具。
#
# 资源限额（可配置，不写用缺省 30 秒 / 128 MiB）：timeout_secs 钳每个模块
# 的执行 deadline（含 fs/http/process 等原生阻塞调用），1..=600；memory_mb
# 是每个模块虚拟机的内存上限，16..=1024（缺省足以容纳 shadow.fs 单次
# 64 MiB 读帽）。越界或类型错启动即报错，不会静默取缺省。
# timeout_secs = 30
# memory_mb = 128
#
# 文件访问根：shadow.fs / shadow.glob 的访问根 = 模块目录 + 当前项目
# 根（读面依序试根取首个存在者；写已有文件就地写，新文件落模块目录）。
# fs_roots 追加更多根（绝对路径或相对项目根的相对路径；`..` 成分与不
# 存在的路径启动即具名拒绝）。它是安全键：只能由 managed/global/local
# 层设置，项目层写了会被剥除并记违规——不受信项目不能借此扩大脚本的
# 文件视野。
# fs_roots = ["/srv/shared-assets"]
# [lua]
# enabled = true

# ---- 远程服务审计----
# shadow serve 每个回合结束、会话文件落盘后，把同批事件经同一套脱敏投影
# 追加到审计文件 <项目根>/.shadow/audit/<会话id>.jsonl（审计随项目走，
# 便于项目迁移）。写失败只在日志警告一次，不影响回合和远程响应。
# audit_enabled 不写默认开（远程访问是最需要审计留痕的场景）；写错值
# （非布尔）会在启动时分类报错，不会静默关掉审计；设 false 关闭后审计
# 目录零写入。此开关只控制留痕写入，不是安全键，项目层可配。
# [serve]
# audit_enabled = false

# ---- 自定义子代理（默认常开，无开关）----
# 放一个 name.md 文件到项目 .shadow/agents/ 目录（或全局
# ~/.shadow/agents/；同名时项目层胜出，项目定义
# 覆盖全局，覆盖发生时会启动警告），frontmatter 里 name 与 description
# 必填，可选 tools / disallowedTools / permissionMode / maxTurns /
# mcpServers / initialPrompt；frontmatter 以下的正文即子代理的 system
# prompt（同时写了 initialPrompt 时以它为准）。合法的自定义代理会进系统
# 提示词的 <available_agents> 清单，模型的 task 工具按 name 派发；与内建
# general-purpose 同名的定义被忽略并启动警告（内建永远优先）；tools /
# disallowedTools 里写了注册表中不存在的工具名也会启动警告。项目目录只在
# 项目受信时读取（同 AGENTS.md 的信任门控）。

# ---- 内置 SSH 客户端（零远端安装的远程执行与文件传输）----
# 配齐 host 与 user 后 /ssh 工具才出现在工具表；不配则模型看不到它。
# [ssh]
# host = "build.example.com"        # 目标主机（必填）
# user = "me"                       # 登录用户（必填）
# port = 22                         # 端口（默认 22，1-65535）
# key_path = "~/.ssh/id_ed25519"    # 私钥路径（不写且 agent=false 时用 SSH agent 认证；无默认键扫描）
# agent = false                     # true = 走 SSH agent 认证（布尔值，写别的启动报错）
# keepalive_secs = 30               # 心跳间隔秒数（正整数；不写=不发心跳）

# ---- 守护进程模式（内网 shadow 经公网中继给外网浏览器）----
# [daemon] 全族是安全键：只能由 managed/global/local 层设置，项目层写了
# 会被剥除并记违规——不受信项目不能把 daemon client 的中继指向攻击者。
# [daemon]
# relay_addr = "1.2.3.4:7000"      # 中继服务器地址（client 角色连出目标）
# local_port = 8081                 # 本地 shadow-server 端口（默认 8081）
"#;

/// Prints the effective redacted configuration, or with `--init` writes the
/// commented sample `shadow.toml` to the current directory (contract 134).
fn config_cmd(init: bool) -> ExitCode {
    if init {
        return config_init_cmd();
    }
    match crate::run::load_config() {
        Ok(config) => {
            let value = config.redacted_json();
            let rendered = serde_json::to_string_pretty(&value).expect("config serializes");
            out(rendered);
            ExitCode::SUCCESS
        }
        Err(e) => {
            err_out(format!("shadow: config error: {e}"));
            ExitCode::from(2)
        }
    }
}

/// Exports a stored session's sanitized audit projection (contract 165):
/// writes the header + projected records to `--out` (never overwriting an
/// existing file) or to the default audit directory next to the session
/// store. A missing session is a classified error listing the available
/// ids; a write failure is a classified error. The existence guard uses
/// `symlink_metadata` (contract 139 review fix, the same discipline
/// `config --init` holds): a dangling symlink counts as existing, so the
/// write never follows a link to an arbitrary target.
/// Creates the export parent directory with the serve face's privacy word
/// (contract 165 批2修订, third-party review AU-3: the export used umask
/// defaults — 0755/0644 — while the serve audit face writes 0700/0600; an
/// exported audit is group-readable otherwise). Non-unix: umask governs.
fn create_private_dir(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

/// Writes the export bytes with the serve face's privacy word (see
/// [`create_private_dir`]); an existing file keeps its mode (the export
/// refuses to overwrite anyway).
fn write_private_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?
            .write_all(bytes)
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes)
    }
}

fn audit_cmd(
    session_id: &str,
    out_path: Option<std::path::PathBuf>,
    format: Option<&str>,
) -> ExitCode {
    // The format parses BEFORE anything touches the filesystem: a spelling
    // outside the vocabulary is a loud usage error that leaves no file.
    let format = match crate::run::AuditExportFormat::parse(format) {
        Ok(format) => format,
        Err(e) => {
            err_out(format!("shadow: {e}"));
            return ExitCode::from(2);
        }
    };
    let target = out_path.unwrap_or_else(|| {
        crate::run::default_audit_export_dir().join(format!("{session_id}.{}", format.extension()))
    });
    if std::fs::symlink_metadata(&target).is_ok() {
        err_out(format!(
            "shadow: {} already exists; refusing to overwrite",
            target.display()
        ));
        return ExitCode::from(2);
    }
    let bytes = match crate::run::audit_export_bytes(session_id, format) {
        Ok(bytes) => bytes,
        Err(e) => {
            err_out(format!("shadow: audit export failed: {e}"));
            return ExitCode::from(2);
        }
    };
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
        && let Err(e) = create_private_dir(parent)
    {
        err_out(format!(
            "shadow: failed to create {}: {e}",
            parent.display()
        ));
        return ExitCode::from(2);
    }
    match write_private_file(&target, &bytes) {
        Ok(()) => {
            out(target.display().to_string());
            ExitCode::SUCCESS
        }
        Err(e) => {
            // No partial file survives a failed export; a failing cleanup
            // is itself reported (review fix) — the doc promise is only
            // kept when the operator hears about the leftover.
            if let Err(cleanup) = std::fs::remove_file(&target)
                && cleanup.kind() != std::io::ErrorKind::NotFound
            {
                err_out(format!(
                    "shadow: failed to remove the partial file {}: {cleanup}",
                    target.display()
                ));
            }
            err_out(format!("shadow: failed to write {}: {e}", target.display()));
            ExitCode::from(2)
        }
    }
}

/// Writes [`SAMPLE_CONFIG`] to `<cwd>/shadow.toml` (contract 134). An
/// existing file is never overwritten: the operator's configuration is not
/// shadow's to replace. The guard uses `symlink_metadata` (contract 139) so
/// a dangling symlink also counts as "exists" — the write must never follow
/// a link to an arbitrary target.
fn config_init_cmd() -> ExitCode {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let path = cwd.join("shadow.toml");
    if std::fs::symlink_metadata(&path).is_ok() {
        err_out(format!(
            "shadow: {} already exists; refusing to overwrite",
            path.display()
        ));
        return ExitCode::from(2);
    }
    match std::fs::write(&path, SAMPLE_CONFIG) {
        Ok(()) => {
            out(path.display().to_string());
            ExitCode::SUCCESS
        }
        Err(e) => {
            err_out(format!("shadow: failed to write {}: {e}", path.display()));
            ExitCode::from(2)
        }
    }
}

/// Runs environment / configuration health checks.
fn doctor_cmd(dir: Option<&std::path::Path>) -> ExitCode {
    let mut ok = true;
    match crate::run::load_config() {
        Ok(config) => {
            let provider = config.default_provider().unwrap_or("deepseek").to_owned();
            out(format!("config: ok (default provider: {provider})"));
            // Credential truth comes from the FULL resolver chain (inline →
            // env → auth file), not just `config.api_key()` which only sees
            // inline/env-declared keys (contract 048).
            match crate::run::resolve_provider_key(Some(&config), &provider) {
                Ok(Some(_)) => out(format!("credentials: ok ({provider} configured)")),
                Ok(None) => {
                    out(format!(
                        "credentials: missing API key for {provider} (set env or auth file)"
                    ));
                    ok = false;
                }
                Err(e) => {
                    out(format!("credentials: error for {provider}: {e}"));
                    ok = false;
                }
            }
            // Contract 234: the resolved proxy and its redacted endpoint.
            // A malformed proxy is a health failure, not a silent direct
            // fallback (the egress policy would be bypassed).
            match shadow_config::proxy_plan_from_config(Some(&config)) {
                Ok(Some(plan)) => out(plan.report_line()),
                Ok(None) => out("proxy: none (direct)"),
                Err(e) => {
                    out(format!("proxy: error: {e}"));
                    ok = false;
                }
            }
        }
        Err(e) => {
            out(format!("config: error: {e}"));
            ok = false;
        }
    }
    // The environment facts a user can act on: which upstream API each
    // provider adapter targets. Operator report 2026-11-06: the previous
    // wording also printed the frozen-surface version ledger and the guard
    // inventory (contract ids, adapter source paths) — internal bookkeeping
    // a reader cannot act on. Informational only — the exit code stays bound
    // to the config/credential health above.
    for entry in shadow_contract::baseline() {
        out(format!(
            "upstream api: {} — {}",
            entry.provider, entry.pinned
        ));
    }
    // REQ-SHADOW-047-CLI: the runtime diagnostics face — the incident
    // bundles left by detector fires / SIGUSR2 / panics, newest first.
    for line in diag::doctor_diagnostics_lines(dir) {
        out(line);
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Cli, GcOutcome, GlobalSwitches, NO_FLAGS, NO_FLAGS_DEBUG, SAMPLE_CONFIG,
        approval_policy_for_mode, fold_startup_profile, reject_unsupported_flags,
    };
    use clap::Parser as _;
    use shadow_protocol::StartupProfile;

    #[test]
    fn test_gc_report_tail_units_match_constants() {
        // 2026-10-09 review F8: the retention tail's unit words ride the
        // constants they quote — "days" is pinned to
        // `SESSION_RETENTION_DAYS`, "h" to `BLOB_ORPHAN_GRACE_HOURS`. A
        // retuning that re-expresses either constant (hours, minutes) must
        // move BOTH the word and the value; this pin turns the silent
        // "0.5 days" / "1440 h" drift into a red test.
        let outcome = GcOutcome {
            sessions: shadow_rollout::SessionSweepReport::default(),
            blobs: shadow_core::filehistory::SweepReport::default(),
        };
        let line = outcome.report_line(true);
        assert!(
            line.contains(&format!(
                "sessions expire after {} days",
                shadow_rollout::SESSION_RETENTION_DAYS
            )),
            "the days word is bound to the retention constant: {line}"
        );
        assert!(
            line.contains(&format!(
                "orphan blobs after {} h",
                shadow_core::filehistory::BLOB_ORPHAN_GRACE_HOURS
            )),
            "the hours word is bound to the grace constant: {line}"
        );
    }

    #[test]
    fn test_sample_hooks_vocabulary_matches_event_all() {
        // Contract 228 批2修订 (third-party review NF-3): the sample config's
        // hooks vocabulary paragraph is derived FROM the single source
        // (`HookEvent::all()`, 23 names) — the old text froze the 2026-08
        // vocabulary ("12 events / 4 without producers") while the
        // byte-mirror test happily pinned both copies stale together. Every
        // event name must appear in the sample text, and the count line must
        // state the true total.
        let names: Vec<String> = shadow_hooks::HookEvent::all()
            .iter()
            .map(|event| event.as_str().to_owned())
            .collect();
        assert_eq!(names.len(), 23, "the vocabulary is the 23-event table");
        for name in &names {
            assert!(
                SAMPLE_CONFIG.contains(name),
                "the sample hooks paragraph lists every vocabulary event; missing: {name}"
            );
        }
        assert!(
            SAMPLE_CONFIG.contains("23 个"),
            "the count line states the true vocabulary total"
        );
        // The retired claim is gone: no "配置了会启动报错" face remains.
        assert!(
            !SAMPLE_CONFIG.contains("配置了会启动报错"),
            "the '4 without producers' classification is retired"
        );
    }

    #[test]
    fn test_sample_config_carries_no_internal_bookkeeping() {
        // Operator report 2026-11-06 (bug2.md): `shadow config --init`
        // writes this sample, so a contract/requirement id inside a comment
        // is runtime output a user reads — not a code comment. Internal
        // bookkeeping (contract ids, requirement ids, batch names, review
        // tags, internal doc-section marks) belongs in source comments.
        let markers = [
            "contract",
            "Contract",
            "REQ-SHADOW",
            "第三方评审",
            "评审",
            "批次",
            "合约",
            "契约",
            "§",
            "PRD",
            "HLD",
        ];
        for marker in markers {
            assert!(
                !SAMPLE_CONFIG.contains(marker),
                "the generated sample carries internal bookkeeping ({marker}); \
                 move it to a source comment"
            );
        }
    }

    #[test]
    fn test_shadow_reload_subcommand_retired() {
        // Contract 228 (cli ledger v5): the standalone `reload` subcommand
        // is gone — the in-session `/reload` apply face replaced it. The
        // clap surface rejects the invocation, so a script cannot silently
        // run the retired skills-diff semantics.
        let parsed = Cli::try_parse_from(["shadow", "reload"]);
        assert!(parsed.is_err(), "the reload subcommand no longer parses");
    }

    #[test]
    fn test_resume_value_shaped_token_is_swallowed() {
        // NEW-7 (batch 4c2), the empirically probed grammar (review round 2
        // R6: the first draft's name/comment pinned the OPPOSITE semantics
        // — a value-shaped token next to `--resume` is ALWAYS swallowed as
        // the value, even a subcommand name). `shadow --resume run hi`
        // resolves resume="run" and then `hi` is no subcommand
        // (InvalidSubcommand); the value-carrying form past a subcommand is
        // `--resume=<id>` (the equals form binds tightly).
        let err = super::Cli::try_parse_from(["shadow", "--resume", "run", "hi"])
            .expect_err("resume swallowed run; hi is no subcommand");
        assert_eq!(err.kind(), clap::error::ErrorKind::InvalidSubcommand);
        let cli = super::Cli::try_parse_from(["shadow", "--resume", "run"])
            .expect("run swallowed as the resume VALUE (the picker is the bare flag only)");
        assert_eq!(
            cli.session.resume,
            Some(Some("run".to_owned())),
            "the top-level placement carries the value"
        );
        assert!(cli.command.is_none(), "no subcommand followed");
        let cli = super::Cli::try_parse_from(["shadow", "--resume=myid", "run", "hi"])
            .expect("equals form carries the value past the boundary");
        assert_eq!(cli.session.resume, Some(Some("myid".to_owned())));
    }

    #[test]
    fn test_debug_flag_parses_all_modes() {
        // Contract 191: the flag parses on all three session modes with the
        // same value, and nothing cross-talks between invocations. The
        // top-level placement covers the bare and before-subcommand forms;
        // the flattened subcommand placement covers the after-subcommand
        // form (user decision 2026-10-09: the flags are NOT clap globals,
        // and each mode carries exactly its honored subset).
        for argv in [
            vec!["shadow", "--debug"],
            vec!["shadow", "--debug", "run", "prompt"],
        ] {
            let cli = super::Cli::try_parse_from(argv).expect("parses with --debug");
            assert!(
                cli.session.debug,
                "the flag lands on the top-level placement"
            );
            assert!(!cli.session.no_approve, "unrelated flags do not cross-talk");
            assert!(cli.session.resume.is_none());
        }
        let run = super::Cli::try_parse_from(["shadow", "run", "--debug", "prompt"])
            .expect("parses with --debug");
        let Some(super::Command::Run { flags, .. }) = &run.command else {
            panic!("run subcommand parsed");
        };
        assert!(flags.debug, "run carries --debug after the subcommand");
        let rpc = super::Cli::try_parse_from(["shadow", "rpc", "--debug"]).expect("parses");
        let Some(super::Command::Rpc { flags }) = &rpc.command else {
            panic!("rpc subcommand parsed");
        };
        assert!(flags.debug, "rpc carries --debug");
        for argv in [
            vec!["shadow"],
            vec!["shadow", "run", "p"],
            vec!["shadow", "rpc"],
        ] {
            let cli = super::Cli::try_parse_from(argv).expect("parses without --debug");
            assert!(!cli.session.debug, "default is off (zero emission)");
        }
        // serve REFUSES the flag at its own clap placement now (not
        // declared) — a `serve --debug` is a native usage error, and the
        // dispatch refusal face still guards the top-level placement
        // (`shadow --debug serve`).
        let serve = super::Cli::try_parse_from(["shadow", "--debug", "serve"]);
        assert!(serve.is_ok(), "the top-level placement still parses");
        let serve =
            super::Cli::try_parse_from(["shadow", "serve", "--debug"]).expect_err("not declared");
        assert_eq!(serve.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    #[test]
    fn test_shadow_toml_example_is_byte_mirror_of_sample_203() {
        test_shadow_toml_example_is_byte_mirror_of_sample();
    }

    #[test]
    fn test_shadow_toml_example_is_byte_mirror_of_sample() {
        // The tracked example must stay a byte-level mirror of what
        // `shadow config --init` writes: editing SAMPLE_CONFIG without
        // regenerating shadow.toml.example fails here instead of drifting
        // silently (the example already drifted once).
        assert_eq!(include_str!("../../../shadow.toml.example"), SAMPLE_CONFIG);
    }

    #[test]
    fn test_example_template_documents_web_section() {
        // Contract 156 sample guard: the [web.search.*] section documents
        // both providers with the three keys each (api_key_env / api_key /
        // base_url) matching the shadow-config resolver's key surface
        // one-to-one, and the sample keeps loading through ConfigLoader
        // with zero security violations (the round-trip family from
        // contract 134 stays green — the web section is comment-only).
        let sample = include_str!("../../../shadow.toml.example");
        for provider in ["tavily", "bocha"] {
            let section = format!("[web.search.{provider}]");
            assert!(
                sample.contains(&section),
                "sample documents the {provider} section"
            );
        }
        assert!(
            sample.contains("[web.search]") && sample.contains("provider = \"tavily\""),
            "the provider selector key is documented"
        );
        for key in ["api_key_env", "api_key", "base_url"] {
            assert!(
                sample.contains(key),
                "the {key} key is documented in the web section"
            );
        }
        // Key-surface parity with the resolver: every leaf the resolver
        // reads appears in the sample, and vice versa — the resolver source
        // mentions exactly the same three leaves plus the selector.
        assert!(
            sample.contains("TAVILY_API_KEY") && sample.contains("BOCHA_API_KEY"),
            "example env-var names document the recommended shape"
        );
    }

    #[test]
    fn test_example_mcp_section_advises_against_latest() {
        // Contract 186: the MCP section documents the concurrent-handshake
        // startup face and advises against the `@latest` npx suffix (each
        // forced registry lookup measured 2-3s at startup).
        let sample = include_str!("../../../shadow.toml.example");
        assert!(
            sample.contains("@latest"),
            "the sample names the @latest suffix cost"
        );
        assert!(
            sample.contains("npm registry"),
            "the sample explains the registry lookup cost"
        );
        assert!(
            sample.contains("上限 4"),
            "the sample documents the concurrency bound"
        );
    }

    #[test]
    fn test_example_template_documents_dream_keys_structural() {
        // Contract 180: the dream keys are documented in the example (the
        // mirror family's dream-key face, asserted independently of the 160
        // memory-section guard); the 2026-09-23 revision adds the three
        // turn-end arm gate keys.
        let sample = include_str!("../../../shadow.toml.example");
        for key in [
            "dream_max_turns",
            "dream_timeout_secs",
            "auto_dream_on_turn_end",
            "dream_min_hours",
            "dream_min_sessions",
            "dream_scan_throttle_secs",
        ] {
            assert!(sample.contains(key), "the {key} key is documented");
        }
    }

    #[test]
    fn test_example_template_documents_memory_section() {
        // Contract 160 sample guard (180 revision +2 dream keys; the
        // 2026-09-23 revision +5 arm/gate keys): the [memory] section
        // documents the keys of shadow-config's resolve_memory_settings
        // one-to-one, and the sample keeps loading through ConfigLoader
        // (the contract-134 mirror family above stays green — the section
        // is comment-only defaults).
        let sample = include_str!("../../../shadow.toml.example");
        assert!(sample.contains("[memory]"), "sample documents [memory]");
        for key in [
            "enabled",
            "auto_extract",
            "extract_every_n_turns",
            "extract_max_turns",
            "extract_drain_timeout_secs",
            "auto_dream_on_exit",
            "dream_max_turns",
            "dream_timeout_secs",
            "auto_extract_noninteractive",
            "auto_dream_on_turn_end",
            "dream_min_hours",
            "dream_min_sessions",
            "dream_scan_throttle_secs",
        ] {
            assert!(
                sample.contains(key),
                "the {key} key is documented in the memory section"
            );
        }
    }

    // --- Contract 205: the startup profile fold ---------------------------

    #[test]
    fn test_minimal_flag_refused_on_non_session_modes() {
        // 205 review F9: the profile switch is a session-face input. The
        // non-session subcommands refuse it loudly (the --debug
        // precedent), while the serve list keeps accepting it — the
        // refusal list and the acceptance list are the SAME module
        // constants dispatch consumes.
        let top_switches = GlobalSwitches {
            resume_present: false,
            continue_present: false,
            no_approve: false,
            debug: false,
            minimal: true,
            add_dirs: Vec::new(),
        };
        assert!(
            reject_unsupported_flags(&top_switches, "config", NO_FLAGS).is_some(),
            "config refuses --minimal"
        );
        assert!(
            reject_unsupported_flags(&top_switches, "doctor", NO_FLAGS).is_some(),
            "doctor refuses --minimal"
        );
        assert!(
            reject_unsupported_flags(&top_switches, "serve", NO_FLAGS_DEBUG).is_none(),
            "serve accepts --minimal (contract 205)"
        );
        assert!(
            reject_unsupported_flags(
                &GlobalSwitches {
                    resume_present: false,
                    continue_present: false,
                    no_approve: false,
                    debug: false,
                    minimal: false,
                    add_dirs: Vec::new(),
                },
                "config",
                NO_FLAGS
            )
            .is_none(),
            "no minimal flag, no refusal"
        );
    }

    #[test]
    fn test_minimal_flag_folds_to_startup_profile() {
        // The clap surface carries the flag on the session placements (the
        // top level and the flattened subcommand set — not a clap global,
        // user decision 2026-10-09).
        let cli = Cli::try_parse_from(["shadow", "--minimal", "run", "x"]).expect("parses");
        assert!(cli.session.minimal, "--minimal parses at the top level");
        let profile = fold_startup_profile(
            cli.session.minimal,
            std::env::var("SHADOW_MINIMAL").ok().as_deref(),
        );
        assert_eq!(profile, StartupProfile::Minimal);
        let cli = Cli::try_parse_from(["shadow", "run", "--minimal", "x"]).expect("parses");
        let Some(super::Command::Run { flags, .. }) = &cli.command else {
            panic!("run subcommand parsed");
        };
        assert!(flags.minimal, "--minimal parses on the run subcommand");
    }

    #[test]
    fn test_shadow_minimal_env_folds_to_startup_profile() {
        // The exact contract value is `1`; the flag is absent.
        assert_eq!(
            fold_startup_profile(false, Some("1")),
            StartupProfile::Minimal,
        );
        // Any other value (including an explicit off) folds to Full.
        assert_eq!(fold_startup_profile(false, Some("0")), StartupProfile::Full);
        assert_eq!(fold_startup_profile(false, Some("")), StartupProfile::Full);
        assert_eq!(fold_startup_profile(false, None), StartupProfile::Full);
    }

    #[test]
    fn test_minimal_flag_and_env_are_or_semantics() {
        // Four launch shapes: flag only / env only / both / neither.
        assert_eq!(
            fold_startup_profile(true, None),
            StartupProfile::Minimal,
            "flag alone folds Minimal"
        );
        assert_eq!(
            fold_startup_profile(false, Some("1")),
            StartupProfile::Minimal,
            "env alone folds Minimal"
        );
        assert_eq!(
            fold_startup_profile(true, Some("1")),
            StartupProfile::Minimal,
            "both fold Minimal (OR, not conflict)"
        );
        assert_eq!(
            fold_startup_profile(false, None),
            StartupProfile::Full,
            "neither folds Full"
        );
    }

    #[test]
    fn test_minimal_literal_in_prompt_does_not_trigger() {
        // The `--` token grammar is clap's: the flag matches a distinct
        // argv token, never a substring inside the run prompt — a prompt
        // that merely SAYS `--minimal` stays Full.
        let cli =
            Cli::try_parse_from(["shadow", "run", "please use --minimal here"]).expect("parses");
        assert!(!cli.session.minimal, "prompt text never sets the flag");
        assert_eq!(
            fold_startup_profile(cli.session.minimal, None),
            StartupProfile::Full
        );
    }

    #[test]
    fn test_approval_policy_mode_mapping_asks_by_default() {
        // Contract 034 production wiring pin: the ask-by-default policy the
        // execpolicy freeze test pins at the enum level is wired here —
        // the catch-all mode arm and `never` both ship `Ask` (only the
        // explicit `allow` mode auto-approves), so a reworded arm cannot
        // silently change the shipped default.
        let (policy, never) = approval_policy_for_mode("anything-else");
        assert_eq!(policy, shadow_execpolicy::ApprovalPolicy::Ask);
        assert!(!never);
        let (policy, never) = approval_policy_for_mode("never");
        assert_eq!(policy, shadow_execpolicy::ApprovalPolicy::Ask);
        assert!(never, "never mode carries the no-approve override");
    }

    #[test]
    fn test_gc_report_tail_units_pin_the_constants() {
        // 2026-10-09 review F8: the retention tail's unit words ("days",
        // "h") are prose beside two imported constants — a future retuning
        // that re-expresses either constant (hours, minutes) must move the
        // WORD with the VALUE. This pin binds each unit word to its
        // constant's own documented unit, so a silent "0.5 days" / "1440 h"
        // drift turns red instead of printing a wrong self-explanation.
        let outcome = GcOutcome {
            sessions: shadow_rollout::SessionSweepReport::default(),
            blobs: shadow_core::filehistory::SweepReport::default(),
        };
        let line = outcome.report_line(false);
        assert!(
            line.contains(&format!(
                "sessions expire after {} days",
                shadow_rollout::SESSION_RETENTION_DAYS
            )),
            "the days word is bound to SESSION_RETENTION_DAYS: {line}"
        );
        assert!(
            line.contains(&format!(
                "orphan blobs after {} h",
                shadow_core::filehistory::BLOB_ORPHAN_GRACE_HOURS
            )),
            "the hours word is bound to BLOB_ORPHAN_GRACE_HOURS: {line}"
        );
    }
}
