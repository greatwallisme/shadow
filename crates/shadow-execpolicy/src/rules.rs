//! Explicit rule layer (`.rules`): command-prefix allow/deny and network rules.

use serde::{Deserialize, Serialize};

/// A network endpoint rule (allow/deny for a host or host:port pattern).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkRule {
    pub allow: bool,
    pub host: String,
    #[serde(default)]
    pub port: Option<u16>,
}

/// The explicit `.rules` file contents.
///
/// `allow` / `deny` are command prefixes: a rule matches when the command's
/// leading tokens equal the prefix's tokens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleFile {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub network: Vec<NetworkRule>,
}

impl RuleFile {
    /// True when `command` starts with one of the `allow` prefixes.
    #[must_use]
    pub fn matches_allow(&self, command: &str) -> bool {
        self.allow.iter().any(|p| matches_prefix(command, p))
    }

    /// True when `command` starts with one of the `deny` prefixes.
    #[must_use]
    pub fn matches_deny(&self, command: &str) -> bool {
        self.deny.iter().any(|p| matches_prefix(command, p))
    }

    /// True when any rule matches the given host (optionally port).
    #[must_use]
    pub fn matches_network(&self, host: &str, port: Option<u16>) -> bool {
        self.network
            .iter()
            .any(|r| r.host == host && (r.port.is_none() || r.port == port))
    }

    /// The explicit network decision for a host (optionally port): `Some(true)`
    /// for an allow rule, `Some(false)` for a deny rule, `None` when no rule
    /// matches. The permission model consults this for network commands
    /// (contract 042).
    #[must_use]
    pub fn network_decision(&self, host: &str, port: Option<u16>) -> Option<bool> {
        self.network
            .iter()
            .find(|r| r.host == host && (r.port.is_none() || r.port == port))
            .map(|rule| rule.allow)
    }
}

/// True when `command` begins with the `prefix` token sequence.
pub(crate) fn matches_prefix(command: &str, prefix: &str) -> bool {
    let command = command.trim_start();
    let prefix = prefix.trim();
    if prefix.is_empty() {
        return false;
    }
    // N6 (batch 4c2, third-party review): the format! built a temporary
    // String per rule per command on the hot match path. The byte check is
    // the same predicate without the allocation.
    command == prefix
        || (command.len() > prefix.len()
            && command.starts_with(prefix)
            && command.as_bytes()[prefix.len()] == b' ')
}

#[cfg(test)]
mod tests {
    use super::RuleFile;

    #[test]
    fn test_prefix_allow() {
        let rules = RuleFile {
            allow: vec!["git status".to_owned()],
            ..RuleFile::default()
        };
        assert!(rules.matches_allow("git status"));
        assert!(rules.matches_allow("git status --short"));
        assert!(!rules.matches_allow("git commit"));
    }

    #[test]
    fn test_prefix_deny() {
        let rules = RuleFile {
            deny: vec!["curl".to_owned()],
            ..RuleFile::default()
        };
        assert!(rules.matches_deny("curl -s https://x"));
        assert!(!rules.matches_deny("git status"));
    }
}
