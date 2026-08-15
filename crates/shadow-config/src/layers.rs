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
/// sandbox force flag, the auto-mode classifier, and any leaf whose name is
/// a universally sensitive credential word (the `shadow-audit`
/// `SENSITIVE_KEYS` single source: `password` / `token` / `secret` / ...),
/// so config display never shows a value the audit pipeline would redact.
#[must_use]
pub fn is_security_key(parts: &[&str]) -> bool {
    let key = parts.join(".").to_ascii_lowercase();
    let last = parts.last().map(|s| s.to_ascii_lowercase());
    // `key` is already lowercased, so a `[Provider]`/`[PROVIDER]` section header
    // is caught the same as `[provider]`.
    let provider_credential = key.starts_with("provider.")
        && last.as_ref().is_some_and(|l| {
            matches!(
                l.as_str(),
                "api_key" | "api_key_env" | "auth_file" | "keyring"
            )
        });
    // Keep in sync with `shadow_audit::SENSITIVE_KEYS` (single source for
    // what counts as a secret across audit, rollout, ssh and config).
    let sensitive_leaf = last.is_some_and(|l| {
        matches!(
            l.as_str(),
            "api_key"
                | "apikey"
                | "key"
                | "password"
                | "passwd"
                | "passphrase"
                | "token"
                | "secret"
        )
    });
    provider_credential
        || sensitive_leaf
        || key.starts_with("telemetry.")
        || key.starts_with("audit.")
        || key == "sandbox.force"
        || key == "permissions.automode"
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
        if is_security_key(&parts) {
            denied.push(parts.join("."));
        } else if let Value::Table(nested) = value {
            let mut sub = Table::new();
            strip_into(&mut sub, prefix, nested, denied);
            clean.insert(key, Value::Table(sub));
        } else {
            clean.insert(key, value);
        }
        prefix.pop();
    }
}

/// Borrows the current path segments as `&str`.
#[must_use]
pub(crate) fn parts_of(prefix: &[String]) -> Vec<&str> {
    prefix.iter().map(String::as_str).collect()
}
