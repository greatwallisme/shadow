//! Three-layer permission model: rules → heuristic classification → policy.

use regex::Regex;

use super::rules::RuleFile;
use crate::rules::matches_prefix;

/// Approval policy (AskForApproval).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApprovalPolicy {
    /// Never ask; auto-approve (explicit `permissions.autoMode`, a security key).
    Never,
    /// Ask for dangerous / unknown operations (default).
    #[default]
    Ask,
    /// Ask per-operation class with finer control.
    Granular,
}

/// A permission decision for one operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    Ask,
}

/// Heuristic classification of a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Classification {
    Safe,
    Dangerous,
    Unknown,
}

/// What kind of operation is being gated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionKind {
    Command,
    Network,
    FileSystem,
}

/// The outcome of evaluating one operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionVerdict {
    pub decision: Decision,
    pub kind: PermissionKind,
}

/// Session-wide approval override (contract 032 `--no-approve`): when
/// active, operations that would prompt (`ask`) are intercepted (denied)
/// instead — never auto-approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NoApprove(pub bool);

/// Applies the `--no-approve` override to a verdict: would-ask operations
/// become denials; allow / deny verdicts pass through unchanged.
#[must_use]
pub fn apply_no_approve(verdict: PermissionVerdict, no_approve: NoApprove) -> PermissionVerdict {
    if no_approve.0 && verdict.decision == Decision::Ask {
        return PermissionVerdict {
            decision: Decision::Deny,
            kind: verdict.kind,
        };
    }
    verdict
}

impl PermissionVerdict {
    /// The event `permission_kind` string for this verdict.
    #[must_use]
    pub fn permission_kind(&self) -> &'static str {
        match self.kind {
            PermissionKind::Command => "command",
            PermissionKind::Network => "network",
            PermissionKind::FileSystem => "filesystem",
        }
    }
}

/// A permission model holding rules, policy and the session allowlist.
#[derive(Debug, Clone)]
pub struct PermissionModel {
    policy: ApprovalPolicy,
    rules: RuleFile,
    /// Command prefixes appended after user approval (session-scoped).
    allowlist: Vec<String>,
    /// `--no-approve` session override: would-ask operations are denied.
    no_approve: NoApprove,
    dangerous: Vec<Regex>,
    safe: Vec<Regex>,
    network: Vec<Regex>,
}

/// Heuristic dangerous-command patterns (contract 007).
const DANGEROUS_PATTERNS: [&str; 13] = [
    r"^\s*rm\s+-[a-z]*r[a-z]*f",
    r"^\s*dd\s+.*of\s*=\s*/dev/",
    r"^\s*mkfs",
    r"^\s*(shutdown|reboot|poweroff|halt)",
    r"^\s*sudo\s+dd",
    r"^\s*(chmod\s+-R\s+777\s+/|chown\s+-R)",
    r"^\s*(>|>>)\s*/dev/",
    r"^\s*(deluser|userdel)\s",
    r":\(\)",
    r"^\s*(rm\s+(-[a-z]*\s+)*(/|\.|~))",
    r"^\s*(mv|cp)\s+.*\s+/\s*$",
    // Redirection to sensitive targets anywhere in the command, not just at
    // the start (e.g. `echo x > /dev/sda` must not classify as safe). Covers
    // `>`, `>>`, `1>`/`2>` variants, `&>` and no-space redirects, plus the
    // macOS raw-device paths.
    r"\s*[12]?&?>>?\s*(/dev/(sd|nvme|mem|disk|rdisk)|/etc/|/boot/|/root/)",
    // Destructive commands run through sudo.
    r"^\s*sudo\s+(rm|shutdown|reboot|poweroff|halt|mkfs|dd|chmod|chown)",
];

/// Heuristic known-safe command patterns.
const SAFE_PATTERNS: [&str; 4] = [
    // Read-only git verbs are safe with any trailing arguments. The `\b`
    // anchors the subcommand word so a bare prefix can never match part of a
    // longer verb.
    r"^\s*git\s+(status|diff|log|show)\b",
    // Listing git verbs are safe only when bare: `git branch -D main`, `git
    // stash clear`, `git tag -d v1` and `git remote remove origin` carry
    // destructive subcommands and must not be auto-allowed (contract 035).
    r"^\s*git\s+(branch|remote|stash|tag)\s*$",
    r"^\s*(ls|pwd|echo|cat|head|tail|grep|find|whoami|env|date|printenv|true|false)\s",
    r"^\s*(printf|read)\s",
];

/// Network egress patterns → `PermissionKind::Network`.
const NETWORK_PATTERNS: [&str; 3] = [
    r"^\s*(curl|wget)\b",
    r"^\s*(nc|netcat|telnet)\b",
    r"^\s*ssh\b",
];

impl Default for PermissionModel {
    fn default() -> Self {
        Self::new(ApprovalPolicy::Ask, RuleFile::default())
    }
}

impl PermissionModel {
    /// Builds a model with the given policy and explicit rules.
    #[must_use]
    pub fn new(policy: ApprovalPolicy, rules: RuleFile) -> Self {
        Self {
            policy,
            rules,
            allowlist: Vec::new(),
            no_approve: NoApprove::default(),
            dangerous: compile(&DANGEROUS_PATTERNS),
            safe: compile(&SAFE_PATTERNS),
            network: compile(&NETWORK_PATTERNS),
        }
    }

    /// Activates the `--no-approve` session override (contract 032):
    /// would-ask operations evaluate to deny for the rest of the session.
    pub fn set_no_approve(&mut self, no_approve: bool) {
        self.no_approve = NoApprove(no_approve);
    }

    /// Evaluates a command through the three layers.
    ///
    /// Deny rules always win; then allow rules / session allowlist; then
    /// heuristic classification; dangerous and unknown default to `ask`.
    /// Under `--no-approve`, would-ask verdicts are intercepted as deny.
    #[must_use]
    pub fn evaluate(&self, command: &str) -> PermissionVerdict {
        let verdict = self.evaluate_raw(command);
        apply_no_approve(verdict, self.no_approve)
    }

    /// Evaluates without the `--no-approve` override (the raw layered
    /// verdict, used when a caller needs to distinguish ask from deny).
    #[must_use]
    pub fn evaluate_raw(&self, command: &str) -> PermissionVerdict {
        if self.rules.matches_deny(command) {
            return PermissionVerdict {
                decision: Decision::Deny,
                kind: kind_of(command, &self.network),
            };
        }
        if self.rules.matches_allow(command) || self.allowlist_matches(command) {
            return PermissionVerdict {
                decision: Decision::Allow,
                kind: kind_of(command, &self.network),
            };
        }
        match self.classify(command) {
            Classification::Safe => PermissionVerdict {
                decision: Decision::Allow,
                kind: kind_of(command, &self.network),
            },
            Classification::Dangerous | Classification::Unknown => {
                let decision = match self.policy {
                    ApprovalPolicy::Never => Decision::Allow,
                    ApprovalPolicy::Ask | ApprovalPolicy::Granular => Decision::Ask,
                };
                PermissionVerdict {
                    decision,
                    kind: kind_of(command, &self.network),
                }
            }
        }
    }

    /// Classifies a command heuristically.
    #[must_use]
    pub fn classify(&self, command: &str) -> Classification {
        if self.dangerous.iter().any(|re| re.is_match(command)) {
            Classification::Dangerous
        } else if self.safe.iter().any(|re| re.is_match(command)) {
            Classification::Safe
        } else {
            Classification::Unknown
        }
    }

    /// Appends an approved command prefix to the session allowlist.
    pub fn approve(&mut self, command: &str) {
        let trimmed = command.trim();
        if !trimmed.is_empty() && !self.allowlist_matches(trimmed) {
            self.allowlist.push(trimmed.to_owned());
        }
    }

    /// True when the command matches the session allowlist.
    #[must_use]
    pub fn allowlist_matches(&self, command: &str) -> bool {
        self.allowlist.iter().any(|p| matches_prefix(command, p))
    }

    /// The current session allowlist.
    #[must_use]
    pub fn allowlist(&self) -> &[String] {
        &self.allowlist
    }

    /// The configured policy.
    #[must_use]
    pub fn policy(&self) -> ApprovalPolicy {
        self.policy
    }

    /// Whether the `--no-approve` session override is active.
    #[must_use]
    pub fn no_approve(&self) -> bool {
        self.no_approve.0
    }

    /// The explicit rules.
    #[must_use]
    pub fn rules(&self) -> &RuleFile {
        &self.rules
    }
}

fn compile(patterns: &[&str]) -> Vec<Regex> {
    patterns
        .iter()
        .map(|p| Regex::new(p).expect("static pattern compiles"))
        .collect()
}

fn kind_of(command: &str, network: &[Regex]) -> PermissionKind {
    if network.iter().any(|re| re.is_match(command)) {
        PermissionKind::Network
    } else {
        PermissionKind::Command
    }
}

#[cfg(test)]
mod tests {
    use crate::rules::RuleFile;

    use super::{ApprovalPolicy, Classification, Decision, PermissionKind, PermissionModel};

    fn model() -> PermissionModel {
        PermissionModel::new(ApprovalPolicy::Ask, RuleFile::default())
    }

    #[test]
    fn test_no_approve_intercepts_ask() {
        // --no-approve intercepts would-ask operations as deny (contract
        // 032): never prompted, never auto-approved.
        let mut model = model();
        assert_eq!(model.evaluate("rm -rf /").decision, Decision::Ask);
        model.set_no_approve(true);
        assert!(model.no_approve());
        assert_eq!(model.evaluate("rm -rf /").decision, Decision::Deny);
        // Allow verdicts pass through unchanged.
        assert_eq!(model.evaluate("git status").decision, Decision::Allow);
        // The raw verdict still distinguishes ask for callers that need it.
        assert_eq!(model.evaluate_raw("rm -rf /").decision, Decision::Ask);
    }

    #[test]
    fn test_dangerous_ops_default_ask() {
        let model = model();
        let verdict = model.evaluate("rm -rf /");
        assert_eq!(verdict.decision, Decision::Ask);
        // The event stream carries a permission_request for ask decisions.
        assert_eq!(verdict.permission_kind(), "command");
    }

    #[test]
    fn test_allow_rule_passes() {
        let rules = RuleFile {
            allow: vec!["git status".to_owned()],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        assert_eq!(
            model.evaluate("git status --short").decision,
            Decision::Allow
        );
    }

    #[test]
    fn test_deny_rule_blocks() {
        let rules = RuleFile {
            deny: vec!["curl".to_owned()],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        assert_eq!(
            model.evaluate("curl -s https://evil").decision,
            Decision::Deny
        );
    }

    #[test]
    fn test_dangerous_command_heuristic() {
        let model = model();
        assert_eq!(
            model.classify("sudo dd of=/dev/sda"),
            Classification::Dangerous
        );
        assert_eq!(
            model.evaluate("sudo dd of=/dev/sda").decision,
            Decision::Ask
        );
    }

    #[test]
    fn test_unknown_command_classified() {
        let model = model();
        assert_eq!(
            model.classify("some-unknown-tool --flag"),
            Classification::Unknown
        );
        // Unknown enters approval rather than being allowed directly.
        assert_eq!(
            model.evaluate("some-unknown-tool --flag").decision,
            Decision::Ask
        );
    }

    #[test]
    fn test_approval_appends_allow_prefix() {
        let mut model = model();
        assert_eq!(model.evaluate("npm install lodash").decision, Decision::Ask);
        model.approve("npm install");
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            Decision::Allow
        );
        assert_eq!(model.allowlist(), &["npm install".to_owned()]);
    }

    #[test]
    fn test_network_kind_detected() {
        let model = model();
        let verdict = model.evaluate("curl https://example.com");
        assert_eq!(verdict.kind, PermissionKind::Network);
        assert_eq!(verdict.permission_kind(), "network");
    }

    #[test]
    fn test_safe_command_allowed() {
        let model = model();
        assert_eq!(model.evaluate("git status").decision, Decision::Allow);
        assert_eq!(model.evaluate("ls -la").decision, Decision::Allow);
    }
    #[test]
    fn test_redirect_to_device_dangerous() {
        let model = model();
        // A "safe" verb with a redirect to a block device must not be auto-allowed.
        assert_eq!(
            model.classify("echo 1 > /dev/sda"),
            Classification::Dangerous
        );
        assert_eq!(model.evaluate("echo 1 > /dev/sda").decision, Decision::Ask);
        assert_eq!(
            model.evaluate("cat /dev/zero > /dev/nvme0n1").decision,
            Decision::Ask
        );
    }
    #[test]
    fn test_redirect_variants_dangerous() {
        let model = model();
        // Append, no-space and `&>` redirects previously bypassed the pattern.
        for command in [
            "echo 1 >> /dev/sda",
            "echo x>/dev/sda",
            "echo x >> /dev/sda",
            "echo 1 2>>/dev/sda",
            "echo x &>/dev/sda",
            "echo 1 > /dev/rdisk0",
            "echo hi >/etc/shadow",
            "printf x > /boot/efi",
            "sudo echo 1 > /dev/sda",
        ] {
            assert_eq!(
                model.classify(command),
                Classification::Dangerous,
                "{command:?} must not classify safe"
            );
            assert_eq!(model.evaluate(command).decision, Decision::Ask);
        }
        // /dev/null is not a sensitive target and stays safe.
        assert_eq!(
            model.evaluate("echo x > /dev/null").decision,
            Decision::Allow
        );
    }

    #[test]
    fn test_sudo_destructive_dangerous() {
        let model = model();
        assert_eq!(model.classify("sudo rm -rf /"), Classification::Dangerous);
        assert_eq!(model.evaluate("sudo rm -rf /").decision, Decision::Ask);
        assert_eq!(
            model.evaluate("sudo shutdown -h now").decision,
            Decision::Ask
        );
    }

    #[test]
    fn test_git_destructive_subcommand_not_allowed() {
        // Destructive git subcommands must never be auto-allowed by the git
        // whitelist (contract 035): the read-only list is word-anchored and
        // the listing verbs require a bare command.
        let model = model();
        for command in [
            "git stash clear",
            "git branch -D main",
            "git tag -d v1",
            "git remote remove origin",
        ] {
            let decision = model.evaluate(command).decision;
            assert!(
                decision != Decision::Allow,
                "{command:?} must not be auto-allowed (got {decision:?})"
            );
        }
    }

    #[test]
    fn test_git_readonly_subcommands_allowed() {
        let model = model();
        for command in [
            "git status",
            "git log --oneline",
            "git diff HEAD~1",
            "git show HEAD",
        ] {
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays read-only"
            );
        }
    }

    #[test]
    fn test_git_bare_command_not_misclassified() {
        // A bare listing verb stays safe (not deny, not dangerous).
        let model = model();
        for command in ["git branch", "git tag"] {
            assert_ne!(
                model.evaluate(command).decision,
                Decision::Deny,
                "{command:?} is not denied"
            );
            assert_ne!(
                model.classify(command),
                Classification::Dangerous,
                "{command:?} is not dangerous"
            );
        }
    }
}
