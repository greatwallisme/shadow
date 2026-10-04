//! `shadow` binary entry point (contract 009): parses and dispatches.
//!
//! All command implementations live in the library (`shadow_cli`) so
//! integration tests exercise the same dispatch path.

use std::process::ExitCode;

use clap::Parser;

use shadow_cli::Cli;

// Contract 233 (2026-10-04, user decision B): mimalloc's decay policy
// returns arena pages the system allocator ratcheted up during concurrent
// subagent work — live-observed 441MB retained (of a 520MB peak) after the
// task ended, byte-frozen at idle. Cross-platform: linux glibc + musl
// static, macOS, Windows.
#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

// The purge-delay slot in mimalloc's option enum (the sys crate binds only
// a subset of the constants; 15 is cross-checked against the bundled
// mimalloc v3 `include/mimalloc.h` and the neighboring bound constants).
const MI_OPTION_PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;

#[tokio::main]
async fn main() -> ExitCode {
    // Contract 233: immediate page purge. The default 1000ms decay held
    // 53.8MB steady in the resource soak (gate FAIL); purge_delay=0 keeps
    // the RSS at the live working set (gate PASS, 49.0MB).
    // SAFETY: `mi_option_set` is a plain runtime option store with no
    // allocation or threading preconditions; calling it before any other
    // work is the documented initialization form.
    unsafe { libmimalloc_sys::mi_option_set(MI_OPTION_PURGE_DELAY, 0) };
    let cli = Cli::parse();
    // Boxed: the dispatch future spans every mode's assembly (and their
    // task-store/retention hops) — pinning keeps it off the stack frame.
    Box::pin(shadow_cli::dispatch(cli)).await
}
