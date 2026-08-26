//! Security-key whitelist (HLD §3.3).
//!
//! Security-sensitive keys (provider API keys, telemetry/audit switches,
//! sandbox force, auto-mode classifier) may only be set by global / env /
//! trusted-local layers — never by a project layer.

/// A security-sensitive configuration key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecurityKey {
    ProviderApiKey,
    Telemetry,
    Audit,
    SandboxForce,
    AutoMode,
    /// The runtime auto-approve switch `permissions.mode` — the only live
    /// `allow` gate — must never be set by a project layer (contract 042).
    PermissionMode,
    /// The bash shell command prefix `tools.bash.command_prefix`
    /// (contract 129): operator-trusted shell code prepended to every
    /// `bash` command. A project-layer `shadow.toml` could otherwise
    /// inject arbitrary shell into the bash tool (contract 033 injection
    /// surface), so only global/env/trusted-local layers may set it.
    BashCommandPrefix,
    /// A leaf whose name is a universally sensitive credential word
    /// (`shadow_protocol::SENSITIVE_KEYS`, shared with audit/rollout/ssh
    /// redaction), so config display never shows a value the audit pipeline
    /// would redact (contract 052).
    SensitiveLeaf,
    /// A web-search provider credential or endpoint under `web.search.*`
    /// (contract 156): `api_key` / `api_key_env` / `base_url`. `api_key`
    /// already matches [`SecurityKey::SensitiveLeaf`]; `api_key_env` and
    /// `base_url` do not appear in the shared leaf-name source, so this
    /// explicit branch classifies them the same way `provider.*`
    /// credentials are. `base_url` rides the same class because a
    /// project-layer endpoint override would steer requests carrying the
    /// real Bearer credential at an attacker's server — credential
    /// exfiltration is the same threat as a stolen credential key.
    WebSearchCredential,
}

/// Policy over security-sensitive keys.
#[derive(Debug, Clone, Copy, Default)]
pub struct SecurityKeyPolicy;

impl SecurityKeyPolicy {
    /// Classifies a dotted config key, if it is security-sensitive.
    #[must_use]
    pub fn classify(key: &str) -> Option<SecurityKey> {
        let k = key.to_ascii_lowercase();
        if k == "sandbox.force" {
            return Some(SecurityKey::SandboxForce);
        }
        if k == "permissions.automode" {
            return Some(SecurityKey::AutoMode);
        }
        if k == "permissions.mode" {
            return Some(SecurityKey::PermissionMode);
        }
        if k == "tools.bash.command_prefix" {
            return Some(SecurityKey::BashCommandPrefix);
        }
        if k.starts_with("telemetry.") {
            return Some(SecurityKey::Telemetry);
        }
        if k.starts_with("audit.") {
            return Some(SecurityKey::Audit);
        }
        // Every provider credential class — `api_key`, `api_key_env`,
        // `auth_file`, `keyring` — is security-sensitive; a project layer can
        // set none of them (contract 052).
        if k == "provider.api_key"
            || (k.starts_with("provider.")
                && ["api_key", "api_key_env", "auth_file", "keyring"]
                    .iter()
                    .any(|suffix| k.ends_with(&format!(".{suffix}"))))
        {
            return Some(SecurityKey::ProviderApiKey);
        }
        // A universally sensitive leaf name (single source
        // `shadow_protocol::SENSITIVE_KEYS`) is security-sensitive anywhere it
        // appears (contract 052).
        if k.rsplit('.')
            .next()
            .is_some_and(|leaf| shadow_protocol::SENSITIVE_KEYS.contains(&leaf))
        {
            return Some(SecurityKey::SensitiveLeaf);
        }
        // Web-search provider credentials and endpoint (contract 156): the
        // same class-level treatment as `provider.*` — only `api_key_env`
        // and `base_url` reach here (`api_key` matched SENSITIVE_KEYS
        // above). `base_url` joins the credential leaves because an
        // endpoint override steers the credentialed request itself.
        if k.starts_with("web.search.")
            && ["api_key", "api_key_env", "base_url"]
                .iter()
                .any(|suffix| k.ends_with(&format!(".{suffix}")))
        {
            return Some(SecurityKey::WebSearchCredential);
        }
        None
    }

    /// True when `key` is security-sensitive.
    #[must_use]
    pub fn is_security_sensitive(key: &str) -> bool {
        Self::classify(key).is_some()
    }

    /// True when a project layer may override `key`. Security keys return false.
    #[must_use]
    pub fn project_can_override(key: &str) -> bool {
        !Self::is_security_sensitive(key)
    }
}

#[cfg(test)]
mod tests {
    use super::{SecurityKey, SecurityKeyPolicy};

    #[test]
    fn test_project_cannot_override_security_keys() {
        assert!(!SecurityKeyPolicy::project_can_override(
            "provider.deepseek.api_key"
        ));
        assert!(!SecurityKeyPolicy::project_can_override("provider.api_key"));
        assert!(!SecurityKeyPolicy::project_can_override(
            "telemetry.crash_reports"
        ));
        assert!(!SecurityKeyPolicy::project_can_override("audit.enabled"));
        assert!(!SecurityKeyPolicy::project_can_override("sandbox.force"));
        assert!(!SecurityKeyPolicy::project_can_override(
            "permissions.autoMode"
        ));
        // The runtime auto-approve switch is a security key: a project can
        // never set `permissions.mode` (contract 042).
        assert!(!SecurityKeyPolicy::project_can_override("permissions.mode"));
        // Non-security keys remain project-overridable.
        assert!(SecurityKeyPolicy::project_can_override("model.catalog_url"));
    }

    #[test]
    fn test_all_credential_classes_security_sensitive() {
        // Every provider credential class — api_key, api_key_env, auth_file,
        // keyring — is security-sensitive (contract 052).
        for key in [
            "provider.deepseek.api_key",
            "provider.deepseek.api_key_env",
            "provider.deepseek.auth_file",
            "provider.deepseek.keyring",
        ] {
            assert!(
                SecurityKeyPolicy::is_security_sensitive(key),
                "{key} is security-sensitive"
            );
        }
    }

    #[test]
    fn test_bash_command_prefix_is_security_key() {
        // Contract 129: the bash command prefix is operator shell code run
        // ahead of every bash command — a project-layer shadow.toml must
        // never inject it (contract 033 injection surface), so the key is
        // security-classified like sandbox.force.
        assert_eq!(
            SecurityKeyPolicy::classify("tools.bash.command_prefix"),
            Some(SecurityKey::BashCommandPrefix),
            "the prefix key must be classified as security-sensitive"
        );
        assert!(
            !SecurityKeyPolicy::project_can_override("tools.bash.command_prefix"),
            "a project layer must not override the bash command prefix"
        );
        assert!(
            SecurityKeyPolicy::project_can_override("tools.bash.timeout"),
            "neighbouring non-executable keys stay project-overridable"
        );
    }

    #[test]
    fn test_security_key_policy_has_consumer() {
        // SecurityKeyPolicy is consumed by the config layer's security-key
        // whitelist — not a dead API (contract 052).
        let layers_path = format!(
            "{}/../shadow-config/src/layers.rs",
            env!("CARGO_MANIFEST_DIR")
        );
        let source = std::fs::read_to_string(&layers_path).expect("layers source readable");
        assert!(
            source.contains("SecurityKeyPolicy::is_security_sensitive"),
            "shadow-config delegates its security-key whitelist to SecurityKeyPolicy"
        );
    }
}
