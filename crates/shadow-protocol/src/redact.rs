//! Shared sensitive-key redaction traversal (contract 041 single source).
//!
//! Every surface that can surface credential-shaped values — the audit
//! pipeline, the config display guard, session export — delegates its
//! recursive key-matching replacement to [`redact_tree`], so the traversal
//! structure lives in exactly one place instead of per-crate copies. The
//! sensitive-key *set* is the [`crate::SENSITIVE_KEYS`] array; callers that
//! add policy on top (the config security-key whitelist) pass their own
//! predicate over the dotted key path.

use serde_json::Value;

/// The workspace-wide redaction marker.
pub const REDACTED: &str = "<redacted>";

/// Recursively replaces any node whose dotted key path matches `sensitive`
/// with [`REDACTED`].
///
/// `sensitive` receives the dotted path of each key (e.g.
/// `provider.deepseek.api_key`) plus the node's own value, and returns true
/// when the node must be redacted. The value argument lets a caller exempt
/// non-secret value shapes at security-key paths — the config display face
/// keeps a full `vault://` reference visible while masking every other
/// value there (REQ-SHADOW-040). Array elements recurse with the enclosing
/// key's path.
///
/// Inputs are kept in the caller's own tree type: the config crate feeds a
/// TOML tree converted to JSON, the audit crate feeds its JSON tree directly.
#[must_use]
pub fn redact_tree<F>(value: &Value, sensitive: &F) -> Value
where
    F: Fn(&str, &Value) -> bool,
{
    redact_impl(value, sensitive, &mut Vec::new())
}

fn redact_impl<'a, F>(value: &'a Value, sensitive: &F, path: &mut Vec<&'a str>) -> Value
where
    F: Fn(&str, &Value) -> bool,
{
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                path.push(key.as_str());
                if sensitive(&path.join("."), value) {
                    out.insert(key.clone(), Value::String(REDACTED.to_owned()));
                } else {
                    out.insert(key.clone(), redact_impl(value, sensitive, path));
                }
                path.pop();
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| redact_impl(item, sensitive, path))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Redacts every node whose LEAF key is in [`crate::SENSITIVE_KEYS`]
/// (contract 191): the ASCII-case-insensitive leaf match the audit free-text
/// and config display guards apply, single-sourced here so the config-reload
/// diff summary consumes THIS instead of re-declaring the predicate. See
/// [`redact_tree`] for the traversal contract.
#[must_use]
pub fn redact_sensitive_leaves(value: &Value) -> Value {
    redact_tree(value, &|path, _value| {
        let leaf = path.rsplit('.').next().unwrap_or(path);
        crate::SENSITIVE_KEYS.contains(&leaf.to_ascii_lowercase().as_str())
    })
}

/// Removes every node whose LEAF key is in [`crate::SENSITIVE_KEYS`]
/// (contract 191): the DebugTrace request-body face — a credential-shaped
/// FIELD must not appear in a trace at all (neither its name nor its value),
/// a strictly stronger guarantee than [`redact_sensitive_leaves`]'s value
/// replacement, which the display faces keep (a redacted CONFIG diff still
/// shows the key existed). The traversal is the shared [`walk_tree`] (batch
/// 4c2, PR-5) — the strip face is one predicate over the same walk, not a
/// second tree implementation.
#[must_use]
pub fn strip_sensitive_leaves(value: &Value) -> Value {
    walk_tree(value, &mut Vec::new(), &|leaf| {
        crate::SENSITIVE_KEYS.contains(&leaf.to_ascii_lowercase().as_str())
    })
}

/// The one traversal for BOTH sensitive-leaf faces (batch 4c2, third-party
/// review PR-5): `strip` drops the node, `redact` replaces its value with
/// [`REDACTED`]. Two outcomes of one discipline — the old `walk` copy inside
/// `strip_sensitive_leaves` was a second implementation of the same tree
/// walk, a drift surface under the 041/081 single-source rules.
fn walk_tree<'a>(
    value: &'a Value,
    path: &mut Vec<&'a str>,
    sensitive: &dyn Fn(&str) -> bool,
) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                path.push(key.as_str());
                let leaf = path.last().copied().unwrap_or("");
                if !sensitive(leaf) {
                    out.insert(key.clone(), walk_tree(item, path, sensitive));
                }
                path.pop();
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| walk_tree(item, path, sensitive))
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::Value;
    use serde_json::json;

    use super::{REDACTED, redact_tree};

    /// The SENSITIVE_KEYS leaf predicate used by the audit surface.
    fn sensitive_leaf(path: &str, _value: &Value) -> bool {
        let leaf = path.rsplit('.').next().unwrap_or(path);
        crate::SENSITIVE_KEYS.contains(&leaf.to_ascii_lowercase().as_str())
    }

    #[test]
    fn test_redact_tree_replaces_sensitive_leaves() {
        let value = json!({
            "provider": { "deepseek": { "api_key": "sk-secret" }, "model": "deepseek-v4-flash" },
            "tool_call": { "args": { "token": "tok" }, "keep": "ok" },
            "list": [{ "password": "pw" }],
        });
        let redacted = redact_tree(&value, &sensitive_leaf);
        assert_eq!(redacted["provider"]["deepseek"]["api_key"], REDACTED);
        assert_eq!(redacted["provider"]["model"], "deepseek-v4-flash");
        assert_eq!(redacted["tool_call"]["args"]["token"], REDACTED);
        assert_eq!(redacted["tool_call"]["keep"], "ok");
        assert_eq!(redacted["list"][0]["password"], REDACTED);
    }

    #[test]
    fn test_redact_tree_dotted_path_predicate() {
        // The config surface predicates on the full dotted path (provider.*
        // credential leaves), not just the leaf name.
        let value = json!({
            "provider": { "openai": { "api_key_env": "DEMO_KEY" } },
            "other": { "api_key_env": "KEEP" },
        });
        let redacted = redact_tree(&value, &|path, _value| {
            let leaf = path.rsplit('.').next().unwrap_or(path);
            path.starts_with("provider.") && crate::PROVIDER_CREDENTIAL_LEAVES.contains(&leaf)
        });
        assert_eq!(redacted["provider"]["openai"]["api_key_env"], REDACTED);
        assert_eq!(redacted["other"]["api_key_env"], "KEEP");
    }

    #[test]
    fn test_redaction_traversal_single_source() {
        // Both the config display guard and the audit pipeline delegate their
        // recursive key-matching walk to this shared traversal; neither
        // maintains its own recursive implementation (contract 041).
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        for rel in [
            "crates/shadow-config/src/lib.rs",
            "crates/shadow-audit/src/lib.rs",
        ] {
            let source = std::fs::read_to_string(root.join(rel)).expect("source readable");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                non_test.contains("shadow_protocol::redact_tree"),
                "{rel} must delegate to the shared traversal"
            );
        }
    }

    #[test]
    fn test_provider_credential_leaves_single_source() {
        // The provider credential-class leaf vocabulary and its match
        // predicate live HERE (the 2026-09-22 review fix, contracts
        // 052/019): execpolicy's security-key classification and config's
        // reload-scope restart gate both call the protocol predicate
        // instead of a private literal list or a re-derived suffix match,
        // so a credential class cannot join one face and miss the other —
        // in vocabulary OR in matching semantics.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        for rel in [
            "crates/shadow-execpolicy/src/security.rs",
            "crates/shadow-config/src/reload/report.rs",
        ] {
            let source = std::fs::read_to_string(root.join(rel)).expect("source readable");
            let non_test = source.split("#[cfg(test)]").next().unwrap_or(&source);
            assert!(
                non_test.contains("is_provider_credential_key"),
                "{rel} must call the protocol credential-leaf single-source predicate"
            );
            // Only the provider-family-unique leaves can be blanket-banned:
            // `api_key`/`api_key_env` legitimately appear as quoted literals
            // in the `web.search.*` family list (contract 156 — a separate
            // prefix family with its own `base_url` leaf), so a private
            // provider list made only of those two is caught by the
            // positive predicate assertion above, not here.
            for leaf in ["auth_file", "keyring"] {
                assert!(
                    !non_test.contains(&format!("\"{leaf}\"")),
                    "{rel} must not carry a private credential-leaf literal ({leaf})"
                );
            }
            // EP-1 (2026-10-04 third-party review): `base_url` is a
            // credential leaf under `provider.*`. A private `base_url`
            // literal in a consumer cannot be blanket-banned because the
            // `web.search.*` family legitimately quotes its own `base_url`
            // leaf (contract 156, same prior as api_key/api_key_env above);
            // the provider-family guarantee rides the positive predicate
            // assertion plus the provider.classification tests in the
            // consumers.
        }
    }

    #[test]
    fn test_redact_sensitive_leaves_leaf_vocabulary() {
        // Contract 191: the SENSITIVE_KEYS leaf match, single-sourced for
        // the DebugTrace reporting surfaces. Case-insensitive on the leaf
        // (the audit convention), array elements recurse with the enclosing
        // key, and non-sensitive leaves pass through verbatim.
        let value = json!({
            "model": "deepseek-v4-flash",
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [{ "name": "t", "parameters": { "API_KEY": "sk-secret" } }],
            "headers": { "Authorization": "Bearer tok" },
            "nested": [{ "safe": "keep", "token": "drop" }],
        });
        let redacted = super::redact_sensitive_leaves(&value);
        assert_eq!(redacted["model"], "deepseek-v4-flash");
        assert_eq!(redacted["messages"][0]["content"], "hi");
        assert_eq!(redacted["tools"][0]["parameters"]["API_KEY"], REDACTED);
        assert_eq!(redacted["headers"]["Authorization"], REDACTED);
        assert_eq!(redacted["nested"][0]["safe"], "keep");
        assert_eq!(redacted["nested"][0]["token"], REDACTED);
    }

    #[test]
    fn test_strip_sensitive_leaves_removes_fields() {
        // Contract 191 request-body face: a credential-shaped FIELD is
        // removed wholesale — neither the name nor the value survives —
        // while sibling structure passes through untouched.
        let value = json!({
            "model": "m",
            "tools": [{ "parameters": { "properties": { "api_key": { "type": "string" }, "q": {} } } }],
            "headers": { "Authorization": "Bearer tok", "accept": "*/*" },
            "list": [{ "token": "drop", "keep": 1 }],
        });
        let stripped = super::strip_sensitive_leaves(&value);
        assert_eq!(stripped["model"], "m");
        let tool = &stripped["tools"][0]["parameters"]["properties"];
        assert!(tool.get("api_key").is_none(), "field removed, not redacted");
        assert_eq!(tool["q"], json!({}));
        assert!(stripped["headers"].get("Authorization").is_none());
        assert_eq!(stripped["headers"]["accept"], "*/*");
        assert!(stripped["list"][0].get("token").is_none());
        assert_eq!(stripped["list"][0]["keep"], 1);
    }
}
