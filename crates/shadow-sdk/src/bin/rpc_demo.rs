//! Out-of-process RPC demo server (contract 022 Track B).
//!
//! Serves the JSON-RPC 2.0 protocol over stdio against a scripted harness, so
//! the integration tests can drive a real process boundary without a network.

use std::io::{BufRead as _, Write as _};
use std::sync::Arc;

use shadow_core::agent::ScriptedProvider;
use shadow_core::tooling::builtin_registry;
use shadow_core::tools::ToolContext;
use shadow_provider::{Provider, ProviderChunk};
use shadow_sdk::{AgentHarness, handle_rpc};

fn main() {
    let turns = vec![vec![
        ProviderChunk::Text {
            text: "hello from sdk".to_owned(),
        },
        ProviderChunk::Usage {
            prompt_cache_hit_tokens: 10,
            prompt_cache_miss_tokens: 5,
        },
    ]];
    let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new("sdk-demo", turns));
    let registry = Arc::new(builtin_registry());
    let context = Arc::new(ToolContext::new(std::env::temp_dir(), std::env::temp_dir()));
    let mut harness = AgentHarness::new(provider, registry, context);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime builds");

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
        let response = runtime.block_on(handle_rpc(&mut harness, trimmed));
        let mut out = stdout.lock();
        let _ = writeln!(out, "{response}");
    }
}
