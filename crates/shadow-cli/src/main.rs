//! `shadow` binary entry point (contract 009): parses and dispatches.
//!
//! All command implementations live in the library (`shadow_cli`) so
//! integration tests exercise the same dispatch path.

use std::process::ExitCode;

use clap::Parser;

use shadow_cli::Cli;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    // Boxed: the dispatch future spans every mode's assembly (and their
    // task-store/retention hops) — pinning keeps it off the stack frame.
    Box::pin(shadow_cli::dispatch(cli)).await
}
