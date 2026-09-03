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

/// An input modality the provider family's models accept (contract 181).
///
/// The single gate source for the `read` image branch: the core reads ONLY
/// this enum — never a vendor name — when deciding whether an image may
/// enter the conversation (contract 136 capability discipline).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InputModality {
    /// Plain text input.
    Text,
    /// Base64 image input (`read` image branch, server/WebUI uploads).
    Image,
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
    /// The provider family's published context window in tokens (the
    /// compiled-in default of the capability table). The session's effective
    /// window resolves as `[provider.<name>] context_window` config override
    /// ?? this default — it feeds the auto-compaction budget single source
    /// (shadow-144; core carries no fallback constant of its own).
    pub context_window: u64,
    /// The provider family's published maximum output in tokens. Anthropic
    /// uses it as the required `max_tokens` wire field when no config
    /// override exists; DeepSeek/OpenAI leave `max_tokens` off the wire
    /// unless the config sets it (claude-code precedent: an unset output cap
    /// avoids clamping the thinking budget) (shadow-144).
    pub max_output_tokens: u64,
    /// Input modalities the family's models accept (contract 181). The core
    /// gates the `read` image branch and server image uploads on this field
    /// alone — never on a vendor name.
    pub input_modalities: Vec<InputModality>,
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
            // Official published specs (api-docs.deepseek.com pricing):
            // CONTEXT LENGTH 1M, MAX OUTPUT MAXIMUM 384K — identical for
            // thinking and non-thinking modes (shadow-144).
            context_window: 1_000_000,
            max_output_tokens: 384_000,
            // DeepSeek's current online chat models accept text only (official
            // model table): the read image branch always errors on this line
            // (contract 181).
            input_modalities: vec![InputModality::Text],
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
            // Official GPT-5 Chat model page (developers.openai.com,
            // Chat Completions): 128,000-token context, 16,384 max output.
            // Third-party compatible endpoints vary widely — the config
            // override is the intended correction path (shadow-144).
            context_window: 128_000,
            max_output_tokens: 16_384,
            // Vision-capable chat models accept image_url content parts
            // (official Chat Completions image guide); compatible endpoints
            // that reject them surface the upstream 400 (contract 181).
            input_modalities: vec![InputModality::Text, InputModality::Image],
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

#[cfg(test)]
mod shadow_144_default_table_tests {
    use super::ProviderCapability;

    #[test]
    fn test_deepseek_capability_default_limits() {
        // Official published specs (api-docs.deepseek.com pricing):
        // CONTEXT LENGTH 1M / MAX OUTPUT MAXIMUM 384K (shadow-144).
        let cap = ProviderCapability::deepseek();
        assert_eq!(cap.context_window, 1_000_000);
        assert_eq!(cap.max_output_tokens, 384_000);
    }

    #[test]
    fn test_anthropic_capability_default_limits() {
        // platform.claude.com migration guide: Claude Sonnet 5 serves a 1M
        // context window by default, up to 128K output tokens (shadow-144).
        // The Anthropic table lives beside its adapter.
        let cap = crate::anthropic::anthropic_capability();
        assert_eq!(cap.context_window, 1_000_000);
        assert_eq!(cap.max_output_tokens, 128_000);
    }

    #[test]
    fn test_openai_capability_default_limits() {
        // developers.openai.com GPT-5 Chat model page (Chat Completions):
        // 128,000-token context, 16,384 max output (shadow-144).
        let cap = ProviderCapability::openai();
        assert_eq!(cap.context_window, 128_000);
        assert_eq!(cap.max_output_tokens, 16_384);
    }
}
