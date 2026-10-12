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
    for (key, value) in overlay {
        match (base.get_mut(&key), value) {
            (Some(Value::Table(dst)), Value::Table(src)) => deep_merge(dst, src),
            (Some(slot), new) => *slot = new,
            (None, new) => {
                base.insert(key, new);
            }
        }
    }
}

/// Removes every security-key entry from `table`, returning the sanitized
/// table and the dotted paths of the removed keys.
#[must_use]
pub(crate) fn strip_security_keys(table: Table) -> (Table, Vec<String>) {
    let mut clean = Table::new();
    let mut denied = Vec::new();
    let mut prefix = Vec::new();
    strip_into(&mut clean, &mut prefix, table, &mut denied);
    (clean, denied)
}

fn strip_into(clean: &mut Table, prefix: &mut Vec<String>, table: Table, denied: &mut Vec<String>) {
    for (key, value) in table {
        prefix.push(key.clone());
        let parts = parts_of(prefix);
        // A full `vault://` reference is a pointer, not a secret: the value
        // names a vault entry and carries no credential material, so the
        // project layer (and the untrusted local layer) may write it at a
        // security-key path. Inline plaintext keeps the hard strip
        // (REQ-SHADOW-040-CONFIG).
        if is_security_key(&parts) && !is_vault_reference_value(&value) {
            denied.push(parts.join("."));
        } else if let Value::Table(nested) = value {
            let mut sub = Table::new();
            strip_into(&mut sub, prefix, nested, denied);
            // Batch 4c2 (third-party review SC-6): a sub-table whose EVERY
            // key was stripped stays out of the cleaned layer — an empty
            // `[provider.evil]` skeleton would otherwise materialize a
            // keyless provider entry downstream.
            if !sub.is_empty() {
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
