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
/// `provider.deepseek.api_key`) and returns true when the node must be
/// redacted. Array elements recurse with the enclosing key's path.
///
/// Inputs are kept in the caller's own tree type: the config crate feeds a
/// TOML tree converted to JSON, the audit crate feeds its JSON tree directly.
#[must_use]
pub fn redact_tree<F>(value: &Value, sensitive: &F) -> Value
where
    F: Fn(&str) -> bool,
{
    redact_impl(value, sensitive, &mut Vec::new())
}

fn redact_impl<'a, F>(value: &'a Value, sensitive: &F, path: &mut Vec<&'a str>) -> Value
where
    F: Fn(&str) -> bool,
{
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                path.push(key.as_str());
                if sensitive(&path.join(".")) {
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::{REDACTED, redact_tree};

    /// The SENSITIVE_KEYS leaf predicate used by the audit surface.
    fn sensitive_leaf(path: &str) -> bool {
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
        let redacted = redact_tree(&value, &|path| {
            let leaf = path.rsplit('.').next().unwrap_or(path);
            path.starts_with("provider.")
                && matches!(leaf, "api_key" | "api_key_env" | "auth_file" | "keyring")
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
}
