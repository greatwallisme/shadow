//! Out-of-process RPC demo server (contract 022 Track B).
//!
//! Serves the JSON-RPC 2.0 protocol over stdio against a scripted harness, so
//! the integration tests can drive a real process boundary without a network.
//! This lives in `src/bin/` (not `examples/`) deliberately: the integration
//! tests spawn it via `CARGO_BIN_EXE_shadow-sdk-rpc-demo`, which requires a
//! package binary; `examples/` targets are not built by `cargo test` runs.
//!
//! `--serve` routes the same stdio lines through the [`serve`] mixed-dispatch
//! transport face instead of the serial `handle_rpc` loop (review N-9, batch
//! 4b: the cross-process consistency test drives BOTH faces with identical
//! frames and compares the responses).

use std::io::{BufRead as _, Write as _};
use std::sync::Arc;

use shadow_core::agent::ScriptedProvider;
use shadow_core::tooling::builtin_registry;
use shadow_provider::{Provider, ProviderChunk};
use shadow_sdk::{AgentHarness, gated_context, handle_rpc};

fn main() {
    let turns = vec![vec![
        ProviderChunk::Text {
            text: "hello from sdk".to_owned(),
        },
        ProviderChunk::Usage {
            prompt_cache_hit_tokens: 10,
            prompt_cache_miss_tokens: 5,
            completion_tokens: 0,
        },
    ]];
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("sdk-demo", turns));
    let registry = Arc::new(builtin_registry());
    let context = Arc::new(gated_context(std::env::temp_dir(), std::env::temp_dir()));
    let mut harness = AgentHarness::new(provider, registry, &context);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime builds");

    if std::env::args().any(|arg| arg == "--serve") {
        let harness = Arc::new(tokio::sync::Mutex::new(harness));
        let sink: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|line: &str| {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{line}");
        });
        let stdin = tokio::io::BufReader::new(tokio::io::stdin());
        runtime
            .block_on(shadow_sdk::serve(harness, stdin, sink))
            .expect("serve runs to EOF");
        return;
    }

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(response) = runtime.block_on(handle_rpc(&mut harness, trimmed)) {
            let mut out = stdout.lock();
            let _ = writeln!(out, "{response}");
        }
    }
}
