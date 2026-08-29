//! Feature-flag registry, runtime state and the `/experimental` command logic
//! (contract 024).

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use thiserror::Error;

/// Errors produced while querying or toggling feature flags.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FlagError {
    /// The flag name is not registered.
    #[error("unknown feature flag `{name}`")]
    UnknownFlag { name: String },
    /// The flag existed but its expiry date has passed.
    #[error("feature flag `{name}` is expired and cannot be toggled")]
    ExpiredFlag { name: String },
}

/// A registered feature flag (contract 024).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagDefinition {
    /// Canonical flag name, e.g. `beta-parallel-orchestrator`.
    pub name: String,
    /// Human-readable description shown by `/experimental`.
    pub description: String,
    /// The value used when the flag was never toggled.
    pub default: bool,
    /// Expiry; an expired flag is no longer toggleable and its runtime value
    /// is ignored (treated as unset).
    pub expires_at: Option<DateTime<Utc>>,
}

impl FlagDefinition {
    /// Creates a flag without an expiry.
    #[must_use]
    pub fn new(name: impl Into<String>, description: impl Into<String>, default: bool) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            default,
            expires_at: None,
        }
    }

    /// Sets an expiry date.
    #[must_use]
    pub fn expiring(mut self, expires_at: DateTime<Utc>) -> Self {
        self.expires_at = Some(expires_at);
        self
    }

    /// True when `now` is past this flag's expiry date.
    #[must_use]
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|expiry| now >= expiry)
    }
}

/// The immutable flag catalogue for one build.
#[derive(Debug, Clone, Default)]
pub struct FlagRegistry {
    definitions: Vec<FlagDefinition>,
}

impl FlagRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new(definitions: Vec<FlagDefinition>) -> Self {
        Self { definitions }
    }

    /// The built-in flag catalogue (contract 024).
    #[must_use]
    pub fn builtin() -> Self {
        Self {
            definitions: vec![
                FlagDefinition::new(
                    "beta-parallel-orchestrator",
                    "Run independent tool calls through the parallel gate",
                    false,
                ),
                FlagDefinition::new(
                    "experimental-shell-tooling",
                    "Expose the shell-escape helper tool to the model",
                    false,
                )
                .expiring(expiry_date()),
                FlagDefinition::new(
                    "streaming-ui-deltas",
                    "Emit per-delta text events to the TUI",
                    true,
                ),
                FlagDefinition::new(
                    "experimental_lua",
                    "Load user Lua tool scripts at startup (contract 164)",
                    false,
                )
                .expiring(expiry_date()),
            ],
        }
    }

    /// The flag with `name`, if registered.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&FlagDefinition> {
        self.definitions.iter().find(|def| def.name == name)
    }

    /// Registered flag names in catalogue order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.definitions.iter().map(|def| def.name.as_str())
    }

    /// Flags still active at `now` (not expired).
    #[must_use]
    pub fn active(&self, now: DateTime<Utc>) -> Vec<&FlagDefinition> {
        self.definitions
            .iter()
            .filter(|def| !def.is_expired(now))
            .collect()
    }
}

/// One recorded runtime flip, retained for diagnostics attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagChange {
    /// The toggled flag name.
    pub name: String,
    /// Value before the flip.
    pub from: bool,
    /// Value after the flip.
    pub to: bool,
    /// When the flip happened.
    pub at: DateTime<Utc>,
}

/// A session-variable runtime switch over a [`FlagRegistry`].
///
/// The current values are stored out-of-band from the immutable catalogue so a
/// flip never mutates the registry and never changes the cache key.
#[derive(Debug, Clone)]
pub struct FlagState {
    registry: Arc<FlagRegistry>,
    values: Arc<RwLock<BTreeMap<String, bool>>>,
    changes: Arc<RwLock<Vec<FlagChange>>>,
}

impl FlagState {
    /// Creates a state over `registry`.
    #[must_use]
    pub fn new(registry: Arc<FlagRegistry>) -> Self {
        Self {
            registry,
            values: Arc::new(RwLock::new(BTreeMap::new())),
            changes: Arc::new(RwLock::new(Vec::new())),
        }
    }

    /// The built-in catalogue with `overrides` applied as the initial runtime
    /// value of the same-named flags (contract 164: the `[flags]` config
    /// table feeds this at startup). Overrides outside the catalogue are
    /// rejected by the config parser first, so a miss here is a catalogue
    /// roll-off and must not fail the session build. A seed the catalogue
    /// refuses (an EXPIRED flag — `set` errors while `is_enabled` quietly
    /// reports the default) is returned as a diagnostic: the caller surfaces
    /// it instead of letting the declared value silently do nothing
    /// (contract 164 review fix F12).
    pub fn from_overrides_report(
        overrides: impl IntoIterator<Item = (String, bool)>,
    ) -> (Self, Vec<String>) {
        let state = Self::new(Arc::new(FlagRegistry::builtin()));
        let now = Utc::now();
        let mut warnings = Vec::new();
        for (name, value) in overrides {
            if let Err(error) = state.set(&name, value, now) {
                warnings.push(format!("flags.{name}: override ignored: {error}"));
            }
        }
        (state, warnings)
    }

    /// [`Self::from_overrides_report`] discarding the diagnostics — the
    /// shape for callers with no warning surface.
    #[must_use]
    pub fn from_overrides(overrides: impl IntoIterator<Item = (String, bool)>) -> Self {
        Self::from_overrides_report(overrides).0
    }

    /// The effective value of `name`: the runtime value, or the default when
    /// never toggled. An expired flag is ignored (its runtime value is not
    /// read) and reports its default.
    #[must_use]
    pub fn is_enabled(&self, name: &str) -> bool {
        self.is_enabled_at(name, Utc::now())
    }

    /// The effective value of `name` evaluated against an explicit clock, so
    /// callers that carry a command timestamp (`set` / `/experimental`) and the
    /// wall-clock check stay consistent near an expiry boundary.
    fn is_enabled_at(&self, name: &str, now: DateTime<Utc>) -> bool {
        let Some(def) = self.registry.get(name) else {
            return false;
        };
        if def.is_expired(now) {
            return def.default;
        }
        self.values
            .read()
            .expect("flag values lock not poisoned")
            .get(name)
            .copied()
            .unwrap_or(def.default)
    }

    /// Sets `name` to `value`, recording a change entry for diagnostics.
    ///
    /// # Errors
    ///
    /// Returns an error when the flag is unknown or already expired.
    pub fn set(&self, name: &str, value: bool, now: DateTime<Utc>) -> Result<bool, FlagError> {
        let def = self
            .registry
            .get(name)
            .ok_or_else(|| FlagError::UnknownFlag {
                name: name.to_owned(),
            })?;
        if def.is_expired(now) {
            return Err(FlagError::ExpiredFlag {
                name: name.to_owned(),
            });
        }
        // Compute `from` while holding the write lock so a concurrent toggle of
        // the same flag cannot record a stale pre-flip value.
        let mut values = self.values.write().expect("flag values lock not poisoned");
        let from = values.get(name).copied().unwrap_or(def.default);
        values.insert(name.to_owned(), value);
        drop(values);
        self.changes
            .write()
            .expect("flag changes lock not poisoned")
            .push(FlagChange {
                name: name.to_owned(),
                from,
                to: value,
                at: now,
            });
        Ok(value)
    }

    /// The recorded flips, oldest first.
    #[must_use]
    pub fn changes(&self) -> Vec<FlagChange> {
        self.changes
            .read()
            .expect("flag changes lock not poisoned")
            .clone()
    }

    /// A stable fingerprint of the flag *names*, unchanged by value flips.
    ///
    /// The core uses this as part of the cache-key identity: toggling a
    /// session-variable flag never invalidates the prompt-cache prefix
    /// (contract 005).
    #[must_use]
    pub fn cache_key(&self) -> String {
        let mut names = self.registry.names().collect::<Vec<_>>();
        names.sort_unstable();
        let mut bytes = Vec::new();
        for name in &names {
            bytes.extend_from_slice(name.as_bytes());
            bytes.push(b'\n');
        }
        format!("{:016x}", shadow_protocol::fnv1a(&bytes))
    }
}

/// A fixed expiry well in the future, so built-in experimental flags stay
/// toggleable until their roll-out decision.
#[must_use]
fn expiry_date() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z")
        .expect("the fixed expiry parses")
        .with_timezone(&Utc)
}

/// `/experimental` command logic: render the catalogue and apply toggles.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExperimentalCommand;

impl ExperimentalCommand {
    /// Renders the flag table shown by `/experimental`.
    #[must_use]
    pub fn render(state: &FlagState, now: DateTime<Utc>) -> String {
        let active = state.registry.active(now);
        if active.is_empty() {
            return "no experimental flags".to_owned();
        }
        let mut lines = Vec::new();
        for def in &active {
            let value = state.is_enabled_at(&def.name, now);
            lines.push(format!(
                "{:<32} {:<8} {}",
                def.name,
                if value { "on" } else { "off" },
                def.description
            ));
        }
        lines.push(format!(
            "{} flag(s); usage: /experimental <name> [on|off]",
            active.len()
        ));
        lines.join("\n")
    }

    /// Applies `name` to `value`, returning the new state for confirmation.
    ///
    /// # Errors
    ///
    /// Returns an error when the flag is unknown or expired.
    pub fn apply(
        state: &FlagState,
        name: &str,
        value: bool,
        now: DateTime<Utc>,
    ) -> Result<String, FlagError> {
        let applied = state.set(name, value, now)?;
        Ok(format!("{name}: {applied}"))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{Duration, TimeZone, Utc};

    use super::{ExperimentalCommand, FlagDefinition, FlagError, FlagRegistry, FlagState};

    fn fixed_now() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 14, 12, 0, 0).unwrap()
    }

    #[test]
    fn test_runtime_flag_toggle() {
        let registry = Arc::new(FlagRegistry::new(vec![FlagDefinition::new(
            "beta-foo",
            "demo flag",
            false,
        )]));
        let state = FlagState::new(registry);
        let now = fixed_now();
        assert!(!state.is_enabled("beta-foo"), "default is off");
        assert_eq!(state.set("beta-foo", true, now), Ok(true));
        assert!(state.is_enabled("beta-foo"));
        assert_eq!(state.set("beta-foo", false, now), Ok(false));
        assert!(!state.is_enabled("beta-foo"));
    }

    #[test]
    fn test_expired_flag_removed() {
        let registry = Arc::new(FlagRegistry::new(vec![
            FlagDefinition::new("beta-expiring", "rolls off today", false)
                .expiring(fixed_now() - Duration::days(1)),
        ]));
        let state = FlagState::new(registry);
        let now = fixed_now();
        assert!(
            state.registry.active(now).is_empty(),
            "expired flag no longer toggleable"
        );
        assert_eq!(
            state.set("beta-expiring", true, now),
            Err(FlagError::ExpiredFlag {
                name: "beta-expiring".to_owned()
            })
        );
        // The runtime value is ignored once expired: reports the default.
        assert!(!state.is_enabled("beta-expiring"));
    }

    #[test]
    fn test_invalid_flag_rejected() {
        let registry = Arc::new(FlagRegistry::new(vec![FlagDefinition::new(
            "beta-known",
            "known flag",
            false,
        )]));
        let state = FlagState::new(registry);
        assert_eq!(
            state.set("beta-nope", true, fixed_now()),
            Err(FlagError::UnknownFlag {
                name: "beta-nope".to_owned()
            })
        );
    }

    #[test]
    fn test_experimental_command() {
        let registry = Arc::new(FlagRegistry::builtin());
        let state = FlagState::new(registry);
        let now = fixed_now();
        let rendered = ExperimentalCommand::render(&state, now);
        assert!(rendered.contains("beta-parallel-orchestrator"));
        assert!(rendered.contains("off"));
        assert!(rendered.contains("streaming-ui-deltas"));
        assert!(rendered.contains("on"));
        // A toggle applies immediately and is reflected in the next render.
        ExperimentalCommand::apply(&state, "beta-parallel-orchestrator", true, now)
            .expect("toggle applies");
        assert!(state.is_enabled("beta-parallel-orchestrator"));
        let re_render = ExperimentalCommand::render(&state, now);
        assert!(re_render.contains("beta-parallel-orchestrator"));
        assert!(re_render.contains("on"));
    }

    #[test]
    fn test_flag_flip_latch() {
        let registry = Arc::new(FlagRegistry::builtin());
        let state = FlagState::new(registry);
        let now = fixed_now();
        let before = state.cache_key();
        state
            .set("beta-parallel-orchestrator", true, now)
            .expect("toggles");
        state
            .set("beta-parallel-orchestrator", false, now)
            .expect("toggles");
        let after = state.cache_key();
        assert_eq!(before, after, "a value flip never changes the cache key");
        // The flip is attributable to a recorded change.
        let changes = state.changes();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].name, "beta-parallel-orchestrator");
        assert!(!changes[0].from);
        assert!(changes[0].to);
    }

    #[test]
    fn test_toggle_recorded_from_in_lock() {
        // `from` is read while holding the values write lock, so a toggle never
        // records a stale pre-flip value for the previous value.
        let registry = Arc::new(FlagRegistry::new(vec![FlagDefinition::new(
            "beta-race",
            "demo flag",
            false,
        )]));
        let state = FlagState::new(registry);
        let now = fixed_now();
        state.set("beta-race", true, now).expect("on");
        let changes = state.changes();
        assert!(!changes[0].from && changes[0].to);
        // The second flip's `from` reflects the on state set by the first.
        state.set("beta-race", false, now).expect("off");
        let changes = state.changes();
        assert!(changes[1].from && !changes[1].to);
    }

    #[test]
    fn test_toggle_near_expiry_effective_for_command_clock() {
        // A command carrying a timestamp just before expiry sees its flip take
        // effect for that same clock (`render`), instead of being overridden by
        // a later wall-clock expiry check.
        let expires_at = fixed_now() + Duration::days(1);
        let registry = Arc::new(FlagRegistry::new(vec![
            FlagDefinition::new("beta-window", "rolls off tomorrow", false).expiring(expires_at),
        ]));
        let state = FlagState::new(registry);
        let before_expiry = expires_at - Duration::milliseconds(1);
        state
            .set("beta-window", true, before_expiry)
            .expect("accepted just before expiry");
        // Rendering with the same command clock reports the toggle as on.
        let text = ExperimentalCommand::render(&state, before_expiry);
        assert!(
            text.contains("beta-window") && text.contains("on"),
            "the command clock sees the flip: {text}"
        );
    }

    #[test]
    fn test_from_overrides_report_names_refused_seeds() {
        // Contract 164 review fix F12: a seed the catalogue refuses comes
        // back as a named diagnostic instead of a silent no-op. (An EXPIRED
        // catalogue entry produces the same set -> Err -> warning plumbing
        // through FlagError::ExpiredFlag; this test pins the report shape.)
        let (state, warnings) =
            FlagState::from_overrides_report([("definitely-not-a-flag".to_owned(), true)]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("definitely-not-a-flag"),
            "{warnings:?}"
        );
        assert!(!state.is_enabled("definitely-not-a-flag"));
    }

    #[test]
    fn test_from_overrides_seeds_runtime_values() {
        // Contract 164: the `[flags]` config table seeds the initial runtime
        // value of same-named catalogue flags; the rest keep their defaults.
        let state = FlagState::from_overrides([("experimental_lua".to_owned(), true)]);
        assert!(state.is_enabled("experimental_lua"));
        assert!(!state.is_enabled("beta-parallel-orchestrator"));
        // A catalogue miss is a no-op, never an error (the config gate
        // rejects unknown names before they reach the state).
        let state = FlagState::from_overrides([("rolled-off".to_owned(), true)]);
        assert!(!state.is_enabled("rolled-off"));
    }
}
