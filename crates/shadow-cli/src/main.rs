//! `shadow` binary entry point (contract 009).
//!
//! Three modes share one agent core and event model:
//! - `shadow` (bare) — interactive TUI
//! - `shadow run "<prompt>" [--json]` — one-shot headless
//! - `shadow rpc` — JSON-RPC 2.0 over stdio
//!
//! stdout keeps data; progress and interactive output go to stderr.

mod interactive;
mod rpc;
mod run;

use std::io::Write as _;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

/// shadow — a lightweight agent harness.
#[derive(Debug, Parser)]
#[command(name = "shadow", version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Resume an existing session by id (applies to run / interactive).
    #[arg(long, global = true)]
    resume: Option<String>,
}

#[derive(Debug, Subcommand)]
enum Command {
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
    },
    /// Serve JSON-RPC 2.0 over stdio.
    Rpc,
    /// Show the effective configuration (secrets redacted).
    Config,
    /// Run environment / configuration health checks.
    Doctor,
    /// Reload configuration from disk.
    Reload,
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

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        None => interactive::run(cli.resume),
        Some(Command::Run {
            prompt,
            json,
            fixture,
        }) => run::run(prompt, json, fixture, cli.resume).await,
        Some(Command::Rpc) => rpc::run().await,
        Some(Command::Config) => config_cmd(),
        Some(Command::Doctor) => doctor_cmd(),
        Some(Command::Reload) => reload_cmd(),
    }
}

/// Prints the effective redacted configuration.
fn config_cmd() -> ExitCode {
    let loader = shadow_config::ConfigLoader::system();
    match loader.load() {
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

/// Runs environment / configuration health checks.
fn doctor_cmd() -> ExitCode {
    let mut ok = true;
    let loader = shadow_config::ConfigLoader::system();
    match loader.load() {
        Ok(config) => {
            let provider = config.default_provider().unwrap_or("deepseek");
            out(format!("config: ok (default provider: {provider})"));
            if config.api_key(provider).is_some() {
                out(format!("credentials: ok ({provider} configured)"));
            } else {
                out(format!(
                    "credentials: missing API key for {provider} (set env or auth file)"
                ));
            }
        }
        Err(e) => {
            out(format!("config: error: {e}"));
            ok = false;
        }
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

/// Reloads configuration from disk.
fn reload_cmd() -> ExitCode {
    let loader = shadow_config::ConfigLoader::system();
    match loader.load() {
        Ok(_config) => {
            out("config reloaded");
            ExitCode::SUCCESS
        }
        Err(e) => {
            err_out(format!("shadow: reload failed: {e}"));
            ExitCode::from(2)
        }
    }
}
