//! Hook definitions and the registry (contract 013).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::event::{FailurePolicy, HookCommand, HookEvent, HookMode, TimeoutPolicy};

/// A hook specification as configured by the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookSpec {
    /// The event this hook reacts to.
    pub event: HookEvent,
    /// An optional matcher (tool name / command pattern) narrowing the event.
    pub matcher: Option<String>,
    /// Which command kind executes.
    pub command: HookCommand,
    /// Sync (await) vs async / asyncRewake.
    pub mode: HookMode,
    /// Run once and then remove the hook.
    pub once: bool,
    /// Per-hook execution timeout.
    pub timeout: Duration,
    /// Soft-fail a `blocked` decision from this hook into `continue`.
    pub continue_on_block: bool,
    /// Failure semantics when the hook command fails.
    pub failure: FailurePolicy,
    /// What happens when the hook times out.
    pub on_timeout: TimeoutPolicy,
    /// Environment variables (names) the hook process may see.
    pub allowed_env_vars: Vec<String>,
    /// Extra environment variables injected into this hook's process. A
    /// value may be a `vault://` reference resolved at dispatch; anything
    /// else injects byte-identical. This is explicit per-hook operator
    /// intent — the `allowed_env_vars` whitelist keeps governing the
    /// INHERITED process environment only (REQ-SHADOW-040-HOOKS).
    pub env: Vec<(String, String)>,
    /// True when the hook came from a managed/policy source.
    pub managed: bool,
    /// The operator-facing name carried into diagnostics and denial reasons
    /// (contract 163). Empty for hooks built without a label; config-assembled
    /// hooks set it to their config path (e.g. `hooks.pre_tool_use`).
    pub label: String,
}

impl HookSpec {
    /// A minimal synchronous hook with a default timeout and `FailedContinue`.
    #[must_use]
    pub fn new(event: HookEvent, command: HookCommand) -> Self {
        Self {
            event,
            matcher: None,
            command,
            mode: HookMode::Sync,
            once: false,
            timeout: Duration::from_secs(30),
            continue_on_block: false,
            failure: FailurePolicy::FailedContinue,
            on_timeout: TimeoutPolicy::Pass,
            allowed_env_vars: Vec::new(),
            env: Vec::new(),
            managed: false,
            label: String::new(),
        }
    }

    /// Injects extra environment variables (values may be `vault://`
    /// references resolved at dispatch; see the field docs).
    #[must_use]
    pub fn with_env_vars(mut self, env: Vec<(String, String)>) -> Self {
        self.env = env;
        self
    }

    /// Names the hook in diagnostics and denial reasons (contract 163).
    #[must_use]
    pub fn labeled(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Binds the hook to a tool / command matcher.
    #[must_use]
    pub fn matching(mut self, matcher: impl Into<String>) -> Self {
        self.matcher = Some(matcher.into());
        self
    }

    /// Runs the hook in the background (async / asyncRewake).
    #[must_use]
    pub fn mode(mut self, mode: HookMode) -> Self {
        self.mode = mode;
        self
    }

    /// Removes the hook after its first run.
    #[must_use]
    pub fn once(mut self) -> Self {
        self.once = true;
        self
    }

    /// Overrides the per-hook timeout.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Soft-fails a `blocked` decision into `continue`.
    #[must_use]
    pub fn continue_on_block(mut self) -> Self {
        self.continue_on_block = true;
        self
    }

    /// Sets the failure semantics.
    #[must_use]
    pub fn failure(mut self, failure: FailurePolicy) -> Self {
        self.failure = failure;
        self
    }

    /// Sets what happens when the hook times out.
    #[must_use]
    pub fn on_timeout(mut self, policy: TimeoutPolicy) -> Self {
        self.on_timeout = policy;
        self
    }

    /// Sets the environment-variable whitelist.
    #[must_use]
    pub fn allowed_env_vars(mut self, vars: Vec<String>) -> Self {
        self.allowed_env_vars = vars;
        self
    }

    /// Marks the hook as managed (policy-provided).
    #[must_use]
    pub fn managed(mut self) -> Self {
        self.managed = true;
        self
    }
}

/// A registered, runnable hook. Keeps a run counter for `once` removal.
#[derive(Debug)]
pub struct Hook {
    /// The hook specification.
    pub spec: HookSpec,
    /// The number of times this hook has run.
    pub(crate) runs: AtomicU64,
}

impl Hook {
    /// Wraps a specification into a runnable hook.
    #[must_use]
    pub fn new(spec: HookSpec) -> Self {
        Self {
            spec,
            runs: AtomicU64::new(0),
        }
    }

    /// True when the hook has already run its `once` quota.
    #[must_use]
    pub fn exhausted(&self) -> bool {
        self.spec.once && self.runs.load(Ordering::Relaxed) >= 1
    }

    /// Marks one run.
    pub fn mark_run(&self) {
        self.runs.fetch_add(1, Ordering::Relaxed);
    }
}

/// The hook catalogue with global safety controls.
///
/// `disable_all_hooks` and `allow_managed_hooks_only` are hard gates enforced
/// here so no caller can bypass them (contract 013 安全边界).
#[derive(Debug, Default)]
pub struct HookRegistry {
    hooks: Vec<Hook>,
    disable_all: bool,
    managed_only: bool,
}

impl HookRegistry {
    /// An empty registry with both gates off.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a hook. Multiple hooks may share an event and matcher; they
    /// all run in registration order. Hot reload replaces the whole registry
    /// rather than deduplicating here, so same-kind hooks for one event are
    /// never silently dropped.
    pub fn add(&mut self, hook: Hook) {
        self.hooks.push(hook);
    }

    /// Hard-disables every hook.
    pub fn disable_all(&mut self, disabled: bool) {
        self.disable_all = disabled;
    }

    /// Restricts execution to managed (policy-provided) hooks.
    pub fn allow_managed_only(&mut self, restricted: bool) {
        self.managed_only = restricted;
    }

    /// True when hooks are globally disabled.
    #[must_use]
    pub fn is_disabled(&self) -> bool {
        self.disable_all
    }

    /// The registered hooks, respecting the global safety gates.
    #[must_use]
    pub fn hooks(&self) -> Vec<&Hook> {
        self.hooks
            .iter()
            .filter(|_| !self.disable_all)
            .filter(|hook| !self.managed_only || hook.spec.managed)
            .collect()
    }

    /// The hooks that should run for `event` (and `matcher`, when the event is
    /// tool/permission scoped), excluding exhausted `once` hooks.
    ///
    /// A hook's own matcher always narrows: when the caller supplies no
    /// candidate (`matcher: None`, e.g. a non-tool event), a tool-scoped hook
    /// does not silently widen to match-everything — it only runs when it
    /// declared no matcher itself.
    #[must_use]
    pub fn hooks_for(&self, event: HookEvent, matcher: Option<&str>) -> Vec<&Hook> {
        self.hooks()
            .into_iter()
            .filter(|hook| hook.spec.event == event)
            .filter(|hook| match (hook.spec.matcher.as_deref(), matcher) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(pattern), Some(candidate)) => matches_wildcard(pattern, candidate),
            })
            .filter(|hook| !hook.exhausted())
            .collect()
    }

    /// The total number of registered hooks (for diagnostics).
    #[must_use]
    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    /// True when no hooks are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }
}

/// Wildcard matcher supporting a trailing `*` (tool prefix / command pattern).
#[must_use]
fn matches_wildcard(pattern: &str, candidate: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix('*') {
        candidate.starts_with(prefix)
    } else {
        pattern == candidate
    }
}
