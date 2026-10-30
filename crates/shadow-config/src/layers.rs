//! Layered merge and the security-key whitelist (contract 008).

use toml::{Table, Value};

/// A configuration layer, ordered from lowest to highest merge precedence.
///
/// During a merge, each layer overwrites the keys set by every layer below it:
/// `default -> managed -> global -> project -> local -> env`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// Built-in defaults compiled into the binary.
    Default,
    /// Operator-managed policy, applied above defaults.
    Managed,
    /// The user's machine-global configuration.
    Global,
    /// The project's own `shadow.toml`.
    Project,
    /// The gitignored `.shadow.local/` layer, trusted for security keys.
    Local,
    /// `SHADOW_*` environment variables.
    Env,
}

/// True when the dotted config path (split into segments) names a
/// security-sensitive key that the project layer must not override
/// (HLD §3.3): provider credentials, telemetry and audit switches, the
/// sandbox force flag, the auto-mode classifier, the runtime auto-approve
/// switch (`permissions.mode` — the only live `allow` gate, contract 042), and
/// any leaf whose name is a universally sensitive credential word.
///
/// The single source of truth is [`shadow_execpolicy::security::SecurityKeyPolicy`]
/// (contract 052): `shadow-config` no longer carries its own provider leaf
/// list, so the security-key vocabulary cannot drift between the permission
/// model and the config layer.
#[must_use]
pub fn is_security_key(parts: &[&str]) -> bool {
    shadow_execpolicy::security::SecurityKeyPolicy::is_security_sensitive(&parts.join("."))
}

/// Deep-merges `overlay` into `base`: nested tables recurse, and any other
/// value from the overlay replaces the value in `base` (later layers win).
pub(crate) fn deep_merge(base: &mut Table, overlay: Table) {
    deep_merge_inner(&mut Vec::new(), base, overlay);
}

/// Deep-merges like [`deep_merge`], but every KIND conflict (a later layer
/// setting a key to a different-shaped value than the running merge, so a
/// subtree is dropped) is pushed to `shape_warnings` as a line naming the
/// dropped dotted path. The caller owns the diagnostics face.
pub(crate) fn deep_merge_reporting(
    base: &mut Table,
    overlay: Table,
    shape_warnings: &mut Vec<String>,
) {
    deep_merge_reporting_inner(&mut Vec::new(), base, overlay, shape_warnings);
}

fn deep_merge_inner(prefix: &mut Vec<String>, base: &mut Table, overlay: Table) {
    deep_merge_reporting_inner(prefix, base, overlay, &mut Vec::new());
}

fn deep_merge_reporting_inner(
    prefix: &mut Vec<String>,
    base: &mut Table,
    overlay: Table,
    shape_warnings: &mut Vec<String>,
) {
    for (key, value) in overlay {
        let had_table = matches!(base.get(&key), Some(Value::Table(_)));
        let had_array = matches!(base.get(&key), Some(Value::Array(_)));
        if had_table && matches!(value, Value::Table(_)) {
            // Both tables: recurse.
            if let Some(Value::Table(dst)) = base.get_mut(&key)
                && let Value::Table(src) = value
            {
                prefix.push(key);
                deep_merge_reporting_inner(prefix, dst, src, shape_warnings);
                prefix.pop();
            }
            continue;
        }
        if had_table || had_array {
            // Kind conflict: `value` replaced a structured subtree and
            // dropped it — name the dropped path on the warnings face.
            prefix.push(key.clone());
            let dropped = prefix.join(".");
            prefix.pop();
            if !shape_warnings
                .iter()
                .any(|existing| existing.contains(&dropped))
            {
                shape_warnings.push(format!(
                    "merge: `{dropped}` was replaced by a differently-shaped value; the subtree it held is gone"
                ));
            }
        }
        base.insert(key, value);
    }
}

/// Removes every security-key entry from `table`, returning the sanitized
/// table, the dotted paths of the removed keys, and the dotted paths of any
/// sub-tables that became EMPTY because every child was a security key (and
/// so were dropped from the cleaned layer). A whole subtree vanishing is a
/// shape event the operator should see, not a silent no-op.
#[must_use]
pub(crate) fn strip_security_keys(table: Table) -> (Table, Vec<String>, Vec<String>) {
    let mut clean = Table::new();
    let mut denied = Vec::new();
    let mut dropped_subtrees = Vec::new();
    let mut prefix = Vec::new();
    strip_into(
        &mut clean,
        &mut prefix,
        table,
        &mut denied,
        &mut dropped_subtrees,
    );
    (clean, denied, dropped_subtrees)
}

fn strip_into(
    clean: &mut Table,
    prefix: &mut Vec<String>,
    table: Table,
    denied: &mut Vec<String>,
    dropped_subtrees: &mut Vec<String>,
) {
    for (key, value) in table {
        prefix.push(key.clone());
        let parts = parts_of(prefix);
        let dotted = parts.join(".");
        // A full `vault://` reference is a pointer, not a secret: the value
        // names a vault entry and carries no credential material, so the
        // project layer (and the untrusted local layer) may write it at a
        // security-key path. Inline plaintext keeps the hard strip
        // (REQ-SHADOW-040-CONFIG).
        if is_security_key(&parts) && !is_vault_reference_value(&value) {
            denied.push(dotted);
        } else if let Value::Table(nested) = value {
            let mut sub = Table::new();
            strip_into(&mut sub, prefix, nested, denied, dropped_subtrees);
            // Batch 4c2 (third-party review SC-6): a sub-table whose EVERY
            // key was stripped stays out of the cleaned layer — an empty
            // `[provider.evil]` skeleton would otherwise materialize a
            // keyless provider entry downstream. The dropped subtree is
            // NAMED on the diagnostics face so the operator sees the whole
            // shape vanish instead of silently losing it.
            if sub.is_empty() {
                dropped_subtrees.push(dotted);
            } else {
                clean.insert(key, Value::Table(sub));
            }
        } else {
            clean.insert(key, value);
        }
        prefix.pop();
    }
}

/// True when the config value is a `vault://` reference string. The
/// whole-string shape check is the vault crate's single parse vocabulary.
fn is_vault_reference_value(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(shadow_vault::VaultReference::is_reference_text)
}

/// Borrows the current path segments as `&str`.
#[must_use]
pub(crate) fn parts_of(prefix: &[String]) -> Vec<&str> {
    prefix.iter().map(String::as_str).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deep_merge_reporting_names_dropped_subtree() {
        // A later layer setting a key to a different KIND than the running
        // merge (a scalar over a table) drops the whole subtree — the dropped
        // dotted path must be named on the warnings face, not vanish.
        let mut base: Table = toml::from_str("[effort.default]\nkey = \"value\"\n").unwrap();
        let overlay: Table = toml::from_str("[effort]\ndefault = \"high\"\n").unwrap();
        let mut warnings = Vec::new();
        deep_merge_reporting(&mut base, overlay, &mut warnings);
        assert_eq!(
            base.get("effort").unwrap().get("default").unwrap().as_str(),
            Some("high")
        );
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("effort.default")),
            "the dropped path is named: {warnings:?}"
        );
    }

    #[test]
    fn test_deep_merge_reporting_silent_on_same_kind() {
        // Same-kind overwrites (scalar over scalar, table over table) are
        // normal layering, not shape mistakes: no warning.
        let mut base: Table = toml::from_str("[a]\nb = \"1\"\n[c]\nd = \"2\"\n").unwrap();
        let overlay: Table = toml::from_str("[a]\nb = \"3\"\n[c]\nd = \"4\"\n").unwrap();
        let mut warnings = Vec::new();
        deep_merge_reporting(&mut base, overlay, &mut warnings);
        assert!(
            warnings.is_empty(),
            "same-kind merge stays silent: {warnings:?}"
        );
    }
}
