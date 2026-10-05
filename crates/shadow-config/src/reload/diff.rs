//! The config-reload debug diff (contract 191): one key-level summary of
//! what a `shadow.toml` reload changed, values redacted through the
//! shadow-protocol single source at RENDER time (the comparison itself
//! runs on raw values — redacting before the diff would hide every secret
//! change as `<redacted>` == `<redacted>`). The session watcher (the CLI
//! assembly) feeds the previous and current document texts and forwards
//! the summary as a `config_reload` debug trace — the diff never carries
//! a plaintext credential.

use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::redact_env_array_credentials;

/// The rendered-value cap, in characters (contract 191): a debug trace line
/// stays a line — a giant array or string renders truncated.
const VALUE_RENDER_CAP: usize = 96;

/// The key-level diff summary (contract 191): dotted keys whose values
/// differ between the two documents, added and removed keys listed, every
/// rendered value redacted when it sits under a sensitive leaf or rides a
/// `KEY=VALUE` credential array. `None` when the documents flatten to the
/// same content.
#[must_use]
pub fn settings_diff_summary(old_text: &str, new_text: &str) -> Option<String> {
    let old = flatten(old_text);
    let new = flatten(new_text);
    let mut changed: Vec<String> = Vec::new();
    let mut added: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    for (key, value) in &new {
        match old.get(key) {
            None => added.push(display_key(key)),
            Some(previous) if previous != value => {
                changed.push(format!("{}={}", display_key(key), render(key, value)));
            }
            Some(_) => {}
        }
    }
    for key in old.keys() {
        if !new.contains_key(key) {
            removed.push(display_key(key));
        }
    }
    if changed.is_empty() && added.is_empty() && removed.is_empty() {
        return None;
    }
    let mut segments: Vec<String> = Vec::new();
    if !changed.is_empty() {
        segments.push(changed.join(", "));
    }
    if !added.is_empty() {
        segments.push(format!("added {}", added.join(", ")));
    }
    if !removed.is_empty() {
        segments.push(format!("removed {}", removed.join(", ")));
    }
    Some(format!("settings changed: {}", segments.join("; ")))
}

/// Parses a document and flattens it to segment-path → JSON value, RAW
/// (the redaction runs at render). An unparseable document flattens to an
/// empty map: a torn file IS a real reload change and every key reports as
/// removed/re-added.
pub(crate) fn flatten(text: &str) -> BTreeMap<Vec<String>, Json> {
    let json = match toml::from_str::<toml::Value>(text) {
        Ok(tree) => {
            serde_json::to_value(tree).unwrap_or_else(|_| Json::Object(serde_json::Map::new()))
        }
        Err(_) => Json::Object(serde_json::Map::new()),
    };
    let mut out = BTreeMap::new();
    walk(&json, &mut Vec::new(), &mut out);
    out
}

/// Depth-first flatten: leaves (non-object nodes) land keyed by their
/// structured segment path; objects recurse. The path stays a `Vec<String>`
/// — never a dot-joined string — so a quoted TOML key containing a dot
/// (`[mcp.servers."x.y"]`) and a real nested path (`[mcp.servers.x] y`)
/// remain DISTINCT keys; a naive join would collide them in the map
/// (review fix).
fn walk(value: &Json, path: &mut Vec<String>, out: &mut BTreeMap<Vec<String>, Json>) {
    match value {
        Json::Object(map) => {
            for (key, item) in map {
                // Keys are lowercased per segment (SC-2, 2026-10-05 批3c修订):
                // the loader stores keys lowercased (`lowercase_keys_at`), so
                // the reload diff and its classify/restart predicates must see
                // the SAME names — a `[Sandbox]` case variant used to compare
                // against its original-case text and misclassify as hot-reload.
                // Known nuance: the loader keeps one lsp passthrough subtree
                // verbatim (config/lib.rs) — for THAT subtree the diff sees a
                // lowercased name where the loader kept the original (display
                // divergence + a theoretical case-collision; both benign).
                path.push(key.to_ascii_lowercase());
                walk(item, path, out);
                path.pop();
            }
        }
        other => {
            out.insert(path.clone(), other.clone());
        }
    }
}

/// Renders a structured path for the summary line: segments joined with
/// dots. Display-only — comparison and leaf extraction run on the `Vec`
/// form, so two keys whose joined renderings collide still diff correctly.
fn display_key(key: &[String]) -> String {
    key.join(".")
}

/// Renders one diff value under its structured path: the leaf segment and
/// value go through the protocol single source (sensitive leaf →
/// `<redacted>`) and the config env-array pass (`KEY=VALUE` credential
/// elements masked whole) — the same double face the display guard
/// applies. Truncated to the cap (char-boundary safe — byte slicing would
/// panic mid-codepoint).
fn render(path: &[String], value: &Json) -> String {
    let owned_leaf = path.last().cloned().unwrap_or_default();
    let leaf = owned_leaf.as_str();
    let mini = serde_json::json!({ leaf: value });
    let redacted = shadow_protocol::redact_sensitive_leaves(&mini);
    let redacted = redact_env_array_credentials(redacted);
    let raw = redacted[leaf].to_string();
    if raw.chars().count() > VALUE_RENDER_CAP {
        let head: String = raw.chars().take(VALUE_RENDER_CAP).collect();
        format!("{head}…")
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::settings_diff_summary;

    #[test]
    fn test_settings_diff_summary_lists_and_redacts() {
        // Contract 191: the summary lists changed keys with their values,
        // redacts credential leaves to `<redacted>`, and separates added
        // and removed keys. A secret CHANGE is visible (the key lists),
        // the secret VALUE is not.
        let old = "\nmodel = \"gpt-5\"\n[provider.anthropic]\napi_key = \"sk-old\"\n";
        let new = "\nmodel = \"gpt-6\"\n[provider.anthropic]\napi_key = \"sk-new\"\n[sandbox]\nmode = \"bwrap\"\n";
        let summary = settings_diff_summary(old, new).expect("differs");
        assert!(
            summary.contains("model=\"gpt-6\""),
            "changed key: {summary}"
        );
        assert!(
            summary.contains("provider.anthropic.api_key=\"<redacted>\""),
            "credential value redacted: {summary}"
        );
        assert!(!summary.contains("sk-new") && !summary.contains("sk-old"));
        assert!(
            summary.contains("added sandbox.mode"),
            "added key: {summary}"
        );
    }

    #[test]
    fn test_settings_diff_summary_env_array_masked() {
        // Contract 161 face: a credential spelled as a VALUE inside an env
        // array must not ride the diff either (the same SENSITIVE_KEYS
        // exact-name match the display guard applies).
        let old = "[mcp.servers.docs]\nenv = [\"TOKEN=tok-1\"]\n";
        let new = "[mcp.servers.docs]\nenv = [\"TOKEN=tok-2\"]\n";
        let summary = settings_diff_summary(old, new).expect("differs");
        assert!(
            !summary.contains("tok-1") && !summary.contains("tok-2"),
            "{summary}"
        );
    }

    #[test]
    fn test_settings_diff_summary_none_when_same() {
        let text = "\nmodel = \"gpt-5\"\n";
        assert!(settings_diff_summary(text, text).is_none());
    }

    #[test]
    fn test_settings_diff_summary_removed_keys() {
        let old = "\nmodel = \"gpt-5\"\nold_key = 1\n";
        let new = "\nmodel = \"gpt-5\"\n";
        let summary = settings_diff_summary(old, new).expect("differs");
        assert!(summary.contains("removed old_key"), "{summary}");
    }

    #[test]
    fn test_settings_diff_summary_quoted_dotted_key_distinct_from_nested() {
        // Review fix: `[mcp.servers."x.y"] value` and `[mcp.servers.x] y`
        // flatten to the SAME dotted STRING ("mcp.servers.x.y") but are
        // distinct TOML keys — the path must stay structural (Vec) so one
        // cannot overwrite the other in the map. With a dot-joined key the
        // nested sibling vanishes from both maps and the quoted key's own
        // leaf is misreported; structurally, the real leaf reports.
        let old = "[mcp.servers.\"x.y\"]\nvalue = \"quoted\"\n[mcp.servers.x]\ny = 2\n";
        let new = "[mcp.servers.\"x.y\"]\nvalue = \"changed\"\n[mcp.servers.x]\ny = 2\n";
        let summary = settings_diff_summary(old, new).expect("differs");
        assert!(
            summary.contains("mcp.servers.x.y.value=\"changed\""),
            "the quoted-key change reports under its real leaf: {summary}"
        );
        assert!(
            !summary.contains("added") && !summary.contains("removed"),
            "the untouched nested sibling stays untouched: {summary}"
        );
    }
}
