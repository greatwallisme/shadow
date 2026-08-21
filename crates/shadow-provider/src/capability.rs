//! Provider capability model (HLD §7 / contract 004).
//!
//! The core reads only these fields to drive caching decisions and never
//! branches on vendor names. Adapters fill the model; `deepseek()` provides the
//! DeepSeek defaults.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Default request timeout shared by every adapter (HLD §7.8 provider
/// reliability constants).
pub const REQUEST_TIMEOUT: Duration = Duration::from_mins(1);
/// Minimum cacheable prefix for current frontier models, shared by the
/// explicit-cache adapters (Anthropic / OpenAI-compatible).
pub const MIN_CACHEABLE_TOKENS: u64 = 1024;

/// How the upstream caches the request prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CacheControlMethod {
    /// The provider caches automatically without client markers (DeepSeek).
    #[default]
    Automatic,
    /// The provider requires an explicit cache-control marker on the prompt
    /// (Anthropic); the client must place breakpoints.
    Explicit,
}

/// Cache TTL / eligibility policy for a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TtlPolicy {
    /// Minimum prefix tokens for a cache entry to be eligible.
    pub min_tokens: u64,
    /// Maximum entry age before eviction, if bounded.
    pub max_age_seconds: Option<u64>,
}

/// Mapping from the provider's usage response fields to cache hit/miss counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageFieldMapping {
    /// Provider usage field carrying cache-hit tokens.
    pub hit: String,
    /// Provider usage field carrying cache-miss tokens.
    pub miss: String,
}

impl Default for UsageFieldMapping {
    fn default() -> Self {
        Self {
            hit: "prompt_cache_hit_tokens".to_owned(),
            miss: "prompt_cache_miss_tokens".to_owned(),
        }
    }
}

/// Immutable description of one provider's cache and request behavior.
///
/// # Wire note
///
/// Serde uses `camelCase` to match the capability model naming in the PRD/HLD
/// (`controlMethod`, `minCacheableTokens`, ...).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderCapability {
    pub control_method: CacheControlMethod,
    pub min_cacheable_tokens: u64,
    pub ttl_policies: Vec<TtlPolicy>,
    pub warm_up_supported: bool,
    pub usage_field_mapping: UsageFieldMapping,
    pub invalidation_causes: Vec<String>,
    /// Whether the provider requires the thinking-mode chain of thought to be
    /// replayed on assistant tool-call messages (DeepSeek thinking mode:
    /// omitting it after a tool round is a 400). The core reads ONLY this
    /// flag to decide whether to attach `ChatMessage::reasoning_content` —
    /// never the vendor name (contract 136).
    pub reasoning_replay: bool,
}

impl ProviderCapability {
    /// Default capability for DeepSeek (contract 004).
    ///
    /// DeepSeek caches automatically with a 64-token eligibility floor, does not
    /// support explicit warm-up, and reports hits/misses via the
    /// `prompt_cache_hit_tokens` / `prompt_cache_miss_tokens` usage fields.
    #[must_use]
    pub fn deepseek() -> Self {
        Self {
            control_method: CacheControlMethod::Automatic,
            min_cacheable_tokens: 64,
            ttl_policies: vec![TtlPolicy {
                min_tokens: 64,
                max_age_seconds: None,
            }],
            warm_up_supported: false,
            usage_field_mapping: UsageFieldMapping::default(),
            invalidation_causes: vec!["prompt modified".to_owned()],
            // Thinking mode is enabled by default on DeepSeek v4 models and
            // tool-call rounds MUST replay reasoning_content (official
            // thinking-mode guide, contract 136).
            reasoning_replay: true,
        }
    }

    /// Default capability for OpenAI-compatible endpoints (contract 021).
    ///
    /// OpenAI caches automatically with a 1024-token eligibility floor, does
    /// not support explicit warm-up, and reports hits via
    /// `usage.prompt_tokens_details.cached_tokens` (miss is
    /// `prompt_tokens - cached_tokens`).
    #[must_use]
    pub fn openai() -> Self {
        Self {
            control_method: CacheControlMethod::Automatic,
            min_cacheable_tokens: 1024,
            ttl_policies: vec![TtlPolicy {
                min_tokens: 1024,
                max_age_seconds: Some(24 * 60 * 60),
            }],
            warm_up_supported: false,
            usage_field_mapping: UsageFieldMapping {
                hit: "prompt_tokens_details.cached_tokens".to_owned(),
                miss: "prompt_tokens".to_owned(),
            },
            invalidation_causes: vec!["prompt modified".to_owned()],
            // OpenAI-compatible endpoints validate message fields strictly:
            // an unknown `reasoning_content` key risks a 400, so the core
            // never attaches one on this family (contract 136).
            reasoning_replay: false,
        }
    }
}

impl Default for ProviderCapability {
    fn default() -> Self {
        Self::deepseek()
    }
}

#[cfg(test)]
mod tests {
    use super::{CacheControlMethod, ProviderCapability};

    #[test]
    fn test_deepseek_capability_defaults() {
        let cap = ProviderCapability::deepseek();
        assert_eq!(cap.control_method, CacheControlMethod::Automatic);
        assert_eq!(cap.min_cacheable_tokens, 64);
        assert!(!cap.warm_up_supported);
        assert_eq!(cap.usage_field_mapping.hit, "prompt_cache_hit_tokens");
        assert_eq!(cap.usage_field_mapping.miss, "prompt_cache_miss_tokens");
    }

    #[test]
    fn test_capability_reasoning_replay_flags() {
        // Only the DeepSeek family carries the thinking-mode replay
        // obligation; the OpenAI-compatible family must never receive the
        // extra message field (contract 136).
        assert!(ProviderCapability::deepseek().reasoning_replay);
        assert!(!ProviderCapability::openai().reasoning_replay);
    }

    #[test]
    fn test_capability_serde_camel_case_roundtrip() {
        let cap = ProviderCapability::deepseek();
        let json = serde_json::to_string(&cap).expect("capability serializes");
        assert!(json.contains("\"controlMethod\""));
        assert!(json.contains("\"minCacheableTokens\""));
        let back: ProviderCapability =
            serde_json::from_str(&json).expect("capability deserializes");
        assert_eq!(back, cap);
    }
}
