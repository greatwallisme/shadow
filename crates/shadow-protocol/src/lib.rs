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

pub mod event;
pub mod gitprobe;
pub mod hashing;
pub mod http;
pub mod redact;
pub mod session;

pub use event::{
    Event, EventKind, EventOrigin, ImageRefKind, TRUNCATION_MARKER, ToolResultRef, TurnUsageReport,
    UserImagePart, consolidate_deltas, consolidate_deltas_for_version,
};
pub use gitprobe::git_repository_root;
pub use hashing::fnv1a;
pub use redact::{REDACTED, redact_tree};
pub use session::{SessionFormat, SessionHeader, SessionVersion};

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
/// kinds join. Only those two kinds and origin-bearing lines require an
/// v11 writer; every other line serializes exactly as before and every
/// v1..=10 file reads unchanged.
pub const CURRENT_SESSION_VERSION: u32 = 11;

/// Universal sensitive-key leaf names (contract 031 redaction single source).
///
/// Every sink that can surface credential-shaped values — the audit
/// pipeline (`shadow-audit`), the config display guard (`shadow-config`),
/// session export (`shadow-rollout`), SSH log redaction — matches against
/// THIS array, so no two components can drift on what counts as a secret.
/// Keys compare ASCII-case-insensitively at the use sites.
pub const SENSITIVE_KEYS: [&str; 18] = [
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
    "secret",
    "client_secret",
    "secret_key",
    "private_key",
    "authorization",
    "cookie",
    "bearer",
];
