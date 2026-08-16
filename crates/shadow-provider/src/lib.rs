//! `shadow-provider` — provider capability model and LLM adapters.
//!
//! The agent core depends only on the [`Provider`] trait and
//! [`ProviderCapability`]; it never branches on vendor specifics. The first
//! adapter is DeepSeek (contract 004); OpenAI-compatible and Anthropic adapters
//! follow in contracts 021 / 028.
//!
//! # Capability-driven caching
//!
//! Each adapter declares how its upstream caches prompts (`automatic` vs
//! `explicit`) so the core can decide whether to emit cache-control markers and
//! how to read `usage` fields for hit/miss accounting.

pub mod anthropic;
pub mod capability;
pub mod chat_completions_sse;
pub mod credential;
pub mod deepseek;
pub mod error;
pub mod openai;
pub mod provider;
pub mod sse_frame;

pub use capability::{CacheControlMethod, ProviderCapability, TtlPolicy, UsageFieldMapping};
pub use credential::{
    AuthFileStore, CredentialError, CredentialResolver, EnvCredential, SecretStore,
};
pub use error::ProviderError;
pub use openai::{EffortLevel, OpenAIProvider, OpenAIProviderConfig};
pub use provider::{
    ChatMessage, ChatRequest, Provider, ProviderChunk, Streaming, ToolCall, ToolCallFunction,
};

#[cfg(test)]
mod tests {
    #[test]
    fn test_no_responses_api() {
        // The Responses API transport (the vendor `responses` endpoint) is excluded
        // from shadow (contract 004 / REQ-SHADOW-007).
        let src_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let mut hits = Vec::new();
        for entry in walk(src_dir) {
            let content = std::fs::read_to_string(&entry).expect("source readable");
            let needle = ["v1", "responses"].join("/");
            if content.contains(&needle) {
                hits.push(entry.display().to_string());
            }
        }
        assert!(hits.is_empty(), "Responses API referenced in {hits:?}");
    }

    fn walk(dir: &str) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).expect("dir readable") {
            let entry = entry.expect("entry");
            let path = entry.path();
            if path.is_dir() {
                out.extend(walk(&path.to_string_lossy()));
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
        out
    }
}
