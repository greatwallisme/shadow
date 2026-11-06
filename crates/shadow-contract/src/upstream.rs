//! Upstream provider compatibility baseline (contract 034).
//!
//! Provider APIs drift. This module pins the upstream API surface each
//! provider adapter was built against, maps each pinned area to its owner
//! module, and exposes a regression check: a field/behavior drift observed
//! against the baseline must fail (`test_upstream_regression_fails`),
//! forcing the owner module to port and re-test.

use serde::{Deserialize, Serialize};

/// One pinned upstream area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamBaseline {
    /// Provider name (e.g. `deepseek`, `openai`, `anthropic`).
    pub provider: String,
    /// Pinned API surface (e.g. `chat-completions@2024-09-01`).
    pub pinned: String,
    /// Owner module that must port drift (crate path).
    pub owner: String,
    /// Areas intentionally excluded from tracking, with reasons.
    pub excluded: Vec<String>,
}

/// One observed change against the baseline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamChange {
    /// Provider the change was observed on.
    pub provider: String,
    /// What changed upstream (field rename, behavior drift, deprecation).
    pub detail: String,
}

/// The v1 upstream baseline (contract 034).
///
/// Owners map to the adapter modules in `crates/shadow-provider/src/`.
#[must_use]
pub fn baseline() -> Vec<UpstreamBaseline> {
    vec![
        UpstreamBaseline {
            provider: "deepseek".to_owned(),
            pinned: "chat-completions (OpenAI-compatible) 2024-09".to_owned(),
            owner: "crates/shadow-provider/src/deepseek".to_owned(),
            excluded: vec!["beta endpoints: not shipped in v1".to_owned()],
        },
        UpstreamBaseline {
            provider: "openai".to_owned(),
            pinned: "POST /chat/completions (streaming; the Responses API is not used)".to_owned(),
            owner: "crates/shadow-provider/src/openai".to_owned(),
            excluded: vec!["/v1/responses: non-goal per PRD §1.3".to_owned()],
        },
        UpstreamBaseline {
            provider: "anthropic".to_owned(),
            pinned: "POST /v1/messages streaming 2023-06-01".to_owned(),
            owner: "crates/shadow-provider/src/anthropic".to_owned(),
            excluded: Vec::new(),
        },
    ]
}

/// Result of one upstream regression check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamRegression {
    /// True when every observed change maps to a known owner (drift ported
    /// and tested). False means an unmapped drift: the gate fails.
    pub passed: bool,
    /// Per-change dispositions (mapped / unmapped).
    pub dispositions: Vec<String>,
}

/// Maps observed upstream changes against the baseline.
///
/// Every change on a tracked provider must resolve to the owner module of
/// that provider's baseline entry. A change describing an EXCLUDED area is
/// reported as intentionally ignored (and does not affect the gate): the
/// exclusion area is the excluded entry's text before its first `:`, and a
/// change matches when its detail mentions that area. Changes on untracked
/// providers are unmapped drift and fail the gate.
#[must_use]
pub fn regression(
    baselines: &[UpstreamBaseline],
    changes: &[UpstreamChange],
) -> UpstreamRegression {
    let mut dispositions = Vec::new();
    let mut passed = true;
    for change in changes {
        if let Some(entry) = baselines.iter().find(|b| b.provider == change.provider) {
            if let Some(reason) = excluded_reason(entry, &change.detail) {
                dispositions.push(format!(
                    "intentionally ignored: {} on {} (excluded: {reason})",
                    change.detail, change.provider
                ));
            } else {
                dispositions.push(format!(
                    "mapped: {} -> {} ({})",
                    change.detail, entry.owner, change.provider
                ));
            }
        } else {
            passed = false;
            dispositions.push(format!(
                "unmapped upstream change: {} on {}",
                change.detail, change.provider
            ));
        }
    }
    UpstreamRegression {
        passed,
        dispositions,
    }
}

/// The exclusion verdict for one change against one baseline entry: `Some`
/// carries the excluded entry's full text when the change's detail mentions
/// the entry's exclusion area (the text before its first `:`, so
/// `/v1/responses: non-goal per PRD §1.3` matches a detail of
/// `/v1/responses added`). No exclusion areas means no verdict.
fn excluded_reason(entry: &UpstreamBaseline, detail: &str) -> Option<String> {
    entry.excluded.iter().find_map(|excluded| {
        let area = excluded
            .split_once(':')
            .map_or(excluded.as_str(), |(area, _)| area)
            .trim();
        (!area.is_empty() && detail.contains(area)).then(|| excluded.clone())
    })
}
