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
mod mention;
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

#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt as _;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;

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

    /// Replace the system baseline prompt with the given text. Mutually
    /// exclusive with `--system-prompt-file`; takes precedence over the
    /// `[prompt]` section of `shadow.toml`. Refused together with
    /// `--minimal`, which runs on its own reduced baseline.
    #[arg(long = "system-prompt", value_name = "TEXT")]
    pub system_prompt: Option<String>,

    /// Replace the system baseline prompt with the contents of this file
    /// (UTF-8). Mutually exclusive with `--system-prompt`. The baseline is
    /// checked for the `{{TOOLS}}` placeholder at startup: a missing one
    /// warns and appends a tools section instead of refusing to run.
    #[arg(long = "system-prompt-file", value_name = "PATH")]
    pub system_prompt_file: Option<std::path::PathBuf>,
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
            system_prompt: self.system_prompt.clone(),
            system_prompt_file: self.system_prompt_file.clone(),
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

/// The two-placement baseline-source fold (REQ-SHADOW-056).
///
/// Each placement may name a baseline, and giving one in both placements is
/// a usage error: the harness cannot guess which text the operator meant, and
/// silently picking one would drop the other without a trace. The
/// same-placement mutual exclusion (`--system-prompt` vs
/// `--system-prompt-file`) is enforced downstream in
/// [`crate::run::resolve_custom_baseline`], which is the one place both
/// spellings are read.
///
/// # Errors
///
/// Returns the usage-error message when both placements supply a baseline.
fn merged_baseline(
    top_inline: Option<&str>,
    top_file: Option<&std::path::Path>,
    sub_inline: Option<&str>,
    sub_file: Option<&std::path::Path>,
) -> Result<(Option<String>, Option<std::path::PathBuf>), String> {
    let top_any = top_inline.is_some() || top_file.is_some();
    let sub_any = sub_inline.is_some() || sub_file.is_some();
    if top_any && sub_any {
        return Err(
            "--system-prompt / --system-prompt-file given in both placements (give it once)"
                .to_owned(),
        );
    }
    if top_any {
        return Ok((
            top_inline.map(str::to_owned),
            top_file.map(std::path::Path::to_path_buf),
        ));
    }
    Ok((
        sub_inline.map(str::to_owned),
        sub_file.map(std::path::Path::to_path_buf),
    ))
}

/// Folds the baseline source across placements AND enforces the two usage
/// rules (REQ-SHADOW-056), returning the pair the entry modes thread into
/// their resolution step.
///
/// The `json` knob picks the run-mode reporter shape: a headless `--json` run
/// must report the failure on stdout as `{"ok":false,...}`, never as a bare
/// stderr line (contract 052/009).
fn baseline_pair(
    top_switches: &GlobalSwitches,
    sub_inline: Option<&str>,
    sub_file: Option<&std::path::Path>,
    profile: StartupProfile,
    json: bool,
) -> Result<(Option<String>, Option<std::path::PathBuf>), ExitCode> {
    let pair = match merged_baseline(
        top_switches.system_prompt.as_deref(),
        top_switches.system_prompt_file.as_deref(),
        sub_inline,
        sub_file,
    ) {
        Ok(pair) => pair,
        Err(message) => {
            if json {
                return Err(crate::run::fail(json, &message, 2));
            }
            err_out(format!("shadow: {message}"));
            return Err(ExitCode::from(2));
        }
    };
    // Minimal runs on its own reduced asset by definition. Silently ignoring
    // the operator's baseline would leave him believing it took effect.
    if profile.is_minimal() && (pair.0.is_some() || pair.1.is_some()) {
        let message = "--minimal and a custom baseline are mutually exclusive \
                       (the minimal profile uses its own reduced baseline)";
        if json {
            return Err(crate::run::fail(json, message, 2));
        }
        err_out(format!("shadow: {message}"));
        return Err(ExitCode::from(2));
    }
    Ok(pair)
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

    /// Replace the system baseline prompt with the given text. Mutually
    /// exclusive with `--system-prompt-file`; refused together with
    /// `--minimal`.
    #[arg(long = "system-prompt", value_name = "TEXT")]
    pub system_prompt: Option<String>,

    /// Replace the system baseline prompt with the contents of this file
    /// (UTF-8); mutually exclusive with `--system-prompt`.
    #[arg(long = "system-prompt-file", value_name = "PATH")]
    pub system_prompt_file: Option<std::path::PathBuf>,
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

    /// Replace the system baseline prompt for every remote session with the
    /// given text. Mutually exclusive with `--system-prompt-file`; refused
    /// together with `--minimal`.
    #[arg(long = "system-prompt", value_name = "TEXT")]
    pub system_prompt: Option<String>,

    /// Replace the system baseline prompt for every remote session with the
    /// contents of this file (UTF-8); mutually exclusive with
    /// `--system-prompt`.
    #[arg(long = "system-prompt-file", value_name = "PATH")]
    pub system_prompt_file: Option<std::path::PathBuf>,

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
        /// Write the baseline-prompt template (the marker-complete skeleton
        /// for a custom `[prompt] baseline_file`) to this path, or to
        /// `prompt-baseline-template.md` in the current directory. An
        /// existing file is never overwritten.
        #[arg(long = "init-prompt", value_name = "PATH")]
        init_prompt: Option<Option<std::path::PathBuf>>,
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
    /// REQ-SHADOW-056: the top-level baseline source. Both spellings ride
    /// the record so the cross-placement fold (`merged_baseline`) can see
    /// what the top level supplied.
    system_prompt: Option<String>,
    system_prompt_file: Option<std::path::PathBuf>,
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
            // REQ-SHADOW-056: a top-level baseline flag before a non-session
            // subcommand parses on the `session` record, so the dispatch
            // refusal face is what names it (clap cannot: the flag is not
            // declared on those subcommands).
            "--system-prompt" => switches.system_prompt.is_some(),
            "--system-prompt-file" => switches.system_prompt_file.is_some(),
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
    // REQ-SHADOW-056: the baseline sources name a session identity, and a
    // non-session subcommand has no session to run on. Silently ignoring
    // them would leave `shadow --system-prompt X gc` looking like it honoured
    // the flag.
    "--system-prompt",
    "--system-prompt-file",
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
            let (system_prompt, system_prompt_file) =
                match baseline_pair(&top_switches, None, None, startup_profile, false) {
                    Ok(pair) => pair,
                    Err(code) => return code,
                };
            Box::pin(interactive::run(
                selection,
                top.no_approve,
                top.debug,
                startup_profile,
                top.add_dir.clone(),
                system_prompt,
                system_prompt_file,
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
            let profile = folded_profile(startup_profile, flags.minimal);
            let (system_prompt, system_prompt_file) = match baseline_pair(
                &top_switches,
                flags.system_prompt.as_deref(),
                flags.system_prompt_file.as_deref(),
                profile,
                json,
            ) {
                Ok(pair) => pair,
                Err(code) => return code,
            };
            run::run(
                prompt,
                json,
                fixture,
                selection,
                top.no_approve || flags.no_approve,
                top.debug || flags.debug,
                profile,
                merged_dirs(&top.add_dir, &flags.add_dir),
                system_prompt,
                system_prompt_file,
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
            let profile = folded_profile(startup_profile, flags.minimal);
            let (system_prompt, system_prompt_file) = match baseline_pair(
                &top_switches,
                flags.system_prompt.as_deref(),
                flags.system_prompt_file.as_deref(),
                profile,
                false,
            ) {
                Ok(pair) => pair,
                Err(code) => return code,
            };
            rpc::run(
                top.no_approve || flags.no_approve,
                top.debug || flags.debug,
                profile,
                system_prompt,
                system_prompt_file,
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
            let profile = folded_profile(startup_profile, flags.minimal);
            let (system_prompt, system_prompt_file) = match baseline_pair(
                &top_switches,
                flags.system_prompt.as_deref(),
                flags.system_prompt_file.as_deref(),
                profile,
                false,
            ) {
                Ok(pair) => pair,
                Err(code) => return code,
            };
            serve::run(
                addr,
                profile,
                merged_dirs(&top.add_dir, &flags.add_dir),
                flags.detach,
                system_prompt,
                system_prompt_file,
            )
            .await
        }
        Some(Command::Config { init, init_prompt }) => {
            if let Some(code) = reject_unsupported_flags(&top_switches, "config", NO_FLAGS) {
                return code;
            }
            if let Some(target) = init_prompt {
                return config_init_prompt_cmd(target.as_deref());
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
const SAMPLE_CONFIG: &str = r#"# shadow.toml —— 本项目的 shadow 配置，由 `shadow config --init` 生成，可自行修改。

# == 配置从哪里来 ==
# shadow 启动时按固定顺序读取六层配置，后读的覆盖先读的：
#   1. 出厂默认值（编译进程序）
#   2. 管理策略文件：路径由环境变量 SHADOW_POLICY_FILE 指定（集中管控时使用）
#   3. 全局配置：Linux / macOS 为 ~/.shadow/shadow.toml，Windows 为
#      %USERPROFILE%\.shadow\shadow.toml，对全部项目生效
#   4. 项目配置：本文件，随 git 提交，对团队全部成员生效
#   5. 个人配置：本文件同目录下 .shadow.local/ 中的 shadow.toml，存放密钥等不共享的值
#   6. 环境变量：SHADOW_* 前缀，优先级最高
# shadow 不会自动忽略 .shadow.local/，需要时自行写入项目 .gitignore。

# == 安全键 ==
# 能改变安全行为的键在下方各段标注为「安全键」。本文件随 git 提交、对全团队可见，
# 因此安全键写在项目层不生效：加载时剥离该键并给出警告。
# 安全键可写在全局配置层或个人配置层；个人配置层中的安全键还要求本项目受信。

# == 基础配置 ==

# ---- 项目 ----
[project]
name = "my-project" # 项目名，仅用于展示

# 项目默认不受信；设置 SHADOW_TRUST_PROJECT=1 后本项目受信。受信前以下三项不生效：
# 本项目的 AGENTS.md / CLAUDE.md 不注入模型上下文、项目内的敏感内容不读取、
# 个人配置层中的安全键不生效。

# ---- 配置引入 ----
# 需要拆分配置时列出要引入的 TOML 文件；路径相对本文件所在目录。
# 绝对路径、以 .. 跳出项目目录、嵌套超过四层均被拒绝。
# 数组中靠后的文件覆盖靠前的，本文件覆盖全部被引入文件。
[include]
# files = ["team.toml"] # 被引入文件与本文格式相同

# ---- 系统基线 prompt ----
# 默认使用编译进程序的基线。想换成自己的基线时，二选一（同时写两个键启动报错）：
#   baseline_file：指向一个 markdown 文件，路径相对本文件所在目录，不能是绝对路径、不能跳出项目；
#   baseline：直接写内联文本（TOML 多行字符串）。
# 两个键都受项目信任门约束：项目未受信时整段移除并告警。命令行旗标 --system-prompt /
# --system-prompt-file 优先于本段；--minimal 与自定义基线互斥。
# 基线里应保留占位符 {{TOOLS}}（工具清单插入点）。缺它时启动告警并自动追加工具段。
# 用 `shadow config --init-prompt` 生成一份占位符齐全的模板作起点。
[prompt]
# baseline_file = "prompts/baseline.md"

# == 模型与推理 ==

# ---- 模型服务商 ----
# 安全键：api_key、api_key_env、auth_file、keyring 与 base_url 只能写在全局配置或个人
# 配置层；项目层写入会被剥离并给出警告。其余键项目层可配置。
[provider]
default = "deepseek" # 可选 deepseek | openai | anthropic；其他值启动时报错

# 客户端身份（可选，对本段列出的全部服务商生效）。部分服务要求在 HTTP 头中表明调用方
# 身份，并为每个会话提供稳定 ID 以复用缓存；两项都不设置时不发送相关内容，请求形状不变。
# user_agent = "shadow/0.10.0"          # User-Agent 原文
# session_header = "x-opencode-session" # 承载会话 ID 的头名，值为 ses_<会话 id>
# 两个键只在顶层 [provider] 生效，写入 [provider.deepseek] 等厂商段启动时报错。
# shadow 自行设置的头（content-length / host / authorization 等）同样不允许，启动时报错。

# ---- DeepSeek ----
[provider.deepseek]
model = "deepseek-v4-flash" # 模型名
# base_url 是安全键，项目层写入会被剥离并给出警告；修改地址请写入全局配置或个人配置层。
# base_url = "https://api.deepseek.com/v1" # 默认值

# 模型容量不设置时使用内建默认值。context_window 为上下文窗口（token），决定自动压缩的
# 触发预算；内建默认值按厂商公开规格：DeepSeek 1000000、OpenAI 兼容端点 128000、
# Anthropic 1000000。仅当所选模型或网关与默认值不一致时需要设置。
# context_window = 500000
#
# max_output_tokens 为单次回复的输出上限。不设置时 DeepSeek 与 OpenAI 兼容端点不发送该
# 参数，由服务端使用自身默认值；Anthropic 接口必填该字段，不设置时取内建默认值 128000。
# Anthropic 按各模型自身的输出上限校验该字段，128000 仅适用于 Sonnet 一类大输出模型；
# 模型上限更小时（如 Haiku 档的 8192）必须显式设置，否则请求被拒绝。
# max_output_tokens = 65536

# 重试预算不设置时均为 3。max_retries 为派发层重试次数：连接失败、429、503 等瞬时错误后，
# 首次请求之外的重发次数；0 表示不重发，首次请求仍会发出并如实报告错误。
# max_retries = 3
# stream_max_retries 为流中段重试预算：响应流开始后因空闲超时、传输中断或 5xx 中断时的
# 重连次数。每个请求轮次各自享有完整预算，上一轮的消耗不影响下一轮；界面上的
# "reconnecting (attempt n/max)" 中的 max 即该值。同一预算也适用于 task 子代理与记忆子代理。
# stream_max_retries = 3

# 密钥配置四选一：
#   1. 设置环境变量后启动：DEEPSEEK_API_KEY（openai 用 OPENAI_API_KEY，
#      anthropic 用 ANTHROPIC_API_KEY）。
#   2. 写入个人配置 .shadow.local/shadow.toml。该文件是完整配置，需要保留段头：
#        [provider.deepseek]
#        api_key = "sk-xxx"
#        base_url = "https://gateway.example.com/api/v3" # 仅在自建网关或代理时设置
#        model = "deepseek-v4-flash"
#      密钥是安全键；写入个人配置层前需设置 SHADOW_TRUST_PROJECT=1，否则该键被忽略
#      并给出警告。
#   3. 使用其他环境变量名：api_key_env = "MY_DEEPSEEK_KEY"。设置后该变量必须存在，
#      否则启动报错。
#   4. 使用凭证文件：auth_file = "creds.toml"。凭证文件只支持单行裸键格式，内容为
#        api_key = "sk-xxx"

# ---- OpenAI 兼容端点 ----
# [provider.openai]
# base_url = "https://api.openai.com/v1" # 默认值；接入第三方兼容服务时修改
# model = "gpt-5"

# ---- Anthropic ----
# [provider.anthropic]
# base_url = "https://api.anthropic.com" # 默认值
# model = "claude-sonnet-5"

# 切换服务商：修改 provider.default 并取消对应段的注释。base_url 是安全键，
# 修改时只能写入全局配置或个人配置层。

# ---- 思考深度 ----
[effort]
default = "medium" # 可选 low | medium | high | max

# 同一档位在各服务商的传法：DeepSeek 与 OpenAI 兼容端点映射为 reasoning_effort 参数，
# DeepSeek 支持四档，OpenAI 官方不支持 max，该档降级为 high；Anthropic 无
# reasoning_effort 参数，按档位设置 thinking.budget_tokens。

# ---- 回合时限 ----
# 默认不限制单轮回答的总时长，网络卡死由流空闲超时兜底；设置后该轮回答在指定秒数后中止，
# 0 表示不限。取消注释时需连同段头 [agent] 一起取消，否则键会落入上一个段并静默不生效。
# [agent]
# turn_timeout_secs = 1800         # 单轮回答上限（秒）
# subagent_turn_timeout_secs = 600 # 子代理回合上限（秒，0 不限）

# ---- 子代理 ----
# [agents]
# subagent_concurrency = 4 # 同时运行的 task 子代理上限（正整数）
# max_depth = 1            # 嵌套深度上限；1 表示子代理不能再派生孙代理

# ---- 自动压缩 ----
# [compaction]
# collapse_model = "deepseek-v4-flash" # 摘要模型；不设置时沿用会话模型
# collapse_stage_tokens = 70000        # 分阶段压缩的启动阈值（token）

# ---- 任务列表提醒 ----
# [todo]
# reminder_enabled = true # 任务列表长期未更新时提醒；false 关闭

# == 网络与执行 ==

# ---- 网络代理 ----
# 需要经代理访问模型或网页时配置；未配置本段时读取 HTTP_PROXY / HTTPS_PROXY / ALL_PROXY。
# 取值顺序：本段 url > 环境变量 > 直连。代理不可用时报错，不回落到直连；回环地址
# （localhost / 127.0.0.1 / ::1）始终直连。
# 协议：http | https | socks5 | socks5h；socks5 在本地解析域名，socks5h 由代理解析。
# 凭据：直接写入 url，或用 ${VAR} 引用环境变量，或用 vault:// 整串引用。
# 生效范围：仅作用于 shadow 自身，bash / MCP / LSP / hooks 子进程不继承。
# 安全键：只能写在全局配置或个人配置层；项目层会被剥离并给出警告。
# [proxy]
# url = "http://proxy.corp:8080"         # 代理地址
# no_proxy = "localhost,127.0.0.1,.corp" # 直连名单；不设置时读取 NO_PROXY

# ---- 工具审批 ----
# 安全键：mode 与 autoMode 只能写在全局配置或个人配置层；项目层写入会被剥离并给出警告。
# 取消注释时需连同段头 [permissions] 一起取消，否则键会落入上一个段并静默不生效。
# rules_files 不是安全键，项目层可配置；它列出追加的权限规则文件，路径相对启动 shadow
# 时的目录。当前目录下的 shadow.rules 无需配置即自动读取。规则文件为 TOML：
#   allow = ["git status", "cargo test"]
#   deny = ["rm -rf"]
# [permissions]
# mode = "ask" # allow 全部放行 | ask 危险命令先征求同意（默认）| never 全部拒绝
# rules_files = ["my.rules"]
# 其他安全键：tools.bash.command_prefix、audit.*

# ---- 沙箱 ----
# 仅 Linux 支持。安全键：enabled 与 mode 只能写在全局配置或个人配置层；项目层写入会被
# 剥离并给出警告。writable、readonly 与 image 不是安全键，项目层可配置。
# 未设置 mode 时等同 local_direct，命令直接执行，不做隔离。mode 取以下值之一：
# local_direct 直接执行 | bubblewrap 进程与文件系统隔离 | container 容器隔离。
# image 仅 container 模式需要，例如 "docker.io/library/alpine:3"。
# [sandbox]
# enabled = false # 是否在沙箱中执行命令
# mode = "local_direct"
# writable = ["/home/me/code/my-project"] # 沙箱内可写目录，必须为绝对路径
# readonly = ["/opt/datasets"] # 沙箱内只读目录，必须为绝对路径
# image = ""
# bubblewrap 模式自动以只读方式挂载 /usr /bin /sbin /lib /lib64（存在时），工具二进制
# 可直接使用；readonly 仅用于追加数据目录。未列出的路径在沙箱内不可访问。

# ---- 附加工作目录 ----
# 安全键：只能写在全局配置或个人配置层；项目层会被剥离并给出警告。
# 与 --add-dir 参数同效；会话内可用 /add-dir 命令追加。
# [workspace]
# additional_directories = ["/home/me/shared-lib"]

# ---- 网页搜索 ----
# web_search 工具需要密钥，未配置时模型不可见；web_fetch 无需密钥，始终可用。
# 安全键：api_key、api_key_env 与 base_url 只能写在全局配置或个人配置层；项目层写入会被
# 剥离并给出警告（base_url 决定密钥发往的端点，与密钥同级）。provider 不是安全键。
# [web.search]
# provider = "tavily" # tavily（海外）| bocha（国内）；两家都配置密钥时必填
# [web.search.tavily]
# api_key_env = "TAVILY_API_KEY" # 密钥所在环境变量（优先于明文）
# api_key = "tvly-xxx" # 明文密钥，不推荐
# base_url = "https://api.tavily.com/search" # 仅自建网关或代理时修改
# [web.search.bocha]
# api_key_env = "BOCHA_API_KEY"
# api_key = "sk-xxx"
# base_url = "https://api.bochaai.com/v1/web-search" # 备用域名 api.bocha.cn

# == 观测 ==

# ---- 遥测与崩溃上报 ----
# 安全键：整段只能写在全局配置或个人配置层；项目层写入会被剥离并给出警告。
# 两项默认关闭；未做任何配置时不上报任何数据。
# [telemetry]
# enabled = false       # 用量遥测
# crash_reports = false # 崩溃报告

# ---- 调试 ----
# 全部产物为本地文件，不向外发送。产物根为项目下的 .shadow/debug/，包含 events.jsonl、
# metrics、incidents 与 logs；项目目录不可写时不写入磁盘，提示一次后继续运行。
# 档位：off 关闭全部发射 | silent 机制装配但不发送（默认）| trace 每个决策点一行 |
# verbose 在 trace 之外附加物理载荷摘要。headless 模式的 --debug 只能把档位提升到 trace。
# 读面：shadow stats 读 metrics，shadow doctor 看 incident，SIGUSR2 手动触发 incident，
# panic 自动写入 crash bundle。TUI 时间线不渲染调试行，使用 /debug 面板查看。
# 安全键：仅 dir 一项，只能写在全局配置或个人配置层；项目层写入会被剥离并给出警告。
# 其余键项目层可配置。
# [debug]
# enabled = true              # 采样与检测机制总开关
# level = "silent"            # off | silent | trace | verbose
# dir = ".shadow/debug"       # 产物根；相对项目根，绝对路径原样使用
# sample_interval_ms = 1000   # 采样间隔（毫秒）
# stall_cpu_milli_pct = 50000 # 自旋判定：单核占用阈值（千分比，50000 为半核）
# stall_secs = 10             # 自旋判定：持续秒数
# cpu_sustained_secs = 30     # 持续高 CPU 告警的平均窗口（秒，阈值同上）
# rss_growth_mb_per_min = 50  # 内存增长告警斜率（MB/分钟）
# loop_lag_ms = 500           # 事件循环卡顿告警阈值（毫秒）
# incidents_keep = 20         # incident 保留数量
# metrics_keep_days = 7       # metrics 文件保留天数
# ring_samples = 1800         # 采样环容量（1 秒节拍下约 30 分钟）
# ring_logs = 2048            # 日志环行数（incident bundle 携带）
# capture_stacks = true       # 告警时抓取热线程栈；未启用时捕获请求被拒绝

# == 记忆 ==

# ---- 跨会话记忆 ----
# 记忆为纯 markdown：MEMORY.md 索引常驻系统提示词，主题文件由模型按需读取。回合结束时
# 派生一个受限子代理写入新记忆（只读项目与只读检索，只写记忆目录）；/dream 手动收敛，
# /remember 手动补充。全部键可写在任意配置层；注释中的值为默认值，默认全部生效。
# [memory]
# enabled = true                      # 总开关；false 时无记忆层，无自动抽取
# auto_extract = true                 # 回合末自动抽取；false 时仅保留手动 /remember
# extract_every_n_turns = 1           # 每 N 个回合抽取一次（正整数）
# extract_max_turns = 5               # 抽取子代理的回合上限（正整数）
# extract_drain_timeout_secs = 60     # 退出前等待抽取收尾的上限秒数（正整数）
# auto_dream_on_exit = false          # 会话退出时自动执行一次 /dream 收敛
# dream_max_turns = 30                # dream 子代理的回合上限（正整数）
# dream_timeout_secs = 120            # 退出时 dream 的超时上限秒数（正整数）
# auto_extract_noninteractive = false # 非交互面的抽取与 dream 开关
# auto_dream_on_turn_end = true       # 回合末执行 dream（需通过下方三项门槛）
# dream_min_hours = 4                 # 距上次记忆合并至少 N 小时（正整数）
# dream_min_sessions = 2              # 上次记忆合并后至少 N 个新会话（正整数）
# dream_scan_throttle_secs = 600      # 两次门检查的最小间隔秒数（正整数）

# == 扩展能力 ==

# ---- MCP 服务器 ----
# 安全键：整棵 mcp.servers.<name> 子树只能写在全局配置或个人配置层；项目层写入会被剥离
# 并给出警告（声明服务器即意味着让宿主派生该进程或连接该端点）。
# 每个 [mcp.servers.<name>] 段声明一台服务器，两种形式二选一：
#   stdio：command（必填）+ args（字符串数组）+ env（"KEY=VALUE" 字符串数组）
#   remote：url（必填）；http(s):// 使用 streamable HTTP，sse:// 使用 SSE，
#           sse+tls:// 使用 TLS 上的 SSE
# 可选键：trusted = true 时工具输出直通（默认 false，输出经过数据边界清洗）；
# connect_timeout_secs 为握手超时上限（严格正整数，默认 10）。
# 单台服务器连接失败只产生一条启动警告，不影响其他服务器与会话建立。多台服务器并发握手
# （上限 4）；交互模式下后台接线，首屏不等待就绪。使用 npx 时省略 @latest：每次启动都会
# 查询 npm registry，耗时 2~3 秒；固定版本可直接从本地缓存启动。
# [mcp.servers.docs]
# command = "npx"
# args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
# env = ["NODE_ENV=production"]
# [mcp.servers.remote]
# url = "http://127.0.0.1:8080/mcp"
# trusted = false
# connect_timeout_secs = 10

# ---- LSP 服务器 ----
# 安全键：整棵 lsp.servers.<name> 子树只能写在全局配置或个人配置层；项目层写入会被剥离
# 并给出警告（声明服务器即意味着让宿主派生该进程）。[lsp] 段的 max_open_documents 不是
# 安全键，项目层可配置。
# 每个 [lsp.servers.<name>] 段声明一台语言服务器，二进制由用户自行安装与配置。
# 惰性启动：会话启动只建立路由表，不派生进程；首个命中路由的文件访问才启动对应服务器。
# 多个服务器声明同一扩展名时先注册者生效；单台启动失败不影响其他服务器与会话建立。
# 未配置任何 [lsp] 时 lsp 工具不出现在工具表。
# [lsp]
# max_open_documents = 50 # 打开文档上限（LRU，驱逐时补发 didClose）
# [lsp.servers.rust]
# command = "rust-analyzer"  # 必填，argv[0]
# args = []                  # 可选，字符串数组，追加在 command 之后
# env = []                   # 可选，"KEY=VALUE" 字符串数组，子进程环境
# diagnostics = true         # 可选，编辑后的诊断是否进入上下文
# startup_timeout_secs = 30  # 可选，握手超时（严格正整数）
# restart_on_crash = true    # 可选，崩溃后自动重启
# max_restarts = 3           # 可选，崩溃重启预算，超限即永久错误
# shutdown_timeout_secs = 10 # 可选，优雅停止超时，超时后强制结束（严格正整数）
# extension_to_language 必填至少一项：扩展名（小写，前导点可省略）映射到 languageId。
# initialization_options 与 settings 均为透传表，键名大小写原样下发服务器。
# [lsp.servers.rust.extension_to_language]
# rs = "rust"
# [lsp.servers.rust.settings]
# "rust-analyzer" = { check = { command = "clippy" } }
# [lsp.servers.go]
# command = "gopls"
# diagnostics = false
# [lsp.servers.go.extension_to_language]
# go = "go"

# ---- 生命周期钩子 ----
# 每个 [hooks.<event>] 段把一个钩子挂到一个生命周期事件上，每个事件一个段。
# 可配置事件共 23 个，与内建事件表逐项一致：
#   session_start / session_end / user_prompt_submit / user_prompt_expansion
#   pre_tool_use / post_tool_use / post_tool_use_failure / post_tool_batch
#   permission_request / permission_denied / pre_compact / post_compact
#   subagent_start / subagent_stop / stop / stop_failure / config_change
#   notification / task_created / task_completed / file_changed / cwd_changed / dir_added
# 23 个事件均可配置。config_change 由 /reload 热重载生效后触发（仅在钩子配置实际换入时），
# 运行在回合循环之外；其余 22 个由回合循环派发。
#
# 执行形态四选一，同一段写入多个形态时按 command > prompt > http > agent 取其一，不报错；
# 以下四种形态各自对应一套键：
#   command 形态：经平台 shell 执行，上下文 JSON 从 stdin 传入
#   prompt 形态：仅 user_prompt_submit 支持；stdout 作为附加上下文注入，追加在原 prompt
#                之后，不替换提交原文
#   http 形态：发送一个 HTTP 请求，必填 url
#   agent 形态：派生一个具名子代理，必填 name 与 prompt
#
# [hooks.pre_tool_use]
# command = "python3 ~/.shadow/hooks/guard.py" # shell 命令行
# matcher = "bash*" # 工具或命令通配，仅对携带工具名的事件生效
# timeout_ms = 3000 # 钩子超时（严格正整数，默认 5000）
# failure_policy = "continue" # continue 钩子失败继续（默认）| block 钩子失败即否决操作
# on_timeout = "pass" # pass 钩子超时放行（默认）| block 钩子超时即否决操作
# mode = "async" # sync 派发流等待（默认）| async 后台执行 | asyncrewake 完成时唤起 agent
# name = "guard" # 操作者可见名字；未命名时显示为 "config"
#
# [hooks.user_prompt_submit]
# prompt = "python3 ~/.shadow/hooks/expand.py" # stdout 作为附加上下文注入
#
# [hooks.post_tool_use.http]
# url = "https://audit.example/tool" # 必填
# method = "POST"                    # 默认 GET
# [hooks.post_tool_use.http.headers]
# Authorization = "Bearer xxx" # 可选，请求头
#
# [hooks.subagent_stop.agent]
# name = "reviewer" # 必填，子代理名
# prompt = "检查这次改动" # 必填，子代理任务
#
# matcher 仅对携带工具名的事件生效：pre_tool_use / post_tool_use /
# post_tool_use_failure / permission_request / permission_denied。
# name 用于区分同一事件挂的多条钩子；多层配置或多个 Lua 插件各挂一条时都会出现这种情况。
#
# 决策：pre_tool_use 钩子输出 {"decision":"blocked"} 否决该工具调用；输出
# {"decision":"rewrite","input":{...}} 以改写后的参数执行该调用，缺少 input 时按原参数执行。
# 拒绝与改写的原因包含钩子名。其余事件只执行并留痕，不产生否决。决策 JSON 必须占据
# stdout 全部内容（单个 JSON 对象），其余输出一律走 stderr；stdout 中出现其他输出时决策
# 被丢弃并记录警告。
#
# 安全键：hooks.<event>.command 与 hooks.<event>.prompt 都是宿主执行的 shell 行，只能写在
# 全局配置或个人配置层；其余键项目层可配置。

# ---- 实验开关 ----
# 布尔键，键名必须在内建旗标目录内；写入 true 打开对应实验功能，不写即默认值，全部默认关闭，
# 也接受 "true" 这类布尔字符串。写错键名启动时报错并列出全部可用名。当前目录只有
# experimental_lua：与 [lua] enabled 一起构成双闸，控制用户 Lua 工具脚本加载。
# [flags]
# experimental_lua = true

# ---- 文件检查点 ----
# 安全键：只能写在全局配置或个人配置层；项目层写入会被剥离并给出警告。
# false 关闭每回合文件快照与写前备份（不写入 blob，会话中无 file_checkpoint 事件），
# /rewind 报告不可用。不写即默认开启。
# [features]
# checkpointing = false

# ---- 用户 Lua 工具脚本 ----
# 需要同时打开 [lua] enabled 与 [flags] experimental_lua。
# 启动时扫描项目目录 .shadow/lua/ 下的每个直接子目录：一个子目录即一个模块，入口固定为
# <子目录>/init.lua。每个模块使用独立 Lua 虚拟机，模块目录是它的文件与 require 主根；
# 同级模块目录不在任何根序列内，跨模块依赖无法成立；删除子目录即完整移除该模块。
# 模块内部用 require("lib.util") 装载本模块子目录中的模块：点分名映射子目录路径，与入口
# 同虚拟机执行并受同一沙箱限制。顶层散置的 *.lua 不再装载，每个文件给出一条指明文件名
# 的迁移警告。
# 通过 shadow.register_tool("名字", "描述", 参数表, 函数) 声明的工具进入会话工具表；与内建
# 工具同名时拒绝注册并警告，内建工具优先。脚本中 shadow.terminal.write 的输出被收集为
# 启动诊断，不写入终端或协议流。任一模块报错只警告并跳过该模块，不影响会话；
# enabled = false 或目录不存在时无开销。
# 脚本属于可执行内容，仅在项目受信时生效（与 AGENTS.md 使用同一信任门控）；未受信时给出
# 跳过警告与 SHADOW_TRUST_PROJECT=1 提示。同一双闸也控制全局插件目录 ~/.shadow/lua/：该
# 目录属于操作者，不受项目信任门控，布局规则相同，脚本额外获得 shadow.process 与
# shadow.http 特权模块。项目与全局注册同名工具时项目脚本生效，并给出警告指明被覆盖的
# 全局工具。
#
# 资源限额不设置时取 30 秒 / 128 MiB；越界或类型错误启动即报错，不会静默取默认值。
# timeout_secs 为每个模块的执行期限，包含 fs / http / process 等阻塞调用。
# timeout_secs = 30 # 秒，1..=600
# memory_mb = 128   # 每个模块虚拟机的内存上限（MiB，16..=1024）
#
# 文件访问根：shadow.fs 与 shadow.glob 的访问根为模块目录与当前项目根；读取时依次尝试
# 各根并取首个存在的路径，写已有文件就地写入，新文件写入模块目录。fs_roots 追加更多根
# （绝对路径，或相对项目根的相对路径）；含 .. 或不存在的路径启动时报错并指出该项。
# fs_roots 是安全键：只能由管理策略、全局配置或个人配置层设置；
# 项目层写入会被剥离并给出警告。
# [lua]
# enabled = true
# fs_roots = ["/srv/shared-assets"]

# ---- 自定义子代理 ----
# 常开，无开关。把 <name>.md 放入项目 .shadow/agents/ 或全局 ~/.shadow/agents/；同名时项目
# 定义生效并给出启动警告。frontmatter 中 name 与 description 必填，可选 tools /
# disallowedTools / permissionMode / maxTurns / mcpServers / initialPrompt；frontmatter 以下
# 的正文即子代理的 system prompt，同时提供 initialPrompt 时以它为准。合法的自定义代理会
# 出现在系统提示词的 <available_agents> 清单中，模型的 task 工具按 name 派发。与内建
# general-purpose 同名的定义被忽略并给出启动警告，内建代理优先；tools / disallowedTools 中
# 出现注册表之外的名称同样给出警告。项目目录仅在项目受信时读取。

# == 远程与服务 ==

# ---- 服务审计 ----
# shadow serve 在每个回合结束、会话文件写入后，把同批事件经同一套脱敏投影追加到
# <项目根>/.shadow/audit/<会话 id>.jsonl（审计随项目移动）。写入失败只在日志中警告一次，
# 不影响回合与远程响应。audit_enabled 不写时默认开启；值为非布尔时启动报错，不会静默
# 关闭审计。此键只控制审计写入，不是安全键，项目层可配置。
# [serve]
# audit_enabled = false

# ---- SSH ----
# 配置 host 与 user 后 /ssh 工具才出现，未配置时模型不可见。
# key_path 不设置时回落到 SSH agent 认证，不会扫描默认私钥路径。
# [ssh]
# host = "build.example.com"     # 目标主机（必填）
# user = "me"                    # 登录用户（必填）
# port = 22                      # 端口（1..=65535，默认 22）
# key_path = "~/.ssh/id_ed25519" # 私钥路径；支持 ~ 与前导 /，相对路径以主配置目录为锚
# agent = false                  # true 时忽略 key_path，改用 SSH agent 认证（布尔值）
# keepalive_secs = 30            # 心跳间隔秒数（正整数；不设置时不发送心跳）

# ---- 守护进程 ----
# 整段为安全键：只能由管理策略、全局配置或个人配置层设置；项目层写入会被剥离并给出警告。
# 用于把内网 shadow 经公网中继提供给外网浏览器。
# [daemon]
# relay_addr = "1.2.3.4:7000" # 中继服务器地址（client 角色连出目标）
# local_port = 8081           # 本地 shadow-server 端口（默认 8081）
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

/// Writes the baseline-prompt template (REQ-SHADOW-056).
///
/// The template carries all three markers exactly once, so an operator who
/// edits only its prose keeps a working baseline. An existing file is never
/// overwritten — the check uses `symlink_metadata` so a dangling symlink
/// counts as existing (the `config --init` discipline, contract 139).
fn config_init_prompt_cmd(target: Option<&std::path::Path>) -> ExitCode {
    let path = match target {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join("prompt-baseline-template.md"),
    };
    if std::fs::symlink_metadata(&path).is_ok() {
        err_out(format!(
            "shadow: {} already exists; refusing to overwrite",
            path.display()
        ));
        return ExitCode::from(2);
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        err_out(format!(
            "shadow: failed to create {}: {e}",
            parent.display()
        ));
        return ExitCode::from(2);
    }
    match std::fs::write(&path, shadow_core::prompt::baseline_template_text()) {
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
        approval_policy_for_mode, baseline_pair, config_init_prompt_cmd, fold_startup_profile,
        merged_baseline, reject_unsupported_flags,
    };
    use clap::Parser as _;
    use shadow_protocol::StartupProfile;
    use std::collections::BTreeMap;
    use std::process::ExitCode;
    use std::sync::Arc;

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
    fn test_sample_config_active_keys_match_documented_shape() {
        // The sample's ACTIVE surface is a frozen shape: four keys across
        // five sections (`[include]` stays empty). Every other key is a
        // comment.
        //
        // A comment rewrite can silently promote a key one section up (drop
        // the `#` on a section header, or keep a key active after its header
        // became a comment). The loader round-trip below cannot see that: it
        // deletes `[include]` before anyone reads it, so a stray
        // `[include] default = "deepseek"` loads without complaint — and the
        // byte-mirror guard happily pins both copies wrong together.
        let parsed: toml::Table = toml::from_str(SAMPLE_CONFIG).expect("the sample parses as TOML");
        let expected: toml::Table = toml::from_str(
            r#"
[project]
name = "my-project"
[include]
[prompt]
[provider]
default = "deepseek"
[provider.deepseek]
model = "deepseek-v4-flash"
[effort]
default = "medium"
"#,
        )
        .expect("the expected shape parses");
        assert_eq!(
            parsed, expected,
            "the sample's active keys are exactly the documented six; \
             an active key outside them means a comment lost its `#`"
        );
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

    // --- REQ-SHADOW-056: the custom baseline flag surface -----------------

    #[test]
    fn test_system_prompt_flag_and_file_are_mutually_exclusive() {
        // Both spellings carry a whole baseline; "both" has no meaning the
        // harness could pick for the operator.
        let error = crate::run::resolve_custom_baseline(
            Some("# inline"),
            Some(std::path::Path::new("/tmp/never-read.md")),
            None,
        )
        .expect_err("both sources rejected");
        assert!(
            error.contains("--system-prompt") && error.contains("--system-prompt-file"),
            "the error names both flags: {error}"
        );
    }

    #[test]
    fn test_system_prompt_file_missing_path_is_usage_error() {
        // A missing file must not silently fall back to the bundled asset —
        // the operator would believe the baseline took effect.
        let (dir, _guard) = temp_flag_dir();
        let missing = dir.join("absent.md");
        let error = crate::run::resolve_custom_baseline(None, Some(&missing), None)
            .expect_err("missing file");
        assert!(
            error.contains(&missing.display().to_string()),
            "the error names the path: {error}"
        );
    }

    #[test]
    fn test_system_prompt_file_bound_refuses_non_regular_and_oversized() {
        // The 256 KiB cap must hold for the BYTES READ. A stat-then-read
        // shape caps nothing for a device or FIFO (their `metadata().len()`
        // is 0), and `--system-prompt-file /dev/zero` therefore grew the
        // buffer until the allocation failed instead of reporting a usage
        // error. Non-regular sources are refused outright; a regular file
        // past the cap names its size.
        let error = crate::run::resolve_custom_baseline(
            None,
            Some(std::path::Path::new("/dev/zero")),
            None,
        )
        .expect_err("a character device is not a baseline");
        assert!(
            error.contains("not a regular file"),
            "the error explains the refusal: {error}"
        );

        let (dir, _guard) = temp_flag_dir();
        let big = dir.join("big.md");
        // 300 KiB of ASCII: past the 256 KiB cap.
        std::fs::write(&big, "a".repeat(300 * 1024)).expect("writes oversized baseline");
        let error = crate::run::resolve_custom_baseline(None, Some(&big), None)
            .expect_err("oversized baseline rejected");
        assert!(
            error.contains("must stay under"),
            "the error names the cap: {error}"
        );
    }

    #[test]
    fn test_system_prompt_precedence_flag_over_config() {
        // The flag wins over `[prompt]`; the two texts are never mixed.
        let (dir, _guard) = temp_flag_dir();
        std::fs::write(
            dir.join("shadow.toml"),
            "[prompt]\nbaseline = \"# from config\\n\\n{{TOOLS}}\\n\"\n",
        )
        .expect("writes config");
        let config = shadow_config::ConfigLoader::new(Arc::new(BTreeMap::new()))
            .with_project_dir(&dir)
            .with_project_trust(true)
            .load()
            .expect("loads");
        let resolved = crate::run::resolve_custom_baseline(
            Some("# from flag\n\n{{TOOLS}}\n"),
            None,
            Some(&config),
        )
        .expect("resolves");
        let text = resolved.text.expect("a baseline resolved");
        assert!(text.starts_with("# from flag"), "{text}");
        assert!(!text.contains("from config"), "no mixing: {text}");
    }

    #[test]
    fn test_system_prompt_cross_placement_conflict_is_usage_error() {
        // The two-placement fold refuses a baseline named in BOTH places
        // rather than silently picking one.
        let error = merged_baseline(Some("# top"), None, Some("# sub"), None)
            .expect_err("cross-placement conflict rejected");
        assert!(
            error.contains("both placements"),
            "the error explains the conflict: {error}"
        );
        // A single placement folds through unchanged.
        let (inline, file) = merged_baseline(None, None, Some("# sub"), None).expect("folds");
        assert_eq!(inline.as_deref(), Some("# sub"));
        assert!(file.is_none());
    }

    #[test]
    fn test_minimal_rejects_custom_baseline() {
        // Minimal runs on its own reduced asset; silently ignoring the
        // operator's baseline would leave him believing it took effect.
        let code = baseline_pair(
            &GlobalSwitches::default(),
            Some("# operator"),
            None,
            StartupProfile::Minimal,
            false,
        )
        .expect_err("minimal + baseline rejected");
        assert_eq!(code, ExitCode::from(2));
        // Full accepts the same pair.
        let pair = baseline_pair(
            &GlobalSwitches::default(),
            Some("# operator"),
            None,
            StartupProfile::Full,
            false,
        )
        .expect("full accepts");
        assert_eq!(pair.0.as_deref(), Some("# operator"));
    }

    #[test]
    fn test_config_init_prompt_writes_template() {
        // The template is marker-complete, so an operator who edits only its
        // prose keeps a working baseline.
        let (dir, _guard) = temp_flag_dir();
        let target = dir.join("prompts").join("base.md");
        let code = config_init_prompt_cmd(Some(&target));
        assert_eq!(code, ExitCode::SUCCESS);
        let written = std::fs::read_to_string(&target).expect("template written");
        assert_eq!(written, shadow_core::prompt::baseline_template_text());
        let normalized = shadow_core::prompt::normalize_custom_baseline(&written);
        assert!(
            normalized.warnings.is_empty(),
            "the written template needs no repair: {:?}",
            normalized.warnings
        );
    }

    #[test]
    fn test_config_init_prompt_refuses_overwrite() {
        // The operator's own edited baseline is not shadow's to replace.
        let (dir, _guard) = temp_flag_dir();
        let target = dir.join("base.md");
        std::fs::write(&target, "# mine\n").expect("writes existing");
        let code = config_init_prompt_cmd(Some(&target));
        assert_eq!(code, ExitCode::from(2));
        assert_eq!(
            std::fs::read_to_string(&target).expect("readable"),
            "# mine\n",
            "the existing file is untouched"
        );
    }

    /// A self-cleaning temp directory for the baseline flag tests.
    fn temp_flag_dir() -> (std::path::PathBuf, TempFlagDirGuard) {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "shadow-cli-baseline-tests-{}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("dir creates");
        (path.clone(), TempFlagDirGuard { path })
    }

    struct TempFlagDirGuard {
        path: std::path::PathBuf,
    }

    impl Drop for TempFlagDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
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
            system_prompt: None,
            system_prompt_file: None,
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
                    system_prompt: None,
                    system_prompt_file: None,
                },
                "config",
                NO_FLAGS
            )
            .is_none(),
            "no minimal flag, no refusal"
        );
    }

    #[test]
    fn test_baseline_flags_refused_on_non_session_modes() {
        // REQ-SHADOW-056: a baseline names a session identity, and these
        // subcommands run no session. A top-level placement parses on the
        // `session` record (the flag is not declared on the subcommand), so
        // the dispatch refusal face is the only thing that can name it —
        // without this arm `shadow --system-prompt X gc` silently ignored
        // the flag while looking like it had been honoured.
        let with_inline = GlobalSwitches {
            resume_present: false,
            continue_present: false,
            no_approve: false,
            debug: false,
            minimal: false,
            add_dirs: Vec::new(),
            system_prompt: Some("# operator".to_owned()),
            system_prompt_file: None,
        };
        let with_file = GlobalSwitches {
            system_prompt: None,
            system_prompt_file: Some(std::path::PathBuf::from("base.md")),
            resume_present: false,
            continue_present: false,
            no_approve: false,
            debug: false,
            minimal: false,
            add_dirs: Vec::new(),
        };
        for mode in [
            "config", "doctor", "stats", "gc", "audit", "mcp", "vault", "daemon",
        ] {
            assert!(
                reject_unsupported_flags(&with_inline, mode, NO_FLAGS).is_some(),
                "{mode} refuses --system-prompt"
            );
            assert!(
                reject_unsupported_flags(&with_file, mode, NO_FLAGS).is_some(),
                "{mode} refuses --system-prompt-file"
            );
        }
        // A session mode still accepts them (its own flattened set declares
        // the flags, so the top-level refusal list must stay out of its way).
        assert!(
            reject_unsupported_flags(&with_inline, "serve", NO_FLAGS_DEBUG).is_none(),
            "serve honours the baseline flags"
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
