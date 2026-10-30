//! Feature-flag registry, runtime state and the `/experimental` command logic
//! (contract 024).

use std::collections::{BTreeMap, VecDeque};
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
    /// Expiry; an expired flag is no longer toggleable and reads as off:
    /// the runtime value is ignored, so a `default = true` flag cannot
    /// keep silently taking effect once it rolls off (the visibility,
    /// controllability and effective-value faces agree: expiry means
    /// the flag is gone).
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

    /// The built-in flag catalogue (contract 024). Names are stable
    /// identifiers: `experimental_lua` predates the kebab-case convention of
    /// the other entries and keeps its spelling for `[flags]` config-key
    /// stability (a rename would strand existing user tables).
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
                // Dual-gate experimental channel (contract 164): the config
                // key and the catalogue membership both gate the load.
                FlagDefinition::new(
                    "experimental_lua",
                    "Load user Lua tool scripts at startup",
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

/// How a wired flag's production consumer reads it (contract 221
/// revision): `Live` means a flip lands in the running session;
/// `AtStartup` means the consumer reads the flag once at session assembly,
/// so a flip takes effect at the next session start. The faces annotate
/// this instead of letting an `on` confirmation overstate the effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagWiring {
    /// The consumer re-reads the flag during the session.
    Live,
    /// The consumer reads the flag only at session assembly.
    AtStartup,
}

/// The catalogue names with a production consumer, and how that consumer
/// reads them (contract 221): the declarative ledger `render` and `apply`
/// annotate against. Every name here must exist in [`FlagRegistry::builtin`]
/// (the catalogue guard test pins it), the cli-side source scan pins the
/// production literal readers onto this ledger in both directions, and a
/// flag outside this list flips as a no-op — `render` says so.
/// `Live` currently has NO carrier in this table (review NF-7 batch 4a):
/// it stays because contract 221 declares the three-arm annotation
/// vocabulary (`live-wired names need no annotation`); the arms are all
/// pinned by the in-module wiring_note test so a future carrier cannot
/// silently break the note shape.
pub const WIRED_FLAGS: [(&str, FlagWiring); 1] = [("experimental_lua", FlagWiring::AtStartup)];

/// The `render` / `apply` annotation for one catalogue flag: unwired names
/// say so, startup-wired names say the flip lands next session, live-wired
/// names need no annotation. One vocabulary for both faces (contract 221).
fn wiring_note(name: &str) -> &'static str {
    match WIRED_FLAGS.iter().find(|(wired, _)| *wired == name) {
        Some((_, FlagWiring::AtStartup)) => " (takes effect next session)",
        // The `Live` arm (review NF-7 batch 4a) is reserved by contract 221
        // and has NO carrier today; it shares the None body, so it cannot
        // be tested independently — the pin below covers the reachable
        // arms and the exhaustive match covers the reserved one.
        Some((_, FlagWiring::Live)) | None => "",
    }
}

/// The `render` / `apply` annotation for one catalogue flag (review F10,
/// batch 4b — apply rides the same face since NF-2): the wiring note, or
/// the explicit `not yet wired` marker for a flag with no production
/// consumer (a flip on it would be a no-op, and neither face hides that).
fn wired_annotation(name: &str) -> &'static str {
    if WIRED_FLAGS.iter().any(|(wired, _)| *wired == name) {
        wiring_note(name)
    } else {
        " (not yet wired)"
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

/// The recorded-flip ledger's retention cap (contract 024 revision):
/// attribution needs the recent window, not unbounded history — the ledger
/// keeps the most recent 256 flips.
const CHANGES_CAP: usize = 256;

/// A session-variable runtime switch over a [`FlagRegistry`].
///
/// The current values are stored out-of-band from the immutable catalogue so
/// a flip never mutates the registry and never touches the prompt surface:
/// toggling a flag leaves the request bytes unchanged (contract 005 latch
/// discipline; the end-to-end guard is contract 221's
/// `test_flag_flip_preserves_request_bytes`).
#[derive(Debug, Clone)]
pub struct FlagState {
    registry: Arc<FlagRegistry>,
    values: Arc<RwLock<BTreeMap<String, bool>>>,
    changes: Arc<RwLock<VecDeque<FlagChange>>>,
}

impl FlagState {
    /// Creates a state over `registry`.
    #[must_use]
    pub fn new(registry: Arc<FlagRegistry>) -> Self {
        Self {
            registry,
            values: Arc::new(RwLock::new(BTreeMap::new())),
            changes: Arc::new(RwLock::new(VecDeque::new())),
        }
    }

    /// Writes `name` to `value` as INITIAL STATE without recording a flip.
    /// Seeding from the `[flags]` config table is not an operator action, so
    /// it must not occupy the diagnostics flip ledger (a 256-entry window a
    /// config line would evict a real flip from). Refused seeds (unknown or
    /// expired names) stay the caller's diagnostic, reported from the
    /// caller — this arm only applies accepted ones.
    fn seed(&self, name: &str, value: bool, now: DateTime<Utc>) -> Result<(), FlagError> {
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
        shadow_protocol::lock::write(&self.values).insert(name.to_owned(), value);
        Ok(())
    }

    /// The built-in catalogue with `overrides` applied as the initial runtime
    /// value of the same-named flags (contract 164: the `[flags]` config
    /// table feeds this at startup). The config gate
    /// (`shadow-config::flags_from_config`) hard-fails unknown names before
    /// they reach this constructor — the typo discipline, so a rolled-off
    /// flag's stale `[flags]` key fails the STARTUP there and the operator
    /// removes the key. A seed this catalogue still refuses (an EXPIRED
    /// flag — `set` errors while `is_enabled` quietly reports off, see the
    /// read-face doc) is degraded to a named diagnostic here, never a
    /// silent no-op (contract 164 review fix F12).
    pub fn from_overrides_report(
        overrides: impl IntoIterator<Item = (String, bool)>,
    ) -> (Self, Vec<String>) {
        Self::from_overrides_report_at(overrides, Utc::now())
    }

    /// [`Self::from_overrides_report`] against an explicit clock — the seam
    /// that keeps expiry behavior off the wall clock (contract 024
    /// revision). Private: the production entry stays the wall-clock form.
    fn from_overrides_report_at(
        overrides: impl IntoIterator<Item = (String, bool)>,
        now: DateTime<Utc>,
    ) -> (Self, Vec<String>) {
        let state = Self::new(Arc::new(FlagRegistry::builtin()));
        let mut warnings = Vec::new();
        // A seed writes initial state through `seed`, NOT `set`: the flip
        // ledger records OPERATOR flips for diagnostics attribution, and a
        // startup config value is initial state, not a flip — recording it
        // would misread the config line as "someone flipped this at boot"
        // and spend a ledger slot on it.
        for (name, value) in overrides {
            if let Err(error) = state.seed(&name, value, now) {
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
    /// never toggled. An expired flag reads as OFF — its runtime value is
    /// not read, so a `default = true` flag cannot keep taking effect invisibly
    /// once it rolls off: the catalogue hides it (`active` drops it), `set`
    /// refuses it, and the read face agrees by reporting `false`. An UNKNOWN
    /// name also silently reports `false` — there is no error arm on this
    /// read face by design (review NF-3, batch 4b): unknown-name DIAGNOSIS
    /// lives in the command faces, which refuse unknown names outright
    /// (`apply`'s unknown-flag error, config's `[flags]` hard-fail). A
    /// production reader misspelling a flag name is pinned from the other
    /// direction by the cli-side reader guards
    /// (`test_production_flag_reader_in_catalogue` and the wired-ledger scan).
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
            // Expired means off, NOT "fall back to default": a default=true
            // flag that fell back would be permanently on yet invisible in
            // the catalogue and untoggleable — the three faces (visibility,
            // controllability, effective value) must agree that expiry is
            // removal.
            return false;
        }
        shadow_protocol::lock::read(&self.values)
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
        // The value write and the ledger push share ONE critical section
        // (third-party review 2026-10-05, flags NF-5): the former released
        // the values lock before acquiring the changes lock, so two
        // concurrent flips of the same flag could commit B's value first
        // and A's ledger line first — the ledger then read B→B (a phantom
        // empty flip) and the recorded order diverged from the value
        // order. Holding values across the ledger push serializes same-flag
        // flips; `changes` is taken second, the same order every other
        // reader of the pair uses, so no deadlock is possible.
        let mut values = shadow_protocol::lock::write(&self.values);
        let from = values.get(name).copied().unwrap_or(def.default);
        values.insert(name.to_owned(), value);
        // A same-value set is not a FLIP (batch 4c2, third-party review
        // NF-6): recording it pushed B→B lines into the 256-entry window
        // and evicted real flips. The ledger records transitions only; the
        // critical section (NF-5) is unchanged — values still guards the
        // read-and-insert, and `changes` is only taken when a transition
        // actually happened.
        if from != value {
            let mut changes = shadow_protocol::lock::write(&self.changes);
            changes.push_back(FlagChange {
                name: name.to_owned(),
                from,
                to: value,
                at: now,
            });
            if changes.len() > CHANGES_CAP {
                changes.pop_front();
            }
        }
        Ok(value)
    }

    /// The recorded flips in PUSH (arrival) order, oldest first, capped at
    /// the most recent 256 entries (the retention window, not the full
    /// history). `FlagChange.at` is the CALLER's clock — command handlers
    /// may pass a command timestamp rather than wall time — so it is NOT
    /// guaranteed monotone across entries (a clock step-back or two flips
    /// sharing one timestamp are both representable); consumers that sort
    /// or window by `at` must treat push order, not `at`, as the
    /// authoritative sequence.
    #[must_use]
    pub fn changes(&self) -> Vec<FlagChange> {
        shadow_protocol::lock::read(&self.changes)
            .iter()
            .cloned()
            .collect()
    }
}

/// A fixed expiry well in the future, so built-in experimental flags stay
/// toggleable until their roll-out decision.
#[must_use]
fn expiry_date() -> DateTime<Utc> {
    // NF-8 (batch 4c2): the fixed expiry parses ONCE — `builtin()` called
    // this twice per build, re-running the RFC3339 parse for a compile-
    // time constant (the same once-only shape the sensitive-keys table
    // uses).
    static EXPIRY: std::sync::OnceLock<DateTime<Utc>> = std::sync::OnceLock::new();
    *EXPIRY.get_or_init(|| {
        DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z")
            .expect("the fixed expiry parses")
            .with_timezone(&Utc)
    })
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
                "{:<32} {:<8} {}{}",
                def.name,
                if value { "on" } else { "off" },
                def.description,
                wired_annotation(&def.name),
            ));
        }
        lines.push(format!(
            "{} flag(s); usage: /experimental [<name> [on|off]]",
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
        // The confirmation carries the same vocabulary as `render` — one
        // command face, one lexicon (contract 221) — and, like `render`,
        // never overstates the effect: a zero-consumer flag reads back with
        // the same `(not yet wired)` marker (review NF-2, batch 4b — the
        // confirmation previously dropped the marker, so flipping a no-op
        // flag looked like it took effect), and a startup-only wired flag
        // says the flip lands next session.
        let note = wired_annotation(name);
        Ok(format!(
            "{name}: {}{note}",
            if applied { "on" } else { "off" }
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{Duration, TimeZone, Utc};

    use super::{
        ExperimentalCommand, FlagDefinition, FlagError, FlagRegistry, FlagState, WIRED_FLAGS,
        wiring_note,
    };

    fn fixed_now() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 8, 14, 12, 0, 0)
            .single()
            .expect("valid fixed timestamp")
    }

    #[test]
    fn test_apply_confirmation_carries_wired_annotation() {
        // Review NF-2 (batch 4b): the apply confirmation rides the same
        // `wired_annotation` as `render` — flipping a zero-consumer flag
        // says so, instead of a bare "name: on" that reads as effective.
        let state = FlagState::from_overrides(Vec::new());
        let confirmation =
            ExperimentalCommand::apply(&state, "beta-parallel-orchestrator", true, fixed_now())
                .expect("catalogue flag applies");
        assert_eq!(
            confirmation, "beta-parallel-orchestrator: on (not yet wired)",
            "an unwired flip names itself unwired"
        );
        // A startup-wired flag keeps its next-session note on apply.
        let confirmation =
            ExperimentalCommand::apply(&state, "experimental_lua", true, fixed_now())
                .expect("wired flag applies");
        assert_eq!(
            confirmation, "experimental_lua: on (takes effect next session)",
            "the startup note rides the confirmation"
        );
    }

    #[test]
    fn test_wiring_note_arms_pinned() {
        // 2026-10-06 批4a NF-7 (review B2 shape): the reachable arms are
        // pinned through the production function; the reserved `Live` arm
        // shares the `None` body and is covered by the exhaustive match,
        // not by a synthetic-table test that could never fail
        // independently.
        assert_eq!(
            wiring_note("experimental_lua"),
            " (takes effect next session)",
            "startup-wired names annotate"
        );
        assert_eq!(
            wiring_note("not_a_real_flag"),
            "",
            "unwired names carry no note on apply"
        );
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
        // The runtime value is ignored once expired: the flag reads as off
        // (a default=true flag must not stay silently on after roll-off).
        assert!(!state.is_enabled("beta-expiring"));
    }

    #[test]
    fn test_expired_default_true_flag_reads_off() {
        // Expiry is removal on all three faces: `active` drops the flag from
        // the catalogue, `set` refuses it, and the read face reports off —
        // NOT the default. A default=true flag that fell back to its default
        // would be permanently on yet invisible and untoggleable.
        let registry = Arc::new(FlagRegistry::new(vec![
            FlagDefinition::new("beta-on-by-default", "was on by default", true)
                .expiring(fixed_now() - Duration::days(1)),
        ]));
        let state = FlagState::new(registry);
        let now = fixed_now();
        assert!(
            state.registry.active(now).is_empty(),
            "expired flag leaves the catalogue"
        );
        assert_eq!(
            state.set("beta-on-by-default", false, now),
            Err(FlagError::ExpiredFlag {
                name: "beta-on-by-default".to_owned()
            }),
            "expired flag cannot be toggled"
        );
        assert!(
            !state.is_enabled("beta-on-by-default"),
            "an expired default=true flag reads off, not its default"
        );
    }

    #[test]
    fn test_invalid_flag_rejected_24() {
        test_invalid_flag_rejected();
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
        // Contract 221: a flag without a production consumer says so — a
        // toggle on it would be a no-op, and the render never hides that.
        assert!(rendered.contains("not yet wired"));
        // Contract 221 revision: the wired ledger carries the wiring kind —
        // experimental_lua's consumer reads at assembly, so both faces say
        // the flip lands next session instead of overstating the effect.
        assert!(rendered.contains("takes effect next session"), "{rendered}");
        let startup_flip = ExperimentalCommand::apply(&state, "experimental_lua", true, now)
            .expect("flip applies");
        assert!(
            startup_flip.contains("experimental_lua: on (takes effect next session)"),
            "{startup_flip}"
        );
        // A toggle applies immediately and is reflected in the next render;
        // the confirmation carries the same on/off vocabulary (contract 221).
        let confirmation =
            ExperimentalCommand::apply(&state, "beta-parallel-orchestrator", true, now)
                .expect("toggle applies");
        assert!(
            confirmation.contains("beta-parallel-orchestrator: on"),
            "{confirmation}"
        );
        assert!(state.is_enabled("beta-parallel-orchestrator"));
        let re_render = ExperimentalCommand::render(&state, now);
        assert!(re_render.contains("beta-parallel-orchestrator"));
        assert!(re_render.contains("on"));
    }

    #[test]
    fn test_same_value_sets_skip_the_ledger() {
        // Batch 4c2 (third-party review NF-6): a same-value set is not a
        // FLIP — recording it pushed B→B lines into the 256-entry window
        // and evicted real flips.
        let registry = Arc::new(FlagRegistry::builtin());
        let state = FlagState::new(registry);
        let now = fixed_now();
        for _ in 0..super::CHANGES_CAP + 10 {
            state
                .set("beta-parallel-orchestrator", false, now)
                .expect("sets");
        }
        assert!(
            state.changes().is_empty(),
            "no phantom flips recorded: {:?}",
            state.changes()
        );
        state
            .set("beta-parallel-orchestrator", true, now)
            .expect("flips");
        let changes = state.changes();
        assert_eq!(changes.len(), 1, "the real flip survives, unevicted");
        assert!(!changes[0].from && changes[0].to);
    }

    #[test]
    fn test_changes_capped_ring() {
        // Contract 024 revision: the flip ledger keeps the most recent 256
        // entries — a long session of toggles is bounded memory, and the
        // window's oldest entry is the first flip that survived the cap.
        let registry = Arc::new(FlagRegistry::builtin());
        let state = FlagState::new(registry);
        let now = fixed_now();
        let total = super::CHANGES_CAP + 44;
        for index in 0..total {
            state
                .set("beta-parallel-orchestrator", index % 2 == 0, now)
                .expect("toggles");
        }
        let changes = state.changes();
        assert_eq!(changes.len(), super::CHANGES_CAP);
        // The retained window starts at flip 44: its `from` is flip 43's
        // value (false), and the last entry is flip 299 (odd index → false).
        assert!(!changes[0].from && changes[0].to);
        assert!(!changes[super::CHANGES_CAP - 1].to);
    }

    #[test]
    fn test_concurrent_same_flag_flips_keep_ledger_order_consistent() {
        // Third-party review 2026-10-05 (flags NF-5): value commit and
        // ledger push share one critical section — two threads flipping the
        // SAME flag cannot land value-order and ledger-order differently
        // (the old order produced phantom from==to entries and a ledger
        // that disagreed with the values map). Every recorded change must
        // chain from the previous `to`, and the last entry's `to` must
        // equal the current value.
        use std::sync::Arc as StdArc;
        let registry = StdArc::new(FlagRegistry::builtin());
        let state = StdArc::new(FlagState::new(registry));
        let now = fixed_now();
        let handles: Vec<_> = (0..4)
            .map(|thread| {
                let state = StdArc::clone(&state);
                std::thread::spawn(move || {
                    for round in 0..50 {
                        let value = (thread + round) % 2 == 0;
                        state
                            .set("beta-parallel-orchestrator", value, now)
                            .expect("toggles");
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("threads join");
        }
        let changes = state.changes();
        // The ledger is capped, so inspect only the retained window — but
        // every retained entry must CHAIN: each `from` equals the previous
        // entry's `to` (no phantom self-flips, no reorder).
        for pair in changes.windows(2) {
            assert_eq!(
                pair[0].to, pair[1].from,
                "the ledger chains (no reorder, no phantom flips)"
            );
        }
        if let Some(last) = changes.last() {
            let current = state.is_enabled("beta-parallel-orchestrator");
            assert_eq!(
                last.to, current,
                "the ledger's tail matches the committed value"
            );
        }
    }

    #[test]
    fn test_wired_flags_in_catalogue() {
        // Contract 221: every name on the wired ledger must exist in the
        // catalogue — a roll-off that strands a wired name turns this red
        // instead of leaving dead consumption behind.
        let registry = FlagRegistry::builtin();
        for (name, _) in WIRED_FLAGS {
            assert!(
                registry.get(name).is_some(),
                "wired flag {name} must stay in the catalogue"
            );
        }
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
        // The explicit clock keeps the assertion off the wall clock — the
        // 2030 expiry would otherwise turn this red on its own date.
        let now = fixed_now();
        let (state, warnings) =
            FlagState::from_overrides_report_at([("experimental_lua".to_owned(), true)], now);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(state.is_enabled_at("experimental_lua", now));
        assert!(!state.is_enabled_at("beta-parallel-orchestrator", now));
        // A seed is initial state, not an operator flip: it must NOT occupy
        // the diagnostics flip ledger (a config line would otherwise read
        // as "someone flipped this at boot" and evict a real flip from the
        // 256-entry window).
        assert!(
            state.changes().is_empty(),
            "config seeding records no flip: {:?}",
            state.changes()
        );
        // A catalogue miss is a no-op diagnostic, never an error (the config
        // gate rejects unknown names before they reach the state).
        let (state, warnings) =
            FlagState::from_overrides_report_at([("rolled-off".to_owned(), true)], now);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(!state.is_enabled_at("rolled-off", now));
        assert!(
            state.changes().is_empty(),
            "a refused seed records no flip either: {:?}",
            state.changes()
        );
    }

    #[test]
    fn test_expired_seed_reports_default_at_clock() {
        // The 2030 expiry is production behavior, not a time bomb: past the
        // date a seeded value is ignored (the default answers) and the seed
        // is reported — pinned deterministically under the explicit clock
        // instead of failing on the wall clock's own schedule.
        let after = Utc
            .with_ymd_and_hms(2030, 6, 1, 0, 0, 0)
            .single()
            .expect("valid fixed timestamp");
        let (state, warnings) =
            FlagState::from_overrides_report_at([("experimental_lua".to_owned(), true)], after);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("expired"), "{warnings:?}");
        assert!(
            !state.is_enabled_at("experimental_lua", after),
            "an expired flag reads off, not its seeded/default value"
        );
    }
}
