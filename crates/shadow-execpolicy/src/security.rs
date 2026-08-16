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
        if k.starts_with("telemetry.") {
            return Some(SecurityKey::Telemetry);
        }
        if k.starts_with("audit.") {
            return Some(SecurityKey::Audit);
        }
        if k == "provider.api_key" || (k.starts_with("provider.") && k.ends_with(".api_key")) {
            return Some(SecurityKey::ProviderApiKey);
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
    use super::SecurityKeyPolicy;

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
}
