//! `shadow-protocol` — typed event contract and session wire schema.
//!
//! This crate is the single source of truth for the event model shared by the
//! agent core, the TUI, the CLI, the SDK and remote control (HLD §2). Every
//! component renders the same [`Event`] stream; no component may invent its own
//! event vocabulary.
//!
//! # Wire format
//!
//! Each event serializes to one JSON line: a shared envelope
//! (`seq` / `ts` / `turn_id`) plus the variant fields. The `type` discriminator
//! is produced by [`EventKind`] internal tagging (`rename_all = "snake_case"`).

pub mod child_env;
pub mod debug;
pub mod env_expand;
pub mod event;
pub mod gitprobe;
pub mod hashing;
pub mod http;
pub mod lock;
pub mod metrics_log;
pub mod pathing;
pub mod pathscope;
pub mod platform;
pub mod process;
pub mod proxy;
pub mod question;
pub mod redact;
pub mod rpc;
pub mod session;
pub mod subagent_log;
pub mod template_render;
pub mod text;
pub mod uri;

pub use debug::{
    DEBUG_CHANNELS, DEBUG_FIELDS_MAX, DEBUG_LEVELS, DEBUG_MESSAGE_MAX_CHARS,
    DEBUG_TRUNCATION_MARKER, DebugChannel, DebugField, DebugLevel, parse_channel, parse_level,
    truncate_debug_message,
};
pub use event::interrupt_marker;
pub use event::{
    CHILD_OUTPUT_CAP_BYTES, CLOSE_REASON_HANGUP, CLOSE_REASON_QUIT, CompactionCleared,
    DEBUG_CATEGORIES, DEBUG_CATEGORY_CACHE_USAGE, DEBUG_CATEGORY_CONFIG_RELOAD,
    DEBUG_CATEGORY_PROVIDER_REQUEST, DEBUG_CATEGORY_PROVIDER_RESPONSE,
    DEBUG_CATEGORY_PROVIDER_WARMUP, DEBUG_CATEGORY_RESOURCE_ALERT, DEBUG_CATEGORY_RETRY_BACKOFF,
    Event, EventKind, EventOrigin, FileCheckpointEntry, FileCheckpointSource, ImageRefKind,
    POST_CAP_GRACE, TITLE_SOURCE_AUTO, TITLE_SOURCE_USER, TITLE_SOURCES, TRUNCATION_MARKER,
    TaskSnapshot, ToolResultNotice, ToolResultRef, TurnPrefixFingerprint, TurnUsageReport,
    UserImagePart, abandoned_stream_indices, closed_run_prefix, consolidate_deltas,
    consolidate_deltas_for_version, consolidate_deltas_for_version_owned, consolidate_deltas_owned,
    retained_streamed_text, subagent_record_key,
};
pub use event::{FILE_CHECKPOINT_SOURCE_RESTORE, FILE_CHECKPOINT_SOURCE_TURN};
pub use gitprobe::git_repository_root;
pub use hashing::fnv1a;
pub use proxy::{
    NoProxy, ProxyCredentials, ProxyEndpoint, ProxyPlan, ProxyScheme, ProxySource, ProxyTarget,
};
pub use question::{
    ASK_USER_QUESTION_TOOL_NAME, QuestionAnnotationEntry, QuestionAnswer, QuestionOption,
    QuestionOutcome, QuestionPayload, QuestionSpec, RawQuestionAnswer,
};
pub use redact::{
    REDACTED, redact_sensitive_leaves, redact_tree, redact_tree_mapped, sanitize_text,
    strip_sensitive_leaves,
};
pub use rpc::{
    CODE_PARSE_ERROR, CODE_SERVER_ERROR, ERR_INJECT_AFTER_CANCEL, InboundLine, RPC_METHODS,
    ReplyLine, RpcImmediateArm, RpcMethod, RpcMethodDispatch, RpcMethodFace, RpcRequest,
    batch_envelope, classify, classify_reply, error_envelope, immediate_arm, method, method_face,
    notification_envelope, parse_error_envelope, request_envelope, respond, respond_line,
    result_envelope, unknown_method_message,
};
pub use session::{SessionFormat, SessionHeader, SessionVersion, StartupProfile};
pub use subagent_log::{SUBAGENT_LOG_FORMAT_ID, SUBAGENT_LOG_VERSION, SubagentLogHeader};
pub use text::{
    EXTERNAL_DATA_BOUNDARY, REMINDER_CLOSE, REMINDER_OPEN, SUSPICIOUS_CONTENT_PREFIX, count_phrase,
    display_reminder_body, display_result_body, hook_attribution,
};
pub use uri::{file_path, file_url};

/// Current session file format version.
///
/// Bump whenever the on-disk schema changes and add a migration function in
/// `shadow-rollout` (HLD §2.5).
///
/// v6 (contract 155): adds the `reasoning_text` and `assistant_text` event
/// kinds — the whole-block persistence projection of contiguous delta runs,
/// produced by [`consolidate_deltas`](event::consolidate_deltas) at the
/// store's append boundary. Live streams keep the delta forms. No rewrite
/// of existing lines — v5-and-older files read as-is; older binaries reject
/// v6 headers with `VersionTooNew` by design.
///
/// v7 (contract 027 revision, 2026-09-01): the `compaction` event kind gains
/// an optional `summary` field — the rebuilt conversation's summary body,
/// persisted so a resumed session rebuilds the compacted context instead of
/// replaying every pre-compaction event. Only the summary-bearing form
/// requires a v7 writer (see
/// [`EventKind::min_session_version`](event::EventKind::min_session_version));
/// summary-less compaction lines serialize exactly as before and every
/// v1..=6 file reads unchanged.
///
/// v8 (contract 181): the `ToolResultRef::Image` form joins the vocabulary —
/// only image-bearing tool results require a v8 writer; every text-only
/// line serializes exactly as before and every v1..=7 file reads unchanged.
///
/// v9 (contract 184 F4): the `hook_failed` event kind joins the vocabulary —
/// only hook runtime failures require a v9 writer; every other line
/// serializes exactly as before and every v1..=8 file reads unchanged.
///
/// v10 (contract 184 F6 revision): the `hook_context_injected` event kind
/// joins the vocabulary — additive on EVENT lines only, header identity,
/// every v1..=9 file reads unchanged.
///
/// v11 (contract 187): subagent observability vocabulary — the `Event`
/// struct gains the additive `origin` attribution field (absent keys on
/// every pre-187 line), and the `subagent_usage` / `subagent_cache_guard`
/// kinds join. The `origin` field is additive on EVERY version line: it is
/// an `Event` field, not a kind, so it rides no `min_session_version`
/// gate — a v10-header downgrade writes origin-bearing lines verbatim and
/// older readers deserialize them with origin absent (serde default; no
/// `deny_unknown_fields`). Review fix 187-F18: the former "requires a v11
/// writer" claim had no mechanism behind it — the doc now describes the
/// actual behavior.
///
/// v12 (review fix 187-F23): the `subagent_usage` kind loses its in-kind
/// `subagent_id` / `agent_name` — the envelope `origin` record carries the
/// same values and the duplicate kind fields could disagree with it with
/// no guard. `min_session_version` for the kind rises to 12, so writing
/// into a v11-header file OMITS the usage line (a bounded observability
/// loss, the established downgrade discipline) instead of emitting a
/// usage shape a v11 reader would reject as Corrupt. A v12 reader still
/// reads a v11 file's usage lines verbatim: the removed keys deserialize
/// as ignored unknown fields, and attribution falls back to the `origin`
/// every usage line has carried since v11.
///
/// v13 (contract 190): cache observability lands on the wire in two
/// additive shapes — the new `cache_break_alert` kind (min_session_version
/// 13: writing into a pre-v13 header file omits the line, the established
/// downgrade discipline) and three additive `turn_usage` fields
/// (`is_first` / `is_post_compact` / `prefix` fingerprint). A v12 usage
/// line without the keys deserializes through `#[serde(default)]`, so
/// every v1..=12 file reads unchanged. Resume-side diagnostics rebuild is
/// gated on the session's ORIGINAL (pre-migration) header version — the
/// version the file carried on disk — so a defaulted zero fingerprint from
/// an older row never pollutes the rebuilt window. (190 review fix F5:
/// `SessionStore::resume` migrates the header in memory before returning
/// it, so `loaded.header.version` always reads the CURRENT version and
/// can never serve as this gate; the pre-migration value — e.g. the
/// on-disk header or the `migrated` step table — is the only surface
/// that distinguishes a real v13 session from a migrated older one.)
///
/// v13 -> v14 (contract 192) is additive NEW vocabulary on EVENT lines
/// only: `session_title_set` and `session_closed` appear in files written
/// by the resume-surface hosts, the HEADER is untouched, and every
/// v1..=13 file reads unchanged (the kinds are absent, not defaulted).
///
/// v14 -> v15 (contract 193) is additive NEW vocabulary on EVENT lines
/// only: `file_checkpoint` appears in files written by hosts with
/// checkpointing enabled, the HEADER is untouched, and every v1..=14 file
/// reads unchanged (the kind is absent, not defaulted). The kind rides the
/// same downgrade discipline as every post-v1 vocabulary addition:
/// `min_session_version` gates the append, so writing a checkpoint into a
/// pre-v15 header file omits the line.
///
/// v15 -> v16 (contract 199): `compaction` gains the optional `mode` /
/// `pivot_seq` fields (serde defaults; the summary-less full mode
/// serializes exactly like the v7 shape).
///
/// v16 -> v17 (contract 204) is additive NEW vocabulary on EVENT lines
/// only: `lsp_diagnostics_injected` appears in files written by hosts with
/// an LSP manager wired, the HEADER is untouched, and every v1..=16 file
/// reads unchanged (the kind is absent, not defaulted). The kind rides the
/// same downgrade discipline (`min_session_version` 17): writing into a
/// pre-v17 header file omits the line.
///
/// v17 -> v18 (contract 204's 2026-09-17 revision) is additive FIELDS on
/// that one kind: `summary`/`preview` (serde defaults, empty on v17-era
/// lines) carry the TUI notice's headline/detail faces. The HEADER is
/// untouched and every v1..=17 file reads unchanged.
///
/// v18 -> v19 (contract 205) is an additive FIELDS change on the HEADER:
/// `SessionHeader` gains `startup_profile` (serde default = Full), the
/// resume-time single source of the session's startup profile. Every
/// v1..=18 file deserializes unchanged with the field defaulting to Full,
/// and event lines are untouched.
///
/// v19 -> v20 (contract 187's 2026-09-18 fan-out attribution revision) is
/// an additive FIELDS change on `EventOrigin` only: `parent_call_id`
/// (serde default = absent on v19-era lines) carries the spawning `task`
/// call's correlation id so a parallel fan-out's child rows bind to their
/// exact parent card. The HEADER is untouched and every v1..=19 file
/// reads unchanged.
/// v20 -> v21 (contract 216) is purely additive: the `stream_retried`
/// EVENT kind joins the vocabulary — a mid-stream idle timeout's one-shot
/// re-dispatch face. The HEADER is untouched and every v1..=20 file reads
/// unchanged (older files simply never contain the kind).
///
/// v21 -> v22 (contract 219) is purely additive: the `tool_call_started`
/// EVENT kind joins the vocabulary — a per-call "actually began running"
/// face emitted by the orchestrator — and `tool_result` gains the additive
/// `duration_ms` field (serde default, absent on v21-era lines). The
/// HEADER is untouched and every v1..=21 file reads unchanged.
///
/// v22 -> v23 (contract 217) is purely additive: the `skill_activated` and
/// `skill_tool_denied` EVENT kinds join the vocabulary — the skill
/// activation boundary and its whitelist refusal face (their snake_case
/// serde tags are the wire words). The HEADER is untouched and every
/// v1..=22 file reads unchanged (older files simply never contain the
/// kinds). Note (contract 234): the refusal face is RETIRED — the kinds
/// stay in the vocabulary for old-file parsing, but only `skill_activated`
/// is still emitted (as an observation record), and no tool call is gated
/// on a skill declaration. No version bump accompanies the retirement: the
/// wire shape is unchanged, so a v23..=32 file with either kind still
/// loads.
/// The step is registered in shadow-contract's ledger and migration
/// chain (header identity), so an older reader refuses a v23 file as
/// version-too-new — a classified rejection, never a mid-stream deserialize
/// failure.
///
/// v23 -> v24 (contract 180, the 2026-09-23 revision) is purely additive:
/// the `memory_saved` and `memory_stale_reminder` EVENT kinds join the
/// vocabulary — the memory subsystem's operator banner (extraction "saved"
/// / dream "improved") and the post-dream stale notice injected as a
/// tail-appended reminder the model actually receives. The HEADER is
/// untouched and every v1..=23 file reads unchanged (older files simply
/// never contain the kinds). The `dream_started` trigger vocabulary also
/// gains the `turn_end` value in the same revision (a String field, no
/// vintage gate).
///
/// v24 -> v25 (contract 174, the 2026-09-24 audit revision) is purely
/// additive: the session task-snapshot EVENT kind joins the vocabulary —
/// the panel projection event (display-only, never a model-context
/// message; its snake_case serde tag is the wire word). The HEADER is
/// untouched and every v1..=24 file reads unchanged (older files simply
/// never contain the kind). The step is registered in shadow-contract's
/// ledger and migration chain (header identity), so an older reader
/// refuses a v25 file as version-too-new — a classified rejection, never
/// a mid-stream deserialize failure.
/// v25 -> v26 (contract 225, the read-before-write freshness revision) is
/// purely additive: the `file_change_notice` EVENT kind joins the
/// vocabulary — the externally-changed-file injection the turn loop emits
/// when the freshness scan finds the disk past a tracked read (its
/// snake_case serde tag is the wire word). The HEADER is untouched and
/// every v1..=25 file reads unchanged (older files simply never contain
/// the kind). The step is registered in shadow-contract's ledger and
/// migration chain (header identity), so an older reader refuses a v26
/// file as version-too-new — a classified rejection, never a mid-stream
/// deserialize failure.
///
/// v26 -> v27 (contract 227, the lua sandbox hardening revision) is purely
/// additive: the `lua_run_report` EVENT kind joins the vocabulary — the
/// per-run wall/CPU/memory/error report the turn loop emits after a script
/// tool completes (its snake_case serde tag is the wire word). The HEADER
/// is untouched and every v1..=26 file reads unchanged (older files simply
/// never contain the kind). The step is registered in shadow-contract's
/// ledger and migration chain (header identity), so an older reader refuses
/// a v27 file as version-too-new — a classified rejection, never a
/// mid-stream deserialize failure.
///
/// v27 -> v28 (contract 232, the additional-working-dirs revision) is
/// purely additive: the `workspace_dirs_changed` EVENT kind joins the
/// vocabulary — the full-set snapshot the assembly seed face and the
/// `/add-dir` apply face append, the resume-time single truth for the
/// session's additional working directories (its snake_case serde tag is
/// the wire word). The HEADER is untouched and every v1..=27 file reads
/// unchanged (older files simply never contain the kind). The step is
/// registered in shadow-contract's ledger and migration chain (header
/// identity), so an older reader refuses a v28 file as version-too-new —
/// a classified rejection, never a mid-stream deserialize failure.
/// v28 -> v29 (REQ-SHADOW-036, the shell cwd-reset notice revision) is
/// purely additive: `tool_result` gains the optional `notice` field (serde
/// default, absent on v28-era lines) carrying the structured harness notice
/// — the `cwd_reset` face with the reset target directory — for the TUI
/// result card and the WebUI timeline to consume. The HEADER is untouched
/// and every v1..=28 file reads unchanged. The step is registered in
/// shadow-contract's ledger and migration chain (header identity), so an
/// older reader refuses a v29 file as version-too-new — a classified
/// rejection, never a mid-stream deserialize failure.
/// v29 -> v30 (REQ-SHADOW-041, the asyncrewake completion event) is NEW
/// vocabulary: the `hook_rewake` EVENT kind joins the vocabulary — the
/// background-completion record the host drains to observe every
/// `asyncrewake` hook and to wake the agent on a blocking arm (exit 2 or a
/// `decision=blocked` announcement). The HEADER is untouched and every
/// v1..=29 file reads unchanged (older files simply never contain the
/// kind). The step is registered in shadow-contract's ledger and migration
/// chain (header identity), so an older reader refuses a v30 file as
/// version-too-new — a classified rejection, never a mid-stream deserialize
/// failure.
/// v30 -> v31 (the provider-adaptation observation face) is NEW vocabulary:
/// the `provider_adapted` EVENT kind joins the vocabulary — the record a
/// provider adaptation decision emits (which param, which model, plus the
/// endpoint tolerance). The HEADER is untouched and every v1..=30 file reads
/// unchanged (older files simply never contain the kind). The step is
/// registered in shadow-contract's ledger and migration chain (header
/// identity), so an older reader refuses a v31 file as version-too-new — a
/// classified rejection, never a mid-stream deserialize failure.
/// v31 -> v32 (REQ-SHADOW-047, the runtime observability face) is NEW
/// vocabulary: the `resource_alert` EVENT kind joins the vocabulary — the
/// diagnostics detector's fire record (spin suspected / memory growth /
/// loop lag, with numeric readings and an optional hot-thread name). The
/// HEADER is untouched and every v1..=31 file reads unchanged (older files
/// simply never contain the kind). The step is registered in
/// shadow-contract's ledger and migration chain (header identity), so an
/// older reader refuses a v32 file as version-too-new — a classified
/// rejection, never a mid-stream deserialize failure.
///
/// v32 -> v33 (contract 234) is DESTRUCTIVE: the `skill_tool_denied` EVENT
/// kind leaves the vocabulary (the skill `allowed-tools` whitelist was
/// retired, so nothing can produce it). A v32-or-older file that carries
/// such a line is migrated on load by rewriting the row into a neutral
/// `debug_trace` — the row COUNT is preserved because seq continuity is a
/// load-time invariant. `skill_activated` survives (observation record).
///
/// v33 -> v34 is NEW event vocabulary (contract 236): the
/// `tool_call_finished` EVENT kind joins the vocabulary — the per-call END
/// boundary, symmetric to contract 219's `tool_call_started`. It exists
/// because a batch emits its tool results only after EVERY call resolves, so
/// a result could not answer "is this particular call still running". The
/// HEADER shape is unchanged and older files never contain the kind — the
/// step is an identity on the header, and writing into a pre-v34 file omits
/// the line (a bounded observability loss: the same duration still rides the
/// result).
///
/// v34 -> v35 is an ADDITIVE FIELD (REQ-SHADOW-049-PILL): `user_prompt`
/// gains the optional `ide_summary` string — the one-line dim digest the
/// timeline renders under the operator's own words. It is additive
/// serde-default, so a pre-v35 file deserializes an empty summary and renders
/// exactly as before (no digest row). A v35 writer appending into a pre-v35
/// file still emits the key: an additive field rides its own line the way
/// `duration_ms` / `notice` do, and `Event` has no `deny_unknown_fields`, so
/// an older reader parses the line and ignores the key instead of failing
/// (nothing is lost, and no projection pass is owed). The step is an
/// identity on the header.
///
/// v35 -> v36 is an ADDITIVE FIELD on one event kind: `compaction` gains the
/// optional `cleared` record carrying what a micro round actually rewrote
/// (message count, tool-result count, released tokens). It is skip-
/// serializing, so every non-micro round and every pre-v36 line serializes
/// byte-identically to its old shape — a v36 writer appends the key only when
/// the round cleared something, and an older reader ignores it (`Event` has no
/// `deny_unknown_fields`). The step is an identity on the header.
pub const CURRENT_SESSION_VERSION: u32 = 36;

/// The wire version that introduced the IDE digest fields (REQ-SHADOW-049-PILL):
/// `user_prompt.ide_summary` — the one-line dim digest the timeline renders
/// under the operator's words, and the same single source the input-band pill
/// and the submit path read. Purely additive serde-default, so readers need no
/// vintage gate for correctness; the constant documents the surface boundary
/// and anchors the migration registration and tests.
pub const SESSION_VERSION_IDE_SUMMARY: u32 = 35;

/// The wire version that introduced the runtime resource-alert kind
/// (REQ-SHADOW-047): `resource_alert`. NEW vocabulary, not an additive
/// field: an older file simply never contains it, so readers need no
/// vintage gate for correctness. The constant documents the surface
/// boundary and anchors the migration registration and tests.
pub const SESSION_VERSION_RESOURCE_ALERT: u32 = 32;

/// The wire version that introduced the workspace-dirs snapshot kind
/// (contract 232): `workspace_dirs_changed`. NEW vocabulary, not an
/// additive field: an older file simply never contains it, so readers need
/// no vintage gate for correctness. The constant documents the surface
/// boundary and anchors the migration registration and tests.
pub const SESSION_VERSION_WORKSPACE_DIRS: u32 = 28;

/// The wire version that introduced the tool-result notice field
/// (REQ-SHADOW-036): the additive `tool_result` `notice` field. Purely
/// additive serde-default, so readers need no vintage gate for correctness
/// (the duration_ms discipline); the constant documents the surface
/// boundary and anchors the migration registration and tests.
pub const SESSION_VERSION_TOOL_RESULT_NOTICE: u32 = 29;

/// The wire version that introduced the asyncrewake completion-event kind
/// (REQ-SHADOW-041): `hook_rewake`. NEW vocabulary, not an additive field:
/// an older file simply never contains it, so readers need no vintage gate
/// for correctness. The constant documents the surface boundary and anchors
/// the migration registration and tests.
pub const SESSION_VERSION_HOOK_REWAKE: u32 = 30;

/// The wire version that introduced the Lua sandbox run-report kind
/// (contract 227): `lua_run_report`. NEW vocabulary, not an additive field:
/// an older file simply never contains it, so readers need no vintage gate
/// for correctness. The constant documents the surface boundary and anchors
/// the migration registration and tests.
pub const SESSION_VERSION_LUA_RUN_REPORT: u32 = 27;

/// The wire version that introduced the externally-changed-file notice
/// kind (contract 225): `file_change_notice`. NEW vocabulary, not an
/// additive field: an older file simply never contains it, so readers need
/// no vintage gate for correctness. The constant documents the surface
/// boundary and anchors the migration registration and tests.
pub const SESSION_VERSION_FILE_CHANGE_NOTICE: u32 = 26;

/// The wire version that introduced the resume-surface metadata kinds
/// (contract 192): `session_title_set` (user `/rename` + post-first-turn
/// auto title) and `session_closed` (the orderly-exit record whose absence
/// in the newest file is the unclean-exit signal). Both are NEW vocabulary,
/// not additive fields: an older file simply never contains them, so
/// readers need no vintage gate for correctness (unlike the v13 usage
/// diagnostics, where defaulted additive fields could poison data) — the
/// constant documents the surface boundary and anchors tests.
pub const SESSION_VERSION_RESUME_SURFACE: u32 = 14;

/// The wire version that introduced the file-checkpoint kind (contract
/// 193): `file_checkpoint` — the per-turn snapshot line the rewind picker
/// lists and the pre-restore safety line. NEW vocabulary, not an additive
/// field: an older file simply never contains it, so readers need no
/// vintage gate for correctness. The constant documents the surface
/// boundary and anchors the migration registration and tests.
pub const SESSION_VERSION_FILE_CHECKPOINT: u32 = 15;

/// The wire version whose `turn_usage` rows carry the cache-diagnostics
/// fields (contract 190): `is_first` / `is_post_compact` / the `prefix`
/// fingerprint. The resume-side diagnostics rebuild gates on the session's
/// ORIGINAL on-disk header version being at least this value — older rows
/// deserialize the additive keys through `#[serde(default)]` into fake
/// exclusion flags and zero fingerprints that would poison the steady rate
/// and break attribution, so pre-v13 sessions rebuild an empty window (the
/// pre-contract behavior). The vintage knowledge lives HERE at the schema
/// authority (190 Phase 4 review fix) — consumers gate against this
/// constant, never a local literal that a future version bump would have
/// to hunt down. Accepted residual of the file-level gate: a session
/// CREATED before v13 keeps its header vintage forever (append never
/// rewrites the header line), so the fully-fielded tail rows a v13 binary
/// later appended to it never restore the window either — the conservative
/// direction (no poisoning) wins over per-row guessing at which rows a
/// v13 binary genuinely wrote.
pub const SESSION_VERSION_TURN_USAGE_DIAGNOSTICS: u32 = 13;

/// Universal sensitive-key leaf names (contract 031 redaction single source).
///
/// Every sink that can surface credential-shaped values — the audit
/// pipeline (`shadow-audit`), the config display guard (`shadow-config`),
/// session export (`shadow-rollout`), SSH log redaction — matches against
/// THIS array, so no two components can drift on what counts as a secret.
/// Keys compare ASCII-case-insensitively at the use sites.
///
/// Prefer [`is_sensitive_key`] over a raw `contains`: the bare array holds
/// EXACT leaf names, while real-world credential names (`API_TOKEN`,
/// `GITHUB_TOKEN`, `DB_PASSWORD`, `AWS_SECRET_ACCESS_KEY`) carry a product
/// or vendor prefix the exact list can never enumerate. The predicate adds
/// that suffix/terminal-segment coverage on top without touching the
/// pinned wire vocabulary.
pub const SENSITIVE_KEYS: [&str; 20] = [
    "api_key",
    "api-key",
    "x-api-key",
    "apikey",
    "key",
    "password",
    "passwd",
    "passphrase",
    "token",
    "access_token",
    "auth_token",
    "refresh_token",
    "id_token",
    "secret",
    "client_secret",
    "secret_key",
    "private_key",
    "authorization",
    "cookie",
    "bearer",
];

/// True when a (already lowercased) leaf key names a credential. Beyond the
/// exact [`SENSITIVE_KEYS`] vocabulary this recognizes the shapes real
/// credential names actually take: a terminal segment of `token`, `key`,
/// `secret`, or `password`/`passwd`/`passphrase` after a `_` or `-`
/// separator, or a final path segment equal to one of those words. So
/// `API_TOKEN`, `GITHUB_TOKEN`, `DB_PASSWORD`, `AWS_SECRET_ACCESS_KEY`,
/// and `X-Api-Key` all classify, while `keyboard`, `monkey`, `tokenize`,
/// and `keynote` stay clean (the bare word `key`/`token`/`secret` alone
/// still matches via the exact list, preserving the historical vocabulary).
///
/// This is the SINGLE source the redaction sinks consume — `redact.rs`,
/// `shadow-config`'s env-array display guard, `shadow-execpolicy`'s
/// sensitive-leaf classification — so the suffix coverage cannot drift
/// between faces.
#[must_use]
pub fn is_sensitive_key(lower_leaf: &str) -> bool {
    if SENSITIVE_KEYS.contains(&lower_leaf) {
        return true;
    }
    // A separator-bounded suffix: the name ends with `_token`, `-key`,
    // `_secret`, `_password`, etc.
    SENSITIVE_KEY_TERMINAL.iter().any(|word| {
        lower_leaf.len() > word.len()
            && lower_leaf.ends_with(word)
            && matches!(
                lower_leaf.as_bytes()[lower_leaf.len() - word.len() - 1],
                b'_' | b'-'
            )
    })
}

/// The terminal class words [`is_sensitive_key`] recognizes after a `_`/`-`
/// separator: a credential name is almost always a product or vendor prefix
/// plus one of these. Kept beside the exact [`SENSITIVE_KEYS`] vocabulary as
/// a separate constant so the suffix rule cannot widen the pinned wire list.
const SENSITIVE_KEY_TERMINAL: [&str; 7] = [
    "token",
    "key",
    "secret",
    "password",
    "passwd",
    "passphrase",
    "api_key",
];

/// The provider credential-class leaf names (the 2026-09-22 review fix,
/// contracts 052/019; `base_url` joined in the 2026-10-04 third-party
/// review fix EP-1): a config key whose last segment is one of these under
/// a `provider.*` prefix is a credential — a project layer may set none of
/// them, and every one of them takes effect only after a restart. This is
/// the single source: execpolicy's security-key classification and config's
/// reload-scope restart gate both consume THIS array instead of private
/// literal lists, so a credential class cannot join one face and miss the
/// other. `base_url` rides the same class because an endpoint override
/// steers the credentialed request itself — the credential-exfiltration
/// threat, identical to the `web.search.*.base_url` treatment (contract
/// 156).
pub const PROVIDER_CREDENTIAL_LEAVES: [&str; 5] =
    ["api_key", "api_key_env", "auth_file", "keyring", "base_url"];

/// True when a settings key names a provider credential leaf under a
/// `provider.*` prefix — the single match predicate over
/// [`PROVIDER_CREDENTIAL_LEAVES`]: execpolicy's security-key classification
/// and config's reload-scope restart gate both call THIS instead of
/// re-deriving the suffix match, so the vocabulary and its matching
/// semantics (last `.`-segment equality) cannot drift apart between the two
/// consumers.
#[must_use]
pub fn is_provider_credential_key(key: &str) -> bool {
    key.starts_with("provider.")
        && PROVIDER_CREDENTIAL_LEAVES.contains(&key.rsplit('.').next().unwrap_or_default())
}

/// The request headers the model adapters (or the HTTP stack under them) set
/// themselves, and which therefore must never carry a configured per-
/// conversation identity (REQ-SHADOW-050).
///
/// `reqwest::RequestBuilder::header` APPENDS, so configuring one of these as
/// the session header would send it twice — a second `content-length` (a
/// body/header mismatch), a second `host` (an unroutable vhost) or a second
/// `authorization` — and the upstream would answer with a protocol error that
/// never mentions the config key. The array is the vocabulary; the predicate
/// below is the only matcher.
pub const RESERVED_REQUEST_HEADERS: [&str; 11] = [
    "host",
    "content-length",
    "content-type",
    "transfer-encoding",
    "connection",
    "authorization",
    "user-agent",
    "x-api-key",
    "anthropic-version",
    "accept",
    "accept-encoding",
];

/// The canonical spelling of `name` when it is one of
/// [`RESERVED_REQUEST_HEADERS`] (ASCII-case-insensitive), else `None`.
#[must_use]
pub fn reserved_request_header(name: &str) -> Option<&'static str> {
    RESERVED_REQUEST_HEADERS
        .iter()
        .find(|reserved| reserved.eq_ignore_ascii_case(name))
        .copied()
}
