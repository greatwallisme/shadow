//! Breaking-change versioning (contract 034).
//!
//! Every breaking change to a frozen external surface must be registered
//! here with the version that introduced it and an automatic migration
//! step. Silent replacement is a contract violation by construction: the
//! [`ChangeLog`] rejects an entry without a migration. Version numbers are
//! the surface's TARGET schema version (v1 = the frozen v1 baseline), the
//! same semantics on every surface, so `latest_version` reads uniformly.

use serde::{Deserialize, Serialize};

/// Which frozen surface a change touches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    /// CLI flags / command semantics. Guard: the live-vs-frozen clap gate
    /// in `shadow-cli` (`test_cli_contract_stable`).
    Cli,
    /// SDK type surface. Guards: the SDK conformance suite (the WIRE face,
    /// contract 022) plus the frozen pub-surface structural guard in
    /// `shadow-sdk` (`tests/sdk_surface.rs`, the Rust type face); this crate
    /// only registers changes.
    Sdk,
    /// Session JSONL format. Guard: the migration chain + the pinned
    /// version assertions (this crate).
    Session,
    /// Configuration schema. Guard: the features catalogue's unknown-key
    /// hard error (`shadow-config`) plus registration here.
    Config,
    /// Permission flow semantics. Guard: the frozen-flow snapshot in
    /// `shadow-execpolicy`'s tests (exhaustive variant matches + pinned
    /// default semantics).
    Permission,
    /// MCP configuration format. Guard: the frozen-vocabulary snapshot in
    /// `shadow-config`'s tests (the `[mcp.servers.<name>]` key table and
    /// declaration shapes).
    Mcp,
}

impl Surface {
    /// Stable label for the surface.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Sdk => "sdk",
            Self::Session => "session",
            Self::Config => "config",
            Self::Permission => "permission",
            Self::Mcp => "mcp",
        }
    }
}

/// One registered breaking change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreakingChange {
    /// The surface's target schema version after this change (monotonic
    /// per surface; v1 is the frozen v1 baseline, and every surface's
    /// ledger starts there — one semantics on all surfaces).
    pub version: u32,
    /// Which frozen surface changed.
    pub surface: Surface,
    /// Short description of what broke.
    pub description: String,
}

/// One event line's migration transform, carried by its
/// [`StepKind::EventRewrite`](crate::migration::StepKind::EventRewrite) step.
/// Returns the rewritten line, or `None` when the line is untouched (the
/// caller keeps the borrowed bytes — the zero-copy fast path).
pub(crate) type EventTransform = fn(&str) -> Option<String>;

/// The automatic migration attached to a breaking change.
#[derive(Debug, Clone)]
pub struct MigrationStep {
    /// The breaking change this migration handles.
    pub change: BreakingChange,
    /// Machine-checkable description of the automatic migration applied on
    /// load (e.g. `session: v1 header gains model field; default ""`).
    pub automatic: String,
    /// What the step transforms (header only vs event lines) — the
    /// machine-checkable marker the read-path wiring discipline keys on
    /// (contract 034).
    pub kind: crate::migration::StepKind,
    /// The event transform, present exactly when `kind` is
    /// [`StepKind::EventRewrite`](crate::migration::StepKind::EventRewrite).
    /// The transform rides the step — `event_step` is the only constructor
    /// that sets this, so a transform-less event step cannot be expressed —
    /// and `migrate_session` folds every event line through it on load.
    pub(crate) event_transform: Option<EventTransform>,
}

impl PartialEq for MigrationStep {
    fn eq(&self, other: &Self) -> bool {
        // Ledger-data equality: the transform is deliberately excluded.
        // Two steps are the same step by their registered data, not by
        // function-pointer address — addresses are not meaningful identity
        // (the same fn can land at different addresses across codegen
        // units), and comparing them is exactly what
        // `unpredictable_function_pointer_comparisons` warns about.
        self.change == other.change && self.automatic == other.automatic && self.kind == other.kind
    }
}

impl Eq for MigrationStep {}

/// Registry of all breaking changes with their migrations (contract 034).
#[derive(Debug, Clone, Default)]
pub struct ChangeLog {
    steps: Vec<MigrationStep>,
}

impl ChangeLog {
    /// Creates an empty change log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a breaking change; every registration must carry an
    /// automatic migration description.
    ///
    /// # Errors
    ///
    /// Returns [`VersioningError::MissingMigration`] when `automatic` is
    /// empty, or [`VersioningError::VersionRegression`] when the version
    /// is not strictly greater than the last registered version for the
    /// same surface.
    pub fn register(
        &mut self,
        change: BreakingChange,
        automatic: &str,
    ) -> Result<(), VersioningError> {
        // Every shipped step is a header-identity today, so the registration
        // face records that constant. The mirror is enforced by the GUARD,
        // not by this signature: `test_shipped_changelog_matches_migration_registry`
        // compares the two session ledgers' `(version, kind)` pairs, so the
        // first `StepKind::EventRewrite` step in the migration table turns
        // that test red until registration grows the kind too.
        self.push_step(
            change,
            automatic,
            crate::migration::StepKind::HeaderIdentity,
        )
    }

    /// Shared registration body: the empty-migration check and the
    /// per-surface strictly-increasing version check are identical for
    /// every step kind, so they live here once — a new kind adds an arm at
    /// the constructor, not a second copy of the validation.
    fn push_step(
        &mut self,
        change: BreakingChange,
        automatic: &str,
        kind: crate::migration::StepKind,
    ) -> Result<(), VersioningError> {
        if automatic.trim().is_empty() {
            return Err(VersioningError::MissingMigration {
                surface: change.surface.as_str().to_owned(),
                description: change.description.clone(),
            });
        }
        let last = self
            .steps
            .iter()
            .map(|s| &s.change)
            .filter(|c| c.surface == change.surface)
            .map(|c| c.version)
            .max()
            .unwrap_or_default();
        if change.version <= last {
            return Err(VersioningError::VersionRegression {
                surface: change.surface.as_str().to_owned(),
                attempted: change.version,
                last,
            });
        }
        self.steps.push(MigrationStep {
            change,
            automatic: automatic.to_owned(),
            kind,
            event_transform: None,
        });
        Ok(())
    }

    /// Registers an EVENT-REWRITE step (contract 234, the first destructive
    /// session step): the ledger's `kind` must match the migration table's,
    /// and the table's step carries a real transform — the mirror guard
    /// `test_shipped_changelog_matches_migration_registry` compares the
    /// `(version, kind, description)` triples, so this face exists precisely
    /// so a rewriting step can be declared honestly instead of being forced
    /// through [`Self::register`]'s header-identity constant.
    ///
    /// The transform itself lives on the migration table's step (that is the
    /// executable side); this registration records the SURFACE FACT.
    pub fn register_event_step(
        &mut self,
        change: BreakingChange,
        automatic: &str,
    ) -> Result<(), VersioningError> {
        self.push_step(change, automatic, crate::migration::StepKind::EventRewrite)
    }

    /// All registered migration steps, in registration order.
    #[must_use]
    pub fn steps(&self) -> &[MigrationStep] {
        &self.steps
    }

    /// The latest version registered for a surface (0 when untouched).
    #[must_use]
    pub fn latest_version(&self, surface: Surface) -> u32 {
        self.steps
            .iter()
            .map(|s| &s.change)
            .filter(|c| c.surface == surface)
            .map(|c| c.version)
            .max()
            .unwrap_or_default()
    }
}

/// The v1 shipped change log (contract 034): the baseline registrations the
/// product actually carries, not an empty framework. The session v0→v1
/// step mirrors the concrete migration in [`crate::migrate_header`].
/// Descriptions stay identifier-free for operators (they surface through
/// [`VersioningError`] messages); the per-registration contract provenance
/// lives in the registration comments and the implementation ledger
/// (doc/dev-plan.md).
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one registration block per shipped breaking change; the version history reads as a linear ledger"
)]
pub fn shipped_changelog() -> ChangeLog {
    let mut log = ChangeLog::new();
    // The v0→v1 session header migration really shipped (migrate_header).
    // Pinned to literal 1: it IS the v0→v1 step, so it must not track
    // `CURRENT_SESSION_VERSION` (which moves on as new steps ship).
    log.register(
        BreakingChange {
            version: 1,
            surface: Surface::Session,
            description: "initial session JSONL schema".to_owned(),
        },
        "session: v0 files migrate forward on load (header defaults model to empty)",
    )
    .expect("shipped session migration registers");
    // The v1 frozen CLI baseline really shipped (contract 009): version
    // numbers are the surface's target schema versions, so the ledger
    // starts at v1 = the frozen baseline — the same reading as the session
    // ledger's first entry.
    log.register(
        BreakingChange {
            version: 1,
            surface: Surface::Cli,
            description: "v1 frozen CLI baseline".to_owned(),
        },
        "cli: frozen v1 baseline — no data migration",
    )
    .expect("shipped cli v1 baseline registers");
    // The v1→v2 CLI surface extension really shipped (contract 134):
    // `config` gains `--init`. Additive flag only — no data migration.
    log.register(
        BreakingChange {
            version: 2,
            surface: Surface::Cli,
            description: "`config` command gains `--init` (sample shadow.toml writer)".to_owned(),
        },
        "cli: additive flag only — no data migration; existing invocations unaffected",
    )
    .expect("shipped cli migration registers");
    // The v2→v3 CLI surface extension really shipped (contract 165): the
    // command set gains `audit` (session audit export, `--out` flag).
    // Additive command only — no data migration.
    log.register(
        BreakingChange {
            version: 3,
            surface: Surface::Cli,
            description: "`audit` command added (session audit export with --out)".to_owned(),
        },
        "cli: additive command only — no data migration; existing invocations unaffected",
    )
    .expect("shipped cli v3 migration registers");
    // The v1 frozen SDK type surface baseline (contract 022; SD-7): the
    // ledger previously carried NO Sdk entry despite the surface's freeze
    // declaration — this registration completes the six-surface ledger, and
    // the structural guard in `shadow-sdk`'s `tests/sdk_surface.rs` pins the
    // face against it.
    log.register(
        BreakingChange {
            version: 1,
            surface: Surface::Sdk,
            description: "v1 frozen SDK type surface baseline".to_owned(),
        },
        "sdk: frozen v1 baseline — no data migration",
    )
    .expect("shipped sdk v1 baseline registers");
    // The v1→v2 SDK surface change (contract 022 SD-4/SD-2, 2026-09-28):
    // `handle_rpc` returns `Option<String>` — notifications (no `id`) are
    // processed but never answered, matching `shadow rpc` and JSON-RPC 2.0 —
    // and the conformance outcome model gains the `silent` / `ok` /
    // transport faces. Signature-shape only — no data migration.
    log.register(
        BreakingChange {
            version: 2,
            surface: Surface::Sdk,
            description: "handle_rpc -> Option<String> (notifications unanswered) + conformance silent/ok/transport faces + is_cancelled ORs the loop's shared cancel flag (an out-of-band CancelHandle cancel now yields the Ok marker face for start() and the pinned -32000 for inject) (SDK review SD-2/SD-4; behavior note registered 2026-09-28 review F-18)".to_owned(),
        },
        "sdk: signature change only — embedders match on None for notifications; no data migration",
    )
    .expect("shipped sdk v2 migration registers");
    // The v2→v3 SDK client-face changes (contract 022 review, 2026-09-28):
    // `request_batch` returns EVERY element's outcome in request order
    // (element-wise `Result`, no first-error abort on the error-envelope OR
    // the stream-close path), `RpcClient` drops with a best-effort
    // reader-task teardown, and reply correlation accepts the string-id and
    // integral-float-id forms some servers echo. Client-face only — no data
    // migration.
    log.register(
        BreakingChange {
            version: 3,
            surface: Surface::Sdk,
            description: "client faces: request_batch -> element-wise Vec<Result<Value, RpcClientError>> (no first-error abort on any path), best-effort Drop teardown, string- and integral-float-id reply correlation (SDK review 2026-09-28)".to_owned(),
        },
        "sdk: client-face shape change only — no data migration",
    )
    .expect("shipped sdk v3 migration registers");
    // The v3→v4 SDK surface addition (contract 184 F4 + REQ-SHADOW-041,
    // 2026-10-13): the transport hosts' tail harvest — reaped background
    // hook failures plus every asyncrewake completion as parent-attributed
    // events (`AgentHarness::exit_background_harvest`) — so the serve face's session file
    // carries the same background-face batch the rpc face rides on its run
    // response. Additive control-plane face only — no data migration.
    log.register(
        BreakingChange {
            version: 4,
            surface: Surface::Sdk,
            description: "mid-session background harvest face: AgentHarness::harvest_background_faces records completed hook dispatch outcomes (never a loud-cancel stamp — that stays an exit-path fact) and mints the pending failure kinds plus every asyncrewake completion for transport turn tails".to_owned(),
        },
        "sdk: additive face only — no data migration",
    )
    .expect("shipped sdk v4 migration registers");
    // The v4→v5 SDK surface change (2026-10-13 batch-6 #6):
    // `AgentHarness::new_with_limits` takes the resolved `[compaction]`
    // collapse settings as a fifth parameter — they ride the constructor
    // the way the session limits already did, so no SDK session can stage
    // collapse on silent defaults. Signature-shape only — no data
    // migration.
    log.register(
        BreakingChange {
            version: 5,
            surface: Surface::Sdk,
            description: "new_with_limits gains a collapse-settings parameter: the resolved compaction collapse configuration rides the constructor alongside the session limits".to_owned(),
        },
        "sdk: signature change only — embedders pass the resolved collapse settings (or defaults); no data migration",
    )
    .expect("shipped sdk v5 migration registers");
    // The v5→v6 SDK surface extension (2026-10-19): `AgentHarness::agent_mut`
    // hands a host the mutable loop handle it needs to inject a harness fact
    // at a turn boundary (a finished detached delegation). Additive
    // control-plane accessor only — no data migration.
    log.register(
        BreakingChange {
            version: 6,
            surface: Surface::Sdk,
            description: "AgentHarness::agent_mut exposes the mutable loop handle so a host can inject a harness fact (a delivered background delegation) at a turn boundary".to_owned(),
        },
        "sdk: additive accessor only — no data migration",
    )
    .expect("shipped sdk v6 migration registers");
    // The v6→v7 SDK surface extension (REQ-SHADOW-056): the harness gains
    // `with_custom_baseline`, the embedder's entry into the same operator
    // baseline the CLI four modes accept. Additive method only — it runs the
    // shared normalizer and re-freezes the prefix; no data migration.
    log.register(
        BreakingChange {
            version: 7,
            surface: Surface::Sdk,
            description: "AgentHarness::with_custom_baseline lets an embedder compose its prefix over an operator-supplied baseline (normalized through the shared placeholder repairs)".to_owned(),
        },
        "sdk: additive method only — no data migration",
    )
    .expect("shipped sdk v7 migration registers");
    // The v1→v2 session extension really shipped (contract 137): the event
    // vocabulary gains `reasoning_delta`. Additive events only — the header
    // shape is untouched, so the migration is an identity on the header.
    log.register(
        BreakingChange {
            version: 2,
            surface: Surface::Session,
            description: "event vocabulary gains reasoning_delta".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v2 migration registers");
    // The v2→v3 session extension really shipped (contract 141): the event
    // vocabulary gains `bash_exec` (`!` direct shell execution). Additive
    // events only — header identity, no data migration.
    log.register(
        BreakingChange {
            version: 3,
            surface: Surface::Session,
            description: "event vocabulary gains bash_exec".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v3 migration registers");
    // The v3→v4 session extension really shipped (contract 150): the event
    // vocabulary gains `turn_usage` (provider-truth token counts). Additive
    // events only — header identity, no data migration. Every session
    // description below is the migration table's step text VERBATIM (the
    // guard compares the full triple; the old per-ledger prose had forked
    // on nearly every step — review N-2, batch 4b).
    log.register(
        BreakingChange {
            version: 4,
            surface: Surface::Session,
            description: "event vocabulary gains turn_usage".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v4 migration registers");
    // The v4→v5 session extension really shipped (contract 169): the
    // `permission_request` event gains a `text` field (the command the
    // operator is asked to approve). Additive field only — older files load
    // with an empty default, header identity, no data migration.
    log.register(
        BreakingChange {
            version: 5,
            surface: Surface::Session,
            description: "permission_request event gains text field".to_owned(),
        },
        "session: additive field on permission_request only — header identity, no data migration",
    )
    .expect("shipped session v5 migration registers");
    // The v5→v6 session extension really shipped (contract 155): the event
    // vocabulary gains `reasoning_text` and `assistant_text` — the
    // whole-block persistence projection of contiguous delta runs. Additive
    // events only — header identity, no data migration (older files keep
    // their delta lines and read as-is).
    log.register(
        BreakingChange {
            version: 6,
            surface: Surface::Session,
            description: "event vocabulary gains reasoning_text + assistant_text".to_owned(),
        },
        "session: additive event kinds only — header identity, no data migration",
    )
    .expect("shipped session v6 migration registers");
    // The v6→v7 session extension really shipped (contract 027 revision):
    // the `compaction` event gains an optional `summary` field — the
    // rebuilt conversation's summary body persisted so a resumed session
    // rebuilds the compacted context. Additive field only — older files
    // read with a `None` default, header identity, no data migration.
    log.register(
        BreakingChange {
            version: 7,
            surface: Surface::Session,
            description: "compaction event gains an optional summary field".to_owned(),
        },
        "session: additive field on compaction only — header identity, no data migration",
    )
    .expect("shipped session v7 migration registers");
    // Contract 181: the `tool_result` reference gains the image form —
    // additive on EVENT lines only, header identity, no data migration.
    log.register(
        BreakingChange {
            version: 8,
            surface: Surface::Session,
            description: "tool_result reference gains the image form".to_owned(),
        },
        "session: additive reference form on tool_result only — header identity, no data migration",
    )
    .expect("shipped session v8 migration registers");
    // Contract 184: the `hook_failed` event kind joins the vocabulary —
    // additive on EVENT lines only, header identity, no data migration.
    log.register(
        BreakingChange {
            version: 9,
            surface: Surface::Session,
            description: "event vocabulary gains hook_failed".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v9 migration registers");
    // Contract 184 revision: the `hook_context_injected` event kind joins
    // the vocabulary — additive on EVENT lines only, header identity, no
    // data migration.
    log.register(
        BreakingChange {
            version: 10,
            surface: Surface::Session,
            description: "event vocabulary gains hook_context_injected".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v10 migration registers");
    // Contract 187: subagent observability — the `Event` struct gains the
    // additive `origin` attribution field (absent keys deserialize None on
    // every pre-187 line) and the `subagent_usage` / `subagent_cache_guard`
    // kinds join. Additive on EVENT lines only, header identity, no data
    // migration.
    log.register(
        BreakingChange {
            version: 11,
            surface: Surface::Session,
            description: "subagent observability: event origin field + usage/cache-guard kinds"
                .to_owned(),
        },
        "session: additive event field and kinds only — header identity, no data migration",
    )
    .expect("shipped session v11 migration registers");
    // Review fix 187-F23: the `subagent_usage` kind loses its in-kind
    // `subagent_id` / `agent_name` — the envelope `origin` record is the
    // single attribution face and the duplicate kind fields could disagree
    // with it with no guard. `min_session_version` for the kind rises to
    // 12: a v11-header file omits usage lines on downgrade (a bounded
    // observability loss) and v11 usage lines still read on a v12 reader
    // (removed keys deserialize as ignored unknown fields).
    log.register(
        BreakingChange {
            version: 12,
            surface: Surface::Session,
            description: "subagent_usage drops in-kind attribution fields (review fix)".to_owned(),
        },
        "session: usage kind attribution deduplicated — v11 usage lines read with origin fallback",
    )
    .expect("shipped session v12 migration registers");
    // Contract 190: cache observability — the `cache_break_alert` kind
    // (min_session_version 13, omitted on pre-v13 downgrade writes) and
    // three additive `turn_usage` diagnostic fields deserialized through
    // the serde defaults on v12 lines. Additive on EVENT lines only,
    // header identity, no data migration.
    log.register(
        BreakingChange {
            version: 13,
            surface: Surface::Session,
            description:
                "cache observability: cache_break_alert kind + turn_usage diagnostic fields"
                    .to_owned(),
        },
        "session: additive alert kind and usage fields only — header identity, no data migration",
    )
    .expect("shipped session v13 migration registers");
    // Contract 192: the resume surface — the `session_title_set` kind
    // (user `/rename` + post-first-turn auto title, the last line wins)
    // and the `session_closed` kind (the orderly-exit record whose absence
    // in the newest file is the unclean-exit signal). Additive NEW
    // vocabulary on EVENT lines only, header identity, no data migration.
    log.register(
        BreakingChange {
            version: 14,
            surface: Surface::Session,
            description: "resume surface: session_title_set + session_closed kinds".to_owned(),
        },
        "session: additive metadata kinds only — header identity, no data migration",
    )
    .expect("shipped session v14 migration registers");
    // Contract 193: the checkpointing surface — the `file_checkpoint`
    // kind (the per-turn snapshot line the rewind picker lists and the
    // pre-restore safety line). Additive NEW vocabulary on EVENT lines
    // only, header identity, no data migration.
    log.register(
        BreakingChange {
            version: 15,
            surface: Surface::Session,
            description: "checkpointing: file_checkpoint kind".to_owned(),
        },
        "session: additive checkpoint kind only — header identity, no data migration",
    )
    .expect("shipped session v15 migration registers");
    // The v15→v16 session extension really shipped (contract 199): the
    // `compaction` kind gains the optional `mode` / `pivot_seq` fields.
    // Additive event fields only — the header is untouched, and a missing
    // pair reads as the full mode through the serde defaults, so the
    // migration is an identity on the header.
    log.register(
        BreakingChange {
            version: 16,
            surface: Surface::Session,
            description: "partial compact: compaction mode + pivot_seq fields".to_owned(),
        },
        "session: additive event fields only — header identity, serde defaults fill the pair",
    )
    .expect("shipped session v16 migration registers");
    // Contract 204: the turn-boundary LSP diagnostics injection lands on
    // the wire — the new `lsp_diagnostics_injected` kind (v17 vocabulary).
    // Additive event vocabulary only — the header is untouched, older files
    // never contain the kind, and `min_session_version` 17 gates the append
    // (the established downgrade discipline).
    log.register(
        BreakingChange {
            version: 17,
            surface: Surface::Session,
            description: "turn-boundary LSP diagnostics: lsp_diagnostics_injected kind".to_owned(),
        },
        "session: additive event kind only — header identity, min_session_version gates the append",
    )
    .expect("shipped session v17 migration registers");
    // Contract 204's 2026-09-17 revision: the diagnostics injection moves
    // to per-request assembly (CC parity) and the kind gains the additive
    // `summary`/`preview` notice faces on the wire. Additive event fields
    // only — the header is untouched, v17-era lines deserialize with both
    // fields empty through the serde defaults, and the kind's gate stays
    // `min_session_version` 17 (additive fields do not move the vocabulary
    // version): v18-shaped lines also ride into v17-header files, which a
    // v17 reader tolerates because Event carries no deny_unknown_fields.
    log.register(
        BreakingChange {
            version: 18,
            surface: Surface::Session,
            description: "LSP diagnostics notice faces: summary/preview fields".to_owned(),
        },
        "session: additive event fields only — header identity, serde defaults fill the pair",
    )
    .expect("shipped session v18 migration registers");
    // Contract 205: the startup profile lands on the wire — the HEADER
    // gains the additive `startup_profile` field (serde default = Full),
    // the resume-time single source of the session's startup face. Additive
    // header fields only — event lines are untouched, and every pre-v19
    // header deserializes with the default through the migration pin.
    log.register(
        BreakingChange {
            version: 19,
            surface: Surface::Session,
            description: "startup profile: SessionHeader startup_profile field".to_owned(),
        },
        "session: additive header field only — missing values default to full",
    )
    .expect("shipped session v19 migration registers");
    // Contract 187's fan-out attribution revision: `EventOrigin` gains
    // `parent_call_id` (the spawning `task` call's correlation id). Additive
    // event-line field only — no data migration.
    log.register(
        BreakingChange {
            version: 20,
            surface: Surface::Session,
            description: "fan-out attribution: EventOrigin parent_call_id field".to_owned(),
        },
        "session: additive origin field only — v19-era lines keep the legacy FIFO row binding",
    )
    .expect("shipped session v20 migration registers");
    // Contract 216: the `stream_retried` event kind joins the vocabulary —
    // the mid-stream idle retry face. Additive on EVENT lines only, header
    // identity, no data migration (older files never contain the kind).
    log.register(
        BreakingChange {
            version: 21,
            surface: Surface::Session,
            description: "stream idle re-dispatch: stream_retried kind".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v21 migration registers");
    // Contract 219: the `tool_call_started` event kind joins the vocabulary
    // (the per-call queued/running boundary) and `tool_result` gains the
    // additive `duration_ms` field. Additive on EVENT lines only, header
    // identity, no data migration (older files deserialize the field as
    // absent and never contain the kind).
    log.register(
        BreakingChange {
            version: 22,
            surface: Surface::Session,
            description: "tool start observability: tool_call_started kind + duration_ms field"
                .to_owned(),
        },
        "session: additive event kind and additive field only — header identity, no data migration",
    )
    .expect("shipped session v22 migration registers");
    // Contract 217: the `skill_activated` / `skill_tool_denied` event kinds
    // join the vocabulary — the skill activation boundary and its whitelist
    // refusal face. Additive on EVENT lines only, header identity, no data
    // migration (older files never contain the kinds).
    log.register(
        BreakingChange {
            version: 23,
            surface: Surface::Session,
            description: "skill activation boundary: skill_activated + skill_tool_denied kinds"
                .to_owned(),
        },
        "session: additive event kinds only — header identity, no data migration",
    )
    .expect("shipped session v23 migration registers");
    // Contract 180 (2026-09-23 revision): the `memory_saved` /
    // `memory_stale_reminder` event kinds join the vocabulary — the memory
    // subsystem's operator banner and the post-dream stale notice the model
    // actually receives; the `dream_started` trigger vocabulary gains the
    // `turn_end` value (a String field). Additive on EVENT lines only,
    // header identity, no data migration (older files never contain the
    // kinds).
    log.register(
        BreakingChange {
            version: 24,
            surface: Surface::Session,
            description: "memory banner + stale notice: memory_saved + memory_stale_reminder kinds"
                .to_owned(),
        },
        "session: additive event kinds only — header identity, no data migration",
    )
    .expect("shipped session v24 migration registers");
    // Contract 174 (the 2026-09-24 audit revision): the session
    // task-snapshot event kind joins the vocabulary — the panel projection
    // the TUI folds (display-only, never a model-context message).
    // Additive on EVENT lines only, header identity, no data migration
    // (older files never contain the kind).
    log.register(
        BreakingChange {
            version: 25,
            surface: Surface::Session,
            description: "task panel snapshot: session task-snapshot kind".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v25 migration registers");
    // Contract 225 (the read-before-write freshness revision): the
    // `file_change_notice` event kind joins the vocabulary — the
    // externally-changed-file injection the turn loop emits when the
    // freshness scan finds the disk past a tracked read. Additive on EVENT
    // lines only, header identity, no data migration (older files never
    // contain the kind).
    log.register(
        BreakingChange {
            version: 26,
            surface: Surface::Session,
            description: "read-before-write freshness: file_change_notice kind".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v26 migration registers");
    // Contract 227 (the lua sandbox hardening revision): the
    // `lua_run_report` event kind joins the vocabulary — the per-run
    // wall/CPU/memory/error report the turn loop emits after a script tool
    // completes. Additive on EVENT lines only, header identity, no data
    // migration (older files never contain the kind).
    log.register(
        BreakingChange {
            version: 27,
            surface: Surface::Session,
            description: "lua sandbox run report: lua_run_report kind".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v27 migration registers");
    // Contract 232 (the additional working-dirs revision): the
    // `workspace_dirs_changed` event kind joins the vocabulary — the
    // full-set snapshot the assembly seed face and the `/add-dir` apply
    // face append. Additive on EVENT lines only, header identity, no data
    // migration (older files never contain the kind).
    log.register(
        BreakingChange {
            version: 28,
            surface: Surface::Session,
            description: "workspace dirs snapshot: workspace_dirs_changed kind".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v28 migration registers");
    // REQ-SHADOW-036 (the shell cwd-reset notice revision): `tool_result`
    // gains the optional `notice` field — the structured `cwd_reset` face
    // with the reset target, for the TUI result card and the WebUI
    // timeline. Additive on EVENT lines only (the duration_ms serde-default
    // discipline), header identity, no data migration.
    log.register(
        BreakingChange {
            version: 29,
            surface: Surface::Session,
            description: "tool result notice: cwd_reset field".to_owned(),
        },
        "session: additive event field only — header identity, no data migration",
    )
    .expect("shipped session v29 migration registers");
    // REQ-SHADOW-041 (the asyncrewake completion record): the `hook_rewake`
    // event kind joins the vocabulary — the background-completion record the
    // host drains to observe every `asyncrewake` hook and to wake the agent
    // on the blocking arm. NEW vocabulary on EVENT lines only, header
    // identity, no data migration (older files never contain the kind).
    log.register(
        BreakingChange {
            version: 30,
            surface: Surface::Session,
            description: "asyncrewake completion: hook_rewake kind".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v30 migration registers");
    // 2026-10-15 zero-config endpoint tolerance: the `provider_adapted`
    // event kind joins the vocabulary — the record a strict gateway's
    // param-rejection discovery leaves behind (which (endpoint, model) pair
    // rejected which injected optional param, when shadow stripped it and
    // re-sent). NEW vocabulary on EVENT lines only, header identity, no
    // data migration (older files never contain the kind).
    log.register(
        BreakingChange {
            version: 31,
            surface: Surface::Session,
            description: "provider adaptation: provider_adapted kind".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v31 migration registers");
    // REQ-SHADOW-047 (the runtime observability face): the `resource_alert`
    // event kind joins the vocabulary — the diagnostics detector's fire
    // record (spin suspected / memory growth / loop lag). NEW vocabulary on
    // EVENT lines only, header identity, no data migration (older files
    // never contain the kind).
    log.register(
        BreakingChange {
            version: 32,
            surface: Surface::Session,
            description: "runtime observability: resource_alert kind".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v32 migration registers");
    // Contract 234: the `skill_tool_denied` event kind is REMOVED (the skill
    // `allowed-tools` whitelist was retired — nothing can emit it). This is
    // the first destructive event step: old lines are rewritten into a
    // neutral `debug_trace` row, preserving the row count so seq continuity
    // holds. `skill_activated` survives as an observation record.
    log.register_event_step(
        BreakingChange {
            version: 33,
            surface: Surface::Session,
            description: "skill whitelist retirement: skill_tool_denied kind removed".to_owned(),
        },
        "session: destructive event step — skill_tool_denied rows rewrite to debug_trace (seq preserved)",
    )
    .expect("shipped session v33 migration registers");
    // Contract 236: the `tool_call_finished` event kind joins the vocabulary
    // — the per-call END boundary symmetric to contract 219's start record.
    // NEW vocabulary on EVENT lines only, header identity, no data migration
    // (older files never contain the kind).
    log.register(
        BreakingChange {
            version: 34,
            surface: Surface::Session,
            description: "tool observability: tool_call_finished end boundary kind".to_owned(),
        },
        "session: additive event kind only — header identity, no data migration",
    )
    .expect("shipped session v34 migration registers");
    // REQ-SHADOW-049-PILL: `user_prompt` gains the optional `ide_summary`
    // field — the one-line dim digest the timeline renders under the
    // operator's own words. Purely additive (serde default), so a pre-v35
    // line deserializes an empty summary and renders exactly as before.
    log.register(
        BreakingChange {
            version: 35,
            surface: Surface::Session,
            description: "ide selection digest: user_prompt ide_summary field".to_owned(),
        },
        "session: additive field only — header identity, no data migration",
    )
    .expect("shipped session v35 migration registers");
    // Micro-compaction cleared record: `compaction` gains the optional
    // `cleared` field describing what a micro round rewrote. Purely
    // additive (skip-serializing), so a pre-v36 line and every non-micro
    // round serialize exactly as before.
    log.register(
        BreakingChange {
            version: 36,
            surface: Surface::Session,
            description: "micro-compaction cleared record: compaction cleared field".to_owned(),
        },
        "session: additive field only — header identity, no data migration",
    )
    .expect("shipped session v36 migration registers");
    // Contract 205: the CLI surface gains the `--minimal` global flag (the
    // folded startup profile, accepted on every mode including serve).
    // Additive flag only — no data migration.
    log.register(
        BreakingChange {
            version: 4,
            surface: Surface::Cli,
            description: "global `--minimal` flag".to_owned(),
        },
        "cli: additive flag only — no data migration; existing invocations unaffected",
    )
    .expect("shipped cli v4 registration registers");
    // The v4→v5 CLI surface change really shipped (contract 228): the
    // standalone `reload` subcommand retires — the in-session `/reload`
    // apply face replaces it (skills diff 收编 + the five hot-reload
    // classes). The persisted `.shadow/reload-fingerprints.json` baseline
    // is simply no longer read; no data migration.
    log.register(
        BreakingChange {
            version: 5,
            surface: Surface::Cli,
            description:
                "`reload` subcommand removed (the in-session /reload apply face replaces it)"
                    .to_owned(),
        },
        "cli: command removal — scripts invoking `shadow reload` move to the in-session /reload",
    )
    .expect("shipped cli v5 registration registers");
    // The v5→v6 CLI surface extension really shipped (contract 193
    // cleanup, 2026-10-03): the command set gains `gc` (the project
    // sessions + checkpoint-blob sweep, `--dry-run` reports without
    // deleting). Additive command only — no data migration.
    log.register(
        BreakingChange {
            version: 6,
            surface: Surface::Cli,
            description:
                "`gc` command added (project sessions + file-history sweep with --dry-run)"
                    .to_owned(),
        },
        "cli: additive command only — no data migration; existing invocations unaffected",
    )
    .expect("shipped cli v6 registration registers");
    // The v6→v7 CLI surface extension really shipped (contract 232,
    // 2026-10-03): the global flag set gains `--add-dir` (the additional
    // working directories; accepted on the session modes, refused on the
    // non-session faces and rpc by the NO_FLAGS discipline). Additive flag
    // only — no data migration.
    log.register(
        BreakingChange {
            version: 7,
            surface: Surface::Cli,
            description: "global `--add-dir` flag".to_owned(),
        },
        "cli: additive flag only — no data migration; existing invocations unaffected",
    )
    .expect("shipped cli v7 registration registers");
    // The v7→v8 CLI surface revision really shipped (user decision
    // 2026-10-09): the six session-mode flags (--resume/--continue/
    // --no-approve/--debug/--minimal/--add-dir) left the clap-global set —
    // a global flag displays on every subcommand's help, which made
    // `shadow gc --help` advertise switches gc refuses at dispatch. They
    // now ride the interactive/run/rpc/serve placements; the non-session
    // subcommands neither display nor accept them. Dispatch-level refusal
    // faces for the misplacements are unchanged, so no scripted
    // invocation that previously succeeded now fails; only the help text
    // and the post-subcommand acceptance set narrowed to the modes that
    // already honored the flags.
    log.register(
        BreakingChange {
            version: 8,
            surface: Surface::Cli,
            description:
                "session flags de-globalized: --resume/--continue/--no-approve/--debug/--minimal/--add-dir accepted only by interactive/run/rpc/serve placements (the non-session subcommands no longer display or accept them)"
                    .to_owned(),
        },
        "cli: placement narrowing — move session flags before the subcommand token or onto run/rpc/serve; the non-session subcommands refused them at dispatch already",
    )
    .expect("shipped cli v8 registration registers");
    // The v8→v9 CLI surface extension really shipped (REQ-SHADOW-040, the
    // encrypted credential vault): the command set gains `vault` (nested
    // set/get/list/remove/passwd/run actions over the user- and
    // project-scoped stores). Additive command only — no data migration.
    log.register(
        BreakingChange {
            version: 9,
            surface: Surface::Cli,
            description:
                "`vault` command added (encrypted credential store management: set/get/list/remove/passwd/run)"
                    .to_owned(),
        },
        "cli: additive command only — no data migration; existing invocations unaffected",
    )
    .expect("shipped cli v9 registration registers");
    // The v9→v10 CLI surface extension really shipped (HLD §2.4 audit
    // export format, 2026-10-13): the `audit` export gains `--format
    // jsonl|csv` — `csv` is the rollout seq,type,turn_id summary, `jsonl`
    // the unchanged contract 165 record projection. Additive flag only —
    // no data migration.
    log.register(
        BreakingChange {
            version: 10,
            surface: Surface::Cli,
            description:
                "`audit` gains `--format jsonl|csv` (JSONL record projection or CSV summary; default jsonl)"
                    .to_owned(),
        },
        "cli: additive flag only — no data migration; existing invocations unaffected",
    )
    .expect("shipped cli v10 registration registers");
    // REQ-SHADOW-047 (runtime observability): the CLI surface gains the
    // `stats` command (metrics-log summary viewer, `--last` / `--session`).
    // Additive command only — no data migration.
    log.register(
        BreakingChange {
            version: 11,
            surface: Surface::Cli,
            description: "`stats` command added (runtime metrics summary with --last/--session)"
                .to_owned(),
        },
        "cli: additive command only — no data migration; existing invocations unaffected",
    )
    .expect("shipped cli v11 registration registers");
    // The v1 frozen permission-flow baseline really shipped (the frozen-flow
    // snapshot in shadow-execpolicy's tests): the ledger starts at v1 = the
    // frozen baseline so a future breaking permission-flow change has a v1
    // baseline to register against — without it the ledger reads as "this
    // surface has not started" and a breaking change can register as v1,
    // hiding that a baseline existed.
    log.register(
        BreakingChange {
            version: 1,
            surface: Surface::Permission,
            description: "v1 frozen permission-flow baseline".to_owned(),
        },
        "permission: frozen v1 baseline — no data migration",
    )
    .expect("shipped permission v1 baseline registers");
    // The v1 frozen MCP-configuration baseline really shipped (the frozen
    // [mcp.servers.<name>] vocabulary snapshot in shadow-config's tests):
    // same six-surface-ledger completion as Sdk/Config — a breaking MCP
    // config change registers as v2 against this baseline, never as a
    // pretending v1.
    log.register(
        BreakingChange {
            version: 1,
            surface: Surface::Mcp,
            description: "v1 frozen MCP configuration baseline".to_owned(),
        },
        "mcp: frozen v1 baseline — no data migration",
    )
    .expect("shipped mcp v1 baseline registers");
    // The v1 frozen configuration schema baseline really shipped (contract
    // 008): the ledger starts at v1 = the frozen baseline, the same target-
    // schema-version reading as the session and cli ledgers.
    log.register(
        BreakingChange {
            version: 1,
            surface: Surface::Config,
            description: "v1 frozen configuration schema baseline".to_owned(),
        },
        "config: frozen v1 baseline — no data migration",
    )
    .expect("shipped config v1 baseline registers");
    // Contract 193: the configuration surface — the `[features]` section
    // with the single `checkpointing` key (the file-checkpoint
    // recoverability switch, security-classified). Additive schema on
    // EVENT-independent data: an absent section reads the enabled default,
    // an unknown key fails loudly at load (the features catalogue), so
    // nothing has to migrate.
    log.register(
        BreakingChange {
            version: 2,
            surface: Surface::Config,
            description: "config: [features] section + features.checkpointing key".to_owned(),
        },
        "config: additive section only — absent key reads the enabled default, no migration",
    )
    .expect("shipped config v2 registration registers");
    log
}

/// Errors raised by change-log registration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VersioningError {
    /// A breaking change was registered without an automatic migration.
    #[error("breaking change on {surface} ({description}) has no automatic migration")]
    MissingMigration {
        /// Surface label.
        surface: String,
        /// Change description.
        description: String,
    },
    /// Versions must be monotonically increasing per surface.
    #[error("version regression on {surface}: attempted {attempted} but last is {last}")]
    VersionRegression {
        /// Surface label.
        surface: String,
        /// The rejected version.
        attempted: u32,
        /// The current maximum registered version.
        last: u32,
    },
}
