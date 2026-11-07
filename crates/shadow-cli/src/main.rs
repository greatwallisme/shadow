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

// mimalloc option slots. `libmimalloc-sys` 0.1.49 binds only a subset of
// `mi_option_t`, so the numbers are positions in the bundled mimalloc v3
// `include/mimalloc.h` enum. The layout is cross-checked against the crate's
// own `extended.rs`, which pins the neighbouring bound constants
// (`mi_option_large_os_pages = 6`, `mi_option_use_numa_nodes = 16`) and so
// fixes all three slots below; a mis-numbered slot is not silent either — the
// allocator-policy test forces the environment to re-enable eager commit and
// then reads the idle RSS and `AnonHugePages`, which only stay right if the
// slots really are the options they claim to be.
const MI_OPTION_ARENA_EAGER_COMMIT: libmimalloc_sys::mi_option_t = 4;
const MI_OPTION_PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;
const MI_OPTION_ALLOW_THP: libmimalloc_sys::mi_option_t = 43;

/// Applies the allocator's memory policy.
///
/// This must run before mimalloc initializes, not merely before the first big
/// allocation: mimalloc reads these options during its own startup and latches
/// the results (arena commit policy in `mi_arena_init`, `prctl(PR_SET_THP_DISABLE)`
/// in `_mi_prim_mem_init`), and the Rust runtime has already allocated when
/// `main` is entered. Setting them from `main` is therefore a no-op — measured:
/// the idle RSS of `shadow rpc` stayed at the default level with identical
/// numbers whether the options were set from `main` or not set at all. The
/// pre-main hooks below are what actually applies them; `main` still calls this
/// so a platform without an initializer table keeps the late-settable part
/// (`purge_delay`).
///
/// Measured on `shadow rpc` at idle (2026-11-06, 16-core linux, THP `always`),
/// `VmRSS` per build and cwd:
///
/// | build | cwd | mimalloc defaults | policy applied |
/// | ----- | --- | ----------------- | -------------- |
/// | debug | repo root | 63.3-64.4 MB | 52.3-53.3 MB |
/// | debug | `crates/shadow-cli` | 61.0-61.4 MB | 46.9-47.7 MB |
/// | release | repo root | 33.3-35.4 MB | 23.2-23.5 MB |
/// | musl static | repo root | 31.0-32.2 MB | 20.9 MB |
///
/// Where the bytes are (debug, repo root): `allow_thp = 0` alone accounts for
/// 10.9 MB, because the eagerly committed arena reserve gets backed by 2 MB
/// huge pages that are charged to RSS whole — 8192 kB `AnonHugePages` for a
/// process that allocates far less. Once THP is off the `arena_eager_commit`
/// term collapses to ~0.1 MB on linux (untouched committed pages are not
/// resident under overcommit); it stays because it stops mimalloc from
/// promising a 1 GiB reservation up front, which is the state that made the
/// huge pages resident in the first place. Both cost nothing measurable:
/// `shadow rpc` startup is unchanged within noise (66.4 ms vs 67.2 ms median
/// over 15 release runs). THP exists only on linux/android; elsewhere the third
/// call is a no-op.
extern "C" fn configure_allocator() {
    // Contract 233: immediate page purge. The default 1000ms decay held
    // 53.8MB steady in the resource soak (gate FAIL); purge_delay=0 keeps
    // the RSS at the live working set (gate PASS, 49.0MB).
    // SAFETY: `mi_option_set` stores a plain integer option; it allocates
    // nothing and has no threading preconditions, so it is safe from a
    // pre-main initializer as well as from `main`.
    unsafe {
        libmimalloc_sys::mi_option_set(MI_OPTION_PURGE_DELAY, 0);
        libmimalloc_sys::mi_option_set(MI_OPTION_ARENA_EAGER_COMMIT, 0);
        libmimalloc_sys::mi_option_set(MI_OPTION_ALLOW_THP, 0);
    }
}

// Pre-main initializer tables. Each platform runs these before `main`, which is
// the only in-process point early enough for mimalloc to see the options. The
// pointed-to function is `extern "C"`, takes no arguments, returns nothing,
// cannot unwind, and only stores plain integer values, so it is sound to hand
// its address to the platform's initializer table.
#[cfg(target_os = "linux")]
#[used]
#[unsafe(link_section = ".init_array")]
static INIT_ALLOCATOR: extern "C" fn() = configure_allocator;

/// macOS stores the same initializer table under `__DATA,__mod_init_func`.
#[cfg(target_os = "macos")]
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static INIT_ALLOCATOR: extern "C" fn() = configure_allocator;

/// The Windows CRT runs `.CRT$XCU` entries before `main`.
#[cfg(windows)]
#[used]
#[unsafe(link_section = ".CRT$XCU")]
static INIT_ALLOCATOR: extern "C" fn() = configure_allocator;

#[tokio::main]
async fn main() -> ExitCode {
    // The pre-main hook has already run on linux/macos/windows; this only keeps
    // the late-settable options applied elsewhere.
    configure_allocator();
    let cli = Cli::parse();
    // Boxed: the dispatch future spans every mode's assembly (and their
    // task-store/retention hops) — pinning keeps it off the stack frame.
    Box::pin(shadow_cli::dispatch(cli)).await
}
